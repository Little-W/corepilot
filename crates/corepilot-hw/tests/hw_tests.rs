// SPDX-License-Identifier: GPL-3.0-only
//! Integration and parity tests for corepilot-hw.

use corepilot_hw::{bios_registers, board_inventory, dell, hardware, memory_ifr, memory_timing, pci_names, peripherals, telemetry};
use serde_json::{Map, Value, json};

#[test]
fn test_voltage_offset_encoding_roundtrip() {
    for mv in [-200.0, -100.0, -75.0, -50.0, 0.0, 25.0, 50.0] {
        let steps = (mv * 1.024_f64).round() as i64;
        let encoded = hardware::convert_rounded_offset(steps);
        let decoded = hardware::unconvert_offset(encoded);
        assert!((decoded - mv).abs() < 0.55, "mv={mv} decoded={decoded}");
    }
    // Signed minimum -1024 steps
    assert_eq!(hardware::unconvert_rounded_offset(0x8000_0000), -1024);
}

#[test]
fn test_hardware_validation_rules() {
    let ok = |v: Value| hardware::validate(v.as_object().unwrap()).is_ok();
    assert!(ok(json!({"pl1": 45, "pl2": 90, "turbo": true})));
    assert!(ok(json!({"ratios": [46, 46, 45, 45, 45, 44, 43, 42]})));
    assert!(!ok(json!({"ratios": [42, 46, 45, 45, 45, 44, 43, 42]})));
    assert!(!ok(json!({"epp": "performance", "epp_value": 0})));
    assert!(ok(json!({"epp": "balance_performance"})));
    assert!(ok(json!({"epp_value": 128})));
    assert!(!ok(json!({"epp_value": 256})));
    assert!(ok(json!({"clock_modulation": 62.5})));
    assert!(!ok(json!({"clock_modulation": 60})));
    assert!(ok(json!({"min_perf_pct": 20, "max_perf_pct": 80})));
    assert!(!ok(json!({"min_perf_pct": 90, "max_perf_pct": 80})));
    assert!(ok(json!({"offsets": {"core": -50.0, "cache": -50.0}})));
    assert!(!ok(json!({"offsets": {"analogio": -50.0}})));
    assert!(!ok(json!({"temp_limit": 69})));
    assert!(ok(json!({"temp_limit": 95})));
}

#[test]
fn test_dell_validation_rules() {
    let ok = |v: Value| dell::validate(v.as_object().unwrap()).is_ok();
    assert!(ok(json!({"dell_profile": "balanced", "dell_fan_cpu": 50, "dell_brightness": 2})));
    assert!(!ok(json!({"dell_fan_cpu": 256})));
    assert!(!ok(json!({"dell_timeout": 12})));
    assert!(ok(json!({"dell_timeout": 60})));
    assert!(ok(json!({
        "dell_rgb": {
            "brightness": 80,
            "zones": [
                {"effect": "static", "duration": 1000, "color": "#00ccff", "color2": "#000000"},
                {"effect": "pulse", "duration": 1500, "color": "#ff1840", "color2": "#000000"},
                {"effect": "morph", "duration": 2000, "color": "#42ed66", "color2": "#4850ff"},
                {"effect": "off", "duration": 1000, "color": "#000000", "color2": "#000000"},
            ]
        }
    })));
}

#[test]
fn test_memory_timing_decode() {
    let mut regs = vec![0u8; 0x160000];
    // Populate controller 0 channel 0 with 8 GiB (16 * 512 MiB)
    let dimm: u32 = 16;
    let dimm_off = 0x140000 + 0xD80C;
    regs[dimm_off..dimm_off + 4].copy_from_slice(&dimm.to_le_bytes());
    let off = 0x140000 + 0xE000;
    // tRP=22 (bits 6:0), tRAS=52 (bits 40:33), tRCD=22 (bits 47:41)
    let pre: u64 = 22 | (52u64 << 33) | (22u64 << 41);
    regs[off..off + 8].copy_from_slice(&pre.to_le_bytes());
    // tCL=22 (bits 22:16), tCWL=20 (bits 29:23)
    let odt: u64 = (22u64 << 16) | (20u64 << 23);
    regs[off + 0x70..off + 0x78].copy_from_slice(&odt.to_le_bytes());

    let channels = memory_timing::decode(&regs);
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0]["capacity_mib"], 8192);
    assert_eq!(channels[0]["tcl"], 22);
    assert_eq!(channels[0]["trcd"], 22);
    assert_eq!(channels[0]["trp"], 22);
    assert_eq!(channels[0]["tras"], 52);
    assert_eq!(channels[0]["tcwl"], 20);
}

#[test]
fn test_memory_ifr_multiplier_and_decode() {
    assert_eq!(memory_ifr::multiplier_rate(0, 24), 3200);
    assert_eq!(memory_ifr::multiplier_rate(0, 22), 2933);
    assert_eq!(memory_ifr::multiplier_rate(1, 32), 3200);

    let mut data = vec![0u8; 0x44C];
    data[0x13B] = 1; // custom profile
    data[0xC] = 0; // 133 MHz
    data[0x139..0x13B].copy_from_slice(&3200u16.to_le_bytes());
    data[0xE] = 24;
    data[0x10] = 22;
    let decoded = memory_ifr::decode(&data).unwrap();
    let vals = decoded["values"].as_object().unwrap();
    assert_eq!(vals["rate"], 3200);
    assert_eq!(vals["ratio"], 24);
    assert_eq!(vals["tcl"], 22);
}

#[test]
fn test_bios_rapl_register_decode() {
    let (entry, locked) = bios_registers::decode_rapl_limit_reg(
        "MSR_PKG_POWER_LIMIT",
        "MSR",
        "0x610",
        0x0042_8368_00DF_8368,
        0.125,
        1.0 / 1024.0,
    );
    assert!(!locked);
    assert_eq!(entry["locked"], serde_json::json!(false));
    assert!(entry["summary_en"].as_str().unwrap().contains("109.0 W"));
    let (_, locked2) = bios_registers::decode_rapl_limit_reg(
        "MSR_PKG_POWER_LIMIT",
        "MSR",
        "0x610",
        0x8042_8368_00DF_8368,
        0.125,
        1.0 / 1024.0,
    );
    assert!(locked2);
}

#[test]
fn test_live_readonly_inventory_telemetry_peripherals() {
    let board = board_inventory::read();
    assert!(board.contains_key("system"));
    assert!(board.contains_key("board"));
    assert!(board.contains_key("bios"));
    assert!(board.contains_key("modules"));

    let mut meter = telemetry::Telemetry::new();
    let s1 = meter.sample();
    let obj = s1.as_object().unwrap();
    for key in ["model", "load", "mhz", "temp", "watts", "cores", "threads", "packages", "limits"] {
        assert!(obj.contains_key(key), "missing telemetry key {key}");
    }

    let mut per = peripherals::Peripherals::new();
    let p1 = per.sample();
    let pobj = p1.as_object().unwrap();
    for key in ["gpus", "fans", "ac", "cpu", "batteries", "battery"] {
        assert!(pobj.contains_key(key), "missing peripherals key {key}");
    }

    // PCI lookup sanity
    let names = pci_names::lookup("8086:9a60", None);
    let _ = Map::<String, Value>::new();
    if !names.is_empty() {
        assert!(names.contains_key("vendor"));
    }
}
