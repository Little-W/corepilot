// SPDX-License-Identifier: GPL-3.0-only
//! LACT operations run outside GTK and explicitly verify the active profile before trials.

use super::*;
use corepilot_hw::lact_client::{self as lact, SOCKET_PATH};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn read(command: &str, id: &Value) -> Result<Value, String> {
    lact::request(SOCKET_PATH, command, Some(json!({"id":id})))
}

pub(super) fn profiles() -> Result<Value, String> {
    lact::list_profiles(SOCKET_PATH).map(Value::Object)
}

pub(super) fn snapshot(id: Value) -> Result<Value, String> {
    let system = lact::request(SOCKET_PATH, "system_info", None)?;
    let devices = lact::request(SOCKET_PATH, "list_devices", None)?;
    let Some(all) = devices.as_array() else {
        return Err(tr("无法读取显卡设备列表。", "Invalid device list.").into());
    };
    let id = if id.is_null() {
        devices[0]["id"].clone()
    } else {
        id
    };
    let mut s = json!({"devices":devices,"id":id,"profiles":profiles()?,"system":system});
    if !id.is_null() {
        if !all.iter().any(|d| d["id"] == id) {
            return Err(tr(
                "所选显卡已不可用，请重新读取设备列表。",
                "The selected GPU is no longer available. Reload the device list.",
            )
            .into());
        }
        s["info"] = lact::request(
            SOCKET_PATH,
            "device_info",
            Some(json!({"id":id,"include_api_info":false})),
        )?;
        s["stats"] = read("device_stats", &id)?;
        s["config"] = read("get_gpu_config", &id)?;
        let mut warnings = Vec::new();
        for (key, op) in [
            ("clocks", "device_clocks_info"),
            ("states", "get_power_states"),
        ] {
            match read(op, &id) {
                Ok(data) => s[key] = data,
                Err(err) => warnings.push(err),
            }
        }
        s["warnings"] = json!(warnings);
    }
    Ok(s)
}

pub(super) fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|t| same(v, t)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, t)| same(v, t))
        }
        (Value::Number(x), Value::Number(y)) if x.is_f64() && y.is_f64() => {
            let (a, b) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
        }
        _ => json_eq(a, b),
    }
}

fn guard(blocked: &AtomicBool) -> Result<(), String> {
    if blocked.load(Ordering::Acquire) {
        Err(tr(
            "仅监测模式下不能更改显卡设置或方案。",
            "Monitor-only mode prevents changes to GPU settings and profiles.",
        )
        .into())
    } else {
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Trial {
    pub deadline: Instant,
    pub id: Value,
    pub config: Value,
    pub profiles: Value,
}

fn verify(id: &Value, config: &Value, state: &Value) -> Result<(), String> {
    let now = profiles()?;
    if state["current_profile"] != now["current_profile"]
        || state["auto_switch"] != now["auto_switch"]
        || !same(&read("get_gpu_config", id)?, config)
    {
        return Err(tr(
            "显卡方案或显卡配置已在其他位置改变，请重新读取。",
            "The GPU profile or settings changed elsewhere. Reload them.",
        )
        .into());
    }
    Ok(())
}
pub(super) fn trial(snapshot: Value, config: Value, blocked: &AtomicBool) -> Result<Trial, String> {
    let id = snapshot["id"].clone();
    let profiles = snapshot["profiles"].clone();
    verify(&id, &snapshot["config"], &profiles)?;
    guard(blocked)?;
    let start = Instant::now();
    let reply = lact::request(
        SOCKET_PATH,
        "set_gpu_config",
        Some(json!({"id":id,"config":config})),
    )?;
    let deadline = reply
        .as_u64()
        .filter(|n| *n > 0)
        .and_then(|n| start.checked_add(Duration::from_secs(n)))
        .ok_or_else(|| {
            tr(
                "显卡服务未返回有效的确认时间，请重新读取配置。",
                "The GPU service returned an invalid confirmation period. Reload the settings.",
            )
            .to_owned()
        })?;
    Ok(Trial {
        deadline,
        id,
        config,
        profiles,
    })
}
pub(super) fn finish(t: Trial, keep: bool, blocked: &AtomicBool) -> Result<(), String> {
    verify(&t.id, &t.config, &t.profiles)?;
    guard(blocked)?;
    if Instant::now() >= t.deadline {
        return Err(tr(
            "显卡设置的确认时间已过。",
            "The confirmation period for the GPU settings has expired.",
        )
        .into());
    }
    lact::request(
        SOCKET_PATH,
        "confirm_pending_config",
        Some(json!({"command":if keep{"confirm"}else{"revert"}})),
    )?;
    Ok(())
}
pub(super) fn change(
    op: &str,
    mut args: Value,
    state: &Value,
    blocked: &AtomicBool,
) -> Result<(), String> {
    let latest = profiles()?;
    if latest["profiles"] != state["profiles"] {
        return Err(tr(
            "方案规则已变化，请重新读取。",
            "The profile rule has changed. Reload it.",
        )
        .into());
    }
    if op == "set_profile_rule" {
        let name = args["name"].as_str().unwrap_or_default();
        args["hooks"] = latest["profile_hooks"]
            .get(name)
            .cloned()
            .unwrap_or_else(|| json!({}));
    }
    guard(blocked)?;
    if op == "set_profile" {
        lact::set_profile(
            SOCKET_PATH,
            args["name"].as_str(),
            args["auto_switch"] == true,
        )?;
    } else {
        lact::request(SOCKET_PATH, op, Some(args))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_preserves_keys_and_handles_fan_rounding() {
        assert!(same(
            &json!({"fan":{"40":0.30000001}}),
            &json!({"fan":{"40":0.3}})
        ));
        assert!(!same(&json!({"x":null}), &json!({"y":null})));
        assert!(!same(
            &json!({"fan":{"40":0.31}}),
            &json!({"fan":{"40":0.3}})
        ));
    }
}
