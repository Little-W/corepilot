# ruff: noqa: E402
"""CorePilot telemetry dashboard and verified integer workload."""

import math
from bisect import bisect_left
from collections import deque
from itertools import islice
from operator import itemgetter

import cairo
import gi

from i18n import tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango

from gtk_specs import limit_list, limit_name
from gtk_style import PAGE_MARGIN, choice_factory

SERIES = {
    "mhz": (tr("忙碌频率", "Active clock"), "GHz", 5000, 1000, 2),
    "temp": (tr("封装温度", "Package temp."), "°C", 100, 1, 0),
    "watts": (tr("封装功耗", "Package power"), "W", 150, 1, 1),
    "load": (tr("处理器负载", "CPU load"), "%", 100, 1, 0),
    "cpu_temp": (tr("CPU 温度", "CPU temp."), "°C", 100, 1, 0),
    "cpu_fan_pct": (tr("CPU 风扇", "CPU fan"), "%", 100, 1, 0),
    "gpu_temp": (tr("GPU 温度", "GPU temp."), "°C", 100, 1, 0),
    "gpu_fan_pct": (tr("GPU 风扇", "GPU fan"), "%", 100, 1, 0),
    "gpu_load": (tr("显卡负载", "GPU load"), "%", 100, 1, 0),
    "gpu_watts": (tr("显卡功耗", "GPU power"), "W", 150, 1, 1),
    "vram_pct": (tr("显存使用率", "VRAM usage"), "%", 100, 1, 0),
    "battery": (tr("电池电量", "Battery"), "%", 100, 1, 0),
}
COLORS = [(0.20, 0.54, 0.94), (0.93, 0.49, 0.22), (0.57, 0.45, 0.89), (0.08, 0.66, 0.67)]
_SAMPLE_TIME = itemgetter("monotonic")


def fmt(value, n=0):
    return "—" if value is None else f"{value:.{n}f}"


def box(vertical=False, gap=8, pad=0, **kw):
    w = Gtk.Box(
        orientation=Gtk.Orientation.VERTICAL if vertical else Gtk.Orientation.HORIZONTAL,
        spacing=gap,
        **(dict(margin_start=pad, margin_end=pad, margin_top=pad, margin_bottom=pad) | kw),
    )
    return w


def scroll(content):
    return Gtk.ScrolledWindow(child=content, hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)


def label(text="", *classes, **kw):
    return Gtk.Label(label=text, css_classes=list(classes), **kw)


def action(title, callback, *classes, **kw):
    b = Gtk.Button(label=title, css_classes=list(classes), valign=Gtk.Align.CENTER, **kw)
    b.connect("clicked", lambda *_: callback())
    return b


def _compact_choice_factory():
    factory = Gtk.SignalListItemFactory()

    def setup(_factory, item):
        item.set_child(Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END))

    def bind(_factory, item):
        text = item.get_item().get_string()
        row_label = item.get_child()
        row_label.set_label(text)
        row_label.set_tooltip_text(text)

    factory.connect("setup", setup)
    factory.connect("bind", bind)
    return factory


def segmented(names, on_select):
    bar = box(gap=2, css_classes=["segments"])
    first = None
    for i, name in enumerate(names):
        b = Gtk.ToggleButton(label=name)
        if first is None:
            first = b
            b.set_active(True)
        else:
            b.set_group(first)
        b.connect("toggled", lambda w, n=i: on_select(n) if w.get_active() else None)
        bar.append(b)
    return bar


class Dial(Gtk.Button):
    def __init__(self, color):
        super().__init__(css_classes=["dial"], hexpand=True)
        self.color = color
        self.fraction = 0.0
        self._accessible_label = ""
        self.arc = Gtk.DrawingArea(content_height=90)
        self.arc.set_draw_func(self.draw)
        overlay = Gtk.Overlay(child=self.arc)
        self.reading = label("—", "title-2", "numeric", valign=Gtk.Align.CENTER, margin_top=6)
        self.unit = label("", "caption", "dim-label", valign=Gtk.Align.END, margin_bottom=5)
        overlay.add_overlay(self.reading)
        overlay.add_overlay(self.unit)
        col = box(True, gap=3)
        self.title = label("", "heading")
        self.peak = label("", "caption", "dim-label", "numeric")
        for child in (self.title, overlay, self.peak):
            col.append(child)
        self.set_child(col)
        self.anim = Adw.TimedAnimation.new(
            self, 0, 0, 325, Adw.CallbackAnimationTarget.new(self.advance)
        )
        self.anim.set_easing(Adw.Easing.EASE_OUT_CUBIC)

    def advance(self, v):
        if v != self.fraction:
            self.fraction = v
            self.arc.queue_draw()

    def draw(self, area, c, w, h):
        cx, cy = w / 2, h * 0.59
        radius = min(w * 0.43, h * 0.51)
        c.set_line_cap(cairo.LINE_CAP_ROUND)
        c.set_line_width(6)
        start = math.pi * 0.8
        for frac, alpha in ((1, 0.17), (self.fraction, 1.0)):
            if frac <= 0:
                continue
            c.set_source_rgba(*self.color, alpha)
            c.arc(cx, cy, radius, start, start + math.pi * 1.4 * frac)
            c.stroke()

    def show_reading(self, key, value, peak, active, title=None):
        default_title, unit, maximum, scale, n = SERIES[key]
        title = title or default_title
        reading = fmt(value / scale if value is not None else None, n)
        self.title.set_label(title)
        self.unit.set_label(unit)
        self.reading.set_label(reading)
        self.peak.set_label(tr("峰值  ", "Peak  ") + fmt(peak / scale if peak is not None else None, n))
        accessible_label = f"{title} {reading} {unit}"
        if accessible_label != self._accessible_label:
            self.update_property([Gtk.AccessibleProperty.LABEL], [accessible_label])
            self._accessible_label = accessible_label
        (self.add_css_class if active else self.remove_css_class)("chosen")
        target = min(1, max(0, (value or 0) / maximum))
        if target == self.anim.get_value_to():
            return
        self.anim.set_value_from(self.fraction)
        self.anim.set_value_to(target)
        if self.get_mapped():
            self.anim.reset()
            self.anim.play()
        else:
            self.advance(target)


class Dashboard(Gtk.ScrolledWindow):
    GROUPS = {
        "性能": ("mhz", "temp", "watts", "load"),
        "散热": ("cpu_temp", "cpu_fan_pct", "gpu_temp", "gpu_fan_pct"),
        "系统": ("gpu_load", "gpu_watts", "vram_pct", "battery"),
    }

    @staticmethod
    def enrich(r, devices, settings, gpu_id=None):
        """Add readings to a telemetry sample without polling or waking any device."""
        from math import isfinite

        def reading(value, maximum=None):
            if type(value) in (int, float) and isfinite(value) and value >= 0:
                if maximum is None or value <= maximum:
                    return value
            return None

        def percent(value, maximum):
            if value is None or not maximum:
                return None
            return min(100, round(100 * value / maximum, 2))

        devices = devices or {}
        settings = settings or {}
        # On the G15, keep tracking the discrete GPU even when it suspends.
        gpus = devices.get("gpus") or []
        if gpu_id is None:
            gpu = next((g for g in gpus if g.get("vendor") != "Intel"), gpus[0] if gpus else {})
        else:
            gpu = next((g for i, g in enumerate(gpus) if Dashboard.gpu_key(g, i) == gpu_id), {})
        vendor = gpu.get("vendor")
        if gpu.get("state") in ("suspended", "suspending", "resuming"):
            gpu = {}
        gpu_load = reading(gpu.get("load"), 100)
        active_time = reading(gpu.get("active_pct"), 100) if vendor == "Intel" else None
        use_active_time = gpu_load is None and active_time is not None
        r.update(
            cpu_temp=reading(r.get("temp"), 150),
            gpu_temp=reading(gpu.get("temp"), 150),
            gpu_load=active_time if use_active_time else gpu_load,
            gpu_load_kind="active_time" if use_active_time else "load",
            gpu_watts=reading(gpu.get("watts")),
            vram_pct=percent(reading(gpu.get("memory_used")), reading(gpu.get("memory_total"))),
        )
        fans = devices.get("fans") or []
        for role in ("cpu", "gpu"):
            if role == "gpu" and vendor == "Intel":
                r["gpu_fan_pct"] = reading(gpu.get("fan_pct"), 100)
                continue
            fan = max(
                (f for f in fans if role in f.get("name", "").lower().replace("_", " ").split()),
                key=lambda f: f.get("source") == "alienware_wmi",
                default={},
            )
            rpm = reading(fan.get("rpm"))
            if rpm is None and role == "cpu":
                rpm = reading(r.get("fan"))
            maximum = reading(fan.get("max_rpm")) or reading(settings.get(f"dell_fan_{role}_max"))
            ratio = percent(rpm, maximum)
            if ratio is None and role == "gpu":
                ratio = reading(gpu.get("fan_pct"), 100)
            r[f"{role}_fan_pct"] = ratio
        return r

    @staticmethod
    def gpu_key(gpu, index):
        return gpu.get("pci") or f"{gpu.get('vendor', 'GPU')}:{index}"

    def __init__(self, reset, details):
        super().__init__(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        self.history = deque(maxlen=1210)
        self.peaks = {}
        self.limits = {}
        self._selected = {k: v[0] for k, v in self.GROUPS.items()}
        self.gpu_id = None
        self.gpu_entries = []
        self.gpu_devices = {}
        self.gpu_settings = {}
        self.gpu_selecting = False
        self.group = "性能"
        main = box(True, 16, PAGE_MARGIN)
        self.set_child(main)
        toolbar = box()
        segment = segmented(
            [tr("性能", "Performance"), tr("散热", "Cooling"), tr("系统", "System")], self.switch
        )
        self.groups = {}
        child = segment.get_first_child()
        for group in self.GROUPS:
            self.groups[group] = child
            child = child.get_next_sibling()
        toolbar.append(segment)
        toolbar.append(Gtk.Box(hexpand=True))
        self.period = Gtk.DropDown.new_from_strings(
            [tr("最近 60 秒", "Last 60 s"), tr("最近 5 分钟", "Last 5 min")]
        )
        self.period.set_list_factory(choice_factory())
        toolbar.append(self.period)
        toolbar.append(action(tr("重置峰值", "Reset peaks"), reset, "flat"))
        main.append(toolbar)
        dials_section = box(True, gap=6)
        self.gpu_bar = box(gap=10, visible=False)
        self.gpu_selector = box(gap=4, valign=Gtk.Align.CENTER)
        self.gpu_selector.append(
            Gtk.Image(icon_name="video-display-symbolic", pixel_size=15, css_classes=["dim-label"])
        )
        self.gpu_choice = Gtk.DropDown(valign=Gtk.Align.CENTER)
        self.gpu_choice.add_css_class("flat")
        self.gpu_choice.set_factory(_compact_choice_factory())
        self.gpu_choice.set_list_factory(choice_factory())
        self.gpu_choice.set_tooltip_text(
            tr("选择系统页监测的显卡", "Select the GPU monitored on the System tab")
        )
        self.gpu_choice.connect("notify::selected", self._select_gpu)
        self.gpu_selector.append(self.gpu_choice)
        self.gpu_bar.append(self.gpu_selector)
        self.gpu_status = label(
            "",
            "caption",
            "dim-label",
            "numeric",
            xalign=1,
            hexpand=True,
            ellipsize=Pango.EllipsizeMode.END,
            valign=Gtk.Align.CENTER,
            visible=False,
        )
        self.gpu_bar.append(self.gpu_status)
        dials_section.append(self.gpu_bar)
        line = box(gap=10, homogeneous=True)
        self.dials = []
        for i, color in enumerate(COLORS):
            w = Dial(color)
            w.connect("clicked", lambda _, n=i: self.choose(self.GROUPS[self.group][n]))
            self.dials.append(w)
            line.append(w)
        dials_section.append(line)
        main.append(dials_section)
        trend = box(True, 6, 0, css_classes=["card", "inset"])
        head = box()
        self.metric = Gtk.DropDown.new_from_strings([t[0] for t in SERIES.values()])
        self.metric_selecting = False
        self.metric.set_list_factory(choice_factory())
        self.metric.add_css_class("flat")
        self.metric.connect("notify::selected", self._metric_changed)
        head.append(self.metric)
        self.legend = label("", "caption", "numeric", xalign=0, hexpand=True)
        self.span = label("", "dim-label", "caption")
        head.append(self.legend)
        head.append(self.span)
        trend.append(head)
        self.chart = Gtk.DrawingArea(content_height=146)
        self.pointer = None
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", lambda _, x, y: self.hover(x))
        motion.connect("leave", lambda *_: self.hover(None))
        self.chart.add_controller(motion)
        self.chart.set_draw_func(self.draw)
        self.cursor = Gtk.DrawingArea(can_target=False)
        self.cursor.set_draw_func(self.draw_cursor)
        chart_overlay = Gtk.Overlay(child=self.chart)
        chart_overlay.add_overlay(self.cursor)
        trend.append(chart_overlay)
        self.period.connect("notify::selected", lambda *_: self.refresh())
        main.append(trend)
        group = Adw.PreferencesGroup(title=tr("物理核心", "Physical cores"))
        self.fan = label("", "caption", "dim-label")
        group.set_header_suffix(self.fan)
        self.grid = Gtk.Grid(
            column_homogeneous=True, column_spacing=24, row_spacing=10, css_classes=["card", "inset"]
        )
        group.add(self.grid)
        self.cores = []
        main.append(group)
        row = box()
        self.reason = label("", "caption", xalign=0, hexpand=True, wrap=True)
        row.append(self.reason)
        row.append(action(tr("限制记录", "Limit history"), details, "flat"))
        main.append(row)
        self.connect("map", lambda *_: self.refresh())
        self.refresh()

    def switch(self, index):
        group = tuple(self.GROUPS)[index]
        if group != self.group:
            self.group = group
            self.refresh()

    def set_devices(self, devices, settings):
        self.gpu_devices, self.gpu_settings = devices or {}, settings or {}
        gpus = self.gpu_devices.get("gpus") or []
        entries = [
            (self.gpu_key(gpu, index), gpu.get("name") or gpu.get("vendor") or f"GPU {index}")
            for index, gpu in enumerate(gpus)
        ]
        if entries != self.gpu_entries:
            old = self.gpu_id
            self.gpu_entries = entries
            keys = [key for key, _ in entries]
            if old not in keys:
                self.gpu_id = next(
                    (
                        self.gpu_key(gpu, i)
                        for i, gpu in enumerate(gpus)
                        if gpu.get("vendor") != "Intel"
                    ),
                    keys[0] if keys else None,
                )
            self.gpu_selecting = True
            try:
                self.gpu_choice.set_model(Gtk.StringList.new([name for _, name in entries]))
                if self.gpu_id in keys:
                    self.gpu_choice.set_selected(keys.index(self.gpu_id))
            finally:
                self.gpu_selecting = False
            if old is not None and old != self.gpu_id:
                self._gpu_changed()
        self._gpu_status()

    def _update_gpu_bar(self):
        in_system = self.group == "系统"
        multi_gpu = len(self.gpu_entries) > 1
        has_status = bool(self.gpu_status.get_label())
        self.gpu_selector.set_visible(multi_gpu)
        self.gpu_status.set_xalign(1 if multi_gpu else 0)
        self.gpu_status.set_visible(has_status)
        self.gpu_bar.set_visible(in_system and (multi_gpu or has_status))

    def _select_gpu(self, dropdown, *_):
        index = dropdown.get_selected()
        if self.gpu_selecting or index >= len(self.gpu_entries):
            return
        selected = self.gpu_entries[index][0]
        if selected != self.gpu_id:
            self.gpu_id = selected
            self._gpu_changed()
            self._gpu_status()

    def _gpu_status(self):
        gpu = next(
            (
                g
                for i, g in enumerate(self.gpu_devices.get("gpus", ()))
                if self.gpu_key(g, i) == self.gpu_id
            ),
            {},
        )
        readings = []
        awake = gpu.get("state") not in ("suspended", "suspending", "resuming")
        active = gpu.get("active_pct")
        mhz = gpu.get("mhz")
        if awake and type(active) in (int, float) and math.isfinite(active) and 0 <= active <= 100:
            readings.append(tr("活跃时间 {}%", "Active time {}%").format(fmt(active, 1)))
        if awake and type(mhz) in (int, float) and math.isfinite(mhz) and mhz >= 0:
            readings.append(tr("频率 {} MHz", "Clock {} MHz").format(fmt(mhz)))
        if gpu.get("state") in ("suspended", "suspending"):
            readings.append(tr("显卡已休眠", "GPU suspended"))
        self.gpu_status.set_label("   ·   ".join(readings))
        self._update_gpu_bar()

    def _gpu_changed(self):
        keys = ("gpu_temp", "gpu_fan_pct", "gpu_load", "gpu_watts", "vram_pct")
        for key in keys:
            self.peaks.pop(key, None)
        for index, record in enumerate(self.history):
            self.history[index] = dict(record, **dict.fromkeys(keys))
        if self.history:
            current = self.enrich(self.history[-1], self.gpu_devices, self.gpu_settings, self.gpu_id)
            for key in keys:
                if current.get(key) is not None:
                    self.peaks[key] = current[key]
        self.refresh()

    def choose(self, key):
        group = next(name for name, keys in self.GROUPS.items() if key in keys)
        if group == self.group and key == self._selected[group]:
            return
        self.group = group
        self._selected[group] = key
        self.groups[group].set_active(True)
        self.refresh()

    def _metric_changed(self, dropdown, *_):
        index = dropdown.get_selected()
        if not self.metric_selecting and index < len(SERIES):
            self.choose(tuple(SERIES)[index])

    def reset(self):
        self.peaks.clear()
        self.limits.clear()
        if self.history:
            self.peaks.update(
                {k: self.history[-1][k] for k in SERIES if self.history[-1].get(k) is not None}
            )
        self.refresh()

    def feed(self, r):
        self.history.append(r)
        for k in SERIES:
            if r.get(k) is not None:
                self.peaks[k] = max(self.peaks.get(k, 0), r[k])
        for reason in r.get("limits", []):
            self.limits[reason] = r["time"]
        if self.get_mapped():
            self.refresh()

    def refresh(self):
        self._update_gpu_bar()
        r = self.history[-1] if self.history else {}
        key = self._selected[self.group]
        gpu_title = (
            tr("GPU 活跃时间", "GPU active time")
            if r.get("gpu_load_kind") == "active_time"
            else SERIES["gpu_load"][0]
        )
        for w, k in zip(self.dials, self.GROUPS[self.group]):
            w.show_reading(
                k, r.get(k), self.peaks.get(k), k == key, gpu_title if k == "gpu_load" else None
            )
        self.dials[0].set_tooltip_text(
            tr("忙碌时的平均频率", "Average frequency while active")
            if r.get("precise")
            else tr("系统频率估算值", "Estimated CPU frequency")
        ) if self.group == "性能" else self.dials[0].set_tooltip_text(None)
        if self.group == "系统" and r.get("gpu_load_kind") == "active_time":
            self.dials[0].set_tooltip_text(
                tr("根据显卡未进入 RC6 休眠的时间计算", "Time the GPU spent outside RC6 sleep")
            )
        _, unit, maximum, scale, _ = SERIES[key]
        self.metric_selecting = True
        try:
            model = self.metric.get_model()
            index = tuple(SERIES).index("gpu_load")
            if model.get_string(index) != gpu_title:
                model.splice(index, 1, [gpu_title])
            self.metric.set_selected(tuple(SERIES).index(key))
        finally:
            self.metric_selecting = False
        self.hover(self.pointer)
        self.span.set_label(tr("上限 ", "Max ") + fmt(maximum / scale) + " " + unit)
        self.chart.queue_draw()
        if self.pointer is not None:
            self.cursor.queue_draw()
        self.fan.set_label(tr("风扇  ", "Fan  ") + fmt(r.get("fan")) + " RPM")
        for i, c in enumerate(r.get("cores", [])):
            if i >= len(self.cores):
                row = box()
                row.append(label(tr("核心 {}", "Core {}").format(c["id"]), "caption"))
                bar = Gtk.ProgressBar(hexpand=True, valign=Gtk.Align.CENTER)
                row.append(bar)
                text = label("", "caption", "numeric", ellipsize=Pango.EllipsizeMode.END)
                row.append(text)
                self.grid.attach(row, i % 2, i // 2, 1, 1)
                self.cores.append((bar, text))
            bar, text = self.cores[i]
            bar.set_fraction(min(1, max(0, (c["load"] or 0) / 100)))
            text.set_label(
                f"{fmt(c['mhz'] / 1000 if c['mhz'] else None, 2)} GHz    {fmt(c['temp'])} °C    {fmt(c['load'])}%"
            )
        self.reason.set_label(
            tr("当前限制    ", "Active limits    ")
            + (
                limit_list(r.get("limits", []))
                or (tr("无", "None") if r.get("limits_available") else tr("暂无数据", "No data"))
            )
        )
        self.reason.set_tooltip_text(
            "\n".join(f"{limit_name(x)}   {t}" for x, t in self.limits.items()) or None
        )

    def hover(self, x):
        if x != self.pointer:
            self.pointer = x
            self.cursor.queue_draw()
        t = ""
        if x is not None and self.history:
            k = self._selected[self.group]
            seconds = (60, 300)[self.period.get_selected()]
            when = self.history[-1]["monotonic"] - seconds * (
                1 - x / max(self.chart.get_width() - 4, 1)
            )
            if when >= self.history[0]["monotonic"] - 1:
                index = bisect_left(self.history, when, key=_SAMPLE_TIME)
                r = self.history[max(0, index - 1)]
                if index < len(self.history):
                    following = self.history[index]
                    if abs(following["monotonic"] - when) < abs(r["monotonic"] - when):
                        r = following
                _, unit, _, scale, n = SERIES[k]
                t = (
                    r.get("time", "")
                    + "   "
                    + fmt(r[k] / scale if r.get(k) is not None else None, n)
                    + " "
                    + unit
                )
        self.legend.set_label(t)

    def draw_cursor(self, area, c, w, h):
        if self.pointer is None or not self.history:
            return
        key = self._selected[self.group]
        color = COLORS[self.GROUPS[self.group].index(key)]
        c.set_line_width(1)
        c.set_source_rgba(*color, 0.6)
        c.move_to(self.pointer, 0)
        c.line_to(self.pointer, h - 20)
        c.stroke()

    def draw(self, area, c, w, h):
        k = self._selected[self.group]
        color = COLORS[self.GROUPS[self.group].index(k)]
        seconds = (60, 300)[self.period.get_selected()]
        maximum = SERIES[k][2]
        fg = area.get_color()
        c.set_line_width(1)
        c.set_font_size(11)
        c.set_source_rgba(fg.red, fg.green, fg.blue, 0.10)
        for i in range(5):
            y = (h - 20) * i / 4 + 0.5
            c.move_to(0, y)
            c.line_to(w, y)
        for i in range(7):
            x = (w - 1) * i / 6 + 0.5
            c.move_to(x, 0)
            c.line_to(x, h - 20)
        c.stroke()
        c.set_source_rgba(fg.red, fg.green, fg.blue, 0.65)
        for i in range(7):
            x = (w - 1) * i / 6 + 0.5
            t = f"{round(seconds * (6 - i) / 6)}s"
            c.move_to(max(0, min(w - c.text_extents(t).width - 1, x - 11)), h - 3)
            c.show_text(t)
        if not self.history:
            return
        now = self.history[-1]["monotonic"]
        first = bisect_left(self.history, now - seconds, key=_SAMPLE_TIME)
        fill = cairo.LinearGradient(0, 0, 0, h)
        fill.add_color_stop_rgba(0, *color, 0.42)
        fill.add_color_stop_rgba(1, *color, 0.05)
        part = []

        def segment():
            if not part:
                return
            c.set_source_rgb(*color)
            c.set_line_width(2)
            c.new_path()
            c.move_to(*part[0])
            for x, y in part[1:]:
                c.line_to(x, y)
            c.stroke_preserve()
            c.line_to(part[-1][0], h - 20)
            c.line_to(part[0][0], h - 20)
            c.close_path()
            c.set_source(fill)
            c.fill()
            c.arc(*part[-1], 3, 0, math.tau)
            c.set_source_rgb(*color)
            c.fill()
            part.clear()

        for r in islice(self.history, first, None):
            x = (1 - (now - r["monotonic"]) / seconds) * (w - 4)
            if r.get(k) is None:
                segment()
                continue
            part.append((x + 1, 3 + (h - 26) * (1 - min(1, r[k] / maximum))))
        segment()
