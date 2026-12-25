"""NVIDIA curve editor adapted from LACT 30dc182, oc_page/vf_curve.rs.

Copyright (c) 2023 Ilya Zlobintsev. MIT license, see gpu/LICENSE.LACT.
"""

import math
from collections import deque

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
gi.require_version("Gdk", "4.0")
from gi.repository import Adw, Gdk, Gtk  # noqa: E402

from gtk_gpu_widgets import _button, _Choice, _label, _row, _spin  # noqa: E402
from gtk_style import menu_item, popover  # noqa: E402
from i18n import tr  # noqa: E402
from lact_client import LactError  # noqa: E402


class CurveState:
    """Keep measured clocks and programmed offsets separate across driver rounding."""

    def __init__(self, table):
        self.vf = table["gpu_vf_curve"]
        bounds = (table.get("gpu_offsets") or {}).get("0") or {}
        self.minimum = bounds.get("min")
        self.maximum = bounds.get("max")
        self.locked = table.get("gpu_locked_clocks")
        self.base = [(p.get("base_voltage", p["voltage"]), p["base_freq"]) for p in self.vf]
        self.initial = [(p["voltage"], p["freq"]) for p in self.vf]
        self.initial_offsets = [p.get("freq_offset", p["freq"] - p["base_freq"]) for p in self.vf]
        self.points = self.initial.copy()
        self.offsets = self.initial_offsets.copy()
        self.selection = None
        self.first, self.stop = 0, len(self.points)
        self.undo = deque(maxlen=60)
        self.redo = deque(maxlen=60)

    @property
    def supported(self):
        return (
            self.minimum is not None
            and self.maximum is not None
            and self.minimum <= 0 <= self.maximum
            and len({p["index"] for p in self.vf}) == len(self.vf)
        )

    def visible_range(self, start, end):
        n = len(self.points)
        first, stop = sorted((int(n * start / 100), int(n * end / 100)))
        self.first = max(0, min(first, n - 2))
        self.stop = min(n, max(stop, self.first + 2))
        self.selection = None

    def bounds(self):
        points = self.points[self.first : self.stop] + self.base[self.first : self.stop]
        low, high = min(y for _, y in points), max(y for _, y in points)
        bottom = max(0, min(low, self.base[0][1] + (self.minimum or 0)), low - 100)
        top = min(max(high, self.base[-1][1] + (self.maximum or 0)), high + 300)
        left, right = min(x for x, _ in points), max(x for x, _ in points)
        return left, max(left + 1, right), bottom, max(bottom + 1, top)

    def members(self):
        if self.selection is None:
            return []
        a, b = sorted(self.selection)
        return [i for i in range(self.first, self.stop) if a <= self.points[i][0] <= b]

    def state(self):
        return self.points.copy(), self.offsets.copy()

    def record(self, before):
        if before != (self.points, self.offsets):
            self.undo.append(before)
            self.redo.clear()

    def step(self, forward=False):
        src, dest = (self.redo, self.undo) if forward else (self.undo, self.redo)
        if src:
            dest.append(self.state())
            self.points[:], self.offsets[:] = src.pop()

    def limits(self, i):
        # LACT build_curve_control accepts negative offsets down to the base
        # frequency, then enforces a positive output frequency.
        return 1, max(1, self.base[i][1] + self.maximum)

    def set_clock(self, i, freq):
        low, high = self.limits(i)
        freq = max(low, min(high, round(freq)))
        if freq == self.points[i][1]:
            return
        offset = self.initial_offsets[i] if freq == self.initial[i][1] else freq - self.base[i][1]
        self.set_offset(i, offset)

    def set_offset(self, i, offset):
        # Driver-reported clocks can differ from base + programmed offset.
        self.offsets[i] = offset
        if offset == self.initial_offsets[i]:
            self.points[i] = self.initial[i]
        else:
            self.points[i] = (self.initial[i][0], self.base[i][1] + offset)

    def move(self, index, freq, all_visible, before):
        indices = range(self.first, self.stop) if all_visible else self.members() or [index]
        origin, offsets = before
        self.points[:], self.offsets[:] = origin, offsets
        low, high = self.limits(index)
        delta = max(low, min(high, round(freq))) - origin[index][1]
        if delta:
            for i in indices:
                self.set_clock(i, origin[i][1] + delta)

    def flatten(self, index, selection):
        before = self.state()
        target = self.points[index][1]
        for i in self.members() if selection else range(index, self.stop):
            if i != index:
                self.set_clock(i, target)
        self.record(before)

    def reset(self, defaults):
        before = self.state()
        if defaults:
            self.points[:] = [(p["voltage"], p["base_freq"]) for p in self.vf]
            self.offsets[:] = [0] * len(self.vf)
        else:
            self.points[:] = self.initial
            self.offsets[:] = self.initial_offsets
        self.record(before)

    @property
    def changed(self):
        return self.points != self.initial or self.offsets != self.initial_offsets

    def config(self, original=None):
        if not self.supported:
            raise LactError(
                tr(
                    "驱动未提供可用的核心频率偏移范围。",
                    "The driver did not provide a valid core clock offset range.",
                )
            )
        output = dict(original or {})
        for i, p in enumerate(self.vf):
            key = str(p["index"])
            if (
                original
                and self.offsets[i] == self.initial_offsets[i]
                and self.points[i] == self.initial[i]
            ):
                continue
            output[key] = dict(voltage=p["voltage"], clockspeed_offset=self.offsets[i])
        return output


class VfPlot(Gtk.DrawingArea):
    LEFT, RIGHT, TOP, BOTTOM = 56, 22, 26, 34

    def __init__(self, model):
        super().__init__(content_height=252, hexpand=True, vexpand=True, focusable=True)
        self.update_property(
            [Gtk.AccessibleProperty.LABEL],
            [
                tr(
                    "电压频率曲线，横轴为毫伏，纵轴为兆赫",
                    "Voltage–frequency curve, voltage in mV on the horizontal axis and frequency in MHz on the vertical axis",
                )
            ],
        )
        self.model = model
        self.points, self.base = model.points, model.base
        self.index = self.hover = self.dragging = None
        self.scale = model.bounds()
        self.live = (None, None)
        self.set_draw_func(self.draw)

    def size(self):
        return max(1, self.get_width() - self.LEFT - self.RIGHT), max(
            1, self.get_height() - self.TOP - self.BOTTOM
        )

    def xy(self, voltage, freq):
        left, right, low, high = self.scale
        width, height = self.size()
        return self.LEFT + width * (voltage - left) / (right - left), self.TOP + height * (
            high - freq
        ) / (high - low)

    def coords(self, x, y):
        left, right, low, high = self.scale
        width, height = self.size()
        return left + (x - self.LEFT) * (right - left) / width, high - (y - self.TOP) * (
            high - low
        ) / height

    def hit(self, x, y):
        width, height = self.size()
        candidates = []
        for i in range(self.model.first, self.model.stop):
            px, py = self.xy(*self.points[i])
            dx, dy = abs(px - x), abs(py - y)
            if dx <= max(6, width * 0.01) and dy <= max(8, height * 0.03):
                candidates.append((dx, dy, i))
        return min(candidates)[2] if candidates else None

    def draw(self, _, cr, width, height):
        if not self.points:
            return
        fg = self.get_color()
        ink = fg.red, fg.green, fg.blue
        rgba = Adw.StyleManager.get_default().get_accent_color_rgba()
        accent = rgba.red, rgba.green, rgba.blue
        left, right, low, high = self.scale
        x0, y0 = self.LEFT, self.TOP
        w, h = self.size()
        x1, y1 = x0 + w, y0 + h
        model = self.model
        visible = range(model.first, model.stop)

        def line(x, y, x2, y2):
            cr.move_to(x, y)
            cr.line_to(x2, y2)
            cr.stroke()

        def dot(x, y, radius):
            cr.arc(x, y, radius, 0, math.tau)
            cr.fill()

        def text(x, y, string, align=0):
            cr.move_to(x - align * cr.text_extents(string).width, y)
            cr.show_text(string)

        cr.set_font_size(11)
        cr.set_line_width(1)
        cr.set_source_rgba(*ink, 0.76)
        text(x0 - 10, y0 - 9, "MHz", 1)
        text(x1, y1 + 20, "mV", 1)
        for horizontal, pixels, a, b in ((True, w, left, right), (False, h, low, high)):
            interval = (b - a) / max(2, pixels / (70 if horizontal else 50))
            base = 10 ** math.floor(math.log10(max(interval, 1)))
            step = next(k * base for k in (1, 2, 2.5, 5, 10) if k * base >= interval)
            for tick in range(math.ceil(a / step), math.floor(b / step) + 1):
                value = tick * step
                x, y = self.xy(value, value)
                cr.set_source_rgba(*ink, 0.10)
                if horizontal:
                    line(x, y0, x, y1)
                else:
                    line(x0, y, x1, y)
                cr.set_source_rgba(*ink, 0.76)
                if horizontal and x < x1 - 34:
                    text(x, y1 + 20, f"{value:g}", 0.5)
                if not horizontal:
                    text(x0 - 10, y + 4, f"{value:g}", 1)
        cr.set_source_rgba(*ink, 0.22)
        line(x0, y0, x0, y1)
        line(x0, y1, x1, y1)
        if model.selection:
            a, b = sorted(model.selection)
            cr.set_source_rgba(*accent, 0.135)
            xa, xb = self.xy(a, 0)[0], self.xy(b, 0)[0]
            cr.rectangle(xa, y0, xb - xa, h)
            cr.fill()
        if model.locked:
            for bound, color in zip(model.locked, ((0.82, 0.51, 0.09), (0.84, 0.27, 0.23))):
                if low <= bound <= high:
                    y = self.xy(left, bound)[1]
                    cr.set_source_rgba(*color, 0.9)
                    line(x0, y, x1, y)
                    text(x1 - 5, y - 5, str(bound), 1)
        for points, base in ((self.base, True), (self.points, False)):
            if base and not any(self.points[i] != self.base[i] or model.offsets[i] for i in visible):
                continue
            if base:
                cr.set_source_rgba(*ink, 0.45)
                cr.set_dash([5, 4])
                cr.set_line_width(1.5)
            else:
                cr.set_source_rgb(*accent)
                cr.set_line_width(2)
            for i in visible:
                cr.line_to(*self.xy(*points[i]))
            cr.stroke()
            cr.set_dash([])
        voltage, clock = self.live
        cr.set_line_width(1)
        cr.set_source_rgba(*ink, 0.55)
        cr.set_dash([5, 4])
        if voltage is not None and left <= voltage <= right:
            x = self.xy(voltage, low)[0]
            line(x, y0, x, y1)
        if clock is not None and low <= clock <= high:
            y = self.xy(left, clock)[1]
            line(x0, y, x1, y)
        cr.set_dash([])
        if (
            voltage is not None
            and clock is not None
            and left <= voltage <= right
            and low <= clock <= high
        ):
            cr.set_source_rgb(*ink)
            dot(*self.xy(voltage, clock), 4)
        members = set(model.members())
        radius = max(2, min(3.7, w / len(visible) * 0.32))
        for i in visible:
            point = self.points[i]
            x, y = self.xy(*point)
            live = voltage == point[0]
            cr.set_source_rgb(*(ink if live else accent))
            dot(x, y, radius + 1.5 if live or i in members else radius)
        active = self.dragging if self.dragging is not None else self.hover
        for i in {self.index, active}:
            if i not in visible:
                continue
            x, y = self.xy(*self.points[i])
            cr.set_source_rgba(*accent, 0.2)
            dot(x, y, 11)
            cr.set_source_rgb(*accent)
            dot(x, y, 5)
            if i == active:
                v, f = self.points[i]
                label = f"{v} mV    {f} MHz   ({model.offsets[i]:+d})"
                cr.set_font_size(12)
                length = cr.text_extents(label).width + 22
                px = max(3, min(width - length - 3, x - length / 2))
                py = y + 15 if y < y0 + 33 else y - 42
                cr.set_source_rgba(*ink, 0.95)
                cr.new_sub_path()
                for cx, cy, start in (
                    (px + length - 8, py + 8, -0.5),
                    (px + length - 8, py + 20, 0),
                    (px + 8, py + 20, 0.5),
                    (px + 8, py + 8, 1),
                ):
                    cr.arc(cx, cy, 8, start * math.pi, (start + 0.5) * math.pi)
                cr.fill()
                cr.set_source_rgb(*((0.12,) * 3 if sum(ink) > 1.5 else (1,) * 3))
                text(px + 10, py + 18, label)


class VfCurve(Gtk.Box):
    """Inline editor with a larger, transient window sharing the same draft."""

    def __init__(self, table, on_trial, has_changes):
        super().__init__(orientation=Gtk.Orientation.VERTICAL)
        self.model = m = CurveState(table)
        self.initial = m.initial
        self.on_trial = on_trial
        self.has_changes = has_changes
        self._allowed = self._editing = False
        self._selecting = True
        self.window = None
        self._gesture = None
        self._menu = None
        self.body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.append(self.body)
        self.live = _label("", "numeric", "caption")
        self.live.set_xalign(1)
        self.legend = _label("", "heading")
        self.body.append(_row(self.legend, self.live))
        self.plot = VfPlot(m)
        self.plot.add_css_class("card")
        self.body.append(self.plot)
        self.hint = _label("", "dim-label", "caption")
        self.body.append(self.hint)
        self.start, self.end = self._scale(30), self._scale(100)
        self.full = _button(tr("全部", "Show all"), self.show_all)
        self.body.append(
            _row(
                Gtk.Label(label=tr("可见范围（%）", "Visible range (%)")),
                self.start,
                Gtk.Label(label=tr("至", "to")),
                self.end,
                self.full,
            )
        )
        self.start.connect("value-changed", self._range)
        self.end.connect("value-changed", self._range)
        self.pick = _Choice([(f"#{p['index']}   {p['voltage']} mV", i) for i, p in enumerate(m.vf)])
        self.pick.set_hexpand(True)
        self.y = _spin(1, 9999, 1)
        self.offset = _spin(-9999, 9999, 0)
        for spin in (self.y, self.offset):
            spin.set_width_chars(5)
            spin.set_max_width_chars(6)
        self.y.set_tooltip_text(
            tr("选中点的目标频率，单位 MHz", "Target frequency of the selected point in MHz")
        )
        self.offset.set_tooltip_text(tr("驱动设置的频率偏移，单位 MHz", "Driver clock offset in MHz"))
        self.pick.connect("notify::selected", self._pick)
        self.y.connect("value-changed", self._numeric)
        self.offset.connect("value-changed", self._numeric)
        self.numeric = _row(
            self.pick,
            Gtk.Label(label=tr("频率", "Frequency")),
            self.y,
            Gtk.Label(label=tr("偏移", "Offset")),
            self.offset,
            Gtk.Label(label="MHz"),
        )
        self.body.append(self.numeric)
        self.buttons = Gtk.Box(spacing=7)
        self.body.append(self.buttons)
        self.undo = self._icon("edit-undo-symbolic", tr("撤销", "Undo"), self._undo)
        self.redo = self._icon("edit-redo-symbolic", tr("重做", "Redo"), lambda: self._undo(True))
        self.actions = Gtk.MenuButton(label=tr("拉平曲线", "Flatten"))
        self.actions.connect("notify::active", self._menu_opened)
        self.actions.set_popover(self._options())
        self.buttons.append(self.actions)
        self.selection_label = _label("", "caption", "dim-label")
        self.buttons.append(self.selection_label)
        self.revert = _button(tr("还原编辑", "Revert edits"), self.reset)
        self.defaults = _button(tr("默认曲线", "Default curve"), self.restore_base)
        self.defaults.set_tooltip_text(
            tr("将所有曲线点的频率偏移设为零", "Set the clock offset to zero at every point")
        )
        self.buttons.append(self.revert)
        self.buttons.append(self.defaults)
        self.drag = Gtk.GestureDrag(button=Gdk.BUTTON_PRIMARY)
        self.drag.connect("drag-begin", self._begin)
        self.drag.connect("drag-update", self._drag)
        self.drag.connect("drag-end", self._end)
        self.drag.connect("cancel", self._cancel)
        self.plot.add_controller(self.drag)
        right = Gtk.GestureClick(button=Gdk.BUTTON_SECONDARY)
        right.connect("pressed", self._context)
        self.plot.add_controller(right)
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", self._motion)
        motion.connect("leave", self._leave)
        self.plot.add_controller(motion)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key)
        self.body.add_controller(keys)
        self._selecting = False
        self._range()
        self.set_access(True, True)

    def _icon(self, icon, tooltip, action):
        button = Gtk.Button(icon_name=icon, tooltip_text=tooltip)
        button.connect("clicked", lambda *_: action())
        self.buttons.append(button)
        return button

    def _scale(self, value):
        scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1)
        scale.set_digits(0)
        scale.set_draw_value(True)
        scale.set_value_pos(Gtk.PositionType.RIGHT)
        scale.set_hexpand(True)
        scale.set_value(value)
        scale.set_round_digits(0)
        scale.set_tooltip_text(
            tr(
                "按点数百分比调整可见电压范围",
                "Adjust the visible voltage range by percentage of points",
            )
        )
        return scale

    def _range(self, *_):
        self._cancel()
        self.model.visible_range(self.start.get_value(), self.end.get_value())
        self.plot.hover = None
        i = self.plot.index
        self.select(
            i if i is not None and self.model.first <= i < self.model.stop else self.model.first
        )

    def show_all(self):
        self.start.set_value(0)
        self.end.set_value(100)

    def _pick(self, *_):
        if self._selecting or self.pick.value is None:
            return
        i = self.pick.value
        if not self.model.first <= i < self.model.stop:
            self.show_all()
        self.select(i)

    def select(self, i):
        self.plot.index = i
        self._selecting = True
        try:
            self.pick.choose(i)
            if self.model.supported:
                lo, hi = self.model.limits(i)
                self.y.set_range(lo, hi)
                base = self.model.base[i][1]
                self.offset.set_range(lo - base, hi - base)
            self.y.set_value(self.model.points[i][1])
            self.offset.set_value(self.model.offsets[i])
        finally:
            self._selecting = False
        self.refresh()

    def _numeric(self, spin):
        if self._selecting or not self._editing:
            return
        m = self.model
        i = self.plot.index
        before = m.state()
        value = spin.get_value_as_int()
        if spin is self.offset:
            m.set_offset(i, value)
        else:
            m.set_clock(i, value)
        m.record(before)
        self.select(i)

    def set_access(self, allowed, editing):
        self._allowed = bool(allowed and self.model.supported)
        self._editing = bool(self._allowed and editing)
        if not self._editing:
            self._cancel()
            self.model.selection = None
            self._close_menu()
        self.buttons.set_visible(self._editing)
        self.y.set_sensitive(self._editing)
        self.offset.set_sensitive(self._editing)
        self.refresh()

    def feed(self, stats):
        v = (stats.get("voltage") or {}).get("gpu")
        f = (stats.get("clockspeed") or {}).get("gpu_clockspeed")
        state = (stats.get("active_power_states") or {}).get("core")
        level = state.get("Index") if isinstance(state, dict) else None
        label = "  ·  ".join(
            s
            for s in (
                f"{v} mV" if v is not None else "",
                f"{f} MHz" if f is not None else "",
                f"P{level}" if level is not None else "",
            )
            if s
        )
        self.live.set_text(
            tr("实时  ", "Live  ") + label if label else tr("暂无实时读数", "No live readings")
        )
        self.plot.live = v, f
        self.plot.queue_draw()

    def refresh(self):
        m = self.model
        if not self._gesture:
            self.plot.scale = m.bounds()
        self.plot.queue_draw()
        self.undo.set_sensitive(bool(m.undo))
        self.redo.set_sensitive(bool(m.redo))
        self.defaults.set_sensitive(
            any(m.offsets) or any(p[1] != b[1] for p, b in zip(m.points, m.base))
        )
        self.revert.set_sensitive(m.changed)
        members = m.members()
        for btn in self.actions.get_popover().get_child():
            if btn.get_name() == "selection":
                btn.set_visible(bool(members))
        self.selection_label.set_text(
            tr("已选 {} 点", "Selected  {}").format(len(members)) if members else ""
        )
        self.legend.set_text(
            tr("电压频率曲线   {} / {}", "Voltage–frequency curve   {} / {}").format(
                m.stop - m.first, len(m.points)
            )
        )
        hint = (
            tr(
                "在空白处拖选区间，拖动点调整频率。Shift 拖动整段可见曲线，右键可拉平。",
                "Drag across empty space to select a range. Drag a point to change its frequency. Shift-drag to move the visible curve. Right-click to flatten it.",
            )
            if self._editing
            else tr(
                "只读预览。请在频率与功率页面启用曲线编辑。",
                "Read-only preview. Enable curve editing in Clocks and power.",
            )
            if self._allowed
            else tr("只读预览", "Read-only preview")
        )
        if any(m.offsets) or m.points != m.base:
            hint += tr("  虚线为基础曲线。", "  The dashed line shows the base curve.")
        if m.locked:
            hint += tr("  核心频率限制 {} 至 {} MHz。", "  Core clock limited to {}–{} MHz.").format(
                m.locked[0], m.locked[1]
            )
        self.hint.set_text(hint)
        if self.window:
            self.try_btn.set_visible(self._editing)
            self.try_btn.set_sensitive(self._editing and self.has_changes())

    def _motion(self, _, x, y):
        if self._gesture or self._menu:
            return
        hover = self.plot.hit(x, y)
        if self.plot.hover != hover:
            self.plot.hover = hover
            self.plot.queue_draw()
        self.plot.set_cursor_from_name(
            "ns-resize"
            if self._editing and hover is not None
            else "crosshair"
            if self._editing
            else "default"
        )

    def _leave(self, *_):
        if not self._gesture and not self._menu:
            self.plot.hover = None
            self.plot.queue_draw()

    def _begin(self, gesture, x, y):
        self._close_menu()
        m = self.model
        i = self.plot.hit(x, y)
        if i is not None:
            self.select(i)
        if not self._editing:
            return
        self.plot.grab_focus()
        self.plot.hover = i
        self.plot.dragging = i
        self._gesture = (x, y, m.state(), m.selection)
        self._segment_origin = self._gesture[2]
        self._shift = None
        self._segment_start = self._last_delta = 0
        if i is None:
            voltage = self._voltage(x)
            m.selection = (voltage, voltage)
        elif i not in m.members():
            m.selection = None
        self.plot.set_cursor_from_name("move" if i is not None else "col-resize")
        gesture.set_state(Gtk.EventSequenceState.CLAIMED)
        self.refresh()

    def _voltage(self, x):
        lo, hi, _, _ = self.plot.scale
        return max(lo, min(hi, self.plot.coords(x, 0)[0]))

    def _drag(self, gesture, dx, dy):
        if not self._gesture or not self._editing:
            return
        x = self._gesture[0]
        m = self.model
        i = self.plot.dragging
        if i is None:
            m.selection = (self._voltage(x), self._voltage(x + dx))
            self.refresh()
        else:
            _, _, lo, hi = self.plot.scale
            delta = round(-dy * (hi - lo) / self.plot.size()[1])
            shift = bool(gesture.get_current_event_state() & Gdk.ModifierType.SHIFT_MASK)
            if self._shift is not None and shift != self._shift:
                self._segment_origin = m.state()
                self._segment_start = self._last_delta
            self._shift, self._last_delta = shift, delta
            target = self._segment_origin[0][i][1] + delta - self._segment_start
            m.move(i, target, shift, self._segment_origin)
            self.select(i)

    def _end(self, *_):
        if not self._gesture:
            return
        _, _, before, _ = self._gesture
        m = self.model
        if self.plot.dragging is None:
            if m.selection[0] == m.selection[1] or not m.members():
                m.selection = None
        else:
            m.record(before)
        self._finish()

    def _finish(self):
        self.plot.dragging = self.plot.hover = self._gesture = None
        self._segment_origin = None
        self.plot.set_cursor_from_name("default")
        self.select(self.plot.index)

    def _cancel(self, *_):
        if self._gesture:
            _, _, before, self.model.selection = self._gesture
            self.model.points[:], self.model.offsets[:] = before
            self._finish()

    def _options(self):
        menu = popover()
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
        menu.set_child(box)
        for name, label, action in (
            ("selection", tr("拉平选区", "Flatten selection"), self.flatten_selection),
            (
                "right",
                tr("向右拉平至可见范围末端", "Flatten to the right edge of the view"),
                self.flatten,
            ),
        ):
            button = _button("", action, "flat")
            button.set_child(menu_item(label))
            button.set_name(name)
            button.set_visible(name != "selection" or bool(self.model.members()))
            button.connect("clicked", lambda *_: menu.popdown())
            box.append(button)
        return menu

    def _menu_opened(self, *_):
        if self.actions.get_active():
            self.refresh()

    def _context(self, gesture, n, x, y):
        i = self.plot.hit(x, y)
        if not self._editing or i is None:
            return
        self.select(i)
        self._close_menu()
        self.plot.hover = i
        menu = self._menu = self._options()
        menu.set_parent(self.plot)
        rect = Gdk.Rectangle()
        rect.x, rect.y, rect.width, rect.height = int(x), int(y), 1, 1
        menu.set_pointing_to(rect)
        menu.connect("closed", self._closed)
        menu.popup()
        self.plot.queue_draw()

    def _closed(self, menu):
        if menu is self._menu:
            self._menu = None
            self._leave()
        menu.unparent()

    def _close_menu(self):
        if self._menu:
            self._menu.popdown()

    def _undo(self, forward=False):
        if self._editing and not self._gesture:
            self.model.step(forward)
            self.select(self.plot.index)

    def _key(self, controller, key, code, modifiers):
        if key == Gdk.KEY_Escape and (self.model.selection or self._gesture):
            self._cancel()
            self.model.selection = None
            self.refresh()
            return True
        if (
            key in (Gdk.KEY_z, Gdk.KEY_Z)
            and modifiers & Gdk.ModifierType.CONTROL_MASK
            and self._editing
        ):
            self._undo(bool(modifiers & Gdk.ModifierType.SHIFT_MASK))
            return True
        if self.plot.has_focus():
            if key in (Gdk.KEY_Left, Gdk.KEY_Right):
                index = self.plot.index + (1 if key == Gdk.KEY_Right else -1)
                self.select(min(self.model.stop - 1, max(self.model.first, index)))
                return True
            if self._editing and key in (Gdk.KEY_Up, Gdk.KEY_Down):
                self.y.set_value(self.y.get_value() + (1 if key == Gdk.KEY_Up else -1))
                return True
        return False

    def flatten(self):
        if self._editing:
            self.model.flatten(self.plot.index, False)
            self.select(self.plot.index)

    def flatten_selection(self):
        if self._editing:
            self.model.flatten(self.plot.index, True)
            self.select(self.plot.index)

    def reset(self):
        if self._editing:
            self.model.reset(False)
            self.select(self.plot.index)

    def restore_base(self):
        if self._editing:
            self.model.reset(True)
            self.select(self.plot.index)

    def vf_config(self, original=None):
        return self.model.config(original)

    def present_editor(self, parent):
        if self.window:
            self.window.present()
            return
        self._cancel()
        self.remove(self.body)
        self.window = Adw.Window(
            transient_for=parent,
            modal=True,
            destroy_with_parent=True,
            default_width=1100,
            default_height=700,
            title=tr("电压频率曲线编辑器", "Voltage–frequency curve editor"),
        )
        view = Adw.ToolbarView()
        header = Adw.HeaderBar()
        self.try_btn = _button(tr("试用设置", "Try settings"), self._trial, "suggested-action")
        header.pack_end(self.try_btn)
        view.add_top_bar(header)
        content = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=10,
            margin_start=18,
            margin_end=18,
            margin_top=12,
            margin_bottom=18,
        )
        warning = _label(
            tr(
                "此功能依赖 NVIDIA 未公开的驱动接口。试用前请保存工作。",
                "This feature uses an undocumented NVIDIA driver interface. Save your work before trying the settings.",
            ),
            "caption",
            "warning",
        )
        warning.set_halign(Gtk.Align.CENTER)
        content.append(warning)
        content.append(self.body)
        self.scroller = Gtk.ScrolledWindow(child=content, hscrollbar_policy=Gtk.PolicyType.NEVER)
        view.set_content(self.scroller)
        self.window.set_content(view)
        self.window.connect("close-request", self.close_editor)
        self.refresh()
        self.window.present()

    def close_editor(self, *_):
        if self.window:
            self._close_menu()
            self._cancel()
            window, self.window = self.window, None
            self.body.get_parent().remove(self.body)
            self.append(self.body)
            self.scroller = self.try_btn = None
            window.destroy()
        return True

    def _trial(self):
        if self._editing and self.has_changes():
            self.close_editor()
            self.on_trial()
