// SPDX-License-Identifier: GPL-3.0-only
//! Pure Rust client for LACT 0.10.1 Unix socket (/run/corepilot-gpu/control.sock).

use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const SOCKET_PATH: &str = "/run/corepilot-gpu/control.sock";
const MAX_REPLY: usize = 16 * 1024 * 1024;

fn error_description(mut err: &Value) -> String {
    let mut parts = Vec::new();
    while let Some(obj) = err.as_object() {
        let desc = obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("显卡服务请求失败");
        parts.push(desc.to_string());
        match obj.get("source") {
            Some(next) if !next.is_null() => err = next,
            _ => {
                err = &Value::Null;
                break;
            }
        }
    }
    if !err.is_null()
        && let Some(s) = err.as_str()
        && !s.is_empty()
    {
        parts.push(s.to_string());
    }
    if parts.is_empty() {
        "显卡服务请求失败".into()
    } else {
        parts.join("。")
    }
}

fn check_peer_root(stream: &UnixStream) -> Result<(), String> {
    let mut cred = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 || cred.uid != 0 {
        return Err("显卡服务进程不属于 root。".into());
    }
    Ok(())
}

pub fn request(path: &str, operation: &str, args: Option<Value>) -> Result<Value, String> {
    let mut req = Map::new();
    req.insert("command".into(), Value::String(operation.into()));
    if let Some(a) = args {
        req.insert("args".into(), a);
    }
    let mut line = serde_json::to_vec(&Value::Object(req)).map_err(|e| e.to_string())?;
    line.push(b'\n');

    let mut stream = UnixStream::connect(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            format!("当前用户无权连接 {path}。")
        } else {
            format!("显卡服务请求 {operation} 失败。{e}")
        }
    })?;
    let timeout = Some(Duration::from_secs(4));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    if path == SOCKET_PATH {
        check_peer_root(&stream)?;
    }
    stream
        .write_all(&line)
        .map_err(|e| format!("显卡服务请求 {operation} 失败。{e}"))?;
    let mut reader = BufReader::new(stream.take((MAX_REPLY + 1) as u64));
    let mut reply = Vec::new();
    reader
        .read_until(b'\n', &mut reply)
        .map_err(|e| format!("显卡服务请求 {operation} 失败。{e}"))?;
    if reply.len() > MAX_REPLY || !reply.ends_with(b"\n") {
        return Err("显卡服务响应不完整或超过长度限制。".into());
    }
    let packet: Value =
        serde_json::from_slice(&reply).map_err(|e| format!("显卡服务请求 {operation} 失败。{e}"))?;
    let Some(obj) = packet.as_object() else {
        return Err("显卡服务响应格式无效。".into());
    };
    let Some(data) = obj.get("data") else {
        return Err("显卡服务响应格式无效。".into());
    };
    if obj.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(error_description(data));
    }
    Ok(data.clone())
}

pub fn list_profiles(path: &str) -> Result<Map<String, Value>, String> {
    let val = request(path, "list_profiles", Some(json!({"include_state": false})))?;
    let Some(obj) = val.as_object() else {
        return Err("显卡方案列表格式无效。".into());
    };
    if !obj.get("profiles").is_some_and(Value::is_object)
        || !obj.get("auto_switch").is_some_and(Value::is_boolean)
        || !obj.contains_key("current_profile")
    {
        return Err("显卡方案列表格式无效。".into());
    }
    Ok(obj.clone())
}

pub fn set_profile(path: &str, name: Option<&str>, auto_switch: bool) -> Result<Map<String, Value>, String> {
    if auto_switch && name.is_some() {
        return Err("启用显卡自动切换时不能同时指定方案名称。".into());
    }
    if let Some(n) = name
        && (n.trim().is_empty() || n.chars().any(|c| (c as u32) < 32))
    {
        return Err("请输入有效的显卡方案名称。".into());
    }
    let state = list_profiles(path)?;
    if let Some(n) = name
        && !state["profiles"].as_object().unwrap().contains_key(n)
    {
        return Err(format!("找不到名为“{n}”的显卡方案。"));
    }
    let cur_auto = state["auto_switch"].as_bool().unwrap();
    let cur_prof = state["current_profile"].as_str();
    if cur_auto == auto_switch && (auto_switch || cur_prof == name) {
        return Ok(state);
    }
    request(
        path,
        "set_profile",
        Some(json!({"name": name, "auto_switch": auto_switch})),
    )?;
    let result = list_profiles(path)?;
    if result["auto_switch"].as_bool() != Some(auto_switch)
        || (!auto_switch && result["current_profile"].as_str() != name)
    {
        return Err("显卡服务返回的活动方案与所选方案不一致。".into());
    }
    Ok(result)
}

pub fn worker_run(selection: Option<&str>) -> Value {
    let res = match selection {
        None => list_profiles(SOCKET_PATH),
        Some(sel) => {
            let name = sel.strip_prefix("name:");
            set_profile(SOCKET_PATH, name, sel == "auto")
        }
    };
    match res {
        Ok(state) => {
            let profiles: Vec<String> = state["profiles"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            json!({
                "profiles": profiles,
                "auto_switch": state["auto_switch"],
                "current_profile": state["current_profile"],
            })
        }
        Err(e) => {
            let msg: String = e.chars().take(400).collect();
            json!({"error": msg})
        }
    }
}
