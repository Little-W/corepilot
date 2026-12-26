// SPDX-License-Identifier: GPL-3.0-only

use corepilot_client::i18n::{is_english, tr};
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) type Rows = Vec<(String, String)>;

#[derive(Default, PartialEq)]
pub(super) struct Page {
    pub title: String,
    pub subtitle: String,
    pub metrics: Rows,
    pub sections: Vec<(String, Rows)>,
}

impl Page {
    pub fn new(title: impl Into<String>, subtitle: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            ..Self::default()
        }
    }

    pub fn add(&mut self, title: impl Into<String>, mut rows: Rows) {
        rows.retain(|(_, value)| !value.is_empty());
        if !rows.is_empty() {
            self.sections.push((title.into(), rows));
        }
    }

    pub fn text(&self) -> String {
        let mut lines = vec![self.title.clone()];
        if !self.subtitle.is_empty() {
            lines.push(self.subtitle.clone());
        }
        for (title, rows) in std::iter::once(("", &self.metrics)).chain(
            self.sections
                .iter()
                .map(|(title, rows)| (title.as_str(), rows)),
        ) {
            if !title.is_empty() {
                lines.extend([String::new(), title.to_owned()]);
            }
            lines.extend(
                rows.iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(key, value)| {
                        format!(
                            "{}\t{}",
                            key.replace(['\t', '\n', '\r'], " "),
                            value.replace(['\t', '\n', '\r'], " ")
                        )
                    }),
            );
        }
        lines.join("\n")
    }
}

macro_rules! rows {
    ($( ($($label:literal),+) => $value:expr ),* $(,)?) => {
        vec![$((rows!(@label $($label),+).to_string(), String::from($value))),*]
    };
    (@label $label:literal) => { $label };
    (@label $zh:literal, $en:literal) => { tr($zh, $en) };
}

pub(super) fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

pub(super) fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn fallback<'a>(first: &'a Value, next: &'a Value) -> &'a Value {
    if first.is_null() || first.as_str() == Some("") {
        next
    } else {
        first
    }
}

fn title<'a>(v: &'a Value, default: &'a str) -> &'a str {
    v.as_str().filter(|s| !s.is_empty()).unwrap_or(default)
}

fn join<const N: usize>(parts: [String; N]) -> String {
    parts
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ")
}

fn unit(v: &Value, suffix: &str, digits: usize) -> String {
    v.as_f64()
        .map(|v| format!("{v:.digits$}{suffix}"))
        .unwrap_or_default()
}

fn hex(v: &Value) -> String {
    v.as_u64()
        .map(|v| format!("{v} (0x{v:X})"))
        .unwrap_or_default()
}

pub(super) fn size(v: &Value) -> String {
    let Some(v) = v.as_f64() else {
        return String::new();
    };
    for (divisor, name) in [
        (1024_f64.powi(5), "PiB"),
        (1024_f64.powi(4), "TiB"),
        (1024_f64.powi(3), "GiB"),
        (1024_f64.powi(2), "MiB"),
        (1024.0, "KiB"),
    ] {
        if v >= divisor {
            let amount = v / divisor;
            let text = format!("{amount:.2}");
            return format!(
                "{} {name}",
                text.trim_end_matches('0').trim_end_matches('.')
            );
        }
    }
    format!("{v:.0} B")
}

fn mib(v: &Value) -> String {
    v.as_f64()
        .map(|v| size(&Value::from(v * 1048576.0)))
        .unwrap_or_default()
}

fn mhz(v: &Value) -> String {
    unit(v, " MHz", 0)
}
fn mts(v: &Value) -> String {
    unit(v, " MT/s", 0)
}

fn yes(v: &Value) -> &str {
    match v.as_bool() {
        Some(true) => tr("已启用", "Enabled"),
        Some(false) => tr("已关闭", "Disabled"),
        None => "",
    }
}

fn ids(v: &Value) -> String {
    let unique = array(v)
        .iter()
        .filter_map(Value::as_u64)
        .collect::<BTreeSet<_>>();
    let mut numbers = unique.into_iter().peekable();
    let mut ranges = Vec::new();
    while let Some(start) = numbers.next() {
        let mut end = start;
        while numbers
            .peek()
            .is_some_and(|next| end.checked_add(1) == Some(*next))
        {
            end = numbers.next().unwrap_or(end);
        }
        ranges.push(if start == end {
            start.to_string()
        } else {
            format!("{start}–{end}")
        });
    }
    ranges.join(", ")
}

fn count(v: &Value, zh: &str, singular: &str, plural: &str) -> String {
    v.as_u64()
        .map(|n| format!("{n}{}", tr(zh, if n == 1 { singular } else { plural })))
        .unwrap_or_default()
}

fn describe(v: &Value) -> String {
    if let Some(items) = v.as_array() {
        return items
            .iter()
            .map(describe)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(tr("、", ", "));
    }
    let s = string(v);
    let (zh, en) = match s {
        "active" => ("已唤醒", "Active"),
        "suspended" => ("休眠", "Suspended"),
        "suspending" => ("正在休眠", "Suspending"),
        "resuming" => ("正在唤醒", "Resuming"),
        "unknown" => ("状态未知", "Unknown"),
        "unsupported" => ("运行时电源管理未启用", "Runtime power management disabled"),
        "error" => ("运行时电源管理异常", "Runtime power management error"),
        "Desktop" => ("台式机", s),
        "Notebook" | "Laptop" => ("笔记本电脑", s),
        "Portable" => ("便携式电脑", s),
        "Low-profile desktop" => ("小型台式机", s),
        "Tower" => ("塔式机箱", s),
        "Mini tower" => ("小型塔式机箱", s),
        "All-in-one" => ("一体机", s),
        "Tablet" => ("平板电脑", s),
        "Server" => ("服务器", s),
        "Other" => ("其他", s),
        "Motherboard"
        | "System Board"
        | "System Board Or Motherboard"
        | "System board or motherboard" => ("主板", s),
        "System Memory" | "System memory" => ("系统内存", s),
        "None" => ("无", s),
        "Synchronous" => ("同步", s),
        "Volatile memory" => ("易失性内存", s),
        "Single-bit ECC" => ("单比特 ECC", s),
        "Multi-bit ECC" => ("多比特 ECC", s),
        "Enabled" => ("已启用", s),
        "Empty" => ("空置", s),
        "Idle" => ("空闲", s),
        "Disabled by firmware" => ("固件已禁用", s),
        "Disabled by user" => ("用户已禁用", s),
        "WriteBack" => ("写回", "Write-back"),
        "WriteThrough" => ("直写", "Write-through"),
        "ReadWriteAllocate" => ("读写分配", "Read and write allocate"),
        "ReadAllocate" => ("读分配", "Read allocate"),
        "WriteAllocate" => ("写分配", "Write allocate"),
        "wayland" => ("Wayland", "Wayland"),
        "x11" => ("X11", "X11"),
        "tty" => ("文本终端", "Text console"),
        _ => (s, s),
    };
    tr(zh, en).into()
}

pub(super) fn processor(cpu: &Value, group: &Value, sample: &Value, thread: Option<u64>) -> Page {
    let arch = fallback(&group["arch"], &cpu["arch"]);
    let name = title(
        &group["model"],
        title(&sample["model"], tr("处理器", "CPU")),
    );
    let chip = name.replace("(R)", "").replace("(TM)", "");
    let chip = chip
        .split(" @ ")
        .next()
        .unwrap_or(name)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let topology = array(&cpu["topology"])
        .iter()
        .find(|t| t["cpu"].as_u64() == thread)
        .unwrap_or(&Value::Null);
    let live = match thread {
        Some(id) => array(&sample["threads"])
            .iter()
            .find(|t| t["id"].as_u64() == Some(id))
            .unwrap_or(&Value::Null),
        None => sample,
    };
    let purpose = match string(fallback(&group["core_type"], &group["purpose"])) {
        "P" | "performance" | "Performance" => tr("性能核心", "Performance cores"),
        "E" | "efficiency" | "Efficiency" => tr("能效核心", "Efficiency cores"),
        "LP" | "low-power efficiency" => tr("低功耗能效核心", "Low-power efficiency cores"),
        "general" => "",
        other => other,
    };
    let mut page = Page::new(
        chip,
        join([
            purpose.into(),
            value(arch),
            count(&cpu["cores"], " 核心", " core", " cores"),
            count(&cpu["threads"], " 线程", " thread", " threads"),
        ]),
    );
    let precise = sample["precise"] == true;
    let frequency = if precise {
        tr("忙碌频率", "Active frequency")
    } else {
        tr("估算频率", "Estimated frequency")
    };
    page.metrics = rows![
        ("负载", "Load") => unit(&live["load"], "%", 1),
        ("温度", "Temperature") => unit(&live["temp"], " °C", 0),
        ("请求电压", "Requested voltage") => unit(&live["vid"], " V", 3),
    ];
    page.metrics
        .insert(0, (frequency.into(), mhz(&live["mhz"])));

    if let Some(thread) = thread {
        let position = |key, zh, en| {
            topology[key]
                .as_u64()
                .map(|id| {
                    if is_english() {
                        format!("{en} {id}")
                    } else {
                        format!("{id} 号{zh}")
                    }
                })
                .unwrap_or_default()
        };
        page.add(format!("{} {thread}", tr("逻辑处理器", "Logical CPU")), rows![
            ("物理位置", "Location") => join([position("package", "封装", "Package"), position("core", "核心", "Core")]),
            ("同一核心的线程", "Threads on this core") => ids(&topology["siblings"]),
            ("NUMA 节点", "NUMA node") => value(&topology["node"]),
            ("芯粒", "Die") => value(&topology["die"]),
            ("集群", "Cluster") => value(&topology["cluster"]),
            ("C0 驻留时间占比", "C0 residency") => unit(&live["c0"], "%", 1),
            ("温度余量", "Thermal headroom") => unit(&live["dts"], " °C", 0),
        ]);
    }
    let process = match string(&group["process"]) {
        "10SF" => "10 nm SuperFin".into(),
        "" => unit(&group["process_nm"], " nm", 0),
        s if s.bytes().all(|b| b.is_ascii_digit()) => format!("{s} nm"),
        s => s.into(),
    };
    page.add(tr("处理器规格", "CPU specifications"), rows![
        ("厂商", "Vendor") => join([value(&group["vendor"]), if group["vendor"] != group["vendor_id"] { value(&group["vendor_id"]) } else { String::new() }]),
        ("完整型号", "Full model name") => value(&group["model"]),
        ("微架构代号", "Microarchitecture") => value(&group["codename"]),
        ("制造工艺", "Process") => process,
        ("封装规格", "Package") => value(&group["package_type"]),
        ("指令集架构", "Instruction set architecture") => join([value(arch), value(&group["isa"])]),
        ("基础频率", "Base frequency") => mhz(&group["base_mhz"]),
        ("硬件频率范围", "Hardware frequency range") => range(&group["min_mhz"], &group["max_mhz"]),
    ]);
    page.add(
        tr("实时参数", "Live readings"),
        rows![
            ("基准时钟（估算）", "Estimated base clock") => unit(&sample["bclk"], " MHz", 2),
            ("当前倍频", "Current multiplier") => unit(&live["multiplier"], " ×", 2),
            ("封装功耗", "Package power") => unit(&sample["watts"], " W", 2),
            ("最高结温", "Maximum junction temperature") => unit(&sample["tjmax"], " °C", 0),
        ],
    );
    let family = &group["family"];
    let model = &group["model_id"];
    let base = match (family.as_u64(), model.as_u64()) {
        (Some(family), Some(model))
            if matches!(string(arch), "x86_64" | "amd64" | "i686" | "i386") =>
        {
            format!("0x{:X} · 0x{:X}", family.min(15), model & 15)
        }
        _ => String::new(),
    };
    let address = value(&group["address_sizes"]);
    let address = if is_english() {
        address
    } else {
        address
            .replace(" bits physical", " 位物理地址")
            .replace(" bits virtual", " 位虚拟地址")
            .replace(", ", "，")
    };
    page.add(tr("处理器标识", "CPU identification"), rows![
        ("家族", "Family") => hex(family),
        ("型号编号", "Model ID") => hex(model),
        ("基础家族与型号", "Base family and model") => base,
        ("步进", "Stepping") => value(&group["stepping"]),
        ("版本", "Revision") => value(&group["revision"]),
        ("变体", "Variant") => value(&group["variant"]),
        ("ARM 架构", "ARM architecture") => value(&group["arm_arch"]),
        ("微码", "Microcode") => title(&group["microcode"], &array(&group["microcodes"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
        ("地址宽度", "Address width") => address,
    ]);
    let online = cpu["online"]
        .as_array()
        .map(|a| Value::from(a.len()))
        .unwrap_or(Value::Null);
    page.add(tr("处理器拓扑", "CPU topology"), rows![
        ("物理封装数", "Physical packages") => value(&cpu["packages"]),
        ("物理核心", "Physical cores") => join([unit(&cpu["cores"], tr(" 个", ""), 0), unit(&cpu["online_cores"], tr(" 个在线", " online"), 0)]),
        ("逻辑处理器", "Logical CPUs") => join([unit(&cpu["threads"], tr(" 个", ""), 0), unit(&online, tr(" 个在线", " online"), 0)]),
        ("当前分组", "Current group") => if array(&cpu["groups"]).len() > 1 { join([
            count(&group["cores"], " 核心", " core", " cores"),
            count(&group["threads"], " 线程", " thread", " threads"),
        ]) } else { String::new() },
        ("在线编号", "Online CPU IDs") => ids(&group["online"]),
        ("离线编号", "Offline CPU IDs") => ids(&cpu["offline"]),
    ]);
    let format_flags = |flags: &Value| {
        array(flags)
            .iter()
            .filter_map(Value::as_str)
            .map(|flag| match flag {
                "pni" => "SSE3".into(),
                "sse4_1" => "SSE4.1".into(),
                "sse4_2" => "SSE4.2".into(),
                "vmx" => "VT-x".into(),
                "svm" => "AMD-V".into(),
                "lm" => "x86-64".into(),
                _ => flag.to_ascii_uppercase(),
            })
            .collect::<Vec<_>>()
            .join("  ·  ")
    };
    let mut flags = Vec::new();
    if let Some(categories) = group["instructions"].as_object().filter(|v| !v.is_empty()) {
        let mut categories = categories.iter().collect::<Vec<_>>();
        categories.sort_by_key(|&(_, items)| items.get(0).and_then(Value::as_str));
        for (name, items) in categories {
            let english = match name.as_str() {
                "加密与校验" => "Cryptography and checksums",
                "虚拟化" => "Virtualization",
                "整数与位操作" => "Integer and bit operations",
                "安全" => "Security",
                "内存与缓存" => "Memory and cache",
                "其他" => "Other",
                "指令集" => "Instruction set",
                _ => name,
            };
            flags.push((tr(name, english).into(), format_flags(items)));
        }
    } else {
        flags.push((
            tr("指令集", "Instruction set").into(),
            format_flags(&group["flags"]),
        ));
    }
    if let Some(extras) = group["extra_flags"].as_object() {
        for (cpu, value) in extras {
            let label = if is_english() {
                format!("Unique to CPU {cpu}")
            } else {
                format!("CPU {cpu} 独有项")
            };
            flags.push((label, format_flags(value)));
        }
    }
    page.add(tr("指令集与功能", "Instruction sets and features"), flags);
    page
}

fn range(min: &Value, max: &Value) -> String {
    match (min.as_f64(), max.as_f64()) {
        (Some(min), Some(max)) => format!("{min} – {max} MHz"),
        _ => String::new(),
    }
}

pub(super) fn caches(cpu: &Value) -> Page {
    let entries = array(&cpu["caches"]);
    let mut page = Page::new(
        tr("处理器缓存", "CPU cache"),
        if entries.is_empty() {
            tr(
                "内核未报告缓存拓扑。",
                "The kernel did not report the cache layout.",
            )
        } else {
            tr(
                "每个物理缓存实例只计算一次。",
                "Each physical cache is counted once.",
            )
        },
    );
    for cache in entries {
        let kind = match string(&cache["type"]) {
            "Data" => tr("数据", "data"),
            "Instruction" => tr("指令", "instruction"),
            "Unified" => tr("统一", "unified"),
            other => other,
        };
        let name = format!("L{} {kind}", value(&cache["level"]));
        if page.metrics.len() < 4 {
            page.metrics
                .push((name.trim_end().into(), size(&cache["total_bytes"])));
        }
        let mut fields = rows![
            ("单组容量", "Size per cache") => size(&cache["size_bytes"]),
            ("实例数", "Instances") => value(&cache["instances"]),
            ("合计容量", "Total size") => size(&cache["total_bytes"]),
            ("组相联度", "Associativity") => unit(&cache["ways"], tr(" 路", "-way"), 0),
            ("缓存行", "Cache line size") => size(&cache["line_bytes"]),
            ("组数", "Sets") => value(&cache["sets"]),
            ("写入策略", "Write policy") => describe(&cache["write_policy"]),
            ("分配策略", "Allocation policy") => describe(&cache["allocation_policy"]),
        ];
        let sharing_label = if cache["sharing_complete"] == false {
            tr("已知共享线程", "Known sharing threads")
        } else {
            tr("共享线程", "Shared by threads")
        };
        fields.push((
            sharing_label.into(),
            array(&cache["shared_cpus"])
                .iter()
                .map(ids)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("  /  "),
        ));
        page.add(format!("{name}{}", tr("缓存", " cache")), fields);
    }
    page
}

pub(super) fn board(data: &Value, system: &Value) -> Page {
    let device = &data["system"];
    let board = &data["board"];
    let bios = &data["bios"];
    let mut page = Page::new(
        title(
            &device["product"],
            title(&board["name"], tr("主板与固件", "Motherboard and firmware")),
        ),
        join([
            value(&device["vendor"]),
            value(&device["family"]),
            describe(&data["chassis"]["type"]),
        ]),
    );
    page.add(
        tr("整机与主板", "System and motherboard"),
        rows![
            ("产品版本", "Product version") => value(&device["version"]),
            ("兼容设备", "Compatible devices") => describe(&device["compatible"]),
            ("主板制造商", "Board manufacturer") => value(&board["vendor"]),
            ("主板型号", "Board model") => value(&board["name"]),
            ("硬件版本", "Hardware version") => value(&board["version"]),
            ("主板类型", "Board type") => describe(&board["type"]),
        ],
    );
    page.add(tr("BIOS 与启动", "BIOS and boot"), rows![
        ("固件厂商", "Firmware vendor") => value(&bios["vendor"]),
        ("BIOS 版本", "BIOS version") => value(&bios["version"]),
        ("发布日期", "Release date") => value(&bios["date"]),
        ("固件修订版", "Firmware revision") => value(&bios["release"]),
        ("嵌入式控制器", "Embedded controller") => value(&bios["ec_release"]),
        ("ROM 容量", "ROM size") => mib(&bios["rom_mib"]),
        ("SMBIOS 版本", "SMBIOS version") => value(&bios["smbios"]),
        ("启动方式", "Boot mode") => if bios["uefi"] == true { "UEFI" } else { string(&system["boot"]) },
        ("安全启动", "Secure Boot") => yes(&bios["secure_boot"]),
    ]);
    for chip in array(&data["chipsets"]) {
        let role = match string(&chip["role"]) {
            "host_bridge" => tr("主桥", "Host bridge"),
            "smbus" => tr("系统管理总线", "System management bus"),
            _ => tr("芯片组", "Chipset"),
        };
        let pci = [string(&chip["vendor_id"]), string(&chip["device_id"])]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(":");
        page.add(
            role,
            rows![
                ("厂商", "Vendor") => value(&chip["vendor"]),
                ("型号", "Model") => value(&chip["model"]),
                ("PCI 标识", "PCI ID") => pci,
                ("修订版", "Revision") => value(&chip["revision"]),
            ],
        );
    }
    for cpu in array(&data["processors"]) {
        page.add(
            join([tr("处理器插槽", "CPU socket").into(), value(&cpu["socket"])]),
            rows![
                ("状态", "Status") => describe(&cpu["status"]),
                ("接口类型", "Socket type") => describe(&cpu["upgrade"]),
                ("型号", "Model") => value(&cpu["version"]),
                ("固件报告频率", "Frequency reported by firmware") => mhz(&cpu["current_mhz"]),
                ("固件最高频率", "Maximum frequency reported by firmware") => mhz(&cpu["max_mhz"]),
                ("外部时钟", "External clock") => mhz(&cpu["external_mhz"]),
                ("启用核心数", "Enabled cores") => value(&cpu["enabled_cores"]),
                ("线程数", "Threads") => value(&cpu["threads"]),
            ],
        );
    }
    if page.sections.is_empty() {
        page.subtitle = tr(
            "系统未提供可读取的主板信息。",
            "No motherboard information available.",
        )
        .into();
    }
    page
}

pub(super) fn modules(board: &Value) -> &[Value] {
    array(fallback(&board["modules"], &board["memory_modules"]))
}

fn present(module: &Value) -> Option<bool> {
    module["present"].as_bool().or_else(|| {
        fallback(&module["mib"], &module["size_mib"])
            .as_u64()
            .map(|mib| mib != 0)
    })
}

fn module_size(module: &Value) -> Option<u64> {
    fallback(&module["mib"], &module["size_mib"]).as_u64()
}

fn timing_rows(board: &Value, module: &Value) -> Rows {
    let channels = array(&board["memory_timing"]["channels"]);
    let unavailable = || {
        rows![
            ("读取状态", "Status") => tr("当前无法读取", "Currently unavailable"),
        ]
    };
    if channels.is_empty() {
        return unavailable();
    }
    let slot = string(fallback(&module["slot"], &module["locator"]));
    let controller = module["controller"].as_u64();
    let channel = module["channel"].as_u64();
    let labeled = channels.iter().any(|c| c["slot"].is_string());
    let mut shared = false;
    let timing = if controller.is_some() || channel.is_some() || labeled {
        let mut matching = channels.iter().filter(|c| {
            controller.is_none_or(|id| c["controller"] == id)
                && channel.is_none_or(|id| c["channel"] == id)
                && (!labeled || (!slot.is_empty() && c["slot"] == slot))
        });
        match (matching.next(), matching.next()) {
            (Some(c), None) => c,
            _ => return unavailable(),
        }
    } else {
        // SMBIOS bank numbers can repeat across controllers. The order of
        // SMBIOS records does not identify the channel of a DIMM.
        let sizes = modules(board)
            .iter()
            .filter(|m| present(m) != Some(false))
            .map(module_size)
            .collect::<Option<Vec<_>>>();
        let capacities = channels
            .iter()
            .map(|c| c["capacity_mib"].as_u64())
            .collect::<Option<Vec<_>>>();
        let (Some(mut sizes), Some(mut capacities)) = (sizes, capacities) else {
            return unavailable();
        };
        sizes.sort_unstable();
        capacities.sort_unstable();
        let mut matches = channels
            .iter()
            .filter(|c| c["capacity_mib"].as_u64() == module_size(module));
        let unique = matches
            .next()
            .filter(|_| sizes == capacities && matches.next().is_none());
        if let Some(c) = unique {
            c
        } else if sizes
            .iter()
            .copied()
            .try_fold(0u64, u64::checked_add)
            .is_some_and(|n| {
                n > 0 && Some(n) == capacities.iter().copied().try_fold(0u64, u64::checked_add)
            })
            && channels.iter().all(|c| {
                ["tcl", "trcd", "trp", "tras", "tcwl"]
                    .iter()
                    .all(|&k| c[k] == channels[0][k])
            })
        {
            shared = channels.len() > 1;
            &channels[0]
        } else {
            return rows![("读取状态", "Status") => tr(
                "无法确定此插槽的通道", "Channel unknown for this slot"
            )];
        }
    };
    let primary = ["tcl", "trcd", "trp", "tras"].map(|key| value(&timing[key]));
    let location = if shared {
        tr("各通道时序相同", "Same timings on all channels").into()
    } else {
        match (timing["controller"].as_u64(), timing["channel"].as_u64()) {
            (Some(mc), Some(ch)) => format!(
                "{} {mc} · {} {ch}",
                tr("控制器", "Controller"),
                tr("通道", "Channel")
            ),
            _ => String::new(),
        }
    };
    rows![
        ("主时序", "Primary timings") => if primary.iter().all(|s| !s.is_empty()) { primary.join("-") } else { String::new() },
        ("tCL") => value(&timing["tcl"]), ("tRCD") => value(&timing["trcd"]),
        ("tRP") => value(&timing["trp"]), ("tRAS") => value(&timing["tras"]), ("tCWL") => value(&timing["tcwl"]),
        ("通道", "Channel") => location,
        ("来源", "Source") => tr("Intel 内存控制器", "Intel memory controller"),
    ]
}

pub(super) fn memory(board: &Value, module: &Value, usage: &Value, saved: &Value) -> Page {
    let slots = modules(board);
    let installed = slots.iter().filter(|m| present(m) == Some(true)).count();
    let subtitle = if slots.is_empty() {
        tr(
            "暂无内存条信息。",
            "No memory module information available.",
        )
        .to_owned()
    } else if installed == 0 {
        String::new()
    } else if is_english() {
        format!(
            "{installed} {} installed",
            if installed == 1 { "module" } else { "modules" }
        )
    } else {
        format!("已安装 {installed} 条")
    };
    let mut page = Page::new(tr("内存与插槽", "Memory and slots"), subtitle);
    page.metrics = rows![
        ("已安装", "Installed") => mib(&board["total_mib"]),
        ("系统总量", "System total") => size(&usage["total"]),
        ("正在使用", "In use") => size(&usage["used"]),
        ("可用", "Available") => size(&usage["available"]),
    ];
    if module.is_object() && present(module) != Some(false) {
        let label = value(fallback(&module["slot"], &module["locator"]));
        page.add(
            join([label, tr("运行时序", "Current timings").into()]),
            timing_rows(board, module),
        );
    }
    if module.is_object() {
        let m = module;
        let speed = fallback(&m["mt"], &m["configured_mts"]);
        let ddr = speed
            .as_f64()
            .filter(|_| string(&m["type"]).to_ascii_uppercase().contains("DDR"));
        page.add(join([title(fallback(&m["slot"], &m["locator"]), tr("内存条", "Memory module")).into(), value(&m["bank"])]), rows![
            ("插槽状态", "Slot status") => match present(m) {
                Some(true) => tr("已安装", "Installed"), Some(false) => tr("空置", "Empty"), None => tr("未知", "Unknown"),
            },
            ("制造商", "Manufacturer") => value(fallback(&m["manufacturer_name"], &m["manufacturer"])),
            ("厂商标识", "Manufacturer ID") => if m["manufacturer_name"].is_string() && m["manufacturer_name"] != m["manufacturer"] { value(&m["manufacturer"]) } else { String::new() },
            ("部件编号", "Part number") => value(&m["part_number"]),
            ("容量", "Capacity") => mib(fallback(&m["mib"], &m["size_mib"])),
            ("类型", "Type") => join([value(&m["type"]), value(&m["form"]), value(&m["technology"]), describe(&m["detail"])]),
            ("标称速率", "Rated speed") => mts(fallback(&m["rated_mt"], &m["speed_mts"])),
            ("配置速率", "Configured speed") => mts(speed),
            ("DDR 时钟（估算）", "Estimated DDR clock") => ddr.map(|rate| format!("{} MHz", rate / 2.0)).unwrap_or_default(),
            ("工作电压", "Operating voltage") => unit(&m["mv"], " mV", 0),
            ("最低电压", "Minimum voltage") => unit(&m["min_mv"], " mV", 0),
            ("最高电压", "Maximum voltage") => unit(&m["max_mv"], " mV", 0),
            ("秩数", "Ranks") => value(&m["rank"]),
            ("数据位宽", "Data width") => unit(&m["width"], tr(" 位", " bits"), 0),
            ("总位宽", "Total width") => unit(&m["total_width"], tr(" 位", " bits"), 0),
            ("工作模式", "Operating mode") => describe(&m["operating_mode"]),
            ("数据来源", "Source") => match string(&m["source"]) { "dmi" => "SMBIOS", other => other },
        ]);
    }
    if saved["status"] == "matched" || saved["status"].is_null() && saved["values"].is_object() {
        let auto = |key| {
            let setting = &saved["values"][key];
            if setting.as_u64() == Some(0) {
                tr("自动", "Automatic").into()
            } else {
                value(setting)
            }
        };
        page.add(
            tr("BIOS 保存的时序 · 全系统", "System-wide BIOS timings"),
            rows![
                ("配置方案", "Profile") => auto("profile"),
                ("速率上限", "Rate limit") => auto("rate"),
                ("内存控制器分频", "Gear mode") => auto("gear"),
                ("tCL") => auto("tcl"), ("tRCD/tRP") => auto("trcd_trp"),
                ("tRAS") => auto("tras"), ("tCWL") => auto("tcwl"),
                ("命令速率", "Command rate") => auto("nmode"),
            ],
        );
    }
    for (i, a) in array(&board["arrays"]).iter().enumerate() {
        page.add(join([format!("{} {}", tr("内存阵列", "Memory array"), i + 1), describe(&a["use"])]), rows![
            ("位置", "Location") => describe(&a["location"]),
            ("插槽数量", "Slots") => value(&a["slots"]),
            ("固件报告的最大容量", "Maximum capacity reported by firmware") => mib(&a["max_mib"]),
            ("错误校正", "Error correction") => describe(&a["ecc"]),
        ]);
    }
    page
}

#[derive(Clone, Copy, Default)]
pub(super) struct SharedGpuReadings {
    pub actual: Option<f64>,
    pub requested: Option<f64>,
    pub maximum: Option<f64>,
    pub used: Option<f64>,
}

impl SharedGpuReadings {
    pub fn read(gpu: &Value) -> Option<Self> {
        let number = |key| gpu[key].as_f64().filter(|v| *v >= 0.0);
        (gpu["shared_memory"].as_bool() == Some(true)).then(|| Self {
            actual: number("mhz"),
            requested: number("requested_mhz"),
            maximum: number("max_mhz"),
            used: number("memory_used"),
        })
    }

    pub fn formatted(self) -> [String; 4] {
        [
            mhz(&Value::from(self.actual)),
            mhz(&Value::from(self.requested)),
            mhz(&Value::from(self.maximum)),
            mib(&Value::from(self.used)),
        ]
    }
}

pub(super) fn graphics(gpu: &Value, peak: Option<f64>) -> Page {
    if gpu.is_null() {
        return Page::new(tr("显卡", "GPU"), tr("未检测到显卡。", "No GPU detected."));
    }
    let shared = SharedGpuReadings::read(gpu).map(SharedGpuReadings::formatted);
    let name = title(
        &gpu["device_name"],
        title(&gpu["name"], title(&gpu["model"], "GPU")),
    );
    let mut page = Page::new(
        name,
        join([value(&gpu["architecture"]), describe(&gpu["state"])]),
    );
    page.metrics = rows![
        ("负载", "Load") => unit(&gpu["load"], "%", 1),
        ("温度", "Temperature") => unit(&gpu["temp"], " °C", 0),
        ("当前功耗", "Power draw") => unit(&gpu["watts"], " W", 2),
    ];
    let clock = match &shared {
        Some([actual, ..]) => (tr("实际核心频率", "Actual core frequency"), actual.clone()),
        None => (tr("核心频率", "Core frequency"), mhz(&gpu["mhz"])),
    };
    page.metrics.insert(0, (clock.0.into(), clock.1));
    let mut status = rows![
        ("性能状态", "Performance state") => value(&gpu["pstate"]),
        ("生效功率上限", "Enforced power limit") => unit(&gpu["power_limit_enforced"], " W", 2),
        ("默认功率上限", "Default power limit") => unit(&gpu["power_limit_default"], " W", 2),
        ("驱动报告的最高功率上限", "Maximum reported power limit") => unit(&gpu["power_limit_max"], " W", 2),
        ("活跃时间占比", "Active time") => unit(&gpu["active_pct"], "%", 1),
        ("本次最高温度", "Peak temperature this session") => unit(&Value::from(peak), " °C", 0),
        ("风扇转速", "Fan speed") => unit(&gpu["fan_pct"], "%", 0),
    ];
    if let Some([_, requested, maximum, _]) = &shared {
        status.splice(..0, rows![
            ("请求核心频率", "Requested core frequency") => requested.clone(),
            ("最高核心频率", "Maximum core frequency") => maximum.clone(),
        ]);
    }
    page.add(tr("运行状态", "Status"), status);
    page.add(tr("显卡规格", "GPU specifications"), rows![
        ("厂商", "Vendor") => value(&gpu["vendor"]),
        ("芯片", "Chip") => value(&gpu["model"]),
        ("芯片代号", "Chip codename") => value(&gpu["asic_name"]),
        ("计算单元", "Compute units") => value(&gpu["compute_units"]),
        ("执行单元", "Execution units") => value(&gpu["execution_units"]),
        ("子切片数", "Subslices") => value(&gpu["subslices"]),
        ("CUDA 核心", "CUDA cores") => value(&gpu["cuda_cores"]),
        ("流式多处理器", "Streaming multiprocessors") => value(&gpu["streaming_multiprocessors"]),
        ("指令集", "Instruction set") => value(&gpu["isa"]),
        ("驱动", "Driver") => join([value(&gpu["driver"]), value(&gpu["driver_version"])]),
        ("视频 BIOS", "Video BIOS") => value(&gpu["vbios"]),
    ]);
    if let Some([_, _, _, used]) = shared {
        page.add(tr("共享显存", "Shared GPU memory"), rows![
            ("已用（估算）", "Estimated usage") => used,
        ]);
    } else {
        let vram = fallback(&gpu["vram_mib"], &gpu["memory_total"]);
        let usage = vram
            .as_f64()
            .filter(|&total| total > 0.0)
            .zip(gpu["memory_used"].as_f64());
        page.add(tr("显存", "Video memory"), rows![
            ("容量", "Capacity") => mib(vram),
            ("已用", "Used") => mib(&gpu["memory_used"]),
            ("类型", "Type") => value(&gpu["vram_type"]),
            ("制造商", "Manufacturer") => value(&gpu["vram_vendor"]),
            ("位宽", "Bus width") => unit(&gpu["vram_bit_width"], tr(" 位", " bits"), 0),
            ("频率", "Frequency") => mhz(&gpu["memory_mhz"]),
            ("显存负载", "Memory load") => unit(&gpu["memory_load"], "%", 0),
            ("占用率", "Memory usage") => usage.map(|(total, used)| format!("{:.1}%", 100.0 * used / total)).unwrap_or_default(),
        ]);
    }
    page.add(
        tr("PCI 与传输接口", "PCI and bus interface"),
        rows![
            ("PCI 地址", "PCI address") => value(&gpu["pci"]),
            ("设备标识", "Device ID") => value(&gpu["pci_id"]),
            ("修订版", "Revision") => value(&gpu["revision"]),
            ("子系统", "Subsystem") => join([value(&gpu["subvendor"]), value(&gpu["subsystem"])]),
            ("子系统标识", "Subsystem ID") => value(&gpu["subsystem_id"]),
            ("当前连接", "Current link") => value(&gpu["pcie_current"]),
            ("设备最大规格", "Maximum link") => value(&gpu["pcie_max"]),
            ("Resizable BAR") => yes(&gpu["resizable_bar"]),
        ],
    );
    page.add(tr("图形与计算接口", "Graphics and compute APIs"), rows![
        ("Vulkan") => value(&gpu["vulkan_version"]),
        ("Vulkan 驱动", "Vulkan driver") => join([value(&gpu["vulkan_driver"]), value(&gpu["vulkan_driver_version"])]),
        ("硬件光线追踪管线", "Hardware ray tracing pipeline") => match gpu["ray_tracing"].as_bool() {
            Some(true) => tr("支持", "Supported"), Some(false) => tr("未报告支持", "Support not reported"), None => "",
        },
        ("OpenCL") => value(&gpu["opencl_version"]),
        ("OpenCL 计算单元", "OpenCL compute units") => value(&gpu["opencl_compute_units"]),
    ]);
    page
}

pub(super) fn usage_bars(usage: &Value) -> Vec<(String, f64)> {
    [
        (tr("物理内存", "Physical memory"), "used", "total"),
        (tr("交换空间", "Swap"), "swap_used", "swap"),
    ]
    .iter()
    .filter_map(|&(title, used, total)| {
        let fraction = usage[used].as_f64()? / usage[total].as_f64().filter(|v| *v > 0.0)?;
        let text = format!(
            "{title}   {} / {}    {:.1}%",
            size(&usage[used]),
            size(&usage[total]),
            fraction * 100.0
        );
        Some((text, fraction.clamp(0.0, 1.0)))
    })
    .collect()
}

pub(super) fn operating(system: &Value, usage: &Value) -> Page {
    let mut page = Page::new(
        tr("系统信息", "System information"),
        join([
            value(&system["name"]),
            value(&system["kernel"]),
            value(&system["machine"]),
        ]),
    );
    let uptime = usage["uptime"]
        .as_f64()
        .filter(|&n| n >= 0.0)
        .map(|n| {
            let n = n as u64;
            let days = n / 86400;
            let prefix = if days > 0 {
                count(&Value::from(days), " 天 ", " day ", " days ")
            } else {
                String::new()
            };
            format!(
                "{prefix}{:02}:{:02}:{:02}",
                n / 3600 % 24,
                n / 60 % 60,
                n % 60
            )
        })
        .unwrap_or_default();
    page.add(tr("运行环境", "Environment"), rows![
        ("系统版本", "System version") => value(&system["os_version"]),
        ("软件包管理器", "Package manager") => value(&system["package_manager"]),
        ("软件包管理器版本", "Package manager version") => value(&system["package_manager_version"]),
        ("内核版本", "Kernel version") => value(fallback(&system["kernel_version"], &system["kernel"])),
        ("桌面环境", "Desktop") => value(&system["desktop"]),
        ("桌面环境版本", "Desktop version") => value(&system["desktop_version"]),
        ("显示协议", "Display protocol") => describe(&system["session"]),
        ("虚拟终端", "Virtual terminal") => value(&system["terminal"]),
        ("运行时间", "Uptime") => uptime,
        ("平均负载（1、5、15 分钟）", "Load average (1, 5, 15 min)") => array(&usage["loadavg"]).iter().filter_map(Value::as_f64).map(|n| format!("{n:.2}")).collect::<Vec<_>>().join("   /   "),
        ("内存页大小", "Page size") => size(&system["page_size"]),
    ]);
    page.add(
        tr("物理内存", "Physical memory"),
        rows![
            ("系统总量", "System total") => size(&usage["total"]),
            ("已用", "Used") => size(&usage["used"]),
            ("可用", "Available") => size(&usage["available"]),
            ("空闲", "Free") => size(&usage["free"]),
            ("缓冲区", "Buffers") => size(&usage["buffers"]),
            ("缓存与可回收对象", "Cache and reclaimable objects") => size(&usage["cache"]),
            ("共享内存", "Shared memory") => size(&usage["shared"]),
            ("待写回数据", "Dirty pages") => size(&usage["dirty"]),
        ],
    );
    page.add(
        tr("交换空间", "Swap"),
        rows![
            ("总量", "Total") => size(&usage["swap"]),
            ("已用", "Used") => size(&usage["swap_used"]),
            ("空闲", "Free") => size(&usage["swap_free"]),
            ("压缩池", "Compressed pool") => size(&usage["zswap"]),
            ("压缩前数据", "Uncompressed size") => size(&usage["zswapped"]),
        ],
    );
    page
}

pub(super) fn power(data: &Value) -> Page {
    let cpu = &data["cpu"];
    let ac = match data["ac"].as_bool() {
        Some(true) => tr("外接电源供电", "AC power"),
        Some(false) => tr("电池供电", "Battery power"),
        None => "",
    };
    let options = |v: &Value| {
        string(v)
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(power_option)
            .collect::<Vec<_>>()
            .join(tr("、", ", "))
    };
    let mut page = Page::new(
        tr("电源与散热", "Power and cooling"),
        join([ac.into(), options(&cpu["platform_profile"])]),
    );
    for b in array(&data["batteries"]) {
        let state = string(&b["status"]);
        let status = match state {
            "Full" => tr("已充满", "Full"),
            "Charging" => tr("正在充电", "Charging"),
            "Discharging" => tr("正在放电", "Discharging"),
            "Not charging" => tr("未充电", "Not charging"),
            "" | "Unknown" => tr("充电状态未知", "Unknown charging state"),
            other => other,
        };
        let mut fields =
            rows![("当前状态", "Status") => join([status.into(), unit(&b["percent"], "%", 0)])];
        if let Some(seconds) = b["seconds"]
            .as_f64()
            .filter(|&n| n >= 0.0 && matches!(state, "Charging" | "Discharging"))
        {
            let minutes = seconds as u64 / 60;
            let text = match (minutes / 60, minutes % 60) {
                (0, 0) => tr("不足 1 分钟", "Less than 1 min").into(),
                (0, m) => format!("{m}{}", tr(" 分钟", " min")),
                (h, m) => format!("{h}{} {m}{}", tr(" 小时", " h"), tr(" 分钟", " min")),
            };
            let name = if state == "Charging" {
                tr("预计充满还需", "Time to full")
            } else {
                tr("预计可用时间", "Time remaining")
            };
            fields.push((name.into(), text));
        }
        fields.extend(rows![
            ("电压", "Voltage") => unit(&b["volts"], " V", 2),
            ("电流", "Current") => unit(&b["amps"], " A", 2),
            ("功率", "Power") => unit(&b["watts"], " W", 2),
            ("剩余能量", "Remaining energy") => unit(&b["wh"], " Wh", 1),
            ("满充容量", "Full charge capacity") => unit(&b["full_wh"], " Wh", 1),
            ("设计容量", "Design capacity") => unit(&b["design_wh"], " Wh", 1),
            ("容量损耗", "Battery wear") => unit(&b["wear"], "%", 1),
            ("循环次数", "Cycle count") => unit(&b["cycles"], tr(" 次", ""), 0),
            ("充电阈值", "Charge thresholds") => join([
                reading(&b["charge_start"], tr("开始充电", "Start at"), "%"),
                reading(&b["charge_end"], tr("停止充电", "Stop at"), "%"),
            ]),
        ]);
        page.add(
            join([tr("电池", "Battery").into(), value(&b["name"])]),
            fields,
        );
    }
    page.add(
        tr("风扇", "Fans"),
        array(&data["fans"])
            .iter()
            .map(|fan| {
                let name = title(&fan["name"], tr("风扇", "Fan"));
                let label = match name.to_ascii_lowercase().as_str() {
                    "cpu fan" => tr("处理器风扇", "CPU fan"),
                    "gpu fan" => tr("显卡风扇", "GPU fan"),
                    "system fan" => tr("系统风扇", "System fan"),
                    "chassis fan" => tr("机箱风扇", "Chassis fan"),
                    _ => name,
                };
                let label = if let Some(id) = name
                    .strip_prefix("fan")
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                {
                    format!("{} {id} ({name})", tr("风扇", "Fan"))
                } else {
                    label.to_owned()
                };
                let rpm = if fan["rpm"].is_number() {
                    unit(&fan["rpm"], " RPM", 0)
                } else {
                    tr("当前转速不可用", "Speed unavailable").into()
                };
                (
                    label,
                    join([
                        rpm,
                        reading(&fan["max_rpm"], tr("最高", "Max"), " RPM"),
                        value(&fan["source"]),
                    ]),
                )
            })
            .collect(),
    );
    page.add(
        tr("处理器电源管理", "CPU power management"),
        rows![
            ("调频策略", "Frequency governor") => options(&cpu["governor"]),
            ("能效偏好（EPP）", "Energy performance preference (EPP)") => options(&cpu["epp"]),
            ("调频驱动", "Frequency driver") => value(&cpu["driver"]),
            ("策略频率范围", "Policy frequency range") => join([
                reading(&cpu["min_mhz"], tr("下限", "Min"), " MHz"),
                reading(&cpu["max_mhz"], tr("上限", "Max"), " MHz"),
            ]),
            ("睿频", "Turbo boost") => yes(&cpu["turbo"]),
        ],
    );
    if page.sections.is_empty() && page.subtitle.is_empty() {
        page.subtitle = tr(
            "系统未提供电源或散热读数。",
            "No power or cooling readings available.",
        )
        .into();
    }
    page
}

fn reading(v: &Value, name: &str, suffix: &str) -> String {
    v.as_f64()
        .map(|v| format!("{name} {v:.0}{suffix}"))
        .unwrap_or_default()
}

fn power_option(option: &str) -> &str {
    match option {
        "performance" => tr("性能", "Performance"),
        "powersave" => tr("节能", "Power saving"),
        "schedutil" => tr("随调度负载调节", "Scheduler-based"),
        "ondemand" => tr("按需调节", "On demand"),
        "conservative" => tr("逐步调节", "Conservative"),
        "userspace" => tr("由用户空间控制", "Userspace"),
        "low-power" => tr("低功耗", "Low power"),
        "cool" => tr("低温", "Cool"),
        "quiet" => tr("安静", "Quiet"),
        "balanced" => tr("均衡", "Balanced"),
        "balanced-performance" => tr("均衡偏重性能", "Balanced performance"),
        "custom" => tr("自定义", "Custom"),
        "balance_performance" => tr("均衡偏重性能", "Balance performance"),
        "balance_power" => tr("均衡偏重节能", "Balance power"),
        "power" => tr("节能", "Power saving"),
        "default" => tr("默认", "Default"),
        _ => option,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn current_timings_follow_the_selected_dimm() {
        let mut board = json!({
            "modules":[
                {"slot":"DIMM A","bank":"BANK 0","mib":8192,"controller":0,"channel":0,"part_number":"PartA"},
                {"slot":"DIMM B","bank":"BANK 0","mib":8192,"controller":1,"channel":0,"part_number":"PartB"},
                {"slot":"DIMM C","present":false}
            ],
            "memory_timing":{"channels":[
                {"controller":1,"channel":0,"capacity_mib":8192,"tcl":22,"trcd":22,"trp":22,"tras":52,"tcwl":20},
                {"controller":0,"channel":0,"capacity_mib":8192,"tcl":18,"trcd":19,"trp":19,"tras":42,"tcwl":16}
            ]}
        });
        let report = |board: &Value, i: usize| {
            memory(board, &modules(board)[i], &Value::Null, &Value::Null).text()
        };
        let a = report(&board, 0);
        let b = report(&board, 1);
        assert!(a.contains("PartA") && a.contains("18-19-19-42") && !a.contains("22-22-22-52"));
        assert!(b.contains("PartB") && b.contains("22-22-22-52") && !b.contains("18-19-19-42"));
        assert!(!report(&board, 2).contains("tCL"));
        board["memory_timing"]["channels"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(!report(&board, 0).contains("tCL"));
        assert!(report(&board, 1).contains("22-22-22-52"));
    }

    #[test]
    fn timings_require_a_unique_match_or_equal_readings() {
        let mut board = json!({"modules":[{"slot":"A","mib":8192},{"slot":"B","mib":8192}],
        "memory_timing":{"channels":[
            {"controller":0,"channel":0,"capacity_mib":8192,"tcl":22,"trcd":22,"trp":22,"tras":52,"tcwl":20},
            {"controller":1,"channel":0,"capacity_mib":8192,"tcl":22,"trcd":22,"trp":22,"tras":52,"tcwl":20}
        ]}});
        let show =
            |board: &Value| memory(board, &modules(board)[1], &Value::Null, &Value::Null).text();
        assert_eq!(show(&board).matches("22-22-22-52").count(), 1);
        board["memory_timing"]["channels"][1]["tcwl"] = json!(16);
        assert!(!show(&board).contains("tCWL"));
        board["modules"][1]["mib"] = json!(16384);
        board["memory_timing"]["channels"][1]["capacity_mib"] = json!(16384);
        assert!(show(&board).contains("tCWL\t16"));
        board["memory_timing"]["channels"][1]["slot"] = json!("A");
        assert!(!show(&board).contains("tCWL"));
        board["memory_timing"] = Value::Null;
        assert!(!show(&board).contains("tCWL"));
    }

    #[test]
    fn device_specs_use_report_modules_and_selected_cpu() {
        let report =
            json!({"modules":[{"slot":"A","mib":8192},{"slot":"B","mib":16384}],"total_mib":24576});
        let memory = memory(&report, &modules(&report)[1], &Value::Null, &Value::Null);
        assert!(memory.text().contains("16 GiB"));
        assert!(memory.sections.iter().any(|(title, _)| title == "B"));
        let live = json!({"mhz":4000,"precise":true,"threads":[{"id":3,"mhz":1200}]});
        let cpu = processor(&Value::Null, &Value::Null, &live, Some(3));
        assert_eq!(cpu.metrics[0].1, "1200 MHz");
        assert_eq!(
            processor(&Value::Null, &Value::Null, &live, None).metrics[0].1,
            "4000 MHz"
        );
    }

    #[test]
    fn device_gpu_specs_distinguish_shared_memory_from_vram() {
        let integrated = json!({
            "name":"Intel GPU","shared_memory":true,"mhz":0,"requested_mhz":550,
            "max_mhz":1450,"memory_used":32,"memory_total":null
        });
        let page = graphics(&integrated, None);
        assert_eq!(page.metrics[0].1, "0 MHz");
        let text = page.text();
        assert!(text.contains("550 MHz") && text.contains("1450 MHz"));
        assert!(text.contains(tr("共享显存", "Shared GPU memory")) && text.contains("32 MiB"));
        assert!(!text.contains(tr("占用率", "Memory usage")));
        let missing = graphics(&json!({"shared_memory":true,"requested_mhz":550}), None);
        assert!(missing.metrics[0].1.is_empty());
        assert!(!missing.text().contains(tr("共享显存", "Shared GPU memory")));

        let discrete = graphics(&json!({"mhz":1500,"memory_total":6144,"memory_used":1536}), None);
        assert!(discrete.text().contains("6 GiB"));
        assert!(discrete.text().contains("25.0%"));
        assert!(!discrete.text().contains(tr("共享显存", "Shared GPU memory")));
    }

    #[test]
    fn device_specs_keep_missing_values_and_memory_bar_distinct() {
        let usage = json!({"total":1024,"used":0,"swap":0});
        assert_eq!(
            usage_bars(&usage)
                .iter()
                .map(|(_, n)| *n)
                .collect::<Vec<_>>(),
            vec![0.0]
        );
        assert_eq!(ids(&json!([0, 1, 2, 5, 7, 8])), "0–2, 5, 7–8");
        let data =
            json!({"batteries":[{"name":"BAT0","percent":0}],"fans":[{"name":"fan1","rpm":0}]});
        let text = power(&data).text();
        assert!(text.contains("0%"));
        assert!(text.contains("0 RPM"));
    }

    #[test]
    fn device_specs_use_cpu_count_units_and_first_instruction_order() {
        let cpu = json!({"cores":8,"online_cores":8,"threads":16,"online":[0,1,2,3,4,5,6,7]});
        let group = json!({"instructions": {
            "其他": ["pni","rdtscp"], "虚拟化": ["vmx"],
            "加密与校验": ["aes","sha_ni"], "整数与位操作": ["bmi1"],
        }});
        let page = processor(&cpu, &group, &Value::Null, None);
        let rows = |title: &str| {
            &page
                .sections
                .iter()
                .find(|(heading, _)| heading == title)
                .unwrap()
                .1
        };
        let topology = rows(tr("处理器拓扑", "CPU topology"));
        assert_eq!(
            topology[0]
                .1
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            tr("8 个 · 8 个在线", "8 · 8 online")
        );
        assert_eq!(
            topology[1]
                .1
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            tr("16 个 · 8 个在线", "16 · 8 online")
        );
        let names = rows(tr("指令集与功能", "Instruction sets and features"))
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                tr("加密与校验", "Cryptography and checksums"),
                tr("整数与位操作", "Integer and bit operations"),
                tr("其他", "Other"),
                tr("虚拟化", "Virtualization")
            ]
        );
    }
}
