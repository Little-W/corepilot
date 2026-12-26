// SPDX-License-Identifier: GPL-3.0-only
//! Unit and live read-only tests for corepilot-client.

use corepilot_client::{config, cpu_inventory, i18n, inventory, recorder, service_text};
use serde_json::json;
use std::collections::HashSet;

#[test]
fn test_i18n_and_service_text() {
    i18n::set_english(true);
    assert_eq!(i18n::tr("中文", "English"), "English");
    let saved: HashSet<String> = ["性能优先".into()].into_iter().collect();
    assert_eq!(i18n::profile_name("性能优先", &saved), "Performance");
    assert_eq!(
        service_text::message("CorePilot 已接管系统电源管理，已暂停 power-profiles-daemon.service"),
        "CorePilot is managing system power. Paused power-profiles-daemon.service"
    );
    i18n::set_english(false);
    assert_eq!(i18n::tr("中文", "English"), "中文");
}

#[test]
fn test_cpu_and_system_inventory() {
    let cpu = cpu_inventory::read();
    assert!(cpu.get("threads").and_then(|v| v.as_u64()).unwrap_or(0) >= 1);
    assert!(cpu.get("caches").and_then(|v| v.as_array()).is_some());
    let sys = inventory::system_info();
    assert!(sys.get("kernel").and_then(|v| v.as_str()).is_some());
    let usage = inventory::usage();
    assert!(usage.get("total").and_then(|v| v.as_u64()).unwrap_or(0) > 0);
}

#[test]
fn test_config_policy_and_recorder() {
    let saved = config::default_profiles();
    let cfg = json!({"auto": true, "default": "日常均衡", "rules": []})
        .as_object()
        .unwrap()
        .clone();
    let policy = config::compile_policy(&cfg, &saved);
    assert_eq!(policy["enabled"], json!(true));
    assert_eq!(policy["default"], json!("日常均衡"));

    let dir = std::env::temp_dir().join(format!("corepilot-rec-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let csv_path = dir.join("sample.csv");
    let sample = json!({
        "timestamp": "2026-12-26T11:00:00",
        "mhz": 2400.0,
        "load": 15.0,
        "temp": 45,
        "watts": 12.5,
        "cores": [{"id": 0, "package": 0, "mhz": 2400.0, "temp": 45, "load": 15.0}]
    })
    .as_object()
    .unwrap()
    .clone();
    let mut rec = recorder::Recorder::new(&csv_path, &sample, None).unwrap();
    rec.write(&sample, None).unwrap();
    drop(rec);
    let text = std::fs::read_to_string(&csv_path).unwrap();
    assert!(text.contains("timestamp,mhz,load,temp"));
    assert!(text.contains("2026-12-26T11:00:00"));
    let _ = std::fs::remove_dir_all(&dir);
}
