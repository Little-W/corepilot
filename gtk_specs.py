# SPDX-License-Identifier: GPL-3.0-only
"""设备信息页面和复制清单共用的分组、数值和单位。"""

import re
from dataclasses import dataclass, field

from i18n import is_english, tr
from profiles import EPP


def join(*values):
    return "   ·   ".join(str(v) for v in values if v is not None and v != "")


def unit(value, suffix="", digits=None):
    if value is None:
        return None
    return (f"{value:g}" if digits is None else f"{value:.{digits}f}") + suffix


def size(n):
    if n is None:
        return None
    for name in ("B", "KiB", "MiB", "GiB", "TiB", "PiB"):
        if n < 1024 or name == "PiB":
            return f"{n:.2f}".rstrip("0").rstrip(".") + " " + name
        n /= 1024


def mib(n):
    return size(None if n is None else n * 1048576)


def yes(value):
    return {True: tr("已启用", "Enabled"), False: tr("已关闭", "Disabled")}.get(value)


def ids(numbers):
    numbers = sorted(set(numbers or []))
    runs = []
    for n in numbers:
        if runs and n == runs[-1][1] + 1:
            runs[-1][1] = n
        else:
            runs.append([n, n])
    return ", ".join(str(i) if i == j else f"{i}–{j}" for i, j in runs)


def _mhz(n):
    return unit(n, " MHz")


def _mt(n):
    return unit(n, " MT/s")


def _hex(n):
    return f"{n} (0x{n:X})" if type(n) is int else n


def _description(text):
    if isinstance(text, (tuple, list)):
        return tr("、", ", ").join(filter(None, (_description(t) for t in text)))
    if not text:
        return None
    if is_english():
        return {
            "wayland": "Wayland",
            "x11": "X11",
            "tty": "Text console",
            "active": "Active",
            "suspended": "Suspended",
            "suspending": "Suspending",
            "resuming": "Resuming",
            "unknown": "Unknown",
            "error": "Runtime power management error",
            "unsupported": "Runtime power management disabled",
            "WriteBack": "Write-back",
            "WriteThrough": "Write-through",
            "ReadWriteAllocate": "Read and write allocate",
            "ReadAllocate": "Read allocate",
            "WriteAllocate": "Write allocate",
        }.get(text, text)
    return {
        "System Board Or Motherboard": "主板",
        "System board or motherboard": "主板",
        "System Board": "主板",
        "System Memory": "系统内存",
        "System memory": "系统内存",
        "Notebook": "笔记本电脑",
        "Laptop": "笔记本电脑",
        "Portable": "便携式电脑",
        "Desktop": "台式机",
        "Low-profile desktop": "小型台式机",
        "Tower": "塔式机箱",
        "Mini tower": "小型塔式机箱",
        "All-in-one": "一体机",
        "Tablet": "平板电脑",
        "Other": "其他",
        "Motherboard": "主板",
        "Server": "服务器",
        "None": "无",
        "Synchronous": "同步",
        "Volatile memory": "易失性内存",
        "Single-bit ECC": "单比特 ECC",
        "Multi-bit ECC": "多比特 ECC",
        "Enabled": "已启用",
        "Empty": "空置",
        "Idle": "空闲",
        "Disabled by firmware": "固件已禁用",
        "Disabled by user": "用户已禁用",
        "WriteBack": "写回",
        "WriteThrough": "直写",
        "ReadWriteAllocate": "读写分配",
        "ReadAllocate": "读分配",
        "WriteAllocate": "写分配",
        "wayland": "Wayland",
        "x11": "X11",
        "tty": "文本终端",
        "active": "已唤醒",
        "suspended": "休眠",
        "suspending": "正在休眠",
        "resuming": "正在唤醒",
        "unknown": "状态未知",
        "error": "运行时电源管理异常",
        "unsupported": "运行时电源管理未启用",
    }.get(text, text)


@dataclass
class Page:
    title: str
    subtitle: str = ""
    metrics: tuple = ()
    sections: list = field(default_factory=list)

    def add(self, title, *rows):
        shown = [(k, str(v)) for k, v in rows if v is not None and v != ""]
        if shown:
            self.sections.append((title, shown))

    def text(self):
        lines = [self.title, self.subtitle]
        for title, rows in [(None, self.metrics), *self.sections]:
            if title:
                lines.extend(("", title))
            lines.extend(f"{k}\t{v}" for k, v in rows if v is not None and v != "")
        return "\n".join(lines).strip()


def _address(value):
    if not value:
        return None
    if is_english():
        return value
    return (
        value.replace(" bits physical", " 位物理地址")
        .replace(" bits virtual", " 位虚拟地址")
        .replace(", ", "，")
    )


def _purpose(group):
    name = group.get("core_type") or group.get("purpose")
    return {
        "P": tr("性能核心", "Performance cores"),
        "LP": tr("低功耗能效核心", "Low-power efficiency cores"),
        "E": tr("能效核心", "Efficiency cores"),
        "performance": tr("性能核心", "Performance cores"),
        "efficiency": tr("能效核心", "Efficiency cores"),
        "low-power efficiency": tr("低功耗能效核心", "Low-power efficiency cores"),
        "general": None,
    }.get(name, name)


def _chip_name(group):
    name = group.get("model") or ""
    return re.sub(r"\s+", " ", name.replace("(R)", "").replace("(TM)", "").split(" @ ")[0]).strip()


# The monitor service sends these labels in Chinese regardless of the client language.
_LIMITS = {
    "外部 PROCHOT 信号": "External PROCHOT signal",
    "处理器温度限制": "CPU thermal limit",
    "平均温度限制": "Average temperature limit",
    "稳压器温度限制": "Voltage regulator thermal limit",
    "稳压器电流限制": "Voltage regulator current limit",
    "电气或其他限制": "Electrical or other limit",
    "封装或平台功耗限制（PL1）": "Package or platform power limit (PL1)",
    "封装或平台功耗限制（PL2/PL3）": "Package or platform power limit (PL2/PL3)",
    "处理器驻留状态限制": "CPU residency limit",
    "多核睿频上限": "Multi-core turbo limit",
    "睿频切换限制": "Turbo transition limit",
    "核显温度限制": "Integrated GPU thermal limit",
    "核显频率低于目标频率": "Integrated GPU below target frequency",
    "环形总线温度限制": "Ring bus thermal limit",
    "功耗限制": "Power limit",
    "电流限制": "Current limit",
}


def limit_name(reason):
    return tr(reason, _LIMITS.get(reason, reason))


def limit_list(reasons):
    return tr("、", ", ").join(map(limit_name, reasons))


_INSTRUCTIONS = {
    "加密与校验": "Cryptography and checksums",
    "虚拟化": "Virtualization",
    "整数与位操作": "Integer and bit operations",
    "安全": "Security",
    "内存与缓存": "Memory and cache",
    "其他": "Other",
    "指令集": "Instruction set",
}


def _count(value, zh, singular, plural):
    return unit(value, tr(zh, singular if value == 1 else plural))


def _location(value, zh, en):
    return tr(zh, en).format(value) if value is not None else None


def processor(cpu, group, sample, thread=None):
    topology = next((t for t in cpu.get("topology", ()) if t["cpu"] == thread), {})
    r = (
        sample
        if thread is None
        else next((t for t in sample.get("threads", ()) if t["id"] == thread), {})
    )
    c, t = cpu.get("cores"), cpu.get("threads")
    title = _chip_name(group) or sample.get("model") or tr("处理器", "CPU")
    purpose = _purpose(group)
    page = Page(
        title,
        join(
            purpose,
            group.get("arch") or cpu.get("arch"),
            _count(c, " 核心", " core", " cores"),
            _count(t, " 线程", " thread", " threads"),
        ),
        (
            (
                tr("忙碌频率", "Active frequency")
                if sample.get("precise")
                else tr("估算频率", "Estimated frequency"),
                unit(r.get("mhz"), " MHz", 0),
            ),
            (tr("负载", "Load"), unit(r.get("load"), "%", 1)),
            (tr("温度", "Temperature"), unit(r.get("temp"), " °C", 0)),
            (tr("请求电压", "Requested voltage"), unit(r.get("vid"), " V", 3)),
        ),
    )
    if thread is not None:
        page.add(
            tr("逻辑处理器 {}", "Logical CPU {}").format(thread),
            (
                tr("物理位置", "Location"),
                join(
                    _location(topology.get("package"), "{} 号封装", "Package {}"),
                    _location(topology.get("core"), "{} 号核心", "Core {}"),
                ),
            ),
            (tr("同一核心的线程", "Threads on this core"), ids(topology.get("siblings"))),
            (tr("NUMA 节点", "NUMA node"), topology.get("node")),
            (tr("芯粒", "Die"), topology.get("die")),
            (tr("集群", "Cluster"), topology.get("cluster")),
            (tr("C0 驻留时间占比", "C0 residency"), unit(r.get("c0"), "%", 1)),
            (tr("温度余量", "Thermal headroom"), unit(r.get("dts"), " °C")),
        )
    process = group.get("process")
    if process and process.isnumeric():
        process += " nm"
    if process == "10SF":
        process = "10 nm SuperFin"
    if not process:
        process = unit(group.get("process_nm"), " nm")
    page.add(
        tr("处理器规格", "CPU specifications"),
        (
            tr("厂商", "Vendor"),
            join(
                group.get("vendor"),
                group.get("vendor_id") if group.get("vendor") != group.get("vendor_id") else None,
            ),
        ),
        (tr("完整型号", "Full model name"), group.get("model")),
        (tr("微架构代号", "Microarchitecture"), group.get("codename")),
        (tr("制造工艺", "Process"), process),
        (tr("封装规格", "Package"), group.get("package_type")),
        (
            tr("指令集架构", "Instruction set architecture"),
            join(group.get("arch") or cpu.get("arch"), group.get("isa")),
        ),
        (tr("基础频率", "Base frequency"), _mhz(group.get("base_mhz"))),
        (
            tr("硬件频率范围", "Hardware frequency range"),
            f"{group['min_mhz']:g} – {group['max_mhz']:g} MHz"
            if group.get("min_mhz") is not None and group.get("max_mhz") is not None
            else None,
        ),
    )
    page.add(
        tr("实时参数", "Live readings"),
        (tr("基准时钟（估算）", "Estimated base clock"), unit(sample.get("bclk"), " MHz", 2)),
        (tr("当前倍频", "Current multiplier"), unit(r.get("multiplier"), " ×", 2)),
        (tr("封装功耗", "Package power"), unit(sample.get("watts"), " W", 2)),
        (tr("最高结温", "Maximum junction temperature"), unit(sample.get("tjmax"), " °C")),
    )
    family, model = group.get("family"), group.get("model_id")
    x86 = group.get("arch") in ("x86_64", "i686", "i386", "amd64")
    page.add(
        tr("处理器标识", "CPU identification"),
        (tr("家族", "Family"), _hex(family)),
        (tr("型号编号", "Model ID"), _hex(model)),
        (
            tr("基础家族与型号", "Base family and model"),
            join(_hex(min(family, 15)), _hex(model & 15))
            if x86 and type(family) is int and type(model) is int
            else None,
        ),
        (tr("步进", "Stepping"), group.get("stepping")),
        (tr("版本", "Revision"), group.get("revision")),
        (tr("变体", "Variant"), group.get("variant")),
        (tr("ARM 架构", "ARM architecture"), group.get("arm_arch")),
        (tr("微码", "Microcode"), group.get("microcode") or ", ".join(group.get("microcodes", []))),
        (tr("地址宽度", "Address width"), _address(group.get("address_sizes"))),
    )
    page.add(
        tr("处理器拓扑", "CPU topology"),
        (tr("物理封装数", "Physical packages"), cpu.get("packages")),
        (
            tr("物理核心", "Physical cores"),
            join(unit(c, tr(" 个", "")), unit(cpu.get("online_cores"), tr(" 个在线", " online"))),
        ),
        (
            tr("逻辑处理器", "Logical CPUs"),
            join(
                unit(t, tr(" 个", "")),
                unit(len(cpu["online"]), tr(" 个在线", " online")) if "online" in cpu else None,
            ),
        ),
        (
            tr("当前分组", "Current group"),
            join(
                _count(group.get("cores"), " 核心", " core", " cores"),
                _count(group.get("threads"), " 线程", " thread", " threads"),
            )
            if len(cpu.get("groups", [])) > 1
            else None,
        ),
        (tr("在线编号", "Online CPU IDs"), ids(group.get("online"))),
        (tr("离线编号", "Offline CPU IDs"), ids(cpu.get("offline"))),
    )
    flags = group.get("instructions") or {"指令集": group.get("flags", [])}
    pretty = {
        "pni": "SSE3",
        "sse4_1": "SSE4.1",
        "sse4_2": "SSE4.2",
        "vmx": "VT-x",
        "svm": "AMD-V",
        "lm": "x86-64",
    }
    page.add(
        tr("指令集与功能", "Instruction sets and features"),
        *(
            (
                tr(name, _INSTRUCTIONS.get(name, name)),
                "  ·  ".join(pretty.get(f, f.upper()) for f in items),
            )
            for name, items in flags.items()
        ),
        *(
            (tr("CPU {} 独有项", "Unique to CPU {}").format(key), "  ·  ".join(value))
            for key, value in group.get("extra_flags", {}).items()
        ),
    )
    return page


def caches(cpu):
    entries = cpu.get("caches", [])

    def title(c):
        kind = {
            "Data": tr("数据", "data"),
            "Instruction": tr("指令", "instruction"),
            "Unified": tr("统一", "unified"),
        }.get(c.get("type"), c.get("type") or "")
        return tr("L{} {}缓存", "L{} {} cache").format(c["level"], kind).replace("  ", " ")

    page = Page(
        tr("处理器缓存", "CPU cache"),
        tr("每个物理缓存实例只计算一次。", "Each physical cache is counted once.")
        if entries
        else tr("内核未报告缓存拓扑。", "The kernel did not report the cache layout."),
        tuple(
            (title(c).removesuffix(tr("缓存", " cache")), size(c.get("total_bytes")))
            for c in entries[:4]
        ),
    )
    for c in entries:
        count = c.get("instances")
        sharing = c.get("shared_cpus", [])
        groups = "  /  ".join(ids(numbers) for numbers in sharing)
        page.add(
            title(c),
            (tr("单组容量", "Size per cache"), size(c.get("size_bytes"))),
            (tr("实例数", "Instances"), count),
            (tr("合计容量", "Total size"), size(c.get("total_bytes"))),
            (tr("组相联度", "Associativity"), unit(c.get("ways"), tr(" 路", "-way"))),
            (tr("缓存行", "Cache line size"), size(c.get("line_bytes"))),
            (tr("组数", "Sets"), c.get("sets")),
            (tr("写入策略", "Write policy"), _description(c.get("write_policy"))),
            (tr("分配策略", "Allocation policy"), _description(c.get("allocation_policy"))),
            (
                tr("共享线程", "Shared by threads")
                if c.get("sharing_complete", True)
                else tr("已知共享线程", "Known sharing threads"),
                groups,
            ),
        )
    return page


def mainboard(data, system):
    device, board, bios, box = (data.get(k, {}) for k in ("system", "board", "bios", "chassis"))
    page = Page(
        device.get("product") or board.get("name") or tr("主板与固件", "Motherboard and firmware"),
        join(device.get("vendor"), device.get("family"), _description(box.get("type"))),
    )
    page.add(
        tr("整机与主板", "System and motherboard"),
        (tr("产品版本", "Product version"), device.get("version")),
        (tr("兼容设备", "Compatible devices"), _description(device.get("compatible"))),
        (tr("主板制造商", "Board manufacturer"), board.get("vendor")),
        (tr("主板型号", "Board model"), board.get("name")),
        (tr("硬件版本", "Hardware version"), board.get("version")),
        (tr("主板类型", "Board type"), _description(board.get("type"))),
    )
    page.add(
        tr("BIOS 与启动", "BIOS and boot"),
        (tr("固件厂商", "Firmware vendor"), bios.get("vendor")),
        (tr("BIOS 版本", "BIOS version"), bios.get("version")),
        (tr("发布日期", "Release date"), bios.get("date")),
        (tr("固件修订版", "Firmware revision"), bios.get("release")),
        (tr("嵌入式控制器", "Embedded controller"), bios.get("ec_release")),
        (tr("ROM 容量", "ROM size"), mib(bios.get("rom_mib"))),
        (tr("SMBIOS 版本", "SMBIOS version"), bios.get("smbios")),
        (tr("启动方式", "Boot mode"), "UEFI" if bios.get("uefi") else system.get("boot")),
        (tr("安全启动", "Secure Boot"), yes(bios.get("secure_boot"))),
    )
    for chip in data.get("chipsets", []):
        role = {
            "host_bridge": tr("主桥", "Host bridge"),
            "isa_bridge": tr("芯片组", "Chipset"),
            "smbus": tr("系统管理总线", "System management bus"),
        }.get(chip.get("role"), tr("芯片组", "Chipset"))
        code = ":".join(filter(None, [chip.get("vendor_id"), chip.get("device_id")]))
        page.add(
            role,
            (tr("厂商", "Vendor"), chip.get("vendor")),
            (tr("型号", "Model"), chip.get("model")),
            (tr("PCI 标识", "PCI ID"), code),
            (tr("修订版", "Revision"), chip.get("revision")),
        )
    for p in data.get("processors", []):
        page.add(
            join(tr("处理器插槽", "CPU socket"), p.get("socket")),
            (tr("状态", "Status"), _description(p.get("status"))),
            (tr("接口类型", "Socket type"), _description(p.get("upgrade"))),
            (tr("型号", "Model"), p.get("version")),
            (tr("固件报告频率", "Frequency reported by firmware"), _mhz(p.get("current_mhz"))),
            (tr("固件最高频率", "Maximum frequency reported by firmware"), _mhz(p.get("max_mhz"))),
            (tr("外部时钟", "External clock"), _mhz(p.get("external_mhz"))),
            (tr("启用核心数", "Enabled cores"), p.get("enabled_cores")),
            (tr("线程数", "Threads"), p.get("threads")),
        )
    if not page.sections:
        page.subtitle = tr("系统未提供可读取的主板信息。", "No motherboard information available.")
    return page


def memory(data, item, usage):
    modules = data.get("modules", [])
    n = sum(m.get("present", bool(m.get("mib"))) is True for m in modules)
    page = Page(
        tr("内存与插槽", "Memory and slots"),
        join(
            tr("已安装 {} 条", "{} module installed" if n == 1 else "{} modules installed").format(n)
            if n
            else None,
            None if modules else tr("暂无内存条信息。", "No memory module information available."),
        ),
        (
            (tr("已安装", "Installed"), mib(data.get("total_mib"))),
            (tr("系统总量", "System total"), size(usage.get("total"))),
            (tr("正在使用", "In use"), size(usage.get("used"))),
            (tr("可用", "Available"), size(usage.get("available"))),
        ),
    )
    timing = data.get("memory_timing") or {}
    channels = timing.get("channels") or []
    if channels:
        for channel in channels:
            primary = [channel.get(key) for key in ("tcl", "trcd", "trp", "tras")]
            page.add(
                tr(
                    "运行时序 · 控制器 {} · 通道 {}", "Current timings · Controller {} · Channel {}"
                ).format(channel.get("controller"), channel.get("channel")),
                (tr("来源", "Source"), tr("Intel 内存控制器", "Intel memory controller")),
                (
                    tr("主时序", "Primary timings"),
                    "-".join(map(str, primary)) if all(v is not None for v in primary) else None,
                ),
                ("tCL", channel.get("tcl")),
                ("tRCD", channel.get("trcd")),
                ("tRP", channel.get("trp")),
                ("tRAS", channel.get("tras")),
                ("tCWL", channel.get("tcwl")),
            )
    else:
        page.add(
            tr("运行时序", "Current timings"),
            (tr("读取状态", "Status"), tr("当前无法读取", "Currently unavailable")),
        )
    saved = data.get("firmware_memory") or {}
    if saved.get("status") == "matched":
        values = saved.get("values") or {}
        page.add(
            tr("BIOS 保存的时序", "Timings saved in BIOS"),
            *(
                (label, tr("自动", "Automatic") if values.get(key) == 0 else values.get(key))
                for key, label in (
                    ("tcl", "tCL"),
                    ("trcd_rp", "tRCD/tRP"),
                    ("tras", "tRAS"),
                    ("tcwl", "tCWL"),
                )
                if key in values
            ),
        )
    if item:
        m = item
        source = {"udev": "udev", "dmi": "SMBIOS"}.get(m.get("source"))
        page.add(
            join(m.get("slot") or tr("内存条", "Memory module"), m.get("bank")),
            (
                tr("插槽状态", "Slot status"),
                {True: tr("已安装", "Installed"), False: tr("空置", "Empty")}.get(
                    m.get("present", True if m.get("mib") else None), tr("未知", "Unknown")
                ),
            ),
            (tr("制造商", "Manufacturer"), m.get("manufacturer_name") or m.get("manufacturer")),
            (
                tr("厂商标识", "Manufacturer ID"),
                m.get("manufacturer")
                if m.get("manufacturer_name") and m.get("manufacturer_name") != m.get("manufacturer")
                else None,
            ),
            (tr("部件编号", "Part number"), m.get("part_number")),
            (tr("容量", "Capacity"), mib(m.get("mib"))),
            (
                tr("类型", "Type"),
                join(m.get("type"), m.get("form"), m.get("technology"), _description(m.get("detail"))),
            ),
            (tr("标称速率", "Rated speed"), _mt(m.get("rated_mt"))),
            (tr("配置速率", "Configured speed"), _mt(m.get("mt"))),
            (
                tr("DDR 时钟（估算）", "Estimated DDR clock"),
                _mhz(m["mt"] / 2) if m.get("mt") and "DDR" in (m.get("type") or "").upper() else None,
            ),
            (tr("工作电压", "Operating voltage"), unit(m.get("mv"), " mV")),
            (tr("最低电压", "Minimum voltage"), unit(m.get("min_mv"), " mV")),
            (tr("最高电压", "Maximum voltage"), unit(m.get("max_mv"), " mV")),
            (tr("秩数", "Ranks"), m.get("rank")),
            (tr("数据位宽", "Data width"), unit(m.get("width"), tr(" 位", " bits"))),
            (tr("总位宽", "Total width"), unit(m.get("total_width"), tr(" 位", " bits"))),
            (tr("工作模式", "Operating mode"), _description(m.get("operating_mode"))),
            (tr("数据来源", "Source"), source),
        )
    for i, a in enumerate(data.get("arrays", []), 1):
        page.add(
            join(tr("内存阵列 {}", "Memory array {}").format(i), _description(a.get("use"))),
            (tr("位置", "Location"), _description(a.get("location"))),
            (tr("插槽数量", "Slots"), a.get("slots")),
            (tr("固件报告的最大容量", "Maximum capacity reported by firmware"), mib(a.get("max_mib"))),
            (tr("错误校正", "Error correction"), _description(a.get("ecc"))),
        )
    return page


def graphics(g, *, peak=None):
    if not g:
        return Page(tr("显卡", "GPU"), tr("未检测到显卡。", "No GPU detected."))
    vram = g.get("vram_mib") or g.get("memory_total")
    page = Page(
        g.get("device_name") or g.get("name") or g.get("model") or tr("显卡", "GPU"),
        join(g.get("architecture"), _description(g.get("state"))),
        (
            (tr("核心频率", "Core frequency"), _mhz(g.get("mhz"))),
            (tr("负载", "Load"), unit(g.get("load"), "%", 1)),
            (tr("温度", "Temperature"), unit(g.get("temp"), " °C", 0)),
            (tr("当前功耗", "Power draw"), unit(g.get("watts"), " W", 2)),
        ),
    )
    page.add(
        tr("运行状态", "Status"),
        (tr("性能状态", "Performance state"), g.get("pstate")),
        (tr("生效功率上限", "Enforced power limit"), unit(g.get("power_limit_enforced"), " W", 2)),
        (tr("默认功率上限", "Default power limit"), unit(g.get("power_limit_default"), " W", 2)),
        (
            tr("驱动报告的最高功率上限", "Maximum reported power limit"),
            unit(g.get("power_limit_max"), " W", 2),
        ),
        (tr("活跃时间占比", "Active time"), unit(g.get("active_pct"), "%", 1)),
        (tr("本次最高温度", "Peak temperature this session"), unit(peak, " °C")),
        (tr("风扇转速", "Fan speed"), unit(g.get("fan_pct"), "%")),
    )
    page.add(
        tr("显卡规格", "GPU specifications"),
        (tr("厂商", "Vendor"), g.get("vendor")),
        (tr("芯片", "Chip"), g.get("model")),
        (tr("芯片代号", "Chip codename"), g.get("asic_name")),
        (tr("计算单元", "Compute units"), g.get("compute_units")),
        (tr("执行单元", "Execution units"), g.get("execution_units")),
        (tr("子切片数", "Subslices"), g.get("subslices")),
        (tr("CUDA 核心", "CUDA cores"), g.get("cuda_cores")),
        (tr("流式多处理器", "Streaming multiprocessors"), g.get("streaming_multiprocessors")),
        (tr("指令集", "Instruction set"), g.get("isa")),
        (tr("驱动", "Driver"), join(g.get("driver"), g.get("driver_version"))),
        (tr("视频 BIOS", "Video BIOS"), g.get("vbios")),
    )
    page.add(
        tr("显存", "Video memory"),
        (tr("容量", "Capacity"), mib(vram)),
        (tr("已用", "Used"), mib(g.get("memory_used"))),
        (tr("类型", "Type"), g.get("vram_type")),
        (tr("制造商", "Manufacturer"), g.get("vram_vendor")),
        (tr("位宽", "Bus width"), unit(g.get("vram_bit_width"), tr(" 位", " bits"))),
        (tr("频率", "Frequency"), _mhz(g.get("memory_mhz"))),
        (tr("显存负载", "Memory load"), unit(g.get("memory_load"), "%")),
        (
            tr("占用率", "Memory usage"),
            unit(g.get("memory_used") / vram * 100, "%", 1)
            if vram and g.get("memory_used") is not None
            else None,
        ),
    )
    page.add(
        tr("PCI 与传输接口", "PCI and bus interface"),
        (tr("PCI 地址", "PCI address"), g.get("pci")),
        (tr("设备标识", "Device ID"), g.get("pci_id")),
        (tr("修订版", "Revision"), g.get("revision")),
        (tr("子系统", "Subsystem"), join(g.get("subvendor"), g.get("subsystem"))),
        (tr("子系统标识", "Subsystem ID"), g.get("subsystem_id")),
        (tr("当前连接", "Current link"), g.get("pcie_current")),
        (tr("设备最大规格", "Maximum link"), g.get("pcie_max")),
        ("Resizable BAR", yes(g.get("resizable_bar"))),
    )
    page.add(
        tr("图形与计算接口", "Graphics and compute APIs"),
        ("Vulkan", g.get("vulkan_version")),
        (
            tr("Vulkan 驱动", "Vulkan driver"),
            join(g.get("vulkan_driver"), g.get("vulkan_driver_version")),
        ),
        (
            tr("硬件光线追踪管线", "Hardware ray tracing pipeline"),
            {True: tr("支持", "Supported"), False: tr("未报告支持", "Support not reported")}.get(
                g.get("ray_tracing")
            ),
        ),
        ("OpenCL", g.get("opencl_version")),
        (tr("OpenCL 计算单元", "OpenCL compute units"), g.get("opencl_compute_units")),
    )
    return page


def uptime(seconds):
    if seconds is not None:
        days, t = divmod(int(seconds), 86400)
        hours, t = divmod(t, 3600)
        minutes, secs = divmod(t, 60)
        return (
            _count(days, " 天 ", " day ", " days ") if days else ""
        ) + f"{hours:02d}:{minutes:02d}:{secs:02d}"


def operating(system, usage):
    page = Page(
        tr("系统信息", "System information"),
        join(system.get("name"), system.get("kernel"), system.get("machine")),
    )
    page.add(
        tr("运行环境", "Environment"),
        (tr("系统版本", "System version"), system.get("os_version")),
        (tr("软件包管理器", "Package manager"), system.get("package_manager")),
        (tr("软件包管理器版本", "Package manager version"), system.get("package_manager_version")),
        (tr("内核版本", "Kernel version"), system.get("kernel_version")),
        (tr("桌面环境", "Desktop"), system.get("desktop")),
        (tr("桌面环境版本", "Desktop version"), system.get("desktop_version")),
        (tr("显示协议", "Display protocol"), _description(system.get("session"))),
        (tr("虚拟终端", "Virtual terminal"), system.get("terminal")),
        (tr("运行时间", "Uptime"), uptime(usage.get("uptime"))),
        (
            tr("平均负载（1、5、15 分钟）", "Load average (1, 5, 15 min)"),
            "   /   ".join(f"{v:.2f}" for v in usage.get("loadavg", [])),
        ),
        (tr("内存页大小", "Page size"), size(system.get("page_size"))),
    )
    page.add(
        tr("物理内存", "Physical memory"),
        *(
            (label, size(usage.get(key)))
            for key, label in (
                ("total", tr("系统总量", "System total")),
                ("used", tr("已用", "Used")),
                ("available", tr("可用", "Available")),
                ("free", tr("空闲", "Free")),
                ("buffers", tr("缓冲区", "Buffers")),
                ("cache", tr("缓存与可回收对象", "Cache and reclaimable objects")),
                ("shared", tr("共享内存", "Shared memory")),
                ("dirty", tr("待写回数据", "Dirty pages")),
            )
        ),
    )
    page.add(
        tr("交换空间", "Swap"),
        *(
            (label, size(usage.get(key)))
            for key, label in (
                ("swap", tr("总量", "Total")),
                ("swap_used", tr("已用", "Used")),
                ("swap_free", tr("空闲", "Free")),
                ("zswap", tr("压缩池", "Compressed pool")),
                ("zswapped", tr("压缩前数据", "Uncompressed size")),
            )
        ),
    )
    return page


_BATTERY_STATES = {
    "Full": tr("已充满", "Full"),
    "Charging": tr("正在充电", "Charging"),
    "Discharging": tr("正在放电", "Discharging"),
    "Not charging": tr("未充电", "Not charging"),
    "Unknown": tr("充电状态未知", "Unknown charging state"),
}
_GOVERNORS = {
    "performance": tr("性能", "Performance"),
    "powersave": tr("节能", "Power saving"),
    "schedutil": tr("随调度负载调节", "Scheduler-based"),
    "ondemand": tr("按需调节", "On demand"),
    "conservative": tr("逐步调节", "Conservative"),
    "userspace": tr("由用户空间控制", "Userspace"),
}
_PLATFORM_PROFILES = {
    "low-power": tr("低功耗", "Low power"),
    "cool": tr("低温", "Cool"),
    "quiet": tr("安静", "Quiet"),
    "balanced": tr("均衡", "Balanced"),
    "balanced-performance": tr("均衡偏重性能", "Balanced performance"),
    "performance": tr("高性能", "High performance"),
    "custom": tr("自定义", "Custom"),
}
_FAN_LABELS = {
    "cpu fan": tr("处理器风扇", "CPU fan"),
    "gpu fan": tr("显卡风扇", "GPU fan"),
    "system fan": tr("系统风扇", "System fan"),
    "chassis fan": tr("机箱风扇", "Chassis fan"),
}


def _reading(data, key, label, unit, digits=0):
    value = data.get(key)
    if value is None:
        return None
    return f"{label} {value:.{digits}f}{unit}"


def _enum_list(value, names):
    items = (item.strip() for item in (value or "").split(","))
    return tr("、", ", ").join(names.get(item, item) for item in items if item)


def power(data):
    ac = {True: tr("外接电源供电", "AC power"), False: tr("电池供电", "Battery power")}.get(
        data.get("ac")
    )
    batteries = data.get("batteries") or []
    fans = data.get("fans") or []
    cpu = data.get("cpu") or {}
    page = Page(
        tr("电源与散热", "Power and cooling"),
        join(ac, _enum_list(cpu.get("platform_profile"), _PLATFORM_PROFILES)),
    )
    for battery in batteries:
        state = battery.get("status")
        status = _BATTERY_STATES.get(state, state or tr("充电状态未知", "Unknown charging state"))
        remaining = None
        seconds = battery.get("seconds")
        if seconds is not None and seconds >= 0 and state in ("Charging", "Discharging"):
            hours, minutes = divmod(int(seconds // 60), 60)
            remaining = (tr("{} 小时 ", "{} h ").format(hours) if hours else "") + (
                tr("{} 分钟", "{} min").format(minutes)
                if hours or minutes
                else tr("不足 1 分钟", "Less than 1 min")
            )
        page.add(
            join(tr("电池", "Battery"), battery.get("name")),
            (tr("当前状态", "Status"), join(status, unit(battery.get("percent"), "%"))),
            (
                tr("预计充满还需", "Time to full")
                if state == "Charging"
                else tr("预计可用时间", "Time remaining"),
                remaining,
            ),
            (tr("电压", "Voltage"), unit(battery.get("volts"), " V", 2)),
            (tr("电流", "Current"), unit(battery.get("amps"), " A", 2)),
            (tr("功率", "Power"), unit(battery.get("watts"), " W", 2)),
            (tr("剩余能量", "Remaining energy"), unit(battery.get("wh"), " Wh", 1)),
            (tr("满充容量", "Full charge capacity"), unit(battery.get("full_wh"), " Wh", 1)),
            (tr("设计容量", "Design capacity"), unit(battery.get("design_wh"), " Wh", 1)),
            (tr("容量损耗", "Battery wear"), unit(battery.get("wear"), "%", 1)),
            (tr("循环次数", "Cycle count"), unit(battery.get("cycles"), tr(" 次", ""))),
            (
                tr("充电阈值", "Charge thresholds"),
                join(
                    _reading(battery, "charge_start", tr("开始充电", "Start at"), "%"),
                    _reading(battery, "charge_end", tr("停止充电", "Stop at"), "%"),
                ),
            ),
        )
    readings = []
    for fan in fans:
        name = fan.get("name") or tr("风扇", "Fan")
        title = _FAN_LABELS.get(name.lower(), name)
        if name.startswith("fan") and name[3:].isdigit():
            title = tr("风扇 {}（{}）", "Fan {} ({})").format(name[3:], name)
        readings.append(
            (
                title,
                join(
                    unit(fan.get("rpm"), " RPM") or tr("当前转速不可用", "Speed unavailable"),
                    _reading(fan, "max_rpm", tr("最高", "Max"), " RPM"),
                    fan.get("source"),
                ),
            )
        )
    page.add(tr("风扇", "Fans"), *readings)
    page.add(
        tr("处理器电源管理", "CPU power management"),
        (tr("调频策略", "Frequency governor"), _enum_list(cpu.get("governor"), _GOVERNORS)),
        (
            tr("能效偏好（EPP）", "Energy performance preference (EPP)"),
            _enum_list(cpu.get("epp"), EPP),
        ),
        (tr("调频驱动", "Frequency driver"), cpu.get("driver")),
        (
            tr("策略频率范围", "Policy frequency range"),
            join(
                _reading(cpu, "min_mhz", tr("下限", "Min"), " MHz"),
                _reading(cpu, "max_mhz", tr("上限", "Max"), " MHz"),
            ),
        ),
        (tr("睿频", "Turbo boost"), yes(cpu.get("turbo"))),
    )
    if not page.sections and not page.subtitle:
        page.subtitle = tr("系统未提供电源或散热读数。", "No power or cooling readings available.")
    return page
