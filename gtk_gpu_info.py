"""将 LACT 的显卡信息转换为只读 GTK4 详情。"""

import math
from functools import partial

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango  # noqa: E402

from gtk_style import SECTION_GAP, Fields, reading  # noqa: E402
from i18n import tr  # noqa: E402

_MISSING = "—"
_EMPTY = tr("此设备没有提供此类别的数据。", "This device has no data for this category.")
_PAGE_SIZE = 12

_ENUMS = {
    "auto": tr("自动", "Automatic"),
    "adaptive": tr("自适应", "Adaptive"),
    "prefermaximumperformance": tr("优先最高性能", "Prefer maximum performance"),
    "preferconsistentperformance": tr("优先稳定性能", "Prefer consistent performance"),
    "low": tr("低性能", "Low performance"),
    "high": tr("高性能", "High performance"),
    "manual": tr("手动", "Manual"),
    "profilestandard": tr("标准性能", "Standard performance"),
    "profileminsclk": tr("最低核心频率", "Minimum core clock"),
    "profileminmclk": tr("最低显存频率", "Minimum VRAM clock"),
    "profilepeak": tr("峰值性能", "Peak performance"),
    "profileexit": tr("退出性能方案", "Exit performance profile"),
    "perfdeterminism": tr("确定性性能", "Deterministic performance"),
    "static": tr("固定转速", "Fixed speed"),
    "curve": tr("温度曲线", "Temperature curve"),
    "configurablefancontrol": tr("可调节风扇", "Adjustable fan control"),
    "dumpablevbios": tr("可导出 VBIOS", "VBIOS export"),
    "haspmfw": tr("支持电源管理固件调节", "Power management firmware controls"),
    "autofanthreshold": tr("支持自动风扇温度阈值", "Automatic fan temperature threshold"),
    "graphics": tr("图形", "Graphics"),
    "compute": tr("计算", "Compute"),
    "memory": tr("显存", "VRAM"),
    "encode": tr("编码", "Encode"),
    "decode": tr("解码", "Decode"),
    "sleep": tr("休眠", "Sleep"),
    "hdmi": "HDMI",
    "dvi": "DVI",
    "vga": "VGA",
    "displayport": "DisplayPort",
    "other": tr("其他", "Other"),
    "bootupdefault": tr("启动默认", "Boot default"),
    "3dfullscreen": tr("全屏 3D", "Fullscreen 3D"),
    "window3d": tr("窗口 3D", "Windowed 3D"),
    "powersaving": tr("节能", "Power saving"),
    "video": tr("视频", "Video"),
    "vr": tr("虚拟现实", "Virtual reality"),
    "custom": tr("自定义", "Custom"),
    "data": tr("数据", "Data"),
    "instruction": tr("指令", "Instruction"),
    "cpu": "CPU",
    "gcn": "GCN",
    "rdna": "RDNA",
    "amd": "AMD",
    "intel": "Intel",
    "nvidia": "NVIDIA",
}

_SENSORS = {
    "edge": tr("核心边缘", "GPU edge"),
    "junction": tr("核心热点", "GPU hotspot"),
    "gpu": tr("GPU 核心", "GPU core"),
    "gpu hotspot": tr("GPU 热点", "GPU hotspot"),
    "hotspot": tr("GPU 热点", "GPU hotspot"),
    "mem": tr("显存", "VRAM"),
    "vram": tr("显存", "VRAM"),
    "mctrl": tr("显存控制器", "VRAM controller"),
    "pcie": "PCIe",
    "pkg": tr("封装", "Package"),
    "skin": tr("外壳", "Case"),
    "soc": "SoC",
    "northbridge": tr("北桥", "Northbridge"),
    "vrgfx": tr("核心供电", "GPU voltage regulator"),
    "vrmem": tr("显存供电", "VRAM voltage regulator"),
    "vrsoc": tr("SoC 供电", "SoC voltage regulator"),
    "display": tr("显示引擎", "Display engine"),
    "video": tr("视频引擎", "Video engine"),
    "host": tr("主机接口", "Host interface"),
    "sm": tr("流式多处理器（SM）", "Streaming multiprocessor (SM)"),
}

_THROTTLE = {
    "SW_POWER_CAP": tr("软件功率限制", "Software power limit"),
    "SW_THERMAL_SLOWDOWN": tr("软件温度限制", "Software thermal limit"),
    "HW_SLOWDOWN": tr("硬件降频", "Hardware slowdown"),
    "HW_THERMAL_SLOWDOWN": tr("硬件温度限制", "Hardware thermal limit"),
    "HW_POWER_BRAKE_SLOWDOWN": tr("外部供电限制", "External power limit"),
    "APPLICATIONS_CLOCKS_SETTING": tr("应用频率设置", "Application clock settings"),
    "SYNC_BOOST": tr("同步加速", "Sync Boost"),
    "DISPLAY_CLOCK_SETTING": tr("显示频率设置", "Display clock settings"),
    "pl1": tr("持续功率限制（PL1）", "Sustained power limit (PL1)"),
    "pl2": tr("短时功率限制（PL2）", "Short-term power limit (PL2)"),
    "pl4": tr("瞬时功率限制（PL4）", "Peak power limit (PL4)"),
    "thermal": tr("温度限制", "Thermal limit"),
    "prochot": tr("处理器高温", "Processor overheating"),
    "vr_thermalert": tr("供电模块温度限制", "Voltage regulator thermal limit"),
}

_HEURISTICS = {
    "FPS": (tr("帧率", "Frame rate"), "fps"),
    "MinFreqType": (tr("最低频率类型", "Minimum frequency type"), ""),
    "MinActiveFreqType": (tr("最低活动频率类型", "Minimum active frequency type"), ""),
    "MinActiveFreq": (tr("最低活动频率", "Minimum active frequency"), "MHz"),
    "BoosterFreqType": (tr("加速频率类型", "Boost frequency type"), ""),
    "BoosterFreq": (tr("加速频率", "Boost frequency"), "MHz"),
    "ActiveHystLimit": (tr("活动滞后阈值", "Active hysteresis limit"), ""),
    "IdleHystLimit": (tr("空闲滞后阈值", "Idle hysteresis limit"), ""),
    "PD_Data_limit_c": (tr("PD 控制上限系数", "PD control limit coefficient"), ""),
    "PD_Data_error_coeff": (tr("PD 控制误差系数", "PD control error coefficient"), ""),
    "PD_Data_error_rate_coeff": (tr("PD 控制误差变化率系数", "PD control error rate coefficient"), ""),
    "SCLK_UP_HYST": (tr("核心升频滞后", "Core clock upshift hysteresis"), ""),
    "SCLK_DOWN_HYST": (tr("核心降频滞后", "Core clock downshift hysteresis"), ""),
    "SCLK_ACTIVE_LEVEL": (tr("核心活动档位", "Active core level"), ""),
    "MCLK_UP_HYST": (tr("显存升频滞后", "VRAM clock upshift hysteresis"), ""),
    "MCLK_DOWN_HYST": (tr("显存降频滞后", "VRAM clock downshift hysteresis"), ""),
    "MCLK_ACTIVE_LEVEL": (tr("显存活动档位", "Active VRAM level"), ""),
    "BUSY_SET_POINT": (tr("目标繁忙程度", "Target utilization"), ""),
    "USE_RLC_BUSY": (tr("使用 RLC 繁忙状态", "Use RLC busy status"), ""),
    "MIN_ACTIVE_LEVEL": (tr("最低活动档位", "Minimum active level"), ""),
}


def _dict(value):
    return value if isinstance(value, dict) else {}


def _list(value):
    return value if isinstance(value, list) else []


def _text(value):
    if value is None or value == "":
        return _MISSING
    if isinstance(value, bool):
        return tr("是", "Yes") if value else tr("否", "No")
    if isinstance(value, list):
        return tr("、", ", ").join(map(_text, value)) or _MISSING
    if isinstance(value, dict):
        return (
            tr("，", ", ").join(tr("{}：{}", "{}: {}").format(k, _text(v)) for k, v in value.items())
            or _MISSING
        )
    return str(value)


def format_enum(value):
    """翻译 LACT 枚举，保留无法识别的名称。"""
    if isinstance(value, str):
        return _ENUMS.get(value.replace("_", "").casefold(), _text(value))
    return _text(value)


def format_throttle(name):
    return _THROTTLE.get(name, name)


def format_unit(value, unit, *, scale=1):
    """乘以 scale 并附加单位。空值显示为短横线。"""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return _text(value)
    number = value if scale == 1 else value * scale
    if isinstance(number, float):
        if not math.isfinite(number):
            return _MISSING
        number = f"{number:.3f}".rstrip("0").rstrip(".")
        if number == "-0":
            number = "0"
    return f"{number} {unit}" if unit else str(number)


def format_bytes(value):
    """以 IEC 二进制单位显示字节数。"""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return _text(value)
    for power, unit in ((4, "TiB"), (3, "GiB"), (2, "MiB"), (1, "KiB")):
        if abs(value) >= 1024**power:
            return format_unit(value, unit, scale=1 / 1024**power)
    return format_unit(value, "B")


_mhz = partial(format_unit, unit="MHz")
_mv = partial(format_unit, unit="mV")
_watts = partial(format_unit, unit="W")
_temp = partial(format_unit, unit="°C")
_pct = partial(format_unit, unit="%")
_fraction = partial(format_unit, unit="%", scale=100)
_pwm = partial(format_unit, unit="%", scale=100 / 255)
_rpm = partial(format_unit, unit="rpm")
_ms = partial(format_unit, unit="ms")
_mbps = partial(format_unit, unit="Mb/s")


def _enabled(value):
    if isinstance(value, bool):
        return tr("已启用", "Enabled") if value else tr("已禁用", "Disabled")
    return _text(value)


def _supported(value):
    if isinstance(value, bool):
        return tr("支持", "Supported") if value else tr("不支持", "Unsupported")
    return _text(value)


def _enums(values):
    return tr("、", ", ").join(map(format_enum, _list(values))) or _text(values)


def format_sensor(value):
    """返回 LACT 传感器的可读名称。"""
    if not isinstance(value, str):
        return _text(value)
    name = value.casefold()
    if name.startswith("vram_ch_"):
        return tr("显存通道 {}", "VRAM channel {}").format(name.removeprefix("vram_ch_"))
    return _SENSORS.get(name, _text(value))


def _range_text(value, display):
    if isinstance(value, dict):
        low, high = value.get("min"), value.get("max")
    elif isinstance(value, list) and len(value) == 2:
        low, high = value
    else:
        return _text(value)
    return (
        _MISSING
        if low is None and high is None
        else tr("{} ～ {}", "{} to {}").format(display(low), display(high))
    )


def _state_id(value):
    if isinstance(value, dict) and "Index" in value:
        return _text(value["Index"])
    return format_enum(value)


def _numeric_items(data):
    def key(item):
        name = item[0]
        return (
            (0, int(name)) if name.lstrip("-").isascii() and name.lstrip("-").isdigit() else (1, name)
        )

    return sorted(_dict(data).items(), key=key)


def _entries(value, path=""):
    """保留驱动新增的字段，并展开层级以便逐项阅读。"""
    if isinstance(value, (dict, list)) and value:
        items = value.items() if isinstance(value, dict) else enumerate(value, 1)
        for key, item in items:
            name = str(key)
            if isinstance(value, list):
                name = tr("第 {} 项", "Item {}").format(key)
            yield from _entries(item, f"{path} / {name}" if path else name)
    else:
        yield path, _text(value)


def _label(text="", *, dim=False):
    return reading(
        Gtk.Label(
            label=text,
            xalign=0,
            yalign=0,
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            selectable=True,
            css_classes=["dim-label"] if dim else [],
        )
    )


class _Table(Gtk.Box):
    """每次仅创建当前页的单元格，随主页面滚动。"""

    def __init__(self, headers, rows, *, search=False, expand=(0,)):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.headers = headers
        self.rows = rows
        self.visible_rows = rows
        self.page = 0
        self.query = ""
        self.cells = []

        if search and len(rows) > _PAGE_SIZE:
            entry = Gtk.SearchEntry(placeholder_text=tr("按名称搜索", "Search by name"))
            entry.connect("notify::text", self._filter)
            self.append(entry)

        self.pager = Gtk.Box(spacing=6)
        self.previous = Gtk.Button(label=tr("上一页", "Previous"))
        self.next_page = Gtk.Button(label=tr("下一页", "Next"))
        self.position = Gtk.Label(hexpand=True)
        self.previous.connect("clicked", self._turn, -1)
        self.next_page.connect("clicked", self._turn, 1)
        self.pager.append(self.previous)
        self.pager.append(self.position)
        self.pager.append(self.next_page)
        self.append(self.pager)
        self.grid = Gtk.Grid(
            column_spacing=10,
            row_spacing=8,
            margin_start=12,
            margin_end=12,
            margin_top=10,
            margin_bottom=10,
        )
        card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, css_classes=["card"])
        card.append(self.grid)
        self.append(card)

        for column, title in enumerate(headers):
            label = _label(title, dim=True)
            label.set_hexpand(column in expand)
            self.grid.attach(label, column, 0, 1, 1)
        self.grid.attach(Gtk.Separator(hexpand=True), 0, 1, len(headers), 1)
        self._render()

    def set_rows(self, rows):
        if rows != self.rows:
            self.rows = rows
            self._render()

    def _filter(self, entry, _property):
        self.query = entry.get_text().strip().casefold()
        self.page = 0
        self._render()

    def _turn(self, _button, step):
        page = self.page + step
        if 0 <= page and page * _PAGE_SIZE < len(self.visible_rows):
            self.page = page
            self._render()

    def _render(self):
        self.visible_rows = (
            [row for row in self.rows if self.query in row[0].casefold()] if self.query else self.rows
        )
        count = len(self.visible_rows)
        self.page = min(self.page, max(0, (count - 1) // _PAGE_SIZE))
        first = self.page * _PAGE_SIZE
        end = min(first + _PAGE_SIZE, count)
        self.pager.set_visible(len(self.rows) > _PAGE_SIZE)
        position = (
            tr("第 {}–{} 项，共 {} 项", "{}–{} of {}").format(first + 1, end, count)
            if count
            else tr("没有匹配的项目", "No matches")
        )
        if self.position.get_text() != position:
            self.position.set_text(position)
        self.previous.set_sensitive(first > 0)
        self.next_page.set_sensitive(end < count)

        while len(self.cells) > end - first:
            for cell in self.cells.pop():
                self.grid.remove(cell)
        for row, values in enumerate(self.visible_rows[first:end]):
            if row == len(self.cells):
                cells = [_label(text) for text in values]
                self.cells.append(cells)
                for column, cell in enumerate(cells):
                    self.grid.attach(cell, column, row + 2, 1, 1)
            else:
                for cell, text in zip(self.cells[row], values, strict=True):
                    if cell.get_text() != text:
                        cell.set_text(text)


def _line(values):
    return "\t".join(value.replace("\t", " ").replace("\r", " ").replace("\n", " ") for value in values)


class _TableGroup(Adw.PreferencesGroup):
    def __init__(self, title, headers, rows, **kwargs):
        super().__init__(title=title)
        self.table = _Table(headers, rows, **kwargs)
        self.add(self.table)

    def text(self):
        table = self.table
        if not table.visible_rows:
            return ""
        title = self.get_title()
        if table.query:
            title = title.removesuffix(tr("（{} 项）", " ({})").format(len(table.rows))) + tr(
                "（匹配 {} 项）", " ({} matched)"
            ).format(len(table.visible_rows))
        return "\n".join([title, _line(table.headers), *map(_line, table.visible_rows)])


class DeviceInfo(Gtk.Box):
    """显示单个详情类别。由调用方在 GTK 主线程传入 LACT 响应。"""

    def __init__(self):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP, hexpand=True)
        self._stat_groups = None
        self._stat_order = []
        self._stat_empty = _label(_EMPTY, dim=True)

    def text(self):
        """按显示顺序复制普通条目以及每张表中符合当前筛选条件的全部行。"""
        groups = (group.text() for group in self if isinstance(group, (Fields, _TableGroup)))
        return "\n\n".join(filter(None, groups))

    def clear(self):
        """移除当前类别的所有内容。"""
        self._stat_groups = None
        self._stat_order.clear()
        while (child := self.get_first_child()) is not None:
            self.remove(child)

    def show_data(self, key, value):
        """替换所显示的类别和内容。"""
        self.clear()
        if key == "stats":
            self._stat_groups = {}
            self.update_stats(value)
            return
        renderer = {
            "info": self._info,
            "states": self._states,
            "clocks": self._clocks,
            "config": self._config,
            "device_api_info": self._apis,
            "displays_info": self._displays,
            "process_list": self._processes,
            "device_power_profile_modes": self._modes,
        }.get(key)
        if value:
            if renderer is not None and isinstance(value, dict):
                renderer(value)
            else:
                self._extras(tr("设备数据", "Device data"), value)
        if self.get_first_child() is None:
            self.append(_label(_EMPTY, dim=True))

    def update_stats(self, stats):
        """在实时传感器类别可见时更新读数，保留现有控件和当前表格页。"""
        if self._stat_groups is None:
            return
        self._stat_order.clear()
        self._stats(_dict(stats))
        obsolete = self._stat_groups.keys() - set(self._stat_order)
        for key in obsolete:
            group = self._stat_groups.pop(key)
            self.remove(group)
        if self._stat_order:
            if self._stat_empty.get_parent() is self:
                self.remove(self._stat_empty)
            previous = None
            for key in self._stat_order:
                group = self._stat_groups[key]
                if group.get_prev_sibling() is not previous:
                    self.reorder_child_after(group, previous)
                previous = group
        elif self._stat_empty.get_parent() is None:
            self.append(self._stat_empty)

    def _fields(self, title, data, *fields):
        values = []
        for key, label, *formatter in fields:
            if key in data:
                display = formatter[0] if formatter else _text
                values.append((label, display(data[key])))
        if values:
            key = (title, "fields")
            group = self._stat_group(key)
            if group is None:
                group = Fields(title)
                self._add_group(key, group)
            group.set_values(values)

    def _table(self, title, headers, rows, **kwargs):
        rows = list(rows)
        if rows:
            key = (title, "table")
            group = self._stat_group(key)
            if group is None:
                self._add_group(key, _TableGroup(title, headers, rows, **kwargs))
            else:
                group.table.set_rows(rows)

    def _stat_group(self, key):
        if self._stat_groups is not None:
            self._stat_order.append(key)
            return self._stat_groups.get(key)
        return None

    def _add_group(self, key, group):
        self.append(group)
        if self._stat_groups is not None:
            self._stat_groups[key] = group

    def _extras(self, title, data, *seen):
        remaining = {k: v for k, v in data.items() if k not in seen} if isinstance(data, dict) else data
        if remaining:
            self._table(
                title, (tr("项目", "Item"), tr("值", "Value")), _entries(remaining), expand=(0, 1)
            )

    def _info(self, data):
        drm = _dict(data.get("drm_info"))
        self._fields(
            tr("驱动功能", "Driver features"),
            data,
            ("flags", tr("驱动声明的功能", "Reported features"), _enums),
        )
        self._fields(
            tr("芯片与显存", "GPU and VRAM"),
            drm,
            ("family_name", tr("芯片系列", "Chip family")),
            ("family_id", tr("芯片系列 ID", "Chip family ID")),
            ("vram_clock_ratio", tr("显存频率换算系数", "VRAM clock multiplier")),
            ("vram_max_bw", tr("最大带宽", "Maximum bandwidth"), partial(format_unit, unit="GiB/s")),
        )
        self._fields(
            tr("CPU 可访问显存", "CPU-accessible VRAM"),
            _dict(drm.get("memory_info")),
            ("cpu_accessible_total", tr("总容量", "Total"), format_bytes),
            ("cpu_accessible_used", tr("已用容量", "Used"), format_bytes),
        )
        cache = _dict(drm.get("cache_info"))
        self._fields(
            tr("GPU 缓存", "GPU cache"),
            _dict(cache.get("Nvidia")),
            ("l2", tr("二级缓存", "L2 cache"), format_bytes),
        )
        self._table(
            tr("GPU 缓存", "GPU cache"),
            (
                tr("级别", "Level"),
                tr("类型", "Type"),
                tr("单个容量", "Size per instance"),
                tr("实例数", "Instances"),
                tr("计算单元数", "Compute units"),
            ),
            (
                (
                    _text(info.get("level")),
                    _enums(info.get("types")),
                    format_bytes(info.get("size")),
                    _text(count),
                    _text(info.get("cu_count")),
                )
                for entry in _list(cache.get("Amd"))
                if isinstance(entry, list) and len(entry) == 2
                for info, count in [(_dict(entry[0]), entry[1])]
            ),
        )
        self._fields(
            tr("光栅输出单元（ROP）", "Render output units (ROPs)"),
            _dict(drm.get("rop_info")),
            ("unit_count", tr("单元数", "Units")),
            ("operations_count", tr("操作数", "Operations")),
            ("operations_factor", tr("每个单元的操作数", "Operations per unit")),
        )
        self._table(
            tr("AMD 硬件模块", "AMD hardware blocks"),
            (
                tr("模块", "Block"),
                tr("主版本", "Major version"),
                tr("次版本", "Minor version"),
                tr("队列数", "Queues"),
                tr("实例数", "Instances"),
            ),
            (
                tuple(
                    _text(block.get(k))
                    for k in ("ip_type", "version_major", "version_minor", "queues", "count")
                )
                for block in map(_dict, _list(drm.get("amd_ip_info")))
            ),
        )
        self._extras(
            tr("其他设备信息", "Other device information"),
            data,
            "driver",
            "vbios_version",
            "flags",
            "drm_info",
            "pci_info",
            "link_info",
            "vulkan_instances",
            "opencl_instances",
        )

    def _stats(self, data):
        self._fields(
            tr("性能模式", "Performance mode"),
            data,
            ("performance_level", tr("性能级别", "Performance level"), format_enum),
            (
                "active_power_mizer_mode",
                tr("当前 PowerMizer 模式", "Current PowerMizer mode"),
                format_enum,
            ),
            (
                "supported_power_mizer_modes",
                tr("支持的 PowerMizer 模式", "Supported PowerMizer modes"),
                _enums,
            ),
        )
        self._fields(
            tr("当前性能状态", "Active performance states"),
            _dict(data.get("active_power_states")),
            ("core", tr("核心", "Core"), _state_id),
            ("memory", tr("显存", "VRAM"), _state_id),
            ("pcie", "PCIe", _state_id),
        )

        clocks = _dict(data.get("clockspeed"))
        self._fields(
            tr("工作频率", "Clock speeds"),
            clocks,
            ("target_gpu_clockspeed", tr("目标核心频率", "Target core clock"), _mhz),
        )
        voltage = _dict(data.get("voltage"))
        self._fields(
            tr("工作电压", "Operating voltage"), voltage, ("gpu", tr("核心电压", "Core voltage"), _mv)
        )
        power = _dict(data.get("power"))
        self._fields(
            tr("功耗", "Power"),
            power,
            ("average", tr("平均功耗", "Average power"), _watts),
            ("cap_current", tr("当前功率上限", "Current power limit"), _watts),
            ("cap_default", tr("默认功率上限", "Default power limit"), _watts),
            ("cap_min", tr("最低可设功率上限", "Minimum power limit"), _watts),
            ("cap_max", tr("最高可设功率上限", "Maximum power limit"), _watts),
        )
        for title, source, fmt in (
            (tr("频率传感器", "Clock sensors"), clocks, _mhz),
            (tr("电压传感器", "Voltage sensors"), voltage, _mv),
            (tr("功耗传感器", "Power sensors"), power, _watts),
        ):
            self._table(
                title,
                (tr("传感器", "Sensor"), tr("读数", "Reading")),
                (
                    (format_sensor(name), fmt(value))
                    for name, value in _dict(source.get("sensors")).items()
                ),
            )
        self._fields(
            tr("共享内存", "Shared memory"),
            _dict(data.get("vram")),
            ("gtt_used", tr("GTT 内存已用", "GTT memory used"), format_bytes),
            ("gtt_total_usable", tr("GTT 内存可用容量", "Usable GTT memory"), format_bytes),
        )
        self._table(
            tr("温度传感器", "Temperature sensors"),
            (
                tr("传感器", "Sensor"),
                tr("当前", "Current"),
                tr("临界值", "Critical"),
                tr("临界滞回值", "Critical hysteresis"),
                tr("主要", "Primary"),
                tr("仅显示", "Display only"),
            ),
            (
                (
                    format_sensor(name),
                    _temp(item.get("current")),
                    _temp(item.get("crit")),
                    _temp(item.get("crit_hyst")),
                    _text(item.get("primary")),
                    _text(item.get("display_only")),
                )
                for name, reading in _dict(data.get("temps")).items()
                for item in [_dict(reading)]
            ),
        )

        fan = _dict(data.get("fan"))
        self._fan(fan)
        self._table(
            tr("各风扇转速", "Fan speeds"),
            (tr("风扇", "Fan"), tr("当前转速", "Current speed")),
            ((_text(label), _rpm(rpm)) for label, rpm in _list(data.get("fan_channels"))),
        )
        self._fan_firmware(_dict(fan.get("pmfw_info")))
        self._fan_firmware(_dict(data.get("nvidia_thermal_info")), nvidia=True)
        throttles = data.get("throttle_info")
        if isinstance(throttles, dict) and not throttles:
            self._fields(
                tr("频率限制", "Clock limits"),
                {"status": tr("当前未报告频率限制", "No active clock limits reported")},
                ("status", tr("状态", "Status")),
            )
        self._table(
            tr("频率限制", "Clock limits"),
            (tr("限制原因", "Reason"), tr("驱动报告的详细信息", "Driver details")),
            ((format_throttle(name), _text(reasons)) for name, reasons in _dict(throttles).items()),
            expand=(0, 1),
        )
        self._extras(
            tr("其他传感器信息", "Other sensor data"),
            data,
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
        )

    def _fan(self, fan):
        self._fields(
            tr("风扇", "Fan"),
            fan,
            ("control_enabled", tr("自定义控制", "Custom control"), _enabled),
            ("fan_control_enabled", tr("自定义控制", "Custom control"), _enabled),
            ("control_mode", tr("控制方式", "Control mode"), format_enum),
            ("mode", tr("控制方式", "Control mode"), format_enum),
            ("speed_current", tr("当前转速", "Current speed"), _rpm),
            ("speed_min", tr("最低转速", "Minimum speed"), _rpm),
            ("speed_max", tr("最高转速", "Maximum speed"), _rpm),
            ("static_speed", tr("固定风扇占空比", "Fixed fan duty cycle"), _fraction),
            ("pwm_current", tr("当前占空比", "Current duty cycle"), _pwm),
            ("pwm_min", tr("最小占空比", "Minimum duty cycle"), _pwm),
            ("pwm_max", tr("最大占空比", "Maximum duty cycle"), _pwm),
            ("temperature_key", tr("温度传感器", "Temperature sensor"), format_sensor),
            (
                "temperature_range",
                tr("温度范围", "Temperature range"),
                partial(_range_text, display=_temp),
            ),
            ("interval_ms", tr("采样间隔", "Sample interval"), _ms),
            ("spindown_delay_ms", tr("降速延迟", "Slowdown delay"), _ms),
            ("change_threshold", tr("温度变化阈值", "Temperature change threshold"), _temp),
            ("auto_threshold", tr("自动控制温度阈值", "Automatic control threshold"), _temp),
        )
        self._table(
            tr("风扇温度曲线", "Fan temperature curve"),
            (tr("温度（°C）", "Temperature (°C)"), tr("风扇占空比", "Fan duty cycle")),
            ((_text(point), _fraction(speed)) for point, speed in _numeric_items(fan.get("curve"))),
        )

    def _fan_firmware(self, data, *, nvidia=False):
        title = (
            tr("NVIDIA 温度控制", "NVIDIA thermal control")
            if nvidia
            else tr("固件风扇控制", "Firmware fan control")
        )
        fields = (
            ("target_temp", tr("目标温度", "Target temperature"), _temp),
            ("acoustic_limit", tr("噪声限制转速", "Acoustic speed limit"), _rpm),
            ("acoustic_target", tr("噪声目标转速", "Acoustic target speed"), _rpm),
            ("minimum_pwm", tr("最低占空比", "Minimum duty cycle"), _pct),
            ("zero_rpm_temperature", tr("停转温度", "Fan stop temperature"), _temp),
        )
        self._table(
            title,
            (tr("参数", "Parameter"), tr("当前", "Current"), tr("可调范围", "Allowed range")),
            (
                (label, fmt(item.get("current")), _range_text(item.get("allowed_range"), fmt))
                for key, label, fmt in fields
                if isinstance(data.get(key), dict)
                for item in [data[key]]
            ),
            expand=(0, 2),
        )
        self._fields(
            title,
            data,
            ("target_temp_default", tr("默认目标温度", "Default target temperature"), _temp),
            ("zero_rpm_enable", tr("零转速模式", "Zero RPM mode"), _enabled),
        )

    def _states(self, data):
        for key, title in (
            ("core", tr("核心性能状态", "Core performance states")),
            ("vram", tr("显存性能状态", "VRAM performance states")),
        ):
            self._table(
                title,
                (
                    tr("状态索引", "State index"),
                    tr("已启用", "Enabled"),
                    tr("频率（MHz）", "Frequency (MHz)"),
                    tr("最低频率（MHz）", "Minimum (MHz)"),
                ),
                (
                    (
                        _state_id(item.get("id")),
                        _text(item.get("enabled")),
                        _text(item.get("value")),
                        _text(item.get("min_value")),
                    )
                    for item in map(_dict, _list(data.get(key)))
                ),
            )
        self._extras(tr("其他性能状态", "Other performance states"), data, "core", "vram")

    def _frequency_points(self, title, points):
        self._table(
            title,
            (
                tr("编号", "Index"),
                tr("频率（MHz）", "Frequency (MHz)"),
                tr("电压（mV）", "Voltage (mV)"),
            ),
            (
                (_text(index), _text(point.get("clockspeed")), _text(point.get("voltage")))
                for index, point in enumerate(map(_dict, _list(points)))
            ),
        )

    def _clocks(self, data):
        self._fields(
            tr("频率与电压上限", "Clock and voltage limits"),
            data,
            ("max_sclk", tr("核心频率上限", "Core clock limit"), _mhz),
            ("max_mclk", tr("显存频率上限", "VRAM clock limit"), _mhz),
            ("max_voltage", tr("电压上限", "Voltage limit"), _mv),
        )
        table = _dict(data.get("table"))
        source = _dict(table.get("value"))
        kind = table.get("type")
        if kind == "nvidia":
            self._nvidia_clocks(source)
        elif kind == "intel":
            self._fields(
                tr("Intel 频率", "Intel clocks"),
                source,
                (
                    "gt_freq",
                    tr("可配置频率范围", "Adjustable clock range"),
                    partial(_range_text, display=_mhz),
                ),
                ("rpn_freq", tr("最低频率（RPn）", "Minimum clock (RPn)"), _mhz),
                ("rpe_freq", tr("能效频率（RPe）", "Efficient clock (RPe)"), _mhz),
                ("rp0_freq", tr("最高频率（RP0）", "Maximum clock (RP0)"), _mhz),
            )
        elif kind == "amd":
            self._amd_clocks(source)
        elif table:
            self._extras(tr("驱动频率表", "Driver clock table"), table)
        self._extras(
            tr("其他频率参数", "Other clock settings"),
            data,
            "max_sclk",
            "max_mclk",
            "max_voltage",
            "table",
        )

    def _nvidia_clocks(self, data):
        frequency_range = partial(_range_text, display=_mhz)
        self._fields(
            tr("NVIDIA 频率范围", "NVIDIA clock ranges"),
            data,
            ("gpu_clock_range", tr("核心频率范围", "Core clock range"), frequency_range),
            ("vram_clock_range", tr("显存频率范围", "VRAM clock range"), frequency_range),
            ("gpu_locked_clocks", tr("核心锁定范围", "Locked core clock range"), frequency_range),
            ("vram_locked_clocks", tr("显存锁定范围", "Locked VRAM clock range"), frequency_range),
        )
        self._fields(
            tr("电压增强", "Voltage boost"),
            _dict(data.get("voltage_boost")),
            ("current", tr("当前", "Current"), _pct),
            ("min", tr("最小值", "Minimum"), _pct),
            ("max", tr("最大值", "Maximum"), _pct),
        )
        for key, title in (
            ("gpu_offsets", tr("核心频率偏移", "Core clock offset")),
            ("mem_offsets", tr("显存频率偏移", "VRAM clock offset")),
        ):
            self._table(
                title,
                (
                    tr("性能状态", "Performance state"),
                    tr("当前（MHz）", "Current (MHz)"),
                    tr("最小（MHz）", "Min (MHz)"),
                    tr("最大（MHz）", "Max (MHz)"),
                ),
                (
                    (_text(index), *(_text(item.get(k)) for k in ("current", "min", "max")))
                    for index, offset in _numeric_items(data.get(key))
                    for item in [_dict(offset)]
                ),
            )
        self._table(
            tr("NVIDIA 核心电压频率曲线", "NVIDIA core voltage–frequency curve"),
            (
                tr("编号", "Index"),
                tr("当前电压\n(mV)", "Voltage\n(mV)"),
                tr("默认电压\n(mV)", "Default voltage\n(mV)"),
                tr("当前频率\n(MHz)", "Clock\n(MHz)"),
                tr("默认频率\n(MHz)", "Default clock\n(MHz)"),
                tr("频率偏移\n(MHz)", "Offset\n(MHz)"),
            ),
            (
                tuple(
                    _text(point.get(k))
                    for k in ("index", "voltage", "base_voltage", "freq", "base_freq", "freq_offset")
                )
                for point in map(_dict, _list(data.get("gpu_vf_curve")))
            ),
            expand=(0, 1, 2, 3, 4, 5),
        )

    def _amd_clocks(self, table):
        self._fields(
            tr("AMD 频率表", "AMD clock table"),
            table,
            ("kind", tr("架构", "Architecture"), format_enum),
        )
        data = _dict(table.get("data"))
        frequency_range = partial(_range_text, display=_mhz)
        voltage_range = partial(_range_text, display=_mv)
        self._fields(
            tr("当前设置", "Current settings"),
            data,
            ("current_sclk_range", tr("核心频率范围", "Core clock range"), frequency_range),
            ("current_mclk_range", tr("显存频率范围", "VRAM clock range"), frequency_range),
            ("sclk_offset", tr("核心频率偏移", "Core clock offset"), _mhz),
            ("voltage_offset", tr("电压偏移", "Voltage offset"), _mv),
        )
        ranges = _dict(data.get("od_range"))
        self._fields(
            tr("可调范围", "Allowed range"),
            ranges,
            ("sclk", tr("核心频率", "Core clock"), frequency_range),
            ("mclk", tr("显存频率", "VRAM clock"), frequency_range),
            ("vddc", tr("核心电压", "Core voltage"), voltage_range),
            ("sclk_offset", tr("核心频率偏移", "Core clock offset"), frequency_range),
            ("voltage_offset", tr("电压偏移", "Voltage offset"), voltage_range),
        )
        for key, title, fmt in (
            ("curve_sclk_points", tr("曲线点频率范围", "Frequency range by point"), _mhz),
            ("curve_voltage_points", tr("曲线点电压范围", "Voltage range by point"), _mv),
        ):
            self._table(
                title,
                (tr("编号", "Index"), tr("可调范围", "Allowed range")),
                (
                    (_text(index), _range_text(value, fmt))
                    for index, value in enumerate(_list(ranges.get(key)))
                ),
            )
        self._frequency_points(
            tr("核心电压频率曲线", "Core voltage–frequency curve"), data.get("vddc_curve")
        )
        self._frequency_points(tr("核心频率档位", "Core clock levels"), data.get("sclk_levels"))
        self._frequency_points(tr("显存频率档位", "VRAM clock levels"), data.get("mclk_levels"))

    def _config(self, data):
        self._fields(
            tr("性能与功率设置", "Performance and power settings"),
            data,
            ("power_cap", tr("功率上限", "Power limit"), _watts),
            ("performance_level", tr("性能级别", "Performance level"), format_enum),
            ("power_mizer_mode", tr("PowerMizer 模式", "PowerMizer mode"), format_enum),
            ("power_profile_mode_index", tr("功耗模式编号", "Power mode index")),
        )
        self._fields(
            tr("频率与电压设置", "Clock and voltage settings"),
            data,
            ("min_core_clock", tr("最低核心频率", "Minimum core clock"), _mhz),
            ("max_core_clock", tr("最高核心频率", "Maximum core clock"), _mhz),
            ("min_memory_clock", tr("最低显存频率", "Minimum VRAM clock"), _mhz),
            ("max_memory_clock", tr("最高显存频率", "Maximum VRAM clock"), _mhz),
            ("min_voltage", tr("最低电压", "Minimum voltage"), _mv),
            ("max_voltage", tr("最高电压", "Maximum voltage"), _mv),
            ("voltage_offset", tr("电压偏移", "Voltage offset"), _mv),
            ("voltage_boost", tr("电压增强", "Voltage boost"), _pct),
        )
        self._fan(
            _dict(data.get("fan_control_settings"))
            | {key: data[key] for key in ("fan_control_enabled",) if key in data}
        )
        self._fields(
            tr("固件风扇设置", "Firmware fan settings"),
            _dict(data.get("pmfw_options")),
            ("acoustic_limit", tr("噪声限制转速", "Acoustic speed limit"), _rpm),
            ("acoustic_target", tr("噪声目标转速", "Acoustic target speed"), _rpm),
            ("minimum_pwm", tr("最低占空比", "Minimum duty cycle"), _pct),
            ("target_temperature", tr("目标温度", "Target temperature"), _temp),
            ("zero_rpm", tr("零转速模式", "Zero RPM mode"), _enabled),
            ("zero_rpm_threshold", tr("停转温度", "Fan stop temperature"), _temp),
        )
        self._fields(
            tr("NVIDIA 温度设置", "NVIDIA thermal settings"),
            _dict(data.get("nvidia_thermal_options")),
            ("target_temperature", tr("目标温度", "Target temperature"), _temp),
        )
        for key, title in (
            ("gpu_clock_offsets", tr("核心频率偏移", "Core clock offset")),
            ("mem_clock_offsets", tr("显存频率偏移", "VRAM clock offset")),
        ):
            self._table(
                title,
                (tr("性能状态", "Performance state"), tr("偏移（MHz）", "Offset (MHz)")),
                ((_text(index), _text(offset)) for index, offset in _numeric_items(data.get(key))),
            )
        for key, title, frequency_key, column in (
            (
                "gpu_vf_curve",
                tr("核心曲线设置", "Core curve settings"),
                "clockspeed",
                tr("频率（MHz）", "Frequency (MHz)"),
            ),
            (
                "mem_vf_curve",
                tr("显存曲线设置", "VRAM curve settings"),
                "clockspeed",
                tr("频率（MHz）", "Frequency (MHz)"),
            ),
            (
                "nvidia_gpu_vf_curve",
                tr("NVIDIA 核心曲线设置", "NVIDIA core curve settings"),
                "clockspeed_offset",
                tr("频率偏移（MHz）", "Clock offset (MHz)"),
            ),
        ):
            self._table(
                title,
                (tr("编号", "Index"), tr("电压（mV）", "Voltage (mV)"), column),
                (
                    (_text(index), _text(point.get("voltage")), _text(point.get(frequency_key)))
                    for index, item in _numeric_items(data.get(key))
                    for point in [_dict(item)]
                ),
            )
        states = {"core_clock": tr("核心", "Core"), "memory_clock": tr("显存", "VRAM"), "pcie": "PCIe"}
        self._table(
            tr("性能状态设置", "Performance state settings"),
            (tr("部件", "Component"), tr("启用的状态索引", "Enabled state indices")),
            (
                (states.get(key, key), _text(values))
                for key, values in _dict(data.get("power_states")).items()
            ),
        )
        self._table(
            tr("自定义功耗参数", "Custom power settings"),
            (tr("组件编号", "Component index"), tr("参数编号", "Parameter index"), tr("值", "Value")),
            (
                (_text(component), _text(index), _text(value))
                for component, values in enumerate(
                    _list(data.get("custom_power_profile_mode_hueristics"))
                )
                for index, value in enumerate(_list(values))
            ),
        )
        self._extras(
            tr("其他配置", "Other settings"),
            data,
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
        )

    def _apis(self, data):
        for index, item in enumerate(map(_dict, _list(data.get("vulkan_instances"))), 1):
            title = tr("Vulkan 设备 {}", "Vulkan device {}").format(index)
            driver = _dict(item.get("driver"))
            values = item | {
                f"driver_{key}": driver[key]
                for key in ("name", "info", "version", "driver_version")
                if key in driver
            }
            self._fields(
                title,
                values,
                ("device_name", tr("设备名称", "Device name")),
                ("api_version", tr("API 版本", "API version")),
                ("driver_name", tr("驱动名称", "Driver name")),
                ("driver_info", tr("驱动说明", "Driver details")),
                ("driver_driver_version", tr("驱动版本", "Driver version")),
                ("driver_version", tr("驱动版本编号", "Driver version number")),
                (
                    "enabled_layers",
                    tr("已启用的层", "Enabled layers"),
                    lambda v: tr("无", "None") if v == [] else _text(v),
                ),
            )
            for key, label in (
                ("features", tr("功能", "Features")),
                ("extensions", tr("扩展", "Extensions")),
            ):
                capabilities = _dict(item.get(key))
                self._table(
                    tr("{}的{}（{} 项）", "{} · {} ({})").format(title, label, len(capabilities)),
                    (tr("名称", "Name"), tr("支持情况", "Support")),
                    ((name, _supported(value)) for name, value in capabilities.items()),
                    search=True,
                )
        for index, item in enumerate(map(_dict, _list(data.get("opencl_instances"))), 1):
            self._fields(
                tr("OpenCL 设备 {}", "OpenCL device {}").format(index),
                item,
                ("device_name", tr("设备名称", "Device name")),
                ("platform_name", tr("平台名称", "Platform name")),
                ("version", tr("API 版本", "API version")),
                ("driver_version", tr("驱动版本", "Driver version")),
                ("c_version", tr("OpenCL C 版本", "OpenCL C version")),
                ("compute_units", tr("计算单元数", "Compute units")),
                ("workgroup_size", tr("最大工作组大小", "Maximum workgroup size")),
                ("global_memory", tr("全局内存", "Global memory"), format_bytes),
                ("local_memory", tr("局部内存", "Local memory"), format_bytes),
            )

    def _displays(self, data):
        displays = _dict(data.get("displays"))
        if data.get("displays") == {}:
            self.append(_label(tr("未检测到连接的显示设备。", "No displays connected."), dim=True))
        for name, item in displays.items():
            display = _dict(item)
            connector = display.get("connector_type")
            port = _dict(_dict(connector).get("DisplayPort"))
            display_date = _dict(display.get("manufacture_date"))
            size = _list(display.get("size"))
            fields = display | port | display_date
            if isinstance(connector, dict):
                fields["connector_type"] = next(iter(connector), None)
            if len(size) == 2:
                fields["size"] = f"{_text(size[0])} × {_text(size[1])} cm"
            if fields.get("week") == 0:
                fields.pop("week")
            self._fields(
                name,
                fields,
                ("model", tr("型号", "Model")),
                ("manufacturer", tr("制造商", "Manufacturer")),
                ("product_code", tr("产品编号", "Product code")),
                ("connector_type", tr("连接类型", "Connector type"), format_enum),
                ("connector_id", tr("连接器 ID", "Connector ID")),
                ("embedded", tr("内置显示接口", "Embedded display interface"), _text),
                ("lanes", tr("通道数", "Lanes")),
                ("bandwidth", tr("每通道传输速率", "Data rate per lane"), _mbps),
                ("size", tr("物理尺寸", "Physical size")),
                ("year", tr("生产年份", "Year of manufacture")),
                ("week", tr("生产周次", "Week of manufacture")),
            )

    def _processes(self, data):
        processes = data.get("processes")
        if isinstance(processes, list) and processes:
            self._table(
                tr("显卡进程", "GPU processes"),
                (tr("进程名称", "Process name"),),
                ((_text(name),) for name in processes),
            )
            return
        items = _numeric_items(processes)
        util_types = _list(data.get("supported_util_types"))
        order = ("Graphics", "Compute", "Memory", "Encode", "Decode")
        util_types = sorted(util_types, key=lambda k: order.index(k) if k in order else len(order))
        if util_types:
            self._fields(
                tr("可读取的进程利用率", "Available process metrics"),
                {"types": util_types},
                ("types", tr("监测项目", "Metrics"), _enums),
            )
        if processes in ({}, []):
            self.append(
                _label(tr("当前未发现使用此显卡的进程。", "No processes are using this GPU."), dim=True)
            )
        rows = []
        for pid, item in items:
            proc = _dict(item)
            util = _dict(proc.get("util"))
            utilization = (
                "\n".join(
                    f"{format_enum(key)} {_pct(util.get(key))}"
                    for key in dict.fromkeys(util_types + list(util))
                )
                or _MISSING
            )
            rows.append(
                (
                    f"{_text(proc.get('name'))}\nPID {pid}",
                    format_bytes(proc.get("memory_used")),
                    _enums(proc.get("types")),
                    utilization,
                    _text(proc.get("args")),
                )
            )
        self._table(
            tr("显卡进程", "GPU processes"),
            (
                tr("进程", "Process"),
                tr("显存用量", "VRAM usage"),
                tr("类型", "Type"),
                tr("利用率", "Utilization"),
                tr("启动参数", "Arguments"),
            ),
            rows,
            expand=(0, 4),
        )

    def _modes(self, data):
        modes = _numeric_items(data.get("modes"))
        active = data.get("active")
        self._fields(
            tr("功耗模式", "Power mode"), data, ("active", tr("当前模式编号", "Active mode index"))
        )
        self._table(
            tr("可用功耗模式", "Available power modes"),
            (tr("编号", "Index"), tr("名称", "Name"), tr("当前使用", "Active")),
            (
                (
                    _text(index),
                    format_enum(mode.get("name")),
                    _text(None if active is None else str(active) == index),
                )
                for index, item in modes
                for mode in [_dict(item)]
            ),
            expand=(1,),
        )
        names = _list(data.get("value_names"))
        clock_names = {
            "GFXCLK": tr("核心时钟", "Core clock"),
            "SOCCLK": tr("SoC 时钟", "SoC clock"),
            "MEMCLK": tr("显存时钟", "VRAM clock"),
            "MEMLK": tr("显存时钟", "VRAM clock"),
            "FCLK": tr("互连时钟", "Fabric clock"),
        }
        rows = []
        for index, item in modes:
            mode = _dict(item)
            for number, component in enumerate(map(_dict, _list(mode.get("components"))), 1):
                clock = component.get("clock_type")
                clock = (
                    clock_names.get(clock, _text(clock))
                    if clock
                    else tr("组件 {}", "Component {}").format(number)
                )
                for column, value in enumerate(_list(component.get("values"))):
                    name = (
                        names[column]
                        if column < len(names)
                        else tr("参数 {}", "Parameter {}").format(column + 1)
                    )
                    prefix, suffix = "", name
                    if name.startswith(("Gfx_", "Fclk_")):
                        prefix, suffix = name.split("_", 1)
                        prefix = {"Gfx": tr("核心", "Core"), "Fclk": tr("互连", "Fabric")}[
                            prefix
                        ] + " · "
                    label, unit = _HEURISTICS.get(suffix, (suffix, ""))
                    rows.append(
                        (
                            f"{index} · {format_enum(mode.get('name'))}",
                            clock,
                            prefix + label,
                            format_unit(value, unit),
                        )
                    )
        self._table(
            tr("各模式的参数", "Power mode parameters"),
            (
                tr("功耗模式", "Power mode"),
                tr("组件", "Component"),
                tr("参数", "Parameter"),
                tr("值", "Value"),
            ),
            rows,
            expand=(0, 2),
        )
