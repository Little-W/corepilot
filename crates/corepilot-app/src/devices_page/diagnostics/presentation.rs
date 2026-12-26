// SPDX-License-Identifier: GPL-3.0-only

use corepilot_client::i18n::{is_english, tr};
use serde_json::Map;
use serde_json::Value;

const MISSING: &str = "—";
type Format = fn(&Value) -> String;
type Field = (&'static str, &'static str, Format);

#[derive(Debug, PartialEq)]
pub(super) enum Section {
    Fields(String, Vec<(String, String)>),
    Grid(TableData),
    Note(String),
}

#[derive(Debug, PartialEq)]
pub(super) struct TableData {
    pub title: String,
    pub headers: Vec<&'static str>,
    pub rows: Vec<Vec<String>>,
    pub search: bool,
    pub expand: &'static [usize],
}

#[derive(Default)]
struct Report(Vec<Section>);

impl Report {
    fn fields(&mut self, title: impl Into<String>, data: &Value, fields: &[Field]) {
        let rows = fields
            .iter()
            .filter_map(|&(key, label, format)| {
                data.get(key).map(|value| (label.to_owned(), format(value)))
            })
            .collect();
        self.field_rows(title, rows);
    }

    fn field_rows(&mut self, title: impl Into<String>, rows: Vec<(String, String)>) {
        if !rows.is_empty() {
            self.0.push(Section::Fields(title.into(), rows));
        }
    }

    fn table<const N: usize>(
        &mut self,
        title: impl Into<String>,
        headers: [&'static str; N],
        rows: impl IntoIterator<Item = [String; N]>,
    ) {
        self.grid(title, headers, rows, false, &[0]);
    }

    fn grid<const N: usize>(
        &mut self,
        title: impl Into<String>,
        headers: [&'static str; N],
        rows: impl IntoIterator<Item = [String; N]>,
        search: bool,
        expand: &'static [usize],
    ) {
        let rows = rows.into_iter().map(Vec::from).collect::<Vec<_>>();
        if !rows.is_empty() {
            self.0.push(Section::Grid(TableData {
                title: title.into(),
                headers: Vec::from(headers),
                rows,
                search,
                expand,
            }));
        }
    }

    fn extra(&mut self, title: &str, value: &Value, seen: &[&str]) {
        let mut rows = Vec::new();
        if let Some(fields) = value.as_object() {
            for (key, value) in fields {
                if !seen.contains(&key.as_str()) {
                    entries(value, key, &mut rows);
                }
            }
        } else if !value.is_null() && value.as_array().is_none_or(|list| !list.is_empty()) {
            entries(value, "", &mut rows);
        }
        self.grid(
            title,
            [tr("项目", "Item"), tr("值", "Value")],
            rows,
            false,
            &[0, 1],
        );
    }

    fn note(&mut self, text: &str) {
        self.0.push(Section::Note(text.into()));
    }
}

macro_rules! fields {
    ($report:expr, $title:expr, $data:expr; $( $key:literal : $zh:literal, $en:literal $(=> $fmt:ident)? );* $(;)?) => {
        $report.fields($title, $data, &[$(($key, tr($zh, $en), fields!(@fmt $($fmt)?))),*]);
    };
    (@fmt $fmt:ident) => { $fmt };
    (@fmt) => { text };
}

pub(super) fn sections(command: &str, data: &Value) -> Vec<Section> {
    let mut report = Report::default();
    if data.is_object() {
        match command {
            "device_stats" => stats(&mut report, data),
            "device_info" => info(&mut report, data),
            "get_power_states" => states(&mut report, data),
            "device_clocks_info" => clocks(&mut report, data),
            "get_gpu_config" => config(&mut report, data),
            "device_api_info" => apis(&mut report, data),
            "displays_info" => displays(&mut report, data),
            "process_list" => processes(&mut report, data),
            "device_power_profile_modes" => modes(&mut report, data),
            _ => report.extra(tr("设备数据", "Device data"), data, &[]),
        }
    } else {
        report.extra(tr("设备数据", "Device data"), data, &[]);
    }
    report.0
}

fn objects(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.as_str(), v))
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn numeric_items(value: &Value) -> Vec<(&str, &Value)> {
    let mut items = objects(value).collect::<Vec<_>>();
    items.sort_by(
        |(left, _), (right, _)| match (left.parse::<i64>(), right.parse::<i64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
            _ => left.cmp(right),
        },
    );
    items
}

fn entries(value: &Value, path: &str, rows: &mut Vec<[String; 2]>) {
    let mut descend = |name: &str, child: &Value| {
        let full = if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path} / {name}")
        };
        entries(child, &full, rows);
    };
    match value {
        Value::Object(fields) if !fields.is_empty() => {
            for (key, child) in fields {
                descend(key, child);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, child) in items.iter().enumerate() {
                descend(&numbered("第 {} 项", "Item {}", index + 1), child);
            }
        }
        _ => rows.push([path.to_owned(), text(value)]),
    }
}

fn numbered(zh: &str, en: &str, n: usize) -> String {
    tr(zh, en).replace("{}", &n.to_string())
}

fn text(value: &Value) -> String {
    match value {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(v) => (if *v {
            tr("是", "Yes")
        } else {
            tr("否", "No")
        })
        .into(),
        Value::Array(items) if !items.is_empty() => items
            .iter()
            .map(text)
            .collect::<Vec<_>>()
            .join(tr("、", ", ")),
        Value::Object(items) if !items.is_empty() => items
            .iter()
            .map(|(k, v)| format!("{k}{}{}", tr("：", ": "), text(v)))
            .collect::<Vec<_>>()
            .join(tr("，", ", ")),
        _ => MISSING.into(),
    }
}

fn unit(value: &Value, suffix: &str, scale: f64) -> String {
    let Some(number) = value.as_f64() else {
        return text(value);
    };
    let scaled = number * scale;
    let displayed = if scale == 1.0 && (value.is_i64() || value.is_u64()) {
        value.to_string()
    } else {
        let display = format!("{scaled:.3}");
        match display.trim_end_matches('0').trim_end_matches('.') {
            "-0" => "0".into(),
            display => display.into(),
        }
    };
    if suffix.is_empty() {
        displayed
    } else {
        format!("{displayed} {suffix}")
    }
}

macro_rules! units {
    ($($name:ident : $unit:literal => $scale:expr),+ $(,)?) => {
        $(fn $name(value: &Value) -> String { unit(value, $unit, $scale) })+
    };
}
units!(mhz: "MHz" => 1.0, mv: "mV" => 1.0, watts: "W" => 1.0, temp: "°C" => 1.0,
    pct: "%" => 1.0, fraction: "%" => 100.0, pwm: "%" => 100.0 / 255.0,
    rpm: "rpm" => 1.0, ms: "ms" => 1.0, mbps: "Mb/s" => 1.0, gibps: "GiB/s" => 1.0);

fn bytes(value: &Value) -> String {
    let Some(size) = value.as_f64() else {
        return text(value);
    };
    for (power, suffix) in [(4, "TiB"), (3, "GiB"), (2, "MiB"), (1, "KiB")] {
        let factor = 1024_f64.powi(power);
        if size.abs() >= factor {
            return unit(value, suffix, 1.0 / factor);
        }
    }
    unit(value, "B", 1.0)
}

fn range(value: &Value, format: Format) -> String {
    let (low, high) = if value.is_object() {
        (&value["min"], &value["max"])
    } else if let [low, high] = list(value) {
        (low, high)
    } else {
        return text(value);
    };
    if low.is_null() && high.is_null() {
        MISSING.into()
    } else {
        format!("{}{}{}", format(low), tr(" ～ ", " to "), format(high))
    }
}
fn mhz_range(value: &Value) -> String {
    range(value, mhz)
}
fn mv_range(value: &Value) -> String {
    range(value, mv)
}
fn temp_range(value: &Value) -> String {
    range(value, temp)
}

fn enabled(value: &Value) -> String {
    match value.as_bool() {
        Some(true) => tr("已启用", "Enabled").into(),
        Some(false) => tr("已禁用", "Disabled").into(),
        None => text(value),
    }
}

fn supported(value: &Value) -> String {
    match value.as_bool() {
        Some(true) => tr("支持", "Supported").into(),
        Some(false) => tr("不支持", "Unsupported").into(),
        None => text(value),
    }
}

fn enumeration(value: &Value) -> String {
    if let Some(name) = value.as_str() {
        let lookup = name.replace('_', "").to_lowercase();
        if let Some(label) = enum_label(&lookup) {
            return label.into();
        }
    }
    text(value)
}

fn enums(value: &Value) -> String {
    let names = list(value);
    if names.is_empty() {
        text(value)
    } else {
        names
            .iter()
            .map(enumeration)
            .collect::<Vec<_>>()
            .join(tr("、", ", "))
    }
}

fn sensor(value: &Value) -> String {
    value
        .as_str()
        .map(sensor_name)
        .unwrap_or_else(|| text(value))
}

fn sensor_name(name: &str) -> String {
    let key = name.to_lowercase();
    if let Some(channel) = key.strip_prefix("vram_ch_") {
        return tr("显存通道 {}", "VRAM channel {}").replace("{}", channel);
    }
    sensor_label(&key).unwrap_or(name).into()
}

fn state_id(value: &Value) -> String {
    value
        .get("Index")
        .map(text)
        .unwrap_or_else(|| enumeration(value))
}

fn named<const N: usize>(item: &Value, keys: [&str; N]) -> [String; N] {
    keys.map(|key| text(&item[key]))
}

fn enum_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "auto" => tr("自动", "Automatic"),
        "adaptive" => tr("自适应", "Adaptive"),
        "prefermaximumperformance" => tr("优先最高性能", "Prefer maximum performance"),
        "preferconsistentperformance" => tr("优先稳定性能", "Prefer consistent performance"),
        "low" => tr("低性能", "Low performance"),
        "high" => tr("高性能", "High performance"),
        "manual" => tr("手动", "Manual"),
        "profilestandard" => tr("标准性能", "Standard performance"),
        "profileminsclk" => tr("最低核心频率", "Minimum core clock"),
        "profileminmclk" => tr("最低显存频率", "Minimum VRAM clock"),
        "profilepeak" => tr("峰值性能", "Peak performance"),
        "profileexit" => tr("退出性能方案", "Exit performance profile"),
        "perfdeterminism" => tr("确定性性能", "Deterministic performance"),
        "static" => tr("固定转速", "Fixed speed"),
        "curve" => tr("温度曲线", "Temperature curve"),
        "configurablefancontrol" => tr("可调节风扇", "Adjustable fan control"),
        "dumpablevbios" => tr("可导出 VBIOS", "VBIOS export"),
        "haspmfw" => tr("支持电源管理固件调节", "Power management firmware controls"),
        "autofanthreshold" => tr(
            "支持自动风扇温度阈值",
            "Automatic fan temperature threshold",
        ),
        "graphics" => tr("图形", "Graphics"),
        "compute" => tr("计算", "Compute"),
        "memory" => tr("显存", "VRAM"),
        "encode" => tr("编码", "Encode"),
        "decode" => tr("解码", "Decode"),
        "sleep" => tr("休眠", "Sleep"),
        "hdmi" => "HDMI",
        "dvi" => "DVI",
        "vga" => "VGA",
        "displayport" => "DisplayPort",
        "other" => tr("其他", "Other"),
        "bootupdefault" => tr("启动默认", "Boot default"),
        "3dfullscreen" => tr("全屏 3D", "Fullscreen 3D"),
        "window3d" => tr("窗口 3D", "Windowed 3D"),
        "powersaving" => tr("节能", "Power saving"),
        "video" => tr("视频", "Video"),
        "vr" => tr("虚拟现实", "Virtual reality"),
        "custom" => tr("自定义", "Custom"),
        "data" => tr("数据", "Data"),
        "instruction" => tr("指令", "Instruction"),
        "cpu" => "CPU",
        "gcn" => "GCN",
        "rdna" => "RDNA",
        "amd" => "AMD",
        "intel" => "Intel",
        "nvidia" => "NVIDIA",
        _ => return None,
    })
}

fn sensor_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "edge" => tr("核心边缘", "GPU edge"),
        "junction" => tr("核心热点", "GPU hotspot"),
        "gpu" => tr("GPU 核心", "GPU core"),
        "gpu hotspot" => tr("GPU 热点", "GPU hotspot"),
        "hotspot" => tr("GPU 热点", "GPU hotspot"),
        "mem" => tr("显存", "VRAM"),
        "vram" => tr("显存", "VRAM"),
        "mctrl" => tr("显存控制器", "VRAM controller"),
        "pcie" => "PCIe",
        "pkg" => tr("封装", "Package"),
        "skin" => tr("外壳", "Case"),
        "soc" => "SoC",
        "northbridge" => tr("北桥", "Northbridge"),
        "vrgfx" => tr("核心供电", "GPU voltage regulator"),
        "vrmem" => tr("显存供电", "VRAM voltage regulator"),
        "vrsoc" => tr("SoC 供电", "SoC voltage regulator"),
        "display" => tr("显示引擎", "Display engine"),
        "video" => tr("视频引擎", "Video engine"),
        "host" => tr("主机接口", "Host interface"),
        "sm" => tr("流式多处理器（SM）", "Streaming multiprocessor (SM)"),
        _ => return None,
    })
}

fn throttle_label(key: &str) -> Option<&'static str> {
    Some(match key {
        "SW_POWER_CAP" => tr("软件功率限制", "Software power limit"),
        "SW_THERMAL_SLOWDOWN" => tr("软件温度限制", "Software thermal limit"),
        "HW_SLOWDOWN" => tr("硬件降频", "Hardware slowdown"),
        "HW_THERMAL_SLOWDOWN" => tr("硬件温度限制", "Hardware thermal limit"),
        "HW_POWER_BRAKE_SLOWDOWN" => tr("外部供电限制", "External power limit"),
        "APPLICATIONS_CLOCKS_SETTING" => tr("应用频率设置", "Application clock settings"),
        "SYNC_BOOST" => tr("同步加速", "Sync Boost"),
        "DISPLAY_CLOCK_SETTING" => tr("显示频率设置", "Display clock settings"),
        "pl1" => tr("持续功率限制（PL1）", "Sustained power limit (PL1)"),
        "pl2" => tr("短时功率限制（PL2）", "Short-term power limit (PL2)"),
        "pl4" => tr("瞬时功率限制（PL4）", "Peak power limit (PL4)"),
        "thermal" => tr("温度限制", "Thermal limit"),
        "prochot" => tr("处理器高温", "Processor overheating"),
        "vr_thermalert" => tr("供电模块温度限制", "Voltage regulator thermal limit"),
        _ => return None,
    })
}

fn heuristic(key: &str) -> (&str, &'static str) {
    match key {
        "FPS" => (tr("帧率", "Frame rate"), "fps"),
        "MinFreqType" => (tr("最低频率类型", "Minimum frequency type"), ""),
        "MinActiveFreqType" => (tr("最低活动频率类型", "Minimum active frequency type"), ""),
        "MinActiveFreq" => (tr("最低活动频率", "Minimum active frequency"), "MHz"),
        "BoosterFreqType" => (tr("加速频率类型", "Boost frequency type"), ""),
        "BoosterFreq" => (tr("加速频率", "Boost frequency"), "MHz"),
        "ActiveHystLimit" => (tr("活动滞后阈值", "Active hysteresis limit"), ""),
        "IdleHystLimit" => (tr("空闲滞后阈值", "Idle hysteresis limit"), ""),
        "PD_Data_limit_c" => (tr("PD 控制上限系数", "PD control limit coefficient"), ""),
        "PD_Data_error_coeff" => (tr("PD 控制误差系数", "PD control error coefficient"), ""),
        "PD_Data_error_rate_coeff" => (
            tr("PD 控制误差变化率系数", "PD control error rate coefficient"),
            "",
        ),
        "SCLK_UP_HYST" => (tr("核心升频滞后", "Core clock upshift hysteresis"), ""),
        "SCLK_DOWN_HYST" => (tr("核心降频滞后", "Core clock downshift hysteresis"), ""),
        "SCLK_ACTIVE_LEVEL" => (tr("核心活动档位", "Active core level"), ""),
        "MCLK_UP_HYST" => (tr("显存升频滞后", "VRAM clock upshift hysteresis"), ""),
        "MCLK_DOWN_HYST" => (tr("显存降频滞后", "VRAM clock downshift hysteresis"), ""),
        "MCLK_ACTIVE_LEVEL" => (tr("显存活动档位", "Active VRAM level"), ""),
        "BUSY_SET_POINT" => (tr("目标繁忙程度", "Target utilization"), ""),
        "USE_RLC_BUSY" => (tr("使用 RLC 繁忙状态", "Use RLC busy status"), ""),
        "MIN_ACTIVE_LEVEL" => (tr("最低活动档位", "Minimum active level"), ""),
        _ => (key, ""),
    }
}

fn info(report: &mut Report, data: &Value) {
    let drm = &data["drm_info"];
    fields!(report, tr("驱动功能", "Driver features"), data;
        "flags": "驱动声明的功能", "Reported features" => enums;
    );
    fields!(report, tr("芯片与显存", "GPU and VRAM"), drm;
        "family_name": "芯片系列", "Chip family";
        "family_id": "芯片系列 ID", "Chip family ID";
        "vram_clock_ratio": "显存频率换算系数", "VRAM clock multiplier";
        "vram_max_bw": "最大带宽", "Maximum bandwidth" => gibps;
    );
    fields!(report, tr("CPU 可访问显存", "CPU-accessible VRAM"), &drm["memory_info"];
        "cpu_accessible_total": "总容量", "Total" => bytes;
        "cpu_accessible_used": "已用容量", "Used" => bytes;
    );
    let cache = &drm["cache_info"];
    let heading = tr("GPU 缓存", "GPU cache");
    fields!(report, heading, &cache["Nvidia"]; "l2": "二级缓存", "L2 cache" => bytes);
    report.table(
        heading,
        [
            tr("级别", "Level"),
            tr("类型", "Type"),
            tr("单个容量", "Size per instance"),
            tr("实例数", "Instances"),
            tr("计算单元数", "Compute units"),
        ],
        list(&cache["Amd"]).iter().filter_map(|entry| {
            let [info, count] = list(entry) else {
                return None;
            };
            Some([
                text(&info["level"]),
                enums(&info["types"]),
                bytes(&info["size"]),
                text(count),
                text(&info["cu_count"]),
            ])
        }),
    );
    fields!(report, tr("光栅输出单元（ROP）", "Render output units (ROPs)"), &drm["rop_info"];
        "unit_count": "单元数", "Units";
        "operations_count": "操作数", "Operations";
        "operations_factor": "每个单元的操作数", "Operations per unit";
    );
    report.table(
        tr("AMD 硬件模块", "AMD hardware blocks"),
        [
            tr("模块", "Block"),
            tr("主版本", "Major version"),
            tr("次版本", "Minor version"),
            tr("队列数", "Queues"),
            tr("实例数", "Instances"),
        ],
        list(&drm["amd_ip_info"]).iter().map(|item| {
            named(
                item,
                [
                    "ip_type",
                    "version_major",
                    "version_minor",
                    "queues",
                    "count",
                ],
            )
        }),
    );
    report.extra(
        tr("其他设备信息", "Other device information"),
        data,
        &[
            "driver",
            "vbios_version",
            "flags",
            "drm_info",
            "pci_info",
            "link_info",
            "vulkan_instances",
            "opencl_instances",
        ],
    );
}

fn stats(report: &mut Report, data: &Value) {
    fields!(report, tr("性能模式", "Performance mode"), data;
        "performance_level": "性能级别", "Performance level" => enumeration;
        "active_power_mizer_mode": "当前 PowerMizer 模式", "Current PowerMizer mode" => enumeration;
        "supported_power_mizer_modes": "支持的 PowerMizer 模式", "Supported PowerMizer modes" => enums;
    );
    fields!(report, tr("当前性能状态", "Active performance states"), &data["active_power_states"];
        "core": "核心", "Core" => state_id;
        "memory": "显存", "VRAM" => state_id;
        "pcie": "PCIe", "PCIe" => state_id;
    );
    let clocks = &data["clockspeed"];
    let voltage = &data["voltage"];
    let power = &data["power"];
    fields!(report, tr("工作频率", "Clock speeds"), clocks;
        "target_gpu_clockspeed": "目标核心频率", "Target core clock" => mhz;
    );
    fields!(report, tr("工作电压", "Operating voltage"), voltage;
        "gpu": "核心电压", "Core voltage" => mv;
    );
    fields!(report, tr("功耗", "Power"), power;
        "average": "平均功耗", "Average power" => watts;
        "cap_current": "当前功率上限", "Current power limit" => watts;
        "cap_default": "默认功率上限", "Default power limit" => watts;
        "cap_min": "最低可设功率上限", "Minimum power limit" => watts;
        "cap_max": "最高可设功率上限", "Maximum power limit" => watts;
    );
    let sensors: [(&str, &Value, Format); 3] = [
        (tr("频率传感器", "Clock sensors"), clocks, mhz),
        (tr("电压传感器", "Voltage sensors"), voltage, mv),
        (tr("功耗传感器", "Power sensors"), power, watts),
    ];
    for (heading, source, format) in sensors {
        report.table(
            heading,
            [tr("传感器", "Sensor"), tr("读数", "Reading")],
            objects(&source["sensors"]).map(|(key, value)| [sensor_name(key), format(value)]),
        );
    }
    fields!(report, tr("共享内存", "Shared memory"), &data["vram"];
        "gtt_used": "GTT 内存已用", "GTT memory used" => bytes;
        "gtt_total_usable": "GTT 内存可用容量", "Usable GTT memory" => bytes;
    );
    report.table(
        tr("温度传感器", "Temperature sensors"),
        [
            tr("传感器", "Sensor"),
            tr("当前", "Current"),
            tr("临界值", "Critical"),
            tr("临界滞回值", "Critical hysteresis"),
            tr("主要", "Primary"),
            tr("仅显示", "Display only"),
        ],
        objects(&data["temps"]).map(|(name, reading)| {
            [
                sensor_name(name),
                temp(&reading["current"]),
                temp(&reading["crit"]),
                temp(&reading["crit_hyst"]),
                text(&reading["primary"]),
                text(&reading["display_only"]),
            ]
        }),
    );
    let fan = &data["fan"];
    fans(report, fan);
    let channels = &data["fan_channels"];
    report.table(
        tr("各风扇转速", "Fan speeds"),
        [tr("风扇", "Fan"), tr("当前转速", "Current speed")],
        objects(channels)
            .map(|(label, value)| [label.into(), rpm(value)])
            .chain(list(channels).iter().filter_map(|item| {
                let [label, value] = list(item) else {
                    return None;
                };
                Some([text(label), rpm(value)])
            })),
    );
    fan_firmware(
        report,
        tr("固件风扇控制", "Firmware fan control"),
        &fan["pmfw_info"],
    );
    fan_firmware(
        report,
        tr("NVIDIA 温度控制", "NVIDIA thermal control"),
        &data["nvidia_thermal_info"],
    );
    let throttles = &data["throttle_info"];
    let heading = tr("频率限制", "Clock limits");
    if throttles.as_object().is_some_and(Map::is_empty) {
        report.field_rows(
            heading,
            vec![(
                tr("状态", "Status").into(),
                tr("当前未报告频率限制", "No active clock limits reported").into(),
            )],
        );
    }
    report.grid(
        heading,
        [
            tr("限制原因", "Reason"),
            tr("驱动报告的详细信息", "Driver details"),
        ],
        objects(throttles)
            .map(|(name, reason)| [throttle_label(name).unwrap_or(name).into(), text(reason)]),
        false,
        &[0, 1],
    );
    report.extra(
        tr("其他传感器信息", "Other sensor data"),
        data,
        &[
            "busy_percent",
            "performance_level",
            "active_power_mizer_mode",
            "supported_power_mizer_modes",
            "active_power_states",
            "clockspeed",
            "voltage",
            "power",
            "vram",
            "temps",
            "fan",
            "fan_channels",
            "nvidia_thermal_info",
            "throttle_info",
        ],
    );
}

fn fans(report: &mut Report, fan: &Value) {
    fields!(report, tr("风扇", "Fan"), fan;
        "control_enabled": "自定义控制", "Custom control" => enabled;
        "fan_control_enabled": "自定义控制", "Custom control" => enabled;
        "control_mode": "控制方式", "Control mode" => enumeration;
        "mode": "控制方式", "Control mode" => enumeration;
        "speed_current": "当前转速", "Current speed" => rpm;
        "speed_min": "最低转速", "Minimum speed" => rpm;
        "speed_max": "最高转速", "Maximum speed" => rpm;
        "static_speed": "固定风扇占空比", "Fixed fan duty cycle" => fraction;
        "pwm_current": "当前占空比", "Current duty cycle" => pwm;
        "pwm_min": "最小占空比", "Minimum duty cycle" => pwm;
        "pwm_max": "最大占空比", "Maximum duty cycle" => pwm;
        "temperature_key": "温度传感器", "Temperature sensor" => sensor;
        "temperature_range": "温度范围", "Temperature range" => temp_range;
        "interval_ms": "采样间隔", "Sample interval" => ms;
        "spindown_delay_ms": "降速延迟", "Slowdown delay" => ms;
        "change_threshold": "温度变化阈值", "Temperature change threshold" => temp;
        "auto_threshold": "自动控制温度阈值", "Automatic control threshold" => temp;
    );
    report.table(
        tr("风扇温度曲线", "Fan temperature curve"),
        [
            tr("温度（°C）", "Temperature (°C)"),
            tr("风扇占空比", "Fan duty cycle"),
        ],
        numeric_items(&fan["curve"])
            .into_iter()
            .map(|(key, value)| [key.into(), fraction(value)]),
    );
}

fn fan_firmware(report: &mut Report, heading: &str, data: &Value) {
    let parameters: &[Field] = &[
        ("target_temp", tr("目标温度", "Target temperature"), temp),
        (
            "acoustic_limit",
            tr("噪声限制转速", "Acoustic speed limit"),
            rpm,
        ),
        (
            "acoustic_target",
            tr("噪声目标转速", "Acoustic target speed"),
            rpm,
        ),
        ("minimum_pwm", tr("最低占空比", "Minimum duty cycle"), pct),
        (
            "zero_rpm_temperature",
            tr("停转温度", "Fan stop temperature"),
            temp,
        ),
    ];
    report.grid(
        heading,
        [
            tr("参数", "Parameter"),
            tr("当前", "Current"),
            tr("可调范围", "Allowed range"),
        ],
        parameters.iter().filter_map(|&(key, label, format)| {
            let item = &data[key];
            item.is_object().then(|| {
                [
                    label.into(),
                    format(&item["current"]),
                    range(&item["allowed_range"], format),
                ]
            })
        }),
        false,
        &[0, 2],
    );
    fields!(report, heading, data;
        "target_temp_default": "默认目标温度", "Default target temperature" => temp;
        "zero_rpm_enable": "零转速模式", "Zero RPM mode" => enabled;
    );
}

fn states(report: &mut Report, data: &Value) {
    for (key, title) in [
        ("core", tr("核心性能状态", "Core performance states")),
        ("vram", tr("显存性能状态", "VRAM performance states")),
    ] {
        report.table(
            title,
            [
                tr("状态索引", "State index"),
                tr("已启用", "Enabled"),
                tr("频率（MHz）", "Frequency (MHz)"),
                tr("最低频率（MHz）", "Minimum (MHz)"),
            ],
            list(&data[key]).iter().map(|item| {
                [
                    state_id(&item["id"]),
                    text(&item["enabled"]),
                    text(&item["value"]),
                    text(&item["min_value"]),
                ]
            }),
        );
    }
    report.extra(
        tr("其他性能状态", "Other performance states"),
        data,
        &["core", "vram"],
    );
}

fn clocks(report: &mut Report, data: &Value) {
    fields!(report, tr("频率与电压上限", "Clock and voltage limits"), data;
        "max_sclk": "核心频率上限", "Core clock limit" => mhz;
        "max_mclk": "显存频率上限", "VRAM clock limit" => mhz;
        "max_voltage": "电压上限", "Voltage limit" => mv;
    );
    let table = &data["table"];
    let source = &table["value"];
    match table["type"].as_str() {
        Some("nvidia") => nvidia_clocks(report, source),
        Some("amd") => amd_clocks(report, source),
        Some("intel") => {
            fields!(report, tr("Intel 频率", "Intel clocks"), source;
                "gt_freq": "可配置频率范围", "Adjustable clock range" => mhz_range;
                "rpn_freq": "最低频率（RPn）", "Minimum clock (RPn)" => mhz;
                "rpe_freq": "能效频率（RPe）", "Efficient clock (RPe)" => mhz;
                "rp0_freq": "最高频率（RP0）", "Maximum clock (RP0)" => mhz;
            );
        }
        _ => report.extra(tr("驱动频率表", "Driver clock table"), table, &[]),
    }
    report.extra(
        tr("其他频率参数", "Other clock settings"),
        data,
        &["max_sclk", "max_mclk", "max_voltage", "table"],
    );
}

fn nvidia_clocks(report: &mut Report, data: &Value) {
    fields!(report, tr("NVIDIA 频率范围", "NVIDIA clock ranges"), data;
        "gpu_clock_range": "核心频率范围", "Core clock range" => mhz_range;
        "vram_clock_range": "显存频率范围", "VRAM clock range" => mhz_range;
        "gpu_locked_clocks": "核心锁定范围", "Locked core clock range" => mhz_range;
        "vram_locked_clocks": "显存锁定范围", "Locked VRAM clock range" => mhz_range;
    );
    fields!(report, tr("电压增强", "Voltage boost"), &data["voltage_boost"];
        "current": "当前", "Current" => pct;
        "min": "最小值", "Minimum" => pct;
        "max": "最大值", "Maximum" => pct;
    );
    for (key, heading) in [
        ("gpu_offsets", tr("核心频率偏移", "Core clock offset")),
        ("mem_offsets", tr("显存频率偏移", "VRAM clock offset")),
    ] {
        report.table(
            heading,
            [
                tr("性能状态", "Performance state"),
                tr("当前（MHz）", "Current (MHz)"),
                tr("最小（MHz）", "Min (MHz)"),
                tr("最大（MHz）", "Max (MHz)"),
            ],
            numeric_items(&data[key]).into_iter().map(|(index, item)| {
                let [current, min, max] = named(item, ["current", "min", "max"]);
                [index.into(), current, min, max]
            }),
        );
    }
    report.grid(
        tr(
            "NVIDIA 核心电压频率曲线",
            "NVIDIA core voltage–frequency curve",
        ),
        [
            tr("编号", "Index"),
            tr("当前电压\n(mV)", "Voltage\n(mV)"),
            tr("默认电压\n(mV)", "Default voltage\n(mV)"),
            tr("当前频率\n(MHz)", "Clock\n(MHz)"),
            tr("默认频率\n(MHz)", "Default clock\n(MHz)"),
            tr("频率偏移\n(MHz)", "Offset\n(MHz)"),
        ],
        list(&data["gpu_vf_curve"]).iter().map(|item| {
            named(
                item,
                [
                    "index",
                    "voltage",
                    "base_voltage",
                    "freq",
                    "base_freq",
                    "freq_offset",
                ],
            )
        }),
        false,
        &[0, 1, 2, 3, 4, 5],
    );
}

fn amd_clocks(report: &mut Report, table: &Value) {
    fields!(report, tr("AMD 频率表", "AMD clock table"), table;
        "kind": "架构", "Architecture" => enumeration;
    );
    let data = &table["data"];
    fields!(report, tr("当前设置", "Current settings"), data;
        "current_sclk_range": "核心频率范围", "Core clock range" => mhz_range;
        "current_mclk_range": "显存频率范围", "VRAM clock range" => mhz_range;
        "sclk_offset": "核心频率偏移", "Core clock offset" => mhz;
        "voltage_offset": "电压偏移", "Voltage offset" => mv;
    );
    let ranges = &data["od_range"];
    fields!(report, tr("可调范围", "Allowed range"), ranges;
        "sclk": "核心频率", "Core clock" => mhz_range;
        "mclk": "显存频率", "VRAM clock" => mhz_range;
        "vddc": "核心电压", "Core voltage" => mv_range;
        "sclk_offset": "核心频率偏移", "Core clock offset" => mhz_range;
        "voltage_offset": "电压偏移", "Voltage offset" => mv_range;
    );
    let points: [(&str, &str, Format); 2] = [
        (
            "curve_sclk_points",
            tr("曲线点频率范围", "Frequency range by point"),
            mhz,
        ),
        (
            "curve_voltage_points",
            tr("曲线点电压范围", "Voltage range by point"),
            mv,
        ),
    ];
    for (key, heading, format) in points {
        report.table(
            heading,
            [tr("编号", "Index"), tr("可调范围", "Allowed range")],
            list(&ranges[key])
                .iter()
                .enumerate()
                .map(|(index, value)| [index.to_string(), range(value, format)]),
        );
    }
    for (key, heading) in [
        (
            "vddc_curve",
            tr("核心电压频率曲线", "Core voltage–frequency curve"),
        ),
        ("sclk_levels", tr("核心频率档位", "Core clock levels")),
        ("mclk_levels", tr("显存频率档位", "VRAM clock levels")),
    ] {
        report.table(
            heading,
            [
                tr("编号", "Index"),
                tr("频率（MHz）", "Frequency (MHz)"),
                tr("电压（mV）", "Voltage (mV)"),
            ],
            list(&data[key]).iter().enumerate().map(|(index, item)| {
                [
                    index.to_string(),
                    text(&item["clockspeed"]),
                    text(&item["voltage"]),
                ]
            }),
        );
    }
}

fn config(report: &mut Report, data: &Value) {
    fields!(report, tr("性能与功率设置", "Performance and power settings"), data;
        "power_cap": "功率上限", "Power limit" => watts;
        "performance_level": "性能级别", "Performance level" => enumeration;
        "power_mizer_mode": "PowerMizer 模式", "PowerMizer mode" => enumeration;
        "power_profile_mode_index": "功耗模式编号", "Power mode index";
    );
    fields!(report, tr("频率与电压设置", "Clock and voltage settings"), data;
        "min_core_clock": "最低核心频率", "Minimum core clock" => mhz;
        "max_core_clock": "最高核心频率", "Maximum core clock" => mhz;
        "min_memory_clock": "最低显存频率", "Minimum VRAM clock" => mhz;
        "max_memory_clock": "最高显存频率", "Maximum VRAM clock" => mhz;
        "min_voltage": "最低电压", "Minimum voltage" => mv;
        "max_voltage": "最高电压", "Maximum voltage" => mv;
        "voltage_offset": "电压偏移", "Voltage offset" => mv;
        "voltage_boost": "电压增强", "Voltage boost" => pct;
    );
    let mut fan = data["fan_control_settings"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(enabled) = data.get("fan_control_enabled") {
        fan.insert("fan_control_enabled".into(), enabled.clone());
    }
    fans(report, &Value::Object(fan));
    fields!(report, tr("固件风扇设置", "Firmware fan settings"), &data["pmfw_options"];
        "acoustic_limit": "噪声限制转速", "Acoustic speed limit" => rpm;
        "acoustic_target": "噪声目标转速", "Acoustic target speed" => rpm;
        "minimum_pwm": "最低占空比", "Minimum duty cycle" => pct;
        "target_temperature": "目标温度", "Target temperature" => temp;
        "zero_rpm": "零转速模式", "Zero RPM mode" => enabled;
        "zero_rpm_threshold": "停转温度", "Fan stop temperature" => temp;
    );
    fields!(report, tr("NVIDIA 温度设置", "NVIDIA thermal settings"), &data["nvidia_thermal_options"];
        "target_temperature": "目标温度", "Target temperature" => temp;
    );
    for (key, heading) in [
        ("gpu_clock_offsets", tr("核心频率偏移", "Core clock offset")),
        ("mem_clock_offsets", tr("显存频率偏移", "VRAM clock offset")),
    ] {
        report.table(
            heading,
            [
                tr("性能状态", "Performance state"),
                tr("偏移（MHz）", "Offset (MHz)"),
            ],
            numeric_items(&data[key])
                .into_iter()
                .map(|(index, value)| [index.into(), text(value)]),
        );
    }
    let frequency = tr("频率（MHz）", "Frequency (MHz)");
    for (key, heading, clock, column) in [
        (
            "gpu_vf_curve",
            tr("核心曲线设置", "Core curve settings"),
            "clockspeed",
            frequency,
        ),
        (
            "mem_vf_curve",
            tr("显存曲线设置", "VRAM curve settings"),
            "clockspeed",
            frequency,
        ),
        (
            "nvidia_gpu_vf_curve",
            tr("NVIDIA 核心曲线设置", "NVIDIA core curve settings"),
            "clockspeed_offset",
            tr("频率偏移（MHz）", "Clock offset (MHz)"),
        ),
    ] {
        report.table(
            heading,
            [
                tr("编号", "Index"),
                tr("电压（mV）", "Voltage (mV)"),
                column,
            ],
            numeric_items(&data[key])
                .into_iter()
                .map(|(index, item)| [index.into(), text(&item["voltage"]), text(&item[clock])]),
        );
    }
    report.table(
        tr("性能状态设置", "Performance state settings"),
        [
            tr("部件", "Component"),
            tr("启用的状态索引", "Enabled state indices"),
        ],
        objects(&data["power_states"]).map(|(key, values)| {
            let name = match key {
                "core_clock" => tr("核心", "Core"),
                "memory_clock" => tr("显存", "VRAM"),
                "pcie" => "PCIe",
                _ => key,
            };
            [name.into(), text(values)]
        }),
    );
    report.table(
        tr("自定义功耗参数", "Custom power settings"),
        [
            tr("组件编号", "Component index"),
            tr("参数编号", "Parameter index"),
            tr("值", "Value"),
        ],
        list(&data["custom_power_profile_mode_hueristics"])
            .iter()
            .enumerate()
            .flat_map(|(component, values)| {
                list(values).iter().enumerate().map(move |(index, value)| {
                    [component.to_string(), index.to_string(), text(value)]
                })
            }),
    );
    report.extra(
        tr("其他配置", "Other settings"),
        data,
        &[
            "power_cap",
            "performance_level",
            "power_mizer_mode",
            "power_profile_mode_index",
            "min_core_clock",
            "max_core_clock",
            "min_memory_clock",
            "max_memory_clock",
            "min_voltage",
            "max_voltage",
            "voltage_offset",
            "voltage_boost",
            "fan_control_enabled",
            "fan_control_settings",
            "pmfw_options",
            "nvidia_thermal_options",
            "gpu_clock_offsets",
            "mem_clock_offsets",
            "gpu_vf_curve",
            "mem_vf_curve",
            "nvidia_gpu_vf_curve",
            "power_states",
            "custom_power_profile_mode_hueristics",
        ],
    );
}

fn apis(report: &mut Report, data: &Value) {
    for (index, item) in list(&data["vulkan_instances"]).iter().enumerate() {
        let heading = numbered("Vulkan 设备 {}", "Vulkan device {}", index + 1);
        let mut flat = item.as_object().cloned().unwrap_or_default();
        for key in ["name", "info", "version", "driver_version"] {
            if let Some(value) = item["driver"].get(key) {
                flat.insert(format!("driver_{key}"), value.clone());
            }
        }
        let enabled_layers = |value: &Value| {
            if value.as_array().is_some_and(Vec::is_empty) {
                tr("无", "None").into()
            } else {
                text(value)
            }
        };
        let flat = Value::Object(flat);
        report.fields(
            &heading,
            &flat,
            &[
                ("device_name", tr("设备名称", "Device name"), text),
                ("api_version", tr("API 版本", "API version"), text),
                ("driver_name", tr("驱动名称", "Driver name"), text),
                ("driver_info", tr("驱动说明", "Driver details"), text),
                (
                    "driver_driver_version",
                    tr("驱动版本", "Driver version"),
                    text,
                ),
                (
                    "driver_version",
                    tr("驱动版本编号", "Driver version number"),
                    text,
                ),
                (
                    "enabled_layers",
                    tr("已启用的层", "Enabled layers"),
                    enabled_layers,
                ),
            ],
        );
        for (key, label) in [
            ("features", tr("功能", "Features")),
            ("extensions", tr("扩展", "Extensions")),
        ] {
            let capabilities = &item[key];
            let count = capabilities.as_object().map_or(0, Map::len);
            let table_title = if is_english() {
                format!("{heading} · {label} ({count})")
            } else {
                format!("{heading}的{label}（{count} 项）")
            };
            report.grid(
                table_title,
                [tr("名称", "Name"), tr("支持情况", "Support")],
                objects(capabilities).map(|(key, value)| [key.into(), supported(value)]),
                true,
                &[0],
            );
        }
    }
    for (index, item) in list(&data["opencl_instances"]).iter().enumerate() {
        fields!(report, numbered("OpenCL 设备 {}", "OpenCL device {}", index + 1), item;
            "device_name": "设备名称", "Device name";
            "platform_name": "平台名称", "Platform name";
            "version": "API 版本", "API version";
            "driver_version": "驱动版本", "Driver version";
            "c_version": "OpenCL C 版本", "OpenCL C version";
            "compute_units": "计算单元数", "Compute units";
            "workgroup_size": "最大工作组大小", "Maximum workgroup size";
            "global_memory": "全局内存", "Global memory" => bytes;
            "local_memory": "局部内存", "Local memory" => bytes;
        );
    }
}

fn displays(report: &mut Report, data: &Value) {
    let displays = &data["displays"];
    if displays.as_object().is_some_and(Map::is_empty) {
        report.note(tr("未检测到连接的显示设备。", "No displays connected."));
    }
    for (name, display) in objects(displays) {
        let connector = &display["connector_type"];
        let mut fields = display.as_object().cloned().unwrap_or_default();
        fields.extend(objects(&connector["DisplayPort"]).map(|(k, v)| (k.into(), v.clone())));
        fields.extend(objects(&display["manufacture_date"]).map(|(k, v)| (k.into(), v.clone())));
        if let Some((key, _)) = objects(connector).next() {
            fields.insert("connector_type".into(), key.into());
        }
        if let [width, height] = list(&display["size"]) {
            fields.insert(
                "size".into(),
                format!("{} × {} cm", text(width), text(height)).into(),
            );
        }
        if fields.get("week").and_then(Value::as_u64) == Some(0) {
            fields.shift_remove("week");
        }
        fields!(report, name, &Value::Object(fields);
            "model": "型号", "Model";
            "manufacturer": "制造商", "Manufacturer";
            "product_code": "产品编号", "Product code";
            "connector_type": "连接类型", "Connector type" => enumeration;
            "connector_id": "连接器 ID", "Connector ID";
            "embedded": "内置显示接口", "Embedded display interface";
            "lanes": "通道数", "Lanes";
            "bandwidth": "每通道传输速率", "Data rate per lane" => mbps;
            "size": "物理尺寸", "Physical size";
            "year": "生产年份", "Year of manufacture";
            "week": "生产周次", "Week of manufacture";
        );
    }
}

fn processes(report: &mut Report, data: &Value) {
    let heading = tr("显卡进程", "GPU processes");
    let processes = &data["processes"];
    if !list(processes).is_empty() {
        report.table(
            heading,
            [tr("进程名称", "Process name")],
            list(processes).iter().map(|name| [text(name)]),
        );
        return;
    }
    let mut kinds = list(&data["supported_util_types"]).to_vec();
    let order = ["Graphics", "Compute", "Memory", "Encode", "Decode"];
    kinds.sort_by_key(|kind| {
        order
            .iter()
            .position(|key| Some(*key) == kind.as_str())
            .unwrap_or(order.len())
    });
    if !kinds.is_empty() {
        report.field_rows(
            tr("可读取的进程利用率", "Available process metrics"),
            vec![(
                tr("监测项目", "Metrics").into(),
                enums(&Value::Array(kinds.clone())),
            )],
        );
    }
    if processes.as_object().is_some_and(Map::is_empty)
        || processes.as_array().is_some_and(Vec::is_empty)
    {
        report.note(tr(
            "当前未发现使用此显卡的进程。",
            "No processes are using this GPU.",
        ));
    }
    report.grid(
        heading,
        [
            tr("进程", "Process"),
            tr("显存用量", "VRAM usage"),
            tr("类型", "Type"),
            tr("利用率", "Utilization"),
            tr("启动参数", "Arguments"),
        ],
        numeric_items(processes).into_iter().map(|(pid, process)| {
            let util = &process["util"];
            let mut keys = Vec::new();
            for key in kinds
                .iter()
                .filter_map(Value::as_str)
                .chain(objects(util).map(|(key, _)| key))
            {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            let utilization = if keys.is_empty() {
                MISSING.into()
            } else {
                keys.into_iter()
                    .map(|key| {
                        let name = enum_label(&key.to_lowercase()).unwrap_or(key);
                        format!("{name} {}", pct(&util[key]))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            [
                format!("{}\nPID {pid}", text(&process["name"])),
                bytes(&process["memory_used"]),
                enums(&process["types"]),
                utilization,
                text(&process["args"]),
            ]
        }),
        false,
        &[0, 4],
    );
}

fn modes(report: &mut Report, data: &Value) {
    let modes = numeric_items(&data["modes"]);
    let active = &data["active"];
    fields!(report, tr("功耗模式", "Power mode"), data; "active": "当前模式编号", "Active mode index");
    report.grid(
        tr("可用功耗模式", "Available power modes"),
        [
            tr("编号", "Index"),
            tr("名称", "Name"),
            tr("当前使用", "Active"),
        ],
        modes.iter().map(|&(index, item)| {
            let is_active = if active.is_null() {
                Value::Null
            } else {
                Value::Bool(text(active) == index)
            };
            [index.into(), enumeration(&item["name"]), text(&is_active)]
        }),
        false,
        &[1],
    );

    let names = list(&data["value_names"]);
    let mut rows = Vec::new();
    for (index, item) in modes {
        let mode = format!("{index} · {}", enumeration(&item["name"]));
        for (number, component) in list(&item["components"]).iter().enumerate() {
            let clock = match component["clock_type"].as_str() {
                Some("GFXCLK") => tr("核心时钟", "Core clock").into(),
                Some("SOCCLK") => tr("SoC 时钟", "SoC clock").into(),
                Some("MEMCLK" | "MEMLK") => tr("显存时钟", "VRAM clock").into(),
                Some("FCLK") => tr("互连时钟", "Fabric clock").into(),
                Some(name) if !name.is_empty() => name.into(),
                _ => numbered("组件 {}", "Component {}", number + 1),
            };
            for (column, value) in list(&component["values"]).iter().enumerate() {
                let name = names
                    .get(column)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| numbered("参数 {}", "Parameter {}", column + 1));
                let (prefix, key) = if let Some(key) = name.strip_prefix("Gfx_") {
                    (Some(tr("核心", "Core")), key)
                } else if let Some(key) = name.strip_prefix("Fclk_") {
                    (Some(tr("互连", "Fabric")), key)
                } else {
                    (None, name.as_str())
                };
                let (label, suffix) = heuristic(key);
                let label =
                    prefix.map_or_else(|| label.to_owned(), |prefix| format!("{prefix} · {label}"));
                rows.push([mode.clone(), clock.clone(), label, unit(value, suffix, 1.0)]);
            }
        }
    }
    report.grid(
        tr("各模式的参数", "Power mode parameters"),
        [
            tr("功耗模式", "Power mode"),
            tr("组件", "Component"),
            tr("参数", "Parameter"),
            tr("值", "Value"),
        ],
        rows,
        false,
        &[0, 2],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grid_columns(result: &[Section]) -> Vec<usize> {
        result
            .iter()
            .filter_map(|section| match section {
                Section::Grid(grid) => {
                    assert!(grid.rows.iter().all(|row| row.len() == grid.headers.len()));
                    Some(grid.headers.len())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn device_details_columns_follow_each_driver_category_order() {
        let nvidia = json!({"max_sclk": 2500, "table": {"type": "nvidia", "value": {
            "gpu_offsets": {"10":{"current":0},"2":{"current":15}}, "mem_offsets":{"0":{"max":150}},
            "gpu_vf_curve":[{"index":0,"voltage":700,"base_voltage":690,"freq":1700,"base_freq":1650,"freq_offset":50}]
        }}, "future_value": 42});
        let nvidia = sections("device_clocks_info", &nvidia);
        assert_eq!(grid_columns(&nvidia), [4, 4, 6, 2]);
        let Section::Grid(offsets) = &nvidia[1] else {
            panic!("Expected core clock offsets")
        };
        assert_eq!(offsets.rows[0], ["2", "15", MISSING, MISSING]);
        let Section::Grid(curve) = &nvidia[3] else {
            panic!("Expected NVIDIA frequency curve")
        };
        assert_eq!(curve.rows[0], ["0", "700", "690", "1700", "1650", "50"]);

        let amd = json!({"table":{"type":"amd","value":{"kind":"Rdna","data":{
            "od_range":{"curve_sclk_points":[[800,900]],"curve_voltage_points":[{"min":600,"max":680}]},
            "vddc_curve":[{"clockspeed":810,"voltage":620}],
            "sclk_levels":[{"clockspeed":840,"voltage":640}],"mclk_levels":[{"clockspeed":900,"voltage":640}]
        }}}});
        assert_eq!(
            grid_columns(&sections("device_clocks_info", &amd)),
            [2, 2, 3, 3, 3]
        );
        let intel = json!({"table":{"type":"intel","value":{"gt_freq":[450,1250],"rpn_freq":450,"rpe_freq":700,"rp0_freq":1250}}});
        let intel = sections("device_clocks_info", &intel);
        let [Section::Fields(_, clocks)] = intel.as_slice() else {
            panic!("Expected Intel clock settings")
        };
        assert_eq!(clocks.len(), 4);
        assert_eq!(
            clocks[0].1,
            format!("450 MHz{}1250 MHz", tr(" ～ ", " to "))
        );

        let info = json!({"flags":["ConfigurableFanControl"],"drm_info":{
            "cache_info":{"Amd":[[{"level":2,"types":["Data"],"size":1024,"cu_count":8}, 2]]},
            "rop_info":{"unit_count":4},"amd_ip_info":[{"ip_type":"GFX","version_major":11,"version_minor":0,"queues":2,"count":1}]
        },"future_value":42});
        assert_eq!(grid_columns(&sections("device_info", &info)), [5, 5, 2]);

        let stats = json!({
            "clockspeed":{"sensors":{"gpu":1550}},"voltage":{"sensors":{"gpu":1000}},"power":{"sensors":{"gpu":45}},
            "temps":{"edge":{"current":0,"crit":95,"crit_hyst":88,"primary":true,"display_only":false}},
            "fan":{"curve":{"40":0.3},"pmfw_info":{"target_temp":{"current":70,"allowed_range":[50,80]}}},
            "fan_channels":{"fan1":1200},"nvidia_thermal_info":{"zero_rpm_temperature":{"current":55}},
            "throttle_info":{"SW_POWER_CAP":["power"]}, "future_value":0
        });
        let stats = sections("device_stats", &stats);
        assert_eq!(grid_columns(&stats), [2, 2, 2, 6, 2, 2, 3, 3, 2, 2]);
        let temperatures = stats
            .iter()
            .find_map(|section| match section {
                Section::Grid(grid) if grid.headers.len() == 6 => Some(grid),
                _ => None,
            })
            .unwrap();
        assert_eq!(&temperatures.rows[0][1..4], ["0 °C", "95 °C", "88 °C"]);
        assert_eq!(temperatures.rows[0][5], tr("否", "No"));

        let states = json!({"core":[{"id":{"Index":2},"enabled":false,"value":1500}],"vram":[{"id":0}], "pcie":[1]});
        let states = sections("get_power_states", &states);
        assert_eq!(grid_columns(&states), [4, 4, 2]);
        let Section::Grid(core) = &states[0] else {
            panic!("Expected core power states")
        };
        assert_eq!(core.rows[0][3], MISSING);

        let config = json!({
            "fan_control_settings":{"curve":{"40":0.25}},"gpu_clock_offsets":{"1":80},"mem_clock_offsets":{"1":85},
            "gpu_vf_curve":{"0":{"clockspeed":1760}},"mem_vf_curve":{"0":{"clockspeed":2500}},
            "nvidia_gpu_vf_curve":{"0":{"voltage":800,"clockspeed_offset":10}},
            "power_states":{"core_clock":[0,1]},"custom_power_profile_mode_hueristics":[[5,6]], "new_field":0
        });
        assert_eq!(
            grid_columns(&sections("get_gpu_config", &config)),
            [2, 2, 2, 3, 3, 3, 2, 3, 2]
        );

        let api = json!({"vulkan_instances":[{"device_name":"GPU","features":{"shaderFloat64":true},
            "extensions":{"VK_KHR_shader_float16_int8":false},"driver":{"name":"Test","driver_version":"v1"}}],
            "opencl_instances":[{"device_name":"GPU","global_memory":1048576}]});
        let api = sections("device_api_info", &api);
        assert_eq!(grid_columns(&api), [2, 2]);
        assert!(
            api.iter()
                .filter_map(|section| match section {
                    Section::Grid(grid) => Some(grid.search),
                    _ => None,
                })
                .all(|search| search)
        );
        assert!(matches!(&api[3], Section::Fields(_, rows) if rows.last().unwrap().1 == "1 MiB"));

        let displays = json!({"displays":{"DP-1":{"model":"Panel","connector_type":{"DisplayPort":{"embedded":true,"lanes":4,"bandwidth":8100}},
            "size":[31,17],"manufacture_date":{"week":0,"year":2024}}}});
        let displays = sections("displays_info", &displays);
        let [Section::Fields(title, rows)] = displays.as_slice() else {
            panic!("Expected display settings")
        };
        assert_eq!(title, "DP-1");
        assert_eq!(
            rows.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>(),
            [
                "Panel",
                "DisplayPort",
                tr("是", "Yes"),
                "4",
                "8100 Mb/s",
                "31 × 17 cm",
                "2024"
            ]
        );

        let processes = json!({"supported_util_types":["Decode","Graphics"],"processes":{
            "31":{"name":"viewer","memory_used":1024,"types":["Graphics"],"util":{"Graphics":1,"Decode":0},"args":["--test"]}
        }});
        let processes = sections("process_list", &processes);
        assert_eq!(grid_columns(&processes), [5]);
        let Section::Grid(processes) = &processes[1] else {
            panic!("Expected process table")
        };
        assert_eq!(&processes.rows[0][0..2], ["viewer\nPID 31", "1 KiB"]);
        assert_eq!(processes.rows[0][4], "--test");
        assert_eq!(
            grid_columns(&sections("process_list", &json!({"processes":["viewer"]}))),
            [1]
        );

        let modes = json!({"active":0,"modes":{"0":{"name":"BOOTUP_DEFAULT",
            "components":[{"clock_type":"GFXCLK","values":[1250,4]}]}},"value_names":["Gfx_MinActiveFreq","test"]});
        let modes = sections("device_power_profile_modes", &modes);
        assert_eq!(grid_columns(&modes), [3, 4]);
        let Section::Grid(values) = &modes[2] else {
            panic!("Expected power mode parameters")
        };
        assert_eq!(values.rows[0][3], "1250 MHz");
        assert_eq!(values.rows[1][3], "4");
    }
}
