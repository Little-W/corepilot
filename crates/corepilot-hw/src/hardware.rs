// SPDX-License-Identifier: GPL-3.0-only
//! Linux controls for a single Intel Core i7-11800H package.
//!
//! Voltage conversion and OC mailbox encoding adapted from George Whewell's undervolt.py
//! (GPL-2.0-or-later, see LICENSE.undervolt).

use corepilot_protocol::{as_f64_finite, is_cpu_field, is_strict_int, json_eq};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_RATIOS: [u8; 8] = [46, 46, 45, 45, 45, 44, 43, 42];
const OFFSET_MIN_MV: f64 = -200.0;
const OFFSET_MAX_MV: f64 = 50.0;
const FLEX_RATIO: u64 = 0x194;
const OC_LOCK: u64 = 1 << 20;
const MAX_BINS: u8 = 4;
const PLANES: &[(&str, u64)] = &[("core", 0), ("cache", 2), ("gpu", 1), ("uncore", 4)];
const EPP_NAMES: &[&str] = &["performance", "balance_performance", "balance_power", "power", "default"];
const TPL_KEYS: &[&str] = &["pl1", "pl2", "tau", "tau2", "pl1_clamp", "pl2_clamp"];
const MMIO_POWER: &[&str] = &["mmio_pl1", "mmio_pl2"];
const MMIO_LIMITS: &[&str] = &["mmio_pl1", "mmio_pl2", "mmio_tau", "mmio_tau2"];
const BALANCE: &[(&str, &str, u64, u64, u64)] = &[
    ("power_balance_core", "pp0", 0x638, 0x639, 0x63A),
    ("power_balance_gpu", "pp1", 0x640, 0x641, 0x642),
];
const CONFIG_TDP: u64 = 0x64B;
const PLANE_LOCK: u64 = 1 << 31;
const PRIORITY_MASK: u64 = 0x1F;
const DUTIES: &[f64] = &[50.0, 62.5, 75.0, 87.5, 100.0];
const POWER_CTL: u64 = 0x1FC;
const CLOCK_MOD: u64 = 0x19A;
const HWP_REQUEST: u64 = 0x774;
pub(crate) const RATIO_MSR: u64 = 0x1AD;
const TEMP_MSR: u64 = 0x1A2;
const OC_MSR: u64 = 0x150;
const UNITS_MSR: u64 = 0x606;
const POWER_MSR: u64 = 0x610;
const BUSY_BIT: u64 = 1 << 63;
const VMASK: u64 = 0xFFE0_0000;
const POWER_UW: i64 = 125_000;
const TICK_US: i64 = 1_000_000 >> 10; // 976

const CPU_ROOT: &str = "/sys/devices/system/cpu";
const PSTATE_DIR: &str = "/sys/devices/system/cpu/intel_pstate";
const TURBO_PATH: &str = "/sys/devices/system/cpu/intel_pstate/no_turbo";
const RING_DIR: &str = "/sys/devices/system/cpu/intel_uncore_frequency/package_00_die_00";
const RAPL_DIR: &str = "/sys/class/powercap/intel-rapl:0";
const MMIO_DIR: &str = "/sys/class/powercap/intel-rapl-mmio:0";

fn lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn windows_us() -> &'static [i64] {
    static WINS: OnceLock<Vec<i64>> = OnceLock::new();
    WINS.get_or_init(|| {
        let mut out = Vec::new();
        for y in 0..18u32 {
            for f in 0..4i64 {
                let ticks4 = (4 + f) << y;
                if ticks4 % 4 == 0 && ticks4 <= 4 * (1 << 17) {
                    out.push((ticks4 / 4) * TICK_US);
                }
            }
        }
        out
    })
}

pub fn convert_rounded_offset(x: i64) -> u64 {
    0xFFE0_0000 & (((x as u64) & 0xFFF) << 21)
}

pub fn unconvert_rounded_offset(y: u64) -> i64 {
    let x = ((y >> 21) & 0x7FF) as i64;
    if x < 1024 { x } else { -(2048 - x) }
}

pub fn unconvert_offset(y: u64) -> f64 {
    unconvert_rounded_offset(y) as f64 / 1.024
}

fn pack_offset(plane_index: u64, offset: Option<u64>) -> u64 {
    (1 << 63)
        | (plane_index << 40)
        | (1 << 36)
        | (if offset.is_some() { 1 << 32 } else { 0 })
        | offset.unwrap_or(0)
}

fn read_ascii(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

fn read_ascii_io(path: &Path) -> std::io::Result<String> {
    fs::read_to_string(path).map(|s| s.trim().to_string())
}

fn write_ascii(path: &Path, value: &str) -> Result<(), String> {
    let data = format!("{value}\n");
    let mut f = OpenOptions::new().write(true).open(path).map_err(|e| e.to_string())?;
    f.write_all(data.as_bytes())
        .map_err(|_| format!("{} 写入不完整", path.display()))
}

fn check_cpu() -> Result<(), String> {
    let raw = read_ascii(Path::new("/proc/cpuinfo"))?;
    for record in raw.split("\n\n") {
        if record.trim().is_empty() {
            continue;
        }
        let (mut vendor, mut family, mut model, mut phys, mut name) = ("", "", "", "", "");
        for line in record.lines() {
            if let Some((k, v)) = line.split_once(':') {
                match k.trim() {
                    "vendor_id" => vendor = v.trim(),
                    "cpu family" => family = v.trim(),
                    "model" => model = v.trim(),
                    "physical id" => phys = v.trim(),
                    "model name" => name = v.trim(),
                    _ => {}
                }
            }
        }
        if vendor != "GenuineIntel"
            || family != "6"
            || model != "141"
            || phys != "0"
            || !name.contains("i7-11800H")
        {
            return Err("仅支持 Intel Core i7-11800H".into());
        }
    }
    Ok(())
}

fn parse_cpu_list(path: &Path) -> Result<Vec<u32>, String> {
    let raw = read_ascii(path)?;
    let mut cpus = BTreeSet::new();
    for item in raw.split(',') {
        let (lo_s, hi_s) = item.split_once('-').unwrap_or((item, item));
        let lo: u32 = lo_s.parse().map_err(|_| "逻辑处理器编号无效".to_string())?;
        let hi: u32 = hi_s.parse().map_err(|_| "逻辑处理器编号无效".to_string())?;
        if lo > hi || hi >= 16 {
            return Err("逻辑处理器编号超出 i7-11800H 范围".into());
        }
        for c in lo..=hi {
            cpus.insert(c);
        }
    }
    if !cpus.contains(&0) {
        return Err("CPU 0 未在线".into());
    }
    Ok(cpus.into_iter().collect())
}

fn online_cpus() -> Result<Vec<u32>, String> {
    parse_cpu_list(&Path::new(CPU_ROOT).join("online"))
}

fn idle_dir(cpu: u32) -> PathBuf {
    Path::new(CPU_ROOT).join(format!("cpu{cpu}/cpuidle"))
}

fn idle_indices(cpu: u32) -> Result<Vec<usize>, String> {
    let mut idxs = Vec::new();
    for entry in fs::read_dir(idle_dir(cpu)).map_err(|e| e.to_string())?.flatten() {
        let fname = entry.file_name();
        let Some(s) = fname.to_str() else { continue };
        let Some(rest) = s.strip_prefix("state") else { continue };
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = rest.parse::<usize>()
        {
            idxs.push(n);
        }
    }
    idxs.sort_unstable();
    Ok(idxs)
}

fn idle_writable(dir: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(dir.join("disable").to_string_lossy().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[derive(PartialEq, Eq, Clone)]
struct IdleSnapshot {
    names: Vec<String>,
    limit: Option<usize>,
    cpus: Vec<u32>,
    issue: Option<String>,
}

fn idle_snapshot() -> Result<IdleSnapshot, String> {
    let cpus = online_cpus()?;
    let mut names: Option<Vec<String>> = None;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut writable = true;
    for &cpu in &cpus {
        let idxs = idle_indices(cpu)?;
        let expected: Vec<usize> = (0..idxs.len()).collect();
        if idxs.is_empty() || idxs != expected {
            return Err(format!("CPU {cpu} 的空闲状态索引缺失或不连续"));
        }
        let dirs: Vec<PathBuf> = idxs.iter().map(|i| idle_dir(cpu).join(format!("state{i}"))).collect();
        let mut labels = Vec::with_capacity(dirs.len());
        let mut flags = Vec::with_capacity(dirs.len());
        for d in &dirs {
            let lbl = read_ascii(&d.join("name"))?;
            if lbl.is_empty() {
                return Err("逻辑处理器的空闲状态名称或顺序不一致".into());
            }
            labels.push(lbl);
            let fl = read_ascii(&d.join("disable"))?;
            if fl != "0" && fl != "1" {
                return Err(format!("CPU {cpu} 的空闲状态开关无效"));
            }
            flags.push(fl);
        }
        if let Some(ref prev) = names {
            if *prev != labels {
                return Err("逻辑处理器的空闲状态名称或顺序不一致".into());
            }
        } else {
            names = Some(labels);
        }
        rows.push(flags);
        if dirs.len() > 2 && !dirs[2..].iter().all(|d| idle_writable(d)) {
            writable = false;
        }
    }
    let names = names.unwrap_or_default();
    if cpus != online_cpus()? || cpus != parse_cpu_list(&Path::new(CPU_ROOT).join("present"))? {
        return Ok(IdleSnapshot {
            names,
            limit: None,
            cpus,
            issue: Some("部分逻辑处理器离线或在线列表已改变".into()),
        });
    }
    if rows.iter().any(|r| *r != rows[0]) {
        return Ok(IdleSnapshot {
            names,
            limit: None,
            cpus,
            issue: Some("各逻辑处理器启用的空闲状态不一致".into()),
        });
    }
    let flags = &rows[0];
    let limit = flags.iter().enumerate().filter(|(_, f)| f.as_str() == "0").map(|(i, _)| i).max();
    if names.len() < 2
        || names[0] != "POLL"
        || names[1..].iter().any(|n| n == "POLL")
        || flags[0] != "0"
        || flags[1] != "0"
    {
        return Ok(IdleSnapshot {
            names,
            limit,
            cpus,
            issue: Some("必须保留 POLL 和第一个非 POLL 空闲状态".into()),
        });
    }
    let mut sorted = flags.clone();
    sorted.sort();
    if *flags != sorted {
        return Ok(IdleSnapshot {
            names,
            limit,
            cpus,
            issue: Some("已启用的空闲状态不连续".into()),
        });
    }
    if !writable {
        return Ok(IdleSnapshot {
            names,
            limit,
            cpus,
            issue: Some("空闲状态开关缺少写入权限".into()),
        });
    }
    Ok(IdleSnapshot { names, limit, cpus, issue: None })
}

fn rd_cpu(cpu: u32, reg: u64) -> Result<u64, String> {
    let f = OpenOptions::new()
        .read(true)
        .open(format!("/dev/cpu/{cpu}/msr"))
        .map_err(|e| e.to_string())?;
    let mut buf = [0u8; 8];
    let n = f.read_at(&mut buf, reg).map_err(|e| e.to_string())?;
    if n != 8 {
        return Err(format!("MSR 0x{reg:x} 读取不完整"));
    }
    Ok(u64::from_le_bytes(buf))
}

fn wr_cpu(cpu: u32, reg: u64, value: u64) -> Result<(), String> {
    let f = OpenOptions::new()
        .write(true)
        .open(format!("/dev/cpu/{cpu}/msr"))
        .map_err(|e| e.to_string())?;
    let n = f.write_at(&value.to_le_bytes(), reg).map_err(|e| e.to_string())?;
    if n != 8 {
        return Err(format!("MSR 0x{reg:x} 写入不完整"));
    }
    Ok(())
}

fn rd(reg: u64) -> Result<u64, String> {
    rd_cpu(0, reg)
}

fn wr(reg: u64, val: u64) -> Result<(), String> {
    wr_cpu(0, reg, val)
}

fn wait_oc_idle() -> Result<u64, String> {
    let deadline = Instant::now() + Duration::from_millis(50);
    loop {
        let val = rd(OC_MSR)?;
        if (val & BUSY_BIT) == 0 {
            return Ok(val);
        }
        if Instant::now() >= deadline {
            return Err("OC mailbox 等待超时".into());
        }
        thread::sleep(Duration::from_micros(100));
    }
}

fn oc_request(plane: u64, command: u64) -> Result<u64, String> {
    wait_oc_idle()?;
    wr(OC_MSR, command)?;
    let reply = wait_oc_idle()?;
    let status = (reply >> 32) & 0xFF;
    let resp_plane = (reply >> 40) & 0xFF;
    if status != 0 || (resp_plane != 0 && resp_plane != plane) {
        return Err(format!("OC mailbox 电压域 {plane} 状态码 {status}，响应 0x{reply:016x}"));
    }
    Ok(reply & 0xFFFF_FFFF)
}

fn mailbox(plane: u64, data: Option<u64>) -> Result<u64, String> {
    oc_request(plane, pack_offset(plane, data))
}

fn capabilities(plane: u64) -> Result<u64, String> {
    oc_request(plane, BUSY_BIT | (plane << 40) | (1 << 32))
}

fn ratio_limits() -> Result<Vec<u8>, String> {
    let flex = rd(FLEX_RATIO)?;
    if (flex & OC_LOCK) != 0 || (rd(0xCE)? & (1 << 28)) == 0 {
        return Err("固件已锁定睿频倍率".into());
    }
    let caps = capabilities(0)?;
    let ceiling = (caps & 0xFF) as u8;
    if (caps & (1 << 8)) == 0 || ceiling < DEFAULT_RATIOS[0] || ceiling > 0x7F {
        return Err("处理器未提供可调的睿频倍率范围".into());
    }
    let extra = (((flex >> 17) & 7) as u8).min(MAX_BINS);
    Ok(DEFAULT_RATIOS.iter().map(|&r| ceiling.min(r + extra)).collect())
}

fn can_offset(plane: u64, raw: u64) -> Result<bool, String> {
    let mv = unconvert_offset(raw & VMASK);
    Ok((raw & (1 << 20)) == 0
        && (OFFSET_MIN_MV..=OFFSET_MAX_MV).contains(&mv)
        && (rd(FLEX_RATIO)? & OC_LOCK) == 0
        && (capabilities(plane)? & (1 << 10)) != 0)
}

fn policies() -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(Path::new(CPU_ROOT).join("cpufreq")).map_err(|e| e.to_string())?.flatten() {
        let fname = entry.file_name();
        let Some(s) = fname.to_str() else { continue };
        let Some(rest) = s.strip_prefix("policy") else { continue };
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            out.push(entry.path());
        }
    }
    out.sort();
    if out.is_empty() {
        return Err("未找到 cpufreq 策略".into());
    }
    Ok(out)
}

fn read_epp() -> Result<String, String> {
    let mut vals = BTreeSet::new();
    for p in policies()? {
        vals.insert(read_ascii(&p.join("energy_performance_preference"))?);
    }
    if vals.len() != 1 {
        return Err("各个 CPU 策略的 EPP 不一致".into());
    }
    Ok(vals.into_iter().next().unwrap())
}

fn decode_window(code: u64, units: u64) -> f64 {
    let y = code & 31;
    let z = code >> 5;
    let time_unit = 1u64 << ((units >> 16) & 15);
    ((1u64 << y) as f64) * (1.0 + (z as f64) / 4.0) / (time_unit as f64)
}

fn decode_power(raw: u64, units: u64) -> Map<String, Value> {
    let scale = (1u64 << (units & 15)) as f64;
    let mut m = Map::new();
    m.insert("pl1".into(), Value::from((raw & 0x7FFF) as f64 / scale));
    m.insert("pl2".into(), Value::from(((raw >> 32) & 0x7FFF) as f64 / scale));
    m.insert("tau".into(), Value::from(decode_window((raw >> 17) & 127, units)));
    m.insert("tau2".into(), Value::from(decode_window((raw >> 49) & 127, units)));
    m.insert("pl1_enabled".into(), Value::Bool((raw & (1 << 15)) != 0));
    m.insert("pl2_enabled".into(), Value::Bool((raw & (1 << 47)) != 0));
    m.insert("pl1_clamp".into(), Value::Bool((raw & (1 << 16)) != 0));
    m.insert("pl2_clamp".into(), Value::Bool((raw & (1 << 48)) != 0));
    m.insert("pl_locked".into(), Value::Bool((raw & (1 << 63)) != 0));
    m
}

fn power_locked(raw: u64) -> Vec<&'static str> {
    if (raw & (1 << 63)) != 0 {
        let mut all = TPL_KEYS.to_vec();
        all.sort_unstable();
        return all;
    }
    let mut locked = Vec::new();
    if (raw & (1 << 15)) == 0 {
        locked.extend(["pl1", "tau", "pl1_clamp"]);
    }
    if (raw & (1 << 47)) == 0 {
        locked.extend(["pl2", "tau2", "pl2_clamp"]);
    }
    locked
}

fn temperature_from_msr(raw: u64) -> Result<i64, String> {
    let tj = ((raw >> 16) & 255) as i64;
    if tj == 0 {
        return Err("TjMax 无效".into());
    }
    Ok(tj - (((raw >> 24) & 63) as i64))
}

fn temp_locked(raw: u64) -> Result<bool, String> {
    Ok((raw & (1 << 31)) != 0 || (rd(0xCE)? & (1 << 30)) == 0)
}

fn constraint_paths(zone: &Path, prefix: &str) -> Result<BTreeMap<String, PathBuf>, String> {
    if read_ascii(&zone.join("name"))? != "package-0" {
        return Err("未找到 package-0".into());
    }
    let mut paths = BTreeMap::new();
    for index in 0..3 {
        let stem = format!("constraint_{index}_");
        let kind = match read_ascii_io(&zone.join(format!("{stem}name"))) {
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        let pairs: &[(&str, &str)] = match kind.as_str() {
            "long_term" => &[("pl1", "power_limit_uw"), ("tau", "time_window_us")],
            "short_term" => &[("pl2", "power_limit_uw"), ("tau2", "time_window_us")],
            "peak_power" => &[("pl4", "power_limit_uw")],
            _ => &[],
        };
        for &(field, suffix) in pairs {
            let key = if field == "pl4" { "pl4".to_string() } else { format!("{prefix}{field}") };
            if paths.contains_key(&key) {
                return Err(format!("重复的功率约束 {kind}"));
            }
            paths.insert(key, zone.join(format!("{stem}{suffix}")));
        }
    }
    Ok(paths)
}

fn mmio_target(key: &str, value: f64) -> i64 {
    let micro = value * 1_000_000.0;
    if MMIO_POWER.contains(&key) {
        ((micro / POWER_UW as f64).round() as i64) * POWER_UW
    } else {
        *windows_us()
            .iter()
            .min_by(|&&a, &&b| {
                (a as f64 - micro)
                    .abs()
                    .partial_cmp(&(b as f64 - micro).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap()
    }
}

fn mmio_restorable(key: &str, micro: i64) -> bool {
    if MMIO_POWER.contains(&key) {
        (1_000_000..=150_000_000).contains(&micro) && micro % POWER_UW == 0
    } else {
        let min = TICK_US * if key == "mmio_tau" { 1024 } else { 1 };
        micro >= min && windows_us().contains(&micro)
    }
}

fn read_sys_power(
    result: &mut Map<String, Value>,
    warnings: &mut Vec<Value>,
    zone: &Path,
    prefix: &str,
    mut locked: Option<&mut Vec<String>>,
) -> Result<(), String> {
    let paths = constraint_paths(zone, prefix)?;
    let mut mmio_enabled = false;
    if zone == Path::new(MMIO_DIR) {
        let enabled = read_ascii(&zone.join("enabled"))?;
        if enabled != "0" && enabled != "1" {
            return Err("MMIO enabled 数值无效".into());
        }
        mmio_enabled = enabled == "1";
        result.insert("mmio_enabled".into(), Value::Bool(mmio_enabled));
    }
    for (key, path) in paths {
        match read_ascii(&path).and_then(|s| s.parse::<i64>().map_err(|e| e.to_string())) {
            Ok(micro) => {
                result.insert(key.clone(), Value::from(micro as f64 / 1_000_000.0));
                if MMIO_LIMITS.contains(&key.as_str())
                    && let Some(ref mut l) = locked
                    && (!mmio_enabled || !mmio_restorable(&key, micro))
                {
                    l.push(key);
                }
            }
            Err(e) => warnings.push(Value::String(format!("{key} 读取失败，{e}"))),
        }
    }
    Ok(())
}

fn pstate_value(key: &str) -> Result<Value, String> {
    let path = if key == "turbo" {
        PathBuf::from(TURBO_PATH)
    } else {
        Path::new(PSTATE_DIR).join(key)
    };
    let text = read_ascii(&path)?;
    if matches!(key, "min_perf_pct" | "max_perf_pct") {
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
            && let Ok(v) = text.parse::<i64>()
            && (0..=100).contains(&v)
        {
            return Ok(Value::from(v));
        }
    } else if text == "0" || text == "1" {
        return Ok(Value::Bool(text == if key == "turbo" { "0" } else { "1" }));
    }
    Err(format!("{key} 的 sysfs 数值无效"))
}

fn valid_epp_str(s: &str) -> bool {
    if EPP_NAMES.contains(&s) {
        return true;
    }
    if s == "0" {
        return true;
    }
    let b = s.as_bytes();
    (1..=3).contains(&b.len())
        && matches!(b[0], b'1'..=b'9')
        && b[1..].iter().all(u8::is_ascii_digit)
        && s.parse::<u16>().is_ok_and(|n| n <= 255)
}

fn epp_number(policy: &Path) -> Result<i64, String> {
    let text = read_ascii(&policy.join("energy_performance_preference"))?;
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = text.parse::<i64>()
        && n <= 255
    {
        return Ok(n);
    }
    if !EPP_NAMES.contains(&text.as_str()) {
        return Err("EPP 数值无效".into());
    }
    if text == "performance" {
        return Ok(0);
    }
    if text == "power" {
        return Ok(255);
    }
    let pname = policy.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let cpu: u32 = pname
        .strip_prefix("policy")
        .and_then(|s| s.parse().ok())
        .filter(|&c| c < 16)
        .ok_or_else(|| "EPP 策略编号无效".to_string())?;
    Ok(((rd_cpu(cpu, HWP_REQUEST)? >> 24) & 255) as i64)
}

fn bias_path(cpu: u32) -> PathBuf {
    Path::new(CPU_ROOT).join(format!("cpu{cpu}/power/energy_perf_bias"))
}

fn read_bias(cpu: u32) -> Result<i64, String> {
    let v: i64 = read_ascii(&bias_path(cpu))?
        .parse()
        .map_err(|_| "energy_perf_bias 数值无效".to_string())?;
    if !(0..=15).contains(&v) {
        return Err("energy_perf_bias 数值无效".into());
    }
    Ok(v)
}

fn ring_ratio(name: &str) -> Result<i64, String> {
    let khz: i64 = read_ascii(&Path::new(RING_DIR).join(format!("{name}_freq_khz")))?
        .parse()
        .map_err(|_| "Ring 频率无法转换为整数倍率".to_string())?;
    if khz % 100_000 != 0 {
        return Err("Ring 频率无法转换为整数倍率".into());
    }
    let ratio = khz / 100_000;
    if !(1..=127).contains(&ratio) {
        return Err("Ring 频率无法转换为整数倍率".into());
    }
    Ok(ratio)
}

fn ring_range() -> Result<(i64, i64, (i64, i64)), String> {
    let low = 8.max(ring_ratio("initial_min")?);
    let high = 38.min(ring_ratio("initial_max")?);
    let cur_min = ring_ratio("min")?;
    let cur_max = ring_ratio("max")?;
    if !(low <= cur_min && cur_min <= cur_max && cur_max <= high) {
        return Err("当前 Ring 倍率超出可恢复范围".into());
    }
    Ok((low, high, (cur_min, cur_max)))
}

fn clock_pct(raw: u64) -> f64 {
    if (raw & 16) != 0 {
        (raw & 15) as f64 * 6.25
    } else {
        100.0
    }
}

fn clock_state() -> Result<(f64, BTreeMap<u32, u64>), String> {
    let mut raw = BTreeMap::new();
    let mut duties: Vec<f64> = Vec::new();
    for cpu in online_cpus()? {
        let v = rd_cpu(cpu, CLOCK_MOD)?;
        duties.push(clock_pct(v));
        raw.insert(cpu, v);
    }
    let first = *duties.first().ok_or_else(|| "无在线处理器".to_string())?;
    if duties.iter().any(|&d| (d - first).abs() > 1e-9) {
        return Err("各个逻辑处理器的 clock_modulation 不一致".into());
    }
    Ok((first, raw))
}

fn check_ratios(values: &[u8], limits: &[u8]) -> Result<(), String> {
    if values.len() != 8 || limits.len() != 8 {
        return Err("ratios 必须为 8 个符合倍率范围的非递增整数".into());
    }
    for (i, (&v, &lim)) in values.iter().zip(limits.iter()).enumerate() {
        if v < 8 || v > lim {
            return Err("ratios 必须为 8 个符合倍率范围的非递增整数".into());
        }
        if i > 0 && v > values[i - 1] {
            return Err("ratios 必须为 8 个符合倍率范围的非递增整数".into());
        }
    }
    Ok(())
}

/// One byte per active-core count, starting with one active core.
pub fn turbo_ratios() -> Result<[u8; 8], String> {
    rd(RATIO_MSR).map(u64::to_le_bytes)
}

pub fn read_settings() -> Map<String, Value> {
    let _g = lock().lock().unwrap();
    let mut warnings: Vec<Value> = Vec::new();
    let mut locked: Vec<String> = Vec::new();
    let mut result = Map::new();

    if let Err(e) = check_cpu() {
        warnings.push(Value::String(e));
        result.insert("warnings".into(), Value::Array(warnings));
        result.insert("locked".into(), Value::Array(Vec::new()));
        return result;
    }

    match turbo_ratios() {
        Ok(ratios) => {
            result.insert("ratios".into(), Value::Array(ratios.iter().map(|&x| Value::from(x)).collect()));
            match ratio_limits() {
                Ok(limits) => {
                    result.insert("ratio_limits".into(), Value::Array(limits.iter().map(|&x| Value::from(x)).collect()));
                    if let Err(e) = check_ratios(&ratios, &limits) {
                        locked.push("ratios".into());
                        warnings.push(Value::String(e));
                    }
                }
                Err(e) => {
                    locked.push("ratios".into());
                    warnings.push(Value::String(e));
                }
            }
        }
        Err(e) => warnings.push(Value::String(format!("ratios 读取失败，{e}"))),
    }

    match pstate_value("turbo") {
        Ok(v) => { result.insert("turbo".into(), v); }
        Err(e) => warnings.push(Value::String(format!("turbo 读取失败，{e}"))),
    }
    match read_epp() {
        Ok(v) => { result.insert("epp".into(), Value::String(v)); }
        Err(e) => warnings.push(Value::String(format!("epp 读取失败，{e}"))),
    }

    for key in ["min_perf_pct", "max_perf_pct", "hwp_dynamic_boost"] {
        let path = Path::new(PSTATE_DIR).join(key);
        if !path.exists() {
            continue;
        }
        match pstate_value(key) {
            Ok(v) => { result.insert(key.into(), v); }
            Err(e) => warnings.push(Value::String(format!("{key} 读取失败，{e}"))),
        }
    }

    match rd(TEMP_MSR) {
        Ok(temp) => match temperature_from_msr(temp) {
            Ok(t) => {
                result.insert("temp_limit".into(), Value::from(t));
                result.insert("temp_locked".into(), Value::Bool((temp & (1 << 31)) != 0));
                if temp_locked(temp).unwrap_or(true) {
                    locked.push("temp_limit".into());
                }
            }
            Err(e) => {
                locked.push("temp_limit".into());
                warnings.push(Value::String(format!("temp_limit 读取失败，{e}")));
            }
        },
        Err(e) => {
            locked.push("temp_limit".into());
            warnings.push(Value::String(format!("temp_limit 读取失败，{e}")));
        }
    }

    let mut units_opt = None;
    match (rd(UNITS_MSR), rd(POWER_MSR)) {
        (Ok(units), Ok(raw)) => {
            units_opt = Some(units);
            for (k, v) in decode_power(raw, units) {
                result.insert(k, v);
            }
            for k in power_locked(raw) {
                locked.push(k.to_string());
            }
            if (raw & (1 << 63)) != 0 {
                warnings.push(Value::String("固件已锁定封装功率限制".into()));
            }
            if (raw & (1 << 15)) == 0 {
                warnings.push(Value::String("pl1 未启用".into()));
            }
            if (raw & (1 << 47)) == 0 {
                warnings.push(Value::String("pl2 未启用".into()));
            }
        }
        (Err(e), _) | (_, Err(e)) => {
            let mut all = TPL_KEYS.to_vec();
            all.sort_unstable();
            for k in all {
                locked.push(k.to_string());
            }
            warnings.push(Value::String(format!("功率 MSR 不可用，{e}")));
            if let Err(e2) = read_sys_power(&mut result, &mut warnings, Path::new(RAPL_DIR), "", None) {
                warnings.push(Value::String(format!("powercap 读取失败，{e2}")));
            }
        }
    }

    // Power planes PP0/PP1 & Config TDP
    for &(key, prefix, limit_reg, energy_reg, policy_reg) in BALANCE {
        match rd(limit_reg) {
            Ok(lim) => {
                result.insert(format!("{prefix}_enabled"), Value::Bool((lim & (1 << 15)) != 0));
                result.insert(format!("{prefix}_clamp"), Value::Bool((lim & (1 << 16)) != 0));
                let is_l = (lim & PLANE_LOCK) != 0;
                result.insert(format!("{prefix}_locked"), Value::Bool(is_l));
                if is_l {
                    locked.push(key.to_string());
                }
                if let Some(u) = units_opt {
                    result.insert(format!("{prefix}_limit"), Value::from((lim & 0x7FFF) as f64 / (1u64 << (u & 15)) as f64));
                    result.insert(format!("{prefix}_tau"), Value::from(decode_window((lim >> 17) & 127, u)));
                }
            }
            Err(e) => {
                locked.push(key.to_string());
                warnings.push(Value::String(format!("{prefix} 功率限制读取失败，{e}")));
            }
        }
        match rd(policy_reg) {
            Ok(v) => { result.insert(key.into(), Value::from(v & PRIORITY_MASK)); }
            Err(e) => warnings.push(Value::String(format!("{key} 读取失败，{e}"))),
        }
        if let Some(u) = units_opt {
            match rd(energy_reg) {
                Ok(v) => {
                    let count = (v & 0xFFFF_FFFF) as f64;
                    let scale = (1u64 << ((u >> 8) & 31)) as f64;
                    result.insert(format!("{prefix}_energy_j"), Value::from(count / scale));
                }
                Err(e) => warnings.push(Value::String(format!("{prefix} 能量计数读取失败，{e}"))),
            }
        }
    }
    match rd(CONFIG_TDP) {
        Ok(ctrl) => {
            result.insert("tdp_level".into(), Value::from(ctrl & 3));
            result.insert("tdp_locked".into(), Value::Bool((ctrl & (1 << 31)) != 0));
        }
        Err(e) => warnings.push(Value::String(format!("TDP 级别读取失败，{e}"))),
    }

    // Optional readers
    if let Ok(pols) = policies() {
        let vals: Result<Vec<i64>, String> = pols.iter().map(|p| epp_number(p)).collect();
        match vals {
            Ok(vs) if !vs.is_empty() && vs.iter().all(|&x| x == vs[0]) => {
                result.insert("epp_value".into(), Value::from(vs[0]));
            }
            Ok(_) => warnings.push(Value::String("epp_value 读取失败，各个逻辑处理器的 EPP 不一致".into())),
            Err(e) => warnings.push(Value::String(format!("epp_value 读取失败，{e}"))),
        }
    }
    if let Ok(cpus) = online_cpus()
        && bias_path(cpus[0]).exists()
    {
        let vals: Result<Vec<i64>, String> = cpus.iter().map(|&c| read_bias(c)).collect();
        match vals {
            Ok(vs) if !vs.is_empty() && vs.iter().all(|&x| x == vs[0]) => {
                result.insert("energy_perf_bias".into(), Value::from(vs[0]));
            }
            Ok(_) => warnings.push(Value::String("energy_perf_bias 读取失败，各个逻辑处理器的 EPB 不一致".into())),
            Err(e) => warnings.push(Value::String(format!("energy_perf_bias 读取失败，{e}"))),
        }
    }
    match clock_state() {
        Ok((duty, raw_map)) => {
            if !DUTIES.iter().any(|&d| (d - duty).abs() < 1e-9)
                || ((duty - 100.0).abs() < 1e-9 && raw_map.values().any(|&v| (v & 15) != 0))
            {
                locked.push("clock_modulation".into());
            }
            let val = if duty.fract() == 0.0 { Value::from(duty as i64) } else { Value::from(duty) };
            result.insert("clock_modulation".into(), val);
        }
        Err(e) => warnings.push(Value::String(format!("clock_modulation 读取失败，{e}"))),
    }
    if let Ok(v) = rd(0x770) {
        result.insert("speed_shift".into(), Value::Bool((v & 1) != 0));
    }
    if let Ok(v) = rd(0x1A0) {
        result.insert("speedstep".into(), Value::Bool((v & (1 << 16)) != 0));
    }
    match rd(POWER_CTL) {
        Ok(ctrl) => {
            result.insert("c1e".into(), Value::Bool((ctrl & 2) != 0));
            result.insert("bd_prochot".into(), Value::Bool((ctrl & 1) != 0));
        }
        Err(e) => warnings.push(Value::String(format!("POWER_CTL 读取失败，{e}"))),
    }
    if result.get("speed_shift").and_then(Value::as_bool) == Some(true)
        && let Ok(cpus) = online_cpus()
    {
        if let Ok(reqs) = cpus.iter().map(|&c| rd_cpu(c, HWP_REQUEST)).collect::<Result<Vec<_>, _>>() {
            for (k, bit) in [("speed_shift_min", 0u32), ("speed_shift_max", 8u32)] {
                let vals: BTreeSet<u64> = reqs.iter().map(|&r| (r >> bit) & 255).collect();
                if vals.len() == 1 {
                    result.insert(k.into(), Value::from(vals.into_iter().next().unwrap()));
                }
            }
        }
    }
    if Path::new(RING_DIR).exists() {
        match ring_range() {
            Ok((_, _, (rmin, rmax))) => {
                result.insert("ring_min".into(), Value::from(rmin));
                result.insert("ring_max".into(), Value::from(rmax));
            }
            Err(e) => warnings.push(Value::String(format!("Ring 倍率读取失败，{e}"))),
        }
    }
    if Path::new(MMIO_DIR).exists()
        && let Err(e) = read_sys_power(&mut result, &mut warnings, Path::new(MMIO_DIR), "mmio_", Some(&mut locked))
    {
        warnings.push(Value::String(format!("MMIO 功率读取失败，{e}")));
    }

    // cpuidle
    match idle_snapshot() {
        Ok(snap) => {
            result.insert("idle_states".into(), Value::Array(snap.names.into_iter().map(Value::String).collect()));
            if let Some(lim) = snap.limit {
                result.insert("idle_limit".into(), Value::from(lim as i64));
            }
            if let Some(iss) = snap.issue {
                locked.push("idle_limit".into());
                warnings.push(Value::String(format!("idle_limit 不可修改，{iss}")));
            }
        }
        Err(e) => {
            locked.push("idle_limit".into());
            warnings.push(Value::String(format!("idle_limit 不可修改，{e}")));
        }
    }

    // Voltage offsets via OC mailbox
    let mut offsets = Map::new();
    let mut modes = Map::new();
    let mut targets = Map::new();
    let mut vratios = Map::new();
    let mut voltage_locked: Vec<Value> = Vec::new();
    for &(name, plane) in PLANES {
        match mailbox(plane, None) {
            Ok(data) => {
                offsets.insert(name.into(), Value::from(unconvert_offset(data & VMASK)));
                modes.insert(name.into(), Value::String(if (data & (1 << 20)) != 0 { "override" } else { "adaptive" }.into()));
                targets.insert(name.into(), Value::from((((data >> 8) & 0xFFF) as f64) * 1000.0 / 1024.0));
                vratios.insert(name.into(), Value::from(data & 255));
                if !can_offset(plane, data).unwrap_or(false) {
                    voltage_locked.push(Value::String(name.into()));
                }
            }
            Err(e) => {
                voltage_locked.push(Value::String(name.into()));
                warnings.push(Value::String(format!("offsets.{name} 读取失败，{e}")));
                if e.contains("超时") || e.contains("Permission") || e.contains("No such file") {
                    break;
                }
            }
        }
    }
    if !offsets.is_empty() {
        result.insert("offsets".into(), Value::Object(offsets));
        result.insert("voltage_modes".into(), Value::Object(modes));
        result.insert("voltage_targets".into(), Value::Object(targets));
        result.insert("voltage_ratios".into(), Value::Object(vratios));
        result.insert("voltage_locked".into(), Value::Array(voltage_locked));
    }

    result.insert("warnings".into(), Value::Array(warnings));
    result.insert("locked".into(), Value::Array(locked.into_iter().map(Value::String).collect()));
    result
}

fn check_num(key: &str, v: &Value, low: f64, high: f64) -> Result<f64, String> {
    let Some(n) = as_f64_finite(v) else {
        return Err(format!("{key} 必须在 {low} 至 {high} 之间"));
    };
    if n < low || n > high {
        return Err(format!("{key} 必须在 {low} 至 {high} 之间"));
    }
    Ok(n)
}

pub fn validate(patch: &Map<String, Value>) -> Result<(), String> {
    if patch.is_empty() || patch.keys().any(|k| !is_cpu_field(k)) {
        return Err("设置为空或包含未知字段".into());
    }
    if let Some(v) = patch.get("idle_limit")
        && is_strict_int(v).is_none_or(|n| n < 1)
    {
        return Err("idle_limit 必须为正整数".into());
    }
    if let Some(v) = patch.get("ratios") {
        let arr = v.as_array().ok_or_else(|| "ratios 必须为 8 个符合倍率范围的非递增整数".to_string())?;
        let mut vals = Vec::with_capacity(arr.len());
        for item in arr {
            let n = is_strict_int(item)
                .filter(|&x| (0..=255).contains(&x))
                .ok_or_else(|| "ratios 必须为 8 个符合倍率范围的非递增整数".to_string())?;
            vals.push(n as u8);
        }
        let max_lims: Vec<u8> = DEFAULT_RATIOS.iter().map(|&r| r + MAX_BINS).collect();
        check_ratios(&vals, &max_lims)?;
    }
    for (k, hi) in [("pl1", 150.0), ("pl2", 150.0), ("tau", 128.0)] {
        if let Some(v) = patch.get(k) {
            check_num(k, v, 1.0, hi)?;
        }
    }
    if let Some(v) = patch.get("temp_limit")
        && is_strict_int(v).is_none_or(|t| !(70..=100).contains(&t))
    {
        return Err("temp_limit 必须为 70 至 100 的整数".into());
    }
    if let Some(v) = patch.get("tau2") {
        check_num("tau2", v, 1.0 / 1024.0, 128.0)?;
    }
    for &k in MMIO_POWER {
        if let Some(v) = patch.get(k) {
            check_num(k, v, 1.0, 150.0)?;
        }
    }
    for (k, min) in [("mmio_tau", 1.0), ("mmio_tau2", 1.0 / 1024.0)] {
        if let Some(v) = patch.get(k) {
            let exact_min = mmio_target(k, min) as f64 / 1_000_000.0;
            if as_f64_finite(v).is_none_or(|x| (x - exact_min).abs() > 1e-12) {
                check_num(k, v, min, 128.0)?;
            }
        }
    }
    for k in ["turbo", "hwp_dynamic_boost", "pl1_clamp", "pl2_clamp", "c1e"] {
        if let Some(v) = patch.get(k)
            && !v.is_boolean()
        {
            return Err(format!("{k} 必须为布尔值"));
        }
    }
    for k in ["min_perf_pct", "max_perf_pct"] {
        if let Some(v) = patch.get(k)
            && is_strict_int(v).is_none_or(|n| !(0..=100).contains(&n))
        {
            return Err(format!("{k} 必须为 0 至 100 的整数"));
        }
    }
    let min_p = patch.get("min_perf_pct").and_then(is_strict_int).unwrap_or(0);
    let max_p = patch.get("max_perf_pct").and_then(is_strict_int).unwrap_or(100);
    if min_p > max_p {
        return Err("min_perf_pct 不得高于 max_perf_pct".into());
    }
    for (k, lo, hi) in [
        ("ring_min", 8, 38),
        ("ring_max", 8, 38),
        ("energy_perf_bias", 0, 15),
        ("epp_value", 0, 255),
        ("power_balance_core", 0, 31),
        ("power_balance_gpu", 0, 31),
    ] {
        if let Some(v) = patch.get(k)
            && is_strict_int(v).is_none_or(|n| n < lo || n > hi)
        {
            return Err(format!("{k} 必须为 {lo} 至 {hi} 的整数"));
        }
    }
    if let Some(v) = patch.get("clock_modulation")
        && as_f64_finite(v).is_none_or(|d| !DUTIES.iter().any(|&x| (x - d).abs() < 1e-9))
    {
        return Err("clock_modulation 必须为 50、62.5、75、87.5 或 100".into());
    }
    if let Some(v) = patch.get("epp") {
        if patch.contains_key("epp_value") {
            return Err("epp 和 epp_value 只能设置一项".into());
        }
        if v.as_str().is_none_or(|s| !valid_epp_str(s)) {
            return Err("不支持此 EPP".into());
        }
    }
    if let Some(v) = patch.get("offsets") {
        let obj = v.as_object().ok_or_else(|| "电压域为空或无效".to_string())?;
        if obj.is_empty() || obj.keys().any(|k| !PLANES.iter().any(|&(p, _)| p == k)) {
            return Err("电压域为空或无效".into());
        }
        for (k, mv) in obj {
            check_num(k, mv, OFFSET_MIN_MV, OFFSET_MAX_MV)?;
        }
    }
    Ok(())
}

struct Change {
    name: String,
    read: Box<dyn Fn() -> Result<Value, String>>,
    write: Box<dyn Fn(&Value) -> Result<(), String>>,
    old: Value,
    new: Value,
}

impl Change {
    fn verify(&self, expected: &Value) -> Result<(), String> {
        let actual = (self.read)()?;
        if expected.as_str() == Some("default") && actual.as_str().is_some_and(valid_epp_str) {
            return Ok(());
        }
        if !json_eq(&actual, expected) {
            return Err(format!("{} 回读不符，预期 {expected}，读取到 {actual}", self.name));
        }
        Ok(())
    }
}

fn reg_change(name: &str, reg: u64, raw: u64, mask: u64, target: u64) -> Change {
    Change {
        name: name.to_string(),
        read: Box::new(move || rd(reg).map(Value::from)),
        write: Box::new(move |val| {
            let v = val.as_u64().ok_or_else(|| "寄存器值无效".to_string())?;
            let cur = rd(reg)?;
            wr(reg, (cur & !mask) | (v & mask))
        }),
        old: Value::from(raw),
        new: Value::from((raw & !mask) | (target & mask)),
    }
}

fn set_pstate(key: &str, value: &Value) -> Result<(), String> {
    let text = if key == "turbo" {
        if value.as_bool().unwrap_or(false) { "0" } else { "1" }.to_string()
    } else if key == "hwp_dynamic_boost" {
        if value.as_bool().unwrap_or(false) { "1" } else { "0" }.to_string()
    } else {
        value.as_i64().unwrap_or(0).to_string()
    };
    let path = if key == "turbo" {
        PathBuf::from(TURBO_PATH)
    } else {
        Path::new(PSTATE_DIR).join(key)
    };
    write_ascii(&path, &text)?;
    let actual = pstate_value(key)?;
    if !json_eq(&actual, value) {
        return Err(format!("{key} 回读不符，预期 {value}，读取到 {actual}"));
    }
    Ok(())
}

fn write_performance(target: &Value) -> Result<(), String> {
    let obj = target.as_object().ok_or_else(|| "pstate 目标无效".to_string())?;
    if let Some(tv) = obj.get("turbo")
        && !json_eq(&pstate_value("turbo")?, tv)
    {
        set_pstate("turbo", tv)?;
    }
    let mut cur = BTreeMap::new();
    for k in ["min_perf_pct", "max_perf_pct"] {
        if obj.contains_key(k) {
            cur.insert(k, pstate_value(k)?);
        }
    }
    let tmin = obj.get("min_perf_pct").and_then(Value::as_i64).unwrap_or(0);
    let cmax = cur.get("max_perf_pct").and_then(Value::as_i64).unwrap_or(100);
    let order = if tmin > cmax {
        ["max_perf_pct", "min_perf_pct"]
    } else {
        ["min_perf_pct", "max_perf_pct"]
    };
    for k in order {
        if let (Some(cv), Some(tv)) = (cur.get(k), obj.get(k))
            && !json_eq(cv, tv)
        {
            set_pstate(k, tv)?;
        }
    }
    Ok(())
}

fn plan_changes(patch: &Map<String, Value>) -> Result<Vec<Change>, String> {
    let mut changes = Vec::new();
    if let Some(v) = patch.get("ratios") {
        let limits = ratio_limits()?;
        let raw = rd(RATIO_MSR)?;
        check_ratios(&raw.to_le_bytes(), &limits)?;
        let arr: Vec<u8> = v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u8).collect();
        check_ratios(&arr, &limits)?;
        let target = u64::from_le_bytes(arr.try_into().unwrap());
        changes.push(reg_change("ratios", RATIO_MSR, raw, u64::MAX, target));
    }
    if TPL_KEYS.iter().any(|&k| patch.contains_key(k)) {
        let raw = rd(POWER_MSR)?;
        let units = rd(UNITS_MSR)?;
        let pl = power_locked(raw);
        if pl.iter().any(|&k| patch.contains_key(k)) {
            return Err("所选封装功率限制已锁定或关闭".into());
        }
        let scale = (1u64 << (units & 15)) as f64;
        let current = decode_power(raw, units);
        if patch.contains_key("pl1") || patch.contains_key("pl2") {
            let p1 = patch.get("pl1").and_then(Value::as_f64).unwrap_or_else(|| current["pl1"].as_f64().unwrap());
            let p2 = patch.get("pl2").and_then(Value::as_f64).unwrap_or_else(|| current["pl2"].as_f64().unwrap());
            if p1 > p2 {
                return Err("PL1 不得高于 PL2".into());
            }
        }
        let mut target = 0u64;
        let mut mask = 0u64;
        for (k, shift) in [("pl1", 0u32), ("pl2", 32u32)] {
            if let Some(val) = patch.get(k).and_then(Value::as_f64) {
                let code = (val * scale).round() as i64;
                if !(1..=0x7FFF).contains(&code) {
                    return Err(format!("{k} 超出可编码范围"));
                }
                mask |= 0x7FFFu64 << shift;
                target |= (code as u64) << shift;
            }
        }
        for (k, shift) in [("tau", 17u32), ("tau2", 49u32)] {
            if let Some(val) = patch.get(k).and_then(Value::as_f64) {
                let code = (0..128u64)
                    .min_by(|&a, &b| {
                        let wa = decode_window(a, units);
                        let wb = decode_window(b, units);
                        (wa - val)
                            .abs()
                            .partial_cmp(&(wb - val).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| wa.partial_cmp(&wb).unwrap_or(std::cmp::Ordering::Equal))
                    })
                    .unwrap();
                mask |= 127u64 << shift;
                target |= code << shift;
            }
        }
        for (k, bit) in [("pl1_clamp", 16u32), ("pl2_clamp", 48u32)] {
            if let Some(b) = patch.get(k).and_then(Value::as_bool) {
                mask |= 1u64 << bit;
                if b {
                    target |= 1u64 << bit;
                }
            }
        }
        changes.push(reg_change("PL1/PL2", POWER_MSR, raw, mask, target));
    }
    for &(key, prefix, limit_reg, _, policy_reg) in BALANCE {
        if let Some(priority) = patch.get(key).and_then(Value::as_u64) {
            if (rd(limit_reg)? & PLANE_LOCK) != 0 {
                return Err(format!("{prefix} 功率权重已锁定"));
            }
            let old = rd(policy_reg)?;
            let new = (old & !PRIORITY_MASK) | (priority & PRIORITY_MASK);
            let pfx = prefix.to_string();
            changes.push(Change {
                name: key.to_string(),
                read: Box::new(move || rd(policy_reg).map(Value::from)),
                write: Box::new(move |v| {
                    let val = v.as_u64().unwrap();
                    let cur = rd(policy_reg)?;
                    if (rd(limit_reg)? & PLANE_LOCK) != 0 {
                        return Err(format!("{pfx} 功率权重已锁定"));
                    }
                    wr(policy_reg, (cur & !PRIORITY_MASK) | (val & PRIORITY_MASK))
                }),
                old: Value::from(old),
                new: Value::from(new),
            });
        }
    }
    if MMIO_LIMITS.iter().any(|&k| patch.contains_key(k)) {
        let paths = constraint_paths(Path::new(MMIO_DIR), "mmio_")?;
        if read_ascii(&Path::new(MMIO_DIR).join("enabled"))? != "1" {
            return Err("MMIO 封装功率限制未启用".into());
        }
        let keys: BTreeSet<&str> = MMIO_LIMITS.iter().copied().filter(|k| patch.contains_key(*k)).collect();
        let has_pwr = keys.iter().any(|k| MMIO_POWER.contains(k));
        let mut required = keys.clone();
        if has_pwr {
            required.extend(MMIO_POWER);
        }
        if required.iter().any(|k| !paths.contains_key(*k)) {
            return Err("MMIO 功率约束不可用".into());
        }
        let mut old = BTreeMap::new();
        for &k in &required {
            let v: i64 = read_ascii(&paths[k])?.parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
            old.insert(k, v);
        }
        let mut new = BTreeMap::new();
        for &k in &keys {
            if !mmio_restorable(k, old[k]) {
                return Err(format!("{k} 原值无法通过 sysfs 精确恢复"));
            }
            new.insert(k, mmio_target(k, patch[k].as_f64().unwrap()));
        }
        let mut order = vec!["mmio_pl1", "mmio_pl2"];
        if has_pwr {
            if old["mmio_pl1"] > old["mmio_pl2"] {
                return Err("当前 MMIO PL1 高于 PL2，无法按顺序恢复".into());
            }
            let p1 = patch.get("mmio_pl1").and_then(Value::as_f64).unwrap_or(old["mmio_pl1"] as f64 / 1e6);
            let p2 = patch.get("mmio_pl2").and_then(Value::as_f64).unwrap_or(old["mmio_pl2"] as f64 / 1e6);
            if p1 > p2 {
                return Err("MMIO PL1 不得高于 PL2".into());
            }
            if *new.get("mmio_pl1").unwrap_or(&old["mmio_pl1"]) > old["mmio_pl2"] {
                order.reverse();
            }
        }
        order.extend(["mmio_tau", "mmio_tau2"]);
        for k in order {
            if !keys.contains(k) {
                continue;
            }
            let p = paths[k].clone();
            let p_read = p.clone();
            let other_key = if k == "mmio_pl1" { Some("mmio_pl2") } else if k == "mmio_pl2" { Some("mmio_pl1") } else { None };
            let other_path = other_key.and_then(|ok| paths.get(ok).cloned());
            let ks = k.to_string();
            changes.push(Change {
                name: ks.clone(),
                read: Box::new(move || {
                    read_ascii(&p_read)?
                        .parse::<i64>()
                        .map(Value::from)
                        .map_err(|e| e.to_string())
                }),
                write: Box::new(move |val| {
                    let v = val.as_i64().unwrap();
                    let cur = constraint_paths(Path::new(MMIO_DIR), "mmio_")?;
                    if read_ascii(&Path::new(MMIO_DIR).join("enabled"))? != "1" || cur.get(&ks) != Some(&p) {
                        return Err(format!("{ks} 的 MMIO 约束已改变"));
                    }
                    if let (Some(ok), Some(op)) = (other_key, &other_path) {
                        if cur.get(ok) != Some(op) {
                            return Err(format!("{ok} 的 MMIO 约束已改变"));
                        }
                        let peer: i64 = read_ascii(op)?.parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
                        if (ks == "mmio_pl1" && v > peer) || (ks == "mmio_pl2" && v < peer) {
                            return Err("MMIO 功率限制已改变，PL1 不得高于 PL2".into());
                        }
                    }
                    write_ascii(&p, &v.to_string())
                }),
                old: Value::from(old[k]),
                new: Value::from(new[k]),
            });
        }
    }
    if patch.contains_key("ring_min") || patch.contains_key("ring_max") {
        let (low, high, (old_min, old_max)) = ring_range()?;
        let new_min = patch.get("ring_min").and_then(Value::as_i64).unwrap_or(old_min);
        let new_max = patch.get("ring_max").and_then(Value::as_i64).unwrap_or(old_max);
        if !(low <= new_min && new_min <= new_max && new_max <= high) {
            return Err(format!("Ring 倍率必须满足 {low} ≤ 最小值 ≤ 最大值 ≤ {high}"));
        }
        let mut bounds = vec![("min", old_min, new_min), ("max", old_max, new_max)];
        if new_min > old_max {
            bounds.reverse();
        }
        for (name, o, n) in bounds {
            let key = format!("ring_{name}");
            if patch.contains_key(&key) {
                let p = Path::new(RING_DIR).join(format!("{name}_freq_khz"));
                let nm = name.to_string();
                changes.push(Change {
                    name: key,
                    read: Box::new(move || ring_ratio(&nm).map(Value::from)),
                    write: Box::new(move |val| write_ascii(&p, &(val.as_i64().unwrap() * 100_000).to_string())),
                    old: Value::from(o),
                    new: Value::from(n),
                });
            }
        }
    }
    if let Some(c1e) = patch.get("c1e").and_then(Value::as_bool) {
        let raw = rd(POWER_CTL)?;
        changes.push(reg_change("c1e", POWER_CTL, raw, 2, if c1e { 2 } else { 0 }));
    }
    if let Some(duty) = patch.get("clock_modulation").and_then(Value::as_f64) {
        let (old, values) = clock_state()?;
        if !DUTIES.iter().any(|&d| (d - old).abs() < 1e-9)
            || ((old - 100.0).abs() < 1e-9 && values.values().any(|&v| (v & 15) != 0))
        {
            return Err("当前时钟调制设置无法通过百分比准确恢复".into());
        }
        let code: u64 = if (duty - 100.0).abs() < 1e-9 {
            0
        } else {
            16 | ((duty / 6.25).round() as u64)
        };
        for (cpu, raw) in values {
            changes.push(Change {
                name: format!("CPU {cpu} clock_modulation"),
                read: Box::new(move || rd_cpu(cpu, CLOCK_MOD).map(Value::from)),
                write: Box::new(move |val| {
                    let cur = rd_cpu(cpu, CLOCK_MOD)?;
                    wr_cpu(cpu, CLOCK_MOD, (cur & !31) | (val.as_u64().unwrap() & 31))
                }),
                old: Value::from(raw),
                new: Value::from((raw & !31) | code),
            });
        }
    }
    if let Some(temp_limit) = patch.get("temp_limit").and_then(Value::as_i64) {
        let raw = rd(TEMP_MSR)?;
        let _ = temperature_from_msr(raw)?;
        let tj = ((raw >> 16) & 255) as i64;
        let delta = tj - temp_limit;
        if !(0..=63).contains(&delta) {
            return Err("温度上限超出 TCC 可设置范围".into());
        }
        if temp_locked(raw)? {
            return Err("温度上限已锁定".into());
        }
        changes.push(reg_change("temp_limit", TEMP_MSR, raw, 63u64 << 24, (delta as u64) << 24));
    }
    if ["turbo", "min_perf_pct", "max_perf_pct"].iter().any(|&k| patch.contains_key(k)) {
        let mut old = Map::new();
        if patch.contains_key("turbo") {
            old.insert("turbo".into(), pstate_value("turbo")?);
        }
        let limits_req = patch.contains_key("min_perf_pct") || patch.contains_key("max_perf_pct");
        let switching = old.get("turbo") != patch.get("turbo");
        if limits_req || switching {
            for k in ["min_perf_pct", "max_perf_pct"] {
                let p = Path::new(PSTATE_DIR).join(k);
                if p.exists() {
                    old.insert(k.into(), pstate_value(k)?);
                } else if limits_req {
                    return Err(format!("无法读取 {k}，无法检查性能范围"));
                }
            }
        }
        let tmin = patch.get("min_perf_pct").or_else(|| old.get("min_perf_pct")).and_then(Value::as_i64).unwrap_or(0);
        let tmax = patch.get("max_perf_pct").or_else(|| old.get("max_perf_pct")).and_then(Value::as_i64).unwrap_or(100);
        if tmin > tmax {
            return Err("min_perf_pct 不得高于 max_perf_pct".into());
        }
        if !switching {
            old.retain(|k, _| patch.contains_key(k));
        }
        let mut new = Map::new();
        for (k, v) in &old {
            new.insert(k.clone(), patch.get(k).cloned().unwrap_or_else(|| v.clone()));
        }
        let read_keys: Vec<String> = old.keys().cloned().collect();
        changes.push(Change {
            name: "intel_pstate".into(),
            read: Box::new(move || {
                let mut m = Map::new();
                for k in &read_keys {
                    m.insert(k.clone(), pstate_value(k)?);
                }
                Ok(Value::Object(m))
            }),
            write: Box::new(write_performance),
            old: Value::Object(old),
            new: Value::Object(new),
        });
    }
    if let Some(boost) = patch.get("hwp_dynamic_boost") {
        let old = pstate_value("hwp_dynamic_boost")?;
        changes.push(Change {
            name: "hwp_dynamic_boost".into(),
            read: Box::new(|| pstate_value("hwp_dynamic_boost")),
            write: Box::new(|v| set_pstate("hwp_dynamic_boost", v)),
            old,
            new: boost.clone(),
        });
    }
    if patch.contains_key("epp") || patch.contains_key("epp_value") {
        let target_str = if let Some(s) = patch.get("epp").and_then(Value::as_str) {
            s.to_string()
        } else {
            patch["epp_value"].as_i64().unwrap().to_string()
        };
        let pols = policies()?;
        let online = online_cpus()?;
        let pol_names: BTreeSet<String> = pols.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        let cpu_names: BTreeSet<String> = online.iter().map(|c| format!("policy{c}")).collect();
        if pol_names != cpu_names {
            return Err("EPP 策略与在线处理器不一致".into());
        }
        let is_num = !target_str.is_empty() && target_str.bytes().all(|b| b.is_ascii_digit());
        for policy in pols {
            let path = policy.join("energy_performance_preference");
            if is_num {
                let drv = read_ascii(&policy.join("scaling_driver"))?;
                if !matches!(drv.as_str(), "intel_pstate" | "intel_cpufreq") {
                    return Err("数值 EPP 需要 Intel P-state 驱动".into());
                }
                let original = read_ascii(&path)?;
                let old = epp_number(&policy)?;
                let p_read = policy.clone();
                let p_write = path.clone();
                changes.push(Change {
                    name: path.to_string_lossy().into_owned(),
                    read: Box::new(move || epp_number(&p_read).map(Value::from)),
                    write: Box::new(move |val| {
                        let v = val.as_i64().unwrap();
                        let text = if v == old && EPP_NAMES.contains(&original.as_str()) && original != "default" {
                            original.clone()
                        } else {
                            v.to_string()
                        };
                        write_ascii(&p_write, &text)
                    }),
                    old: Value::from(old),
                    new: Value::from(target_str.parse::<i64>().unwrap()),
                });
            } else {
                let avail_s = read_ascii(&policy.join("energy_performance_available_preferences"))?;
                if !avail_s.split_whitespace().any(|c| c == target_str) {
                    return Err(format!("{} 不支持此 EPP", policy.file_name().unwrap().to_string_lossy()));
                }
                let old = read_ascii(&path)?;
                if !valid_epp_str(&old) {
                    return Err(format!("{} 当前 EPP 无法恢复", policy.file_name().unwrap().to_string_lossy()));
                }
                let p_read = path.clone();
                let p_write = path.clone();
                changes.push(Change {
                    name: path.to_string_lossy().into_owned(),
                    read: Box::new(move || read_ascii(&p_read).map(Value::String)),
                    write: Box::new(move |val| write_ascii(&p_write, val.as_str().unwrap())),
                    old: Value::String(old),
                    new: Value::String(target_str.clone()),
                });
            }
        }
    }
    if let Some(epb) = patch.get("energy_perf_bias").and_then(Value::as_i64) {
        for cpu in online_cpus()? {
            let p = bias_path(cpu);
            let old = read_bias(cpu)?;
            let p_write = p.clone();
            changes.push(Change {
                name: p.to_string_lossy().into_owned(),
                read: Box::new(move || read_bias(cpu).map(Value::from)),
                write: Box::new(move |val| write_ascii(&p_write, &val.as_i64().unwrap().to_string())),
                old: Value::from(old),
                new: Value::from(epb),
            });
        }
    }
    if let Some(offs) = patch.get("offsets").and_then(Value::as_object) {
        for (name, mv_val) in offs {
            let mv = mv_val.as_f64().unwrap();
            let plane = PLANES.iter().find(|&&(p, _)| p == name.as_str()).unwrap().1;
            let raw = mailbox(plane, None)?;
            if !can_offset(plane, raw)? {
                return Err(format!("{name} 当前电压模式或偏移无法安全恢复"));
            }
            let min_steps = (OFFSET_MIN_MV * 1.024) as i64;
            let max_steps = (OFFSET_MAX_MV * 1.024) as i64;
            let steps = ((mv * 1.024).round() as i64).clamp(min_steps, max_steps);
            let encoded = convert_rounded_offset(steps);
            let target = (raw & !VMASK) | encoded;
            let nm = name.clone();
            changes.push(Change {
                name: nm.clone(),
                read: Box::new(move || mailbox(plane, None).map(Value::from)),
                write: Box::new(move |val| {
                    let cur = mailbox(plane, None)?;
                    if ((cur ^ raw) & !VMASK) != 0 {
                        return Err(format!("{nm} 电压控制参数已改变"));
                    }
                    mailbox(plane, Some(val.as_u64().unwrap()))?;
                    Ok(())
                }),
                old: Value::from(raw),
                new: Value::from(target),
            });
        }
    }
    Ok(changes)
}

fn idle_changes(snap: &IdleSnapshot, target: usize) -> Result<Vec<Change>, String> {
    if let Some(ref iss) = snap.issue {
        return Err(iss.clone());
    }
    if target >= snap.names.len() {
        return Err(format!("idle_limit 必须在 1 至 {} 之间", snap.names.len() - 1));
    }
    let old = snap.limit.ok_or_else(|| "无法读取当前空闲状态".to_string())?;
    let disabling = target < old;
    let indices: Vec<usize> = if disabling {
        ((target + 1)..=old).rev().collect()
    } else {
        ((old + 1)..=target).collect()
    };
    let mut out = Vec::new();
    for i in indices {
        let label = snap.names[i].clone();
        for &cpu in &snap.cpus {
            let dir = idle_dir(cpu).join(format!("state{i}"));
            let dis = dir.join("disable");
            let dis_read = dis.clone();
            let lbl = label.clone();
            out.push(Change {
                name: dis.to_string_lossy().into_owned(),
                read: Box::new(move || read_ascii(&dis_read).map(Value::String)),
                write: Box::new(move |val| {
                    if read_ascii(&dir.join("name"))? != lbl {
                        return Err(format!("{} 的空闲状态名称已改变", dir.display()));
                    }
                    write_ascii(&dis, val.as_str().unwrap())
                }),
                old: Value::String(if disabling { "0" } else { "1" }.into()),
                new: Value::String(if disabling { "1" } else { "0" }.into()),
            });
        }
    }
    Ok(out)
}

pub fn apply_settings(patch: &Map<String, Value>) -> Result<(), String> {
    validate(patch)?;
    let _g = lock().lock().unwrap();
    check_cpu()?;
    let per_cpu = ["epp", "epp_value", "energy_perf_bias", "clock_modulation", "idle_limit"]
        .iter()
        .any(|&k| patch.contains_key(k));
    let online = if per_cpu { Some(online_cpus()?) } else { None };
    let mut changes = Vec::new();
    let idle_before = if let Some(lim) = patch.get("idle_limit").and_then(Value::as_u64) {
        let snap = idle_snapshot()?;
        changes.extend(idle_changes(&snap, lim as usize)?);
        Some((snap, lim as usize))
    } else {
        None
    };
    changes.extend(plan_changes(patch)?);

    let mut attempted: Vec<usize> = Vec::new();
    let res: Result<(), String> = (|| {
        if let Some(ref on) = online
            && online_cpus()? != *on
        {
            return Err("在线处理器列表已改变".into());
        }
        if let Some((ref snap, _)) = idle_before
            && idle_snapshot()? != *snap
        {
            return Err("cpuidle 空闲状态已改变".into());
        }
        for (i, ch) in changes.iter().enumerate() {
            if json_eq(&ch.old, &ch.new) {
                continue;
            }
            ch.verify(&ch.old)?;
            attempted.push(i);
            (ch.write)(&ch.new)?;
            ch.verify(&ch.new)?;
        }
        for ch in &changes {
            ch.verify(&ch.new)?;
        }
        if let Some((ref snap, lim)) = idle_before {
            let expected = IdleSnapshot {
                names: snap.names.clone(),
                limit: Some(lim),
                cpus: online.clone().unwrap_or_default(),
                issue: None,
            };
            if idle_snapshot()? != expected {
                return Err("cpuidle 空闲状态回读不符".into());
            }
        }
        if let Some(ref on) = online
            && online_cpus()? != *on
        {
            return Err("在线处理器列表已改变".into());
        }
        Ok(())
    })();

    if let Err(err) = res {
        let mut failures = Vec::new();
        for idx in attempted.into_iter().rev() {
            let ch = &changes[idx];
            let r: Result<(), String> = (|| {
                let unchanged = (ch.read)().map(|v| json_eq(&v, &ch.old)).unwrap_or(false);
                if !unchanged {
                    (ch.write)(&ch.old)?;
                }
                ch.verify(&ch.old)
            })();
            if let Err(f) = r {
                failures.push(format!("{} {f}", ch.name));
            }
        }
        let details = if failures.is_empty() {
            String::new()
        } else {
            format!("，回滚失败 {}", failures.join("，"))
        };
        return Err(format!("设置失败，{err}{details}"));
    }
    Ok(())
}
