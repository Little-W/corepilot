"""GTK fan controls and live fan curve editing for LACT devices."""

from bisect import bisect_left
from math import isfinite
from struct import pack, unpack

import gi

gi.require_foreign("cairo")
gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
gi.require_version("PangoCairo", "1.0")
from gi.repository import Adw, GObject, Gtk, Pango, PangoCairo  # noqa: E402

from gtk_gpu_widgets import _button, _Choice, _field, _group, _label, _row, _spin, _value  # noqa: E402
from gtk_style import SECTION_GAP  # noqa: E402
from i18n import tr  # noqa: E402
from lact_client import LactError  # noqa: E402

_DEFAULT_POINTS = ((40, 30), (50, 35), (60, 50), (70, 75), (80, 100))
_DEFAULT_DELAY = 5000
_DEFAULT_THRESHOLD = 2
# The pinned LACT protocol exposes PMFW ranges but omits the five firmware slots.
_PMFW_POINTS = 5
_SENSOR_LABELS = {
    "edge": tr("核心温度", "Core temperature"),
    "junction": tr("热点温度", "Hotspot temperature"),
    "hotspot": tr("热点温度", "Hotspot temperature"),
    "mem": tr("显存温度", "VRAM temperature"),
    "gpu": tr("核心温度", "Core temperature"),
}


def _clamp(value, lo, hi):
    return max(lo, min(hi, value))


def _reading(value, spec, unit):
    return tr("暂无读数", "No reading") if value is None else f"{value:{spec}}{unit}"


def _at_temperature(points, temp):
    index = bisect_left(points, (temp,))
    if index == 0:
        return points[0][1]
    if index == len(points):
        return points[-1][1]
    left, right = points[index - 1 : index + 1]
    return left[1] + (right[1] - left[1]) * (temp - left[0]) / (right[0] - left[0])


def _fit_points(points, limits, count=None):
    lo, hi, minimum, maximum = limits
    if count is not None and count <= hi - lo + 1 and len(points) != count:
        temps = [round(lo + i * (hi - lo) / (count - 1)) for i in range(count)]
        points = [(temp, _at_temperature(points, temp)) for temp in temps]
    points = points[: hi - lo + 1]
    fitted = []
    for index, (temp, duty) in enumerate(points):
        floor = fitted[-1][0] + 1 if fitted else lo
        ceiling = hi - (len(points) - index - 1)
        fitted.append((_clamp(temp, floor, ceiling), _clamp(duty, minimum, maximum)))
    return fitted


def _pmfw_fraction(percent):
    # LACT multiplies by 100 in f32, then truncates to an integer for the firmware.
    def f32(value):
        return unpack("f", pack("f", value))[0]

    fraction = percent / 100
    return fraction if int(f32(f32(fraction) * 100)) == percent else fraction + 0.0000001


class _FanPlot(Gtk.DrawingArea):
    def __init__(self, points, limits):
        super().__init__(hexpand=True, content_height=262)
        self.points = points
        self.limits = limits
        self.index = 0
        self.hover = None
        self.live = (None, None, None)
        self.set_draw_func(self._draw)
        self.style = Adw.StyleManager.get_default()
        self._style_handler = None
        self.connect("map", self._map)
        self.connect("unmap", self._unmap)

    def _map(self, *_):
        self._style_handler = self.style.connect("notify::dark", lambda *_: self.queue_draw())

    def _unmap(self, *_):
        if self._style_handler is not None:
            self.style.disconnect(self._style_handler)
            self._style_handler = None

    @staticmethod
    def _bounds(width, height):
        return 60, 30, max(61, width - 30), max(31, height - 42)

    def xy(self, temp, duty, width=None, height=None):
        left, top, right, bottom = self._bounds(width or self.get_width(), height or self.get_height())
        lo, hi, minimum, maximum = self.limits
        x = (temp - lo) / (hi - lo) if hi > lo else 0.5
        y = (duty - minimum) / (maximum - minimum) if maximum > minimum else 0.5
        return left + x * (right - left), bottom - y * (bottom - top)

    def from_xy(self, x, y):
        left, top, right, bottom = self._bounds(self.get_width(), self.get_height())
        lo, hi, minimum, maximum = self.limits
        return (
            lo + (x - left) * (hi - lo) / (right - left),
            minimum + (bottom - y) * (maximum - minimum) / (bottom - top),
        )

    def hit(self, x, y):
        close = []
        for index, (temp, duty) in enumerate(self.points):
            px, py = self.xy(temp, duty)
            if abs(x - px) <= 15 and abs(y - py) <= 13:
                close.append(((x - px) ** 2 + (y - py) ** 2, index))
        return min(close)[1] if close else None

    def _draw(self, _widget, cr, width, height):
        left, top, right, bottom = self._bounds(width, height)
        lo, hi, minimum, maximum = self.limits
        dark = self.style.get_dark()
        bg = (0.15, 0.15, 0.15) if dark else (1, 1, 1)
        foreground = self.get_color()
        fg = foreground.red, foreground.green, foreground.blue
        accent = self.style.get_accent_color_rgba()
        curve_color = accent.red, accent.green, accent.blue
        live_color = (1, 0.73, 0.34) if dark else (0.59, 0.30, 0.04)
        cr.set_source_rgb(*bg)
        cr.paint()
        layout = PangoCairo.create_layout(cr)
        layout.set_font_description(Pango.FontDescription.from_string("Sans 10"))

        def measure(string):
            layout.set_text(string, -1)
            return layout.get_pixel_size()

        def label(string, x, y, color=fg, align=0):
            tw, _ = measure(string)
            cr.set_source_rgb(*color)
            cr.move_to(x - tw * align, y)
            PangoCairo.show_layout(cr, layout)

        def segment(x1, y1, x2, y2):
            cr.move_to(x1, y1)
            cr.line_to(x2, y2)
            cr.stroke()

        def dot(x, y, radius, color):
            cr.set_source_rgb(*color)
            cr.arc(x, y, radius, 0, 6.283185307)
            cr.fill()

        cr.set_line_width(1)
        temp_ticks = sorted({round(lo + (hi - lo) * i / 5) for i in range(6)})
        duty_ticks = (
            [minimum + (maximum - minimum) * i / 4 for i in range(5)]
            if maximum > minimum
            else [minimum]
        )
        for temp in temp_ticks:
            x, _ = self.xy(temp, minimum, width, height)
            cr.set_source_rgba(*fg, 0.18)
            segment(x, top, x, bottom)
            label(str(temp), x, bottom + 7, align=0.5)
        for duty in duty_ticks:
            _, y = self.xy(lo, duty, width, height)
            cr.set_source_rgba(*fg, 0.18)
            segment(left, y, right, y)
            label(f"{duty:.0f}%", left - 8, y - 8, align=1)
        duty_label = tr("占空比", "Duty cycle")
        label(duty_label, 10, 6)
        label(tr("温度（°C）", "Temperature (°C)"), (left + right) / 2, height - 19, align=0.5)

        cr.set_source_rgb(*curve_color)
        cr.set_line_width(2.5)
        cr.move_to(*self.xy(lo, self.points[0][1], width, height))
        coords = [self.xy(t, p, width, height) for t, p in self.points]
        for x, y in coords:
            cr.line_to(x, y)
        cr.line_to(*self.xy(hi, self.points[-1][1], width, height))
        cr.stroke()

        temp, duty, rpm = self.live
        x = self.xy(temp, minimum, width, height)[0] if temp is not None and lo <= temp <= hi else None
        y = (
            self.xy(lo, duty, width, height)[1]
            if duty is not None and minimum <= duty <= maximum
            else None
        )
        cr.set_source_rgb(*live_color)
        cr.set_line_width(1.5)
        cr.set_dash([4, 4])
        if x is not None:
            segment(x, top, x, bottom)
        if y is not None:
            segment(left, y, right, y)
        cr.set_dash([])
        if x is not None and y is not None:
            dot(x, y, 5, bg)
            dot(x, y, 3.5, live_color)
        if temp is not None:
            live_text = f"{temp:g} °C"
            if rpm is not None:
                live_text += f" · {rpm:,d} RPM"
            tw, _ = measure(live_text)
            anchor = x if x is not None else right
            start = max(left, 18 + measure(duty_label)[0])
            label(live_text, _clamp(anchor - tw / 2, start, width - tw - 6), 6, live_color)
        elif rpm is not None:
            label(f"{rpm:,d} RPM", right, 6, live_color, align=1)

        for index, (x, y) in enumerate(coords):
            emphasized = index in (self.index, self.hover)
            dot(x, y, 7 if emphasized else 5.5, bg)
            dot(x, y, 5.5 if emphasized else 4, curve_color)
            if emphasized:
                dot(x, y, 2, bg)

        # Keep the active point legible when several points occupy adjacent degrees.
        placed = []
        order = dict.fromkeys(i for i in (self.hover, self.index, *range(len(coords))) if i is not None)
        for index in order:
            x, y = coords[index]
            temp, duty = self.points[index]
            precision = 1 if index in (self.index, self.hover) else 0
            text = f"{temp} °C · {duty:.{precision}f}%"
            tw, th = measure(text)
            start = _clamp(x - tw / 2, 2, width - tw - 2)
            for end in (y - th - 11, y + 10):
                if end < top or end + th > bottom:
                    continue
                if any(
                    start < r and start + tw + 4 > left_edge and end < b and end + th > t
                    for left_edge, t, r, b in placed
                ):
                    continue
                cr.set_source_rgb(*bg)
                cr.rectangle(start - 2, end, tw + 4, th)
                cr.fill()
                label(text, start, end)
                placed.append((start - 4, end, start + tw + 4, end + th))
                break


class _FanCurve(Gtk.Box):
    def __init__(self, points, limits, fixed_count, default_options):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self.limits = limits
        self.fixed_count = fixed_count
        self.initial = _fit_points(points, limits, fixed_count)
        self.plot = _FanPlot(self.initial.copy(), limits)
        self.append(self.plot)
        self._syncing = False
        self._start = None
        self._default_options = default_options

        self.add_btn = _button(tr("添加点", "Add point"), self.add_point)
        self.remove_btn = _button(tr("移除末点", "Remove last point"), self.remove_point)
        self.reset_btn = _button(tr("恢复默认", "Restore defaults"), self.reset)
        self.add_btn.set_tooltip_text(
            tr("在曲线的高温端添加一个控制点", "Add a point at the high-temperature end of the curve")
        )
        self.remove_btn.set_tooltip_text(
            tr("移除温度最高的控制点", "Remove the point with the highest temperature")
        )
        toolbar = _row(self.add_btn, self.remove_btn, self.reset_btn)
        toolbar.set_halign(Gtk.Align.END)
        self.append(toolbar)
        self.add_btn.set_visible(fixed_count is None)
        self.remove_btn.set_visible(fixed_count is None)

        self.pick = _Choice()
        lo, hi, minimum, maximum = limits
        self.x = _spin(lo, hi, lo)
        self.y = _spin(minimum, maximum, minimum, 0 if fixed_count else 1)
        controls = Gtk.Box(spacing=8, homogeneous=True)
        for title, control in [
            (tr("控制点", "Control point"), self.pick),
            (tr("温度（°C）", "Temperature (°C)"), self.x),
            (tr("占空比（%）", "Duty cycle (%)"), self.y),
        ]:
            control.set_hexpand(True)
            column = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
            label = _label(title)
            label.set_mnemonic_widget(control)
            column.append(label)
            column.append(control)
            controls.append(column)
        self.append(controls)

        self.pick.connect("notify::selected", self._select)
        self.x.connect("value-changed", self._edit, False)
        self.y.connect("value-changed", self._edit, True)
        self.drag = Gtk.GestureDrag(button=1)
        self.drag.connect("drag-begin", self._drag_begin)
        self.drag.connect("drag-update", self._drag_update)
        self.drag.connect("drag-end", self._drag_end)
        self.drag.connect("cancel", self._drag_end)
        self.plot.add_controller(self.drag)
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", self._motion)
        motion.connect("leave", self._leave)
        self.plot.add_controller(motion)
        self._refresh(0)

    def _refresh(self, index):
        points = self.plot.points
        self._syncing = True
        self.plot.index = index
        self.pick.fill(((f"{i + 1} · {t} °C", i) for i, (t, _) in enumerate(points)), index)
        self._set_inputs()
        self._syncing = False
        lo, hi, _, _ = self.limits
        self.add_btn.set_sensitive(len(points) < hi - lo + 1)
        self.remove_btn.set_sensitive(len(points) > 1)
        self.plot.queue_draw()

    def _temperature_bounds(self):
        points = self.plot.points
        index = self.plot.index
        lo, hi, _, _ = self.limits
        return (
            points[index - 1][0] + 1 if index else lo,
            points[index + 1][0] - 1 if index + 1 < len(points) else hi,
        )

    def _set_inputs(self):
        t, duty = self.plot.points[self.plot.index]
        self.x.set_range(*self._temperature_bounds())
        self.x.set_value(t)
        self.y.set_value(duty)

    def _select(self, *_):
        if self._syncing or self.pick.value is None:
            return
        self.plot.index = self.pick.value
        self._syncing = True
        self._set_inputs()
        self._syncing = False
        self.plot.queue_draw()

    def _edit(self, spin, is_duty):
        if self._syncing:
            return
        index = self.plot.index
        t, p = self.plot.points[index]
        self.plot.points[index] = (t, _value(spin)) if is_duty else (_value(spin), p)
        self._refresh(index)

    def _motion(self, _controller, x, y):
        self.plot.hover = self.plot.hit(x, y)
        self.plot.set_cursor_from_name("move" if self._start or self.plot.hover is not None else None)
        self.plot.queue_draw()

    def _leave(self, _controller):
        self.plot.hover = None
        self.plot.queue_draw()

    def _drag_begin(self, gesture, x, y):
        index = self.plot.hit(x, y)
        if index is None:
            gesture.set_state(Gtk.EventSequenceState.DENIED)
            return
        gesture.set_state(Gtk.EventSequenceState.CLAIMED)
        self._start = self.plot.points[index]
        self.pick.choose(index)
        self._motion(None, x, y)

    def _drag_update(self, _gesture, dx, dy):
        if self._start is None:
            return
        x, y = self.plot.xy(*self._start)
        temp, duty = self.plot.from_xy(x + dx, y + dy)
        _, _, minimum, maximum = self.limits
        index = self.plot.index
        self.plot.points[index] = (
            _clamp(round(temp), *self._temperature_bounds()),
            _clamp(round(duty), minimum, maximum) if dy else self._start[1],
        )
        self.plot.hover = index
        self._refresh(index)

    def _drag_end(self, _gesture, *_):
        self._start = None
        self.plot.set_cursor_from_name("move" if self.plot.hover is not None else None)

    def add_point(self):
        if self.fixed_count is not None or not self.add_btn.get_sensitive():
            return
        _, hi, _, maximum = self.limits
        points = self.plot.points
        # If the high end is occupied, shift the contiguous tail by one degree.
        for i in range(len(points) - 1, -1, -1):
            temp, duty = points[i]
            if temp < hi - (len(points) - 1 - i):
                break
            points[i] = (temp - 1, duty)
        points.append((hi, maximum))
        self._refresh(len(points) - 1)

    def remove_point(self):
        if self.fixed_count is None and len(self.plot.points) > 1:
            self.plot.points.pop()
            self.plot.hover = None
            self._refresh(0)

    def reset(self):
        self.plot.points = _fit_points(_DEFAULT_POINTS, self.limits, self.fixed_count)
        self.plot.hover = None
        self._refresh(0)
        self._default_options()

    def config(self):
        points = self.plot.points
        if self.fixed_count is not None and len(points) != self.fixed_count:
            raise LactError(
                tr(
                    "此显卡的固件要求曲线包含 {} 个控制点。",
                    "The GPU firmware requires exactly {} control points.",
                ).format(self.fixed_count)
            )
        lo, hi, minimum, maximum = self.limits
        if not all(lo <= t <= hi and minimum <= p <= maximum for t, p in points):
            raise LactError(
                tr(
                    "风扇曲线的温度或占空比超出显卡允许的范围。",
                    "A temperature or duty cycle on the fan curve is outside the GPU’s allowed range.",
                )
            )
        if not points or any(a[0] >= b[0] for a, b in zip(points, points[1:])):
            raise LactError(
                tr(
                    "风扇曲线中每个控制点的温度必须依次升高。",
                    "Temperatures must increase from one point to the next.",
                )
            )
        if any(a[1] > b[1] for a, b in zip(points, points[1:])):
            raise LactError(
                tr(
                    "温度升高时风扇占空比应保持不变或提高。",
                    "Fan duty cycle must stay the same or increase as temperature rises.",
                )
            )
        if self.fixed_count is not None:
            return {str(t): _pmfw_fraction(p) for t, p in points}
        return {str(t): round(p / 100, 9) for t, p in points}


def _slider(spin, step, page):
    adjustment = spin.get_adjustment()
    adjustment.set_step_increment(step)
    adjustment.set_page_increment(page)
    scale = Gtk.Scale(adjustment=adjustment, draw_value=False, hexpand=True, width_request=78)
    scale.set_digits(spin.get_digits())
    return _row(scale, spin)


class Fans(Gtk.Box):
    """Fan settings for a device snapshot, with telemetry supplied by the caller."""

    def __init__(self, snapshot):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP)
        flags = snapshot["info"].get("flags", [])
        stats = snapshot["stats"]
        fan = stats.get("fan") or {}
        config = snapshot["config"] or {}
        self.supported = "ConfigurableFanControl" in flags and any(
            fan.get(key) is not None for key in ("pwm_current", "speed_current")
        )
        if not self.supported:
            self.append(
                Adw.StatusPage(
                    title=tr("此显卡未提供可调节的风扇通道", "This GPU has no adjustable fans"),
                    description=tr(
                        "笔记本的机身风扇可在侧边栏的“风扇与散热”中查看。",
                        "To view laptop fans, open Cooling in the sidebar.",
                    ),
                    icon_name="dialog-information-symbolic",
                )
            )
            return

        self.hardware = "HasPmfw" in flags
        self.stats = stats
        settings = config.get("fan_control_settings") or {}
        self._settings = settings.copy()
        lo, hi = fan.get("temperature_range") or (20, 115)
        raw_min = fan.get("pwm_min")
        raw_max = fan.get("pwm_max")
        minimum = (0 if raw_min is None else raw_min) / 2.55
        maximum = (255 if raw_max is None else raw_max) / 2.55
        if self.hardware:
            # AMD encodes integer firmware percentages as truncated 8-bit PWM values.
            minimum, maximum = round(minimum), round(maximum)
        minimum = _clamp(minimum, 0, 100)
        maximum = _clamp(maximum, minimum, 100)
        limits = (lo, hi, minimum, maximum)

        modes = _group(self, tr("风扇控制", "Fan control"))
        self.mode = _Choice(
            [
                (tr("固件自动控制", "Firmware control"), "auto"),
                (tr("固定转速", "Fixed speed"), "static"),
                (tr("温度曲线", "Temperature curve"), "curve"),
            ],
            settings.get("mode", fan.get("control_mode") or "curve")
            if config.get("fan_control_enabled", fan.get("control_enabled", False))
            else "auto",
        )
        _field(modes, tr("控制方式", "Control mode"), self.mode)
        self.fixed = _spin(
            minimum, maximum, 100 * settings.get("static_speed", fan.get("static_speed", 0.5)), 1
        )
        self.fixed_row = _field(
            modes, tr("风扇占空比（%）", "Fan duty cycle (%)"), _slider(self.fixed, 1, 5)
        )
        self.readings = _label("", "dim-label")
        self.append(self.readings)

        custom = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=SECTION_GAP)
        self.custom = Gtk.Revealer(child=custom, transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN)
        self.append(self.custom)
        temps = stats.get("temps") or {}
        keys = sorted(k for k, v in temps.items() if not v.get("display_only"))
        key = settings.get("temperature_key", fan.get("temperature_key"))
        if self.hardware:
            key = next((k for k in keys if k.casefold() in ("junction", "hotspot")), "edge")
        if key not in keys and "edge" in keys:
            key = "edge"
        self.sensor = _Choice(((_SENSOR_LABELS.get(k.casefold(), k), k) for k in keys), key)
        self.sensor.connect("notify::selected", lambda *_: self.feed(self.stats))

        data = settings.get("curve") or fan.get("curve")
        points = sorted((int(t), duty * 100) for t, duty in data.items()) if data else _DEFAULT_POINTS
        if self.hardware:
            points = [(t, round(duty)) for t, duty in points]
        curve_group = _group(
            custom,
            tr("风扇曲线", "Fan curve"),
            tr(
                "拖动控制点可同时调整温度与占空比。",
                "Drag a point to adjust its temperature and duty cycle.",
            ),
        )
        self.curve = _FanCurve(
            points, limits, _PMFW_POINTS if self.hardware else None, self._restore_defaults
        )
        curve_group.add(self.curve)
        self._setup_response(custom, settings, fan, flags, hi)
        self._setup_zero_rpm(custom, config.get("pmfw_options") or {}, fan.get("pmfw_info") or {})
        self.mode.connect("notify::selected", self.show_mode)
        self.show_mode()
        self.feed(stats)
        self.original = self.values()

    def _setup_response(self, custom, settings, fan, flags, hi):
        self.interval = _spin(50, 60000, settings.get("interval_ms", 500))
        self.delay = _spin(
            0, 120000, settings.get("spindown_delay_ms", fan.get("spindown_delay_ms", _DEFAULT_DELAY))
        )
        self.threshold = _spin(
            0, 100, settings.get("change_threshold", fan.get("change_threshold", _DEFAULT_THRESHOLD))
        )
        self.auto = None
        if not self.hardware or "AutoFanThreshold" in flags:
            opts = _group(custom, tr("温度采样与响应", "Temperature sampling and response"))
            if not self.hardware:
                _field(opts, tr("温度来源", "Temperature source"), self.sensor)
                _field(opts, tr("采样周期（ms）", "Sample interval (ms)"), self.interval)
                _field(opts, tr("降速延迟（ms）", "Slowdown delay (ms)"), _slider(self.delay, 10, 1000))
                _field(
                    opts,
                    tr("温差阈值（°C）", "Temperature threshold (°C)"),
                    _slider(self.threshold, 1, 5),
                )
            if "AutoFanThreshold" in flags:
                self.auto = _spin(0, hi, settings.get("auto_threshold", fan.get("auto_threshold", 0)))
                _field(
                    opts,
                    tr("固件接管温度（°C）", "Firmware control below (°C)"),
                    _slider(self.auto, 1, 5),
                    subtitle=tr(
                        "低于此温度时由固件控制，设为 0 可关闭此功能。",
                        "Below this temperature, the firmware controls the fan. Set to 0 to disable.",
                    ),
                )

    def _setup_zero_rpm(self, custom, options, info):
        self.zero_rpm = self.zero_rpm_temp = None
        enabled = info.get("zero_rpm_enable")
        temp = info.get("zero_rpm_temperature")
        if enabled is None and temp is None:
            return
        group = _group(custom, tr("零转速模式", "Zero RPM mode"))
        if enabled is not None:
            self.zero_rpm = Gtk.Switch(active=options.get("zero_rpm", enabled))
            _field(
                group, tr("低温时允许风扇停转", "Allow fans to stop at low temperatures"), self.zero_rpm
            )
        if temp is not None:
            lo, hi = temp.get("allowed_range") or (0, temp["current"])
            self.zero_rpm_temp = _spin(lo, hi, options.get("zero_rpm_threshold", temp["current"]))
            _field(
                group,
                tr("停转温度（°C）", "Fan stop temperature (°C)"),
                _slider(self.zero_rpm_temp, 1, 5),
            )
        if self.zero_rpm is not None and self.zero_rpm_temp is not None:
            self.zero_rpm.bind_property(
                "active", self.zero_rpm_temp.get_parent(), "sensitive", GObject.BindingFlags.SYNC_CREATE
            )

    def _restore_defaults(self):
        self.delay.set_value(_DEFAULT_DELAY)
        self.threshold.set_value(_DEFAULT_THRESHOLD)

    def show_mode(self, *_):
        self.fixed_row.set_visible(self.mode.value == "static")
        self.custom.set_reveal_child(self.mode.value == "curve")

    def feed(self, stats):
        """Refresh the displayed readings without modifying the draft settings."""
        if not self.supported:
            return
        self.stats = stats
        fan = stats.get("fan") or {}
        temp = ((stats.get("temps") or {}).get(self.sensor.value) or {}).get("current")
        pwm, rpm = fan.get("pwm_current"), fan.get("speed_current")
        temp = temp if temp is not None and isfinite(temp) else None
        duty = pwm / 2.55 if pwm is not None else None
        sensor = self.sensor.value or ""
        sensor_label = _SENSOR_LABELS.get(sensor.casefold(), sensor) or tr("温度", "Temperature")
        self.readings.set_text(
            tr("{} {}    转速 {}    占空比 {}", "{} {}    Speed {}    Duty cycle {}").format(
                sensor_label,
                _reading(temp, "g", " °C"),
                _reading(rpm, ",d", " RPM"),
                _reading(duty, ".1f", "%"),
            )
        )
        self.curve.plot.live = (temp, duty, rpm)
        self.curve.plot.queue_draw()

    def values(self):
        return (
            self.mode.value,
            _value(self.fixed),
            self.sensor.value,
            _value(self.interval),
            _value(self.delay),
            _value(self.threshold),
            _value(self.auto) if self.auto is not None else None,
            tuple(self.curve.plot.points),
            self.zero_rpm.get_active() if self.zero_rpm is not None else None,
            _value(self.zero_rpm_temp) if self.zero_rpm_temp is not None else None,
        )

    def apply_to(self, config):
        """Copy pending fan settings into a GPU configuration for the caller to apply."""
        if not self.supported or self.original == self.values():
            return
        mode, fixed, sensor, interval, delay, threshold, auto, points, zero, zero_temp = self.values()
        if mode == "auto":
            config["fan_control_enabled"] = False
            return
        settings = (config.get("fan_control_settings") or self._settings).copy()
        settings.update(mode=mode, static_speed=round(fixed / 100, 9))
        if mode == "curve" and not self.hardware and not sensor:
            raise LactError(tr("请选择可用的温度传感器。", "Select an available temperature sensor."))
        if mode == "curve" or points != self.original[7]:
            try:
                settings["curve"] = self.curve.config()
            except LactError:
                # A pending curve can still be corrected after saving static control.
                if mode == "curve":
                    raise
        if not self.hardware:
            settings.update(
                temperature_key=sensor or settings.get("temperature_key") or "edge",
                interval_ms=interval,
                spindown_delay_ms=delay,
                change_threshold=threshold,
            )
        if self.auto is not None:
            if auto:
                settings["auto_threshold"] = auto
            else:
                settings.pop("auto_threshold", None)
        settings.setdefault("temperature_key", sensor or "edge")
        settings.setdefault("interval_ms", interval)
        if "curve" not in settings:
            settings["curve"] = {str(t): round(p / 100, 9) for t, p in self.curve.initial}
        config.update(fan_control_enabled=True, fan_control_settings=settings)
        if mode == "curve" and (zero, zero_temp) != self.original[-2:]:
            options = (config.get("pmfw_options") or {}).copy()
            if zero != self.original[-2]:
                options["zero_rpm"] = zero
            if zero_temp != self.original[-1]:
                options["zero_rpm_threshold"] = zero_temp
            config["pmfw_options"] = options
