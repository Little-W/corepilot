// SPDX-License-Identifier: GPL-3.0-only
//! Shared CorePilot protocol constants, profile diff/patch logic, and JSON helpers.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use tempfile::NamedTempFile;

pub const PROTOCOL_VERSION: u32 = 2;
pub const SOCKET_PATH: &str = "/run/corepilot/control.sock";
pub const LOCK_PATH: &str = "/run/corepilot.lock";
pub const MAX_LINE_BYTES: usize = 512 * 1024;
pub const TRANSACTION_TIMEOUT_SECS: u64 = 25;

pub const CPU_FIELDS: &[&str] = &[
    "min_perf_pct",
    "max_perf_pct",
    "hwp_dynamic_boost",
    "turbo",
    "epp",
    "ratios",
    "pl1",
    "pl2",
    "tau",
    "temp_limit",
    "offsets",
    "pl1_clamp",
    "pl2_clamp",
    "tau2",
    "ring_min",
    "ring_max",
    "epp_value",
    "energy_perf_bias",
    "c1e",
    "clock_modulation",
    "mmio_pl1",
    "mmio_pl2",
    "mmio_tau",
    "mmio_tau2",
    "idle_limit",
    "power_balance_core",
    "power_balance_gpu",
];

pub const DELL_FIELDS: &[&str] = &[
    "dell_profile",
    "dell_thermal",
    "dell_fan_cpu",
    "dell_fan_gpu",
    "dell_brightness",
    "dell_timeout",
    "dell_trigger_keyboard",
    "dell_trigger_touchpad",
    "dell_rgb",
];

pub const GRAPHICS_FIELDS: &[&str] = &["lact_profile", "gpu_temp_target", "gpu_dynamic_boost"];

pub const COOLING_MODES: &[&str] = &["dell_profile", "dell_thermal"];
pub const FAN_BOOSTS: &[&str] = &["dell_fan_cpu", "dell_fan_gpu"];

pub const MODE_CONTROLS: &[&str] = &[
    "dell_profile",
    "dell_thermal",
    "dell_fan_cpu",
    "dell_fan_gpu",
    "pl1",
    "pl2",
    "mmio_pl1",
    "mmio_pl2",
    "turbo",
    "ratios",
    "epp",
    "epp_value",
    "min_perf_pct",
    "max_perf_pct",
    "temp_limit",
    "gpu_temp_target",
    "offsets",
];

pub const FAN_DURATIONS: &[i64] = &[0, 300, 900, 1800];

pub fn is_cpu_field(key: &str) -> bool {
    CPU_FIELDS.contains(&key)
}

pub fn is_dell_field(key: &str) -> bool {
    DELL_FIELDS.contains(&key)
}

pub fn is_graphics_field(key: &str) -> bool {
    GRAPHICS_FIELDS.contains(&key)
}

pub fn is_known_field(key: &str) -> bool {
    is_cpu_field(key) || is_dell_field(key) || is_graphics_field(key)
}

pub fn is_cooling_mode(key: &str) -> bool {
    COOLING_MODES.contains(&key)
}

pub fn is_fan_boost(key: &str) -> bool {
    FAN_BOOSTS.contains(&key)
}

pub fn is_mode_control(key: &str) -> bool {
    MODE_CONTROLS.contains(&key)
}

pub fn field_name_zh(key: &str) -> &'static str {
    match key {
        "gpu_dynamic_boost" => "NVIDIA 动态加速",
        "gpu_temp_target" => "显卡目标温度",
        "lact_profile" => "显卡方案",
        "dell_profile" => "G 模式",
        "dell_thermal" => "机身温控策略",
        "dell_fan_cpu" => "CPU 风扇增强",
        "dell_fan_gpu" => "GPU 风扇增强",
        "dell_brightness" => "键盘背光",
        "dell_timeout" => "背光超时",
        "dell_trigger_keyboard" => "键盘触发",
        "dell_trigger_touchpad" => "触摸板触发",
        "dell_rgb" => "四区灯效",
        "min_perf_pct" => "最低性能",
        "max_perf_pct" => "最高性能",
        "hwp_dynamic_boost" => "动态性能提升",
        "turbo" => "睿频",
        "epp" => "能效偏好",
        "ratios" => "睿频倍率",
        "pl1" => "持续功耗 PL1",
        "pl2" => "短时功耗 PL2",
        "tau" => "功耗时间窗口",
        "temp_limit" => "温度上限",
        "offsets" => "电压偏移",
        "pl1_clamp" => "PL1 强制限制",
        "pl2_clamp" => "PL2 强制限制",
        "tau2" => "PL2 时间窗口",
        "ring_min" => "缓存最低倍率",
        "ring_max" => "缓存最高倍率",
        "epp_value" => "Speed Shift EPP",
        "energy_perf_bias" => "能效偏置 EPB",
        "c1e" => "增强型空闲状态 C1E",
        "clock_modulation" => "时钟调制占空比",
        "mmio_pl1" => "MMIO 持续功耗",
        "mmio_pl2" => "MMIO 短时功耗",
        "mmio_tau" => "MMIO PL1 时间",
        "mmio_tau2" => "MMIO PL2 时间",
        "idle_limit" => "最深空闲状态",
        "power_balance_core" => "核心功耗权重",
        "power_balance_gpu" => "核显功耗权重",
        _ => "未知参数",
    }
}

pub fn profile_thermal(profile: &str) -> Option<&'static str> {
    match profile {
        "cool" => Some("cool"),
        "quiet" => Some("quiet"),
        "balanced" => Some("balanced"),
        "balanced-performance" => Some("performance"),
        "performance" => Some("performance"),
        "custom" => Some("balanced"),
        _ => None,
    }
}

pub fn coupled(current: &Map<String, Value>, desired: &Map<String, Value>) -> Map<String, Value> {
    if current.get("dell_linked").and_then(Value::as_bool) != Some(true) {
        return desired.clone();
    }
    let mut result = desired.clone();
    if let Some(profile) = desired.get("dell_profile").and_then(Value::as_str)
        && !desired.contains_key("dell_thermal")
        && let Some(thermal) = profile_thermal(profile)
    {
        result.insert("dell_thermal".into(), Value::String(thermal.into()));
    }
    if let Some(mode) = desired.get("dell_thermal").and_then(Value::as_str)
        && !desired.contains_key("dell_profile")
    {
        let current_thermal = current
            .get("dell_profile")
            .and_then(Value::as_str)
            .and_then(profile_thermal);
        if current_thermal != Some(mode) {
            let prof = if mode == "performance" {
                "balanced-performance"
            } else {
                mode
            };
            result.insert("dell_profile".into(), Value::String(prof.into()));
        }
    }
    result
}

pub fn selected(data: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for &key in CPU_FIELDS
        .iter()
        .chain(DELL_FIELDS.iter())
        .chain(GRAPHICS_FIELDS.iter())
    {
        if let Some(v) = data.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    out
}

pub fn snapshot(data: &Map<String, Value>) -> Map<String, Value> {
    let locked: BTreeSet<&str> = data
        .get("locked")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut saved = Map::new();
    for (k, v) in selected(data) {
        if !locked.contains(k.as_str()) {
            saved.insert(k, v);
        }
    }
    if let Some(Value::Object(offsets)) = saved.get_mut("offsets")
        && let Some(vlocked) = data.get("voltage_locked").and_then(Value::as_array)
    {
        for domain in vlocked.iter().filter_map(Value::as_str) {
            offsets.remove(domain);
        }
        if offsets.is_empty() {
            saved.remove("offsets");
        }
    }
    if saved.contains_key("epp_value") {
        saved.remove("epp");
    }
    saved
}

pub fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                xi == yi
            } else if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                xu == yu
            } else if let (Some(xf), Some(yf)) = (x.as_f64(), y.as_f64()) {
                xf == yf
            } else {
                false
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| json_eq(l, r))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|yv| json_eq(v, yv)))
        }
        _ => a == b,
    }
}

pub fn diff(
    current: &Map<String, Value>,
    desired: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let desired = coupled(current, desired);
    let mut patch = Map::new();
    for (k, v) in selected(&desired) {
        let Some(cur) = current.get(&k) else {
            return Err(format!("当前无法调整{}", field_name_zh(&k)));
        };
        if k == "offsets" {
            let (Some(vo), Some(co)) = (v.as_object(), cur.as_object()) else {
                return Err("当前电压域与方案不一致".into());
            };
            if vo.keys().any(|d| !co.contains_key(d)) {
                return Err("当前电压域与方案不一致".into());
            }
            let mut changed = Map::new();
            for (domain, val) in vo {
                let (Some(cv), Some(nv)) = (co[domain].as_f64(), val.as_f64()) else {
                    return Err("当前电压域与方案不一致".into());
                };
                if (cv - nv).abs() > 0.4800001 {
                    changed.insert(domain.clone(), val.clone());
                }
            }
            if !changed.is_empty() {
                patch.insert(k, Value::Object(changed));
            }
        } else if !json_eq(&v, cur) {
            patch.insert(k, v);
        }
    }
    Ok(patch)
}

pub fn mode_diff(
    current: &Map<String, Value>,
    desired: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut changes = diff(current, desired)?;
    // RAPL encodes four evenly spaced windows per power of two. The MSR
    // writer picks the shorter window when two are equally close.
    for (key, minimum) in [("tau", 1.0), ("tau2", 1.0 / 1024.0)] {
        if let Some(seconds) = changes.get(key).and_then(Value::as_f64)
            && (minimum..=128.0).contains(&seconds)
        {
            let step = 2_f64.powi(seconds.log2().floor() as i32 - 2);
            let encoded = (seconds / step - 0.5).ceil() * step;
            if current.get(key).and_then(Value::as_f64) == Some(encoded) {
                changes.remove(key);
            }
        }
    }
    if current.get("gpu_dynamic_boost").and_then(Value::as_bool) == Some(true)
        && !desired.contains_key("gpu_dynamic_boost")
    {
        changes.insert("gpu_dynamic_boost".into(), Value::Bool(false));
    }
    Ok(changes)
}

pub fn mode_patch(
    current: &Map<String, Value>,
    desired: &Map<String, Value>,
    changes: &Map<String, Value>,
) -> Map<String, Value> {
    let has_cooling = changes.keys().any(|k| is_cooling_mode(k));
    let perf_change = !changes.is_empty()
        && desired.get("dell_profile").and_then(Value::as_str) == Some("performance");
    if !has_cooling && !perf_change {
        return changes.clone();
    }
    let locked: BTreeSet<&str> = current
        .get("locked")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut out = changes.clone();
    for (k, v) in desired {
        if is_mode_control(k) && !locked.contains(k.as_str()) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

pub fn expected(settings: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in patch {
        if k == "offsets" {
            if let (Some(po), Some(so)) = (
                v.as_object(),
                settings.get("offsets").and_then(Value::as_object),
            ) {
                let mut sub = Map::new();
                for d in po.keys() {
                    if let Some(sv) = so.get(d) {
                        sub.insert(d.clone(), sv.clone());
                    }
                }
                out.insert(k.clone(), Value::Object(sub));
            }
        } else if let Some(sv) = settings.get(k) {
            out.insert(k.clone(), sv.clone());
        }
    }
    out
}

pub fn validate_gpu_target(value: &Value) -> Result<(), String> {
    match value.as_i64() {
        Some(0 | 87) if !value.is_f64() => Ok(()),
        _ => Err("显卡目标温度无效".into()),
    }
}

pub fn validate_boost(value: &Value) -> Result<(), String> {
    if value.is_boolean() {
        Ok(())
    } else {
        Err("NVIDIA 动态加速选项无效".into())
    }
}

pub fn is_printable_str(s: &str) -> bool {
    s.chars().all(|c| !c.is_control())
}

pub fn validate_lact_profile(value: &Value) -> Result<(), String> {
    let Some(name) = value.as_str() else {
        return Err("显卡方案标识无效".into());
    };
    if !is_printable_str(name) {
        return Err("显卡方案标识无效".into());
    }
    if name == "auto" || name == "default" {
        return Ok(());
    }
    if let Some(rest) = name.strip_prefix("name:")
        && !rest.trim().is_empty()
        && name.chars().count() <= 200
    {
        return Ok(());
    }
    Err("显卡方案标识无效".into())
}

pub fn encode_line(value: &Value) -> Result<Vec<u8>, String> {
    let mut out = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    out.push(b'\n');
    Ok(out)
}

pub fn store_json_atomic(path: &Path, data: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(parent)?;
    let bytes = serde_json::to_vec_pretty(data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub fn is_strict_int(v: &Value) -> Option<i64> {
    if v.is_boolean() {
        return None;
    }
    v.as_i64()
}

pub fn as_f64_finite(v: &Value) -> Option<f64> {
    if v.is_boolean() {
        return None;
    }
    v.as_f64().filter(|x| x.is_finite())
}

pub fn overlay_map(base: &Map<String, Value>, changes: &Map<String, Value>) -> Map<String, Value> {
    let mut result = base.clone();
    for (k, v) in changes {
        result.insert(k.clone(), v.clone());
    }
    if let Some(Value::Object(ch_off)) = changes.get("offsets") {
        let mut merged = base
            .get("offsets")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in ch_off {
            merged.insert(k.clone(), v.clone());
        }
        result.insert("offsets".into(), Value::Object(merged));
    }
    if changes.contains_key("epp") {
        result.remove("epp_value");
    } else if changes.contains_key("epp_value") {
        result.remove("epp");
    }
    result
}

pub fn round_digits(value: f64, digits: i32) -> f64 {
    let factor = 10_f64.powi(digits);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 { 0.0 } else { rounded }
}

pub fn btree_to_map(m: BTreeMap<String, Value>) -> Map<String, Value> {
    m.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_matches_only_the_nearest_msr_window() {
        let current = json!({"tau":56.0, "tau2":96.0, "mmio_tau2":96.0});
        let compare = |profile: Value| {
            mode_diff(current.as_object().unwrap(), profile.as_object().unwrap()).unwrap()
        };
        assert!(compare(json!({"tau":60.0, "tau2":90.0})).is_empty());
        assert_eq!(compare(json!({"tau2":88.0}))["tau2"], 88.0);
        assert_eq!(compare(json!({"tau":60.01}))["tau"], 60.01);
        assert_eq!(compare(json!({"mmio_tau2":90.0}))["mmio_tau2"], 90.0);
        assert_eq!(compare(json!({"tau2":0.0}))["tau2"], 0.0);
    }

    #[test]
    fn test_diff_and_mode_patch() {
        let current = json!({
            "pl1": 45.0,
            "pl2": 90.0,
            "dell_profile": "balanced",
            "dell_thermal": "balanced",
            "dell_linked": true,
            "gpu_dynamic_boost": true,
            "offsets": {"core": -50.0, "cache": -50.0},
            "locked": []
        })
        .as_object()
        .unwrap()
        .clone();
        let desired = json!({
            "pl1": 65.0,
            "dell_profile": "performance",
            "offsets": {"core": -50.2, "cache": -60.0}
        })
        .as_object()
        .unwrap()
        .clone();
        let changes = mode_diff(&current, &desired).unwrap();
        assert_eq!(changes.get("pl1"), Some(&json!(65.0)));
        assert_eq!(changes.get("dell_thermal"), Some(&json!("performance")));
        assert_eq!(changes.get("gpu_dynamic_boost"), Some(&json!(false)));
        let offsets = changes.get("offsets").unwrap().as_object().unwrap();
        assert!(!offsets.contains_key("core"));
        assert_eq!(offsets.get("cache"), Some(&json!(-60.0)));
    }

    #[test]
    fn atomic_storage_preserves_existing_directory_access() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["program.json", "private/profile.json"] {
            let path = root.path().join(name);
            store_json_atomic(&path, &json!({"active": "Game Mode"})).unwrap();
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
        assert_eq!(fs::metadata(root.path()).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::metadata(root.path().join("private")).unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn test_validate_lact_profile() {
        assert!(validate_lact_profile(&json!("auto")).is_ok());
        assert!(validate_lact_profile(&json!("default")).is_ok());
        assert!(validate_lact_profile(&json!("name:Gaming")).is_ok());
        assert!(validate_lact_profile(&json!("name:   ")).is_err());
        assert!(validate_lact_profile(&json!("bad")).is_err());
    }
}
