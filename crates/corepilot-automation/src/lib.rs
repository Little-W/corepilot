// SPDX-License-Identifier: GPL-3.0-only
//! Ordered performance rules, /proc process matching, and rule evaluation engine.

use corepilot_protocol::{as_f64_finite, is_printable_str, is_strict_int};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const MAX_RULES: usize = 128;
pub const MAX_SERVICE_RULES: usize = MAX_RULES + 5;

const RULE_KEYS: &[&str] = &[
    "name",
    "power",
    "program",
    "start",
    "end",
    "metric",
    "high",
    "threshold",
    "margin",
    "delay",
    "profile",
    "enabled",
];

const WINE_LOADERS: &[&str] = &["wine", "wine64", "wine-preloader", "wine64-preloader"];

pub fn metric_max(key: &str) -> Option<i64> {
    match key {
        "load" | "gpu_load" | "battery" => Some(100),
        "temp" | "gpu" => Some(110),
        "watts" => Some(250),
        _ => None,
    }
}

pub fn idle_policy() -> Map<String, Value> {
    json!({
        "enabled": false,
        "rules": [],
        "profiles": {},
        "fallback": ""
    })
    .as_object()
    .unwrap()
    .clone()
}

pub fn check_string(value: Option<&Value>, limit: usize, optional: bool) -> Result<String, String> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err("请检查规则或方案名称".into());
    };
    if (!optional && s.trim().is_empty()) || s.chars().count() > limit || !is_printable_str(s) {
        return Err("请检查规则或方案名称".into());
    }
    Ok(s.to_string())
}

pub fn check_integer(value: Option<&Value>, low: i64, high: i64) -> Result<i64, String> {
    let Some(n) = value.and_then(is_strict_int) else {
        return Err(format!("请填写 {low} 至 {high} 的整数"));
    };
    if n < low || n > high {
        return Err(format!("请填写 {low} 至 {high} 的整数"));
    }
    Ok(n)
}

pub fn check_rule(rule: &Value) -> Result<(), String> {
    let Some(obj) = rule.as_object() else {
        return Err("规则格式不正确".into());
    };
    if obj.keys().any(|k| !RULE_KEYS.contains(&k.as_str())) {
        return Err("规则格式不正确".into());
    }
    check_string(obj.get("profile"), 24, false)?;
    if let Some(name) = obj.get("name") {
        check_string(Some(name), 48, true)?;
    }
    let app = match obj.get("program") {
        Some(v) => check_string(Some(v), 128, true)?,
        None => String::new(),
    };
    if app.contains('/') || app == "." || app == ".." {
        return Err("请使用程序文件名".into());
    }
    let power = match obj.get("power") {
        Some(v) => v.as_str().ok_or_else(|| "供电方式不可用".to_string())?,
        None => "any",
    };
    if !matches!(power, "any" | "ac" | "dc") {
        return Err("供电方式不可用".into());
    }
    let has_time = obj.contains_key("start") || obj.contains_key("end");
    if has_time {
        let start = check_integer(obj.get("start"), 0, 1439)?;
        let end = check_integer(obj.get("end"), 0, 1439)?;
        if start == end {
            return Err("起止时间应不同".into());
        }
    }
    let metric = match obj.get("metric") {
        Some(v) => v.as_str().ok_or_else(|| "监测指标不可用".to_string())?,
        None => "",
    };
    if !metric.is_empty() {
        let Some(max) = metric_max(metric) else {
            return Err("监测指标不可用".into());
        };
        check_integer(obj.get("threshold"), 0, max)?;
    }
    if metric.is_empty() && app.is_empty() && !has_time && power == "any" {
        return Err("请为规则指定至少一个触发条件".into());
    }
    if obj.get("enabled").is_some_and(|v| !v.is_boolean())
        || obj.get("high").is_some_and(|v| !v.is_boolean())
    {
        return Err("规则开关无效".into());
    }
    if let Some(delay) = obj.get("delay") {
        check_integer(Some(delay), 0, 600)?;
    }
    if let Some(margin) = obj.get("margin") {
        check_integer(Some(margin), 0, 50)?;
    }
    Ok(())
}

pub fn check_policy<F>(policy: &Value, validate_patch: F) -> Result<(), String>
where
    F: Fn(&Map<String, Value>) -> Result<(), String>,
{
    let Some(obj) = policy.as_object() else {
        return Err("自动切换配置格式无效".into());
    };
    let required = ["enabled", "rules", "profiles", "fallback"];
    for req in required {
        if !obj.contains_key(req) {
            return Err("自动切换配置格式无效".into());
        }
    }
    for k in obj.keys() {
        if !required.contains(&k.as_str()) && k != "restore_on_exit" {
            return Err("自动切换配置格式无效".into());
        }
    }
    if !obj["enabled"].is_boolean() {
        return Err("自动切换配置格式无效".into());
    }
    let restore_on_exit = match obj.get("restore_on_exit") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| "自动切换配置格式无效".to_string())?,
    };
    let fallback = check_string(obj.get("fallback"), 24, true)?;
    if restore_on_exit && !fallback.is_empty() {
        return Err("自动切换配置格式无效".into());
    }
    let Some(rules) = obj["rules"].as_array() else {
        return Err("最多可设置 128 条自定义规则".into());
    };
    let Some(profiles) = obj["profiles"].as_object() else {
        return Err("最多可设置 128 条自定义规则".into());
    };
    if rules.len() > MAX_SERVICE_RULES || profiles.len() > MAX_SERVICE_RULES + 1 {
        return Err("最多可设置 128 条自定义规则".into());
    }
    for (name, patch) in profiles {
        check_string(Some(&Value::String(name.clone())), 24, false)?;
        let Some(patch_obj) = patch.as_object() else {
            return Err("无法识别调校参数".into());
        };
        validate_patch(patch_obj)?;
    }
    if !fallback.is_empty() && !profiles.contains_key(&fallback) {
        return Err("默认方案不存在".into());
    }
    for r in rules {
        check_rule(r)?;
        let prof = r["profile"].as_str().unwrap_or("");
        if !profiles.contains_key(prof) {
            return Err("规则指向的方案不存在".into());
        }
    }
    Ok(())
}

fn wine_image(process_dir: &Path) -> Option<String> {
    let mut f = fs::File::open(process_dir.join("cmdline")).ok()?;
    let mut buf = [0u8; 8192];
    let n = f.read(&mut buf).ok()?;
    let data = &buf[..n];
    let first_end = data.iter().position(|&b| b == 0)?;
    let mut image = &data[..first_end];
    let base = String::from_utf8_lossy(image);
    let basename = base.rsplit('/').next().unwrap_or("");
    if WINE_LOADERS.contains(&basename) {
        let rest = &data[first_end + 1..];
        let second_end = rest.iter().position(|&b| b == 0)?;
        image = &rest[..second_end];
    }
    let text = String::from_utf8_lossy(image);
    let trimmed = text.trim_matches('"');
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or("");
    if name.to_ascii_lowercase().ends_with(".exe") {
        Some(name.to_string())
    } else {
        None
    }
}

pub fn running_in(proc_root: &Path, uid: u32, targets: &BTreeSet<String>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    if targets.is_empty() {
        return found;
    }
    let mut windows: HashMap<String, Vec<&String>> = HashMap::new();
    for target in targets {
        let lower = target.to_ascii_lowercase();
        if lower.ends_with(".exe") {
            windows.entry(lower).or_default().push(target);
        }
    }
    let Ok(entries) = fs::read_dir(proc_root) else {
        return found;
    };
    let has_windows = !windows.is_empty();
    let has_long = targets.iter().any(|t| t.len() >= 15);
    let mut comm_buf = [0u8; 64];
    let check_name = |name: &str, found: &mut BTreeSet<String>| -> bool {
        let mut matched = false;
        if targets.contains(name) {
            found.insert(name.to_string());
            matched = true;
        }
        if has_windows || has_long {
            let is_exe = name.len() >= 4
                && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".exe");
            if is_exe {
                if has_windows {
                    let lower = name.to_ascii_lowercase();
                    if let Some(list) = windows.get(&lower) {
                        for t in list {
                            found.insert((*t).clone());
                        }
                        matched = true;
                    }
                }
                if has_long && name.len() >= 15 && name.is_char_boundary(15) {
                    let prefix = &name[..15];
                    if targets.contains(prefix) {
                        found.insert(prefix.to_string());
                        matched = true;
                    }
                }
            }
        }
        matched
    };

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let bytes = fname.as_encoded_bytes();
        if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
            continue;
        }
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.uid() != uid {
            continue;
        }
        let mut comm_matched = false;
        if let Ok(mut file) = fs::File::open(p.join("comm"))
            && let Ok(n) = file.read(&mut comm_buf)
            && let Ok(raw) = std::str::from_utf8(&comm_buf[..n])
        {
            let comm = raw.trim_end_matches('\n');
            comm_matched = check_name(comm, &mut found);
        }
        if (!comm_matched || has_windows)
            && let Ok(exe_target) = fs::read_link(p.join("exe"))
            && let Some(raw_name) = exe_target.file_name().and_then(|x| x.to_str())
        {
            let name = raw_name.strip_suffix(" (deleted)").unwrap_or(raw_name);
            check_name(name, &mut found);
            if has_windows
                && WINE_LOADERS.contains(&name)
                && let Some(image) = wine_image(&p)
            {
                check_name(&image, &mut found);
            }
        }
        if found.len() == targets.len() {
            break;
        }
    }
    found
}

pub fn running(uid: u32, targets: &BTreeSet<String>) -> BTreeSet<String> {
    running_in(Path::new("/proc"), uid, targets)
}

pub fn rule_matches(
    rule: &Map<String, Value>,
    values: &Map<String, Value>,
    programs: &BTreeSet<String>,
    minute: i64,
    latched: bool,
) -> bool {
    if rule.get("enabled").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    if let Some(prog) = rule.get("program").and_then(Value::as_str)
        && !prog.is_empty()
        && !programs.contains(prog)
    {
        return false;
    }
    let power = rule.get("power").and_then(Value::as_str).unwrap_or("any");
    if power != "any" {
        let want_ac = power == "ac";
        if values.get("ac").and_then(Value::as_bool) != Some(want_ac) {
            return false;
        }
    }
    if let (Some(start), Some(end)) = (
        rule.get("start").and_then(Value::as_i64),
        rule.get("end").and_then(Value::as_i64),
    ) {
        let in_window = if start < end {
            minute >= start && minute < end
        } else {
            minute >= start || minute < end
        };
        if !in_window {
            return false;
        }
    }
    if let Some(metric) = rule.get("metric").and_then(Value::as_str)
        && !metric.is_empty()
    {
        let Some(v) = values.get(metric).and_then(as_f64_finite) else {
            return false;
        };
        let threshold = rule
            .get("threshold")
            .and_then(as_f64_finite)
            .unwrap_or(0.0);
        let high = rule.get("high").and_then(Value::as_bool).unwrap_or(true);
        let margin = rule.get("margin").and_then(as_f64_finite).unwrap_or(0.0);
        let excess = (v - threshold) * if high { 1.0 } else { -1.0 };
        return excess >= 0.0 || (latched && excess > -margin);
    }
    true
}

#[derive(Debug, Clone)]
pub struct Engine {
    pub policy: Map<String, Value>,
    pub resuming: bool,
    pub since: BTreeMap<usize, f64>,
    pub latched: HashSet<usize>,
    pub active: Option<(isize, String)>,
}

impl Engine {
    pub fn new(policy: Map<String, Value>, resuming: bool) -> Self {
        Self {
            policy,
            resuming,
            since: BTreeMap::new(),
            latched: HashSet::new(),
            active: None,
        }
    }

    pub fn retain_latched_since(&mut self) {
        let latched = &self.latched;
        self.since.retain(|i, _| latched.contains(i));
    }

    pub fn evaluate(
        &mut self,
        values: &Map<String, Value>,
        programs: &BTreeSet<String>,
        minute: i64,
        now: f64,
    ) -> Option<(isize, String)> {
        let rules = self
            .policy
            .get("rules")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut chosen: Option<(isize, String)> = None;
        for (i, rv) in rules.iter().enumerate() {
            let Some(rule) = rv.as_object() else { continue };
            if !rule_matches(rule, values, programs, minute, self.latched.contains(&i)) {
                self.since.remove(&i);
                self.latched.remove(&i);
                continue;
            }
            let started = *self.since.entry(i).or_insert(now);
            let delay = rule.get("delay").and_then(as_f64_finite).unwrap_or(0.0);
            if now - started >= delay {
                self.latched.insert(i);
                if chosen.is_none() {
                    let profile = rule
                        .get("profile")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    chosen = Some((i as isize, profile));
                }
            }
        }
        let restore_on_exit = self
            .policy
            .get("restore_on_exit")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let prior = self.active.as_ref().map(|(i, _)| *i).unwrap_or(-1);
        let rule_has_program = |idx: usize| {
            rules
                .get(idx)
                .and_then(Value::as_object)
                .and_then(|r| r.get("program"))
                .and_then(Value::as_str)
                .is_some_and(|p| !p.is_empty())
        };
        let continuing = restore_on_exit && prior >= 0 && rule_has_program(prior as usize);
        if (self.resuming && self.active.is_none() && chosen.is_none()) || continuing {
            let chosen_is_program = chosen
                .as_ref()
                .is_some_and(|(idx, _)| *idx >= 0 && rule_has_program(*idx as usize));
            if !chosen_is_program {
                let limit = chosen
                    .as_ref()
                    .map(|(idx, _)| *idx as usize)
                    .unwrap_or(rules.len());
                if self.since.keys().any(|&i| i < limit && rule_has_program(i)) {
                    return None;
                }
            }
        }
        let fallback = self
            .policy
            .get("fallback")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let selected = chosen.unwrap_or((-1, fallback));
        if self.active.as_ref() == Some(&selected) {
            return None;
        }
        self.active = Some(selected.clone());
        Some(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_engine_delay_and_hysteresis() {
        let policy = json!({
            "enabled": true,
            "fallback": "均衡",
            "profiles": {"游戏": {"pl1": 80}, "均衡": {"pl1": 45}},
            "rules": [{
                "name": "高温",
                "metric": "temp",
                "threshold": 80,
                "high": true,
                "margin": 5,
                "delay": 10,
                "profile": "游戏"
            }]
        })
        .as_object()
        .unwrap()
        .clone();
        check_policy(&Value::Object(policy.clone()), |_| Ok(())).unwrap();
        let mut engine = Engine::new(policy, false);
        let empty = BTreeSet::new();
        let hot = json!({"temp": 82}).as_object().unwrap().clone();
        // Before delay finishes -> fallback
        assert_eq!(
            engine.evaluate(&hot, &empty, 600, 100.0),
            Some((-1, "均衡".into()))
        );
        // After delay -> triggers rule 0
        assert_eq!(
            engine.evaluate(&hot, &empty, 600, 110.0),
            Some((0, "游戏".into()))
        );
        // Inside hysteresis margin (80 - 5 = 75, 76 > 75) -> stays latched
        let warm = json!({"temp": 76}).as_object().unwrap().clone();
        assert_eq!(engine.evaluate(&warm, &empty, 600, 115.0), None);
        // Below margin (75 <= 75) -> returns to fallback
        let cool = json!({"temp": 75}).as_object().unwrap().clone();
        assert_eq!(
            engine.evaluate(&cool, &empty, 600, 120.0),
            Some((-1, "均衡".into()))
        );
    }

    #[test]
    fn running_in_matches_short_renamed_long_and_windows_names() {
        let dir = std::env::temp_dir().join(format!("corepilot-auto-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let uid = fs::symlink_metadata(&dir).unwrap().uid();
        let make_proc = |pid: &str, comm: &str, exe: &str, cmdline: &[u8]| {
            let p = dir.join(pid);
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("comm"), format!("{comm}\n")).unwrap();
            std::os::unix::fs::symlink(exe, p.join("exe")).unwrap();
            fs::write(p.join("cmdline"), cmdline).unwrap();
        };
        make_proc("101", "shortapp", "/usr/bin/shortapp", b"/usr/bin/shortapp\0");
        make_proc("102", "worker", "/usr/bin/renamed_bin", b"/usr/bin/renamed_bin\0");
        make_proc("103", "VeryLongGameNam", "/opt/VeryLongGameName.exe", b"/opt/VeryLongGameName.exe\0");
        make_proc("104", "wine64-preload", "/usr/bin/wine64-preloader", b"/usr/bin/wine64-preloader\0C:\\Games\\Demo.EXE\0");

        let targets: BTreeSet<String> = ["shortapp", "renamed_bin", "VeryLongGameNam", "demo.exe"]
            .into_iter()
            .map(String::from)
            .collect();
        let matched = running_in(&dir, uid, &targets);
        assert_eq!(matched, targets);

        let short_only: BTreeSet<String> = ["shortapp"].into_iter().map(String::from).collect();
        assert_eq!(running_in(&dir, uid, &short_only), short_only);
        let _ = fs::remove_dir_all(&dir);
    }
}
