// SPDX-License-Identifier: GPL-3.0-only
//! Read-only BIOS/platform register reader and bitfield decoder (MSR, PCI, MCHBAR/IMC, SPI, UEFI).

use memmap2::MmapOptions;
use serde_json::{Map, Value, json};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

const GTT_MCHBAR_MIRROR: usize = 0x140000;
const GTT_MAP_LEN: usize = 0x160000;

fn read_msr(file: &File, addr: u64) -> Option<u64> {
    let mut buf = [0u8; 8];
    file.read_exact_at(&mut buf, addr).ok()?;
    Some(u64::from_le_bytes(buf))
}

fn read_pci_config(bdf: &str) -> Option<Vec<u8>> {
    fs::read(format!("/sys/bus/pci/devices/{bdf}/config")).ok()
}

fn u16_at(buf: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn u32_at(buf: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

fn u64_at(buf: &[u8], off: usize) -> Option<u64> {
    let slice: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(slice))
}

fn field(bits: &str, name: &str, value: impl Into<String>, zh: impl Into<String>, en: impl Into<String>) -> Value {
    json!({
        "bits": bits,
        "name": name,
        "value": value.into(),
        "meaning_zh": zh.into(),
        "meaning_en": en.into(),
    })
}

fn bool_str(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

fn lock_text(locked: bool) -> (&'static str, &'static str) {
    if locked {
        ("已锁定", "Locked")
    } else {
        ("未锁定", "Unlocked")
    }
}

fn enable_text(enabled: bool) -> (&'static str, &'static str) {
    if enabled {
        ("已启用", "Enabled")
    } else {
        ("已关闭", "Disabled")
    }
}

fn reg_entry(
    name: &str,
    source: &str,
    address: impl Into<String>,
    bits: u32,
    raw_hex: impl Into<String>,
    locked: Option<bool>,
    summary_zh: impl Into<String>,
    summary_en: impl Into<String>,
    fields: Vec<Value>,
) -> Value {
    json!({
        "name": name,
        "source": source,
        "address": address.into(),
        "bits": bits,
        "raw": raw_hex.into(),
        "locked": locked,
        "summary_zh": summary_zh.into(),
        "summary_en": summary_en.into(),
        "fields": fields,
    })
}

fn decode_rapl_window(raw_7bit: u64, time_unit: f64) -> f64 {
    let y = (raw_7bit & 0x1F) as u32;
    let z = ((raw_7bit >> 5) & 0x3) as f64;
    ((1u64 << y) as f64) * (1.0 + z / 4.0) * time_unit
}

fn fmt_time(sec: f64) -> String {
    if sec >= 1.0 {
        format!("{sec:.2} s")
    } else {
        format!("{:.2} ms", sec * 1000.0)
    }
}

fn decode_pkg_cst_limit(code: u64) -> &'static str {
    match code {
        0 => "C0/C1",
        1 => "C2",
        2 => "C3",
        3 => "C6",
        4 => "C7",
        5 => "C7s",
        6 => "C8",
        7 => "C9",
        8 => "C10",
        0xF => "No limit",
        _ => "Reserved",
    }
}

pub fn decode_rapl_limit_reg(
    name: &str,
    source: &str,
    address: &str,
    raw: u64,
    power_unit: f64,
    time_unit: f64,
) -> (Value, bool) {
    let pl1_w = ((raw & 0x7FFF) as f64) * power_unit;
    let pl1_en = ((raw >> 15) & 1) != 0;
    let pl1_clamp = ((raw >> 16) & 1) != 0;
    let pl1_win = decode_rapl_window((raw >> 17) & 0x7F, time_unit);
    let pl2_w = (((raw >> 32) & 0x7FFF) as f64) * power_unit;
    let pl2_en = ((raw >> 47) & 1) != 0;
    let pl2_clamp = ((raw >> 48) & 1) != 0;
    let pl2_win = decode_rapl_window((raw >> 49) & 0x7F, time_unit);
    let locked = ((raw >> 63) & 1) != 0;
    let (lzh, len) = lock_text(locked);

    let fields = vec![
        field("14:0", "PL1 Power Limit", format!("{pl1_w:.2} W"), format!("长时功耗上限 {pl1_w:.2} W"), format!("Long-term limit {pl1_w:.2} W")),
        field("15", "PL1 Enable", bool_str(pl1_en), enable_text(pl1_en).0, enable_text(pl1_en).1),
        field("16", "PL1 Clamp", bool_str(pl1_clamp), enable_text(pl1_clamp).0, enable_text(pl1_clamp).1),
        field("23:17", "PL1 Time Window", fmt_time(pl1_win), format!("PL1 时间窗口 {}", fmt_time(pl1_win)), format!("PL1 window {}", fmt_time(pl1_win))),
        field("46:32", "PL2 Power Limit", format!("{pl2_w:.2} W"), format!("短时功耗上限 {pl2_w:.2} W"), format!("Short-term limit {pl2_w:.2} W")),
        field("47", "PL2 Enable", bool_str(pl2_en), enable_text(pl2_en).0, enable_text(pl2_en).1),
        field("48", "PL2 Clamp", bool_str(pl2_clamp), enable_text(pl2_clamp).0, enable_text(pl2_clamp).1),
        field("55:49", "PL2 Time Window", fmt_time(pl2_win), format!("PL2 时间窗口 {}", fmt_time(pl2_win)), format!("PL2 window {}", fmt_time(pl2_win))),
        field("63", "Lock", bool_str(locked), lzh, len),
    ];
    let entry = reg_entry(
        name,
        source,
        address,
        64,
        format!("0x{raw:016X}"),
        Some(locked),
        format!("PL1 {pl1_w:.1} W · PL2 {pl2_w:.1} W · {lzh}"),
        format!("PL1 {pl1_w:.1} W · PL2 {pl2_w:.1} W · {len}"),
        fields,
    );
    (entry, locked)
}

fn decode_msr_locks(msr: &File, summary: &mut Map<String, Value>) -> Vec<Value> {
    let mut regs = Vec::new();

    if let Some(raw) = read_msr(msr, 0x3A) {
        let locked = (raw & 1) != 0;
        let vmx_smx = ((raw >> 1) & 1) != 0;
        let vmx_out = ((raw >> 2) & 1) != 0;
        let sgx = ((raw >> 18) & 1) != 0;
        summary.insert("feature_control_lock".into(), Value::Bool(locked));
        summary.insert("vmx_enabled".into(), Value::Bool(vmx_out));
        let (lzh, len) = lock_text(locked);
        let (vzh, ven) = enable_text(vmx_out);
        regs.push(reg_entry(
            "IA32_FEATURE_CONTROL",
            "MSR",
            "0x03A",
            64,
            format!("0x{raw:016X}"),
            Some(locked),
            format!("VT-x {vzh} · {lzh}"),
            format!("VT-x {ven} · {len}"),
            vec![
                field("0", "Lock", bool_str(locked), lzh, len),
                field("1", "VMX inside SMX", bool_str(vmx_smx), enable_text(vmx_smx).0, enable_text(vmx_smx).1),
                field("2", "VMX outside SMX (VT-x)", bool_str(vmx_out), vzh, ven),
                field("18", "SGX Global Enable", bool_str(sgx), enable_text(sgx).0, enable_text(sgx).1),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x8B) {
        let rev = (raw >> 32) as u32;
        let rev_hex = format!("0x{rev:X}");
        summary.insert("microcode".into(), Value::String(rev_hex.clone()));
        regs.push(reg_entry(
            "IA32_BIOS_SIGN_ID",
            "MSR",
            "0x08B",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("微码版本 {rev_hex}"),
            format!("Microcode revision {rev_hex}"),
            vec![field("63:32", "Microcode Revision", &rev_hex, format!("当前加载的处理器微码版本 {rev_hex}"), format!("Loaded CPU microcode {rev_hex}"))],
        ));
    }

    if let Some(raw) = read_msr(msr, 0xCE) {
        let max_non_turbo = (raw >> 8) & 0xFF;
        let prog_ratio = ((raw >> 28) & 1) != 0;
        let prog_tdp = ((raw >> 29) & 1) != 0;
        let lpm = ((raw >> 32) & 1) != 0;
        let ctdp_levels = (raw >> 33) & 0x3;
        let max_eff = (raw >> 40) & 0xFF;
        let min_op = (raw >> 48) & 0xFF;
        regs.push(reg_entry(
            "MSR_PLATFORM_INFO",
            "MSR",
            "0x0CE",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("基准倍频 {max_non_turbo}× · 最高能效 {max_eff}× · cTDP 档位 {ctdp_levels}"),
            format!("Base ratio {max_non_turbo}× · Max efficiency {max_eff}× · cTDP levels {ctdp_levels}"),
            vec![
                field("15:8", "Max Non-Turbo Ratio", format!("{max_non_turbo} ({:.1} GHz)", max_non_turbo as f64 * 0.1), format!("标称基准倍频 {max_non_turbo}×"), format!("Nominal base ratio {max_non_turbo}×")),
                field("28", "Programmable Turbo Ratio", bool_str(prog_ratio), enable_text(prog_ratio).0, enable_text(prog_ratio).1),
                field("29", "Programmable TDP Limit", bool_str(prog_tdp), enable_text(prog_tdp).0, enable_text(prog_tdp).1),
                field("32", "Low Power Mode", bool_str(lpm), enable_text(lpm).0, enable_text(lpm).1),
                field("34:33", "Config TDP Levels", ctdp_levels.to_string(), format!("支持的额外 cTDP 档位数: {ctdp_levels}"), format!("Additional cTDP levels: {ctdp_levels}")),
                field("47:40", "Max Efficiency Ratio", format!("{max_eff} ({:.1} GHz)", max_eff as f64 * 0.1), format!("最高能效倍频 {max_eff}×"), format!("Max efficiency ratio {max_eff}×")),
                field("55:48", "Min Operating Ratio", format!("{min_op} ({:.1} GHz)", min_op as f64 * 0.1), format!("最低运行倍频 {min_op}×"), format!("Min operating ratio {min_op}×")),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0xE2) {
        let limit_code = raw & 0xF;
        let limit_name = decode_pkg_cst_limit(limit_code);
        let io_mwait = ((raw >> 10) & 1) != 0;
        let cfg_lock = ((raw >> 15) & 1) != 0;
        let c3_auto = ((raw >> 25) & 1) != 0;
        let c1_auto = ((raw >> 26) & 1) != 0;
        let c3_undemote = ((raw >> 27) & 1) != 0;
        let c1_undemote = ((raw >> 28) & 1) != 0;
        let pkg_c_undemote = ((raw >> 29) & 1) != 0;
        let timed_mwait = ((raw >> 31) & 1) != 0;
        summary.insert("cfg_lock".into(), Value::Bool(cfg_lock));
        let (lzh, len) = lock_text(cfg_lock);
        regs.push(reg_entry(
            "MSR_PKG_CST_CONFIG_CONTROL",
            "MSR",
            "0x0E2",
            64,
            format!("0x{raw:016X}"),
            Some(cfg_lock),
            format!("CFG Lock {lzh} · 封装 C 状态上限 {limit_name}"),
            format!("CFG Lock {len} · Package C-state limit {limit_name}"),
            vec![
                field("3:0", "Package C-State Limit", format!("0x{limit_code:X} ({limit_name})"), format!("允许进入的最深封装 C 状态: {limit_name}"), format!("Deepest allowed package C-state: {limit_name}")),
                field("10", "I/O MWAIT Redirection", bool_str(io_mwait), enable_text(io_mwait).0, enable_text(io_mwait).1),
                field("15", "CFG Lock", bool_str(cfg_lock), lzh, len),
                field("25", "C3 State Auto Demotion", bool_str(c3_auto), enable_text(c3_auto).0, enable_text(c3_auto).1),
                field("26", "C1 State Auto Demotion", bool_str(c1_auto), enable_text(c1_auto).0, enable_text(c1_auto).1),
                field("27", "C3 Undemotion", bool_str(c3_undemote), enable_text(c3_undemote).0, enable_text(c3_undemote).1),
                field("28", "C1 Undemotion", bool_str(c1_undemote), enable_text(c1_undemote).0, enable_text(c1_undemote).1),
                field("29", "Pkg C-State Undemotion", bool_str(pkg_c_undemote), enable_text(pkg_c_undemote).0, enable_text(pkg_c_undemote).1),
                field("31", "Timed MWAIT", bool_str(timed_mwait), enable_text(timed_mwait).0, enable_text(timed_mwait).1),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x194) {
        let flex_ratio = (raw >> 8) & 0xFF;
        let flex_en = ((raw >> 16) & 1) != 0;
        let oc_bins = (raw >> 17) & 0x7;
        let oc_lock = ((raw >> 20) & 1) != 0;
        summary.insert("oc_lock".into(), Value::Bool(oc_lock));
        let (lzh, len) = lock_text(oc_lock);
        regs.push(reg_entry(
            "MSR_FLEX_RATIO",
            "MSR",
            "0x194",
            64,
            format!("0x{raw:016X}"),
            Some(oc_lock),
            format!("OC Lock {lzh} · 超频档位 +{oc_bins} Bins"),
            format!("OC Lock {len} · Overclocking bins +{oc_bins}"),
            vec![
                field("15:8", "Flex Ratio", flex_ratio.to_string(), format!("弹性倍频值: {flex_ratio}"), format!("Flex ratio value: {flex_ratio}")),
                field("16", "Flex Ratio Enable", bool_str(flex_en), enable_text(flex_en).0, enable_text(flex_en).1),
                field("19:17", "OC Bins", format!("+{oc_bins}"), format!("允许向上超频的倍频档位数: +{oc_bins}"), format!("Overclocking multiplier bins: +{oc_bins}")),
                field("20", "OC Lock", bool_str(oc_lock), lzh, len),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x1A0) {
        let fast_str = (raw & 1) != 0;
        let tcc = ((raw >> 3) & 1) != 0;
        let eist = ((raw >> 16) & 1) != 0;
        let xd_dis = ((raw >> 34) & 1) != 0;
        let turbo_dis = ((raw >> 38) & 1) != 0;
        let (tzh, ten) = enable_text(!turbo_dis);
        regs.push(reg_entry(
            "IA32_MISC_ENABLE",
            "MSR",
            "0x1A0",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("EIST {} · 睿频 {tzh}", enable_text(eist).0),
            format!("EIST {} · Turbo {ten}", enable_text(eist).1),
            vec![
                field("0", "Fast Strings", bool_str(fast_str), enable_text(fast_str).0, enable_text(fast_str).1),
                field("3", "Automatic Thermal Control", bool_str(tcc), enable_text(tcc).0, enable_text(tcc).1),
                field("16", "Enhanced SpeedStep (EIST)", bool_str(eist), enable_text(eist).0, enable_text(eist).1),
                field("34", "XD Bit Disable", bool_str(xd_dis), if xd_dis { "已禁用 NX/XD 位" } else { "正常启用 NX/XD 保护" }, if xd_dis { "NX/XD disabled" } else { "NX/XD active" }),
                field("38", "Turbo Mode Disable", bool_str(turbo_dis), if turbo_dis { "睿频已禁用" } else { "睿频已启用" }, if turbo_dis { "Turbo disabled" } else { "Turbo enabled" }),
            ],
        ));
    }

    regs
}

fn decode_msr_power(msr: &File, summary: &mut Map<String, Value>) -> (Vec<Value>, f64, f64) {
    let mut regs = Vec::new();

    let (power_unit, energy_unit, time_unit) = if let Some(raw) = read_msr(msr, 0x606) {
        let p_exp = (raw & 0xF) as i32;
        let e_exp = ((raw >> 8) & 0x1F) as i32;
        let t_exp = ((raw >> 16) & 0xF) as i32;
        let pu = 2.0_f64.powi(-p_exp);
        let eu = 2.0_f64.powi(-e_exp);
        let tu = 2.0_f64.powi(-t_exp);
        regs.push(reg_entry(
            "MSR_RAPL_POWER_UNIT",
            "MSR",
            "0x606",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("功率 {pu:.4} W · 能量 {:.2} µJ · 时间 {:.3} ms", eu * 1e6, tu * 1e3),
            format!("Power {pu:.4} W · Energy {:.2} µJ · Time {:.3} ms", eu * 1e6, tu * 1e3),
            vec![
                field("3:0", "Power Units", format!("1/{} W ({pu:.4} W)", 1u64 << p_exp), format!("RAPL 功率步进 {pu:.4} W"), format!("RAPL power step {pu:.4} W")),
                field("12:8", "Energy Status Units", format!("{:.3} µJ", eu * 1e6), format!("RAPL 能量计数步进 {:.3} µJ", eu * 1e6), format!("RAPL energy step {:.3} µJ", eu * 1e6)),
                field("19:16", "Time Units", format!("{:.3} ms", tu * 1e3), format!("RAPL 时间窗口步进 {:.3} ms", tu * 1e3), format!("RAPL time step {:.3} ms", tu * 1e3)),
            ],
        ));
        (pu, eu, tu)
    } else {
        (0.125, 2.0_f64.powi(-14), 2.0_f64.powi(-10))
    };
    let _ = energy_unit;

    if let Some(raw) = read_msr(msr, 0x1A2) {
        let tjmax = (raw >> 16) & 0xFF;
        let offset = (raw >> 24) & 0x3F;
        let tcc_target = tjmax.saturating_sub(offset);
        let locked = ((raw >> 31) & 1) != 0;
        summary.insert("tcc_lock".into(), Value::Bool(locked));
        let (lzh, len) = lock_text(locked);
        regs.push(reg_entry(
            "MSR_TEMPERATURE_TARGET",
            "MSR",
            "0x1A2",
            64,
            format!("0x{raw:016X}"),
            Some(locked),
            format!("TjMax {tjmax} °C · TCC 偏移 {offset} °C (目标 {tcc_target} °C) · {lzh}"),
            format!("TjMax {tjmax} °C · TCC offset {offset} °C (target {tcc_target} °C) · {len}"),
            vec![
                field("23:16", "Temperature Target (TjMax)", format!("{tjmax} °C"), format!("处理器最高结温 {tjmax} °C"), format!("Max junction temp {tjmax} °C")),
                field("29:24", "TCC Activation Offset", format!("{offset} °C"), format!("温控触发偏移 {offset} °C（实际限温 {tcc_target} °C）"), format!("TCC offset {offset} °C (throttle at {tcc_target} °C)")),
                field("31", "TCC Offset Lock", bool_str(locked), lzh, len),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x1AD) {
        let ratios: Vec<u64> = (0..8).map(|i| (raw >> (i * 8)) & 0xFF).collect();
        let summary_str = ratios.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(" / ");
        let fields = ratios
            .iter()
            .enumerate()
            .map(|(i, &r)| {
                let lo = i * 8;
                let hi = lo + 7;
                field(
                    &format!("{hi}:{lo}"),
                    &format!("{}C Ratio Limit", i + 1),
                    format!("{r}× ({:.1} GHz)", r as f64 * 0.1),
                    format!("{} 核活跃最高睿频 {:.1} GHz", i + 1, r as f64 * 0.1),
                    format!("{}-core max turbo {:.1} GHz", i + 1, r as f64 * 0.1),
                )
            })
            .collect();
        regs.push(reg_entry(
            "MSR_TURBO_RATIO_LIMIT",
            "MSR",
            "0x1AD",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("1–8 核睿频倍频: {summary_str}"),
            format!("1–8C turbo ratios: {summary_str}"),
            fields,
        ));
    }

    if let Some(raw) = read_msr(msr, 0x1FC) {
        let bd_prochot = (raw & 1) != 0;
        let c1e = ((raw >> 1) & 1) != 0;
        let ee_opt = ((raw >> 19) & 1) != 0;
        let rth_dis = ((raw >> 20) & 1) != 0;
        let prochot_out_dis = ((raw >> 21) & 1) != 0;
        let prochot_lock = ((raw >> 23) & 1) != 0;
        summary.insert("prochot_lock".into(), Value::Bool(prochot_lock));
        let (lzh, len) = lock_text(prochot_lock);
        regs.push(reg_entry(
            "MSR_POWER_CTL",
            "MSR",
            "0x1FC",
            64,
            format!("0x{raw:016X}"),
            Some(prochot_lock),
            format!("BD PROCHOT {} · C1E {} · PROCHOT {lzh}", enable_text(bd_prochot).0, enable_text(c1e).0),
            format!("BD PROCHOT {} · C1E {} · PROCHOT {len}", enable_text(bd_prochot).1, enable_text(c1e).1),
            vec![
                field("0", "Bi-Directional PROCHOT", bool_str(bd_prochot), enable_text(bd_prochot).0, enable_text(bd_prochot).1),
                field("1", "C1E Enable", bool_str(c1e), enable_text(c1e).0, enable_text(c1e).1),
                field("19", "Energy Efficiency Opt", bool_str(ee_opt), enable_text(ee_opt).0, enable_text(ee_opt).1),
                field("20", "Race To Halt Disable", bool_str(rth_dis), if rth_dis { "已禁用 Race To Halt" } else { "已启用 Race To Halt" }, if rth_dis { "Disabled" } else { "Enabled" }),
                field("21", "PROCHOT Output Disable", bool_str(prochot_out_dis), if prochot_out_dis { "已禁用输出" } else { "正常输出" }, if prochot_out_dis { "Output disabled" } else { "Output enabled" }),
                field("23", "PROCHOT Lock", bool_str(prochot_lock), lzh, len),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x610) {
        let (entry, locked) = decode_rapl_limit_reg("MSR_PKG_POWER_LIMIT", "MSR", "0x610", raw, power_unit, time_unit);
        summary.insert("rapl_msr_lock".into(), Value::Bool(locked));
        regs.push(entry);
    }

    if let Some(raw) = read_msr(msr, 0x614) {
        let tdp = ((raw & 0x7FFF) as f64) * power_unit;
        let min_p = (((raw >> 16) & 0x7FFF) as f64) * power_unit;
        let max_p = (((raw >> 32) & 0x7FFF) as f64) * power_unit;
        regs.push(reg_entry(
            "MSR_PKG_POWER_INFO",
            "MSR",
            "0x614",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("标称 TDP {tdp:.1} W"),
            format!("Thermal Spec Power (TDP) {tdp:.1} W"),
            vec![
                field("14:0", "Thermal Spec Power", format!("{tdp:.2} W"), format!("设计热功耗 {tdp:.2} W"), format!("Design TDP {tdp:.2} W")),
                field("30:16", "Minimum Power", format!("{min_p:.2} W"), format!("最小功率 {min_p:.2} W"), format!("Minimum power {min_p:.2} W")),
                field("46:32", "Maximum Power", format!("{max_p:.2} W"), format!("最大功率 {max_p:.2} W"), format!("Maximum power {max_p:.2} W")),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x620) {
        let max_r = raw & 0x7F;
        let min_r = (raw >> 8) & 0x7F;
        regs.push(reg_entry(
            "MSR_UNCORE_RATIO_LIMIT",
            "MSR",
            "0x620",
            64,
            format!("0x{raw:016X}"),
            None,
            format!("Ring 频率范围 {min_r}× – {max_r}× ({:.1} – {:.1} GHz)", min_r as f64 * 0.1, max_r as f64 * 0.1),
            format!("Ring ratio {min_r}× – {max_r}× ({:.1} – {:.1} GHz)", min_r as f64 * 0.1, max_r as f64 * 0.1),
            vec![
                field("6:0", "Max Ring Ratio", format!("{max_r}× ({:.1} GHz)", max_r as f64 * 0.1), format!("最高 Ring/缓存倍频 {max_r}×"), format!("Max Ring ratio {max_r}×")),
                field("14:8", "Min Ring Ratio", format!("{min_r}× ({:.1} GHz)", min_r as f64 * 0.1), format!("最低 Ring/缓存倍频 {min_r}×"), format!("Min Ring ratio {min_r}×")),
            ],
        ));
    }

    if let Some(raw) = read_msr(msr, 0x64B) {
        let lvl = raw & 0x3;
        let locked = ((raw >> 31) & 1) != 0;
        let nom = read_msr(msr, 0x648).map(|v| v & 0xFF);
        let l1 = read_msr(msr, 0x649).map(|v| (((v & 0x7FFF) as f64) * power_unit, (v >> 16) & 0xFF));
        let (lzh, len) = lock_text(locked);
        let mut flds = vec![
            field("1:0", "TDP Level", format!("Level {lvl}"), format!("当前激活的 cTDP 档位: Level {lvl}"), format!("Active cTDP level: {lvl}")),
            field("31", "Config TDP Lock", bool_str(locked), lzh, len),
        ];
        if let Some(n) = nom {
            flds.push(field("0x648[7:0]", "Nominal Ratio", format!("{n}×"), format!("标称档位倍频 {n}×"), format!("Nominal ratio {n}×")));
        }
        if let Some((w, r)) = l1 {
            flds.push(field("0x649", "Level 1 Spec", format!("{w:.1} W @ {r}×"), format!("cTDP Level 1: {w:.1} W / {r}×"), format!("cTDP Level 1: {w:.1} W @ {r}×")));
        }
        regs.push(reg_entry(
            "MSR_CONFIG_TDP_CONTROL",
            "MSR",
            "0x64B",
            64,
            format!("0x{raw:016X}"),
            Some(locked),
            format!("cTDP 档位 Level {lvl} · {lzh}"),
            format!("cTDP Level {lvl} · {len}"),
            flds,
        ));
    }

    if let Some(raw) = read_msr(msr, 0x65C) {
        let (entry, _) = decode_rapl_limit_reg("MSR_PLATFORM_POWER_LIMIT", "MSR", "0x65C", raw, power_unit, time_unit);
        regs.push(entry);
    }

    if let Some(pm_en) = read_msr(msr, 0x770) {
        let hwp_en = (pm_en & 1) != 0;
        summary.insert("hwp_enabled".into(), Value::Bool(hwp_en));
        let caps = read_msr(msr, 0x771);
        let req = read_msr(msr, 0x774);
        let mut flds = vec![field("0x770[0]", "HWP Enable", bool_str(hwp_en), enable_text(hwp_en).0, enable_text(hwp_en).1)];
        let mut sum_zh = format!("Speed Shift {}", enable_text(hwp_en).0);
        let mut sum_en = format!("Speed Shift {}", enable_text(hwp_en).1);
        if let Some(c) = caps {
            let hi = c & 0xFF;
            let guar = (c >> 8) & 0xFF;
            let eff = (c >> 16) & 0xFF;
            let lo = (c >> 24) & 0xFF;
            flds.push(field("0x771[31:0]", "HWP Capabilities", format!("Hi {hi} / Guar {guar} / Eff {eff} / Lo {lo}"), format!("最高 {hi} · 保证 {guar} · 高效 {eff} · 最低 {lo}"), format!("Highest {hi} · Guaranteed {guar} · Efficient {eff} · Lowest {lo}")));
        }
        if let Some(r) = req {
            let rmin = r & 0xFF;
            let rmax = (r >> 8) & 0xFF;
            let epp = (r >> 24) & 0xFF;
            flds.push(field("0x774[31:0]", "HWP Request", format!("Min {rmin} / Max {rmax} / EPP {epp}"), format!("当前请求范围 {rmin}–{rmax} · EPP {epp}"), format!("Current request {rmin}–{rmax} · EPP {epp}")));
            sum_zh.push_str(&format!(" · 请求 {rmin}–{rmax} · EPP {epp}"));
            sum_en.push_str(&format!(" · Request {rmin}–{rmax} · EPP {epp}"));
        }
        regs.push(reg_entry(
            "IA32_HWP (PM_ENABLE / CAP / REQ)",
            "MSR",
            "0x770 / 0x771 / 0x774",
            64,
            format!("0x{pm_en:016X}"),
            None,
            sum_zh,
            sum_en,
            flds,
        ));
    }

    (regs, power_unit, time_unit)
}

fn decode_pci_registers(summary: &mut Map<String, Value>) -> Vec<Value> {
    let mut regs = Vec::new();
    if let Some(cfg) = read_pci_config("0000:00:00.0") {
        if let Some(mchbar) = u64_at(&cfg, 0x48) {
            let en = (mchbar & 1) != 0;
            let base = mchbar & !0x7FFF;
            regs.push(reg_entry(
                "MCHBAR (Host Bridge)",
                "PCI 00:00.0",
                "0x48",
                64,
                format!("0x{mchbar:016X}"),
                None,
                format!("基址 0x{base:08X} · {}", enable_text(en).0),
                format!("Base 0x{base:08X} · {}", enable_text(en).1),
                vec![
                    field("0", "MCHBAR Enable", bool_str(en), enable_text(en).0, enable_text(en).1),
                    field("38:15", "MCHBAR Base", format!("0x{base:08X}"), format!("内存控制器 MMIO 基址 0x{base:08X}"), format!("Memory Controller MMIO base 0x{base:08X}")),
                ],
            ));
        }
        if let Some(ggc) = u16_at(&cfg, 0x50) {
            let locked = (ggc & 1) != 0;
            let ivd = ((ggc >> 1) & 1) != 0;
            let ggms_code = (ggc >> 6) & 0x3;
            let gms_code = (ggc >> 8) & 0xFF;
            let ggms_mb = match ggms_code {
                0 => 0,
                1 => 2,
                2 => 4,
                3 => 8,
                _ => 0,
            };
            let (lzh, len) = lock_text(locked);
            regs.push(reg_entry(
                "GGC (Graphics Control)",
                "PCI 00:00.0",
                "0x50",
                16,
                format!("0x{ggc:04X}"),
                Some(locked),
                format!("GTT {ggms_mb} MiB · GMS 0x{gms_code:02X} · {lzh}"),
                format!("GTT {ggms_mb} MiB · GMS 0x{gms_code:02X} · {len}"),
                vec![
                    field("0", "GGCLCK", bool_str(locked), lzh, len),
                    field("1", "IVD (IGD VGA Disable)", bool_str(ivd), if ivd { "已关闭核显 VGA" } else { "核显 VGA 启用" }, if ivd { "IGD VGA disabled" } else { "IGD VGA enabled" }),
                    field("7:6", "GGMS (GTT Size)", format!("{ggms_mb} MiB"), format!("GTT 显存大小 {ggms_mb} MiB"), format!("GTT memory size {ggms_mb} MiB")),
                    field("15:8", "GMS (DVMT Pre-Alloc)", format!("0x{gms_code:02X}"), format!("预分配显存编码 0x{gms_code:02X}"), format!("DVMT pre-alloc code 0x{gms_code:02X}")),
                ],
            ));
        }
        if let Some(deven) = u32_at(&cfg, 0x54) {
            let d2en = ((deven >> 4) & 1) != 0;
            let d1f0 = ((deven >> 3) & 1) != 0;
            let d6f0 = ((deven >> 13) & 1) != 0;
            let d8en = ((deven >> 15) & 1) != 0;
            regs.push(reg_entry(
                "DEVEN (Device Enable)",
                "PCI 00:00.0",
                "0x54",
                32,
                format!("0x{deven:08X}"),
                None,
                format!("核显 {} · PEG0 {} · PEG60 {}", enable_text(d2en).0, enable_text(d1f0).0, enable_text(d6f0).0),
                format!("IGD {} · PEG0 {} · PEG60 {}", enable_text(d2en).1, enable_text(d1f0).1, enable_text(d6f0).1),
                vec![
                    field("3", "D1F0EN (PEG0)", bool_str(d1f0), enable_text(d1f0).0, enable_text(d1f0).1),
                    field("4", "D2EN (Integrated GPU)", bool_str(d2en), enable_text(d2en).0, enable_text(d2en).1),
                    field("13", "D6F0EN (PEG60 / NVMe)", bool_str(d6f0), enable_text(d6f0).0, enable_text(d6f0).1),
                    field("15", "D8EN (GNA)", bool_str(d8en), enable_text(d8en).0, enable_text(d8en).1),
                ],
            ));
        }
        if let (Some(touud), Some(bgsm), Some(tseg), Some(tolud)) = (
            u64_at(&cfg, 0xA8),
            u32_at(&cfg, 0xB4),
            u32_at(&cfg, 0xB8),
            u32_at(&cfg, 0xBC),
        ) {
            let locked = (touud & 1) != 0 && (tseg & 1) != 0 && (tolud & 1) != 0;
            let touud_mib = (touud & !0xF_FFFF) >> 20;
            let tolud_mib = (tolud & !0xF_FFFF) >> 20;
            let tseg_base = tseg & !0xF_FFFF;
            let bgsm_base = bgsm & !0xF_FFFF;
            let tseg_mib = bgsm_base.saturating_sub(tseg_base) >> 20;
            let (lzh, len) = lock_text(locked);
            regs.push(reg_entry(
                "DRAM Map (TOUUD / TOLUD / TSEG)",
                "PCI 00:00.0",
                "0xA8 / 0xB4 / 0xB8 / 0xBC",
                32,
                format!("0x{tolud:08X}"),
                Some(locked),
                format!("TOLUD {tolud_mib} MiB · TOUUD {touud_mib} MiB · SMM TSEG {tseg_mib} MiB · {lzh}"),
                format!("TOLUD {tolud_mib} MiB · TOUUD {touud_mib} MiB · SMM TSEG {tseg_mib} MiB · {len}"),
                vec![
                    field("0xBC", "TOLUD", format!("0x{:08X} ({tolud_mib} MiB)", tolud & !0xF_FFFF), format!("4 GB 以下可用内存顶端 {tolud_mib} MiB"), format!("Top of low usable DRAM {tolud_mib} MiB")),
                    field("0xA8", "TOUUD", format!("0x{:012X} ({touud_mib} MiB)", touud & !0xF_FFFF), format!("4 GB 以上可用内存顶端 {touud_mib} MiB"), format!("Top of upper usable DRAM {touud_mib} MiB")),
                    field("0xB8", "TSEGMB", format!("0x{tseg_base:08X} ({tseg_mib} MiB)"), format!("SMM 隔离内存区基址 0x{tseg_base:08X}，大小 {tseg_mib} MiB"), format!("SMM TSEG base 0x{tseg_base:08X}, size {tseg_mib} MiB")),
                    field("0xB4", "BGSM", format!("0x{bgsm_base:08X}"), format!("核显保留内存基址 0x{bgsm_base:08X}"), format!("GTT stolen memory base 0x{bgsm_base:08X}")),
                ],
            ));
        }
    }

    if let Some(spi_cfg) = read_pci_config("0000:00:1f.5")
        && let Some(&bc) = spi_cfg.get(0xDC)
    {
        let bwe = (bc & 1) != 0;
        let ble = ((bc >> 1) & 1) != 0;
        let top_swap = ((bc >> 4) & 1) != 0;
        let smm_bwp = ((bc >> 5) & 1) != 0;
        summary.insert("bios_write_enable".into(), Value::Bool(bwe));
        summary.insert("bios_lock_enable".into(), Value::Bool(ble));
        summary.insert("smm_bios_write_protect".into(), Value::Bool(smm_bwp));
        let locked = ble || smm_bwp;
        let (lzh, len) = lock_text(locked);
        regs.push(reg_entry(
            "BIOS_CNTL (SPI Flash Control)",
            "PCI 00:1F.5",
            "0xDC",
            8,
            format!("0x{bc:02X}"),
            Some(locked),
            format!("BIOS 写保护 {lzh} · BLE={} · SMM_BWP={} · BWE={}", bool_str(ble), bool_str(smm_bwp), bool_str(bwe)),
            format!("BIOS Write Protect {len} · BLE={} · SMM_BWP={} · BWE={}", bool_str(ble), bool_str(smm_bwp), bool_str(bwe)),
            vec![
                field("0", "BWE (BIOS Write Enable)", bool_str(bwe), if bwe { "允许写入 BIOS 闪存" } else { "禁止写入 BIOS 闪存" }, if bwe { "BIOS flash writable" } else { "BIOS flash write-disabled" }),
                field("1", "BLE (BIOS Lock Enable)", bool_str(ble), if ble { "已启用 BIOS 写锁（触发 SMI）" } else { "未启用 BIOS 写锁" }, if ble { "BIOS Lock enabled (SMI on write)" } else { "BIOS Lock disabled" }),
                field("4", "TSS (Top Swap Status)", bool_str(top_swap), enable_text(top_swap).0, enable_text(top_swap).1),
                field("5", "SMM_BWP (SMM Write Protect)", bool_str(smm_bwp), if smm_bwp { "仅允许 SMM 模式写入 SPI 闪存" } else { "未启用 SMM 写保护" }, if smm_bwp { "SPI flash writable only in SMM" } else { "SMM write protect disabled" }),
            ],
        ));
    }

    regs
}

fn decode_mchbar_imc(summary: &mut Map<String, Value>, power_unit: f64, time_unit: f64) -> Vec<Value> {
    let mut regs = Vec::new();
    let gpu_status = fs::read_to_string("/sys/bus/pci/devices/0000:00:02.0/power/runtime_status")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase());
    if gpu_status.as_deref() != Some("active") {
        return regs;
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC)
        .open("/sys/bus/pci/devices/0000:00:02.0/resource0")
    else {
        return regs;
    };
    if file.metadata().ok().map(|m| m.len() as usize).unwrap_or(0) < GTT_MAP_LEN {
        return regs;
    }
    let Ok(mmap) = (unsafe { MmapOptions::new().len(GTT_MAP_LEN).map(&file) }) else {
        return regs;
    };

    if let Some(raw) = u64_at(&mmap, GTT_MCHBAR_MIRROR + 0x59A0) {
        let (entry, locked) = decode_rapl_limit_reg(
            "MMIO_PKG_RAPL_LIMIT",
            "MCHBAR",
            "MCHBAR+0x59A0",
            raw,
            power_unit,
            time_unit,
        );
        summary.insert("rapl_mmio_lock".into(), Value::Bool(locked));
        regs.push(entry);
    }

    if let Some(raw) = u32_at(&mmap, GTT_MCHBAR_MIRROR + 0x5E00) {
        let ratio = raw & 0x7F;
        let ref_100 = ((raw >> 8) & 1) != 0;
        let gear2 = ((raw >> 11) & 1) != 0;
        let ref_mhz = if ref_100 { 100.0 } else { 133.3333333 };
        let mt_s = (ratio as f64 * ref_mhz).round() as u32;
        let gear_str = if gear2 { "Gear 2" } else { "Gear 1" };
        regs.push(reg_entry(
            "MC_BIOS_REQ (Memory Clock)",
            "MCHBAR",
            "MCHBAR+0x5E00",
            32,
            format!("0x{raw:08X}"),
            None,
            format!("内存倍频 {ratio}× · 参考 {:.2} MHz · {mt_s} MT/s · {gear_str}", ref_mhz),
            format!("Memory ratio {ratio}× · Ref {:.2} MHz · {mt_s} MT/s · {gear_str}", ref_mhz),
            vec![
                field("6:0", "QCLK Ratio", format!("{ratio}×"), format!("BIOS 请求的内存倍频 {ratio}×（约 {mt_s} MT/s）"), format!("BIOS requested ratio {ratio}× (~{mt_s} MT/s)")),
                field("8", "Reference Clock", if ref_100 { "100 MHz" } else { "133.33 MHz" }, if ref_100 { "100 MHz 参考时钟" } else { "133.33 MHz 参考时钟" }, if ref_100 { "100 MHz ref clock" } else { "133.33 MHz ref clock" }),
                field("11", "Gear Mode", gear_str, format!("内存控制器分频比例 {gear_str}"), format!("Memory controller {gear_str}")),
            ],
        ));
    }

    if let Some(raw) = u32_at(&mmap, GTT_MCHBAR_MIRROR + 0x5998) {
        let cltm = (raw & 1) != 0;
        let oltm = ((raw >> 1) & 1) != 0;
        let extts = ((raw >> 2) & 1) != 0;
        let pdwn = ((raw >> 4) & 1) != 0;
        regs.push(reg_entry(
            "DDR_PTM_CTL (DRAM Thermal)",
            "MCHBAR",
            "MCHBAR+0x5998",
            32,
            format!("0x{raw:08X}"),
            None,
            format!("CLTM {} · OLTM {} · PowerDown {}", enable_text(cltm).0, enable_text(oltm).0, enable_text(pdwn).0),
            format!("CLTM {} · OLTM {} · PowerDown {}", enable_text(cltm).1, enable_text(oltm).1, enable_text(pdwn).1),
            vec![
                field("0", "CLTM Enable", bool_str(cltm), enable_text(cltm).0, enable_text(cltm).1),
                field("1", "OLTM Enable", bool_str(oltm), enable_text(oltm).0, enable_text(oltm).1),
                field("2", "EXTTS Enable", bool_str(extts), enable_text(extts).0, enable_text(extts).1),
                field("4", "PDWN Config", bool_str(pdwn), enable_text(pdwn).0, enable_text(pdwn).1),
            ],
        ));
    }

    // Active IMC channel runtime timing registers
    for controller in 0..2usize {
        let base = GTT_MCHBAR_MIRROR + controller * 0x10000;
        for channel in 0..2usize {
            let Some(dimm) = u32_at(&mmap, base + 0xD80C + channel * 4) else {
                continue;
            };
            let cap_mib = ((dimm & 0x7F) + ((dimm >> 16) & 0x7F)) * 512;
            if cap_mib == 0 {
                continue;
            }
            let off = base + 0xE000 + channel * 0x800;
            let (Some(pre), Some(odt)) = (u64_at(&mmap, off), u64_at(&mmap, off + 0x70)) else {
                continue;
            };
            let tcl = (odt >> 16) & 0x7F;
            let trcd = (pre >> 41) & 0x7F;
            let trp = pre & 0x7F;
            let tras = (pre >> 33) & 0xFF;
            let tcwl = (odt >> 23) & 0x7F;
            if [tcl, trcd, trp, tras, tcwl].iter().all(|&v| v > 0 && v < 128) {
                regs.push(reg_entry(
                    &format!("IMC{controller}_CH{channel} Timing (TC_PRE / TC_ODT)"),
                    "IMC MMIO",
                    format!("0x{:05X} / 0x{:05X}", controller * 0x10000 + 0xE000 + channel * 0x800, controller * 0x10000 + 0xE070 + channel * 0x800),
                    64,
                    format!("0x{pre:016X}"),
                    None,
                    format!("{cap_mib} MiB · {tcl}-{trcd}-{trp}-{tras} · tCWL {tcwl}"),
                    format!("{cap_mib} MiB · {tcl}-{trcd}-{trp}-{tras} · tCWL {tcwl}"),
                    vec![
                        field("DIMM", "Channel Capacity", format!("{cap_mib} MiB (0x{dimm:08X})"), format!("通道内存容量 {cap_mib} MiB"), format!("Channel memory {cap_mib} MiB")),
                        field("TC_ODT[22:16]", "tCL", tcl.to_string(), format!("CAS 延迟 {tcl}"), format!("CAS latency {tcl}")),
                        field("TC_PRE[47:41]", "tRCD", trcd.to_string(), format!("行列延迟 {trcd}"), format!("RAS-to-CAS delay {trcd}")),
                        field("TC_PRE[6:0]", "tRP", trp.to_string(), format!("行预充电 {trp}"), format!("Row precharge {trp}")),
                        field("TC_PRE[40:33]", "tRAS", tras.to_string(), format!("行激活时间 {tras}"), format!("Row active time {tras}")),
                        field("TC_ODT[29:23]", "tCWL", tcwl.to_string(), format!("写入延迟 {tcwl}"), format!("CAS write latency {tcwl}")),
                    ],
                ));
            }
        }
    }

    regs
}

fn decode_efi_setup_vars() -> Vec<Value> {
    let mut regs = Vec::new();
    let root = Path::new("/sys/firmware/efi/efivars");
    let Ok(entries) = fs::read_dir(root) else {
        return regs;
    };
    let mut found: Vec<(String, String, u64, Option<u32>)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some((var_name, guid)) = name.split_once('-') else {
            continue;
        };
        if !matches!(var_name, "Setup" | "SaSetup" | "CpuSetup" | "PchSetup" | "MeSetup") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let size = meta.len().saturating_sub(4);
        let attrs = File::open(&path).ok().and_then(|mut f| {
            use std::io::Read;
            let mut buf = [0u8; 4];
            f.read_exact(&mut buf).ok()?;
            Some(u32::from_le_bytes(buf))
        });
        found.push((var_name.to_string(), guid.to_ascii_uppercase(), size, attrs));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));

    for (var_name, guid, size, attrs) in found {
        let attr_val = attrs.unwrap_or(0);
        let mut flags = Vec::new();
        if (attr_val & 0x1) != 0 { flags.push("NV"); }
        if (attr_val & 0x2) != 0 { flags.push("BS"); }
        if (attr_val & 0x4) != 0 { flags.push("RT"); }
        if (attr_val & 0x20) != 0 { flags.push("AUTH"); }
        let flag_str = if flags.is_empty() { "-".into() } else { flags.join("|") };
        regs.push(reg_entry(
            &var_name,
            "UEFI Var",
            &guid,
            32,
            format!("0x{attr_val:08X}"),
            None,
            format!("长度 {size} 字节 (0x{size:X}) · 属性 {flag_str}"),
            format!("Size {size} bytes (0x{size:X}) · Attrs {flag_str}"),
            vec![
                field("GUID", "Vendor GUID", &guid, format!("UEFI 变量 GUID {guid}"), format!("UEFI variable GUID {guid}")),
                field("Size", "Payload Size", format!("{size} B (0x{size:X})"), format!("变量数据区大小 {size} 字节"), format!("Variable data payload {size} bytes")),
                field("Attrs", "EFI Attributes", format!("0x{attr_val:08X} ({flag_str})"), format!("非易失/引导/运行时属性: {flag_str}"), format!("EFI attributes: {flag_str}")),
            ],
        ));
    }

    regs
}

pub fn read() -> Map<String, Value> {
    let mut summary = Map::new();
    let mut groups = Vec::new();

    let mut power_unit = 0.125;
    let mut time_unit = 2.0_f64.powi(-10);

    if let Ok(msr) = File::open("/dev/cpu/0/msr") {
        let lock_regs = decode_msr_locks(&msr, &mut summary);
        if !lock_regs.is_empty() {
            groups.push(json!({
                "id": "msr_locks",
                "title_zh": "处理器 BIOS 锁定位与固件配置 (MSR)",
                "title_en": "Processor BIOS Locks & Firmware Config (MSR)",
                "registers": lock_regs,
            }));
        }
        let (power_regs, pu, tu) = decode_msr_power(&msr, &mut summary);
        power_unit = pu;
        time_unit = tu;
        if !power_regs.is_empty() {
            groups.push(json!({
                "id": "msr_power",
                "title_zh": "功耗、睿频与温控寄存器 (MSR)",
                "title_en": "Power, Turbo & Thermal Registers (MSR)",
                "registers": power_regs,
            }));
        }
    }

    let pci_regs = decode_pci_registers(&mut summary);
    if !pci_regs.is_empty() {
        groups.push(json!({
            "id": "pci_host_spi",
            "title_zh": "主机桥内存映射与 SPI 闪存写保护 (PCI)",
            "title_en": "Host Bridge Memory Map & SPI Flash Control (PCI)",
            "registers": pci_regs,
        }));
    }

    let mchbar_regs = decode_mchbar_imc(&mut summary, power_unit, time_unit);
    if !mchbar_regs.is_empty() {
        groups.push(json!({
            "id": "mchbar_imc",
            "title_zh": "MCHBAR 与内存控制器运行时寄存器 (MMIO)",
            "title_en": "MCHBAR & Memory Controller Registers (MMIO)",
            "registers": mchbar_regs,
        }));
    }

    let efi_regs = decode_efi_setup_vars();
    if !efi_regs.is_empty() {
        groups.push(json!({
            "id": "efi_vars",
            "title_zh": "UEFI BIOS Setup 变量存储区",
            "title_en": "UEFI BIOS Setup Variables",
            "registers": efi_regs,
        }));
    }

    let mut out = Map::new();
    out.insert("summary".into(), Value::Object(summary));
    out.insert("groups".into(), Value::Array(groups));
    out
}
