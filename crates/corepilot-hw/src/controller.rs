// SPDX-License-Identifier: GPL-3.0-only
//! Allowlisted platform controls used by the system service.

use crate::{dell, gpu_boost, gpu_target, hardware, lact_client};
use corepilot_protocol::{
    COOLING_MODES, FAN_BOOSTS, expected, is_cooling_mode, is_cpu_field, is_dell_field,
    is_graphics_field, is_known_field, validate_boost, validate_gpu_target, validate_lact_profile,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub enum ControlError {
    Message(String),
    Restore {
        message: String,
        pending: Map<String, Value>,
    },
}

impl ControlError {
    pub fn message(&self) -> &str {
        match self {
            ControlError::Message(m) | ControlError::Restore { message: m, .. } => m,
        }
    }
}

impl From<String> for ControlError {
    fn from(s: String) -> Self {
        ControlError::Message(s)
    }
}

fn verified_self_exe() -> Result<PathBuf, String> {
    let exe = fs::read_link("/proc/self/exe").map_err(|_| "服务可执行文件路径无效".to_string())?;
    if !exe.is_absolute() {
        return Err("服务可执行文件路径无效".into());
    }
    let mut ancestors: Vec<PathBuf> = exe.ancestors().map(PathBuf::from).collect();
    ancestors.reverse();
    for entry in ancestors {
        let info = fs::symlink_metadata(&entry).map_err(|_| "服务路径校验失败".to_string())?;
        let is_target = entry == exe;
        let type_ok = if is_target {
            info.file_type().is_file()
        } else {
            info.file_type().is_dir()
        };
        if info.uid() != 0 || (info.mode() & 0o022) != 0 || !type_ok {
            return Err("服务二进制及其上级目录必须由 root 持有且仅允许 root 写入".into());
        }
    }
    Ok(exe)
}

fn user_lact(selection: Option<&str>) -> Result<Map<String, Value>, String> {
    let raw = std::env::var("COREPILOT_UID").unwrap_or_default();
    if raw.is_empty() || raw.len() > 10 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("COREPILOT_UID 必须指定普通用户".into());
    }
    let uid: u32 = raw.parse().map_err(|_| "COREPILOT_UID 必须指定普通用户".to_string())?;
    if uid == 0 || uid == u32::MAX {
        return Err("COREPILOT_UID 必须指定普通用户".into());
    }
    let gid = unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return Err("COREPILOT_UID 指定的用户不存在".into());
        }
        let g = (*pw).pw_gid;
        if (*pw).pw_uid != uid || g == 0 || g == u32::MAX {
            return Err("显卡服务用户身份无效".into());
        }
        g
    };
    let exe = verified_self_exe()?;
    let mut cmd = Command::new(exe);
    cmd.args(["lact-worker", &uid.to_string(), &gid.to_string()])
        .current_dir("/")
        .env_clear()
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(move || {
            libc::umask(0o077);
            if libc::setgroups(0, std::ptr::null()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::setresgid(gid, gid, gid) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::setresuid(uid, uid, uid) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|_| "显卡服务用户进程未返回有效结果".to_string())?;
    let input = serde_json::to_vec(&selection).unwrap();
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&input);
    }
    let output = child
        .wait_with_output()
        .map_err(|_| "显卡服务用户进程未返回有效结果".to_string())?;
    if !output.status.success() {
        return Err("显卡服务用户进程未返回有效结果".into());
    }
    let val: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "显卡服务用户进程未返回有效结果".to_string())?;
    let Some(obj) = val.as_object() else {
        return Err("显卡服务用户进程未返回有效结果".into());
    };
    if let Some(err) = obj.get("error").and_then(Value::as_str) {
        return Err(format!("显卡服务请求失败，{err}"));
    }
    Ok(obj.clone())
}

fn lact_state(selection: Option<&str>) -> Result<Map<String, Value>, String> {
    if unsafe { libc::geteuid() == 0 } {
        return user_lact(selection);
    }
    let state = if let Some(sel) = selection {
        lact_client::set_profile(lact_client::SOCKET_PATH, sel.strip_prefix("name:"), sel == "auto")?
    } else {
        lact_client::list_profiles(lact_client::SOCKET_PATH)?
    };
    let profiles: Vec<Value> = state["profiles"]
        .as_object()
        .map(|m| m.keys().cloned().map(Value::String).collect())
        .unwrap_or_default();
    let mut out = Map::new();
    out.insert("profiles".into(), Value::Array(profiles));
    out.insert("auto_switch".into(), state["auto_switch"].clone());
    out.insert("current_profile".into(), state["current_profile"].clone());
    Ok(out)
}

pub fn lact_values(selection: Option<&str>) -> Result<Map<String, Value>, String> {
    if let Some(sel) = selection {
        validate_lact_profile(&Value::String(sel.to_string()))?;
    }
    let state = lact_state(selection)?;
    let Some(auto_switch) = state.get("auto_switch").and_then(Value::as_bool) else {
        return Err("显卡方案信息无效".into());
    };
    let profiles: Vec<Value> = match state.get("profiles") {
        Some(Value::Array(arr)) if arr.iter().all(Value::is_string) => arr.clone(),
        Some(Value::Object(obj)) => obj.keys().cloned().map(Value::String).collect(),
        _ => return Err("显卡方案信息无效".into()),
    };
    let Some(cur_val) = state.get("current_profile") else {
        return Err("显卡方案信息无效".into());
    };
    let active = match cur_val {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => return Err("显卡方案信息无效".into()),
    };
    let current = if auto_switch {
        "auto".to_string()
    } else if let Some(a) = active {
        format!("name:{a}")
    } else {
        "default".to_string()
    };
    if let Some(sel) = selection
        && current != sel
    {
        return Err("显卡方案回读与请求不一致".into());
    }
    let mut out = Map::new();
    out.insert("lact_profile".into(), Value::String(current));
    out.insert("lact_profiles".into(), Value::Array(profiles));
    out.insert("lact_current".into(), cur_val.clone());
    Ok(out)
}

pub fn device_parts(patch: &Map<String, Value>) -> Vec<Map<String, Value>> {
    let mut parts = Vec::new();
    let buckets: [fn(&str) -> bool; 5] = [
        is_dell_field,
        is_cpu_field,
        |k| k == "lact_profile",
        |k| k == "gpu_temp_target",
        |k| k == "gpu_dynamic_boost",
    ];
    for pred in buckets {
        let mut sub = Map::new();
        for (k, v) in patch {
            if pred(k) {
                sub.insert(k.clone(), v.clone());
            }
        }
        if !sub.is_empty() {
            parts.push(sub);
        }
    }
    parts
}

pub fn read_settings(recovering: Option<&Map<String, Value>>) -> Map<String, Value> {
    let want = |pred: fn(&str) -> bool| -> bool {
        match recovering {
            None => true,
            Some(m) => m.keys().any(|k| pred(k)),
        }
    };
    let mut result = Map::new();
    let mut locked: Vec<Value> = Vec::new();

    if want(is_cpu_field) {
        let cpu = hardware::read_settings();
        if let Some(Value::Array(l)) = cpu.get("locked") {
            locked.extend(l.iter().cloned());
        }
        for (k, v) in cpu {
            if k != "locked" {
                result.insert(k, v);
            }
        }
    }
    if want(is_dell_field) {
        let dev = dell::read_settings();
        if let Some(Value::Array(l)) = dev.get("dell_locked") {
            locked.extend(l.iter().cloned());
        }
        for (k, v) in dev {
            if k.starts_with("dell_") {
                result.insert(k, v);
            }
        }
    }
    if want(|k| k == "gpu_dynamic_boost")
        && let Some(b) = gpu_boost::read()
    {
        result.insert("gpu_dynamic_boost".into(), Value::Bool(b));
    }
    if want(|k| k == "gpu_temp_target")
        && let Some(t) = gpu_target::read()
    {
        result.insert("gpu_temp_target".into(), Value::from(t));
    }
    if want(|k| k == "lact_profile") {
        match lact_values(None) {
            Ok(lv) => {
                for (k, v) in lv {
                    result.insert(k, v);
                }
            }
            Err(e) => {
                result.insert("lact_error".into(), Value::String(e));
            }
        }
    }
    result.insert("locked".into(), Value::Array(locked));
    result
}

pub fn validate(patch: &Map<String, Value>) -> Result<(), String> {
    if patch.is_empty() || patch.keys().any(|k| !is_known_field(k)) {
        return Err("无法识别调校参数".into());
    }
    let cpu: Map<String, Value> = patch
        .iter()
        .filter(|(k, _)| is_cpu_field(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let dev: Map<String, Value> = patch
        .iter()
        .filter(|(k, _)| is_dell_field(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !cpu.is_empty() {
        hardware::validate(&cpu)?;
    }
    if !dev.is_empty() {
        dell::validate(&dev)?;
    }
    if let Some(v) = patch.get("gpu_temp_target") {
        validate_gpu_target(v)?;
    }
    if let Some(v) = patch.get("gpu_dynamic_boost") {
        validate_boost(v)?;
    }
    if let Some(v) = patch.get("lact_profile") {
        validate_lact_profile(v)?;
    }
    Ok(())
}

fn write_device(part: &Map<String, Value>) -> Result<(), String> {
    if let Some(lp) = part.get("lact_profile").and_then(Value::as_str) {
        lact_values(Some(lp))?;
        Ok(())
    } else if let Some(gt) = part.get("gpu_temp_target").and_then(Value::as_i64) {
        gpu_target::apply(gt)
    } else if let Some(gb) = part.get("gpu_dynamic_boost").and_then(Value::as_bool) {
        gpu_boost::apply(gb)
    } else if part.keys().any(|k| is_dell_field(k)) {
        dell::apply_settings(part)
    } else {
        hardware::apply_settings(part)
    }
}

pub fn mode_originals(current: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut original = expected(current, patch);
    if !patch.keys().any(|k| is_cooling_mode(k)) {
        return original;
    }
    let locked: BTreeSet<&str> = current
        .get("locked")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut related: Vec<&str> = Vec::new();
    related.extend(COOLING_MODES);
    related.extend(FAN_BOOSTS);
    related.extend(["pl1", "pl2", "mmio_pl1", "mmio_pl2", "temp_limit"]);
    if !patch.contains_key("epp") && !patch.contains_key("epp_value") {
        related.push(if current.contains_key("epp_value") { "epp_value" } else { "epp" });
    }
    for key in related {
        if patch.contains_key(key) || locked.contains(key) {
            continue;
        }
        if let Some(val) = current.get(key) {
            let mut single = Map::new();
            single.insert(key.to_string(), val.clone());
            if validate(&single).is_ok() {
                original.insert(key.to_string(), val.clone());
            }
        }
    }
    original
}

pub fn apply_settings(patch: &Map<String, Value>, restoring: bool) -> Result<(), ControlError> {
    validate(patch)?;
    let groups = device_parts(patch);
    let has_gfx = patch.keys().any(|k| is_graphics_field(k));
    let has_cooling = patch.keys().any(|k| is_cooling_mode(k));
    if groups.len() == 1 && (restoring || !(has_gfx || has_cooling)) {
        return write_device(patch).map_err(ControlError::Message);
    }
    let values = if groups.len() > 1 || has_cooling {
        read_settings(None)
    } else if patch.contains_key("lact_profile") {
        lact_values(None)?
    } else {
        read_settings(Some(patch))
    };
    let locked: BTreeSet<&str> = values
        .get("locked")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if patch.keys().any(|k| !values.contains_key(k) || locked.contains(k.as_str())) {
        return Err(ControlError::Message("部分参数无法读取或已锁定".into()));
    }
    if let Some(lp) = patch.get("lact_profile").and_then(Value::as_str)
        && let Some(name) = lp.strip_prefix("name:")
    {
        let exists = values
            .get("lact_profiles")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(name)));
        if !exists {
            return Err(ControlError::Message("显卡方案不存在".into()));
        }
    }
    let before = mode_originals(&values, patch);
    validate(&before)?;

    let mut backups: Vec<Map<String, Value>> = Vec::new();
    for part in &groups {
        let old = expected(&before, part);
        let needs_backup = part.keys().any(|k| is_graphics_field(k));
        if needs_backup {
            backups.push(old.clone());
        }
        if let Err(exc) = write_device(part) {
            let mut errors = Vec::new();
            let mut pending = Map::new();
            let restore_list: Vec<Map<String, Value>> = if has_cooling {
                device_parts(&before)
                    .into_iter()
                    .filter(|p| {
                        p.keys().any(|k| is_cpu_field(k))
                            || backups.iter().any(|b| p.keys().any(|k| b.contains_key(k)))
                    })
                    .collect()
            } else {
                backups.into_iter().rev().collect()
            };
            for old_part in restore_list {
                if let Err(err) = write_device(&old_part) {
                    for (k, v) in old_part {
                        pending.insert(k, v);
                    }
                    errors.push(err);
                }
            }
            if !errors.is_empty() {
                return Err(ControlError::Restore {
                    message: format!("{exc}。恢复失败，{}", errors.join("、")),
                    pending,
                });
            }
            return Err(ControlError::Message(exc));
        }
        if !needs_backup {
            backups.push(old);
        }
    }
    Ok(())
}
