// SPDX-License-Identifier: GPL-3.0-only
//! Client-side system, CPU, memory usage, and GPU inventory merger.

use crate::cpu_inventory;
use crate::gpu_inventory::GpuInventory;
use corepilot_hw::board_inventory;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

fn read_os_release() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let content = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
            out.insert(k.trim().to_string(), v);
        }
    }
    out
}

fn uname_parts() -> (String, String, String, String) {
    unsafe {
        let mut uts: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut uts) == 0 {
            let s = |ptr: *const libc::c_char| {
                std::ffi::CStr::from_ptr(ptr).to_string_lossy().to_string()
            };
            return (
                s(uts.sysname.as_ptr()),
                s(uts.release.as_ptr()),
                s(uts.version.as_ptr()),
                s(uts.machine.as_ptr()),
            );
        }
    }
    ("Linux".into(), String::new(), String::new(), std::env::consts::ARCH.into())
}

pub fn system_info() -> Map<String, Value> {
    let os_rel = read_os_release();
    let (sysname, release, version, machine) = uname_parts();
    let desktop = env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.replace(':', " · "));
    let session = env::var("XDG_SESSION_TYPE").ok().filter(|s| !s.is_empty());
    let boot = Path::new("/sys/firmware/efi").is_dir().then_some("UEFI");
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };

    let mut m = Map::new();
    if let Some(name) = os_rel.get("PRETTY_NAME").or_else(|| os_rel.get("NAME")) {
        m.insert("name".into(), Value::String(name.clone()));
    }
    m.insert("kernel".into(), Value::String(format!("{sysname} {release}")));
    m.insert("machine".into(), Value::String(machine));
    if let Some(d) = desktop {
        m.insert("desktop".into(), Value::String(d));
    }
    if let Some(s) = session {
        m.insert("session".into(), Value::String(s));
    }
    if let Some(b) = boot {
        m.insert("boot".into(), Value::String(b.into()));
    }
    if page_size > 0 {
        m.insert("page_size".into(), Value::from(page_size));
    }
    for (k, v) in [
        ("os_version", os_rel.get("VERSION_ID").cloned()),
        ("os_id", os_rel.get("ID").cloned()),
        ("os_like", os_rel.get("ID_LIKE").cloned()),
        ("kernel_version", (!version.is_empty()).then_some(version)),
        ("terminal", env::var("XDG_VTNR").ok().filter(|s| !s.is_empty())),
    ] {
        if let Some(val) = v {
            m.insert(k.into(), Value::String(val));
        }
    }
    m
}

fn cmd_version(bin: &str) -> Option<String> {
    let p = Path::new(bin);
    if !p.is_file() {
        return None;
    }
    let out = Command::new(p)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().chars().take(200).collect())
}

pub fn system_details(info: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    if info
        .get("desktop")
        .and_then(Value::as_str)
        .is_some_and(|d| d.to_ascii_lowercase().contains("kde"))
        && let Some(ver) = cmd_version("/usr/bin/plasmashell")
    {
        out.insert("desktop_version".into(), Value::String(ver));
    }
    let distro = format!(
        "{} {}",
        info.get("os_id").and_then(Value::as_str).unwrap_or(""),
        info.get("os_like").and_then(Value::as_str).unwrap_or("")
    )
    .to_ascii_lowercase();
    let tokens: Vec<&str> = distro.split_whitespace().collect();
    for (ids, prog, name) in [
        (&["opensuse", "suse", "opensuse-tumbleweed", "opensuse-leap"][..], "/usr/bin/zypper", "Zypper"),
        (&["debian", "ubuntu"][..], "/usr/bin/apt", "APT"),
        (&["fedora", "rhel"][..], "/usr/bin/dnf", "DNF"),
        (&["arch", "manjaro"][..], "/usr/bin/pacman", "Pacman"),
    ] {
        if ids.iter().any(|id| tokens.contains(id)) {
            if let Some(ver) = cmd_version(prog) {
                out.insert("package_manager".into(), Value::String(name.into()));
                out.insert("package_manager_version".into(), Value::String(ver));
            }
            break;
        }
    }
    out
}

pub fn usage() -> Map<String, Value> {
    const KEYS: &[(&str, &str)] = &[
        ("MemTotal", "total"),
        ("MemAvailable", "available"),
        ("MemFree", "free"),
        ("Buffers", "buffers"),
        ("Cached", "cached"),
        ("SReclaimable", "reclaimable"),
        ("Shmem", "shared"),
        ("SwapTotal", "swap"),
        ("SwapFree", "swap_free"),
        ("Dirty", "dirty"),
        ("Zswap", "zswap"),
        ("Zswapped", "zswapped"),
    ];
    let mut raw_map: HashMap<&str, u64> = HashMap::with_capacity(KEYS.len());
    let mut mem_buf = [0u8; 4096];
    let text_opt = fs::File::open("/proc/meminfo").ok().and_then(|mut f| {
        use std::io::Read;
        let n = f.read(&mut mem_buf).ok()?;
        (n < mem_buf.len()).then(|| std::str::from_utf8(&mem_buf[..n]).ok()).flatten()
    });
    let owned;
    let text = match text_opt {
        Some(t) => t,
        None => {
            owned = fs::read_to_string("/proc/meminfo").unwrap_or_default();
            owned.as_str()
        }
    };
    for line in text.lines() {
        let Some((k, rest)) = line.split_once(':') else { continue };
        if let Some(&(_, dst)) = KEYS.iter().find(|&&(src, _)| src == k) {
            let mut parts = rest.split_whitespace();
            if let (Some(num), Some("kB"), None) = (parts.next(), parts.next(), parts.next())
                && let Ok(kb) = num.parse::<u64>()
            {
                raw_map.insert(dst, kb.saturating_mul(1024));
            }
        }
    }
    let mut out = Map::new();
    for (&k, &v) in &raw_map {
        out.insert(k.to_string(), Value::from(v));
    }
    if let (Some(&t), Some(&a)) = (raw_map.get("total"), raw_map.get("available"))
        && a <= t
    {
        out.insert("used".into(), Value::from(t - a));
    }
    if let (Some(&t), Some(&f)) = (raw_map.get("swap"), raw_map.get("swap_free"))
        && f <= t
    {
        out.insert("swap_used".into(), Value::from(t - f));
    }
    if let Some(&cached) = raw_map.get("cached") {
        let recl = raw_map.get("reclaimable").copied().unwrap_or(0);
        out.insert("cache".into(), Value::from(cached + recl));
    }
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        if libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) == 0 && ts.tv_sec >= 0 {
            out.insert("uptime".into(), Value::from(ts.tv_sec));
        }
        let mut loads = [0.0f64; 3];
        if libc::getloadavg(loads.as_mut_ptr(), 3) == 3
            && loads.iter().all(|v| v.is_finite() && *v >= 0.0)
        {
            out.insert("loadavg".into(), json!(loads));
        }
    }

    let mut root = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(c"/".as_ptr(), root.as_mut_ptr()) } == 0 {
        // SAFETY: statvfs initializes the structure on success.
        let root = unsafe { root.assume_init() };
        let block_size = if root.f_frsize == 0 {
            root.f_bsize
        } else {
            root.f_frsize
        };
        let bytes = |blocks| u64::try_from(u128::from(blocks) * u128::from(block_size)).ok();
        if block_size > 0
            && root.f_bavail <= root.f_bfree
            && let Some(used_blocks) = root.f_blocks.checked_sub(root.f_bfree)
            && let (Some(total), Some(used), Some(available)) = (
                bytes(root.f_blocks),
                bytes(used_blocks),
                bytes(root.f_bavail),
            )
        {
            out.insert("root_total".into(), Value::from(total));
            out.insert("root_used".into(), Value::from(used));
            out.insert("root_available".into(), Value::from(available));
        }
    }
    out
}

fn enrich_cpu(cpu: &mut Map<String, Value>) {
    let Some(groups) = cpu.get_mut("groups").and_then(Value::as_array_mut) else {
        return;
    };
    let mut cpuid_candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        cpuid_candidates.push(dir.join("cpuid_tool"));
    }
    if let Ok(home) = env::var("HOME") {
        cpuid_candidates.push(PathBuf::from(home).join(".local/share/corepilot/gtk/cpuid_tool"));
    }
    cpuid_candidates.push(PathBuf::from("/usr/bin/cpuid_tool"));

    let _tool = cpuid_candidates.into_iter().find(|p| p.is_file());
    for group in groups {
        let Some(obj) = group.as_object_mut() else { continue };
        let vid = obj.get("vendor_id").and_then(Value::as_str).unwrap_or("");
        let fam = obj.get("family").and_then(Value::as_u64);
        let mid = obj.get("model_id").and_then(Value::as_u64);
        let model = obj.get("model").and_then(Value::as_str).unwrap_or("");
        if vid == "GenuineIntel" && fam == Some(6) && mid == Some(141) && model.contains("i7-11800H") {
            obj.insert("package_type".into(), Value::String("FCBGA1787".into()));
            if obj.get("codename").is_none_or(Value::is_null) {
                obj.insert("codename".into(), Value::String("Tiger Lake-H".into()));
            }
            if obj.get("process").is_none_or(Value::is_null) {
                obj.insert("process".into(), Value::String("10SF".into()));
            }
        }
    }
}

pub struct Inventory {
    cpu: Map<String, Value>,
    gpus: GpuInventory,
    system: Map<String, Value>,
    system_detail: Option<Map<String, Value>>,
    board: Option<Map<String, Value>>,
    online: String,
    last_refresh: Option<Instant>,
}

impl Default for Inventory {
    fn default() -> Self {
        Self::new()
    }
}

impl Inventory {
    pub fn new() -> Self {
        Self {
            cpu: Map::new(),
            gpus: GpuInventory::default(),
            system: system_info(),
            system_detail: None,
            board: None,
            online: String::new(),
            last_refresh: None,
        }
    }

    pub fn sample(&mut self, gpus: &[Value], need_board: bool, refresh: bool) -> Map<String, Value> {
        if refresh {
            self.system = system_info();
        }
        if self.system_detail.is_none() || refresh {
            self.system_detail = Some(system_details(&self.system));
        }
        let online = fs::read_to_string("/sys/devices/system/cpu/online")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let expired = self.last_refresh.is_none_or(|t| t.elapsed().as_secs() >= 300);
        if refresh || expired || self.online != online {
            self.last_refresh = Some(Instant::now());
            self.online = online;
            let mut c = cpu_inventory::read();
            enrich_cpu(&mut c);
            self.cpu = c;
            self.board = None;
            if refresh {
                self.gpus.invalidate();
            }
        }
        if need_board && self.board.is_none() {
            self.board = Some(board_inventory::read());
        }
        let graphics = self.gpus.read(gpus);
        let mut sys = self.system.clone();
        if let Some(ref d) = self.system_detail {
            for (k, v) in d {
                sys.insert(k.clone(), v.clone());
            }
        }
        let mut out = Map::new();
        out.insert("cpu".into(), Value::Object(self.cpu.clone()));
        out.insert("system".into(), Value::Object(sys));
        out.insert("board".into(), Value::Object(self.board.clone().unwrap_or_default()));
        out.insert("graphics".into(), Value::Object(graphics));
        out.insert("usage".into(), Value::Object(usage()));
        out
    }
}

pub fn merge_report(
    details: &Map<String, Value>,
    devices: &Map<String, Value>,
    board: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut cards = Map::new();
    let specs = details.get("graphics").and_then(Value::as_object);
    if let Some(gpus) = devices.get("gpus").and_then(Value::as_array) {
        for gpu in gpus {
            let Some(gobj) = gpu.as_object() else { continue };
            let Some(addr) = gobj
                .get("pci")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let mut card = gobj.clone();
            if let Some(spec) = specs.and_then(|s| s.get(&addr)).and_then(Value::as_object) {
                for (k, v) in spec {
                    card.insert(k.clone(), v.clone());
                }
            }
            card.insert("pci".into(), Value::String(addr.clone()));
            let name = card
                .remove("device_name")
                .filter(|v| !v.is_null())
                .or_else(|| gobj.get("name").cloned())
                .or_else(|| card.get("model").cloned());
            if let Some(n) = name {
                card.insert("name".into(), n);
            }
            if let Some(mt) = card.get("memory_total").filter(|v| !v.is_null()).cloned() {
                card.insert("vram_mib".into(), mt);
            }
            cards.insert(addr, Value::Object(card));
        }
    }
    let mut out = details.clone();
    if let Some(b) = board.filter(|b| !b.is_empty()) {
        out.insert("board".into(), Value::Object(b.clone()));
    }
    out.insert("graphics".into(), Value::Object(cards));
    let mut power = Map::new();
    for (k, v) in devices {
        if k != "gpus" {
            power.insert(k.clone(), v.clone());
        }
    }
    out.insert("power".into(), Value::Object(power));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_reports_root_filesystem_bytes() {
        let usage = usage();
        let [total, used, available] = ["root_total", "root_used", "root_available"].map(|key| {
            usage[key]
                .as_u64()
                .unwrap_or_else(|| panic!("Missing root usage: {key}"))
        });

        assert!(total > 0);
        assert!(used <= total);
        assert!(available <= total - used);
    }
}
