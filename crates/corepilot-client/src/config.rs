// SPDX-License-Identifier: GPL-3.0-only
//! Client configuration persistence, built-in profiles, policy compiler, and XDG autostart.

use crate::i18n::{config_dir, tr};
use corepilot_automation::idle_policy;
use corepilot_protocol::store_json_atomic;
use serde_json::{Map, Value, json};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const DURATIONS: &[u64] = &[0, 300, 900, 1800];
pub const PERIODS: &[u64] = &[250, 500, 1000, 2000, 5000];

pub fn default_profiles() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("性能优先".into(), json!({"turbo": true, "epp": "performance"}));
    m.insert("日常均衡".into(), json!({"turbo": true, "epp": "balance_performance"}));
    m.insert("安静节能".into(), json!({"turbo": false, "epp": "balance_power"}));
    m.insert("电池续航".into(), json!({"turbo": false, "epp": "power"}));
    m
}

pub fn default_settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn load_config(path: &Path) -> Result<Map<String, Value>, String> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    val.as_object()
        .cloned()
        .ok_or_else(|| tr("配置格式无效。", "Invalid settings format.").to_string())
}

pub fn save_config(path: &Path, config: &Map<String, Value>) -> Result<(), String> {
    store_json_atomic(path, &Value::Object(config.clone())).map_err(|e| e.to_string())
}

pub fn compile_policy(config: &Map<String, Value>, saved: &Map<String, Value>) -> Map<String, Value> {
    let enabled = config.get("auto").and_then(Value::as_bool).unwrap_or(false)
        && !config.get("auto_paused").and_then(Value::as_bool).unwrap_or(false)
        && !config.get("monitor").and_then(Value::as_bool).unwrap_or(false);
    if !enabled {
        return idle_policy();
    }
    let default_name = config
        .get("default")
        .and_then(Value::as_str)
        .filter(|n| saved.contains_key(*n))
        .unwrap_or("")
        .to_string();
    let rules = config
        .get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let restore_on_exit = config
        .get("restore_on_exit")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut out = Map::new();
    out.insert("enabled".into(), Value::Bool(true));
    out.insert("default".into(), Value::String(default_name));
    out.insert("restore_on_exit".into(), Value::Bool(restore_on_exit));
    out.insert("profiles".into(), Value::Object(saved.clone()));
    out.insert("rules".into(), Value::Array(rules));
    out
}

pub fn autostart_file() -> PathBuf {
    let base = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".config")
        });
    base.join("autostart").join("corepilot.desktop")
}

pub fn autostart_enabled() -> bool {
    let path = autostart_file();
    let Ok(content) = fs::read_to_string(&path) else {
        return false;
    };
    let mut has_exec = false;
    let mut hidden = false;
    for line in content.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Exec=") {
            has_exec = !v.trim().is_empty();
        } else if let Some(v) = t.strip_prefix("Hidden=") {
            hidden = v.trim().eq_ignore_ascii_case("true");
        }
    }
    has_exec && !hidden
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let path = autostart_file();
    if !enabled {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let binary = env::var("COREPILOT_BIN").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| {
        format!(
            "{}/.local/bin/corepilot",
            env::var("HOME").unwrap_or_else(|_| "/tmp".into())
        )
    });
    if !Path::new(&binary).is_absolute() || !binary.chars().all(|c| !c.is_control()) {
        return Err(tr("请检查 CorePilot 启动程序的路径", "Check the path to the CorePilot launcher").into());
    }
    let mut escaped = String::with_capacity(binary.len());
    for ch in binary.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`') {
            escaped.push('\\');
        }
        if ch == '%' {
            escaped.push_str("%%");
        } else {
            escaped.push(ch);
        }
    }
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=CorePilot\nExec=\"{escaped}\" --tray\nTryExec={binary}\nIcon=io.corepilot.CorePilot\nTerminal=false\nStartupNotify=false\n"
    );
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    fs::write(&path, desktop).map_err(|e| e.to_string())
}
