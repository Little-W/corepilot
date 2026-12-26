// SPDX-License-Identifier: GPL-3.0-only
//! Request NVIDIA Dynamic Boost per profile and only stop instances started by CorePilot.

use crate::power_owner::systemctl;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use tempfile::NamedTempFile;

const UNIT: &str = "nvidia-powerd.service";
const GPUS_DIR: &str = "/proc/driver/nvidia/gpus";
const MARK_PATH: &str = "/run/corepilot/gpu-boost.json";
const UNAVAILABLE: &str = "当前无法使用 NVIDIA 动态加速";

fn lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn supported() -> bool {
    let Ok(rd) = fs::read_dir(GPUS_DIR) else {
        return false;
    };
    for entry in rd.flatten() {
        let p = entry.path().join("power");
        if let Ok(raw) = fs::read_to_string(&p) {
            for line in raw.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim() == "Notebook Dynamic Boost"
                    && v.trim() == "Supported"
                {
                    return true;
                }
            }
        }
    }
    false
}

fn valid_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && s.bytes().any(|b| b != b'0')
}

fn service_state() -> Result<Option<String>, String> {
    let output = systemctl(&[
        "show",
        "--property=Id,LoadState,UnitFileState,ActiveState,SubState,InvocationID",
        UNIT,
    ])?;
    let mut id = "";
    let mut load = "";
    let mut file_state = "";
    let mut active = "";
    let mut sub = "";
    let mut inv = "";
    for line in output.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "Id" => id = v,
                "LoadState" => load = v,
                "UnitFileState" => file_state = v,
                "ActiveState" => active = v,
                "SubState" => sub = v,
                "InvocationID" => inv = v,
                _ => {}
            }
        }
    }
    if id != UNIT {
        return Err("无法核实 NVIDIA 动态加速服务的名称".into());
    }
    if matches!(load, "masked" | "not-found") || matches!(file_state, "masked" | "masked-runtime") {
        return Ok(None);
    }
    if load != "loaded"
        || !matches!(
            file_state,
            "enabled" | "enabled-runtime" | "disabled" | "static" | "indirect" | "linked" | "linked-runtime"
        )
    {
        return Err(UNAVAILABLE.into());
    }
    if matches!(active, "inactive" | "failed") {
        return Ok(Some(String::new()));
    }
    if active == "active" && sub == "running" && valid_id(inv) {
        return Ok(Some(inv.to_string()));
    }
    Err("无法确认 NVIDIA 动态加速服务的运行实例".into())
}

fn read_record() -> Result<Option<String>, String> {
    let raw = match fs::read_to_string(MARK_PATH) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if raw.len() > 512 {
        return Err("动态加速请求记录过长".into());
    }
    let data: Value = serde_json::from_str(&raw).map_err(|_| "动态加速请求记录无效".to_string())?;
    let Some(obj) = data.as_object() else {
        return Err("动态加速请求记录无效".into());
    };
    if obj.len() != 2
        || obj.get("requested").and_then(Value::as_bool) != Some(true)
    {
        return Err("动态加速请求记录无效".into());
    }
    let Some(inv) = obj.get("invocation_id").and_then(Value::as_str) else {
        return Err("动态加速请求记录无效".into());
    };
    if !inv.is_empty() && !valid_id(inv) {
        return Err("动态加速请求记录无效".into());
    }
    Ok(Some(inv.to_string()))
}

pub fn read() -> Option<bool> {
    if unsafe { libc::geteuid() != 0 } {
        return None;
    }
    let _g = lock().lock().ok()?;
    if !supported() {
        return None;
    }
    let current = service_state().ok()??;
    let rec = read_record().ok()?;
    Some(!current.is_empty() && rec.as_deref().is_some_and(|r| r.is_empty() || r == current))
}

fn stop_instance(invocation: &str) -> Result<(), String> {
    if !invocation.is_empty() && service_state()?.as_deref() == Some(invocation) {
        systemctl(&["stop", UNIT])?;
        if service_state()?.as_deref() == Some(invocation) {
            return Err("NVIDIA 动态加速服务尚未停止".into());
        }
    }
    Ok(())
}

pub fn restore() -> Result<(), String> {
    if unsafe { libc::geteuid() != 0 } {
        return Ok(());
    }
    let _g = lock().lock().unwrap();
    let Some(invocation) = read_record().map_err(|_| "无法恢复 NVIDIA 动态加速服务".to_string())? else {
        return Ok(());
    };
    stop_instance(&invocation)?;
    let _ = fs::remove_file(MARK_PATH);
    Ok(())
}

fn request_enable() -> Result<(), String> {
    if !supported() {
        return Err(UNAVAILABLE.into());
    }
    let Some(current) = service_state()? else {
        return Err(UNAVAILABLE.into());
    };
    let old = read_record()?;
    if !current.is_empty() && old.as_deref().is_some_and(|r| r.is_empty() || r == current) {
        return Ok(());
    }
    if old.is_some() {
        let _ = fs::remove_file(MARK_PATH);
    }
    let parent = Path::new(MARK_PATH).parent().unwrap();
    let mut tmp = NamedTempFile::new_in(parent).map_err(|_| UNAVAILABLE.to_string())?;
    let mut invocation = String::new();
    let res: Result<(), String> = (|| {
        if current.is_empty() {
            systemctl(&["start", UNIT])?;
            invocation = service_state()?.unwrap_or_default();
            if invocation.is_empty() {
                return Err("NVIDIA 动态加速服务启动后未运行".into());
            }
        }
        let payload = json!({"requested": true, "invocation_id": invocation});
        let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
        tmp.write_all(&bytes).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(MARK_PATH).map_err(|e| e.error.to_string())?;
        let expected = if invocation.is_empty() { &current } else { &invocation };
        if service_state()?.as_deref() != Some(expected.as_str()) {
            return Err("NVIDIA 动态加速服务实例已变化".into());
        }
        Ok(())
    })();
    if let Err(e) = res {
        let _ = stop_instance(&invocation);
        let _ = fs::remove_file(MARK_PATH);
        return Err(e);
    }
    Ok(())
}

pub fn apply(enabled: bool) -> Result<(), String> {
    if unsafe { libc::geteuid() != 0 } {
        return Err(UNAVAILABLE.into());
    }
    if !enabled {
        return restore();
    }
    let _g = lock().lock().unwrap();
    request_enable()
}
