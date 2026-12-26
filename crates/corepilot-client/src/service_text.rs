// SPDX-License-Identifier: GPL-3.0-only
//! Localize display text in CorePilot service replies without changing protocol data.

use crate::i18n::is_english;
use serde_json::{Map, Value};

fn exact_message(text: &str) -> Option<&'static str> {
    Some(match text {
        "散热策略或风扇增量与请求不一致" => "The cooling mode or fan boost does not match the request.",
        "散热模式切换后，硬件参数再次发生变化" => "Hardware settings changed after the cooling mode switched.",
        "内存设置读取不完整" => "Incomplete memory settings.",
        "服务正在退出" => "The service is shutting down.",
        "请求无效" => "Invalid request.",
        "请求已失效" => "This request has expired.",
        "请求格式不正确" => "Invalid request format.",
        "未知操作" => "Unknown operation.",
        "客户端连接未通过验证" => "The client connection could not be verified.",
        "接管请求不接受额外参数" => "Power management requests do not accept extra arguments.",
        "只能从已验证的连接读取本机设备信息" => "Reading device information requires a verified connection.",
        "只能从已验证的连接读取本机 BIOS 寄存器" => "Reading BIOS registers requires a verified connection.",
        "只能从已验证的连接订阅方案切换通知" => "Profile notifications require a verified connection.",
        "只能从已验证的连接核对本机 BIOS，不能指定路径或偏移。" => "BIOS verification requires a verified connection and accepts no path or offset.",
        "暂停状态无效" => "Invalid pause state.",
        "上次自动切换未完成，已暂停规则" => "Rules are paused because the last automatic switch did not finish.",
        "另一个窗口正在等待确认" => "Another window is waiting for confirmation.",
        "请先完成确认" => "Complete the confirmation first.",
        "固件状态已改变，请重新读取后确认" => "Firmware settings changed. Refresh before confirming.",
        "已有待确认的设置" => "Settings are already awaiting confirmation.",
        "请先通过当前连接接管系统电源管理" => "Enable power management from this connection first.",
        "请等待当前设置恢复" => "Wait for the current settings to be restored.",
        "没有可确认的设置" => "There are no settings to confirm.",
        "未接管系统电源管理" => "CorePilot is not managing system power.",
        "CorePilot 已接管系统电源管理" => "CorePilot is managing system power.",
        "正在恢复系统电源管理" => "Restoring system power management…",
        "系统电源管理恢复记录无效" => "Invalid system power management recovery record.",
        "服务状态尚未稳定" => "The service is still changing state.",
        "启动后未进入运行状态" => "The service did not become active after startup.",
        "仅允许系统服务恢复电源管理" => "Only the system service can restore power management.",
        "无法识别调校参数" => "Unknown tuning setting.",
        "无法读取当前参数，未执行修改" => "Could not read the current settings. No changes were made.",
        "电压域不可用" => "Voltage domain unavailable.",
        "请先确认或恢复当前参数" => "Confirm or restore the current settings first.",
        "请先恢复当前风扇设置" => "Restore the current fan settings first.",
        "风扇临时调节时长须为 0、300、900 或 1800 秒" => "Set the fan override duration to 0, 300, 900 or 1800 seconds.",
        "风扇临时调节须提供相同字段的目标值和当前值" => "Provide current and target values for the same fan settings.",
        "部分参数已锁定" => "Some settings are locked.",
        "系统参数已有变化，请重新读取后再应用" => "System settings changed. Refresh before applying.",
        "风扇回读与预期不一致，请先恢复当前设置" => "Fan readings differ from the requested values. Restore the current settings first.",
        "写入后未能完整读取有效的调校参数" => "Could not verify all tuning settings after applying them.",
        "临时风扇设置仅可恢复" => "Temporary fan settings can only be reverted.",
        "确认已超时" => "The confirmation period has expired.",
        "已恢复参数" => "Previous settings restored.",
        "硬件控制进程需要管理员授权" => "Hardware control requires administrator approval.",
        "已有程序正在调校硬件，请先关闭另一个实例" => "Close the other instance before changing hardware settings.",
        "显卡目标温度无效" => "Invalid GPU temperature target.",
        "当前无法使用 NVIDIA 动态加速" => "NVIDIA Dynamic Boost is unavailable.",
        "NVIDIA 动态加速选项无效" => "Invalid NVIDIA Dynamic Boost setting.",
        "NVIDIA 动态加速状态与请求不一致" => "NVIDIA Dynamic Boost did not match the requested state.",
        "显卡目标温度回读与请求不一致" => "The GPU temperature target differs from the requested value.",
        "当前显卡无法调整目标温度" => "GPU temperature control is unavailable.",
        "显卡方案信息无效" => "Invalid GPU profile information.",
        "显卡方案回读与请求不一致" => "The active GPU profile differs from the requested profile.",
        "显卡方案不存在" => "GPU profile not found.",
        "仅支持 Intel Core i7-11800H" => "Only the Intel Core i7-11800H is supported.",
        "固件已锁定睿频倍率" => "The firmware has locked the turbo ratios.",
        "固件已锁定封装功率限制" => "Firmware has locked the package power limits.",
        "PL1 不得高于 PL2" => "PL1 cannot exceed PL2.",
        "MMIO PL1 不得高于 PL2" => "MMIO PL1 cannot exceed PL2.",
        "温度上限已锁定" => "The temperature limit is locked.",
        "请检查规则或方案名称" => "Check the rule or profile name",
        "规则格式不正确" => "Invalid rule format",
        "最多可设置 128 条自定义规则" => "You can add up to 128 rules",
        "默认方案不存在" => "Default profile not found",
        "规则指向的方案不存在" => "A rule refers to a missing profile",
        "显卡服务请求失败" => "GPU service request failed",
        "仅监测模式下不能更改显卡设置或方案。" => "Monitor-only mode prevents changes to GPU settings and profiles.",
        "固件参数为空或含有不支持的项目" => "Missing or unsupported firmware settings",
        "停止充电的电量须比开始充电的电量至少高 5 个百分点" => "Stop charging at least 5 percentage points above the starting level",
        "此机型仅提供固件信息查看。" => "Firmware settings are read-only on this device.",
        "系统键盘背光当前为零，若灯效不可见，请调高背光亮度。" => "The keyboard backlight is off. Increase the brightness to see the effects.",
        "请先开启键盘背光" => "Turn on the keyboard backlight first",
        "首次设置灯效需要单独确认" => "Confirm the initial effect separately",
        "首次灯效必须单独确认，不能随方案应用" => "Confirm the initial effect separately before using profiles",
        _ => return None,
    })
}

fn label_en(name: &str) -> &str {
    match name {
        "G 模式" => "G mode",
        "显卡目标温度" => "GPU temperature target",
        "NVIDIA 动态加速" => "NVIDIA Dynamic Boost",
        "CPU 风扇增强" => "Processor fan boost",
        "GPU 风扇增强" => "Graphics fan boost",
        "最低性能" => "Minimum performance",
        "最高性能" => "Maximum performance",
        "睿频" => "Turbo boost",
        "睿频倍率" => "Turbo ratios",
        "能效偏好" => "Energy preference",
        "持续功耗 PL1" => "Long-term power (PL1)",
        "短时功耗 PL2" => "Short-term power (PL2)",
        "MMIO 持续功耗" => "MMIO long-term power",
        "MMIO 短时功耗" => "MMIO short-term power",
        "温度上限" => "Temperature limit",
        "电压偏移" => "Voltage offset",
        "充电策略" => "Charging mode",
        "开始充电" => "Start charging",
        "停止充电" => "Stop charging",
        "散热策略" => "Cooling mode",
        "键盘背光" => "Keyboard backlight",
        "风扇控制策略" => "Fan mode",
        "机身温控策略" => "Cooling mode",
        "处理器风扇增量" => "Processor fan boost",
        "显卡风扇增量" => "Graphics fan boost",
        "AlienFX 四区灯效" => "Four-zone lighting",
        other => other,
    }
}

fn translate_en(text: &str, depth: usize) -> String {
    if let Some(rest) = text.strip_prefix("下列设置与方案不一致或暂时无法读取，") {
        let items = rest.split('、').map(label_en).collect::<Vec<_>>().join(", ");
        return format!("Changed or unavailable profile settings: {items}");
    }
    if let Some(exact) = exact_message(text) {
        return exact.to_string();
    }
    if text.is_empty() || text.is_ascii() || depth >= 8 {
        return text.to_string();
    }
    if let Some(rest) = text.strip_prefix("CorePilot 已接管系统电源管理，已暂停 ") {
        return format!("CorePilot is managing system power. Paused {}", rest.replace('、', ", "));
    }
    for &(prefix, en_prefix) in &[
        ("规则未加载，", "Could not load rules. "),
        ("超时恢复失败，", "Could not restore settings after the timeout. "),
        ("接管系统电源管理失败，", "CorePilot could not take over system power management. "),
        ("恢复系统电源管理失败，", "Could not restore system power management. "),
        ("确认已超时，", "The confirmation period has expired. "),
        ("原参数无法恢复，未执行修改。", "Cannot restore the original settings. No changes were made. "),
        ("设置失败，", "Could not apply settings. "),
        ("显卡服务请求失败，", "GPU service request failed. "),
        ("功率 MSR 不可用，", "Power MSR unavailable. "),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return format!("{en_prefix}{}", translate_en(rest, depth + 1));
        }
    }
    if let Some(rest) = text.strip_prefix("自动应用 ")
        && let Some((name, cause)) = rest.split_once(" 失败，")
        && !name.is_empty()
        && name.chars().count() <= 24
    {
        return format!(
            "Could not automatically apply “{name}”. {}",
            translate_en(cause, depth + 1)
        );
    }
    text.to_string()
}

pub fn message(text: &str) -> String {
    if !is_english() {
        return text.to_string();
    }
    translate_en(text, 0)
}

fn translate_reason(svc: &Map<String, Value>) -> Option<String> {
    let val = svc.get("reason")?.as_str()?;
    if let Some(rest) = val.strip_prefix("规则 ")
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(format!("Rule {rest}"));
    }
    let mapped = match val {
        "手动应用" => "Applied manually",
        "默认方案" => "Default profile",
        "程序已退出" => "App closed",
        "固件设置已更新" => "Firmware settings updated",
        "已发送键盘灯效" => "Keyboard lighting sent",
        "接通电源" => "Plugged in",
        "使用电池" => "On battery",
        "CPU 温度提醒" => "CPU temperature alert",
        "GPU 温度提醒" => "GPU temperature alert",
        "剩余电量提醒" => "Battery level alert",
        other => other,
    };
    Some(mapped.to_string())
}

fn localize_msg_obj(val: &mut Value) {
    if let Some(obj) = val.as_object_mut()
        && let Some(m) = obj.get("message").and_then(Value::as_str).map(message)
    {
        obj.insert("message".into(), Value::String(m));
    }
}

fn localize_settings_map(map: &mut Map<String, Value>) {
    if let Some(err) = map.get("lact_error").and_then(Value::as_str).map(message) {
        map.insert("lact_error".into(), Value::String(err));
    }
    if let Some(ifr) = map.get_mut("fw_ifr") {
        localize_msg_obj(ifr);
    }
    for key in ["warnings", "dell_warnings", "fw_warnings"] {
        if let Some(arr) = map.get_mut(key).and_then(Value::as_array_mut) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    *item = Value::String(message(s));
                }
            }
        }
    }
}

pub fn localize_reply(mut msg: Map<String, Value>) -> Map<String, Value> {
    if !is_english() {
        return msg;
    }
    if let Some(err) = msg.get("error").and_then(Value::as_str).map(message) {
        msg.insert("error".into(), Value::String(err));
    }
    if let Some(po) = msg.get_mut("power_owner") {
        localize_msg_obj(po);
    }
    localize_settings_map(&mut msg);
    if let Some(svc) = msg.get_mut("service").and_then(Value::as_object_mut) {
        if let Some(r) = translate_reason(svc) {
            svc.insert("reason".into(), Value::String(r));
        }
        if let Some(iss) = svc.get("issue").and_then(Value::as_str).map(message) {
            svc.insert("issue".into(), Value::String(iss));
        }
        if let Some(po) = svc.get_mut("power_owner") {
            localize_msg_obj(po);
        }
    }
    if let Some(settings) = msg.get_mut("settings").and_then(Value::as_object_mut) {
        localize_settings_map(settings);
    }
    msg
}
