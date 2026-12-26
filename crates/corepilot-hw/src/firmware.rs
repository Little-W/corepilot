// SPDX-License-Identifier: GPL-3.0-only
//! Dell G15 firmware-attributes interface (read/validate/apply with rollback).

use crate::{board_inventory, memory_ifr};
use corepilot_protocol::{is_strict_int, json_eq};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const DMI_DIR: &str = "/sys/class/dmi/id";
const ATTR_DIR: &str = "/sys/class/firmware-attributes/dell-wmi-sysman/attributes";
const BAT_DIR: &str = "/sys/class/power_supply/BAT0";
const PROFILES_DIR: &str = "/sys/class/platform-profile";
const CHARGE_KEYS: &[&str] = &["fw_charge_mode", "fw_charge_start", "fw_charge_stop"];
const TIMEOUTS: &[&str] = &["5s", "10s", "15s", "30s", "1m", "5m", "15m", "Never"];

const PROFILE_PAIRS: &[(&str, &str)] = &[
    ("Default", "Custom"),
    ("Default Profile", "Custom Profile"),
    ("Default profile", "Custom profile"),
    ("DefaultProfile", "CustomProfile"),
    ("0", "1"),
];

const MEMORY_NAME_KEYS: &[&str] = &[
    "fw_mem_profile",
    "fw_mem_rate",
    "fw_mem_max_rate",
    "fw_mem_gear",
    "fw_mem_tcl",
    "fw_mem_trcd",
    "fw_mem_trp",
    "fw_mem_trcd_rp",
    "fw_mem_tras",
    "fw_mem_tcwl",
    "fw_mem_tfaw",
    "fw_mem_trfc",
    "fw_mem_trrd",
    "fw_mem_trtp",
    "fw_mem_twr",
    "fw_mem_twtr",
    "fw_mem_nmode",
];

fn fw_name(key: &str) -> &'static str {
    match key {
        "fw_charge_mode" => "充电策略",
        "fw_charge_start" => "开始充电",
        "fw_charge_stop" => "停止充电",
        "fw_thermal" => "散热策略",
        "fw_keyboard" => "键盘背光",
        "fw_timeout_ac" => "接入电源时关闭背光",
        "fw_timeout_battery" => "使用电池时关闭背光",
        "fw_mem_profile" => "内存配置方案",
        "fw_mem_rate" => "内存传输速率",
        "fw_mem_max_rate" => "内存传输速率上限",
        "fw_mem_gear" => "控制器 Gear",
        "fw_mem_tcl" => "CAS 延迟 tCL",
        "fw_mem_trcd" => "行列延迟 tRCD",
        "fw_mem_trp" => "行预充电 tRP",
        "fw_mem_trcd_rp" => "行列延迟与预充电 tRCD/tRP",
        "fw_mem_tras" => "行激活时间 tRAS",
        "fw_mem_tcwl" => "CAS 写入延迟 tCWL",
        "fw_mem_tfaw" => "四次激活窗口 tFAW",
        "fw_mem_trfc" => "刷新恢复时间 tRFC",
        "fw_mem_trrd" => "行激活间隔 tRRD",
        "fw_mem_trtp" => "读取至预充电延迟 tRTP",
        "fw_mem_twr" => "写入恢复时间 tWR",
        "fw_mem_twtr" => "写入至读取延迟 tWTR",
        "fw_mem_nmode" => "命令速率 NMode",
        _ => "固件参数",
    }
}

fn memory_ifr_key(fw_key: &str) -> Option<&'static str> {
    match fw_key {
        "fw_mem_profile" => Some("profile"),
        "fw_mem_max_rate" => Some("rate"),
        "fw_mem_gear" => Some("gear"),
        "fw_mem_tcl" => Some("tcl"),
        "fw_mem_trcd_rp" => Some("trcd_rp"),
        "fw_mem_tras" => Some("tras"),
        "fw_mem_nmode" => Some("nmode"),
        "fw_mem_tcwl" => Some("tcwl"),
        "fw_mem_tfaw" => Some("tfaw"),
        "fw_mem_trefi" => Some("trefi"),
        "fw_mem_trfc" => Some("trfc"),
        "fw_mem_trrd" => Some("trrd"),
        "fw_mem_trtp" => Some("trtp"),
        "fw_mem_twr" => Some("twr"),
        "fw_mem_twtr" => Some("twtr"),
        _ => None,
    }
}

#[derive(Clone, PartialEq)]
enum RuleValues {
    Ints(Vec<i64>),
    Strs(Vec<String>),
}

impl RuleValues {
    fn len(&self) -> usize {
        match self {
            RuleValues::Ints(v) => v.len(),
            RuleValues::Strs(v) => v.len(),
        }
    }

    fn is_int(&self) -> bool {
        matches!(self, RuleValues::Ints(_))
    }

    fn contains_val(&self, v: &Value) -> bool {
        match self {
            RuleValues::Ints(list) => is_strict_int(v).is_some_and(|n| list.contains(&n)),
            RuleValues::Strs(list) => v.as_str().is_some_and(|s| list.iter().any(|x| x == s)),
        }
    }
}

#[derive(Clone, PartialEq)]
struct Rule {
    attribute: String,
    values: RuleValues,
    label: String,
    detected: bool,
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn parse_int(val: Option<&str>) -> Option<i64> {
    let s = val?;
    if !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

fn base_rules() -> BTreeMap<String, Rule> {
    let mut m = BTreeMap::new();
    let strs = |xs: &[&str]| RuleValues::Strs(xs.iter().map(|s| (*s).to_string()).collect());
    m.insert(
        "fw_charge_mode".into(),
        Rule {
            attribute: "PrimaryBattChargeCfg".into(),
            values: strs(&["Adaptive", "Standard", "Express", "PrimAcUse", "Custom"]),
            label: "Battery Configuration".into(),
            detected: false,
        },
    );
    m.insert(
        "fw_charge_start".into(),
        Rule {
            attribute: "CustomChargeStart".into(),
            values: RuleValues::Ints((50..96).collect()),
            label: "Custom Charge Start".into(),
            detected: false,
        },
    );
    m.insert(
        "fw_charge_stop".into(),
        Rule {
            attribute: "CustomChargeStop".into(),
            values: RuleValues::Ints((55..101).collect()),
            label: "Custom Charge Stop".into(),
            detected: false,
        },
    );
    m.insert(
        "fw_thermal".into(),
        Rule {
            attribute: "ThermalManagement".into(),
            values: strs(&["Optimized", "Cool", "Quiet", "UltraPerformance"]),
            label: "Thermal Management".into(),
            detected: false,
        },
    );
    m.insert(
        "fw_keyboard".into(),
        Rule {
            attribute: "KeyboardIllumination".into(),
            values: strs(&["Disabled", "Bright"]),
            label: "Keyboard Illumination".into(),
            detected: false,
        },
    );
    m.insert(
        "fw_timeout_ac".into(),
        Rule {
            attribute: "KbdBacklightTimeoutAc".into(),
            values: strs(TIMEOUTS),
            label: "Keyboard Backlight Timeout on AC".into(),
            detected: false,
        },
    );
    m.insert(
        "fw_timeout_battery".into(),
        Rule {
            attribute: "KbdBacklightTimeoutBatt".into(),
            values: strs(TIMEOUTS),
            label: "Keyboard Backlight Timeout on Battery".into(),
            detected: false,
        },
    );
    m
}

struct MemorySpec {
    attributes: Vec<String>,
    labels: Vec<String>,
    numbers: Vec<i64>,
}

fn timing_spec(symbol: &str, title: &str, alias: &str, numbers: Vec<i64>) -> MemorySpec {
    let names: Vec<&str> = match symbol {
        "tRCD/tRP" => vec!["tRCDtRP", "tRCDRP", "tRCD_tRP", "tRCD_RP"],
        "NMode" => vec!["NMode", "NModeSupport"],
        _ => vec![symbol],
    };
    let mut attributes = Vec::new();
    for name in &names {
        for prefix in ["", "Memory", "Mem", "Dram"] {
            attributes.push(format!("{prefix}{name}"));
        }
    }
    attributes.push(alias.to_string());
    attributes.push(format!("Memory{alias}"));
    let mut labels = vec![
        symbol.to_string(),
        format!("Memory {symbol}"),
        title.to_string(),
        format!("{title} ({symbol})"),
        format!("{symbol} ({title})"),
        format!("Memory {title}"),
    ];
    if symbol == "tRCD/tRP" {
        labels.push("tRCD / tRP".into());
        labels.push("Memory tRCD / tRP".into());
    }
    MemorySpec { attributes, labels, numbers }
}

fn g15_memory_specs() -> Vec<(&'static str, MemorySpec)> {
    let mut rates: Vec<i64> = memory_ifr::all_rates().into_iter().map(i64::from).collect();
    rates.sort_unstable();
    let range0 = |lo: i64, hi: i64| -> Vec<i64> {
        let mut v = vec![0];
        v.extend(lo..hi);
        v
    };
    vec![
        (
            "fw_mem_profile",
            MemorySpec {
                attributes: ["MemoryProfile", "MemProfile", "DramProfile", "SpdProfileSelected"]
                    .into_iter().map(str::to_string).collect(),
                labels: ["Memory Profile", "Memory profile", "DRAM Profile", "SPD Profile"]
                    .into_iter().map(str::to_string).collect(),
                numbers: vec![0, 1],
            },
        ),
        (
            "fw_mem_max_rate",
            MemorySpec {
                attributes: ["MaximumMemoryFrequency", "MaxMemoryFrequency", "MaxMemFrequency", "MaxMemFreq", "DdrFreqLimit"]
                    .into_iter().map(str::to_string).collect(),
                labels: ["Maximum Memory Frequency", "Max Memory Frequency", "DDR Frequency Limit"]
                    .into_iter().map(str::to_string).collect(),
                numbers: rates,
            },
        ),
        (
            "fw_mem_rate",
            MemorySpec {
                attributes: ["MemoryFrequency", "MemFrequency", "MemFreq", "DramFrequency", "MemoryDataRate", "MemoryTransferRate"]
                    .into_iter().map(str::to_string).collect(),
                labels: ["Memory Frequency", "DRAM Frequency", "Memory Data Rate", "Memory Transfer Rate"]
                    .into_iter().map(str::to_string).collect(),
                numbers: vec![2133, 2400, 2666, 2667, 2933, 3200],
            },
        ),
        (
            "fw_mem_gear",
            MemorySpec {
                attributes: ["MemoryGear", "MemoryGearMode", "MemGear", "MemGearMode", "MemoryControllerGearMode", "MemoryControllerGear", "GearMode"]
                    .into_iter().map(str::to_string).collect(),
                labels: ["Memory Gear", "Memory Gear Mode", "Memory Controller Gear", "Memory Controller Gear Mode", "DRAM Gear Mode"]
                    .into_iter().map(str::to_string).collect(),
                numbers: vec![1, 2],
            },
        ),
        ("fw_mem_tcl", timing_spec("tCL", "CAS Latency", "CasLatency", range0(10, 32))),
        ("fw_mem_trcd", timing_spec("tRCD", "RAS to CAS Delay", "RasToCasDelay", (10..33).collect())),
        ("fw_mem_trp", timing_spec("tRP", "Row Precharge Time", "RowPrechargeTime", (10..33).collect())),
        ("fw_mem_trcd_rp", timing_spec("tRCD/tRP", "RAS to CAS Delay and Row Precharge Time", "RasToCasDelayAndRowPrechargeTime", range0(10, 64))),
        ("fw_mem_tras", timing_spec("tRAS", "Row Active Time", "RowActiveTime", range0(20, 65))),
        ("fw_mem_tcwl", timing_spec("tCWL", "CAS Write Latency", "CasWriteLatency", range0(9, 35))),
        ("fw_mem_tfaw", timing_spec("tFAW", "Four Activate Window", "FourActivateWindow", range0(16, 64))),
        ("fw_mem_trfc", timing_spec("tRFC", "Refresh Recovery Time", "RefreshRecoveryTime", range0(128, 1024))),
        ("fw_mem_trrd", timing_spec("tRRD", "Row to Row Delay", "RowToRowDelay", range0(4, 16))),
        ("fw_mem_trtp", timing_spec("tRTP", "Read to Precharge Delay", "ReadToPrechargeDelay", vec![0, 5, 6, 7, 8, 9, 10, 12])),
        ("fw_mem_twr", timing_spec("tWR", "Write Recovery Time", "WriteRecoveryTime", vec![0, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 24, 30, 34, 40])),
        ("fw_mem_twtr", timing_spec("tWTR", "Write to Read Delay", "WriteToReadDelay", range0(2, 29))),
        ("fw_mem_nmode", timing_spec("NMode", "Command Rate", "CommandRate", vec![0, 1, 2])),
    ]
}

fn platform_info() -> Map<String, Value> {
    let mut profiles = Map::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(PROFILES_DIR)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("platform-profile-")))
        .collect();
    entries.sort();
    for p in entries {
        if let Some(name) = read_text(&p.join("name"))
            && matches!(name.as_str(), "alienware-wmi" | "dell-pc")
        {
            let choices: Vec<Value> = read_text(&p.join("choices"))
                .unwrap_or_default()
                .split_whitespace()
                .map(|s| Value::String(s.into()))
                .collect();
            profiles.insert(
                name,
                json!({"profile": read_text(&p.join("profile")), "choices": choices}),
            );
        }
    }
    let charge_types = read_text(&Path::new(BAT_DIR).join("charge_types")).unwrap_or_default();
    let battery_mode = charge_types
        .split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(m, _)| m)
        .filter(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_string);
    let dmi = Path::new(DMI_DIR);
    let bat = Path::new(BAT_DIR);
    json!({
        "vendor": read_text(&dmi.join("sys_vendor")),
        "product": read_text(&dmi.join("product_name")),
        "bios": read_text(&dmi.join("bios_version")),
        "date": read_text(&dmi.join("bios_date")),
        "profiles": profiles,
        "battery_mode": battery_mode,
        "battery_start": parse_int(read_text(&bat.join("charge_control_start_threshold")).as_deref()),
        "battery_stop": parse_int(read_text(&bat.join("charge_control_end_threshold")).as_deref()),
    })
    .as_object()
    .unwrap()
    .clone()
}

fn memory_number(key: &str, value: &Value) -> Option<i64> {
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if key == "fw_mem_profile" {
        for &(d, c) in PROFILE_PAIRS {
            if text == d { return Some(0); }
            if text == c { return Some(1); }
        }
        return None;
    }
    if text == "Auto" {
        return Some(0);
    }
    let cleaned = match key {
        "fw_mem_max_rate" | "fw_mem_rate" => text.strip_prefix("DDR4-").unwrap_or(&text).strip_suffix("MT/s").unwrap_or(&text).trim(),
        "fw_mem_gear" => text.strip_prefix("Gear").unwrap_or(&text).trim(),
        "fw_mem_nmode" => text.strip_suffix('N').or_else(|| text.strip_suffix('T')).unwrap_or(&text),
        _ => text.as_str(),
    };
    parse_int(Some(cleaned))
}

fn memory_choices(path: &Path, key: &str, spec: &MemorySpec, verified: bool) -> Option<RuleValues> {
    if spec.numbers.is_empty() || spec.numbers.len() > 1024 {
        return None;
    }
    let kind = read_text(&path.join("type"))?;
    if kind == "integer" {
        let lo = parse_int(read_text(&path.join("min_value")).as_deref())?;
        let hi = parse_int(read_text(&path.join("max_value")).as_deref())?;
        let step = parse_int(read_text(&path.join("scalar_increment")).as_deref())?;
        if step <= 0 || lo > hi {
            return None;
        }
        let (lower, upper) = match key {
            "fw_mem_rate" => (1600, 3200),
            "fw_mem_max_rate" => (0, 3200),
            "fw_mem_profile" => (0, 1),
            "fw_mem_gear" => (1, 2),
            "fw_mem_nmode" => (0, 2),
            "fw_mem_tcl" => (if verified { 0 } else { 1 }, 40),
            "fw_mem_tras" => (if verified { 0 } else { 1 }, 100),
            "fw_mem_trcd_rp" => (0, 63),
            "fw_mem_tcwl" => (0, 35),
            "fw_mem_tfaw" => (0, 127),
            "fw_mem_trfc" => (0, 1023),
            "fw_mem_trrd" => (0, 31),
            "fw_mem_trtp" => (0, 16),
            "fw_mem_twr" => (0, 44),
            "fw_mem_twtr" => (0, 28),
            _ => (if spec.numbers.contains(&0) { 0 } else { 1 }, 255),
        };
        if lo < lower || hi > upper {
            return None;
        }
        let vals: Vec<i64> = spec
            .numbers
            .iter()
            .copied()
            .filter(|&v| v >= lo && v <= hi && (v - lo) % step == 0)
            .collect();
        return (!vals.is_empty()).then_some(RuleValues::Ints(vals));
    }
    if kind != "enumeration" {
        return None;
    }
    let raw = read_text(&path.join("possible_values"))?;
    if raw.is_empty() || raw.len() >= 4095 {
        return None;
    }
    let raw = raw.strip_suffix(';').unwrap_or(&raw);
    if raw.matches(';').count() >= 1024 {
        return None;
    }
    let values: Vec<String> = raw.split(';').map(str::to_string).collect();
    if values.iter().any(String::is_empty) {
        return None;
    }
    let uniq: BTreeSet<&String> = values.iter().collect();
    if uniq.len() != values.len() {
        return None;
    }
    if key == "fw_mem_profile" {
        let ok = PROFILE_PAIRS
            .iter()
            .any(|&(d, c)| values.iter().all(|v| v == d || v == c));
        return ok.then_some(RuleValues::Strs(values));
    }
    if values.iter().any(|v| v == "0") && values.iter().any(|v| v == "Auto") {
        return None;
    }
    let formats: &[&str] = match key {
        "fw_mem_rate" | "fw_mem_max_rate" => &["{}", "{} MT/s", "{}MT/s", "DDR4-{}"],
        "fw_mem_gear" => &["{}", "Gear {}", "Gear{}"],
        "fw_mem_nmode" => &["{}", "{}N", "{}T"],
        _ => &["{}"],
    };
    for &pat in formats {
        let allowed: BTreeSet<String> = spec
            .numbers
            .iter()
            .filter(|&&v| v != 0 || pat == "{}")
            .map(|&v| pat.replace("{}", &v.to_string()))
            .collect();
        if values.iter().all(|v| v == "Auto" || allowed.contains(v)) {
            return Some(RuleValues::Strs(values));
        }
    }
    None
}

fn current_value(rule: &Rule) -> Option<Value> {
    let raw = read_text(&Path::new(ATTR_DIR).join(&rule.attribute).join("current_value"))?;
    let val = if rule.values.is_int() {
        Value::from(parse_int(Some(&raw))?)
    } else {
        Value::String(raw.clone())
    };
    if rule.detected {
        let repr = match &val {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return None,
        };
        if !rule.values.contains_val(&val) || repr != raw {
            return None;
        }
    }
    Some(val)
}

fn is_writable(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || (meta.mode() & 0o200) == 0 {
        return false;
    }
    let Ok(cpath) = std::ffi::CString::new(path.to_string_lossy().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(cpath.as_ptr(), libc::W_OK) == 0 }
}

fn rule_options(rule: &Rule) -> Vec<Value> {
    let path = Path::new(ATTR_DIR).join(&rule.attribute);
    if read_text(&path.join("dell_modifier")).as_deref() != Some("")
        || !is_writable(&path.join("current_value"))
    {
        return Vec::new();
    }
    if rule.detected && rule.values.len() < 2 {
        return Vec::new();
    }
    match &rule.values {
        RuleValues::Ints(allowed) => {
            if read_text(&path.join("type")).as_deref() != Some("integer") {
                return Vec::new();
            }
            let (Some(lo), Some(hi), Some(step)) = (
                parse_int(read_text(&path.join("min_value")).as_deref()),
                parse_int(read_text(&path.join("max_value")).as_deref()),
                parse_int(read_text(&path.join("scalar_increment")).as_deref()),
            ) else {
                return Vec::new();
            };
            if step <= 0 {
                return Vec::new();
            }
            allowed
                .iter()
                .copied()
                .filter(|&v| v >= lo && v <= hi && (v - lo) % step == 0)
                .map(Value::from)
                .collect()
        }
        RuleValues::Strs(allowed) => {
            if read_text(&path.join("type")).as_deref() != Some("enumeration")
                || read_text(&path.join("dell_value_modifier")).as_deref() != Some("")
            {
                return Vec::new();
            }
            let raw = read_text(&path.join("possible_values")).unwrap_or_default();
            let choices: BTreeSet<&str> = raw.split(';').collect();
            allowed
                .iter()
                .filter(|v| choices.contains(v.as_str()))
                .map(|v| Value::String(v.clone()))
                .collect()
        }
    }
}

fn memory_snapshot(info: &Map<String, Value>) -> Value {
    let dmi = Path::new(DMI_DIR);
    memory_ifr::read(
        info,
        read_text(&dmi.join("product_sku")).as_deref(),
        read_text(&dmi.join("board_name")).as_deref(),
    )
}

fn discover_memory(snapshot_opt: Option<&Value>, modules_opt: Option<&[Value]>) -> BTreeMap<String, Rule> {
    let Ok(rd) = fs::read_dir(ATTR_DIR) else {
        return BTreeMap::new();
    };
    let paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(str::is_ascii))
        .collect();
    let specs = g15_memory_specs();
    let mut found: BTreeMap<String, Rule> = BTreeMap::new();
    let mut present: BTreeSet<&'static str> = BTreeSet::new();
    let owned_snap;
    let snap = match snapshot_opt {
        Some(s) => s,
        None => {
            owned_snap = memory_snapshot(&platform_info());
            &owned_snap
        }
    };
    let matched = snap.get("status").and_then(Value::as_str) == Some("matched");

    for (key, spec) in &specs {
        let names: BTreeSet<String> = spec.attributes.iter().map(|s| s.to_ascii_lowercase()).collect();
        let candidates: Vec<&PathBuf> = paths
            .iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| names.contains(&n.to_ascii_lowercase()))
            })
            .collect();
        if !candidates.is_empty() {
            present.insert(key);
        }
        if candidates.len() != 1 {
            continue;
        }
        let path = candidates[0];
        let Ok(meta) = fs::symlink_metadata(path) else { continue };
        if !meta.file_type().is_dir() {
            continue;
        }
        let all_files = fs::read_dir(path)
            .map(|r| r.flatten().all(|e| fs::symlink_metadata(e.path()).is_ok_and(|m| m.file_type().is_file())))
            .unwrap_or(false);
        if !all_files {
            continue;
        }
        let Some(label) = read_text(&path.join("display_name")) else { continue };
        let mut labels = spec.labels.clone();
        if matches!(*key, "fw_mem_rate" | "fw_mem_max_rate") {
            for l in &spec.labels {
                labels.push(format!("{l} (MT/s)"));
            }
        } else if *key == "fw_mem_gear"
            && path.file_name().and_then(|n| n.to_str()).map(str::to_ascii_lowercase).as_deref() != Some("gearmode")
        {
            labels.push("Gear Mode".into());
        }
        let lang = read_text(&path.join("display_name_language_code"));
        if !labels.contains(&label) || !matches!(lang.as_deref(), None | Some("en-US") | Some("en")) {
            continue;
        }
        if let Some(vals) = memory_choices(path, key, spec, matched) {
            let attr_name = path.file_name().unwrap().to_string_lossy().into_owned();
            found.insert(
                (*key).to_string(),
                Rule { attribute: attr_name, values: vals, label, detected: true },
            );
        }
    }

    let mut readonly: BTreeSet<String> = BTreeSet::new();
    if present.contains("fw_mem_trcd_rp") && (present.contains("fw_mem_trcd") || present.contains("fw_mem_trp")) {
        readonly.extend(["fw_mem_trcd", "fw_mem_trp", "fw_mem_trcd_rp"].map(str::to_string));
    }
    let has_timings = present
        .iter()
        .any(|k| !matches!(*k, "fw_mem_profile" | "fw_mem_rate" | "fw_mem_max_rate" | "fw_mem_gear"));
    if present.contains("fw_mem_profile") && has_timings {
        readonly.insert("fw_mem_profile".into());
        let is_custom = found.get("fw_mem_profile").is_some_and(|rule| {
            !rule_options(rule).is_empty()
                && current_value(rule).is_some_and(|cv| {
                    let s = match &cv {
                        Value::String(x) => x.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    };
                    PROFILE_PAIRS.iter().any(|&(_, custom)| s == custom)
                })
        });
        if !is_custom {
            for &k in &present {
                if !matches!(k, "fw_mem_profile" | "fw_mem_rate" | "fw_mem_max_rate" | "fw_mem_gear") {
                    readonly.insert(k.to_string());
                }
            }
        }
    }

    if !found.is_empty() && matched
        && let Some(snap_obj) = snap.as_object()
        && let Some(vals_obj) = snap_obj.get("values").and_then(Value::as_object)
    {
        readonly.insert("fw_mem_trcd".into());
        readonly.insert("fw_mem_trp".into());
        let owned_mods;
        let mods = match modules_opt {
            Some(m) => m,
            None => {
                owned_mods = board_inventory::memory_modules(None);
                &owned_mods
            }
        };
        let allowed_map = memory_ifr::choices(snap_obj, mods, vals_obj);
        let keys: Vec<String> = found.keys().cloned().collect();
        for key in keys {
            let Some(ifr_key) = memory_ifr_key(&key) else { continue };
            let allowed = allowed_map.get(ifr_key).map(Vec::as_slice).unwrap_or(&[]);
            let rule = &found[&key];
            let filtered = match &rule.values {
                RuleValues::Ints(vs) => RuleValues::Ints(
                    vs.iter()
                        .copied()
                        .filter(|&v| memory_number(&key, &Value::from(v)).is_some_and(|n| allowed.contains(&(n as u16))))
                        .collect(),
                ),
                RuleValues::Strs(vs) => RuleValues::Strs(
                    vs.iter()
                        .filter(|v| memory_number(&key, &Value::String((*v).clone())).is_some_and(|n| allowed.contains(&(n as u16))))
                        .cloned()
                        .collect(),
                ),
            };
            let cur_ok = current_value(rule).is_some_and(|cv| filtered.contains_val(&cv));
            if !cur_ok {
                readonly.insert(key);
            } else if filtered != rule.values {
                found.get_mut(&key).unwrap().values = filtered;
            }
        }
    }

    for key in readonly {
        if let Some(rule) = found.get(&key).cloned() {
            match current_value(&rule) {
                None => { found.remove(&key); }
                Some(v) => {
                    let single = match v {
                        Value::String(s) => RuleValues::Strs(vec![s]),
                        Value::Number(n) => RuleValues::Ints(vec![n.as_i64().unwrap_or(0)]),
                        _ => { found.remove(&key); continue; }
                    };
                    found.get_mut(&key).unwrap().values = single;
                }
            }
        }
    }
    found
}

fn rules_for(snapshot_opt: Option<&Value>, modules_opt: Option<&[Value]>) -> BTreeMap<String, Rule> {
    let dmi = Path::new(DMI_DIR);
    let vendor = read_text(&dmi.join("sys_vendor"));
    let model = read_text(&dmi.join("product_name"));
    let version = read_text(&dmi.join("bios_version"));
    if vendor.as_deref() != Some("Dell Inc.") {
        return BTreeMap::new();
    }
    let mut rules = if model.as_deref() == Some("Dell G15 5511") {
        base_rules()
    } else {
        BTreeMap::new()
    };
    if version.is_none() {
        return rules;
    }
    if model.as_deref() == Some("Dell G15 5511") {
        rules.extend(discover_memory(snapshot_opt, modules_opt));
    }
    rules
}

fn validate_with_rules(patch: &Map<String, Value>, rules: &BTreeMap<String, Rule>) -> Result<(), String> {
    if patch.is_empty() || patch.keys().any(|k| !rules.contains_key(k)) {
        return Err("固件参数为空或含有不支持的项目".into());
    }
    let has_mem = patch.keys().any(|k| MEMORY_NAME_KEYS.contains(&k.as_str()));
    let has_non_mem = patch.keys().any(|k| !MEMORY_NAME_KEYS.contains(&k.as_str()));
    if has_mem && has_non_mem {
        return Err("内存设置须与其他固件设置分开确认".into());
    }
    if patch.contains_key("fw_mem_trcd_rp")
        && (patch.contains_key("fw_mem_trcd") || patch.contains_key("fw_mem_trp"))
    {
        return Err("合并时序 tRCD/tRP 与独立时序不能同时设置".into());
    }
    if patch.contains_key("fw_mem_profile") && patch.len() != 1 {
        return Err("内存配置方案须单独确认".into());
    }
    for (k, v) in patch {
        let rule = &rules[k];
        if rule.detected && rule.values.len() < 2 {
            return Err(format!("{}仅供查看", fw_name(k)));
        }
        if !rule.values.contains_val(v) {
            return Err(format!("{}的值无效", fw_name(k)));
        }
    }
    if let (Some(start), Some(stop)) = (
        patch.get("fw_charge_start").and_then(is_strict_int),
        patch.get("fw_charge_stop").and_then(is_strict_int),
    ) && stop - start < 5
    {
        return Err("停止充电的电量须比开始充电的电量至少高 5 个百分点".into());
    }
    Ok(())
}

pub fn validate(patch: &Map<String, Value>) -> Result<(), String> {
    let rules = rules_for(None, None);
    validate_with_rules(patch, &rules)?;
    for k in patch.keys() {
        let rule = &rules[k];
        if rule.detected {
            let cur = current_value(rule);
            let opts = rule_options(rule);
            if !cur.is_some_and(|c| opts.iter().any(|o| json_eq(o, &c))) {
                return Err(format!("{}无法恢复原值", fw_name(k)));
            }
        }
    }
    Ok(())
}

fn available<'a>(keys: impl IntoIterator<Item = &'a str>, rules: &BTreeMap<String, Rule>) -> (Map<String, Value>, Map<String, Value>) {
    let mut current = Map::new();
    let mut options = Map::new();
    let key_vec: Vec<&str> = keys.into_iter().collect();
    for &key in &key_vec {
        let Some(rule) = rules.get(key) else { continue };
        if read_text(&Path::new(ATTR_DIR).join(&rule.attribute).join("display_name")).as_deref()
            != Some(rule.label.as_str())
        {
            continue;
        }
        let Some(val) = current_value(rule) else { continue };
        let opts = rule_options(rule);
        if opts.len() > 1 && opts.iter().any(|o| json_eq(o, &val)) {
            options.insert(key.to_string(), Value::Array(opts));
        }
        current.insert(key.to_string(), val);
    }
    if key_vec.iter().any(|k| CHARGE_KEYS.contains(k)) {
        let all_charge = CHARGE_KEYS.iter().all(|&k| options.contains_key(k));
        let gap_ok = match (
            current.get("fw_charge_start").and_then(Value::as_i64),
            current.get("fw_charge_stop").and_then(Value::as_i64),
        ) {
            (Some(s), Some(e)) => e - s >= 5,
            _ => false,
        };
        if !all_charge || !gap_ok {
            for &k in CHARGE_KEYS {
                options.remove(k);
            }
        }
    }
    (current, options)
}

pub fn read_settings() -> Map<String, Value> {
    let info = platform_info();
    let pending = read_text(&Path::new(ATTR_DIR).join("pending_reboot"));
    let pending_val = match pending.as_deref() {
        Some("1") => Value::Bool(true),
        Some("0") => Value::Bool(false),
        _ => Value::Null,
    };
    let fw_memory = board_inventory::memory_modules(None);
    let fw_ifr = memory_snapshot(&info);
    let rules = rules_for(Some(&fw_ifr), Some(&fw_memory));

    let mut result = Map::new();
    result.insert("fw_info".into(), Value::Object(info));
    result.insert("fw_memory".into(), Value::Array(fw_memory));
    result.insert("fw_ifr".into(), fw_ifr.clone());
    result.insert("fw_options".into(), Value::Object(Map::new()));
    let mut warnings: Vec<Value> = Vec::new();
    result.insert("fw_pending_reboot".into(), pending_val);

    if rules.is_empty() {
        warnings.push(Value::String("此机型仅提供固件信息查看。".into()));
    } else {
        let (current, options) = available(rules.keys().map(String::as_str), &rules);
        for (k, v) in current {
            result.insert(k, v);
        }
        let opt_len = options.len();
        result.insert("fw_options".into(), Value::Object(options));
        if opt_len == 0 {
            warnings.push(Value::String("未取得可恢复的 Dell BIOS 参数，请检查系统服务和固件接口。".into()));
        } else if opt_len != rules.len() {
            warnings.push(Value::String("部分参数不可读取或受固件限制，仅允许修改可恢复的项目。".into()));
        }
    }
    result.insert("fw_warnings".into(), Value::Array(warnings));

    let saved = fw_ifr.get("values").and_then(Value::as_object);
    let opts_obj = result["fw_options"].as_object().unwrap();
    let mut status = Map::new();
    for &key in MEMORY_NAME_KEYS {
        let st = if opts_obj.contains_key(key) {
            "可设置"
        } else if result.contains_key(key) {
            "只读"
        } else if rules.contains_key(key) {
            "无法读取"
        } else if memory_ifr_key(key).is_some_and(|ik| saved.is_some_and(|s| s.contains_key(ik))) {
            "只读"
        } else {
            "固件未公开"
        };
        status.insert(key.into(), Value::String(st.into()));
    }
    result.insert("fw_memory_status".into(), Value::Object(status));
    result
}

fn write_attr(rule: &Rule, value: &Value) -> Result<(), String> {
    let text = match value {
        Value::String(s) => format!("{s}\n"),
        Value::Number(n) => format!("{n}\n"),
        _ => return Err("固件参数值无效".into()),
    };
    let path = Path::new(ATTR_DIR).join(&rule.attribute).join("current_value");
    let mut file = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| format!("无法写入固件参数：{e}"))?;
    file.write_all(text.as_bytes())
        .map_err(|_| "固件参数未完整写入".to_string())
}

fn verify_attr(key: &str, rule: &Rule, value: &Value) -> Result<(), String> {
    if rule.detected {
        let live = rules_for(None, None);
        if live.get(key) != Some(rule) || !rule_options(rule).iter().any(|o| json_eq(o, value)) {
            return Err(format!("{}的固件属性已改变", fw_name(key)));
        }
    }
    if current_value(rule).as_ref().is_none_or(|c| !json_eq(c, value)) {
        return Err(format!("{}回读不符", fw_name(key)));
    }
    Ok(())
}

fn memory_changes(rules: &BTreeMap<String, Rule>, expected: &Map<String, Value>) -> Vec<&'static str> {
    if expected.is_empty() {
        return Vec::new();
    }
    let live = rules_for(None, None);
    expected
        .iter()
        .filter(|(k, v)| {
            live.get(*k) != rules.get(*k)
                || current_value(&rules[*k]).as_ref().is_none_or(|c| !json_eq(c, v))
        })
        .map(|(k, _)| fw_name(k))
        .collect()
}

pub fn apply_settings(patch: &Map<String, Value>) -> Result<(), String> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _g = LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();

    let rules = rules_for(None, None);
    validate_with_rules(patch, &rules)?;
    let mut keys: BTreeSet<String> = patch.keys().cloned().collect();
    if keys.iter().any(|k| CHARGE_KEYS.contains(&k.as_str())) {
        for &c in CHARGE_KEYS {
            keys.insert(c.to_string());
        }
    }
    let (before, options) = available(keys.iter().map(String::as_str), &rules);
    for (k, v) in patch {
        let ok = options
            .get(k)
            .and_then(Value::as_array)
            .is_some_and(|opts| opts.iter().any(|o| json_eq(o, v)));
        if !ok {
            return Err(format!("{}不支持此选项或无法恢复原值", fw_name(k)));
        }
    }
    let mut target = before.clone();
    for (k, v) in patch {
        target.insert(k.clone(), v.clone());
    }
    validate_with_rules(&target, &rules)?;

    let mut watched = Map::new();
    if patch.keys().any(|k| rules[k].detected) {
        for (k, rule) in &rules {
            if rule.detected && !patch.contains_key(k)
                && let Some(val) = current_value(rule)
            {
                watched.insert(k.clone(), val);
            }
        }
    }

    let mut order: Vec<String> = rules.keys().cloned().collect();
    if patch.contains_key("fw_charge_start") || patch.contains_key("fw_charge_stop") {
        if target.get("fw_charge_mode").and_then(Value::as_str) != Some("Custom") {
            return Err("请先选择自定义充电策略".into());
        }
        if let (Some(ts), Some(bs)) = (
            target.get("fw_charge_start").and_then(Value::as_i64),
            before.get("fw_charge_stop").and_then(Value::as_i64),
        ) && ts > bs - 5
        {
            order.retain(|k| k != "fw_charge_start");
            if let Some(pos) = order.iter().position(|k| k == "fw_charge_stop") {
                order.insert(pos + 1, "fw_charge_start".into());
            }
        }
    }

    let mut attempted: Vec<String> = Vec::new();
    let res: Result<(), String> = (|| {
        for key in &order {
            let Some(new_val) = patch.get(key) else { continue };
            let old_val = &before[key];
            if json_eq(old_val, new_val) {
                continue;
            }
            let rule = &rules[key];
            verify_attr(key, rule, old_val)?;
            let allowed = rule_options(rule);
            if !allowed.iter().any(|o| json_eq(o, old_val)) || !allowed.iter().any(|o| json_eq(o, new_val)) {
                return Err(format!("{}的可用选项已改变", fw_name(key)));
            }
            attempted.push(key.clone());
            write_attr(rule, new_val)?;
            verify_attr(key, rule, new_val)?;
        }
        for key in &keys {
            verify_attr(key, &rules[key], &target[key])?;
        }
        let changed = memory_changes(&rules, &watched);
        if !changed.is_empty() {
            return Err(format!("其他内存参数已改变，{}", changed.join("、")));
        }
        Ok(())
    })();

    if let Err(err) = res {
        let mut failures: Vec<&'static str> = Vec::new();
        for key in attempted.iter().rev() {
            let rule = &rules[key];
            let old_val = &before[key];
            let restore_res: Result<(), String> = (|| {
                if current_value(rule).as_ref().is_none_or(|c| !json_eq(c, old_val)) {
                    if rule.detected
                        && (rules_for(None, None).get(key) != Some(rule)
                            || !rule_options(rule).iter().any(|o| json_eq(o, old_val)))
                    {
                        return Err(format!("{}的恢复条件已改变", fw_name(key)));
                    }
                    write_attr(rule, old_val)?;
                }
                verify_attr(key, rule, old_val)
            })();
            if restore_res.is_err() {
                failures.push(fw_name(key));
            }
        }
        if let Some(first) = attempted.first()
            && rules[first].detected
        {
            let mut merged = watched;
            for (k, v) in &before {
                merged.insert(k.clone(), v.clone());
            }
            for name in memory_changes(&rules, &merged) {
                if !failures.contains(&name) {
                    failures.push(name);
                }
            }
        }
        if !failures.is_empty() {
            return Err(format!(
                "固件写入失败，以下参数未能确认恢复原值。{}",
                failures.join("、")
            ));
        }
        return Err(err);
    }
    Ok(())
}
