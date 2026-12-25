"""显卡监测、曲线调节及方案管理。服务请求在同一工作线程中依次执行。"""

import json
import math
import time
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from copy import deepcopy
from functools import partial

import cairo
import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GLib, GObject, Gtk  # noqa: E402

from gtk_gpu_amd import AmdLevels  # noqa: E402
from gtk_gpu_diagnostics import pci_address  # noqa: E402
from gtk_gpu_fan import Fans  # noqa: E402
from gtk_gpu_info import format_enum, format_sensor, format_throttle  # noqa: E402
from gtk_gpu_vf import VfCurve  # noqa: E402
from gtk_gpu_widgets import _button, _Choice, _field, _fmt, _group, _label, _row, _spin, _value  # noqa: E402
from gtk_style import PAGE_MARGIN, SECTION_GAP, clamp  # noqa: E402
from i18n import tr  # noqa: E402
from lact_client import LactClient, LactError  # noqa: E402


def _text(value):
    return json.dumps(value, ensure_ascii=False, indent=2)


def _editor(height, editable):
    text = Gtk.TextView(
        monospace=True,
        wrap_mode=Gtk.WrapMode.CHAR,
        editable=editable,
        top_margin=12,
        bottom_margin=12,
        left_margin=12,
        right_margin=12,
    )
    scroll = Gtk.ScrolledWindow(
        child=text,
        hscrollbar_policy=Gtk.PolicyType.NEVER,
        min_content_height=height,
        css_classes=["card"],
    )
    return scroll, text.get_buffer()


class _Plot(Gtk.DrawingArea):
    """使用数据坐标绘制曲线。监测记录中的空值表示中断采样。"""

    def __init__(self):
        super().__init__(content_height=202, hexpand=True)
        self.points = []
        self.times = []
        self.hover = None
        self.scale = (0, 1, 0, 1)
        self.units = ("", "")
        self.set_draw_func(self._draw)
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", self._motion)
        motion.connect("leave", self._leave)
        self.add_controller(motion)

    def xy(self, x, y):
        a, b, c, d = self.scale
        return (
            48 + (self.get_width() - 72) * (x - a) / (b - a),
            14 + (self.get_height() - 46) * (d - y) / (d - c),
        )

    def nearest(self, x):
        return min(
            (i for i, p in enumerate(self.points) if p[1] is not None),
            key=lambda i: abs(self.xy(*self.points[i])[0] - x),
            default=None,
        )

    def _motion(self, _, x, y):
        self.hover = x
        i = self.nearest(x)
        if i is not None:
            _, b = self.points[i]
            first = self.times[i]
            self.set_tooltip_text(f"{first}    {b:g} {self.units[1]}")
        self.queue_draw()

    def _leave(self, *_):
        self.hover = None
        self.set_tooltip_text(None)
        self.queue_draw()

    def _draw(self, _, cr, width, height):
        a, b, c, d = self.scale
        fg = self.get_color()
        ink = fg.red, fg.green, fg.blue
        color = Adw.StyleManager.get_default().get_accent_color_rgba()
        accent = color.red, color.green, color.blue
        cr.set_font_size(11)
        cr.set_line_width(1)
        for i in range(5):
            tick = a + (b - a) * i / 4
            level = c + (d - c) * i / 4
            x, y = self.xy(tick, level)
            cr.set_source_rgba(*ink, 0.12)
            cr.move_to(48, y)
            cr.line_to(width - 24, y)
            cr.move_to(x, 14)
            cr.line_to(x, height - 32)
            cr.stroke()
            cr.set_source_rgba(*ink, 0.76)
            label = f"{round(level, 2):g}"
            cr.move_to(41 - cr.text_extents(label).width, y + 4)
            cr.show_text(label)
            label = f"{round(tick)} s"
            cr.move_to(x - cr.text_extents(label).width / 2, height - 11)
            cr.show_text(label)

        def segment(points):
            if not points:
                return
            cr.move_to(*points[0])
            for pos in points[1:]:
                cr.line_to(*pos)
            cr.set_source_rgb(*accent)
            cr.set_line_width(2.4)
            cr.set_line_join(cairo.LINE_JOIN_ROUND)
            cr.stroke_preserve()
            cr.line_to(points[-1][0], height - 32)
            cr.line_to(points[0][0], height - 32)
            gradient = cairo.LinearGradient(0, 14, 0, height - 32)
            gradient.add_color_stop_rgba(0, *accent, 0.29)
            gradient.add_color_stop_rgba(1, *accent, 0.02)
            cr.set_source(gradient)
            cr.fill()

        path = []
        for x, y in self.points:
            if y is None:
                segment(path)
                path = []
            else:
                path.append(self.xy(x, y))
        segment(path)
        cr.set_source_rgb(*accent)
        if not self.points:
            return
        selected = self.nearest(width)
        hover = self.nearest(self.hover) if self.hover is not None else None
        if hover is not None:
            x, y = self.xy(*self.points[hover])
            cr.set_source_rgba(*ink, 0.4)
            cr.set_line_width(1)
            cr.move_to(x, 14)
            cr.line_to(x, height - 32)
            cr.stroke()
            cr.arc(x, y, 4, 0, math.tau)
            cr.fill()
        if selected is not None:
            pos = self.xy(*self.points[selected])
            for radius, opacity in [(10, 0.2), (5, 1)]:
                cr.set_source_rgba(*accent, opacity)
                cr.arc(*pos, radius, 0, math.tau)
                cr.fill()


class _Tuning(Gtk.Box):
    def __init__(self, snapshot, page):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP)
        self.initial = snapshot["config"] or {"fan_control_enabled": False}
        self.inputs = {}
        self.ranges = {}
        self.curve = None
        stats = snapshot["stats"]
        table = snapshot["clocks"].get("table") or {}
        clocks = table.get("value") or {}
        power = stats.get("power") or {}
        cap, default = power.get("cap_current"), power.get("cap_default")
        self.power = _group(
            self,
            tr("功率与性能", "Power and performance"),
            tr(
                "当前上限 {} W    ·    默认上限 {} W\n勾选后可指定数值，取消勾选将移除方案中的对应设置。",
                "Current limit  {} W    ·    Default limit  {} W\nCheck a box to set a value. Uncheck it to remove the setting from this profile.",
            ).format(_fmt(cap, 1, 1), _fmt(default, 1, 1)),
        )
        if power.get("cap_min") is not None and power.get("cap_max") is not None:
            self.option(
                "power_cap",
                tr("功率上限", "Power limit"),
                power["cap_min"],
                power["cap_max"],
                cap if cap is not None else default,
                " W",
                decimals=2,
            )
            if cap is None:
                self.power.add(
                    _label(
                        tr(
                            "驱动未返回当前功率上限，显卡服务可能拒绝修改。",
                            "The driver did not report the current power limit. The GPU service may reject changes.",
                        ),
                        "warning",
                    )
                )
        self.mizer = None
        modes = stats.get("supported_power_mizer_modes")
        if modes:
            active = stats.get("active_power_mizer_mode") or "—"
            self.mizer = _Choice(
                [(tr("由驱动管理", "Driver default"), None)] + [(format_enum(k), k) for k in modes],
                self.initial.get("power_mizer_mode"),
            )
            self.mizer_initial = self.mizer.value
            _field(
                self.power,
                "PowerMizer",
                self.mizer,
                subtitle=tr("当前模式  {}", "Current mode  {}").format(format_enum(active)),
            )
        thermal = (stats.get("nvidia_thermal_info") or {}).get("target_temp") or {}
        if thermal.get("allowed_range"):
            self.option(
                "target_temperature",
                tr("目标温度", "Target temperature"),
                *thermal["allowed_range"],
                thermal["current"],
                " °C",
                group="nvidia_thermal_options",
            )
        boost = clocks.get("voltage_boost")
        if boost:
            self.option(
                "voltage_boost",
                tr("核心电压增强", "Core voltage boost"),
                boost["min"],
                boost["max"],
                boost["current"],
                " %",
            )
        self.freq = _group(self, tr("频率范围", "Clock ranges"))
        if table.get("type") == "intel":
            limits = (clocks.get("rpn_freq"), clocks.get("rp0_freq"))
            if None not in limits and clocks.get("gt_freq"):
                self.clock_pair("core", tr("核显", "Integrated GPU"), limits, clocks["gt_freq"])
            if clocks.get("rpe_freq") is not None:
                self.freq.set_description(
                    tr("高能效频率  {} MHz", "Efficient clock speed  {} MHz").format(clocks["rpe_freq"])
                )
        elif table.get("type") == "nvidia":
            for key, name, which in (
                ("gpu", tr("核心", "Core"), "core"),
                ("vram", tr("显存", "VRAM"), "memory"),
            ):
                limits = clocks.get(key + "_clock_range")
                if limits:
                    self.clock_pair(which, name, limits, clocks.get(key + "_locked_clocks") or limits)
        self.amd = AmdLevels(self, clocks, self.initial) if table.get("type") == "amd" else None
        if self.amd and self.amd.fields:
            self.freq.set_visible(False)
        elif not self.ranges:
            self.freq.add(
                _label(
                    tr(
                        "驱动没有提供可调频率范围。",
                        "The driver does not provide an adjustable clock range.",
                    ),
                    "dim-label",
                )
            )
        self.vf_mode = self.core_offsets = None
        self._access = True
        if table.get("type") == "nvidia" and clocks.get("gpu_vf_curve"):
            self.curve = VfCurve(clocks, page.trial, page.has_edits)
            self.curve.feed(stats)
            section = _group(self, tr("电压频率曲线", "Voltage–frequency curve"))
            section.set_header_suffix(_button(tr("打开编辑器", "Open editor"), page._open_curve))
            if self.curve.model.supported:
                self.vf_mode = Adw.SwitchRow(
                    title=tr("启用曲线编辑", "Enable curve editing"),
                    subtitle=tr(
                        "逐点调节频率，停用核心性能状态偏移。",
                        "Adjust each point individually. This disables core clock offsets by performance state.",
                    ),
                    active=bool(self.initial.get("nvidia_gpu_vf_curve")),
                )
                section.add(self.vf_mode)
                self.vf_mode.connect("notify::active", self._mode)
            else:
                section.set_description(
                    tr(
                        "驱动未提供可调整的频率偏移范围，可打开编辑器查看曲线。",
                        "The driver does not provide an offset range. Open the editor to view the curve.",
                    )
                )
            self.reveal = Gtk.Revealer(
                child=self.curve, transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN
            )
            self.append(self.reveal)
        for kind, title in (("gpu", tr("核心", "Core")), ("mem", tr("显存", "VRAM"))):
            data = clocks.get(kind + "_offsets")
            if not data:
                continue
            section = _group(self, tr("{}频率偏移", "{} clock offset").format(title))
            for index, values in data.items():
                self.option(
                    index,
                    f"P{index}  {title}",
                    values["min"],
                    values["max"],
                    values["current"],
                    " MHz",
                    group=kind + "_clock_offsets",
                    box=section,
                )
            if kind == "gpu" and self.vf_mode:
                self.core_offsets = section
        if self.curve:
            self._mode()

    def set_access(self, allowed):
        if self._access != allowed:
            self._access = allowed
            self._mode()

    def _mode(self, *_):
        active = bool(self.vf_mode and self.vf_mode.get_active())
        self.curve.set_access(self._access, active)
        self.reveal.set_reveal_child(active)
        if self.core_offsets:
            self.core_offsets.set_visible(not active)

    def option(self, key, title, lo, hi, current, unit, decimals=0, group="", box=None):
        config = (self.initial.get(group) or {}) if group else self.initial
        enabled = Gtk.CheckButton(active=key in config)
        field = _spin(lo, hi, config.get(key, current), decimals)
        enabled.bind_property("active", field, "sensitive", GObject.BindingFlags.SYNC_CREATE)
        _field(
            box or self.power,
            title,
            field,
            check=enabled,
            subtitle=tr("{:g} 至 {:g}{}", "{:g} to {:g}{}").format(lo, hi, unit),
        )
        self.inputs[group, key] = (enabled, field, (enabled.get_active(), _value(field)))

    def clock_pair(self, key, title, limits, values):
        first, last = f"min_{key}_clock", f"max_{key}_clock"
        enabled = Gtk.CheckButton(active=first in self.initial or last in self.initial)
        lo = _spin(*limits, self.initial.get(first, values[0]))
        hi = _spin(*limits, self.initial.get(last, values[1]))
        for field in (lo, hi):
            enabled.bind_property("active", field, "sensitive", GObject.BindingFlags.SYNC_CREATE)
        _field(
            self.freq,
            title,
            lo,
            Gtk.Label(label=tr("至", "to")),
            hi,
            check=enabled,
            subtitle=tr("最低与最高频率（MHz）", "Minimum and maximum (MHz)"),
        )
        self.ranges[key] = (enabled, lo, hi, (enabled.get_active(), _value(lo), _value(hi)))

    def config(self):
        config = deepcopy(self.initial)
        for key, (enabled, lo, hi, initial) in self.ranges.items():
            if (enabled.get_active(), _value(lo), _value(hi)) == initial:
                continue
            if enabled.get_active() and _value(lo) > _value(hi):
                raise LactError(
                    tr(
                        "最低频率不能高于最高频率。",
                        "The minimum clock speed cannot exceed the maximum.",
                    )
                )
            for prefix, field in (("min", lo), ("max", hi)):
                attr = f"{prefix}_{key}_clock"
                if enabled.get_active():
                    config[attr] = _value(field)
                else:
                    config.pop(attr, None)
        if self.mizer and self.mizer.value != self.mizer_initial:
            if self.mizer.value:
                config["power_mizer_mode"] = self.mizer.value
            else:
                config.pop("power_mizer_mode", None)
        for (group, key), (enabled, field, initial) in self.inputs.items():
            if (enabled.get_active(), _value(field)) == initial:
                continue
            target = config
            if group:
                target = config[group] = config.get(group) or {}
            if enabled.get_active():
                target[key] = _value(field)
            else:
                target.pop(key, None)
                if group and not target:
                    config.pop(group, None)
        if self.amd:
            self.amd.apply_to(config)
        if self.vf_mode:
            if self.vf_mode.get_active():
                original = self.initial.get("nvidia_gpu_vf_curve")
                if not original or self.curve.model.changed:
                    config.pop("gpu_clock_offsets", None)
                    config["nvidia_gpu_vf_curve"] = self.curve.vf_config(original)
                elif "gpu_clock_offsets" not in self.initial:
                    config.pop("gpu_clock_offsets", None)
            else:
                config.pop("nvidia_gpu_vf_curve", None)
        return config


def _validate_rule(rule, depth=0):
    if not isinstance(rule, dict) or depth > 12:
        raise LactError(
            tr("请选择有效的显卡方案切换条件。", "Choose a valid rule for switching GPU profiles.")
        )
    kind = rule.get("type")
    f = rule.get("filter")
    if kind in ("and", "or") and isinstance(f, list) and f:
        for sub in f:
            _validate_rule(sub, depth + 1)
    elif kind == "gamemode" and f is None:
        return
    elif (
        kind in ("process", "gamemode")
        and isinstance(f, dict)
        and isinstance(f.get("name"), str)
        and f["name"].strip()
    ):
        if "args" in f and not isinstance(f["args"], str):
            raise LactError(tr("进程参数应填写文本。", "Enter process arguments as text."))
    else:
        raise LactError(
            tr(
                "条件需指定进程名、GameMode 或非空的组合条件。",
                "Specify a process name, GameMode or a group of one or more conditions.",
            )
        )


class _Profiles(Gtk.Box):
    def __init__(self, page, state):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP)
        self.page = page
        self.state = state
        self.rules = state["profiles"]
        group = _group(
            self,
            tr("方案管理", "Manage profiles"),
            tr(
                "手动切换后将关闭自动切换。自动模式按顺序匹配方案，未匹配时使用默认方案。",
                "Manual selection turns off automatic switching. Automatic mode uses the first matching profile or the default if none match.",
            ),
        )
        self.names = _Choice(
            [(tr("默认方案", "Default profile"), None)] + [(n, n) for n in self.rules],
            state["current_profile"],
        )
        self.names.set_hexpand(True)
        controls = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        group.add(controls)
        controls.append(
            _row(
                self.names,
                _button(tr("切换方案", "Switch profile"), self.activate, "suggested-action"),
                _button(tr("启用自动切换", "Enable auto-switching"), self.automatic),
            )
        )
        self.delete_btn = _button(tr("删除", "Delete"), self.delete, "destructive-action")
        self.up = _button(tr("上移", "Move up"), partial(self.move, -1))
        self.down = _button(tr("下移", "Move down"), partial(self.move, 1))
        controls.append(
            _row(
                _button(tr("新建空白方案", "New profile"), partial(self.create, False)),
                _button(tr("复制所选方案", "Duplicate"), partial(self.create, True)),
                _label(),
                self.up,
                self.down,
                self.delete_btn,
            )
        )
        self.editor = _group(self, tr("自动切换条件", "Automatic switching rules"))
        self.kind = _Choice(
            [
                (tr("不自动匹配", "No automatic match"), "none"),
                (tr("运行指定进程", "Process running"), "process"),
                ("GameMode", "gamemode"),
                (tr("组合条件（JSON）", "Combined conditions (JSON)"), "compound"),
            ]
        )
        _field(self.editor, tr("匹配方式", "Match by"), self.kind)
        self.process = Adw.EntryRow(title=tr("进程名称", "Process name"))
        self.args = Adw.EntryRow(title=tr("进程参数（可选）", "Process arguments (optional)"))
        self.editor.add(self.process)
        self.editor.add(self.args)
        self.scroll, self.compound = _editor(160, True)
        self.scroll.set_margin_top(10)
        self.editor.add(self.scroll)
        self.example = _label(
            tr("示例  ", "Example  ")
            + '{"type":"and","filter":[{"type":"gamemode"},{"type":"process","filter":{"name":"game"}}]}',
            "caption",
            "dim-label",
        )
        self.example.set_margin_top(8)
        self.editor.add(self.example)
        self.hooks = _label(
            tr(
                "此显卡方案设有切换脚本。修改条件将保留原脚本，可能需要系统授权。",
                "Switching profiles runs a script. Editing the rule keeps the script and may require authorization.",
            ),
            "warning",
        )
        self.editor.add(self.hooks)
        save = _row(_label(), _button(tr("保存条件", "Save rule"), self.save, "suggested-action"))
        save.set_margin_top(12)
        self.editor.add(save)
        self.names.connect("notify::selected", self.choose)
        self.kind.connect("notify::selected", self.change_kind)
        self.choose()

    def choose(self, *_):
        name = self.names.value
        self.editor.set_visible(name is not None)
        self.delete_btn.set_sensitive(name is not None)
        pos = self.names.get_selected()
        self.up.set_sensitive(pos > 1)
        self.down.set_sensitive(0 < pos < len(self.rules))
        rule = self.rules.get(name) or {}
        kind = rule.get("type", "none")
        f = rule.get("filter") or {}
        self.process.set_text(f.get("name", "") if isinstance(f, dict) else "")
        self.args.set_text((f.get("args") or "") if isinstance(f, dict) else "")
        self.compound.set_text(_text(rule) if rule else "")
        self.kind.choose(kind if kind in ("process", "gamemode", "none") else "compound")
        self.hooks.set_visible(bool(self.state.get("profile_hooks", {}).get(name)))
        self.change_kind()

    def change_kind(self, *_):
        kind = self.kind.value
        self.process.set_visible(kind in ("process", "gamemode"))
        self.args.set_visible(self.process.get_visible())
        self.scroll.set_visible(kind == "compound")
        self.example.set_visible(kind == "compound")
        self.process.set_title(
            tr("进程名称（可选）", "Process name (optional)")
            if kind == "gamemode"
            else tr("进程名称", "Process name")
        )

    def save(self):
        name, kind = self.names.value, self.kind.value
        if name is None:
            return
        rule = None
        try:
            if kind == "compound":
                rule = json.loads(self.compound.get_text(*self.compound.get_bounds(), False))
            elif kind != "none":
                f = {"name": self.process.get_text().strip()}
                if self.args.get_text():
                    f["args"] = self.args.get_text()
                rule = {"type": kind, "filter": f if f["name"] or "args" in f else None}
            if kind != "none":
                _validate_rule(rule)
        except (ValueError, LactError, RecursionError) as exc:
            self.page.message(str(exc))
            return
        self.page.change(partial(self.page.client.set_rule, name, rule, self.rules[name]), name)

    def activate(self):
        name = self.names.value
        self.page.confirm(
            tr("切换显卡方案", "Switch GPU profile"),
            tr(
                "应用{}中的所有显卡设置并关闭自动切换？",
                "Apply all GPU settings from “{}” and turn off automatic switching?",
            ).format(name or tr("默认方案", "Default profile")),
            lambda: self.page.change(partial(self.page.client.set_profile, name)),
        )

    def automatic(self):
        self.page.confirm(
            tr("自动切换显卡方案", "Switch GPU profiles automatically"),
            tr(
                "允许显卡服务根据已保存的条件自动切换方案？",
                "Allow the GPU service to switch profiles using the saved rules?",
            ),
            lambda: self.page.change(partial(self.page.client.set_profile, None, auto_switch=True)),
        )

    def create(self, copy):
        source = self.names.value
        base = ({"profile": source} if source is not None else "default") if copy else "empty"
        entry = Gtk.Entry(placeholder_text=tr("新方案名称", "New profile name"), activates_default=True)

        def create():
            name = entry.get_text().strip()
            self.page.change(partial(self.page.client.create_profile, name, base), name)

        self.page.confirm(
            tr("复制所选方案", "Duplicate GPU profile")
            if copy
            else tr("新建显卡方案", "New GPU profile"),
            tr("请输入新方案名称。", "Enter a name for the new profile."),
            create,
            entry=entry,
        )

    def delete(self):
        name = self.names.value
        if name is not None:
            self.page.confirm(
                tr("删除显卡方案", "Delete GPU profile"),
                tr(
                    "删除方案 {} 及其切换条件？若该方案正在使用，显卡服务会切换到默认方案。",
                    "Delete “{}” and its switching rule? If this profile is active, the GPU service will switch to the default profile.",
                ).format(name),
                lambda: self.page.change(partial(self.page.client.delete_profile, name)),
                danger=True,
            )

    def move(self, step):
        name = self.names.value
        pos = self.names.get_selected() - 1 + step
        if name is not None and 0 <= pos < len(self.rules):
            self.page.change(partial(self.page.client.move_profile, name, pos), name)


class _Monitor(Gtk.Box):
    SERIES = {
        "load": ("%", 100, 1),
        "temp": ("°C", 100, 1),
        "mhz": ("GHz", 3, 1000),
        "watts": ("W", 150, 1),
    }

    def __init__(self):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=16)
        self.data = deque(maxlen=120)
        self.series = _Choice(
            [
                (tr("显卡负载（%）", "GPU load (%)"), "load"),
                (tr("温度（°C）", "Temperature (°C)"), "temp"),
                (tr("核心频率（GHz）", "Core clock (GHz)"), "mhz"),
                (tr("功耗（W）", "Power (W)"), "watts"),
            ]
        )
        self.plot = _Plot()
        self.series.connect("notify::selected", lambda *_: self._frame(1))
        self.animation = Adw.TimedAnimation.new(
            self.plot, 0, 1, 260, Adw.CallbackAnimationTarget.new(self._frame)
        )
        self.append(_row(_label(tr("最近 60 秒", "Last 60 seconds"), "heading"), self.series))
        self.append(self.plot)
        grid = Gtk.Grid(column_homogeneous=True, row_spacing=15, css_classes=["card"])
        self.metrics = []
        for i, title in enumerate(
            (
                tr("显卡负载", "GPU load"),
                tr("核心频率", "Core clock"),
                tr("显存频率", "VRAM clock"),
                tr("显存用量", "VRAM usage"),
                tr("核心电压", "Core voltage"),
                tr("温度", "Temperature"),
                tr("功耗", "Power"),
                tr("风扇转速", "Fan speed"),
                tr("风扇占空比", "Fan duty cycle"),
            )
        ):
            item = Gtk.Box(
                orientation=Gtk.Orientation.VERTICAL,
                spacing=4,
                margin_start=16,
                margin_top=14 if i < 3 else 0,
                margin_bottom=14 if i >= 6 else 0,
            )
            item.append(_label(title, "caption", "dim-label"))
            value = _label("", "numeric", "heading", "accent")
            item.append(value)
            self.metrics.append(value)
            grid.attach(item, i % 3, i // 3, 1, 1)
        self.append(grid)
        self.more = _label()
        self.append(self.more)

    def _frame(self, fraction):
        if not self.data:
            return
        key = self.series.value
        unit, cap, scale = self.SERIES[key]
        now = self.data[-1]["monotonic"]
        data = [r for r in self.data if now - r["monotonic"] <= 60]
        span = max(4, now - data[0]["monotonic"])
        points = [(r["monotonic"] - now, r[key] / scale if r[key] is not None else None) for r in data]
        if len(points) > 1 and points[-2][1] is not None and points[-1][1] is not None:
            prior = points[-2][1]
            points[-1] = (0, prior + (points[-1][1] - prior) * fraction)
        self.plot.scale = (-span, 0, 0, max(cap, max(y or 0 for x, y in points)))
        self.plot.units = ("s", unit)
        self.plot.times = [r["time"] for r in data]
        self.plot.points = points
        self.plot.queue_draw()

    def feed(self, s):
        clocks = s.get("clockspeed") or {}
        power = s.get("power") or {}
        temps = s.get("temps") or {}
        temp = next(
            (
                v["current"]
                for v in temps.values()
                if v.get("primary", True) and v.get("current") is not None
            ),
            None,
        )
        fan = s.get("fan") or {}
        vram = s.get("vram") or {}
        watts = power.get("current")
        if watts is None:
            watts = power.get("average")
        sample = dict(
            time=time.strftime("%H:%M:%S"),
            monotonic=time.monotonic(),
            load=s.get("busy_percent"),
            mhz=clocks.get("gpu_clockspeed"),
            temp=temp,
            watts=watts,
        )
        self.data.append(sample)
        values = (
            f"{_fmt(sample['load'])} %",
            f"{_fmt(sample['mhz'])} MHz",
            f"{_fmt(clocks.get('vram_clockspeed'))} MHz",
            f"{_fmt(vram.get('used'), 2**20)} / {_fmt(vram.get('total'), 2**20)} MiB",
            f"{_fmt((s.get('voltage') or {}).get('gpu'))} mV",
            f"{_fmt(temp, 1, 1)} °C",
            f"{_fmt(watts, 1, 2)} W",
            f"{_fmt(fan.get('speed_current'))} RPM",
            f"{_fmt(fan.get('pwm_current'), 2.55, 1)} %",
        )
        for label, value in zip(self.metrics, values):
            label.set_text("—" if value.startswith("—") else value)
        text = [
            f"{format_sensor(k)}  {_fmt(v.get('current'), 1, 1)} °C"
            for k, v in temps.items()
            if v.get("current") is not None
        ]
        limits = s.get("throttle_info")
        if limits is not None:
            text.append(
                tr("当前限制  ", "Active limits  ")
                + (tr("、", ", ").join(map(format_throttle, limits)) or tr("无", "None"))
            )
        states = {"core": tr("核心", "Core"), "memory": tr("显存", "VRAM")}
        for k, v in (s.get("active_power_states") or {}).items():
            if isinstance(v, dict) and "Index" in v:
                text.append(f"{states.get(k, k)}  P{v['Index']}")
        self.more.set_text("     ".join(text))
        self.more.set_visible(bool(text))
        self.animation.reset()
        self.animation.play()


class GpuPage(Gtk.Box):
    """首次显示时读取设备，隐藏后仅处理未完成的请求和试用倒计时。"""

    _MODIFY = {"change", "trial", "finish"}
    _TABS = (
        tr("监测", "Monitor"),
        tr("频率与功率", "Clocks and power"),
        tr("风扇", "Fan"),
        tr("显卡方案", "GPU profiles"),
    )

    def __init__(self, on_profiles, notify, on_device=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=10, vexpand=True)
        self._on_profiles = on_profiles
        self._on_device = on_device
        self._notify = notify
        self._closed = self._monitor_only = self._loaded = False
        self._job = self._deadline = self._snapshot = self._dialog = None
        self._can_finish = False
        self._timer = self._selected = 0
        self._next_poll = 0
        self._tab_pages = []
        self.monitor = self.tuning = self.fans = None
        self.client = LactClient()
        self._pool = ThreadPoolExecutor(max_workers=1, thread_name_prefix="gpu")
        head = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=10,
            margin_start=PAGE_MARGIN,
            margin_end=PAGE_MARGIN,
            margin_top=PAGE_MARGIN,
        )
        self.append(clamp(head))
        self.gpu = _Choice()
        self.gpu.set_hexpand(True)
        self.gpu.connect("notify::selected", self._switch)
        self.reload_btn = _button(tr("重新读取", "Reload"), self.reload)
        self.spinner = Adw.Spinner()
        self.device_btn = _button(tr("设备信息", "Device info"), self._open_device)
        self.device_btn.set_visible(on_device is not None)
        head.append(_row(self.gpu, self.spinner, self.device_btn, self.reload_btn))
        self.status = _label(tr("等待连接显卡服务", "Waiting for the GPU service"), "dim-label")
        head.append(self.status)
        self.menu = Adw.ToggleGroup(homogeneous=True)
        for title in self._TABS:
            self.menu.add(Adw.Toggle(label=title))
        self.menu.connect("notify::active", lambda *_: self.select(self.menu.get_active()))
        head.append(self.menu)
        self.scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        self.append(self.scroll)
        self.notice = _label("", "warning")
        self.countdown = _label("", "heading")
        self.trial_btn = _button(tr("试用设置", "Try settings"), self.trial, "suggested-action")
        self.cancel_btn = _button(tr("放弃编辑", "Discard edits"), self.reload)
        self.keep_btn = _button(
            tr("保留设置", "Keep settings"), partial(self.finish, True), "suggested-action"
        )
        self.revert_btn = _button(
            tr("立即撤销", "Revert now"), partial(self.finish, False), "destructive-action"
        )
        self.actions = _row(
            self.countdown, self.cancel_btn, self.trial_btn, self.revert_btn, self.keep_btn
        )
        self.footer = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=8,
            margin_start=PAGE_MARGIN,
            margin_end=PAGE_MARGIN,
            margin_bottom=14,
        )
        self.footer.append(self.notice)
        self.footer.append(self.actions)
        footer = clamp(self.footer)
        self.footer.bind_property("visible", footer, "visible", GObject.BindingFlags.SYNC_CREATE)
        self.append(footer)
        self.connect("map", self._mapped)
        self.connect("unmap", self._sync_timer)
        self._enabled()

    def message(self, text):
        self.notice.set_text(text)
        self._notify(text)
        self._enabled()

    def confirm(self, title, body, action, *, entry=None, danger=False):
        if not self.get_root() or self._dialog or self._closed:
            return
        dialog = Adw.AlertDialog(heading=title, body=body)
        self._dialog = dialog
        dialog.add_response("cancel", tr("取消", "Cancel"))
        dialog.add_response("accept", tr("删除", "Delete") if danger else tr("继续", "Continue"))
        dialog.set_close_response("cancel")
        dialog.set_default_response("cancel")
        dialog.set_response_appearance(
            "accept", Adw.ResponseAppearance.DESTRUCTIVE if danger else Adw.ResponseAppearance.SUGGESTED
        )
        if entry:
            dialog.set_extra_child(entry)
            dialog.set_default_response("accept")
            dialog.set_response_enabled("accept", False)
            entry.connect(
                "changed",
                lambda *_: dialog.set_response_enabled("accept", bool(entry.get_text().strip())),
            )

        def answered(source, response):
            if self._dialog is not source:
                return
            self._dialog = None
            if response == "accept" and self.get_root() and not self._closed:
                action()

        dialog.connect("response", answered)
        dialog.present(self.get_root())

    def _dismiss(self):
        if self._dialog:
            self._dialog.force_close()
            self._dialog = None

    def set_monitor_only(self, enabled):
        if self._closed or self._monitor_only == bool(enabled):
            return
        self._monitor_only = bool(enabled)
        self._close_curve()
        self.client.set_monitor_only(self._monitor_only)
        self._dismiss()
        if enabled and self._job and self._job[0] in self._MODIFY:
            if self._job[1].cancel():
                self._job = None
        if enabled and self._selected in (1, 2, 3):
            self.select(0)
        self._enabled()

    def busy(self):
        return not self._closed and bool(
            self._deadline is not None or (self._job and self._job[0] in self._MODIFY)
        )

    def shutdown(self):
        if self._closed:
            return
        self._closed = True
        self._close_curve()
        self._dismiss()
        self._sync_timer()
        self.client.close()
        self._pool.shutdown(wait=False, cancel_futures=True)
        self._job = self._deadline = None
        self.set_sensitive(False)

    def _mapped(self, *_):
        if self._closed:
            return
        if not self._loaded and not self._job:
            self.reload()
        else:
            self._next_poll = 0
            self._tick()
        self._sync_timer()

    def _open_curve(self):
        if self._loaded and self.tuning and self.tuning.curve and self.get_root() and not self._closed:
            self.tuning.curve.present_editor(self.get_root())

    def _close_curve(self):
        if self.tuning and self.tuning.curve:
            self.tuning.curve.close_editor()

    def _sync_timer(self, *_):
        if not self.get_mapped():
            self._close_curve()
        active = not self._closed and (self.get_mapped() or self._deadline is not None)
        if active and not self._timer:
            self._timer = GLib.timeout_add(500, self._tick)
        if not active and self._timer:
            GLib.source_remove(self._timer)
            self._timer = 0

    def _enabled(self):
        busy = bool(self._job and self._job[0] != "poll")
        pending = self._deadline is not None
        free = not (busy or pending)
        if self.tuning and self.tuning.curve:
            self.tuning.set_access(free and self._loaded and not self._monitor_only)
        self.spinner.set_visible(busy)
        self.menu.set_sensitive(self._loaded and free)
        self.scroll.set_sensitive(self._loaded and not busy)
        for i in (1, 2, 3):
            self.menu.get_toggle(i).set_enabled(not self._monitor_only)
            if self._tab_pages:
                self._tab_pages[i].set_sensitive(not self._monitor_only and not pending)
        self.gpu.set_sensitive(free and bool(self.gpu.values))
        self.reload_btn.set_sensitive(free)
        self.device_btn.set_sensitive(free and self._loaded and bool(pci_address(self.gpu.value)))
        editing = (
            not self._monitor_only
            and not pending
            and self._selected in (1, 2)
            and self.monitor is not None
        )
        for w in (self.cancel_btn, self.trial_btn):
            w.set_visible(editing)
            w.set_sensitive(free and self._loaded)
        for w in (self.keep_btn, self.revert_btn):
            w.set_visible(pending)
            w.set_sensitive(not busy and not self._monitor_only and self._can_finish)
        if not pending:
            self.countdown.set_text("")
        self.actions.set_visible(editing or pending)
        self.notice.set_visible(bool(self.notice.get_text()))
        self.footer.set_visible(self.actions.get_visible() or self.notice.get_visible())

    def _run(self, kind, fn, callback):
        if self._closed or (kind in self._MODIFY and self._monitor_only):
            return
        if self._job and self._job[0] != "poll":
            return
        future = self._pool.submit(fn)
        self._job = (kind, future)
        future.add_done_callback(lambda done: GLib.idle_add(self._complete, kind, done, callback))
        if kind != "poll":
            self._enabled()

    def _complete(self, kind, future, callback):
        if self._closed or self._job != (kind, future):
            return
        self._job = None
        try:
            result = future.result()
            if kind != "poll":
                self.notice.set_text("")
            callback(result)
        except Exception as exc:
            if kind == "load":
                self.status.set_text(
                    tr(
                        "无法读取显卡信息，请检查 corepilot-gpu.service 的运行状态及套接字权限。",
                        "Cannot read GPU information. Check corepilot-gpu.service and its socket permissions.",
                    )
                )
                self._loaded = False
            elif kind == "finish":
                self._can_finish = False
            elif kind == "poll":
                self.status.set_text(
                    tr(
                        "监测数据暂时不可用，请检查 corepilot-gpu.service 的运行状态。",
                        "Monitoring data is unavailable. Check whether corepilot-gpu.service is running.",
                    )
                )
            if kind != "poll":
                self.message(str(exc))
        self._enabled()
        self._sync_timer()

    def _tick(self):
        if self._closed:
            return GLib.SOURCE_REMOVE
        now = time.monotonic()
        if self._deadline is not None:
            left = max(0, math.ceil(self._deadline - now))
            self.countdown.set_text(tr("剩余 {} 秒，超时自动撤销", "Reverting in {} s").format(left))
            if not left and (not self._job or self._job[0] == "poll"):
                self._deadline = None
                self._can_finish = False
                self.reload()
                self._sync_timer()
                return GLib.SOURCE_CONTINUE
        if (
            self.get_mapped()
            and self._loaded
            and self.monitor
            and not self._job
            and now >= self._next_poll
        ):
            self._next_poll = now + 1
            self._run("poll", partial(self.client.poll, self._snapshot["id"]), self._polled)
        return GLib.SOURCE_CONTINUE

    def _polled(self, result):
        stats, profiles = result
        self._snapshot["stats"] = stats
        self.monitor.feed(stats)
        if self.tuning.curve:
            self.tuning.curve.feed(stats)
        self.fans.feed(stats)
        self._status(profiles)
        old = self._snapshot["profiles"]
        if any(old.get(k) != profiles.get(k) for k in ("current_profile", "auto_switch", "profiles")):
            self.notice.set_text(
                tr(
                    "显卡方案已变化，请重新读取后再编辑。",
                    "The GPU profile has changed. Reload it before editing.",
                )
            )

    def _status(self, profiles):
        mode = tr("自动切换", "Automatic") if profiles["auto_switch"] else tr("手动选择", "Manual")
        current = profiles["current_profile"] or tr("默认方案", "Default profile")
        self.status.set_text(
            tr("当前显卡方案  {}    ·    {}", "Active GPU profile  {}    ·    {}").format(current, mode)
        )
        self._on_profiles(profiles)

    def _switch(self, *_):
        if not self._loaded or self.gpu.value == self._snapshot["id"]:
            return
        target = self.gpu.value
        if self.has_edits():
            self.gpu.choose(self._snapshot["id"])
            self.confirm(
                tr("切换显卡", "Switch GPU"),
                tr("放弃未应用的调校设置并切换显卡？", "Discard unapplied changes and switch GPUs?"),
                lambda: self._load(target),
            )
        else:
            self._load(target)

    def _load(self, gpu):
        if self._deadline is None:
            self._close_curve()
            self._dismiss()
            self._run("load", partial(self.client.snapshot, gpu), self._build)

    def reload(self):
        self._load(self.gpu.value if self._loaded else None)

    def select(self, index):
        if index >= len(self._TABS) or index < 0:
            return
        if self._monitor_only and index in (1, 2, 3):
            index = 0
        self._selected = index
        self.menu.set_active(index)
        if self._tab_pages:
            self.stack.set_visible_child(self._tab_pages[index])
        self.scroll.get_vadjustment().set_value(0)
        self._enabled()

    def _build(self, snapshot):
        self._loaded = False
        self._close_curve()
        self._dismiss()
        self._snapshot = snapshot
        self.gpu.fill(
            ((d.get("name") or d["id"], d["id"]) for d in snapshot["devices"]), snapshot["id"]
        )
        self.monitor = self.tuning = self.fans = None
        self.profiles = _Profiles(self, snapshot["profiles"])
        if snapshot["id"] is not None:
            self.monitor = _Monitor()
            self.monitor.feed(snapshot["stats"])
            self.tuning = _Tuning(snapshot, self)
            if self.tuning.curve:
                self.monitor.append(
                    _button(tr("查看电压频率曲线", "View voltage–frequency curve"), self._open_curve)
                )
            self.fans = Fans(snapshot)
            self._tab_pages = [self.monitor, self.tuning, self.fans, self.profiles]
        else:
            self._tab_pages = [
                Adw.StatusPage(
                    title=tr("未发现可用显卡", "No GPUs available"), icon_name="video-display-symbolic"
                )
                for _ in self._TABS
            ]
            self._tab_pages[3] = self.profiles
        self.notice.set_text("\n".join(snapshot.get("warnings", [])))
        self.stack = Gtk.Stack(
            vhomogeneous=False,
            hhomogeneous=False,
            transition_type=Gtk.StackTransitionType.CROSSFADE,
            transition_duration=180,
            margin_top=10,
            margin_bottom=24,
            margin_start=PAGE_MARGIN,
            margin_end=PAGE_MARGIN,
        )
        for page in self._tab_pages:
            self.stack.add_child(page)
        self.scroll.set_child(clamp(self.stack))
        self._loaded = True
        self._next_poll = time.monotonic() + 1
        self.select(self._selected)
        self._status(snapshot["profiles"])

    def _open_device(self):
        pci = pci_address(self.gpu.value)
        if self._on_device and pci and self.device_btn.is_sensitive() and not self._closed:
            self._on_device(pci)

    def diagnostics_snapshot(self, pci):
        """仅向统一设备页提供与目标 PCI 地址相符的已加载数据。"""
        if self._loaded and not self._closed and pci and pci_address(self._snapshot["id"]) == pci:
            return self._snapshot

    def config(self):
        config = self.tuning.config()
        self.fans.apply_to(config)
        return config

    def has_edits(self):
        return self._loaded and not self._closed and self._dirty()

    def _dirty(self):
        if not self.monitor:
            return False
        try:
            return self.config() != self.tuning.initial
        except LactError:
            return True

    def trial(self):
        if self._closed or self._monitor_only or self.busy() or not self._loaded or not self.monitor:
            return
        try:
            config = self.config()
        except LactError as exc:
            self.message(str(exc))
            return
        if config == self.tuning.initial:
            self.message(tr("当前设置没有变化。", "No settings have changed."))
            return
        changed = [
            key
            for key in sorted(self.tuning.initial.keys() | config.keys())
            if self.tuning.initial.get(key) != config.get(key)
        ]
        names = {
            "gpu_clock_offsets": tr("核心频率偏移", "Core clock offset"),
            "mem_clock_offsets": tr("显存频率偏移", "VRAM clock offset"),
            "nvidia_gpu_vf_curve": tr("电压频率曲线", "Voltage–frequency curve"),
            "gpu_vf_curve": tr("核心电压频率曲线", "Core voltage–frequency curve"),
            "mem_vf_curve": tr("显存电压频率曲线", "VRAM voltage–frequency curve"),
            "power_cap": tr("功率上限", "Power limit"),
            "power_mizer_mode": "PowerMizer",
            "voltage_boost": tr("电压增强", "Voltage boost"),
            "fan_control_enabled": tr("风扇控制", "Fan control"),
            "fan_control_settings": tr("风扇参数", "Fan settings"),
            "pmfw_options": tr("风扇固件参数", "Fan firmware settings"),
            "min_memory_clock": tr("最低显存频率", "Minimum VRAM clock"),
            "max_memory_clock": tr("最高显存频率", "Maximum VRAM clock"),
            "min_core_clock": tr("最低核心频率", "Minimum core clock"),
            "max_core_clock": tr("最高核心频率", "Maximum core clock"),
            "nvidia_thermal_options": tr("目标温度", "Target temperature"),
        }
        fields = tr("、", ", ").join(names.get(k, k) for k in changed)
        name = self.gpu.get_selected_item().get_string()
        self.confirm(
            tr("试用显卡设置", "Try GPU settings"),
            tr(
                "将在 {} 上试用{}。频率和电压调整可能使系统失去响应。未及时确认时，显卡服务将恢复原设置。",
                "Try these settings on {}?\n{}\nChanging clocks or voltages may cause the system to stop responding. The GPU service will restore the previous settings if you do not confirm in time.",
            ).format(name, fields),
            lambda: self._run(
                "trial", partial(self.client.trial, self._snapshot, config), self._started
            ),
        )

    def _started(self, deadline):
        self._deadline = deadline
        self._can_finish = True
        self.select(0)
        self._next_poll = 0
        self.notice.set_text(
            tr(
                "已提交试用设置，确认运行稳定后再保留。",
                "Trial started. Check that the system is stable before keeping these settings.",
            )
        )
        self._tick()

    def finish(self, keep):
        if self._deadline and self._can_finish and time.monotonic() < self._deadline:
            self._run("finish", partial(self.client.finish, keep), self._finished)

    def _finished(self, _):
        self._deadline = None
        self._loaded = False
        self._load(self._snapshot["id"])

    def change(self, fn, selection=None):
        if self._closed or self._monitor_only or self.busy() or not self._loaded:
            return
        gpu = self._snapshot["id"]

        def apply():
            fn()
            return self.client.snapshot(gpu)

        def done(result):
            self._build(result)
            if selection:
                self.profiles.names.choose(selection)

        def run():
            self._run("change", apply, done)

        if self.has_edits():
            self.confirm(
                tr("重新读取设置", "Reload settings"),
                tr("继续将放弃尚未应用的调校设置。", "Reloading will discard unapplied changes."),
                run,
            )
        else:
            run()
