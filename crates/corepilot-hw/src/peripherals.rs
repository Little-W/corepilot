// SPDX-License-Identifier: GPL-3.0-only
//! Read-only GPU, fan, battery, and CPU peripheral sampler.

mod intel;

use crate::pci_names;
use corepilot_protocol::round_digits;
use libloading::Library;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const MIB: f64 = 1_048_576.0;
const DISCOVERY_TTL: Duration = Duration::from_secs(30);
const SUPPLY_TTL: Duration = Duration::from_secs(10);
const NVML_SUCCESS: c_int = 0;
const NVML_ERROR_NOT_SUPPORTED: c_int = 3;
const POWER_LIMITS: &[(&str, &str)] = &[
    ("enforced.power.limit", "power_limit_enforced"),
    ("power.default_limit", "power_limit_default"),
    ("power.max_limit", "power_limit_max"),
];

fn read_small<'a>(path: &Path, buf: &'a mut [u8]) -> Option<&'a str> {
    let mut file = File::open(path).ok()?;
    let n = loop {
        match file.read(buf) {
            Ok(n) => break n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    };
    if n == buf.len() {
        return None;
    }
    let t = std::str::from_utf8(&buf[..n]).ok()?.trim();
    (!t.is_empty()).then_some(t)
}

fn read_text(path: &Path) -> Option<String> {
    let mut buf = [0u8; 256];
    if let Some(t) = read_small(path, &mut buf) {
        return Some(t.to_string());
    }
    let s = fs::read_to_string(path).ok()?;
    let t = s.trim();
    if t.is_empty() { None } else { Some(t.to_string()) }
}

fn read_num(path: &Path, divisor: f64) -> Option<f64> {
    let mut buf = [0u8; 64];
    let v: f64 = read_small(path, &mut buf)?.parse::<i64>().ok()? as f64;
    Some(if divisor == 1.0 { v } else { v / divisor })
}

fn read_int(path: &Path) -> Option<i64> {
    let mut buf = [0u8; 64];
    read_small(path, &mut buf)?.parse().ok()
}

fn first_num(root: &Path, names: &[&str], divisor: f64) -> Option<f64> {
    for name in names {
        if let Some(v) = read_num(&root.join(name), divisor) {
            return Some(v);
        }
    }
    None
}

fn percent(val: Option<f64>, total: Option<f64>) -> Option<f64> {
    let (v, t) = (val?, total?);
    if t <= 0.0 {
        return None;
    }
    Some(round_digits((100.0 * v / t).clamp(0.0, 100.0), 2))
}

#[derive(Clone, Copy)]
struct BatteryStatic {
    voltage_min_design: Option<f64>,
    energy_full: Option<f64>,
    energy_full_design: Option<f64>,
    charge_full: Option<f64>,
    charge_full_design: Option<f64>,
    cycles: Option<i64>,
    charge_start: Option<i64>,
    charge_end: Option<i64>,
}

impl BatteryStatic {
    fn read(path: &Path) -> Self {
        Self {
            voltage_min_design: read_num(&path.join("voltage_min_design"), 1e6),
            energy_full: read_num(&path.join("energy_full"), 1e6),
            energy_full_design: read_num(&path.join("energy_full_design"), 1e6),
            charge_full: read_num(&path.join("charge_full"), 1e6),
            charge_full_design: read_num(&path.join("charge_full_design"), 1e6),
            cycles: read_int(&path.join("cycle_count")),
            charge_start: read_int(&path.join("charge_control_start_threshold")),
            charge_end: read_int(&path.join("charge_control_end_threshold")),
        }
    }
}

fn sample_battery(path: &Path, cached: BatteryStatic) -> Value {
    let status = read_text(&path.join("status"));
    let volts = read_num(&path.join("voltage_now"), 1e6);
    let nominal = cached.voltage_min_design.or(volts);
    let mut amps = first_num(path, &["current_now", "current_avg"], 1e6);
    let mut watts = first_num(path, &["power_now", "power_avg"], 1e6);
    if let Some(a) = amps {
        let a = a.abs();
        amps = Some(a);
        if watts.is_none()
            && let Some(v) = volts
            && v > 0.0
        {
            watts = Some(a * v);
        }
    }
    if let Some(w) = watts {
        let w = w.abs();
        watts = Some(w);
        if amps.is_none()
            && let Some(v) = volts
            && v > 0.0
        {
            amps = Some(w / v);
        }
    }
    let mut energy: [Option<f64>; 3] = [
        read_num(&path.join("energy_now"), 1e6),
        cached.energy_full,
        cached.energy_full_design,
    ];
    let charge: [Option<f64>; 3] = [
        read_num(&path.join("charge_now"), 1e6),
        cached.charge_full,
        cached.charge_full_design,
    ];
    for i in 0..3 {
        if energy[i].is_none()
            && let (Some(ah), Some(nom)) = (charge[i], nominal)
            && nom > 0.0
        {
            energy[i] = Some(ah * nom);
        }
    }
    let [wh, full_wh, design_wh] = energy;
    let [now, full, design] = if charge[0].is_some() && charge[1].is_some_and(|x| x > 0.0) {
        charge
    } else {
        energy
    };
    let cap = read_int(&path.join("capacity")).filter(|&c| (0..=100).contains(&c)).map(|c| c as f64);
    let pct = cap.or_else(|| percent(now, full));
    let health = percent(full, design).or_else(|| percent(full_wh, design_wh));

    let mut seconds: Option<i64> = None;
    if matches!(status.as_deref(), Some("Charging" | "Discharging")) {
        let charging = status.as_deref() == Some("Charging");
        let prefix = if charging { "time_to_full_" } else { "time_to_empty_" };
        seconds = first_num(path, &[&format!("{prefix}now"), &format!("{prefix}avg")], 1.0)
            .map(|v| v as i64)
            .filter(|&v| v > 0);
        if seconds.is_none() {
            for (arr, rate) in [(charge, amps), (energy, watts)] {
                if let (Some(r), Some(level)) = (rate.filter(|&x| x > 0.0), arr[0])
                    && (!charging || arr[1].is_some_and(|m| m > 0.0))
                {
                    let remaining = if charging { arr[1].unwrap() - level } else { level };
                    seconds = Some((remaining.max(0.0) * 3600.0 / r).round() as i64);
                    break;
                }
            }
        }
    }
    json!({
        "name": path.file_name().unwrap_or_default().to_string_lossy(),
        "status": status,
        "percent": pct,
        "volts": volts,
        "amps": amps,
        "watts": watts,
        "wh": wh,
        "full_wh": full_wh,
        "design_wh": design_wh,
        "cycles": cached.cycles,
        "seconds": seconds,
        "health": health,
        "wear": health.map(|h| round_digits(100.0 - h, 2)),
        "charge_start": cached.charge_start,
        "charge_end": cached.charge_end,
    })
}

fn discover_gpus() -> BTreeMap<String, Map<String, Value>> {
    let mut devices = BTreeMap::new();
    let mut entries: Vec<PathBuf> = fs::read_dir("/sys/bus/pci/devices")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for dev in entries {
        if !read_text(&dev.join("class")).is_some_and(|c| c.starts_with("0x03")) {
            continue;
        }
        let Some(vendor) = read_text(&dev.join("vendor")) else { continue };
        if vendor.len() != 6 || !vendor.starts_with("0x") || !vendor[2..].bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let driver = fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        let device = read_text(&dev.join("device")).unwrap_or_default();
        let pci_id = format!(
            "{}:{}",
            vendor.strip_prefix("0x").unwrap_or(&vendor),
            device.strip_prefix("0x").unwrap_or(&device)
        );
        let company = match vendor.to_ascii_lowercase().as_str() {
            "0x10de" => "NVIDIA".to_string(),
            "0x1002" => "AMD".to_string(),
            "0x8086" => "Intel".to_string(),
            _ => pci_names::lookup(&pci_id, None)
                .remove("vendor")
                .unwrap_or_else(|| vendor.clone()),
        };
        let model = if device.is_empty() {
            String::new()
        } else {
            pci_names::lookup(&pci_id, None)
                .remove("model")
                .unwrap_or_else(|| device.clone())
        };
        let pci = dev.file_name().unwrap().to_string_lossy().into_owned();
        let state = read_text(&dev.join("power/runtime_status")).unwrap_or_else(|| "unknown".into());
        let name = format!("{company} {model}").trim().to_string();
        let mut gpu = Map::new();
        for k in [
            "temp", "load", "mhz", "memory_mhz", "memory_used", "memory_total", "watts",
            "power_limit_enforced", "power_limit_default", "power_limit_max",
            "fan_pct", "active_pct", "memory_load", "pstate", "clock_reasons",
        ] {
            gpu.insert(k.into(), Value::Null);
        }
        gpu.insert("pci".into(), Value::String(pci.clone()));
        if intel::integrated(&pci, driver.as_deref()) && company == "Intel" {
            gpu.insert("shared_memory".into(), Value::Bool(true));
        }
        gpu.insert("vendor".into(), Value::String(company));
        gpu.insert("driver".into(), driver.map(Value::String).unwrap_or(Value::Null));
        gpu.insert("name".into(), Value::String(name));
        gpu.insert("state".into(), Value::String(state));
        devices.insert(pci, gpu);
    }
    devices
}

fn gpu_is_active(gpu: &mut Map<String, Value>) -> bool {
    if gpu.get("state").and_then(Value::as_str) != Some("active") {
        return false;
    }
    let pci = gpu.get("pci").and_then(Value::as_str).unwrap_or("");
    let st = read_text(&PathBuf::from(format!("/sys/bus/pci/devices/{pci}/power/runtime_status")))
        .unwrap_or_else(|| "unknown".into());
    let active = st == "active";
    gpu.insert("state".into(), Value::String(st));
    active
}

fn smi_val(raw: &str) -> Option<f64> {
    let v: f64 = raw.trim().parse().ok()?;
    (v.is_finite() && v >= 0.0).then_some(v)
}

fn smi_query(limits: bool, reasons: bool) -> Result<String, ()> {
    let mut fields = String::from(
        "pci.bus_id,name,temperature.gpu,utilization.gpu,clocks.current.graphics,\
         clocks.current.memory,memory.used,memory.total,power.draw,fan.speed,\
         utilization.memory,pstate",
    );
    if limits {
        for &(k, _) in POWER_LIMITS {
            fields.push(',');
            fields.push_str(k);
        }
    }
    if reasons {
        fields.push_str(",clocks_throttle_reasons.active");
    }
    let output = Command::new("/usr/bin/nvidia-smi")
        .arg(format!("--query-gpu={fields}"))
        .arg("--format=csv,noheader,nounits")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn apply_nvidia_rows(devices: &mut BTreeMap<String, Map<String, Value>>, output: &str) {
    let keys = [
        "temp", "load", "mhz", "memory_mhz", "memory_used", "memory_total",
        "watts", "fan_pct", "memory_load",
    ];
    for line in output.lines() {
        let row: Vec<&str> = line.split(',').map(str::trim).collect();
        if !matches!(row.len(), 12 | 13 | 15 | 16) {
            continue;
        }
        let pci_raw = row[0].to_ascii_lowercase();
        let pci = if pci_raw.len() >= 12 { &pci_raw[pci_raw.len() - 12..] } else { &pci_raw };
        let Some(gpu) = devices.get_mut(pci) else { continue };
        if gpu.get("vendor").and_then(Value::as_str) != Some("NVIDIA") {
            continue;
        }
        if !row[1].is_empty() {
            gpu.insert("name".into(), Value::String(row[1].to_string()));
        }
        let pstate = if row[11].starts_with('P') {
            Value::String(row[11].to_string())
        } else {
            Value::Null
        };
        gpu.insert("pstate".into(), pstate);
        for (&k, &raw) in keys.iter().zip(&row[2..11]) {
            if let Some(v) = smi_val(raw) {
                gpu.insert(k.into(), Value::from(v));
            }
        }
        if row.len() >= 15 {
            for (&(_, k), &raw) in POWER_LIMITS.iter().zip(&row[12..15]) {
                gpu.insert(k.into(), smi_val(raw).map(Value::from).unwrap_or(Value::Null));
            }
        }
        if matches!(row.len(), 13 | 16) {
            let s = row[row.len() - 1];
            let parsed = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                s.parse::<u64>().ok()
            };
            if let Some(v) = parsed {
                gpu.insert("clock_reasons".into(), Value::from(v));
            }
        }
    }
}

fn read_dpm_mhz(path: &Path) -> Option<f64> {
    let text = read_text(path)?;
    for line in text.lines() {
        if !line.contains('*') {
            continue;
        }
        for tok in line.split_whitespace() {
            let lower = tok.to_ascii_lowercase();
            if let Some(num) = lower.strip_suffix("mhz")
                && let Some(v) = smi_val(num)
            {
                return Some(v);
            }
        }
    }
    None
}

#[repr(C)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
struct NvmlMemoryV1 {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
struct NvmlMemoryV2 {
    version: c_uint,
    total: u64,
    reserved: u64,
    free: u64,
    used: u64,
}

struct NvmlApi {
    _lib: &'static Library,
    init: unsafe extern "C" fn() -> c_int,
    shutdown: unsafe extern "C" fn() -> c_int,
    get_handle: unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> c_int,
    get_name: unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int,
    get_temp: unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int,
    get_util: unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_int,
    get_clock: unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int,
    get_mem_v2: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlMemoryV2) -> c_int>,
    get_mem_v1: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlMemoryV1) -> c_int>,
    get_power: unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int,
    get_fan: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int>,
    get_pstate: unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int,
    get_enforced_limit: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int>,
    get_default_limit: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int>,
    get_limit_constraints: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint, *mut c_uint) -> c_int>,
    get_reasons: Option<unsafe extern "C" fn(*mut c_void, *mut u64) -> c_int>,
}

// Keep libnvidia-ml loaded across samples. Each query still pairs nvmlInit_v2
// with nvmlShutdown so /dev/nvidia* handles close and idle dGPUs can suspend.
fn nvml_api() -> Option<&'static NvmlApi> {
    static NVML: OnceLock<Option<NvmlApi>> = OnceLock::new();
    NVML.get_or_init(|| {
        let mut loaded = None;
        for candidate in [
            "libnvidia-ml.so.1",
            "/usr/lib64/libnvidia-ml.so.1",
            "/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
        ] {
            if let Ok(lib) = unsafe { Library::new(candidate) } {
                loaded = Some(lib);
                break;
            }
        }
        let lib: &'static Library = Box::leak(Box::new(loaded?));
        unsafe {
            let get_mem_v2 = lib.get(b"nvmlDeviceGetMemoryInfo_v2\0").ok().map(|s| *s);
            let get_mem_v1 = lib.get(b"nvmlDeviceGetMemoryInfo\0").ok().map(|s| *s);
            let get_reasons = lib
                .get(b"nvmlDeviceGetCurrentClocksEventReasons\0")
                .or_else(|_| lib.get(b"nvmlDeviceGetCurrentClocksThrottleReasons\0"))
                .ok()
                .map(|s| *s);
            Some(NvmlApi {
                _lib: lib,
                init: *lib.get(b"nvmlInit_v2\0").ok()?,
                shutdown: *lib.get(b"nvmlShutdown\0").ok()?,
                get_handle: *lib.get(b"nvmlDeviceGetHandleByPciBusId_v2\0").ok()?,
                get_name: *lib.get(b"nvmlDeviceGetName\0").ok()?,
                get_temp: *lib.get(b"nvmlDeviceGetTemperature\0").ok()?,
                get_util: *lib.get(b"nvmlDeviceGetUtilizationRates\0").ok()?,
                get_clock: *lib.get(b"nvmlDeviceGetClockInfo\0").ok()?,
                get_mem_v2,
                get_mem_v1,
                get_power: *lib.get(b"nvmlDeviceGetPowerUsage\0").ok()?,
                get_fan: lib.get(b"nvmlDeviceGetFanSpeed\0").ok().map(|s| *s),
                get_pstate: *lib.get(b"nvmlDeviceGetPerformanceState\0").ok()?,
                get_enforced_limit: lib.get(b"nvmlDeviceGetEnforcedPowerLimit\0").ok().map(|s| *s),
                get_default_limit: lib.get(b"nvmlDeviceGetPowerManagementDefaultLimit\0").ok().map(|s| *s),
                get_limit_constraints: lib.get(b"nvmlDeviceGetPowerManagementLimitConstraints\0").ok().map(|s| *s),
                get_reasons,
            })
        }
    })
    .as_ref()
}

struct NvmlSession<'a>(&'a NvmlApi);

impl Drop for NvmlSession<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.0.shutdown)();
        }
    }
}

fn query_nvidia_nvml(
    devices: &mut BTreeMap<String, Map<String, Value>>,
    want_details: bool,
    want_limits: bool,
    want_reasons: bool,
) -> Result<(bool, bool), ()> {
    let api = nvml_api().ok_or(())?;
    if unsafe { (api.init)() } != NVML_SUCCESS {
        return Err(());
    }
    let _session = NvmlSession(api);
    let mut queried_any = false;
    let mut limits_unsupported = false;
    let mut reasons_unsupported = false;

    for (pci, gpu) in devices.iter_mut() {
        if gpu.get("vendor").and_then(Value::as_str) != Some("NVIDIA")
            || gpu.get("driver").and_then(Value::as_str) != Some("nvidia")
        {
            continue;
        }
        let Ok(pci_c) = CString::new(pci.as_str()) else {
            return Err(());
        };
        let mut dev: *mut c_void = std::ptr::null_mut();
        if unsafe { (api.get_handle)(pci_c.as_ptr(), &mut dev) } != NVML_SUCCESS || dev.is_null() {
            return Err(());
        }
        queried_any = true;
        unsafe {
            let mut temp = 0 as c_uint;
            if (api.get_temp)(dev, 0, &mut temp) == NVML_SUCCESS {
                gpu.insert("temp".into(), Value::from(temp as f64));
            }
            let mut util = NvmlUtilization { gpu: 0, memory: 0 };
            if (api.get_util)(dev, &mut util) == NVML_SUCCESS {
                gpu.insert("load".into(), Value::from(util.gpu as f64));
                gpu.insert("memory_load".into(), Value::from(util.memory as f64));
            }
            if !want_details {
                continue;
            }
            let mut name_buf = [0 as c_char; 96];
            if (api.get_name)(dev, name_buf.as_mut_ptr(), name_buf.len() as c_uint) == NVML_SUCCESS
                && let Ok(name) = CStr::from_ptr(name_buf.as_ptr()).to_str()
                && !name.trim().is_empty()
            {
                gpu.insert("name".into(), Value::String(name.trim().to_string()));
            }
            let mut gfx_clk = 0 as c_uint;
            if (api.get_clock)(dev, 0, &mut gfx_clk) == NVML_SUCCESS {
                gpu.insert("mhz".into(), Value::from(gfx_clk as f64));
            }
            let mut mem_clk = 0 as c_uint;
            if (api.get_clock)(dev, 2, &mut mem_clk) == NVML_SUCCESS {
                gpu.insert("memory_mhz".into(), Value::from(mem_clk as f64));
            }
            let mut mem_ok = false;
            if let Some(get_mem_v2) = api.get_mem_v2 {
                let mut mem = NvmlMemoryV2 {
                    version: (std::mem::size_of::<NvmlMemoryV2>() as c_uint) | (2 << 24),
                    total: 0,
                    reserved: 0,
                    free: 0,
                    used: 0,
                };
                if get_mem_v2(dev, &mut mem) == NVML_SUCCESS {
                    gpu.insert("memory_used".into(), Value::from((mem.used as f64 / MIB).round()));
                    gpu.insert("memory_total".into(), Value::from((mem.total as f64 / MIB).round()));
                    mem_ok = true;
                }
            }
            if !mem_ok
                && let Some(get_mem_v1) = api.get_mem_v1
            {
                let mut mem = NvmlMemoryV1 { total: 0, free: 0, used: 0 };
                if get_mem_v1(dev, &mut mem) == NVML_SUCCESS {
                    gpu.insert("memory_used".into(), Value::from((mem.used as f64 / MIB).round()));
                    gpu.insert("memory_total".into(), Value::from((mem.total as f64 / MIB).round()));
                }
            }
            let mut mw = 0 as c_uint;
            if (api.get_power)(dev, &mut mw) == NVML_SUCCESS {
                gpu.insert("watts".into(), Value::from(mw as f64 / 1000.0));
            }
            if let Some(get_fan) = api.get_fan {
                let mut fan = 0 as c_uint;
                if get_fan(dev, &mut fan) == NVML_SUCCESS {
                    gpu.insert("fan_pct".into(), Value::from(fan as f64));
                }
            }
            let mut pstate = -1 as c_int;
            if (api.get_pstate)(dev, &mut pstate) == NVML_SUCCESS && (0..=15).contains(&pstate) {
                gpu.insert("pstate".into(), Value::String(format!("P{pstate}")));
            }
            if want_limits {
                let mut any_supported = false;
                if let Some(f) = api.get_enforced_limit {
                    let mut v = 0 as c_uint;
                    let rc = f(dev, &mut v);
                    if rc == NVML_SUCCESS {
                        gpu.insert("power_limit_enforced".into(), Value::from(v as f64 / 1000.0));
                        any_supported = true;
                    } else if rc != NVML_ERROR_NOT_SUPPORTED {
                        any_supported = true;
                    }
                }
                if let Some(f) = api.get_default_limit {
                    let mut v = 0 as c_uint;
                    let rc = f(dev, &mut v);
                    if rc == NVML_SUCCESS {
                        gpu.insert("power_limit_default".into(), Value::from(v as f64 / 1000.0));
                        any_supported = true;
                    } else if rc != NVML_ERROR_NOT_SUPPORTED {
                        any_supported = true;
                    }
                }
                if let Some(f) = api.get_limit_constraints {
                    let (mut lo, mut hi) = (0 as c_uint, 0 as c_uint);
                    let rc = f(dev, &mut lo, &mut hi);
                    if rc == NVML_SUCCESS {
                        gpu.insert("power_limit_max".into(), Value::from(hi as f64 / 1000.0));
                        any_supported = true;
                    } else if rc != NVML_ERROR_NOT_SUPPORTED {
                        any_supported = true;
                    }
                }
                if !any_supported {
                    limits_unsupported = true;
                }
            }
            if want_reasons {
                if let Some(get_reasons) = api.get_reasons {
                    let mut reasons = 0u64;
                    let rc = get_reasons(dev, &mut reasons);
                    if rc == NVML_SUCCESS {
                        gpu.insert("clock_reasons".into(), Value::from(reasons));
                    } else if rc == NVML_ERROR_NOT_SUPPORTED {
                        reasons_unsupported = true;
                    }
                } else {
                    reasons_unsupported = true;
                }
            }
        }
    }
    if !queried_any {
        return Err(());
    }
    Ok((limits_unsupported, reasons_unsupported))
}

struct FanEntry {
    input_path: PathBuf,
    channel: String,
    label: String,
    source: String,
    max_rpm: Option<i64>,
}

fn filter_shadowed_fans(fans: Vec<FanEntry>) -> Vec<FanEntry> {
    // alienware_wmi and dell_smm expose the same fan channels on Dell/Alienware
    // laptops; drop shadowed dell_smm entries at scan time to avoid extra SMM traps.
    let aw_channels: BTreeSet<String> = fans
        .iter()
        .filter(|f| f.source == "alienware_wmi")
        .map(|f| f.channel.clone())
        .collect();
    fans.into_iter()
        .filter(|f| f.source != "dell_smm" || !aw_channels.contains(&f.channel))
        .collect()
}

struct HwmonCache {
    scanned_at: Instant,
    gpu_hwmons: Vec<(String, PathBuf)>,
    fans: Vec<FanEntry>,
}

impl HwmonCache {
    fn scan(gpu_pcis: &BTreeMap<String, Map<String, Value>>) -> Self {
        let mut gpu_hwmons = Vec::new();
        let mut fans = Vec::new();
        let mut hwmons: Vec<PathBuf> = fs::read_dir("/sys/class/hwmon")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        hwmons.sort();

        for hw in hwmons {
            if let Ok(resolved) = fs::canonicalize(&hw) {
                let matched_pci = resolved
                    .components()
                    .rev()
                    .filter_map(|c| c.as_os_str().to_str())
                    .find(|s| gpu_pcis.contains_key(*s))
                    .map(str::to_string);
                if let Some(pci) = matched_pci {
                    gpu_hwmons.push((pci, hw.clone()));
                }
            }
            let source = read_text(&hw.join("name"))
                .unwrap_or_else(|| hw.file_name().unwrap_or_default().to_string_lossy().into_owned());
            let mut entries: Vec<PathBuf> = fs::read_dir(&hw)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("fan") && n.ends_with("_input"))
                })
                .collect();
            entries.sort();
            for path in entries {
                let fname = path.file_name().unwrap().to_string_lossy();
                let number = fname.split('_').next().unwrap_or("").to_string();
                let label = read_text(&hw.join(format!("{number}_label")))
                    .unwrap_or_else(|| number.clone());
                let max_rpm = read_int(&hw.join(format!("{number}_max")));
                fans.push(FanEntry {
                    input_path: path,
                    channel: number,
                    label,
                    source: source.clone(),
                    max_rpm,
                });
            }
        }
        Self {
            scanned_at: Instant::now(),
            gpu_hwmons,
            fans: filter_shadowed_fans(fans),
        }
    }
}

struct GpuCache {
    scanned_at: Instant,
    templates: BTreeMap<String, Map<String, Value>>,
    intel_cards: BTreeMap<String, Vec<PathBuf>>,
}

impl GpuCache {
    fn scan() -> Self {
        let templates = discover_gpus();
        let mut intel_cards = BTreeMap::new();
        for (pci, gpu) in &templates {
            if gpu.get("vendor").and_then(Value::as_str) == Some("Intel") {
                let dev = PathBuf::from(format!("/sys/bus/pci/devices/{pci}"));
                let mut cards: Vec<PathBuf> = fs::read_dir(dev.join("drm"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .and_then(|n| n.strip_prefix("card"))
                            .is_some_and(|n| n.parse::<u32>().is_ok())
                    })
                    .collect();
                cards.sort();
                intel_cards.insert(pci.clone(), cards);
            }
        }
        Self {
            scanned_at: Instant::now(),
            templates,
            intel_cards,
        }
    }
}

fn policy_values(policies: &[PathBuf], name: &str) -> Vec<String> {
    let set: BTreeSet<String> = policies.iter().filter_map(|p| read_text(&p.join(name))).collect();
    set.into_iter().collect()
}

fn policy_choices(policies: &[PathBuf], name: &str) -> Vec<String> {
    let mut set = BTreeSet::new();
    for line in policy_values(policies, name) {
        for w in line.split_whitespace() {
            set.insert(w.to_string());
        }
    }
    set.into_iter().collect()
}

fn join_opt(v: Vec<String>) -> Option<String> {
    if v.is_empty() { None } else { Some(v.join(", ")) }
}

struct CpuPolicyCache {
    scanned_at: Instant,
    policies: Vec<PathBuf>,
    driver: Option<String>,
    governors: Vec<String>,
    epp_choices: Vec<String>,
    platform_profiles: Vec<String>,
}

impl CpuPolicyCache {
    fn scan() -> Self {
        let mut policies: Vec<PathBuf> = fs::read_dir("/sys/devices/system/cpu/cpufreq")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_prefix("policy"))
                    .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect();
        policies.sort();
        let driver = join_opt(policy_values(&policies, "scaling_driver"));
        let governors = policy_choices(&policies, "scaling_available_governors");
        let epp_choices = policy_choices(&policies, "energy_performance_available_preferences");
        let platform_profiles: Vec<String> = read_text(Path::new("/sys/firmware/acpi/platform_profile_choices"))
            .map(|s| s.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default();
        Self {
            scanned_at: Instant::now(),
            policies,
            driver,
            governors,
            epp_choices,
            platform_profiles,
        }
    }
}

struct SupplyCache {
    scanned_at: Instant,
    entries: Vec<(PathBuf, String, Option<BatteryStatic>)>,
}

impl SupplyCache {
    fn scan() -> Self {
        let mut out = Vec::new();
        let mut entries: Vec<PathBuf> = fs::read_dir("/sys/class/power_supply")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for path in entries {
            if read_text(&path.join("scope")).as_deref() == Some("Device") {
                continue;
            }
            if let Some(kind) = read_text(&path.join("type"))
                && (kind == "Battery" || matches!(kind.as_str(), "Mains" | "Wireless") || kind.starts_with("USB"))
            {
                let static_info = if kind == "Battery" && read_int(&path.join("present")) != Some(0) {
                    Some(BatteryStatic::read(&path))
                } else {
                    None
                };
                out.push((path, kind, static_info));
            }
        }
        Self {
            scanned_at: Instant::now(),
            entries: out,
        }
    }

    fn read(&self) -> ((Vec<Value>, Option<bool>), bool) {
        let mut stale = self.scanned_at.elapsed() >= SUPPLY_TTL;
        let mut batteries = Vec::new();
        let mut online = Vec::new();
        for (path, kind, static_info) in &self.entries {
            if kind == "Battery" {
                let present = read_int(&path.join("present"));
                if present == Some(0) {
                    continue;
                }
                if !path.exists() {
                    stale = true;
                    continue;
                }
                let cached = match static_info {
                    Some(info) => *info,
                    None => {
                        stale = true;
                        BatteryStatic::read(path)
                    }
                };
                batteries.push(sample_battery(path, cached));
            } else if let Some(v) = read_int(&path.join("online")) {
                if matches!(v, 0 | 1) {
                    online.push(v == 1);
                }
            } else {
                stale = true;
            }
        }
        let ac = if online.is_empty() { None } else { Some(online.into_iter().any(|b| b)) };
        ((batteries, ac), stale)
    }
}

fn sample_cpu_with(cache: &CpuPolicyCache) -> Value {
    let cpu = Path::new("/sys/devices/system/cpu");
    let policies = &cache.policies;
    let min_mhz = policies
        .iter()
        .filter_map(|p| read_num(&p.join("scaling_min_freq"), 1000.0))
        .reduce(f64::min);
    let max_mhz = policies
        .iter()
        .filter_map(|p| read_num(&p.join("scaling_max_freq"), 1000.0))
        .reduce(f64::max);
    let disabled = read_int(&cpu.join("intel_pstate/no_turbo"));
    let boost = read_int(&cpu.join("cpufreq/boost"));
    let turbo = match disabled {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => match boost {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => None,
        },
    };
    json!({
        "driver": cache.driver,
        "governor": join_opt(policy_values(policies, "scaling_governor")),
        "epp": join_opt(policy_values(policies, "energy_performance_preference")),
        "platform_profile": read_text(Path::new("/sys/firmware/acpi/platform_profile")),
        "min_mhz": min_mhz,
        "max_mhz": max_mhz,
        "turbo": turbo,
        "governors": cache.governors,
        "epp_choices": cache.epp_choices,
        "platform_profiles": cache.platform_profiles,
    })
}

pub struct Peripherals {
    origin: Instant,
    shared: intel::SharedMemory,
    counters: HashMap<PathBuf, (f64, Option<f64>)>,
    previous: HashMap<PathBuf, (f64, Option<f64>)>,
    retry: f64,
    limits_retry: f64,
    reasons_retry: f64,
    gpu_cache: Option<GpuCache>,
    hwmon_cache: Option<HwmonCache>,
    cpu_cache: Option<CpuPolicyCache>,
    supply_cache: Option<SupplyCache>,
}

impl Default for Peripherals {
    fn default() -> Self {
        Self::new()
    }
}

impl Peripherals {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            shared: intel::SharedMemory::default(),
            counters: HashMap::new(),
            previous: HashMap::new(),
            retry: 0.0,
            limits_retry: 0.0,
            reasons_retry: 0.0,
            gpu_cache: None,
            hwmon_cache: None,
            cpu_cache: None,
            supply_cache: None,
        }
    }

    fn now(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    fn rate(&mut self, path: PathBuf) -> Option<f64> {
        let val = read_num(&path, 1.0);
        let now = self.now();
        let prev = self.previous.get(&path).copied();
        self.counters.insert(path, (now, val));
        if let (Some((start, Some(old))), Some(v)) = (prev, val)
            && v >= old
            && now > start
        {
            return Some((v - old) / (now - start));
        }
        None
    }

    pub fn invalidate_supply(&mut self) {
        self.supply_cache = None;
    }

    fn sample_nvidia(&mut self, devices: &mut BTreeMap<String, Map<String, Value>>, want_details: bool) {
        let has_nv = devices.values().any(|g| {
            g.get("vendor").and_then(Value::as_str) == Some("NVIDIA")
                && g.get("driver").and_then(Value::as_str) == Some("nvidia")
        });
        if !has_nv {
            return;
        }
        let all_active = |devs: &mut BTreeMap<String, Map<String, Value>>| -> bool {
            devs.values_mut()
                .filter(|g| g.get("vendor").and_then(Value::as_str) == Some("NVIDIA"))
                .all(gpu_is_active)
        };
        if !all_active(devices) {
            return;
        }
        let now = self.now();
        let limits = want_details && now >= self.limits_retry;
        let reasons = want_details && now >= self.reasons_retry;
        if let Ok((lim_unsup, rsn_unsup)) = query_nvidia_nvml(devices, want_details, limits, reasons) {
            if lim_unsup {
                self.limits_retry = now + 300.0;
            }
            if rsn_unsup {
                self.reasons_retry = now + 300.0;
            }
            return;
        }
        let mut attempts = vec![(limits, reasons)];
        if reasons {
            attempts.push((limits, false));
        }
        if limits {
            attempts.push((false, reasons));
        }
        if limits && reasons {
            attempts.push((false, false));
        }
        for (idx, (try_limits, try_reasons)) in attempts.into_iter().enumerate() {
            if idx > 0 && !all_active(devices) {
                return;
            }
            if let Ok(output) = smi_query(try_limits, try_reasons) {
                if limits && !try_limits {
                    self.limits_retry = now + 300.0;
                }
                if reasons && !try_reasons {
                    self.reasons_retry = now + 300.0;
                }
                apply_nvidia_rows(devices, &output);
                return;
            }
        }
        self.retry = now + 15.0;
    }

    pub fn sample(&mut self) -> Value {
        self.sample_devices(true)
    }

    /// Automation uses GPU load and temperature only. Skip fans, batteries, AC,
    /// CPU policy reads, per-client GPU memory inventory, and extra NVML fields.
    pub fn sample_for_rules(&mut self) -> Value {
        self.sample_devices(false)
    }

    fn sample_devices(&mut self, include_details: bool) -> Value {
        self.previous = std::mem::take(&mut self.counters);
        let refreshed_gpus = self
            .gpu_cache
            .as_ref()
            .is_none_or(|c| c.scanned_at.elapsed() >= DISCOVERY_TTL);
        if refreshed_gpus {
            self.gpu_cache = Some(GpuCache::scan());
        }
        let mut devices = self.gpu_cache.as_ref().unwrap().templates.clone();
        for gpu in devices.values_mut() {
            if let Some(pci) = gpu.get("pci").and_then(Value::as_str) {
                let st = read_text(&PathBuf::from(format!("/sys/bus/pci/devices/{pci}/power/runtime_status")))
                    .unwrap_or_else(|| "unknown".into());
                gpu.insert("state".into(), Value::String(st));
            }
        }
        if refreshed_gpus
            || self
                .hwmon_cache
                .as_ref()
                .is_none_or(|c| c.scanned_at.elapsed() >= DISCOVERY_TTL)
        {
            self.hwmon_cache = Some(HwmonCache::scan(&devices));
        }

        let mut fans = Vec::new();
        let hwmon_cache = self.hwmon_cache.take().unwrap();
        let mut hwmon_stale = false;
        for (pci, hw) in &hwmon_cache.gpu_hwmons {
            let Some(gpu) = devices.get_mut(pci) else {
                continue;
            };
            if gpu_is_active(gpu) {
                if let Some(t) = read_num(&hw.join("temp1_input"), 1000.0)
                    && (-50.0..=150.0).contains(&t)
                {
                    gpu.insert("temp".into(), Value::from(t));
                }
                let mut pwr = first_num(hw, &["power1_average", "power1_input"], 1e6);
                if pwr.is_none()
                    && let Some(r) = self.rate(hw.join("energy1_input"))
                {
                    pwr = Some(r / 1e6);
                }
                if let Some(p) = pwr
                    && p >= 0.0
                {
                    gpu.insert("watts".into(), Value::from(p));
                }
                for &(k, name) in &[("mhz", "freq1_input"), ("memory_mhz", "freq2_input")] {
                    if let Some(f) = read_num(&hw.join(name), 1e6) {
                        gpu.insert(k.into(), Value::from(f));
                    }
                }
            }
        }
        if include_details {
            for entry in &hwmon_cache.fans {
                let Some(rpm) = read_int(&entry.input_path).filter(|&v| v >= 0) else {
                    if !entry.input_path.exists() {
                        hwmon_stale = true;
                    }
                    continue;
                };
                fans.push(json!({
                    "name": entry.label,
                    "rpm": rpm,
                    "source": entry.source,
                    "max_rpm": entry.max_rpm,
                }));
            }
        }
        if !hwmon_stale {
            self.hwmon_cache = Some(hwmon_cache);
        }

        let gpu_cache = self.gpu_cache.take().unwrap();
        let pcis: Vec<String> = devices.keys().cloned().collect();
        for pci in pcis {
            let dev = PathBuf::from(format!("/sys/bus/pci/devices/{pci}"));
            let active = gpu_is_active(devices.get_mut(&pci).unwrap());
            if !active {
                continue;
            }
            let vendor = devices[&pci]
                .get("vendor")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut intel_active = None;
            if vendor == "Intel" {
                let cards = gpu_cache
                    .intel_cards
                    .get(&pci)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                intel::clocks(&dev, cards.first().map(PathBuf::as_path), devices.get_mut(&pci).unwrap());
                for card in cards {
                    let gt = card.join("gt/gt0");
                    if read_int(&gt.join("rc6_enable")).is_some_and(|v| v != 0)
                        && let Some(r) = self.rate(gt.join("rc6_residency_ms"))
                    {
                        intel_active = Some(round_digits((100.0 - r / 10.0).clamp(0.0, 100.0), 2));
                    }
                }
            }
            let gpu = devices.get_mut(&pci).unwrap();
            if let Some(v) = read_num(&dev.join("gpu_busy_percent"), 1.0) {
                gpu.insert("load".into(), Value::from(v));
            }
            if let Some(v) = read_num(&dev.join("mem_busy_percent"), 1.0) {
                gpu.insert("memory_load".into(), Value::from(v));
            }
            if gpu.get("shared_memory") == Some(&Value::Bool(true)) {
                if include_details {
                    gpu.insert("memory_used".into(), Value::from(self.shared.sample(&pci, &dev)));
                }
            } else {
                if let Some(v) = read_num(&dev.join("mem_info_vram_used"), MIB) {
                    gpu.insert("memory_used".into(), Value::from(v));
                }
                if let Some(v) = read_num(&dev.join("mem_info_vram_total"), MIB) {
                    gpu.insert("memory_total".into(), Value::from(v));
                }
            }
            if vendor == "AMD" {
                for &(k, name) in &[("mhz", "pp_dpm_sclk"), ("memory_mhz", "pp_dpm_mclk")] {
                    if gpu.get(k).is_none_or(Value::is_null)
                        && let Some(f) = read_dpm_mhz(&dev.join(name))
                    {
                        gpu.insert(k.into(), Value::from(f));
                    }
                }
            }

            if let Some(a) = intel_active {
                gpu.insert("active_pct".into(), Value::from(a));
            }
        }
        self.gpu_cache = Some(gpu_cache);

        if self.now() >= self.retry {
            self.sample_nvidia(&mut devices, include_details);
        }

        let (batteries, ac, cpu_info) = if include_details {
            if self.supply_cache.is_none() {
                self.supply_cache = Some(SupplyCache::scan());
            }
            let ((batteries, ac), supply_stale) = self.supply_cache.as_ref().unwrap().read();
            if supply_stale {
                self.supply_cache = Some(SupplyCache::scan());
            }
            if self
                .cpu_cache
                .as_ref()
                .is_none_or(|c| c.scanned_at.elapsed() >= DISCOVERY_TTL)
            {
                self.cpu_cache = Some(CpuPolicyCache::scan());
            }
            let cpu_info = sample_cpu_with(self.cpu_cache.as_ref().unwrap());
            (batteries, ac, cpu_info)
        } else {
            (Vec::new(), None, json!({}))
        };

        let first_bat = batteries.first().cloned().unwrap_or(Value::Null);
        let gpus: Vec<Value> = devices.into_values().map(Value::Object).collect();
        json!({
            "gpus": gpus,
            "fans": fans,
            "ac": ac,
            "cpu": cpu_info,
            "batteries": batteries,
            "battery": first_bat,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_shadowed_fans_drops_only_overlapped_dell_smm_channels() {
        let mk = |channel: &str, source: &str| FanEntry {
            input_path: PathBuf::from(format!("/sys/class/hwmon/hwmon0/{channel}_input")),
            channel: channel.into(),
            label: channel.into(),
            source: source.into(),
            max_rpm: Some(5000),
        };
        let filtered = filter_shadowed_fans(vec![
            mk("fan1", "alienware_wmi"),
            mk("fan1", "dell_smm"),
            mk("fan2", "dell_smm"),
            mk("fan1", "other_hwmon"),
        ]);
        let kept: Vec<(&str, &str)> = filtered
            .iter()
            .map(|f| (f.channel.as_str(), f.source.as_str()))
            .collect();
        assert_eq!(
            kept,
            vec![
                ("fan1", "alienware_wmi"),
                ("fan2", "dell_smm"),
                ("fan1", "other_hwmon"),
            ]
        );
    }

    #[test]
    fn battery_static_reuses_cached_fields_while_live_readings_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let bat = dir.path();
        fs::write(bat.join("status"), "Discharging\n").unwrap();
        fs::write(bat.join("capacity"), "80\n").unwrap();
        fs::write(bat.join("voltage_now"), "12000000\n").unwrap();
        fs::write(bat.join("voltage_min_design"), "11400000\n").unwrap();
        fs::write(bat.join("energy_now"), "40000000\n").unwrap();
        fs::write(bat.join("energy_full"), "50000000\n").unwrap();
        fs::write(bat.join("energy_full_design"), "60000000\n").unwrap();
        fs::write(bat.join("cycle_count"), "12\n").unwrap();
        fs::write(bat.join("charge_control_start_threshold"), "50\n").unwrap();
        fs::write(bat.join("charge_control_end_threshold"), "80\n").unwrap();

        let cached = BatteryStatic::read(bat);
        fs::write(bat.join("capacity"), "79\n").unwrap();
        fs::write(bat.join("charge_control_end_threshold"), "90\n").unwrap();
        let sampled = sample_battery(bat, cached);
        assert_eq!(sampled["percent"], 79.0);
        assert_eq!(sampled["charge_start"], 50);
        assert_eq!(sampled["charge_end"], 80);
        assert_eq!(sampled["cycles"], 12);
        assert_eq!(sampled["full_wh"], 50.0);
        assert_eq!(sampled["design_wh"], 60.0);
    }

    #[test]
    fn sample_for_rules_returns_gpus_without_aux_details() {
        let mut periph = Peripherals::new();
        let sample = periph.sample_for_rules();
        assert!(sample["gpus"].is_array());
        assert_eq!(sample["fans"], json!([]));
        assert_eq!(sample["batteries"], json!([]));
        assert!(sample["battery"].is_null());
        assert!(sample["ac"].is_null());
        assert_eq!(sample["cpu"], json!({}));
    }

    #[test]
    fn repeated_peripheral_samples_close_nvidia_handles_and_keep_fds_stable() {
        let mut periph = Peripherals::new();
        let _first = periph.sample();
        let count = || fs::read_dir("/proc/self/fd").map(|rd| rd.count()).unwrap_or(0);
        let has_nv_dev = || {
            fs::read_dir("/proc/self/fd")
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| fs::read_link(e.path()).ok())
                .any(|p| p.to_string_lossy().starts_with("/dev/nvidia"))
        };
        assert!(!has_nv_dev(), "NVML device descriptor left open after sample");
        let base_fds = count();
        for _ in 0..5 {
            let sample = periph.sample();
            assert!(sample["gpus"].is_array());
            assert!(!has_nv_dev(), "NVML device descriptor left open after sample");
        }
        assert_eq!(count(), base_fds, "FD count changed across repeated samples");
    }
}
