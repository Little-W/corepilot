"""Localize display text in CorePilot replies without changing protocol data."""

import re

from i18n import is_english
from memory_ifr import read_message

_REASONS = {
    "手动应用": "Applied manually",
    "默认方案": "Default profile",
    "程序已退出": "App closed",
    "固件设置已更新": "Firmware settings updated",
    "已发送键盘灯效": "Keyboard lighting sent",
}
_RULE_REASONS = {
    "接通电源": "Plugged in",
    "使用电池": "On battery",
    "CPU 温度提醒": "CPU temperature alert",
    "GPU 温度提醒": "GPU temperature alert",
    "剩余电量提醒": "Battery level alert",
}

_MESSAGES = {
    "散热策略或风扇增量与请求不一致": "The cooling mode or fan boost does not match the request.",
    "散热模式切换后，硬件参数再次发生变化": "Hardware settings changed after the cooling mode switched.",
    "内存设置读取不完整": "Incomplete memory settings.",
    "服务正在退出": "The service is shutting down.",
    "请求无效": "Invalid request.",
    "请求已失效": "This request has expired.",
    "请求格式不正确": "Invalid request format.",
    "未知操作": "Unknown operation.",
    "客户端连接未通过验证": "The client connection could not be verified.",
    "接管请求不接受额外参数": "Power management requests do not accept extra arguments.",
    "只能从已验证的连接读取本机设备信息": "Reading device information requires a verified connection.",
    "只能从已验证的连接订阅方案切换通知": "Profile notifications require a verified connection.",
    "只能从已验证的连接核对本机 BIOS，不能指定路径或偏移。": "BIOS verification requires a verified connection and accepts no path or offset.",
    "暂停状态无效": "Invalid pause state.",
    "上次自动切换未完成，已暂停规则": "Rules are paused because the last automatic switch did not finish.",
    "另一个窗口正在等待确认": "Another window is waiting for confirmation.",
    "请先完成确认": "Complete the confirmation first.",
    "固件状态已改变，请重新读取后确认": "Firmware settings changed. Refresh before confirming.",
    "已有待确认的设置": "Settings are already awaiting confirmation.",
    "请先通过当前连接接管系统电源管理": "Enable power management from this connection first.",
    "请等待当前设置恢复": "Wait for the current settings to be restored.",
    "没有可确认的设置": "There are no settings to confirm.",
    "未接管系统电源管理": "CorePilot is not managing system power.",
    "CorePilot 已接管系统电源管理": "CorePilot is managing system power.",
    "正在恢复系统电源管理": "Restoring system power management…",
    "系统电源管理恢复记录无效": "Invalid system power management recovery record.",
    "服务状态尚未稳定": "The service is still changing state.",
    "启动后未进入运行状态": "The service did not become active after startup.",
    "仅允许系统服务恢复电源管理": "Only the system service can restore power management.",
    "无法识别调校参数": "Unknown tuning setting.",
    "无法读取当前参数，未执行修改": "Could not read the current settings. No changes were made.",
    "电压域不可用": "Voltage domain unavailable.",
    "请先确认或恢复当前参数": "Confirm or restore the current settings first.",
    "请先恢复当前风扇设置": "Restore the current fan settings first.",
    "风扇临时调节时长须为 0、300、900 或 1800 秒": "Set the fan override duration to 0, 300, 900 or 1800 seconds.",
    "风扇临时调节须提供相同字段的目标值和当前值": "Provide current and target values for the same fan settings.",
    "部分参数已锁定": "Some settings are locked.",
    "系统参数已有变化，请重新读取后再应用": "System settings changed. Refresh before applying.",
    "风扇回读与预期不一致，请先恢复当前设置": "Fan readings differ from the requested values. Restore the current settings first.",
    "写入后未能完整读取有效的调校参数": "Could not verify all tuning settings after applying them.",
    "临时风扇设置仅可恢复": "Temporary fan settings can only be reverted.",
    "确认已超时": "The confirmation period has expired.",
    "已恢复参数": "Previous settings restored.",
    "硬件控制进程需要管理员授权": "Hardware control requires administrator approval.",
    "已有程序正在调校硬件，请先关闭另一个实例": "Close the other instance before changing hardware settings.",
    "显卡通信模块路径无效": "Invalid GPU client path.",
    "显卡通信模块及其上级目录必须由 root 持有且仅允许 root 写入": "The GPU client and its parent directories must be owned by root and writable only by root.",
    "COREPILOT_UID 必须指定普通用户": "COREPILOT_UID must specify a regular user.",
    "COREPILOT_UID 指定的用户不存在": "The user specified by COREPILOT_UID does not exist.",
    "显卡服务用户身份无效": "Invalid GPU service user.",
    "显卡服务用户进程超时": "The GPU client process timed out.",
    "显卡服务用户进程未返回有效结果": "The GPU client process returned an invalid result.",
    "显卡目标温度无效": "Invalid GPU temperature target.",
    "当前无法使用 NVIDIA 动态加速": "NVIDIA Dynamic Boost is unavailable.",
    "NVIDIA 动态加速选项无效": "Invalid NVIDIA Dynamic Boost setting.",
    "NVIDIA 动态加速状态与请求不一致": "NVIDIA Dynamic Boost did not match the requested state.",
    "无法恢复 NVIDIA 动态加速服务": "Could not restore the NVIDIA Dynamic Boost service.",
    "NVIDIA 动态加速服务启动后未运行": "NVIDIA Dynamic Boost did not start.",
    "NVIDIA 动态加速服务尚未停止": "NVIDIA Dynamic Boost is still running.",
    "显卡目标温度回读与请求不一致": "The GPU temperature target differs from the requested value.",
    "当前显卡无法调整目标温度": "GPU temperature control is unavailable.",
    "显卡目标温度已在其他位置更改": "The GPU temperature target was changed elsewhere.",
    "显卡方案信息无效": "Invalid GPU profile information.",
    "显卡方案回读与请求不一致": "The active GPU profile differs from the requested profile.",
    "显卡方案标识无效": "Invalid GPU profile ID.",
    "部分参数无法读取或已锁定": "Some settings are unreadable or locked.",
    "显卡方案不存在": "GPU profile not found.",
    "无法读取原参数": "Could not read the original settings.",
    "显卡方案已变化，无法确认": "The GPU profile changed. Confirmation is unavailable.",
    "正在核对 BIOS，请稍后再试。": "BIOS verification is in progress. Try again shortly.",
    "无法从本机只读设备读取 BIOS 表单。": "Could not read the BIOS forms from the read-only device.",
    "内存设置已变化，请重新读取后再导出。": "Memory settings changed. Refresh before exporting again.",
    "请确认 BIOS 没有待重启的设置，重新读取后再导出。": "Check for pending BIOS changes, restart if needed and refresh before exporting.",
    "BIOS 读取不完整，请重新导出。": "Incomplete BIOS data. Export again.",
    "未找到内存选项结束标记。": "The end marker for the memory options is missing.",
    "仅支持 Intel Core i7-11800H": "Only the Intel Core i7-11800H is supported.",
    "固件已锁定睿频倍率": "The firmware has locked the turbo ratios.",
    "处理器未提供可调的睿频倍率范围": "The processor did not report an adjustable turbo ratio range.",
    "逻辑处理器编号超出 i7-11800H 范围": "Logical CPU number outside the i7-11800H range.",
    "CPU 0 未在线": "CPU 0 is offline.",
    "逻辑处理器的空闲状态名称或顺序不一致": "Idle state names or order differ across logical CPUs.",
    "部分逻辑处理器离线或在线列表已改变": "Some logical CPUs are offline or the online CPU list changed.",
    "各逻辑处理器启用的空闲状态不一致": "Enabled idle states differ across logical CPUs.",
    "必须保留 POLL 和第一个非 POLL 空闲状态": "Keep POLL and the first non-POLL idle state enabled.",
    "已启用的空闲状态不连续": "Enabled idle states must be consecutive.",
    "空闲状态开关缺少写入权限": "No write permission for idle state controls.",
    "OC mailbox 等待超时": "OC mailbox timed out.",
    "未找到 cpufreq 策略": "No cpufreq policy found.",
    "各个 CPU 策略的 EPP 不一致": "EPP differs across CPU policies.",
    "未找到 package-0": "Could not find package-0.",
    "MMIO enabled 数值无效": "Invalid MMIO enabled value.",
    "TjMax 无效": "Invalid TjMax.",
    "EPP 数值无效": "Invalid EPP value.",
    "EPP 策略编号无效": "Invalid EPP policy number.",
    "energy_perf_bias 数值无效": "Invalid energy_perf_bias value.",
    "Ring 频率无法转换为整数倍率": "The ring frequency does not correspond to a whole multiplier.",
    "当前 Ring 倍率超出可恢复范围": "The current ring multiplier is outside the restorable range.",
    "固件已锁定封装功率限制": "Firmware has locked the package power limits.",
    "设置为空或包含未知字段": "Settings are empty or contain unknown fields.",
    "idle_limit 必须为正整数": "idle_limit must be a positive integer.",
    "ratios 必须为 8 个符合倍率范围的非递增整数": "ratios must contain eight valid integers in non-increasing order.",
    "min_perf_pct 不得高于 max_perf_pct": "min_perf_pct cannot exceed max_perf_pct.",
    "clock_modulation 必须为 50、62.5、75、87.5 或 100": "Set clock_modulation to 50, 62.5, 75, 87.5 or 100.",
    "epp 和 epp_value 只能设置一项": "Set either epp or epp_value.",
    "不支持此 EPP": "Unsupported EPP.",
    "电压域为空或无效": "Missing or invalid voltage domain.",
    "所选封装功率限制已锁定或关闭": "The selected package power limit is locked or disabled.",
    "PL1 不得高于 PL2": "PL1 cannot exceed PL2.",
    "MMIO 封装功率限制未启用": "MMIO package power limits are disabled.",
    "MMIO 功率约束不可用": "MMIO power constraints are unavailable.",
    "当前 MMIO PL1 高于 PL2，无法按顺序恢复": "Cannot restore MMIO limits in order because PL1 exceeds PL2.",
    "MMIO PL1 不得高于 PL2": "MMIO PL1 cannot exceed PL2.",
    "MMIO 功率限制已改变，PL1 不得高于 PL2": "MMIO power limits changed. PL1 cannot exceed PL2.",
    "EPP 策略与在线处理器不一致": "EPP policies do not match the online CPUs.",
    "数值 EPP 需要 Intel P-state 驱动": "Numeric EPP requires the Intel P-state driver.",
    "当前时钟调制设置无法通过百分比准确恢复": "The current clock modulation cannot be restored exactly as a percentage.",
    "温度上限超出 TCC 可设置范围": "The temperature limit is outside the TCC range.",
    "温度上限已锁定": "The temperature limit is locked.",
    "在线处理器列表已改变": "The online CPU list changed.",
    "cpuidle 空闲状态已改变": "The cpuidle states changed.",
    "cpuidle 空闲状态回读不符": "Could not verify the cpuidle states.",
    "请检查规则或方案名称": "Check the rule or profile name",
    "规则格式不正确": "Invalid rule format",
    "请使用程序文件名": "Enter the program file name",
    "供电方式不可用": "Power source unavailable",
    "起止时间应不同": "The start and end times must differ",
    "监测指标不可用": "Reading unavailable",
    "请为规则指定至少一个触发条件": "Add at least one condition to the rule",
    "规则开关无效": "Invalid rule status",
    "自动切换配置格式无效": "Invalid switching settings",
    "最多可设置 128 条自定义规则": "You can add up to 128 rules",
    "默认方案不存在": "Default profile not found",
    "规则指向的方案不存在": "A rule refers to a missing profile",
    "显卡服务请求失败": "GPU service request failed",
    "请输入有效的显卡方案名称。": "Enter a valid GPU profile name.",
    "显卡连接已关闭。": "The GPU connection is closed.",
    "仅监测模式下不能更改显卡设置或方案。": "Monitor-only mode prevents changes to GPU settings and profiles.",
    "显卡服务进程不属于 root。": "The GPU service is not running as root.",
    "显卡服务响应不完整或超过长度限制。": "The GPU service response is incomplete or too large.",
    "显卡服务响应格式无效。": "Invalid GPU service response.",
    "显卡方案列表格式无效。": "Invalid GPU profile list.",
    "请先确认或撤销当前显卡设置。": "Confirm or revert the current GPU settings first.",
    "启用显卡自动切换时不能同时指定方案名称。": "Select either automatic switching or a specific GPU profile.",
    "显卡服务返回的活动方案与所选方案不一致。": "The GPU service reported a different active profile from the one selected.",
    "方案名称已存在。": "A profile with this name already exists.",
    "请选择现有方案作为副本来源。": "Select an existing profile to duplicate.",
    "方案规则已变化，请重新读取。": "The profile rule has changed. Reload it.",
    "未知的显卡信息类别。": "Unknown GPU information category.",
    "所选显卡已不可用，请重新读取设备列表。": "The selected GPU is no longer available. Reload the device list.",
    "显卡方案或显卡配置已在其他位置改变，请重新读取。": "The GPU profile or settings changed elsewhere. Reload them.",
    "显卡服务未返回有效的确认时间，请重新读取配置。": "The GPU service returned an invalid confirmation period. Reload the settings.",
    "没有可确认的显卡设置。": "No GPU settings are awaiting confirmation.",
    "显卡设置的确认时间已过。": "The confirmation period for the GPU settings has expired.",
    "固件参数为空或含有不支持的项目": "Missing or unsupported firmware settings",
    "内存设置须与其他固件设置分开确认": "Confirm memory settings separately",
    "合并时序 tRCD/tRP 与独立时序不能同时设置": "Choose either combined tRCD/tRP or separate tRCD and tRP settings.",
    "内存配置方案须单独确认": "Confirm the memory profile separately",
    "停止充电的电量须比开始充电的电量至少高 5 个百分点": "Stop charging at least 5 percentage points above the starting level",
    "此机型仅提供固件信息查看。": "Firmware settings are read-only on this device.",
    "未取得可恢复的 Dell BIOS 参数，请检查系统服务和固件接口。": "No restorable Dell BIOS settings found. Check the firmware interface and system service.",
    "部分参数不可读取或受固件限制，仅允许修改可恢复的项目。": "Some firmware settings are unavailable or restricted. Only settings that can be restored are editable.",
    "固件参数未完整写入": "Incomplete firmware change",
    "请先选择自定义充电策略": "Choose custom charging first",
    "固件参数必须为字典": "Firmware settings must be a dictionary",
    "请指定四个灯区和 0 至 100 的灯效亮度": "Set all four zones and a brightness from 0 to 100",
    "灯区需要支持的效果、两种 #RRGGBB 颜色和 150 至 10000 毫秒时长": "Choose an effect, two colors in #RRGGBB format and a duration from 150 to 10000 milliseconds",
    "Dell 设置字段无效": "Invalid Dell setting",
    "风扇名称重复": "Fans have duplicate names.",
    "无法读取背光超时": "Cannot read the backlight timeout",
    "背光亮度超出设备范围": "Backlight brightness is out of range",
    "检测到多个 AlienFX 控制器": "Multiple AlienFX controllers found",
    "AlienFX 设备编号已改变": "AlienFX device number changed",
    "AlienFX USB 标识不符": "AlienFX device identifier does not match",
    "AlienFX 描述符长度不符": "Unexpected AlienFX descriptor length",
    "AlienFX 设备已改变": "AlienFX device changed",
    "请先开启键盘背光": "Turn on the keyboard backlight first",
    "键盘背光档位已改变，请重新读取": "Backlight level changed. Reload the settings.",
    "AlienFX 设备已断开，请重新读取后重试": "AlienFX device disconnected. Reload devices and try again.",
    "灯效记录文件的权限或大小无效": "Invalid permissions or file size for lighting settings",
    "CorePilot 服务状态目录权限无效": "Invalid permissions on the CorePilot service folder",
    "首次设置灯效需要单独确认": "Confirm the initial effect separately",
    "只支持 Dell G15 5511": "Only available on the Dell G15 5511",
    "没有可用的 AlienFX 控制器": "No AlienFX controller available",
    "灯效已有记录，请重新读取并通过常规设置应用": "Lighting settings already exist. Reload and apply your changes.",
    "本模块仅支持 Dell G15 5511": "Only available on the Dell G15 5511",
    "系统键盘背光当前为零，若灯效不可见，请调高背光亮度。": "The keyboard backlight is off. Increase the brightness to see the effects.",
    "请保留至少一种背光唤醒方式，需要关闭背光时可将亮度设为零": "Keep a way to wake the backlight or set brightness to zero to turn it off",
    "供电方式已改变，停止调整背光超时": "The power source changed. Backlight timeout was left unchanged.",
    "首次灯效必须单独确认，不能随方案应用": "Confirm the initial effect separately before using profiles",
}

_LABELS = {
    "G 模式": "G mode",
    "显卡目标温度": "GPU temperature target",
    "NVIDIA 动态加速": "NVIDIA Dynamic Boost",
    "CPU 风扇增强": "Processor fan boost",
    "GPU 风扇增强": "Graphics fan boost",
    "最低性能": "Minimum performance",
    "最高性能": "Maximum performance",
    "睿频": "Turbo boost",
    "睿频倍率": "Turbo ratios",
    "能效偏好": "Energy preference",
    "持续功耗 PL1": "Long-term power (PL1)",
    "短时功耗 PL2": "Short-term power (PL2)",
    "MMIO 持续功耗": "MMIO long-term power",
    "MMIO 短时功耗": "MMIO short-term power",
    "温度上限": "Temperature limit",
    "电压偏移": "Voltage offset",
    "充电策略": "Charging mode",
    "开始充电": "Start charging",
    "停止充电": "Stop charging",
    "散热策略": "Cooling mode",
    "键盘背光": "Keyboard backlight",
    "接入电源时关闭背光": "Backlight timeout when plugged in",
    "使用电池时关闭背光": "Backlight timeout on battery",
    "内存配置方案": "Memory profile",
    "内存传输速率": "Memory data rate",
    "内存传输速率上限": "Data rate limit",
    "控制器 Gear": "Controller ratio (Gear)",
    "CAS 延迟 tCL": "CAS latency (tCL)",
    "行列延迟 tRCD": "Row to column delay (tRCD)",
    "行预充电 tRP": "Row precharge (tRP)",
    "行列延迟与预充电 tRCD/tRP": "Row delay and precharge (tRCD/tRP)",
    "行激活时间 tRAS": "Row active time (tRAS)",
    "CAS 写入延迟 tCWL": "Write latency (tCWL)",
    "四次激活窗口 tFAW": "Four activation window (tFAW)",
    "刷新恢复时间 tRFC": "Refresh recovery time (tRFC)",
    "行激活间隔 tRRD": "Row activation delay (tRRD)",
    "读取至预充电延迟 tRTP": "Read to precharge (tRTP)",
    "写入恢复时间 tWR": "Write recovery (tWR)",
    "写入至读取延迟 tWTR": "Write to read delay (tWTR)",
    "命令速率 NMode": "Command rate (NMode)",
    "风扇控制策略": "Fan mode",
    "机身温控策略": "Cooling mode",
    "处理器风扇增量": "Processor fan boost",
    "显卡风扇增量": "Graphics fan boost",
    "背光超时": "Backlight timeout",
    "键盘唤醒背光": "Wake on key press",
    "触控板唤醒背光": "Wake on touchpad use",
    "AlienFX 四区灯效": "Four-zone lighting",
}

_BIOS_PARTS = {
    "内存配置": "Memory profile",
    "参考时钟": "Reference clock",
    "传输速率上限": "Data rate limit",
    "内存倍率": "Memory multiplier",
    "系统代理调节 · SA GV": "System Agent scaling · SA GV",
    "控制器比例 · Gear": "Controller ratio · Gear",
    "内存电压": "Memory voltage",
    "CAS 延迟 · tCL": "CAS latency · tCL",
    "行列与预充电延迟 · tRCD/tRP": "RAS to CAS delay and precharge · tRCD/tRP",
    "行激活时间 · tRAS": "Row active time · tRAS",
    "命令速率 · NMode": "Command rate · NMode",
    "写入延迟 · tCWL": "CAS write latency · tCWL",
    "四行激活窗口 · tFAW": "Four activate window · tFAW",
    "刷新间隔 · tREFI": "Refresh interval · tREFI",
    "刷新周期 · tRFC": "Refresh cycle time · tRFC",
    "行激活间隔 · tRRD": "Row activation delay · tRRD",
    "读取至预充电 · tRTP": "Read to precharge · tRTP",
    "写入恢复时间 · tWR": "Write recovery time · tWR",
    "写入至读取 · tWTR": "Write to read · tWTR",
    "动态内存时序": "Dynamic memory timings",
    "实时内存超频": "Real-time memory overclocking",
    "内存快速启动": "Memory fast boot",
    "重启时测试内存": "Test memory on restart",
    "内存安全模式": "Memory safe mode",
    "闪存描述符": "Flash descriptor",
    "BIOS 区域": "BIOS region",
    "设备名称": "Device name",
    "闪存容量": "Flash capacity",
    "只读设备": "Read-only device",
    "压缩段": "Compressed section",
    "节头": "Section header",
    "压缩格式": "Compression format",
    "解压长度": "Uncompressed size",
    "IFR 指令头": "IFR opcode header",
    "IFR 指令长度": "IFR opcode length",
    "HII 表单包": "HII forms package",
    "Advanced 表单集": "Advanced form set",
    "变量声明": "Variable declaration",
    "IFR 作用域": "IFR scope",
    "内存表单": "Memory forms",
    "变量列表": "Variable list",
    "选项宽度": "Option width",
    "问题长度": "IFR question length",
    "速率条件": "Data rate condition",
    "速率分组": "Data rate group",
    "速率编码": "Data rate encoding",
    "内存字段": "Memory fields",
    "参考时钟条件": "Reference clock condition",
    "镜像大小": "Image size",
    "设备和版本": "Device and version",
    "EFI 变量": "EFI variables",
}

# Match complete service messages. Captures for identifiers, paths and values stay literal.
_KEY = r"[a-zA-Z_][a-zA-Z_0-9.]*"
_UNIT = r"[a-zA-Z0-9_.@-]+\.service"
_KEYS = rf"{_KEY}(?:、{_KEY})*"
_PATTERNS = (
    (r"systemctl (show|stop|start|daemon-reload) 失败", "systemctl {} failed."),
    (rf"无法核实 ({_UNIT}) 的身份或运行状态", "Could not verify the identity or status of {}."),
    (
        rf"({_UNIT}) 仍在运行，无法安全接管",
        "{} is still running. CorePilot cannot safely take control.",
    ),
    (
        rf"({_UNIT}) 状态异常或正在切换，请稍后重试",
        "{} is in an unexpected state or changing state. Try again shortly.",
    ),
    (rf"({_UNIT}) 已存在待核实的恢复文件", "A recovery file for {} still needs verification."),
    (rf"({_UNIT}) 的运行时屏蔽未生效", "The runtime mask for {} did not take effect."),
    (rf"({_UNIT}) 正在切换状态", "{} is changing state."),
    (rf"无法暂停 ({_UNIT})", "Could not pause {}."),
    (r"请填写 (\d+) 至 (\d+) 的整数", "Enter a whole number from {} to {}."),
    (r"当前用户无权连接 (/.+)。", "You do not have permission to connect to {}."),
    (rf"显卡服务请求 ({_KEY}) 失败。(.*)", "GPU service request {} failed. {}"),
    (
        r"CPU (\d+) 的空闲状态索引缺失或不连续",
        "CPU {} has missing or nonconsecutive idle state indices.",
    ),
    (r"CPU (\d+) 的空闲状态开关无效", "Invalid idle state control for CPU {}."),
    (r"MSR (0x[\da-fA-F]+) 读取不完整", "Incomplete read from MSR {}."),
    (r"(MSR 0x[\da-fA-F]+|/.+|[a-zA-Z0-9_.-]+) 写入不完整", "Incomplete write to {}."),
    (
        r"OC mailbox 电压域 (\d+) 状态码 (\d+)，响应 (0x[\da-fA-F]+)",
        "OC mailbox voltage domain {}, status {}, response {}",
    ),
    (r"重复的功率约束 (long_term|short_term|peak_power)", "Duplicate power constraint {}."),
    (rf"({_KEY}) 的 sysfs 数值无效", "Invalid sysfs value for {}."),
    (rf"各个逻辑处理器的 ({_KEY}) 不一致", "{} differs across logical CPUs."),
    (r"(pl[12]) 未启用", "{} is disabled."),
    (rf"({_KEY}) 必须在 (-?[\d.]+) 至 (-?[\d.]+) 之间", "{} must be between {} and {}."),
    (rf"({_KEY}) 必须为布尔值", "{} must be a boolean."),
    (rf"({_KEY}) 必须为 (\d+) 至 (\d+) 的整数", "{} must be a whole number from {} to {}."),
    (rf"无法读取 ({_KEY})，无法检查性能范围", "Could not read {} to check the performance range."),
    (r"(pp[01]) 功率权重已锁定", "The power weight for {} is locked."),
    (rf"({_KEY}) 超出可编码范围", "{} is outside the encodable range."),
    (
        rf"({_KEY}) 原值无法通过 sysfs 精确恢复",
        "Cannot restore the original value of {} exactly via sysfs.",
    ),
    (rf"({_KEY}) 的 MMIO 约束已改变", "The MMIO constraint for {} changed."),
    (
        r"Ring 倍率必须满足 (\d+) ≤ 最小值 ≤ 最大值 ≤ (\d+)",
        "Ring multipliers must satisfy {} ≤ minimum ≤ maximum ≤ {}.",
    ),
    (r"(policy\d+) 不支持此 EPP", "{} does not support this EPP."),
    (r"(policy\d+) 当前 EPP 无法恢复", "Cannot restore the current EPP for {}."),
    (
        rf"({_KEY}) 当前电压模式或偏移无法安全恢复",
        "Cannot safely restore the current voltage mode or offset for {}.",
    ),
    (rf"({_KEY}) 电压控制参数已改变", "Voltage settings for {} changed."),
    (r"(/.+) 的空闲状态名称已改变", "The idle state name changed at {}."),
    (r"无法唯一确定 (\S+) 设备", "Could not identify a unique {} device."),
    (r"无法读取 (keyboard|touchpad) 触发状态", "Could not read the {} trigger state."),
    (r"只发送了 (\d+)/(\d+) 字节", "Only {} of {} bytes sent."),
    (
        r"AlienFX 播放未确认，状态码 (0x[\dA-F]+)，请重试。",
        "AlienFX did not confirm playback. Status {}. Try again.",
    ),
    (
        r"AlienFX 命令 ([\da-f ]+) 应答无效，收到 (\d+) 字节，开头为 ([\da-f ]*)。请重试。",
        "Invalid reply to AlienFX command {}. Received {} bytes starting with {}. Try again.",
    ),
    (
        r"AlienFX 平台编号 (0x[\dA-F]+) 与 Dell G15 5511 不符",
        "AlienFX platform ID {} does not match the Dell G15 5511.",
    ),
    (r"AlienFX 控制器尚未就绪，状态 (0x[\dA-F]+)", "AlienFX controller not ready. Status {}."),
)

_PREFIXES = {
    "规则未加载，": "Could not load rules. ",
    "超时恢复失败，": "Could not restore settings after the timeout. ",
    "接管系统电源管理失败，": "CorePilot could not take over system power management. ",
    "恢复系统电源管理失败，": "Could not restore system power management. ",
    "确认已超时，": "The confirmation period has expired. ",
    "原参数无法恢复，未执行修改。": "Cannot restore the original settings. No changes were made. ",
    "设置失败，": "Could not apply settings. ",
    "显卡服务请求失败，": "GPU service request failed. ",
    "idle_limit 不可修改，": "Cannot change idle_limit. ",
    "功率 MSR 不可用，": "Power MSR unavailable. ",
}
_READINGS = {
    "TDP 级别": "TDP level",
    "Speed Shift 请求": "Speed Shift request",
    "Ring 倍率": "ring multiplier",
    "MMIO 功率": "MMIO power",
    "pp0 功率限制": "pp0 power limit",
    "pp1 功率限制": "pp1 power limit",
    "pp0 能量计数": "pp0 energy counter",
    "pp1 能量计数": "pp1 energy counter",
}
_FIELD_ERRORS = {
    "仅供查看": "{} is read-only.",
    "的值无效": "Invalid value for {}.",
    "的设置值无效": "Invalid value for {}.",
    "无法恢复原值": "Cannot restore the original value of {}.",
    "的固件属性已改变": "The firmware property for {} changed.",
    "回读不符": "Could not verify {}.",
    "不支持此选项或无法恢复原值": "{} does not support this option or cannot be restored.",
    "的可用选项已改变": "The available options for {} changed.",
    "的恢复条件已改变": "The restore conditions for {} changed.",
}
for _low, _high in (
    ("pl1", "pl2"),
    ("mmio_pl1", "mmio_pl2"),
    ("ring_min", "ring_max"),
    ("min_perf_pct", "max_perf_pct"),
):
    _MESSAGES[f"原 {_low} 高于当前 {_high}，未恢复 {_low}"] = (
        f"Skipped {_low} because its original value exceeds the current {_high}."
    )
    _MESSAGES[f"原 {_high} 低于当前 {_low}，未恢复 {_high}"] = (
        f"Skipped {_high} because its original value is below the current {_low}."
    )


def _bios_error(part):
    if match := re.fullmatch(r"表单 (0x[0-9A-F]{4})", part):
        part = "Form " + match[1]
    else:
        part = _BIOS_PARTS.get(part, part)
    return f"The system BIOS does not match Dell G15 5511 BIOS 1.29.0 ({part})."


def _field_error(text):
    for suffix, template in _FIELD_ERRORS.items():
        if text.endswith(suffix) and (name := text.removesuffix(suffix)) in _LABELS:
            return template.format(_LABELS[name])
    for prefix, english in (
        ("缺少可恢复的设置 ", "Missing original settings for "),
        ("其他内存参数已改变，", "Other memory settings changed. "),
        (
            "固件写入失败，以下参数未能确认恢复原值。",
            "Firmware update failed. Could not verify restoration of ",
        ),
    ):
        if text.startswith(prefix):
            names = text.removeprefix(prefix).split("、")
            return english + ", ".join(_LABELS.get(name, name) for name in names)
    if match := re.fullmatch(r"本机不支持 (.+) 的选项 (.+)", text):
        return f"This device does not support option {match[2]} for {_LABELS.get(match[1], match[1])}."
    if match := re.fullmatch(r"(.+?)(?:最终)? ?回读不符，预期 (.+?)，(?:读取到|实际) (.+)", text):
        return f"{_LABELS.get(match[1], match[1])} verification failed. Expected {match[2]}, got {match[3]}."


def _recovery_details(text, separator, translate):
    # The service joins individual restoration failures with a protocol-specific separator.
    translated = translate(text)
    if translated != text or separator not in text:
        return translated
    parts = text.split(separator)
    results = [translate(part) for part in parts]
    if any(original != result for original, result in zip(parts, results)):
        return " ".join(results)
    return text


def _rollback_error(text, translate):
    failures = []
    for item in re.split(r"，(?=(?:[a-zA-Z0-9_./-]+|CPU [0-9]+ clock_modulation) )", text):
        match = re.fullmatch(r"(CPU [0-9]+ clock_modulation|[a-zA-Z0-9_./-]+) (.+)", item, re.S)
        if match:
            failures.append(f"{match[1]} ({translate(match[2])})")
        else:
            failures.append(item)
    return ", ".join(failures)


def _english(text, depth=0):
    if text.startswith("下列设置与方案不一致或暂时无法读取，"):
        return "Changed or unavailable profile settings: " + ", ".join(
            _LABELS.get(name, name) for name in text.split("，", 1)[1].split("、")
        )
    if text in _MESSAGES:
        return _MESSAGES[text]
    if not text or text.isascii() or depth >= 10:
        return text

    def detail(value):
        return _english(value, depth + 1)

    if match := re.fullmatch(r"CorePilot 已接管系统电源管理，已暂停 (.+)", text):
        return "CorePilot is managing system power. Paused " + match[1].replace("、", ", ")
    if match := re.fullmatch(r"本机 BIOS 的(.+)与 Dell G15 5511 1\.29\.0 不匹配。", text):
        return _bios_error(match[1])
    if match := re.fullmatch(r"找不到名为“(.+)”的显卡方案。", text):
        return f"GPU profile “{match[1]}” was not found."
    if match := re.fullmatch(r"自动应用 (.{1,24}) 失败，(.*)", text, re.S):
        return f"Could not automatically apply “{match[1]}”. {detail(match[2])}"
    if match := re.fullmatch(r"(固件设置已更新|已发送键盘灯效)，重新读取硬件时出错，(.*)", text, re.S):
        return f"{_REASONS[match[1]]}. Could not refresh hardware settings. {detail(match[2])}"
    if match := re.fullmatch(rf"未能恢复 ({_KEYS})。(.*)", text, re.S):
        details = _recovery_details(match[2], "。", detail)
        return f"Could not restore {match[1].replace('、', ', ')}. {details}"
    if match := re.fullmatch(rf"(保留了外部修改的参数|已恢复) ({_KEYS})", text):
        action = "Restored" if match[1] == "已恢复" else "Kept external changes to"
        return f"{action} {match[2].replace('、', ', ')}."
    if match := re.fullmatch(r"Dell 设置失败，(.+)，恢复失败，(.+)", text, re.S):
        return f"Could not apply Dell settings. {detail(match[1])} Could not restore settings. {detail(match[2])}"
    if match := re.fullmatch(r"灯效调整失败，(.+)。恢复灯效失败，(.+)", text, re.S):
        return f"Could not change lighting. {detail(match[1])} Could not restore lighting. {detail(match[2])}"
    if match := re.fullmatch(r"AlienFX 命令 ([\da-f ]+) 通信失败，(.+)。请重试。", text, re.S):
        return f"AlienFX command {match[1]} failed. {detail(match[2])} Try again."
    if match := re.fullmatch(r"无法连接 AlienFX 控制器，(.+)。请重新读取设备后重试。", text, re.S):
        return f"Cannot connect to the AlienFX controller. {detail(match[1])} Refresh devices and try again."
    if match := re.fullmatch(r"无法读取或恢复([^，]+)，(.*)", text, re.S):
        return f"Could not read or restore {_LABELS.get(match[1], match[1])}. {detail(match[2])}"

    for prefix, english in _PREFIXES.items():
        if text.startswith(prefix):
            return english + detail(text.removeprefix(prefix))
    if "，恢复后读取失败，" in text:
        head, _, error = text.partition("，恢复后读取失败，")
        return f"{detail(head)} Could not read settings after restoring them. {detail(error)}"
    if "。恢复失败，" in text:
        head, _, error = text.partition("。恢复失败，")
        return f"{detail(head)} Could not restore settings. {_recovery_details(error, '、', detail)}"
    if "，回滚失败 " in text:
        head, _, error = text.partition("，回滚失败 ")
        return f"{detail(head)} Could not undo changes to {_rollback_error(error, detail)}"
    if text.startswith(("保留了外部修改的参数 ", "原 ", "已恢复 ")) and "。" in text:
        head, _, tail = text.partition("。")
        translated = detail(head)
        if translated != head:
            return f"{translated} {detail(tail)}"

    name, sep, cause = text.partition("读取失败，")
    if sep:
        key = name.rstrip()
        label = _READINGS.get(key) or _LABELS.get(key)
        if label or re.fullmatch(_KEY, key):
            category = "Fans · " if key in ("风扇控制策略", "处理器风扇增量", "显卡风扇增量") else ""
            return f"{category}Could not read {label or key}. {detail(cause)}"
    if translated := _field_error(text):
        return translated
    for pattern, template in _PATTERNS:
        if match := re.fullmatch(pattern, text):
            return template.format(*match.groups())
    if re.match(rf"{_UNIT} ", text):
        units = re.split(rf"，(?={_UNIT} )", text)
        if len(units) > 1:
            return " ".join(map(detail, units))
        unit, _, error = text.partition(" ")
        return unit + " " + detail(error)
    return read_message(text)


def message(text):
    """Translate a service error or warning, preserving unknown text and technical details."""
    if not is_english() or not isinstance(text, str):
        return text
    return _english(text)


def _reason(service):
    value = service["reason"]
    if not isinstance(value, str):
        return value
    if match := re.fullmatch(r"规则 ([1-9][0-9]*)", value):
        return "Rule " + match[1]
    if value in _RULE_REASONS:
        return _RULE_REASONS[value]
    if value == service.get("rule"):
        return value
    return _REASONS.get(value, value)


def _with_message(data):
    if isinstance(data, dict) and "message" in data:
        return data | {"message": message(data["message"])}
    return data


def _settings_messages(data):
    if "lact_error" in data:
        data["lact_error"] = message(data["lact_error"])
    if "fw_ifr" in data:
        data["fw_ifr"] = _with_message(data["fw_ifr"])
    for key in ("warnings", "dell_warnings", "fw_warnings"):
        items = data.get(key)
        if isinstance(items, list):
            data[key] = [message(item) for item in items]


def localize_reply(msg: dict) -> dict:
    """Copy only the branches with display text. Leave samples and profile data untouched."""
    if not is_english():
        return msg
    reply = msg.copy()
    if "error" in msg:
        reply["error"] = message(msg["error"])
    if "power_owner" in msg:
        reply["power_owner"] = _with_message(msg["power_owner"])
    _settings_messages(reply)
    if isinstance(msg.get("service"), dict):
        service = reply["service"] = msg["service"].copy()
        if "reason" in service:
            service["reason"] = _reason(service)
        if "issue" in service:
            service["issue"] = message(service["issue"])
        if "power_owner" in service:
            service["power_owner"] = _with_message(service["power_owner"])
    if isinstance(msg.get("settings"), dict):
        settings = reply["settings"] = msg["settings"].copy()
        _settings_messages(settings)
    return reply
