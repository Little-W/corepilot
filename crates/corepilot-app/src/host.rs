// SPDX-License-Identifier: GPL-3.0-only
//! Load libcorepilot_monitor.so (Mission Center AdwApplication) & runtime GTK selection.

use corepilot_client::i18n::{apply_locale, is_english, tr};
use gtk4::glib::translate::FromGlibPtrFull;
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, glib};
use libadwaita as adw;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_ID: &str = "io.corepilot.CorePilot";

static MONITOR_LIB: OnceLock<libloading::Library> = OnceLock::new();
static LAYER_SHELL_LIB: OnceLock<libloading::Library> = OnceLock::new();

const GRAPHICS_SELECTION_VARS: &[&str] = &[
    "DRI_PRIME",
    "MESA_VK_DEVICE_SELECT",
    "MESA_VK_DEVICE_SELECT_FORCE_DEFAULT_DEVICE",
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
    "VK_LOADER_DRIVERS_SELECT",
    "VK_LOADER_DRIVERS_DISABLE",
    "__NV_PRIME_RENDER_OFFLOAD",
    "__NV_PRIME_RENDER_OFFLOAD_PROVIDER",
    "__VK_LAYER_NV_optimus",
    "__GLX_VENDOR_LIBRARY_NAME",
];

const EGL_VENDOR_SELECTION_VARS: &[&str] = &[
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "__EGL_VENDOR_LIBRARY_DIRS",
];

fn intel_integrated_pci(drm_root: &Path) -> Option<String> {
    let mut cards: Vec<_> = fs::read_dir(drm_root).ok()?.flatten().collect();
    cards.sort_by_key(|entry| entry.file_name());
    for card in cards {
        let name = card.file_name();
        let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix("card")) else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let device = card.path().join("device");
        if fs::read_to_string(device.join("vendor"))
            .ok()
            .as_deref()
            .map(str::trim)
            != Some("0x8086")
        {
            continue;
        }
        let Ok(driver) = fs::read_link(device.join("driver")) else {
            continue;
        };
        if !matches!(
            driver.file_name().and_then(|s| s.to_str()),
            Some("i915" | "xe")
        ) {
            continue;
        }
        let Ok(pci_path) = fs::canonicalize(device) else {
            continue;
        };
        let Some(pci) = pci_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((domain, slot)) = pci.split_once(':') else {
            continue;
        };
        if domain.len() == 4
            && domain.bytes().all(|byte| byte.is_ascii_hexdigit())
            && slot == "00:02.0"
        {
            return Some(format!("pci-{domain}_00_02_0"));
        }
    }
    None
}

fn mesa_egl_vendor(directories: &[&Path]) -> Option<PathBuf> {
    for directory in directories {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(json) = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            else {
                continue;
            };
            let Some(library) = json.pointer("/ICD/library_path").and_then(|v| v.as_str()) else {
                continue;
            };
            if Path::new(library).file_name().and_then(|s| s.to_str()) == Some("libEGL_mesa.so.0") {
                return Some(path);
            }
        }
    }
    None
}

fn graphics_selection(
    drm_root: &Path,
    egl_directories: &[&Path],
    is_set: impl Fn(&str) -> bool,
) -> Option<(String, Option<PathBuf>)> {
    if GRAPHICS_SELECTION_VARS.iter().any(|name| is_set(name)) {
        return None;
    }
    let mesa = if EGL_VENDOR_SELECTION_VARS.iter().any(|name| is_set(name)) {
        None
    } else {
        mesa_egl_vendor(egl_directories)
    };
    Some((intel_integrated_pci(drm_root)?, mesa))
}

fn graphics_environment(
    selection: (String, Option<PathBuf>),
) -> Vec<(&'static str, std::ffi::OsString)> {
    let (prime, mesa) = selection;
    let mut variables = vec![
        ("DRI_PRIME", prime.into()),
        ("COREPILOT_AUTO_DRI_PRIME", "1".into()),
    ];
    if let Some(mesa) = mesa {
        variables.push(("__EGL_VENDOR_LIBRARY_FILENAMES", mesa.into_os_string()));
        variables.push(("COREPILOT_AUTO_EGL_VENDOR", "1".into()));
    }
    variables
}

/// Select a confirmed integrated GPU before GTK or its graphics drivers are initialized.
pub fn prefer_integrated_graphics() {
    let Some((prime, mesa)) = graphics_selection(
        Path::new("/sys/class/drm"),
        &[
            Path::new("/etc/glvnd/egl_vendor.d"),
            Path::new("/usr/local/share/glvnd/egl_vendor.d"),
            Path::new("/usr/share/glvnd/egl_vendor.d"),
        ],
        |name| env::var_os(name).is_some(),
    ) else {
        return;
    };
    // Called at the start of main before any worker threads or graphics initialization.
    unsafe {
        for (name, value) in graphics_environment((prime, mesa)) {
            env::set_var(name, value);
        }
    }
}

pub fn project_root() -> PathBuf {
    // An explicit dynamic loader can be the executable reported by /proc/self/exe.
    if let Some(dir) = env::var_os("COREPILOT_CLIENT_DIR").map(PathBuf::from)
        && dir.is_absolute()
        && dir.join("monitor/libcorepilot_monitor.so").is_file()
    {
        return dir;
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if dir.join("monitor/libcorepilot_monitor.so").is_file() {
            return dir.to_path_buf();
        }
        for p in dir.ancestors().take(4) {
            if p.join("crates/corepilot-app/Cargo.toml").is_file()
                && p.join("build/gtk/out/libcorepilot_monitor.so").is_file()
            {
                return p.to_path_buf();
            }
        }
    }
    if let Ok(home) = env::var("HOME") {
        let installed = PathBuf::from(&home).join(".local/share/corepilot/gtk");
        if installed.join("monitor/libcorepilot_monitor.so").is_file() {
            return installed;
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn monitor_assets_dir() -> PathBuf {
    if let Ok(custom) = env::var("COREPILOT_MONITOR")
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }
    let root = project_root();
    let installed = root.join("monitor");
    if installed.join("libcorepilot_monitor.so").is_file() {
        return installed;
    }
    let build_out = root.join("build/gtk/out");
    if build_out.join("libcorepilot_monitor.so").is_file() {
        return build_out;
    }
    if let Ok(home) = env::var("HOME") {
        let user_mon = PathBuf::from(home).join(".local/share/corepilot/gtk/monitor");
        if user_mon.join("libcorepilot_monitor.so").is_file() {
            return user_mon;
        }
    }
    installed
}

pub fn data_file(name: &str) -> Option<PathBuf> {
    let root = project_root();
    let direct = root.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(home) = env::var("HOME") {
        let p = PathBuf::from(home)
            .join(".local/share/corepilot/gtk")
            .join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    let cwd = env::current_dir().ok()?.join(name);
    cwd.is_file().then_some(cwd)
}

fn tables_compatible(dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(dir.join("system.sha256")) else {
        return false;
    };
    let Some((digest, system_path)) = text.trim().split_once("  ") else {
        return false;
    };
    if !dir.join("libgtk-4.so.1").is_file() {
        return false;
    }
    let Ok(bytes) = fs::read(system_path) else {
        return false;
    };
    let actual = format!("{:x}", Sha256::digest(&bytes));
    actual.eq_ignore_ascii_case(digest)
}

/// Optional local GTK table-scroll patch selector (same mechanism as gtk_runtime.py).
pub fn select_runtime() {
    let dir = monitor_assets_dir().join("tables");
    let prefix = dir.to_string_lossy().to_string();
    let search = env::var("LD_LIBRARY_PATH").unwrap_or_default();
    if env::var("COREPILOT_TABLES_ACTIVE").ok().as_deref() == Some(prefix.as_str()) {
        unsafe { env::remove_var("COREPILOT_TABLES_ACTIVE") };
        if let Some((_, rest)) = search.split_once(':') {
            if !rest.is_empty() {
                unsafe { env::set_var("LD_LIBRARY_PATH", rest) };
            } else {
                unsafe { env::remove_var("LD_LIBRARY_PATH") };
            }
        } else {
            unsafe { env::remove_var("LD_LIBRARY_PATH") };
        }
        return;
    }
    if env::var("COREPILOT_SYSTEM_GTK").ok().as_deref() == Some("1") || !tables_compatible(&dir) {
        return;
    }
    let Ok(exe) = env::current_exe() else { return };
    let new_ld = if search.is_empty() {
        prefix.clone()
    } else {
        format!("{prefix}:{search}")
    };
    unsafe {
        env::set_var("COREPILOT_TABLES_ACTIVE", &prefix);
        env::set_var("LD_LIBRARY_PATH", &new_ld);
    }
    use std::os::unix::process::CommandExt;
    let args: Vec<String> = env::args().skip(1).collect();
    let _ = std::process::Command::new(exe).args(args).exec();
}

pub fn preload_layer_shell_and_wayland() {
    if env::var_os("WAYLAND_DISPLAY").is_some() {
        unsafe {
            if let Ok(lib) = libloading::os::unix::Library::open(
                Some("libgtk4-layer-shell.so.0"),
                libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_GLOBAL,
            ) {
                let _ = LAYER_SHELL_LIB.set(lib.into());
            }
        }
    }
    if env::var_os("GDK_BACKEND").is_none()
        && (env::var_os("WAYLAND_DISPLAY").is_some() || env::var_os("WAYLAND_SOCKET").is_some())
    {
        gdk::set_allowed_backends("wayland,x11");
    }
}

pub fn load_application() -> Result<adw::Application, String> {
    let assets = monitor_assets_dir();
    for file in [
        "libcorepilot_monitor.so",
        "missioncenter-magpie",
        "missioncenter.gresource",
        "hw.db",
        "gschemas.compiled",
    ] {
        if !assets.join(file).is_file() {
            return Err(if is_english() {
                format!("The monitor is missing {file}. Run ./monitor/build.sh")
            } else {
                format!("系统监测组件缺少 {file}，请运行 ./monitor/build.sh")
            });
        }
    }
    let assets_str = assets.to_string_lossy().to_string();
    let locale_str = assets.join("locale").to_string_lossy().to_string();
    let hw_db_str = assets.join("hw.db").to_string_lossy().to_string();
    let cur_path = env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    unsafe {
        env::set_var("MC_RESOURCE_DIR", &assets_str);
        env::set_var("COREPILOT_LOCALE", &locale_str);
        env::set_var("GSETTINGS_SCHEMA_DIR", &assets_str);
        env::set_var("MC_MAGPIE_HW_DB", &hw_db_str);
        env::set_var("PATH", format!("{assets_str}:{cur_path}"));
        if env::var_os("COREPILOT_BIN").is_none()
            && let Ok(exe) = env::current_exe()
        {
            env::set_var("COREPILOT_BIN", exe);
        }
    }
    apply_locale();
    glib::set_application_name("CorePilot");
    glib::set_prgname(Some(APP_ID));

    let lib_path = assets.join("libcorepilot_monitor.so");
    let lib = unsafe { libloading::Library::new(&lib_path) }
        .map_err(|e| format!("Failed to load {}: {e}", lib_path.display()))?;
    let ptr = unsafe {
        let sym: libloading::Symbol<
            unsafe extern "C" fn() -> *mut libadwaita::ffi::AdwApplication,
        > = lib
            .get(b"corepilot_application\0")
            .map_err(|e| format!("Missing corepilot_application symbol: {e}"))?;
        sym()
    };
    let _ = MONITOR_LIB.set(lib);
    if ptr.is_null() {
        return Err(tr(
            "系统监测组件未能初始化",
            "Could not start the system monitor",
        )
        .into());
    }
    let app = unsafe { adw::Application::from_glib_full(ptr) };
    Ok(app)
}

pub fn collect_widgets(root: &gtk::Widget) -> HashMap<String, gtk::Widget> {
    let mut map = HashMap::new();
    fn visit(w: &gtk::Widget, map: &mut HashMap<String, gtk::Widget>) {
        if let Some(id) = gtk::prelude::BuildableExt::buildable_id(w) {
            let name = id.to_string();
            if !name.is_empty() {
                map.entry(name.clone()).or_insert_with(|| w.clone());
                if matches!(
                    name.as_str(),
                    "performance_page" | "apps_page" | "services_page"
                ) {
                    return;
                }
            }
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            visit(&c, map);
            child = c.next_sibling();
        }
    }
    visit(root, &mut map);
    map
}

pub fn find_view_stack(root: &gtk::Widget) -> Option<adw::ViewStack> {
    if let Ok(stack) = root.clone().downcast::<adw::ViewStack>()
        && stack.child_by_name("performance-page").is_some()
    {
        return Some(stack);
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = find_view_stack(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

#[cfg(test)]
mod graphics_tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = env::temp_dir().join(format!(
                "corepilot-graphics-test-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn card(&self, card: &str, pci: &str, vendor: &str, driver: &str) {
            let device = self.0.join("devices").join(pci);
            let card = self.0.join("drm").join(card);
            fs::create_dir_all(&device).unwrap();
            fs::create_dir_all(&card).unwrap();
            fs::write(device.join("vendor"), vendor).unwrap();
            symlink(self.0.join("drivers").join(driver), device.join("driver")).unwrap();
            symlink(&device, card.join("device")).unwrap();
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recognizes_only_confirmed_integrated_intel_devices() {
        let dir = TestDir::new();
        dir.card("card0", "0000:01:00.0", "0x8086\n", "i915");
        dir.card("card1", "0000:00:02.0", "0x10de\n", "i915");
        assert_eq!(intel_integrated_pci(&dir.0.join("drm")), None);

        fs::write(dir.0.join("devices/0000:00:02.0/vendor"), "0x8086\n").unwrap();
        assert_eq!(
            intel_integrated_pci(&dir.0.join("drm")).as_deref(),
            Some("pci-0000_00_02_0")
        );
        let driver = dir.0.join("devices/0000:00:02.0/driver");
        fs::remove_file(&driver).unwrap();
        symlink(dir.0.join("drivers/xe"), &driver).unwrap();
        assert_eq!(
            intel_integrated_pci(&dir.0.join("drm")).as_deref(),
            Some("pci-0000_00_02_0")
        );
        fs::remove_file(&driver).unwrap();
        symlink(dir.0.join("drivers/unknown"), &driver).unwrap();
        assert_eq!(intel_integrated_pci(&dir.0.join("drm")), None);
    }

    #[test]
    fn explicit_graphics_choices_are_preserved() {
        let dir = TestDir::new();
        dir.card("card1", "0000:00:02.0", "0x8086", "i915");
        let drm = dir.0.join("drm");
        for name in GRAPHICS_SELECTION_VARS {
            assert_eq!(
                graphics_selection(&drm, &[], |key| key == *name),
                None,
                "{name}"
            );
        }
        let (prime, vendor) = graphics_selection(&drm, &[], |_| false).unwrap();
        assert_eq!(prime, "pci-0000_00_02_0");
        assert!(!prime.contains('!'));
        assert_eq!(vendor, None);
    }

    #[test]
    fn egl_vendor_selection_requires_a_valid_mesa_manifest() {
        let dir = TestDir::new();
        let egl = dir.0.join("egl");
        fs::create_dir(&egl).unwrap();
        fs::write(
            egl.join("10_nvidia.json"),
            r#"{"ICD":{"library_path":"libEGL_nvidia.so.0"}}"#,
        )
        .unwrap();
        fs::write(egl.join("40_bad.json"), "not json").unwrap();
        assert_eq!(mesa_egl_vendor(&[&egl]), None);
        let manifest = egl.join("50_mesa.json");
        fs::write(&manifest, r#"{"ICD":{"library_path":"libEGL_mesa.so.0"}}"#).unwrap();
        assert_eq!(mesa_egl_vendor(&[&egl]), Some(manifest.clone()));

        dir.card("card1", "0000:00:02.0", "0x8086", "i915");
        let drm = dir.0.join("drm");
        assert_eq!(
            graphics_selection(&drm, &[&egl], |_| false),
            Some(("pci-0000_00_02_0".into(), Some(manifest)))
        );
        for name in EGL_VENDOR_SELECTION_VARS {
            assert_eq!(
                graphics_selection(&drm, &[&egl], |key| key == *name),
                Some(("pci-0000_00_02_0".into(), None)),
                "{name}"
            );
        }
    }

    #[test]
    fn automatic_markers_survive_reexec_without_marking_user_choices() {
        let dir = TestDir::new();
        dir.card("card1", "0000:00:02.0", "0x8086", "i915");
        let drm = dir.0.join("drm");
        let egl = dir.0.join("egl");
        fs::create_dir(&egl).unwrap();
        let manifest = egl.join("50_mesa.json");
        fs::write(&manifest, r#"{"ICD":{"library_path":"libEGL_mesa.so.0"}}"#).unwrap();

        let mut vars: HashMap<&str, std::ffi::OsString> = HashMap::new();
        let choice = graphics_selection(&drm, &[&egl], |key| vars.contains_key(key)).unwrap();
        vars.extend(graphics_environment(choice));
        assert_eq!(vars.get("DRI_PRIME").unwrap(), "pci-0000_00_02_0");
        assert_eq!(vars.get("COREPILOT_AUTO_DRI_PRIME").unwrap(), "1");
        assert_eq!(
            vars.get("__EGL_VENDOR_LIBRARY_FILENAMES").unwrap(),
            &manifest
        );
        assert_eq!(vars.get("COREPILOT_AUTO_EGL_VENDOR").unwrap(), "1");
        assert_eq!(
            graphics_selection(&drm, &[&egl], |key| vars.contains_key(key)),
            None
        );

        let mut user_egl =
            HashMap::from([("__EGL_VENDOR_LIBRARY_FILENAMES", "custom.json".into())]);
        let choice = graphics_selection(&drm, &[&egl], |key| user_egl.contains_key(key)).unwrap();
        user_egl.extend(graphics_environment(choice));
        assert_eq!(
            user_egl.get("__EGL_VENDOR_LIBRARY_FILENAMES").unwrap(),
            "custom.json"
        );
        assert!(!user_egl.contains_key("COREPILOT_AUTO_EGL_VENDOR"));
        assert_eq!(user_egl.get("COREPILOT_AUTO_DRI_PRIME").unwrap(), "1");

        let user_gpu = HashMap::from([("DRI_PRIME", std::ffi::OsString::from("1"))]);
        assert_eq!(
            graphics_selection(&drm, &[&egl], |key| user_gpu.contains_key(key)),
            None
        );
        assert!(!user_gpu.contains_key("COREPILOT_AUTO_DRI_PRIME"));
        assert!(!user_gpu.contains_key("COREPILOT_AUTO_EGL_VENDOR"));
    }
}
