// SPDX-License-Identifier: GPL-3.0-only
//! Read-only Linux CPU telemetry. Reuse one Telemetry instance across samples.

use corepilot_protocol::round_digits;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CORE_MODELS: &[u32] = &[
    0x4E, 0x5E, 0x8E, 0x9E, 0xA5, 0xA6, 0x7D, 0x7E, 0x8C, 0x8D, 0xA7, 0x97, 0x9A, 0xB7, 0xBA, 0xBF,
];
const TIGER_LAKE: &[u32] = &[0x8C, 0x8D];
const CORE_STATES: &[(&str, u64)] = &[("C1", 0x660), ("C3", 0x3FC), ("C6", 0x3FD), ("C7", 0x3FE)];
const PKG_STATES: &[(&str, u64)] = &[
    ("C2", 0x60D), ("C3", 0x3F8), ("C6", 0x3F9), ("C7", 0x3FA),
    ("C8", 0x630), ("C9", 0x631), ("C10", 0x632),
];
const LIMIT_MSRS: &[(&str, u64)] = &[("CORE", 0x64F), ("GPU", 0x6B0), ("RING", 0x6B1)];
const DOMAINS: &[&str] = &["package", "core", "uncore", "dram", "psys"];

fn read_str(path: &Path) -> String {
    fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn read_i64(path: &Path) -> Option<i64> {
    read_str(path).parse().ok()
}

fn read_u64(path: &Path) -> Option<u64> {
    read_str(path).parse().ok()
}

fn read_msr(file: &File, addr: u64) -> Option<u64> {
    let mut buf = [0u8; 8];
    match file.read_at(&mut buf, addr) {
        Ok(8) => Some(u64::from_le_bytes(buf)),
        _ => None,
    }
}

fn reason_table(domain: &str) -> &'static [(u32, &'static str)] {
    match domain {
        "CORE" => &[
            (0, "外部 PROCHOT 信号"),
            (1, "处理器温度限制"),
            (4, "处理器驻留状态限制"),
            (5, "平均温度限制"),
            (6, "稳压器温度限制"),
            (7, "稳压器电流限制"),
            (8, "电气或其他限制"),
            (10, "封装或平台功耗限制（PL1）"),
            (11, "封装或平台功耗限制（PL2/PL3）"),
            (12, "多核睿频上限"),
            (13, "睿频切换限制"),
        ],
        "GPU" => &[
            (0, "外部 PROCHOT 信号"),
            (1, "核显温度限制"),
            (5, "平均温度限制"),
            (6, "稳压器温度限制"),
            (7, "稳压器电流限制"),
            (8, "电气或其他限制"),
            (10, "封装或平台功耗限制（PL1）"),
            (11, "封装或平台功耗限制（PL2/PL3）"),
            (12, "核显频率低于目标频率"),
        ],
        _ => &[
            (0, "外部 PROCHOT 信号"),
            (1, "环形总线温度限制"),
            (5, "平均温度限制"),
            (6, "稳压器温度限制"),
            (7, "稳压器电流限制"),
            (8, "电气或其他限制"),
            (10, "封装或平台功耗限制（PL1）"),
            (11, "封装或平台功耗限制（PL2/PL3）"),
        ],
    }
}

fn decode_reason(domain: &str, raw: Option<u64>) -> Value {
    let bits = raw.unwrap_or(0);
    let table = reason_table(domain);
    let decode = |mask: u64| -> Vec<Value> {
        table
            .iter()
            .filter(|&&(bit, _)| (mask & (1u64 << bit)) != 0)
            .map(|&(_, label)| Value::String(label.into()))
            .collect()
    };
    json!({
        "raw": raw,
        "active": decode(bits),
        "logged": decode(bits >> 16),
    })
}

fn decode_limits(thermal: u64, reasons: u64) -> Vec<Value> {
    let mut out: Vec<Value> = reason_table("CORE")
        .iter()
        .filter(|&&(bit, _)| (reasons & (1u64 << bit)) != 0)
        .map(|&(_, label)| Value::String(label.into()))
        .collect();
    if (thermal & 1) != 0 && (reasons & 2) == 0 {
        out.push(Value::String("处理器温度限制".into()));
    }
    if (thermal & (1 << 10)) != 0 && (reasons & (3 << 10)) == 0 {
        out.push(Value::String("功耗限制".into()));
    }
    if (thermal & (1 << 12)) != 0 && (reasons & (1 << 7)) == 0 {
        out.push(Value::String("电流限制".into()));
    }
    out
}

fn read_ticks() -> BTreeMap<u32, (u64, u64)> {
    let mut result = BTreeMap::new();
    let content = read_str(Path::new("/proc/stat"));
    for line in content.lines() {
        let mut iter = line.split_whitespace();
        let Some(head) = iter.next() else { continue };
        let Some(rest) = head.strip_prefix("cpu") else { continue };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(cpu) = rest.parse::<u32>() else { continue };
        let nums: Vec<u64> = iter.take(8).filter_map(|s| s.parse().ok()).collect();
        if nums.len() < 4 {
            continue;
        }
        let total: u64 = nums.iter().sum();
        let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
        result.insert(cpu, (total, total.saturating_sub(idle)));
    }
    result
}

fn read_topology(cpus: &BTreeMap<u32, (u64, u64)>) -> BTreeMap<(Option<i64>, i64), Vec<u32>> {
    let mut groups: BTreeMap<(Option<i64>, i64), Vec<u32>> = BTreeMap::new();
    for &cpu in cpus.keys() {
        let root = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}/topology"));
        let pkg = read_i64(&root.join("physical_package_id"));
        let Some(core) = read_i64(&root.join("core_id")).filter(|&c| c >= 0) else {
            continue;
        };
        groups.entry((pkg, core)).or_default().push(cpu);
    }
    groups
}

fn is_word_cpu(s: &str) -> bool {
    let normalized = s.replace('_', " ").to_ascii_lowercase();
    normalized.split(|c: char| !c.is_ascii_alphanumeric()).any(|tok| {
        tok.strip_prefix("cpu")
            .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn read_sensors() -> (
    BTreeMap<i64, Option<f64>>,
    BTreeMap<(i64, i64), Option<f64>>,
    BTreeMap<i64, f64>,
    Option<i64>,
    Vec<Option<f64>>,
) {
    let mut packages = BTreeMap::new();
    let mut cores = BTreeMap::new();
    let mut targets = BTreeMap::new();
    let mut extra_temps = Vec::new();
    let mut fan = None;

    let hwmon_root = Path::new("/sys/class/hwmon");
    let mut hwmons: Vec<PathBuf> = fs::read_dir(hwmon_root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("hwmon")))
        .collect();
    hwmons.sort();

    for hw in hwmons {
        if fan.is_none() {
            let mut fan_labels: Vec<PathBuf> = fs::read_dir(&hw)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("fan") && n.ends_with("_label"))
                })
                .collect();
            fan_labels.sort();
            for label in fan_labels {
                if is_word_cpu(&read_str(&label)) {
                    let fname = label.file_name().unwrap().to_string_lossy().replace("label", "input");
                    if let Some(rpm) = read_i64(&hw.join(fname))
                        && rpm >= 0
                    {
                        fan = Some(rpm);
                        break;
                    }
                }
            }
        }
        let driver = read_str(&hw.join("name"));
        if !matches!(driver.as_str(), "coretemp" | "k10temp" | "zenpower") {
            continue;
        }
        let mut readings: BTreeMap<String, Option<f64>> = BTreeMap::new();
        let mut tlabels: Vec<PathBuf> = fs::read_dir(&hw)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("temp") && n.ends_with("_label"))
            })
            .collect();
        tlabels.sort();
        for label in tlabels {
            let name = read_str(&label);
            let fname = label.file_name().unwrap().to_string_lossy();
            let input_p = hw.join(fname.replace("label", "input"));
            let val = read_i64(&input_p).map(|v| v as f64 / 1000.0);
            if driver == "coretemp"
                && let Some(idx_s) = name.strip_prefix("Package id ")
                && let Ok(idx) = idx_s.parse::<i64>()
            {
                let crit_p = hw.join(fname.replace("label", "crit"));
                if let Some(crit) = read_i64(&crit_p)
                    && crit > 0
                {
                    targets.insert(idx, crit as f64 / 1000.0);
                }
            }
            if !name.is_empty() {
                readings.insert(name, val);
            }
        }
        if driver != "coretemp" {
            extra_temps.push(readings.get("Tdie").copied().flatten());
            continue;
        }
        let pkg_entry = readings.iter().find_map(|(name, &val)| {
            let idx = name.strip_prefix("Package id ")?.parse::<i64>().ok()?;
            Some((idx, val))
        });
        if let Some((index, val)) = pkg_entry {
            packages.insert(index, val);
            for (name, &cval) in &readings {
                if let Some(rest) = name.strip_prefix("Core ")
                    && let Ok(cid) = rest.parse::<i64>()
                {
                    cores.insert((index, cid), cval);
                }
            }
        }
    }
    (packages, cores, targets, fan, extra_temps)
}

fn read_supply() -> (Option<bool>, Option<f64>) {
    let mut online = Vec::new();
    let mut batteries = Vec::new();
    let root = Path::new("/sys/class/power_supply");
    let mut entries: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for src in entries {
        if read_str(&src.join("scope")) == "Device" {
            continue;
        }
        let kind = read_str(&src.join("type"));
        if kind == "Battery" && read_i64(&src.join("present")) != Some(0) {
            if let Some(cap) = read_i64(&src.join("capacity"))
                && (0..=100).contains(&cap)
            {
                batteries.push(cap as f64);
            }
        } else if kind == "Mains" || kind.starts_with("USB") {
            if let Some(v) = read_i64(&src.join("online"))
                && matches!(v, 0 | 1)
            {
                online.push(v == 1);
            }
        }
    }
    let ac = if online.is_empty() {
        None
    } else {
        Some(online.into_iter().any(|b| b))
    };
    let bat = if batteries.is_empty() {
        None
    } else {
        Some(round_digits(batteries.iter().sum::<f64>() / batteries.len() as f64, 1))
    };
    (ac, bat)
}

#[derive(Clone)]
struct EnergySample {
    source: String,
    value: u64,
    span: Option<u64>,
    unit: f64,
}

type EnergyMap = BTreeMap<(Option<i64>, &'static str), EnergySample>;

fn read_powercap() -> (EnergyMap, Vec<Value>) {
    let mut energy = EnergyMap::new();
    let mut constraints = Vec::new();
    let mut parents: HashMap<String, i64> = HashMap::new();
    let root = Path::new("/sys/class/powercap");
    let mut zones: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains(':')))
        .collect();
    zones.sort_by(|a, b| {
        let na = a.file_name().unwrap().to_string_lossy();
        let nb = b.file_name().unwrap().to_string_lossy();
        (na.contains("mmio"), na.matches(':').count(), na.to_string())
            .cmp(&(nb.contains("mmio"), nb.matches(':').count(), nb.to_string()))
    });

    for zone in zones {
        let zname = zone.file_name().unwrap().to_string_lossy().into_owned();
        let name = read_str(&zone.join("name"));
        let key: (Option<i64>, &'static str) = if let Some(rest) = name.strip_prefix("package-")
            && let Ok(pkg) = rest.parse::<i64>()
        {
            parents.insert(zname.clone(), pkg);
            (Some(pkg), "package")
        } else if matches!(name.as_str(), "core" | "uncore" | "dram") {
            let parent = zname.rsplit_once(':').map(|(p, _)| p).unwrap_or("");
            let Some(&pkg) = parents.get(parent) else { continue };
            let dom = match name.as_str() {
                "core" => "core",
                "uncore" => "uncore",
                _ => "dram",
            };
            (Some(pkg), dom)
        } else if name == "psys" {
            (None, "psys")
        } else {
            continue;
        };

        let mut cnames: Vec<PathBuf> = fs::read_dir(&zone)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("constraint_") && n.ends_with("_name"))
            })
            .collect();
        cnames.sort();
        for cpath in cnames {
            let prefix = cpath
                .file_name()
                .unwrap()
                .to_string_lossy()
                .strip_suffix("name")
                .unwrap()
                .to_string();
            let uw = read_i64(&zone.join(format!("{prefix}power_limit_uw")));
            let us = read_i64(&zone.join(format!("{prefix}time_window_us")));
            constraints.push(json!({
                "zone": zname,
                "package": key.0,
                "domain": key.1,
                "name": read_str(&cpath),
                "watts": uw.map(|v| v as f64 / 1e6),
                "seconds": us.map(|v| v as f64 / 1e6),
            }));
        }
        if energy.contains_key(&key) {
            continue;
        }
        if let Some(val) = read_u64(&zone.join("energy_uj")) {
            let span = read_u64(&zone.join("max_energy_range_uj"));
            energy.insert(
                key,
                EnergySample {
                    source: zone.to_string_lossy().into_owned(),
                    value: val,
                    span,
                    unit: 1e-6,
                },
            );
        }
    }
    (energy, constraints)
}

fn calc_watts(prev: Option<&EnergySample>, curr: &EnergySample, elapsed: f64) -> Option<f64> {
    let old = prev?;
    if elapsed <= 0.0 || old.source != curr.source || old.span != curr.span || old.unit != curr.unit {
        return None;
    }
    let delta = if curr.value >= old.value {
        (curr.value - old.value) as f64
    } else {
        let span = curr.span? as f64;
        if span <= 0.0 || !((old.value as f64) > span * 0.9 && (curr.value as f64) < span * 0.1) {
            return None;
        }
        (curr.value as f64 - old.value as f64) + span
    };
    Some(round_digits(delta * curr.unit / elapsed, 3))
}

fn read_frequency(cpu: u32) -> Option<f64> {
    let root = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq"));
    for name in ["cpuinfo_avg_freq", "scaling_cur_freq", "cpuinfo_cur_freq"] {
        if let Some(v) = read_i64(&root.join(name))
            && v > 0
        {
            return Some(v as f64 / 1000.0);
        }
    }
    None
}

fn summarize(
    cpus: &[u32],
    deltas: &HashMap<u32, (u64, u64)>,
    cycles: &HashMap<u32, (u64, f64)>,
    fallback: &HashMap<u32, Option<f64>>,
) -> (Option<f64>, Option<f64>, bool) {
    let total: u64 = cpus.iter().filter_map(|c| deltas.get(c).map(|d| d.0)).sum();
    let busy: u64 = cpus.iter().filter_map(|c| deltas.get(c).map(|d| d.1)).sum();
    let load = if total > 0 {
        Some(round_digits(100.0 * busy as f64 / total as f64, 1))
    } else {
        None
    };
    if !cpus.is_empty() && cpus.iter().all(|c| cycles.contains_key(c)) {
        let seconds: f64 = cpus.iter().map(|c| cycles[c].1).sum();
        let a_sum: f64 = cpus.iter().map(|c| cycles[c].0 as f64).sum();
        let mhz = if seconds > 0.0 {
            Some(round_digits(a_sum / seconds / 1e6, 1))
        } else {
            None
        };
        return (load, mhz, seconds > 0.0);
    }
    let weighted: Vec<(f64, u64)> = cpus
        .iter()
        .filter_map(|c| {
            let f = fallback.get(c).copied().flatten()?;
            let w = deltas.get(c).map(|d| d.1).unwrap_or(0);
            Some((f, w))
        })
        .collect();
    let weight: u64 = weighted.iter().map(|&(_, w)| w).sum();
    let mhz = if weight > 0 {
        let sum: f64 = weighted.iter().map(|&(f, w)| f * w as f64).sum();
        Some(round_digits(sum / weight as f64, 1))
    } else if !weighted.is_empty() && total == 0 {
        let sum: f64 = weighted.iter().map(|&(f, _)| f).sum();
        Some(round_digits(sum / weighted.len() as f64, 1))
    } else {
        None
    };
    (load, mhz, false)
}

fn state_msrs(scope: &str, model: Option<u32>) -> Vec<(&'static str, u64)> {
    let table = if scope == "core" { CORE_STATES } else { PKG_STATES };
    if model.is_some_and(|m| TIGER_LAKE.contains(&m)) {
        return table
            .iter()
            .copied()
            .filter(|&(k, _)| scope != "core" || k != "C3")
            .collect();
    }
    let events = PathBuf::from(format!("/sys/bus/event_source/devices/cstate_{scope}/events"));
    table
        .iter()
        .copied()
        .filter(|&(k, _)| !read_str(&events.join(format!("{}-residency", k.to_ascii_lowercase()))).is_empty())
        .collect()
}

fn percent_opt(value: Option<f64>, total: Option<f64>) -> Option<f64> {
    let (v, t) = (value?, total?);
    if t <= 0.0 || v > 1.01 * t {
        return None;
    }
    Some(round_digits((100.0 * v / t).min(100.0), 2))
}

fn num_val(v: Option<f64>) -> Value {
    match v {
        None => Value::Null,
        Some(f) if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f <= (i64::MAX as f64) => {
            Value::from(f as i64)
        }
        Some(f) => Value::from(f),
    }
}

fn thermal_fields(status: Option<u64>, target: Option<f64>, fallback: Option<f64>) -> (Option<f64>, Option<f64>, Option<f64>, Option<u64>) {
    let mut dts = status
        .filter(|&s| (s & (1u64 << 31)) != 0)
        .map(|s| ((s >> 16) & 0x7F) as f64);
    let temp = match (target, dts) {
        (Some(t), Some(d)) => Some(t - d),
        _ => fallback,
    };
    if dts.is_none()
        && let (Some(t), Some(cur)) = (target, temp)
        && cur <= t
    {
        dts = Some(round_digits(t - cur, 3));
    }
    (temp, target, dts, status)
}

fn throttle_info(cpu: u32, scope: &str) -> Value {
    let root = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}/thermal_throttle"));
    json!({
        "count": read_i64(&root.join(format!("{scope}_throttle_count"))),
        "total_time_ms": read_i64(&root.join(format!("{scope}_throttle_total_time_ms"))),
        "max_time_ms": read_i64(&root.join(format!("{scope}_throttle_max_time_ms"))),
    })
}

#[derive(Default, Clone)]
struct ThreadRegs {
    time: Option<f64>,
    a: Option<u64>,
    m: Option<u64>,
    thermal: Option<u64>,
    perf: Option<u64>,
    mod_reg: Option<u64>,
}

#[derive(Default, Clone)]
struct CoreRegs {
    tsc: Option<u64>,
    states: BTreeMap<&'static str, Option<u64>>,
}

#[derive(Default, Clone)]
struct PkgRegs {
    limits: BTreeMap<&'static str, Option<u64>>,
    thermal: Option<u64>,
    ratio: u64,
    turbo_ratios: Option<[u8; 8]>,
    target: Option<u64>,
    tsc: Option<u64>,
    time: Option<f64>,
    states: BTreeMap<&'static str, Option<u64>>,
}

#[derive(Default)]
struct HwSnapshot {
    threads: HashMap<u32, ThreadRegs>,
    cores: HashMap<(Option<i64>, i64), CoreRegs>,
    pkgs: HashMap<i64, PkgRegs>,
}

pub struct Telemetry {
    pub model: Option<String>,
    intel: bool,
    core_model: bool,
    tiger: bool,
    cc: Vec<(&'static str, u64)>,
    pc: Vec<(&'static str, u64)>,
    aperf: bool,
    pln: bool,
    origin: Instant,
    ticks: BTreeMap<u32, (u64, u64)>,
    last: HwSnapshot,
    energy: EnergyMap,
    last_time: f64,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl Telemetry {
    pub fn new() -> Self {
        let raw = read_str(Path::new("/proc/cpuinfo"));
        let first = raw.split("\n\n").next().unwrap_or("");
        let mut info = HashMap::new();
        for line in first.lines() {
            if let Some((k, v)) = line.split_once(':') {
                info.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        let model_name = info
            .get("model name")
            .or_else(|| info.get("Hardware"))
            .filter(|s| !s.is_empty())
            .cloned();
        let intel = info.get("vendor_id").map(String::as_str) == Some("GenuineIntel")
            && info.get("cpu family").map(String::as_str) == Some("6");
        let model = if intel {
            info.get("model").and_then(|s| s.parse::<u32>().ok())
        } else {
            None
        };
        let core_model = model.is_some_and(|m| CORE_MODELS.contains(&m));
        let tiger = model.is_some_and(|m| TIGER_LAKE.contains(&m));
        let cc = if core_model { state_msrs("core", model) } else { Vec::new() };
        let pc = if core_model { state_msrs("pkg", model) } else { Vec::new() };
        let flags: BTreeSet<&str> = info
            .get("flags")
            .map(|s| s.split_whitespace().collect())
            .unwrap_or_default();
        Self {
            model: model_name,
            intel,
            core_model,
            tiger,
            cc,
            pc,
            aperf: flags.contains("aperfmperf"),
            pln: flags.contains("pln"),
            origin: Instant::now(),
            ticks: BTreeMap::new(),
            last: HwSnapshot::default(),
            energy: EnergyMap::new(),
            last_time: 0.0,
        }
    }

    fn monotonic(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    fn read_pkg_energy(&self, file: &File, pkg: i64, energy: &mut EnergyMap) {
        let addrs: &[(&'static str, u64)] = if self.tiger {
            &[("package", 0x611), ("core", 0x639), ("uncore", 0x641), ("psys", 0x64D)]
        } else {
            &[("package", 0x611)]
        };
        let mut units: Option<u64> = None;
        for &(name, addr) in addrs {
            let key = (if name == "psys" { None } else { Some(pkg) }, name);
            if energy.contains_key(&key) {
                continue;
            }
            if units.is_none() {
                units = read_msr(file, 0x606);
                if units.is_none() {
                    break;
                }
            }
            if let Some(raw) = read_msr(file, addr) {
                let shift = ((units.unwrap() >> 8) & 31) as i32;
                let unit = 2.0_f64.powi(-shift);
                energy.insert(
                    key,
                    EnergySample {
                        source: "msr".into(),
                        value: raw & 0xFFFF_FFFF,
                        span: Some(1u64 << 32),
                        unit,
                    },
                );
            }
        }
    }

    fn read_hardware(&self, topology: &BTreeMap<u32, (Option<i64>, Option<i64>)>, energy: &mut EnergyMap) -> HwSnapshot {
        let mut snap = HwSnapshot::default();
        if !(self.intel || self.aperf) {
            return snap;
        }
        for (&cpu, &(pkg, core)) in topology {
            let Ok(file) = File::open(format!("/dev/cpu/{cpu}/msr")) else {
                continue;
            };
            let mut tr = ThreadRegs::default();
            if self.aperf {
                tr.time = Some(self.monotonic());
                tr.a = read_msr(&file, 0xE8);
                tr.m = read_msr(&file, 0xE7);
            }
            if self.intel {
                tr.thermal = read_msr(&file, 0x19C);
            }
            if self.core_model {
                tr.perf = read_msr(&file, 0x198);
                tr.mod_reg = read_msr(&file, 0x19A);
                if let Some(cid) = core {
                    let ckey = (pkg, cid);
                    snap.cores.entry(ckey).or_insert_with(|| {
                        let tsc = read_msr(&file, 0x10);
                        let mut states = BTreeMap::new();
                        for &(k, addr) in &self.cc {
                            states.insert(k, read_msr(&file, addr));
                        }
                        CoreRegs { tsc, states }
                    });
                }
                if let Some(pid) = pkg {
                    snap.pkgs.entry(pid).or_insert_with(|| {
                        let mut limits = BTreeMap::new();
                        for &(d, addr) in LIMIT_MSRS {
                            limits.insert(d, read_msr(&file, addr));
                        }
                        let thermal = read_msr(&file, 0x1B1);
                        let ratio = ((read_msr(&file, 0xCE).unwrap_or(0)) >> 8) & 0xFF;
                        let target = read_msr(&file, 0x1A2);
                        let before = self.monotonic();
                        let tsc = read_msr(&file, 0x10);
                        let time = Some((before + self.monotonic()) / 2.0);
                        let mut states = BTreeMap::new();
                        for &(k, addr) in &self.pc {
                            states.insert(k, read_msr(&file, addr));
                        }
                        self.read_pkg_energy(&file, pid, energy);
                        let turbo_ratios = if self.tiger {
                            read_msr(&file, crate::hardware::RATIO_MSR).map(u64::to_le_bytes)
                        } else {
                            None
                        };
                        PkgRegs { limits, thermal, ratio, turbo_ratios, target, tsc, time, states }
                    });
                }
            }
            snap.threads.insert(cpu, tr);
        }
        snap
    }

    pub fn sample(&mut self) -> Value {
        let ticks = read_ticks();
        let groups = read_topology(&ticks);
        let mut topology: BTreeMap<u32, (Option<i64>, Option<i64>)> = BTreeMap::new();
        for (&(pkg, core), siblings) in &groups {
            for &cpu in siblings {
                topology.insert(cpu, (pkg, Some(core)));
            }
        }
        for &cpu in ticks.keys() {
            topology.entry(cpu).or_insert((None, None));
        }
        let mut ids: BTreeSet<i64> = groups.keys().filter_map(|&(p, _)| p).collect();
        let (mut energy, constraints) = read_powercap();
        let now = self.monotonic();
        let snap = self.read_hardware(&topology, &mut energy);
        for &(pkg, dom) in energy.keys() {
            if dom == "package"
                && let Some(p) = pkg
            {
                ids.insert(p);
            }
        }
        let elapsed = now - self.last_time;
        let mut watts_map: BTreeMap<(Option<i64>, &'static str), Option<f64>> = BTreeMap::new();
        for (&k, v) in &energy {
            watts_map.insert(k, calc_watts(self.energy.get(&k), v, elapsed));
        }
        let mut total_power = Map::new();
        for &dom in &DOMAINS[..4] {
            let vals: Vec<Option<f64>> = ids.iter().map(|&p| watts_map.get(&(Some(p), dom)).copied().flatten()).collect();
            let sum = if !vals.is_empty() && vals.iter().all(Option::is_some) {
                Some(round_digits(vals.into_iter().map(Option::unwrap).sum(), 3))
            } else {
                None
            };
            total_power.insert(dom.into(), sum.map(Value::from).unwrap_or(Value::Null));
        }
        total_power.insert(
            "psys".into(),
            watts_map.get(&(None, "psys")).copied().flatten().map(Value::from).unwrap_or(Value::Null),
        );

        let mut deltas = HashMap::new();
        let mut cycles = HashMap::new();
        let mut c0_map = HashMap::new();
        for (&cpu, &(total, busy)) in &ticks {
            if let Some(&(t, b)) = self.ticks.get(&cpu)
                && total > t
                && busy >= b
                && (busy - b) <= (total - t)
            {
                deltas.insert(cpu, (total - t, busy - b));
            }
            if let (Some(curr), Some(prev)) = (snap.threads.get(&cpu), self.last.threads.get(&cpu))
                && let (Some(cm), Some(pm)) = (curr.m, prev.m)
                && cm >= pm
            {
                let m = cm - pm;
                let a = match (curr.a, prev.a) {
                    (Some(ca), Some(pa)) if ca >= pa => Some(ca - pa),
                    _ => None,
                };
                let pkg = topology[&cpu].0;
                let ratio = pkg.and_then(|p| snap.pkgs.get(&p)).map(|r| r.ratio).unwrap_or(0);
                let base = if ratio > 0 {
                    Some(ratio * 100_000)
                } else {
                    read_u64(&PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/base_frequency")))
                };
                if let Some(base_khz) = base
                    && base_khz > 0
                {
                    let seconds = m as f64 / (base_khz as f64 * 1000.0);
                    let dt = match (curr.time, prev.time) {
                        (Some(ct), Some(pt)) if ct >= pt => Some(ct - pt),
                        _ => None,
                    };
                    if let Some(c0) = percent_opt(Some(seconds), dt) {
                        c0_map.insert(cpu, c0);
                        if let Some(av) = a
                            && (av != 0) == (m != 0)
                        {
                            cycles.insert(cpu, (av, seconds));
                        }
                    }
                }
            }
        }
        let all_cpus: Vec<u32> = ticks.keys().copied().collect();
        let fallback: HashMap<u32, Option<f64>> = if cycles.len() == ticks.len() {
            HashMap::new()
        } else {
            all_cpus.iter().map(|&c| (c, read_frequency(c))).collect()
        };
        let (load, mhz, precise) = summarize(&all_cpus, &deltas, &cycles, &fallback);
        let (pkg_temps, core_temps, sensor_targets, fan, extra_temps) = read_sensors();
        let (ac, battery) = read_supply();

        let mut packages = Vec::new();
        let mut pkg_targets: HashMap<i64, Option<f64>> = HashMap::new();
        let mut thermal_bits = 0u64;
        let mut reason_bits = 0u64;
        let mut limits_available = false;

        for &p in &ids {
            let regs = snap.pkgs.get(&p);
            let last = self.last.pkgs.get(&p);
            let tjmax_raw = regs.and_then(|r| r.target).map(|t| (t >> 16) & 0xFF).unwrap_or(0);
            let target = if tjmax_raw > 0 {
                Some(tjmax_raw as f64)
            } else {
                sensor_targets.get(&p).copied()
            };
            let (temp, tjmax, dts, thermal_raw) =
                thermal_fields(regs.and_then(|r| r.thermal), target, pkg_temps.get(&p).copied().flatten());
            pkg_targets.insert(p, tjmax);
            let offset = if self.tiger && tjmax_raw > 0 {
                regs.and_then(|r| r.target).map(|t| ((t >> 24) & 63) as f64)
            } else {
                None
            };
            let tcc = match (target, offset) {
                (Some(t), Some(o)) => Some(t - o),
                _ => None,
            };
            let cpu0 = topology.iter().find_map(|(&c, &(pp, _))| (pp == Some(p)).then_some(c));
            let throttle = cpu0.map(|c| throttle_info(c, "package")).unwrap_or_else(|| json!({}));
            let mut reasons_obj = Map::new();
            for &(d, _) in LIMIT_MSRS {
                let raw = regs.and_then(|r| r.limits.get(d).copied().flatten());
                if d == "CORE" {
                    reason_bits |= raw.unwrap_or(0);
                    limits_available |= raw.is_some();
                }
                reasons_obj.insert(d.into(), decode_reason(d, raw));
            }
            if let Some(st) = thermal_raw {
                limits_available = true;
                thermal_bits |= st & if self.pln { 0x401 } else { 1 };
            }
            let bclk = match (regs, last) {
                (Some(r), Some(l)) if r.ratio > 0 && r.ratio == l.ratio => {
                    match (r.tsc, l.tsc, r.time, l.time) {
                        (Some(ct), Some(pt), Some(ctime), Some(ptime))
                            if ct > pt && ctime - ptime >= 0.1 =>
                        {
                            Some(round_digits((ct - pt) as f64 / (ctime - ptime) / r.ratio as f64 / 1e6, 3))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            let tsc_delta = match (regs.and_then(|r| r.tsc), last.and_then(|l| l.tsc)) {
                (Some(c), Some(pr)) if c >= pr => Some((c - pr) as f64),
                _ => None,
            };
            let mut cstates = Map::new();
            for &(k, _) in PKG_STATES {
                let d = match (
                    regs.and_then(|r| r.states.get(k).copied().flatten()),
                    last.and_then(|l| l.states.get(k).copied().flatten()),
                ) {
                    (Some(c), Some(pr)) if c >= pr => Some((c - pr) as f64),
                    _ => None,
                };
                cstates.insert(k.into(), percent_opt(d, tsc_delta).map(Value::from).unwrap_or(Value::Null));
            }
            let mut pwr = Map::new();
            for &dom in &DOMAINS[..4] {
                pwr.insert(
                    dom.into(),
                    watts_map.get(&(Some(p), dom)).copied().flatten().map(Value::from).unwrap_or(Value::Null),
                );
            }
            packages.push(json!({
                "id": p,
                "temp": num_val(temp),
                "tjmax": num_val(tjmax),
                "dts": num_val(dts),
                "thermal_raw": thermal_raw,
                "bclk": bclk,
                "cstates": cstates,
                "throttle": throttle,
                "tcc_offset": num_val(offset),
                "tcc": num_val(tcc),
                "limit_reasons": reasons_obj,
                "power": pwr,
            }));
        }

        let multi_pkg = ids.len() > 1;
        let core_id_val = |pkg: Option<i64>, core: Option<i64>| -> Value {
            if multi_pkg {
                Value::String(format!(
                    "{}:{}",
                    pkg.map(|v| v.to_string()).unwrap_or_else(|| "None".into()),
                    core.map(|v| v.to_string()).unwrap_or_else(|| "None".into())
                ))
            } else {
                core.map(Value::from).unwrap_or(Value::Null)
            }
        };

        let mut threads = Vec::new();
        let mut max_vid: Option<f64> = None;
        let mut min_mod: Option<f64> = None;
        for (&cpu, &(pkg, core)) in &topology {
            let regs = snap.threads.get(&cpu);
            let status = regs.and_then(|r| r.thermal);
            if let Some(st) = status {
                limits_available = true;
                thermal_bits |= st & if self.pln { 0x1401 } else { 1 };
            }
            let (t_load, t_mhz, _) = summarize(&[cpu], &deltas, &cycles, &fallback);
            let perf_raw = regs.and_then(|r| r.perf);
            let mod_raw = regs.and_then(|r| r.mod_reg);
            let code = (perf_raw.unwrap_or(0) >> 32) & 0xFFFF;
            let vid = if code > 0 { Some(round_digits(code as f64 / 8192.0, 6)) } else { None };
            if let Some(v) = vid {
                max_vid = Some(max_vid.map_or(v, |m| m.max(v)));
            }
            let mult = ((perf_raw.unwrap_or(0) >> 8) & 0xFF) as u64;
            let duty = mod_raw.and_then(|m| {
                if (m & 0x10) == 0 {
                    Some(100.0)
                } else if (m & 15) != 0 {
                    Some((m & 15) as f64 * 6.25)
                } else {
                    None
                }
            });
            if let Some(d) = duty {
                min_mod = Some(min_mod.map_or(d, |m| m.min(d)));
            }
            let fallback_t = pkg.and_then(|p| core.and_then(|c| core_temps.get(&(p, c)).copied().flatten()));
            let (temp, tjmax, dts, thermal_raw) =
                thermal_fields(status, pkg.and_then(|p| pkg_targets.get(&p).copied().flatten()), fallback_t);
            threads.push(json!({
                "id": cpu,
                "core": core_id_val(pkg, core),
                "package": pkg,
                "load": t_load,
                "mhz": t_mhz,
                "c0": c0_map.get(&cpu).copied(),
                "vid": vid,
                "multiplier": (mult > 0).then_some(mult),
                "mod": duty,
                "chip_mod": Value::Null,
                "perf_raw": perf_raw,
                "mod_raw": mod_raw,
                "temp": num_val(temp),
                "tjmax": num_val(tjmax),
                "dts": num_val(dts),
                "thermal_raw": thermal_raw,
            }));
        }

        let mut core_groups: Vec<(&(Option<i64>, i64), &Vec<u32>)> = groups.iter().collect();
        core_groups.sort_by_key(|(_, sibs)| sibs.iter().copied().min().unwrap_or(u32::MAX));
        let mut cores = Vec::new();
        for (&(pkg, cid), siblings) in core_groups {
            let (c_load, c_mhz, _) = summarize(siblings, &deltas, &cycles, &fallback);
            let cur_c = snap.cores.get(&(pkg, cid));
            let prev_c = self.last.cores.get(&(pkg, cid));
            let tsc_d = match (cur_c.and_then(|c| c.tsc), prev_c.and_then(|c| c.tsc)) {
                (Some(a), Some(b)) if a >= b => Some((a - b) as f64),
                _ => None,
            };
            let mut cstates = Map::new();
            for &(k, _) in CORE_STATES {
                let d = match (
                    cur_c.and_then(|c| c.states.get(k).copied().flatten()),
                    prev_c.and_then(|c| c.states.get(k).copied().flatten()),
                ) {
                    (Some(a), Some(b)) if a >= b => Some((a - b) as f64),
                    _ => None,
                };
                cstates.insert(k.into(), percent_opt(d, tsc_d).map(Value::from).unwrap_or(Value::Null));
            }
            let status = siblings
                .iter()
                .filter_map(|c| snap.threads.get(c).and_then(|t| t.thermal))
                .find(|&s| (s & (1u64 << 31)) != 0);
            let fallback_t = pkg.and_then(|p| core_temps.get(&(p, cid)).copied().flatten());
            let (temp, tjmax, dts, thermal_raw) =
                thermal_fields(status, pkg.and_then(|p| pkg_targets.get(&p).copied().flatten()), fallback_t);
            cores.push(json!({
                "id": core_id_val(pkg, Some(cid)),
                "package": pkg,
                "load": c_load,
                "mhz": c_mhz,
                "cstates": cstates,
                "throttle": throttle_info(siblings[0], "core"),
                "temp": num_val(temp),
                "tjmax": num_val(tjmax),
                "dts": num_val(dts),
                "thermal_raw": thermal_raw,
            }));
        }

        let single = if packages.len() == 1 { packages[0].as_object() } else { None };
        let mut temp = packages
            .iter()
            .filter_map(|p| p.get("temp").and_then(Value::as_f64))
            .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |m| m.max(v))));
        if temp.is_none() {
            temp = pkg_temps
                .values()
                .copied()
                .flatten()
                .chain(extra_temps.into_iter().flatten())
                .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |m| m.max(v))));
        }

        let single_id = single.and_then(|s| s.get("id")).and_then(Value::as_i64);
        let ratio = single_id.and_then(|p| snap.pkgs.get(&p)).map(|r| r.ratio).unwrap_or(0);
        let multiplier = if precise && ratio > 0 {
            let actual: u64 = all_cpus.iter().filter_map(|c| cycles.get(c).map(|x| x.0)).sum();
            let reference: u64 = all_cpus
                .iter()
                .filter_map(|c| {
                    let cm = snap.threads.get(c)?.m?;
                    let pm = self.last.threads.get(c)?.m?;
                    cm.checked_sub(pm)
                })
                .sum();
            if reference > 0 {
                Some(round_digits(ratio as f64 * actual as f64 / reference as f64, 3))
            } else {
                None
            }
        } else {
            None
        };

        let default_pkg_cstates: Map<String, Value> = PKG_STATES.iter().map(|&(k, _)| (k.into(), Value::Null)).collect();
        let default_reasons: Map<String, Value> = LIMIT_MSRS.iter().map(|&(d, _)| (d.into(), decode_reason(d, None))).collect();

        let out = json!({
            "model": self.model,
            "load": load,
            "mhz": mhz,
            "temp": num_val(temp),
            "watts": total_power.get("package").cloned().unwrap_or(Value::Null),
            "fan": fan,
            "ac": ac,
            "battery": battery,
            "limits": decode_limits(thermal_bits, reason_bits),
            "precise": precise,
            "limits_available": limits_available,
            "cores": cores,
            "threads": threads,
            "packages": packages,
            "power": total_power,
            "power_limits": constraints,
            "tjmax": single.and_then(|s| s.get("tjmax")).cloned().unwrap_or(Value::Null),
            "dts": single.and_then(|s| s.get("dts")).cloned().unwrap_or(Value::Null),
            "tcc": single.and_then(|s| s.get("tcc")).cloned().unwrap_or(Value::Null),
            "bclk": single.and_then(|s| s.get("bclk")).cloned().unwrap_or(Value::Null),
            "turbo_ratios": single_id.and_then(|p| snap.pkgs.get(&p)?.turbo_ratios),
            "multiplier": multiplier,
            "vid": max_vid,
            "mod": min_mod,
            "chip_mod": Value::Null,
            "package_cstates": single.and_then(|s| s.get("cstates")).cloned().unwrap_or(Value::Object(default_pkg_cstates)),
            "limit_reasons": single.and_then(|s| s.get("limit_reasons")).cloned().unwrap_or(Value::Object(default_reasons)),
        });

        self.ticks = ticks;
        self.last = snap;
        self.energy = energy;
        self.last_time = now;
        out
    }
}
