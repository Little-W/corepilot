// SPDX-License-Identifier: GPL-3.0-only
//! Read-only Linux CPU telemetry. Reuse one Telemetry instance across samples.

use corepilot_protocol::round_digits;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
const DISCOVERY_TTL: Duration = Duration::from_secs(30);
const SUPPLY_TTL: Duration = Duration::from_secs(10);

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
    std::str::from_utf8(&buf[..n]).ok().map(str::trim)
}

fn read_str(path: &Path) -> String {
    let mut buf = [0u8; 256];
    if let Some(s) = read_small(path, &mut buf) {
        return s.to_string();
    }
    fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

fn read_i64(path: &Path) -> Option<i64> {
    let mut buf = [0u8; 64];
    read_small(path, &mut buf)?.parse().ok()
}

fn read_u64(path: &Path) -> Option<u64> {
    let mut buf = [0u8; 64];
    read_small(path, &mut buf)?.parse().ok()
}

fn read_msr(file: &File, addr: u64) -> (Option<u64>, bool) {
    let mut buf = [0u8; 8];
    match file.read_at(&mut buf, addr) {
        Ok(8) => (Some(u64::from_le_bytes(buf)), false),
        Err(e) => {
            let stale = matches!(
                e.raw_os_error(),
                Some(libc::ENXIO | libc::ENODEV | libc::EBADF | libc::ESTALE)
            );
            (None, stale)
        }
        Ok(_) => (None, false),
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

fn parse_ticks_into(buf: &str, result: &mut BTreeMap<u32, (u64, u64)>) {
    result.clear();
    for line in buf.lines() {
        let mut iter = line.split_whitespace();
        let Some(head) = iter.next() else { continue };
        let Some(rest) = head.strip_prefix("cpu") else { continue };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(cpu) = rest.parse::<u32>() else { continue };
        let mut total = 0u64;
        let mut idle = 0u64;
        let mut count = 0usize;
        for tok in iter.take(8) {
            if let Ok(v) = tok.parse::<u64>() {
                total = total.saturating_add(v);
                if count == 3 || count == 4 {
                    idle = idle.saturating_add(v);
                }
                count += 1;
            }
        }
        if count < 4 {
            continue;
        }
        result.insert(cpu, (total, total.saturating_sub(idle)));
    }
}

fn read_ticks_into(buf: &mut String, result: &mut BTreeMap<u32, (u64, u64)>) {
    buf.clear();
    result.clear();
    let Ok(mut file) = File::open("/proc/stat") else {
        return;
    };
    if file.read_to_string(buf).is_err() {
        return;
    }
    parse_ticks_into(buf, result);
}

struct ThrottlePaths {
    count: PathBuf,
    total_time_ms: PathBuf,
    max_time_ms: PathBuf,
}

impl ThrottlePaths {
    fn new(cpu: u32, scope: &str) -> Self {
        let root = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}/thermal_throttle"));
        Self {
            count: root.join(format!("{scope}_throttle_count")),
            total_time_ms: root.join(format!("{scope}_throttle_total_time_ms")),
            max_time_ms: root.join(format!("{scope}_throttle_max_time_ms")),
        }
    }

    fn read(&self) -> Value {
        json!({
            "count": read_i64(&self.count),
            "total_time_ms": read_i64(&self.total_time_ms),
            "max_time_ms": read_i64(&self.max_time_ms),
        })
    }
}

struct TopologyCache {
    cpus: Vec<u32>,
    topology: BTreeMap<u32, (Option<i64>, Option<i64>)>,
    core_groups: Vec<((Option<i64>, i64), Vec<u32>, ThrottlePaths)>,
    pkg_ids: BTreeSet<i64>,
    pkg_throttle: BTreeMap<i64, ThrottlePaths>,
    base_freq_khz: HashMap<u32, Option<u64>>,
}

impl TopologyCache {
    fn build(ticks: &BTreeMap<u32, (u64, u64)>) -> Self {
        let mut groups: BTreeMap<(Option<i64>, i64), Vec<u32>> = BTreeMap::new();
        let mut base_freq_khz = HashMap::with_capacity(ticks.len());
        let cpus: Vec<u32> = ticks.keys().copied().collect();
        for &cpu in &cpus {
            let cpu_dir = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}"));
            let root = cpu_dir.join("topology");
            let pkg = read_i64(&root.join("physical_package_id"));
            if let Some(core) = read_i64(&root.join("core_id")).filter(|&c| c >= 0) {
                groups.entry((pkg, core)).or_default().push(cpu);
            }
            base_freq_khz.insert(cpu, read_u64(&cpu_dir.join("cpufreq/base_frequency")));
        }
        let mut topology: BTreeMap<u32, (Option<i64>, Option<i64>)> = BTreeMap::new();
        let mut pkg_ids = BTreeSet::new();
        for (&(pkg, core), siblings) in &groups {
            if let Some(p) = pkg {
                pkg_ids.insert(p);
            }
            for &cpu in siblings {
                topology.insert(cpu, (pkg, Some(core)));
            }
        }
        for &cpu in &cpus {
            topology.entry(cpu).or_insert((None, None));
        }
        let mut pkg_throttle = BTreeMap::new();
        for &p in &pkg_ids {
            if let Some((&c, _)) = topology.iter().find(|&(_, &(pp, _))| pp == Some(p)) {
                pkg_throttle.insert(p, ThrottlePaths::new(c, "package"));
            }
        }
        let mut core_groups: Vec<((Option<i64>, i64), Vec<u32>, ThrottlePaths)> = groups
            .into_iter()
            .map(|(key, sibs)| {
                let tp = ThrottlePaths::new(sibs[0], "core");
                (key, sibs, tp)
            })
            .collect();
        core_groups.sort_by_key(|(_, sibs, _)| sibs.iter().copied().min().unwrap_or(u32::MAX));
        Self {
            cpus,
            topology,
            core_groups,
            pkg_ids,
            pkg_throttle,
            base_freq_khz,
        }
    }

    fn matches(&self, ticks: &BTreeMap<u32, (u64, u64)>) -> bool {
        self.cpus.len() == ticks.len()
            && self.cpus.iter().zip(ticks.keys()).all(|(a, b)| a == b)
    }
}

fn is_word_cpu(s: &str) -> bool {
    let normalized = s.replace('_', " ").to_ascii_lowercase();
    normalized.split(|c: char| !c.is_ascii_alphanumeric()).any(|tok| {
        tok.strip_prefix("cpu")
            .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
    })
}

struct SensorCache {
    scanned_at: Instant,
    fan_input: Option<PathBuf>,
    coretemp_pkgs: BTreeMap<i64, (PathBuf, Option<f64>)>,
    coretemp_cores: BTreeMap<(i64, i64), PathBuf>,
    extra_tdie: Vec<PathBuf>,
}

impl SensorCache {
    fn scan() -> Self {
        let mut fan_input = None;
        let mut coretemp_pkgs = BTreeMap::new();
        let mut coretemp_cores = BTreeMap::new();
        let mut extra_tdie = Vec::new();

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
            if fan_input.is_none() {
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
                        let candidate = hw.join(fname);
                        if read_i64(&candidate).is_some_and(|rpm| rpm >= 0) {
                            fan_input = Some(candidate);
                            break;
                        }
                    }
                }
            }
            let driver = read_str(&hw.join("name"));
            if !matches!(driver.as_str(), "coretemp" | "k10temp" | "zenpower") {
                continue;
            }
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
            if driver != "coretemp" {
                for label in tlabels {
                    if read_str(&label) == "Tdie" {
                        let fname = label.file_name().unwrap().to_string_lossy();
                        extra_tdie.push(hw.join(fname.replace("label", "input")));
                        break;
                    }
                }
                continue;
            }
            let mut pkg_entry: Option<(i64, PathBuf, Option<f64>)> = None;
            let mut local_cores = Vec::new();
            for label in tlabels {
                let name = read_str(&label);
                let fname = label.file_name().unwrap().to_string_lossy();
                let input_p = hw.join(fname.replace("label", "input"));
                if let Some(idx_s) = name.strip_prefix("Package id ")
                    && let Ok(idx) = idx_s.parse::<i64>()
                {
                    let crit_p = hw.join(fname.replace("label", "crit"));
                    let crit = read_i64(&crit_p).filter(|&c| c > 0).map(|c| c as f64 / 1000.0);
                    if pkg_entry.is_none() {
                        pkg_entry = Some((idx, input_p, crit));
                    }
                } else if let Some(rest) = name.strip_prefix("Core ")
                    && let Ok(cid) = rest.parse::<i64>()
                {
                    local_cores.push((cid, input_p));
                }
            }
            if let Some((index, input_p, crit)) = pkg_entry {
                coretemp_pkgs.insert(index, (input_p, crit));
                for (cid, cpath) in local_cores {
                    coretemp_cores.insert((index, cid), cpath);
                }
            }
        }
        Self {
            scanned_at: Instant::now(),
            fan_input,
            coretemp_pkgs,
            coretemp_cores,
            extra_tdie,
        }
    }

    fn is_expired(&self) -> bool {
        self.scanned_at.elapsed() >= DISCOVERY_TTL
    }
}

struct SupplyCache {
    scanned_at: Instant,
    batteries: Vec<(PathBuf, PathBuf)>,
    ac_online: Vec<PathBuf>,
}

impl SupplyCache {
    fn scan() -> Self {
        let mut batteries = Vec::new();
        let mut ac_online = Vec::new();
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
            if kind == "Battery" {
                batteries.push((src.join("present"), src.join("capacity")));
            } else if kind == "Mains" || kind.starts_with("USB") {
                ac_online.push(src.join("online"));
            }
        }
        Self {
            scanned_at: Instant::now(),
            batteries,
            ac_online,
        }
    }

    fn read(&self) -> ((Option<bool>, Option<f64>), bool) {
        let mut stale = self.scanned_at.elapsed() >= SUPPLY_TTL;
        let mut online = Vec::with_capacity(self.ac_online.len());
        for path in &self.ac_online {
            match read_i64(path) {
                Some(v @ (0 | 1)) => online.push(v == 1),
                Some(_) => {}
                None => stale = true,
            }
        }
        let mut batteries = Vec::with_capacity(self.batteries.len());
        for (present, capacity) in &self.batteries {
            let present_val = read_i64(present);
            if present_val == Some(0) {
                continue;
            }
            if present_val.is_none() && !capacity.exists() {
                stale = true;
                continue;
            }
            if let Some(cap) = read_i64(capacity)
                && (0..=100).contains(&cap)
            {
                batteries.push(cap as f64);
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
        ((ac, bat), stale)
    }
}

#[derive(Clone)]
struct EnergySample {
    source: String,
    value: u64,
    span: Option<u64>,
    unit: f64,
}

type EnergyMap = BTreeMap<(Option<i64>, &'static str), EnergySample>;

struct ConstraintPath {
    zone: String,
    package: Option<i64>,
    domain: &'static str,
    name: String,
    watts_path: PathBuf,
    window_path: PathBuf,
}

struct PowercapZone {
    key: (Option<i64>, &'static str),
    source: String,
    energy_path: PathBuf,
    span: Option<u64>,
}

struct PowercapCache {
    scanned_at: Instant,
    zones: Vec<PowercapZone>,
    constraints: Vec<ConstraintPath>,
}

impl PowercapCache {
    fn scan() -> Self {
        let mut seen_energy = BTreeSet::new();
        let mut zones_out = Vec::new();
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
                constraints.push(ConstraintPath {
                    zone: zname.clone(),
                    package: key.0,
                    domain: key.1,
                    name: read_str(&cpath),
                    watts_path: zone.join(format!("{prefix}power_limit_uw")),
                    window_path: zone.join(format!("{prefix}time_window_us")),
                });
            }
            if !seen_energy.contains(&key) {
                let energy_path = zone.join("energy_uj");
                if read_u64(&energy_path).is_some() {
                    let span = read_u64(&zone.join("max_energy_range_uj"));
                    seen_energy.insert(key);
                    zones_out.push(PowercapZone {
                        key,
                        source: zone.to_string_lossy().into_owned(),
                        energy_path,
                        span,
                    });
                }
            }
        }
        Self {
            scanned_at: Instant::now(),
            zones: zones_out,
            constraints,
        }
    }

    fn read(&self) -> (EnergyMap, Vec<Value>, bool) {
        let mut stale = self.scanned_at.elapsed() >= DISCOVERY_TTL;
        let mut energy = EnergyMap::new();
        let mut constraints = Vec::with_capacity(self.constraints.len());
        for c in &self.constraints {
            let uw = read_i64(&c.watts_path);
            let us = read_i64(&c.window_path);
            constraints.push(json!({
                "zone": c.zone,
                "package": c.package,
                "domain": c.domain,
                "name": c.name,
                "watts": uw.map(|v| v as f64 / 1e6),
                "seconds": us.map(|v| v as f64 / 1e6),
            }));
        }
        for z in &self.zones {
            if energy.contains_key(&z.key) {
                continue;
            }
            match read_u64(&z.energy_path) {
                Some(val) => {
                    energy.insert(
                        z.key,
                        EnergySample {
                            source: z.source.clone(),
                            value: val,
                            span: z.span,
                            unit: 1e-6,
                        },
                    );
                }
                None => stale = true,
            }
        }
        (energy, constraints, stale)
    }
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

fn thermal_fields_lazy(
    status: Option<u64>,
    target: Option<f64>,
    fallback: impl FnOnce() -> Option<f64>,
) -> (Option<f64>, Option<f64>, Option<f64>, Option<u64>) {
    let mut dts = status
        .filter(|&s| (s & (1u64 << 31)) != 0)
        .map(|s| ((s >> 16) & 0x7F) as f64);
    let temp = match (target, dts) {
        (Some(t), Some(d)) => Some(t - d),
        _ => fallback(),
    };
    if dts.is_none()
        && let (Some(t), Some(cur)) = (target, temp)
        && cur <= t
    {
        dts = Some(round_digits(t - cur, 3));
    }
    (temp, target, dts, status)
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
    proc_buf: String,
    ticks: BTreeMap<u32, (u64, u64)>,
    prev_ticks: BTreeMap<u32, (u64, u64)>,
    last: HwSnapshot,
    energy: EnergyMap,
    last_time: f64,
    msr_files: HashMap<u32, File>,
    msr_retry_at: Option<Instant>,
    pkg_units: HashMap<i64, f64>,
    pkg_ratio: HashMap<i64, u64>,
    topo_cache: Option<TopologyCache>,
    sensor_cache: Option<SensorCache>,
    powercap_cache: Option<PowercapCache>,
    supply_cache: Option<SupplyCache>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl Telemetry {
    pub fn new() -> Self {
        let raw = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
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
            proc_buf: String::with_capacity(4096),
            ticks: BTreeMap::new(),
            prev_ticks: BTreeMap::new(),
            last: HwSnapshot::default(),
            energy: EnergyMap::new(),
            last_time: 0.0,
            msr_files: HashMap::new(),
            msr_retry_at: None,
            pkg_units: HashMap::new(),
            pkg_ratio: HashMap::new(),
            topo_cache: None,
            sensor_cache: None,
            powercap_cache: None,
            supply_cache: None,
        }
    }

    fn monotonic(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    fn read_pkg_energy(&mut self, cpu: u32, pkg: i64, energy: &mut EnergyMap) -> bool {
        let addrs: &[(&'static str, u64)] = if self.tiger {
            &[("package", 0x611), ("core", 0x639), ("uncore", 0x641), ("psys", 0x64D)]
        } else {
            &[("package", 0x611)]
        };
        let Some(file) = self.msr_files.get(&cpu) else {
            return false;
        };
        let mut stale = false;
        let mut unit = self.pkg_units.get(&pkg).copied();
        for &(name, addr) in addrs {
            let key = (if name == "psys" { None } else { Some(pkg) }, name);
            if energy.contains_key(&key) {
                continue;
            }
            if unit.is_none() {
                let (raw, is_stale) = read_msr(file, 0x606);
                stale |= is_stale;
                let Some(units) = raw else {
                    break;
                };
                let shift = ((units >> 8) & 31) as i32;
                let u = 2.0_f64.powi(-shift);
                self.pkg_units.insert(pkg, u);
                unit = Some(u);
            }
            let (raw, is_stale) = read_msr(file, addr);
            stale |= is_stale;
            if let Some(raw) = raw {
                energy.insert(
                    key,
                    EnergySample {
                        source: "msr".into(),
                        value: raw & 0xFFFF_FFFF,
                        span: Some(1u64 << 32),
                        unit: unit.unwrap(),
                    },
                );
            }
        }
        stale
    }

    fn read_hardware(&mut self, topology: &BTreeMap<u32, (Option<i64>, Option<i64>)>, energy: &mut EnergyMap) -> HwSnapshot {
        let mut snap = HwSnapshot::default();
        if !(self.intel || self.aperf) {
            return snap;
        }
        if self.msr_files.is_empty()
            && self.msr_retry_at.is_some_and(|t| Instant::now() < t)
        {
            return snap;
        }
        self.msr_files.retain(|cpu, _| topology.contains_key(cpu));
        for (&cpu, &(pkg, core)) in topology {
            if !self.msr_files.contains_key(&cpu) {
                match File::open(format!("/dev/cpu/{cpu}/msr")) {
                    Ok(file) => {
                        self.msr_retry_at = None;
                        self.msr_files.insert(cpu, file);
                    }
                    Err(e) => {
                        if matches!(e.raw_os_error(), Some(libc::EACCES | libc::EPERM))
                            && self.msr_files.is_empty()
                        {
                            self.msr_retry_at = Some(Instant::now() + DISCOVERY_TTL);
                            break;
                        }
                        continue;
                    }
                }
            }
            let mut stale = false;
            let mut tr = ThreadRegs::default();
            let mut read_pkg = None;
            {
                let file = &self.msr_files[&cpu];
                if self.aperf {
                    tr.time = Some(self.monotonic());
                    let (a, s1) = read_msr(file, 0xE8);
                    let (m, s2) = read_msr(file, 0xE7);
                    tr.a = a;
                    tr.m = m;
                    stale |= s1 | s2;
                }
                if self.intel {
                    let (t, s) = read_msr(file, 0x19C);
                    tr.thermal = t;
                    stale |= s;
                }
                if self.core_model {
                    let (perf, s1) = read_msr(file, 0x198);
                    let (mod_reg, s2) = read_msr(file, 0x19A);
                    tr.perf = perf;
                    tr.mod_reg = mod_reg;
                    stale |= s1 | s2;
                    if let Some(cid) = core
                        && !snap.cores.contains_key(&(pkg, cid))
                    {
                        let (tsc, s) = read_msr(file, 0x10);
                        stale |= s;
                        let mut states = BTreeMap::new();
                        for &(k, addr) in &self.cc {
                            let (v, s) = read_msr(file, addr);
                            stale |= s;
                            states.insert(k, v);
                        }
                        snap.cores.insert((pkg, cid), CoreRegs { tsc, states });
                    }
                    if let Some(pid) = pkg
                        && !snap.pkgs.contains_key(&pid)
                    {
                        let mut limits = BTreeMap::new();
                        for &(d, addr) in LIMIT_MSRS {
                            let (v, s) = read_msr(file, addr);
                            stale |= s;
                            limits.insert(d, v);
                        }
                        let (thermal, s1) = read_msr(file, 0x1B1);
                        let ratio = match self.pkg_ratio.get(&pid).copied() {
                            Some(r) => r,
                            None => {
                                let (raw, s2) = read_msr(file, 0xCE);
                                stale |= s2;
                                if let Some(val) = raw {
                                    let r = (val >> 8) & 0xFF;
                                    self.pkg_ratio.insert(pid, r);
                                    r
                                } else {
                                    0
                                }
                            }
                        };
                        let (target, s3) = read_msr(file, 0x1A2);
                        let before = self.monotonic();
                        let (tsc, s4) = read_msr(file, 0x10);
                        let time = Some((before + self.monotonic()) / 2.0);
                        stale |= s1 | s3 | s4;
                        let mut states = BTreeMap::new();
                        for &(k, addr) in &self.pc {
                            let (v, s) = read_msr(file, addr);
                            stale |= s;
                            states.insert(k, v);
                        }
                        let turbo_ratios = if self.tiger {
                            let (raw, s) = read_msr(file, crate::hardware::RATIO_MSR);
                            stale |= s;
                            raw.map(u64::to_le_bytes)
                        } else {
                            None
                        };
                        snap.pkgs.insert(
                            pid,
                            PkgRegs { limits, thermal, ratio, turbo_ratios, target, tsc, time, states },
                        );
                        read_pkg = Some(pid);
                    }
                }
            }
            if let Some(pid) = read_pkg {
                stale |= self.read_pkg_energy(cpu, pid, energy);
            }
            if stale {
                self.msr_files.remove(&cpu);
            }
            snap.threads.insert(cpu, tr);
        }
        snap
    }

    pub fn sample(&mut self) -> Value {
        std::mem::swap(&mut self.prev_ticks, &mut self.ticks);
        read_ticks_into(&mut self.proc_buf, &mut self.ticks);
        if self.topo_cache.as_ref().is_none_or(|c| !c.matches(&self.ticks)) {
            self.topo_cache = Some(TopologyCache::build(&self.ticks));
        }
        let topo = self.topo_cache.take().unwrap();
        let mut ids: BTreeSet<i64> = topo.pkg_ids.clone();

        if self.powercap_cache.as_ref().is_none_or(|c| c.scanned_at.elapsed() >= DISCOVERY_TTL) {
            self.powercap_cache = Some(PowercapCache::scan());
        }
        let (mut energy, constraints, pc_stale) = self.powercap_cache.as_ref().unwrap().read();
        if pc_stale {
            self.powercap_cache = Some(PowercapCache::scan());
        }

        let now = self.monotonic();
        let snap = self.read_hardware(&topo.topology, &mut energy);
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

        let mut deltas = HashMap::with_capacity(self.ticks.len());
        let mut cycles = HashMap::with_capacity(self.ticks.len());
        let mut c0_map = HashMap::with_capacity(self.ticks.len());
        for (&cpu, &(total, busy)) in &self.ticks {
            if let Some(&(t, b)) = self.prev_ticks.get(&cpu)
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
                let pkg = topo.topology[&cpu].0;
                let ratio = pkg.and_then(|p| snap.pkgs.get(&p)).map(|r| r.ratio).unwrap_or(0);
                let base = if ratio > 0 {
                    Some(ratio * 100_000)
                } else {
                    topo.base_freq_khz.get(&cpu).copied().flatten()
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
        let fallback: HashMap<u32, Option<f64>> = if cycles.len() == self.ticks.len() {
            HashMap::new()
        } else {
            topo.cpus.iter().map(|&c| (c, read_frequency(c))).collect()
        };
        let (load, mhz, precise) = summarize(&topo.cpus, &deltas, &cycles, &fallback);

        if self.sensor_cache.as_ref().is_none_or(SensorCache::is_expired) {
            self.sensor_cache = Some(SensorCache::scan());
        }
        let mut sensors_stale = false;
        let fan = self
            .sensor_cache
            .as_ref()
            .and_then(|sc| sc.fan_input.as_deref())
            .and_then(|p| match read_i64(p) {
                Some(rpm) if rpm >= 0 => Some(rpm),
                Some(_) => None,
                None => {
                    sensors_stale = true;
                    None
                }
            });

        if self.supply_cache.is_none() {
            self.supply_cache = Some(SupplyCache::scan());
        }
        let ((ac, battery), supply_stale) = self.supply_cache.as_ref().unwrap().read();
        if supply_stale {
            self.supply_cache = Some(SupplyCache::scan());
        }

        let mut packages = Vec::with_capacity(ids.len());
        let mut pkg_targets: HashMap<i64, Option<f64>> = HashMap::with_capacity(ids.len());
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
                self.sensor_cache
                    .as_ref()
                    .and_then(|sc| sc.coretemp_pkgs.get(&p))
                    .and_then(|(_, crit)| *crit)
            };
            let (temp, tjmax, dts, thermal_raw) = thermal_fields_lazy(
                regs.and_then(|r| r.thermal),
                target,
                || {
                    self.sensor_cache
                        .as_ref()
                        .and_then(|sc| sc.coretemp_pkgs.get(&p))
                        .and_then(|(path, _)| match read_i64(path) {
                            Some(v) => Some(v as f64 / 1000.0),
                            None => {
                                sensors_stale = true;
                                None
                            }
                        })
                },
            );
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
            let throttle = topo
                .pkg_throttle
                .get(&p)
                .map(ThrottlePaths::read)
                .unwrap_or_else(|| json!({}));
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

        let mut core_fallback_cache: HashMap<(i64, i64), Option<f64>> = HashMap::new();
        let mut core_temp_fallback = |p: i64, c: i64| -> Option<f64> {
            *core_fallback_cache.entry((p, c)).or_insert_with(|| {
                self.sensor_cache
                    .as_ref()
                    .and_then(|sc| sc.coretemp_cores.get(&(p, c)))
                    .and_then(|path| match read_i64(path) {
                        Some(v) => Some(v as f64 / 1000.0),
                        None => {
                            sensors_stale = true;
                            None
                        }
                    })
            })
        };

        let mut threads = Vec::with_capacity(topo.topology.len());
        let mut max_vid: Option<f64> = None;
        let mut min_mod: Option<f64> = None;
        for (&cpu, &(pkg, core)) in &topo.topology {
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
            let (temp, tjmax, dts, thermal_raw) = thermal_fields_lazy(
                status,
                pkg.and_then(|p| pkg_targets.get(&p).copied().flatten()),
                || match (pkg, core) {
                    (Some(p), Some(c)) => core_temp_fallback(p, c),
                    _ => None,
                },
            );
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

        let mut cores = Vec::with_capacity(topo.core_groups.len());
        for ((pkg, cid), siblings, throttle_paths) in &topo.core_groups {
            let (c_load, c_mhz, _) = summarize(siblings, &deltas, &cycles, &fallback);
            let cur_c = snap.cores.get(&(*pkg, *cid));
            let prev_c = self.last.cores.get(&(*pkg, *cid));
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
            let (temp, tjmax, dts, thermal_raw) = thermal_fields_lazy(
                status,
                pkg.and_then(|p| pkg_targets.get(&p).copied().flatten()),
                || pkg.and_then(|p| core_temp_fallback(p, *cid)),
            );
            cores.push(json!({
                "id": core_id_val(*pkg, Some(*cid)),
                "package": pkg,
                "load": c_load,
                "mhz": c_mhz,
                "cstates": cstates,
                "throttle": throttle_paths.read(),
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
        if temp.is_none()
            && let Some(sc) = self.sensor_cache.as_ref()
        {
            temp = sc
                .coretemp_pkgs
                .values()
                .map(|(p, _)| p)
                .chain(sc.extra_tdie.iter())
                .filter_map(|path| match read_i64(path) {
                    Some(v) => Some(v as f64 / 1000.0),
                    None => {
                        sensors_stale = true;
                        None
                    }
                })
                .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |m| m.max(v))));
        }

        let single_id = single.and_then(|s| s.get("id")).and_then(Value::as_i64);
        let ratio = single_id.and_then(|p| snap.pkgs.get(&p)).map(|r| r.ratio).unwrap_or(0);
        let multiplier = if precise && ratio > 0 {
            let actual: u64 = topo.cpus.iter().filter_map(|c| cycles.get(c).map(|x| x.0)).sum();
            let reference: u64 = topo
                .cpus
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

        self.topo_cache = Some(topo);
        if sensors_stale {
            self.sensor_cache = None;
        }
        self.last = snap;
        self.energy = energy;
        self.last_time = now;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ticks_skips_aggregate_and_computes_busy() {
        let sample = "\
cpu  100 10 20 500 50 1 2 3 0 0
cpu0 10 2 3 100 5 1 2 3 99 99
cpu1 20 0 0 80
cpufreq 1 2 3 4
";
        let mut out = BTreeMap::new();
        out.insert(99, (1, 1));
        parse_ticks_into(sample, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[&0], (126, 21));
        assert_eq!(out[&1], (100, 20));
    }

    #[test]
    fn read_small_trims_and_rejects_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("val");
        fs::write(&small, "42000\n").unwrap();
        assert_eq!(read_i64(&small), Some(42000));
        let large = dir.path().join("large");
        fs::write(&large, "x".repeat(80)).unwrap();
        let mut buf = [0u8; 64];
        assert!(read_small(&large, &mut buf).is_none());
        assert_eq!(read_str(&large).len(), 80);
    }

    #[test]
    fn repeated_samples_preserve_schema_and_reuse_caches() {
        let mut meter = Telemetry::new();
        let first = meter.sample();
        std::thread::sleep(Duration::from_millis(20));
        let second = meter.sample();
        assert!(meter.topo_cache.is_some());
        assert!(meter.sensor_cache.is_some());
        assert!(meter.powercap_cache.is_some());
        assert!(meter.supply_cache.is_some());
        let k1: BTreeSet<&str> = first.as_object().unwrap().keys().map(String::as_str).collect();
        let k2: BTreeSet<&str> = second.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(k1, k2);
    }
}
