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
