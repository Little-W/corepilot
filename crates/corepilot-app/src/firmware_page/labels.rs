// SPDX-License-Identifier: GPL-3.0-only
use corepilot_client::i18n::tr;
use serde_json::Value;
pub(super) const MEMORY_FIELDS: &[&str] = &[
    "fw_mem_profile",
    "fw_mem_rate",
    "fw_mem_max_rate",
    "fw_mem_gear",
    "fw_mem_tcl",
    "fw_mem_trcd",
    "fw_mem_trp",
    "fw_mem_trcd_rp",
    "fw_mem_tras",
    "fw_mem_tcwl",
    "fw_mem_tfaw",
    "fw_mem_trfc",
    "fw_mem_trrd",
    "fw_mem_trtp",
    "fw_mem_twr",
    "fw_mem_twtr",
    "fw_mem_nmode",
];
pub(super) fn title(s: &'static str) -> &'static str {
    match s {
        "fw_charge_mode" => tr("充电策略", "Charging mode"),
        "fw_charge_start" => tr("开始充电", "Start charging"),
        "fw_charge_stop" => tr("停止充电", "Stop charging"),
        "fw_thermal" => tr("散热策略", "Cooling mode"),
        "fw_keyboard" => tr("键盘背光", "Keyboard backlight"),
        "fw_timeout_ac" => tr("接入电源时关闭背光", "Backlight timeout when plugged in"),
        "fw_timeout_battery" => tr("使用电池时关闭背光", "Backlight timeout on battery"),
        "fw_mem_profile" => tr("内存配置方案", "Memory profile"),
        "fw_mem_rate" => tr("内存传输速率", "Memory data rate"),
        "fw_mem_max_rate" => tr("内存传输速率上限", "Data rate limit"),
        "fw_mem_gear" => tr("控制器 Gear", "Controller ratio"),
        "fw_mem_tcl" => tr("CAS 延迟 tCL", "CAS latency (tCL)"),
        "fw_mem_trcd" => tr("行列延迟 tRCD", "Row to column delay (tRCD)"),
        "fw_mem_trp" => tr("行预充电 tRP", "Row precharge (tRP)"),
        "fw_mem_trcd_rp" => tr(
            "行列延迟与预充电 tRCD/tRP",
            "Row delay and precharge (tRCD/tRP)",
        ),
        "fw_mem_tras" => tr("行激活时间 tRAS", "Row active time (tRAS)"),
        "fw_mem_tcwl" => tr("CAS 写入延迟 tCWL", "Write latency (tCWL)"),
        "fw_mem_tfaw" => tr("四次激活窗口 tFAW", "Four activation window (tFAW)"),
        "fw_mem_trfc" => tr("刷新恢复时间 tRFC", "Refresh recovery time (tRFC)"),
        "fw_mem_trrd" => tr("行激活间隔 tRRD", "Row activation delay (tRRD)"),
        "fw_mem_trtp" => tr("读取至预充电延迟 tRTP", "Read to precharge (tRTP)"),
        "fw_mem_twr" => tr("写入恢复时间 tWR", "Write recovery (tWR)"),
        "fw_mem_twtr" => tr("写入至读取延迟 tWTR", "Write to read delay (tWTR)"),
        "fw_mem_nmode" => tr("命令速率 NMode", "Command rate (NMode)"),
        _ => s,
    }
}
pub(super) fn field(s: &'static str) -> &'static str {
    match s {
        "profile" => tr("内存配置", "Memory profile"),
        "ref" => tr("参考时钟", "Reference clock"),
        "rate" => tr("传输速率上限", "Data rate limit"),
        "ratio" => tr("内存倍率", "Memory multiplier"),
        "sagv" => tr("系统代理调节 · SA GV", "System Agent scaling · SA GV"),
        "gear" => tr("控制器比例 · Gear", "Controller ratio · Gear"),
        "voltage" => tr("内存电压", "Memory voltage"),
        "tcl" => tr("CAS 延迟 · tCL", "CAS latency · tCL"),
        "trcd_rp" => tr(
            "行列与预充电延迟 · tRCD/tRP",
            "RAS to CAS delay and precharge · tRCD/tRP",
        ),
        "tras" => tr("行激活时间 · tRAS", "Row active time · tRAS"),
        "nmode" => tr("命令速率 · NMode", "Command rate · NMode"),
        "tcwl" => tr("写入延迟 · tCWL", "CAS write latency · tCWL"),
        "tfaw" => tr("四行激活窗口 · tFAW", "Four activate window · tFAW"),
        "trefi" => tr("刷新间隔 · tREFI", "Refresh interval · tREFI"),
        "trfc" => tr("刷新周期 · tRFC", "Refresh cycle time · tRFC"),
        "trrd" => tr("行激活间隔 · tRRD", "Row activation delay · tRRD"),
        "trtp" => tr("读取至预充电 · tRTP", "Read to precharge · tRTP"),
        "twr" => tr("写入恢复时间 · tWR", "Write recovery time · tWR"),
        "twtr" => tr("写入至读取 · tWTR", "Write to read · tWTR"),
        "dynamic" => tr("动态内存时序", "Dynamic memory timings"),
        "realtime" => tr("实时内存超频", "Real-time memory overclocking"),
        "fast_boot" => tr("内存快速启动", "Memory fast boot"),
        "warm_test" => tr("重启时测试内存", "Test memory on restart"),
        "safe_mode" => tr("内存安全模式", "Memory safe mode"),
        _ => s,
    }
}
pub(super) fn message(s: &str) -> &str {
    match s {
        "无法读取整机型号。" => {
            tr("无法读取整机型号。", "Could not read the system model.")
        }
        "暂不支持读取此机型的 BIOS 内存设置。" => tr(
            "暂不支持读取此机型的 BIOS 内存设置。",
            "CorePilot cannot read BIOS memory settings on this model yet.",
        ),
        "主板或 BIOS 版本信息不完整。" => tr(
            "主板或 BIOS 版本信息不完整。",
            "Motherboard or BIOS version details are missing.",
        ),
        "尚未核实此主板或 BIOS 版本的内存设置。" => tr(
            "尚未核实此主板或 BIOS 版本的内存设置。",
            "Memory settings have not been verified for this board or BIOS version.",
        ),
        "处理器与内存设置表不匹配。" => tr(
            "处理器与内存设置表不匹配。",
            "The CPU does not match the memory settings table.",
        ),
        "缺少必要的 EFI 变量。" => tr(
            "缺少必要的 EFI 变量。",
            "Required EFI variables are missing.",
        ),
        "系统服务没有读取 EFI 变量的权限。" => tr(
            "系统服务没有读取 EFI 变量的权限。",
            "The system service needs permission to read EFI variables.",
        ),
        "无法读取内存设置，请重试。" => tr(
            "无法读取内存设置，请重试。",
            "Could not read memory settings. Try again.",
        ),
        "变量长度不匹配。" => tr("变量长度不匹配。", "Unexpected EFI variable size."),
        "变量属性不匹配。" => tr("变量属性不匹配。", "Unexpected EFI variable attributes."),
        "SaSetup 长度不匹配。" => tr("SaSetup 长度不匹配。", "Unexpected SaSetup size."),
        "内存设置超出有效范围。" => tr(
            "内存设置超出有效范围。",
            "A memory setting is out of range.",
        ),
        "传输速率与参考时钟不匹配。" => tr(
            "传输速率与参考时钟不匹配。",
            "The data rate does not match the reference clock.",
        ),
        "性能点的控制器比例无效。" => tr(
            "性能点的控制器比例无效。",
            "Invalid controller ratio for a performance point.",
        ),
        "此机型仅提供固件信息查看。" => tr(
            "此机型仅提供固件信息查看。",
            "Firmware settings are read-only on this model.",
        ),
        "未取得可恢复的 Dell BIOS 参数，请检查系统服务和固件接口。" => tr(
            "未取得可恢复的 Dell BIOS 参数，请检查系统服务和固件接口。",
            "No editable Dell BIOS settings found. Check the system service and firmware interface.",
        ),
        "部分参数不可读取或受固件限制，仅允许修改可恢复的项目。" => tr(
            "部分参数不可读取或受固件限制，仅允许修改可恢复的项目。",
            "Some firmware settings are unavailable. Only settings that can be restored are editable.",
        ),
        _ => s,
    }
}
pub(super) fn option(s: &str) -> &str {
    match s {
        "Adaptive" => tr("自适应", "Adaptive"),
        "Standard" => tr("标准充电", "Standard"),
        "Express" => tr("快速充电", "Fast charging"),
        "PrimAcUse" => tr("主要使用交流电源", "Primarily plugged in"),
        "Custom" => tr("自定义", "Custom"),
        "Optimized" => tr("优化", "Optimized"),
        "Cool" => tr("清凉", "Cool"),
        "Quiet" => tr("安静", "Quiet"),
        "UltraPerformance" => tr("超高性能", "Maximum performance"),
        "Disabled" => tr("关闭", "Off"),
        "Bright" => tr("明亮", "Bright"),
        "Never" => tr("始终开启", "Always on"),
        _ => s,
    }
}
pub(super) fn profile(s: &str) -> &str {
    match s {
        "cool" => tr("清凉", "Cool"),
        "quiet" => tr("安静", "Quiet"),
        "balanced" => tr("均衡", "Balanced"),
        "balanced-performance" => tr("均衡性能", "Balanced performance"),
        "performance" => tr("高性能", "Performance"),
        "custom" => tr("自定义", "Custom"),
        _ => s,
    }
}
pub(super) fn describe(key: &str, value: &Value) -> String {
    if value.is_null() {
        return tr("无法读取", "Unavailable").into();
    }
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    if key.starts_with("fw_mem_") {
        if key == "fw_mem_profile" {
            return match text.replace(' ', "").to_ascii_lowercase().as_str() {
                "default" | "defaultprofile" | "0" => tr("默认", "Default").into(),
                "custom" | "customprofile" | "1" => tr("自定义", "Custom").into(),
                _ => text,
            };
        }
        if text == "Auto" || text == "0" {
            return tr("自动", "Auto").into();
        }
        if text.parse::<u32>().is_err() {
            return text;
        }
        return match key {
            "fw_mem_rate" | "fw_mem_max_rate" => format!("{text} MT/s"),
            "fw_mem_nmode" => format!("{text}N"),
            "fw_mem_gear" => format!("Gear {text}"),
            _ => format!("{text} {}", tr("周期", "cycles")),
        };
    }
    if matches!(key, "fw_charge_start" | "fw_charge_stop") {
        return format!("{text}%");
    }
    match text.as_str() {
        "1m" => tr("1 分钟", "1 minute").into(),
        "5m" | "15m" => format!("{} {}", text.trim_end_matches('m'), tr("分钟", "minutes")),
        "5s" | "10s" | "15s" | "30s" => {
            format!("{} {}", text.trim_end_matches('s'), tr("秒", "seconds"))
        }
        _ => option(&text).into(),
    }
}

pub(super) fn cooling(info: &Value) -> String {
    let profiles = &info["profiles"];
    let aw = &profiles["alienware-wmi"];
    let mut parts = Vec::new();
    if let Some(mode) = aw["profile"].as_str() {
        parts.push(format!("Alienware   {}", profile(mode)));
        if info["product"] == "Dell G15 5511"
            && aw["choices"]
                .as_array()
                .is_some_and(|v| v.iter().any(|s| s == "performance"))
        {
            parts.push(
                if mode == "performance" {
                    tr("G 模式已开启", "G Mode on")
                } else {
                    tr("G 模式已关闭", "G Mode off")
                }
                .to_owned(),
            );
        }
    }
    if let Some(mode) = profiles["dell-pc"]["profile"].as_str() {
        parts.push(format!("Dell   {}", profile(mode)));
    }
    if parts.is_empty() {
        tr("未读取到平台散热模式。", "Cooling mode unavailable.").into()
    } else {
        parts.join("    ·    ")
    }
}

pub(super) fn battery(info: &Value) -> String {
    let mut text = format!(
        "{}   {}",
        tr("系统充电策略", "System charging mode"),
        describe("fw_charge_mode", &info["battery_mode"])
    );
    if let (Some(low), Some(high)) = (
        info["battery_start"].as_u64(),
        info["battery_stop"].as_u64(),
    ) {
        text.push_str(&format!(
            "    ·    {}   {low}% {} {high}%",
            tr("自定义范围", "Custom range"),
            tr("至", "to")
        ));
    }
    text
}

pub(super) fn memory(key: &str, v: u16) -> String {
    match key {
        "profile" => [
            tr("默认", "Default"),
            tr("自定义", "Custom"),
            "XMP 1",
            "XMP 2",
        ]
        .get(v as usize)
        .copied()
        .unwrap_or("—")
        .into(),
        "ref" => if v == 0 { "133 MHz" } else { "100 MHz" }.into(),
        "sagv" if (1..=4).contains(&v) => format!("{} {v}", tr("固定点", "Fixed point")),
        "sagv" => if v == 0 {
            tr("关闭", "Off")
        } else {
            tr("动态切换", "Dynamic")
        }
        .into(),
        "dynamic" | "realtime" | "fast_boot" | "warm_test" | "safe_mode" => if v == 0 {
            tr("关闭", "Off")
        } else {
            tr("开启", "On")
        }
        .into(),
        _ if v == 0 => tr("自动", "Auto").into(),
        "rate" => format!("{v} MT/s"),
        "voltage" => format!("{} V", f64::from(v) / 1000.),
        "ratio" => format!("×{v}"),
        "gear" => format!("Gear {v}"),
        "nmode" => format!("{v}N"),
        _ => format!(
            "{v} {}",
            tr("周期", if v == 1 { "cycle" } else { "cycles" })
        ),
    }
}
