# SPDX-License-Identifier: GPL-3.0-only
"""Dell cooling, backlight and four-zone AlienFX editor."""

import sys
from copy import deepcopy
from math import cos, pi

import cairo
import gi

from i18n import is_english, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Gsk", "4.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, GLib, GObject, Graphene, Gsk, Gtk, Pango  # noqa: E402

import dell  # noqa: E402
from gtk_controls import (  # noqa: E402
    Choice,
    button,
    field_value,
    group,
    note,
    number_row,
    page_body,
    spin,
    watch,
)
from service_text import message  # noqa: E402

_BLACK = (0, 0, 0)
_FULL_FAN_BOOST = 100
_ZONE_NAMES = (
    tr("左侧", "Left"),
    tr("中左", "Center left"),
    tr("中右", "Center right"),
    tr("数字区", "Number pad"),
)
_PRESET_LABELS = {
    "极光": tr("极光", "Aurora"),
    "冰川": tr("冰川", "Glacier"),
    "余晖": tr("余晖", "Sunset"),
    "月白": tr("月白", "Moonlight"),
}
_PRESETS = {
    "极光": ("#78C6F7", "#68B9FF", "#9A8BFF", "#E77CDA"),
    "冰川": ("#C2F7FF", "#75DFFF", "#459FFF", "#4274EA"),
    "余晖": ("#FFC474", "#F89062", "#E65674", "#AD71D7"),
    "月白": ("#E6F3FF",) * 4,
}


def _default_rgb():
    colors = _PRESETS["极光"]
    return {
        "brightness": 100,
        "zones": [
            dict(effect="static", duration=1500, color=c, color2=colors[(i + 1) % 4])
            for i, c in enumerate(colors)
        ],
    }


def _rgb(hex_color):
    return tuple(bytes.fromhex(hex_color[1:]))


def _frames(rgb):
    """Use the same color order and per-step duration as the AW-ELC program."""
    palette = [_rgb(zone["color"]) for zone in rgb["zones"]]
    wave = palette if len(set(palette)) > 1 else [palette[0], _BLACK, _BLACK, _BLACK]
    for i, zone in enumerate(rgb["zones"]):
        effect = zone["effect"]
        colors = (palette[i],)
        if effect == "off":
            colors = (_BLACK,)
        elif effect in ("pulse", "flash"):
            colors += (_BLACK,)
        elif effect == "morph":
            colors += (_rgb(zone["color2"]),)
        elif effect == "spectrum":
            colors = tuple(map(_rgb, dell._RAINBOW))
        elif effect == "wave":
            colors = tuple(wave[(i - step) % 4] for step in range(4))
        yield effect, zone["duration"], colors


def _color(frame, elapsed, brightness):
    effect, duration, colors = frame
    step, offset = divmod(elapsed, duration)
    a = colors[step % len(colors)]
    b = colors[(step + 1) % len(colors)]
    weight = offset / duration
    if effect == "flash":
        weight = 0
    elif effect == "pulse":
        weight = (1 - cos(2 * pi * (elapsed % duration) / duration)) / 2
        a, b = colors
    return tuple(round((x + weight * (y - x)) * brightness / 100) for x, y in zip(a, b))


_MAIN = 14.50
_PAD = 14.63
_PITCH = 0.88
_SPAN = _PAD + 4 * _PITCH
_SPLITS = (0, _MAIN / 3, 2 * _MAIN / 3, _PAD, _SPAN)
_SHIFTED = dict(zip("`1234567890-=[]\\;',./", '~!@#$%^&*()_+{}|:"<>?'))
_ARROWS = {"↑": 0, "↓": pi, "←": -pi / 2, "→": pi / 2}


def _deck(width, height):
    margin = round(max(9, width * 0.016))
    vents = round(height * 0.078)
    return margin, vents, (width - 2 * margin) / _SPAN, (height - vents - 15) / 5.83


def _layout(width, height):
    """G15 US keyboard, in units of the main alphanumeric key pitch."""
    margin, top, ux, uy = _deck(width, height)
    gap = max(3, round(min(ux, uy) * 0.112))
    half = gap / 2

    def key(text, x, y, w=1, h=1):
        center = x + w / 2
        zone = next(i for i, edge in enumerate(_SPLITS[1:]) if center < edge)
        left, right = round(margin + x * ux + half), round(margin + (x + w) * ux - half)
        upper, lower = round(top + y * uy + half), round(top + (y + h) * uy - half)
        return text, (left, upper, right - left, lower - upper), zone

    yield key("Esc", 0, 0, 1.08, 0.71)
    for n in range(12):
        yield key(f"F{n + 1}", 1.08 + n * 0.94, 0, 0.94, 0.71)
    yield key("Insert", 12.36, 0, 0.94, 0.71)
    yield key("Delete", 13.3, 0, 1.2, 0.71)
    for n, name in enumerate(("Calc", "CE", "±", "Power")):
        yield key(name, _PAD + n * _PITCH, 0, _PITCH, 0.71)
    rows = (
        (("`", 0.82), *"1234567890-=", ("Backspace", 1.68)),
        (("Tab", 1.28), *"QWERTYUIOP[]", ("\\", 1.22)),
        (("Caps", 1.5), *"ASDFGHJKL;'", ("Enter", 2)),
        (("Shift", 2), *"ZXCVBNM,./", ("Shift", 2.5)),
        ("Ctrl", "Fn", "Win", "Alt", ("Space", 5.1), "Alt", "Ctrl"),
    )
    for i, row in enumerate(rows):
        x = 0
        for item in row:
            text, w = item if isinstance(item, tuple) else (item, 1)
            yield key(text, x, 0.76 + i, w, 1.07 if i == 4 else 1)
            x += w
    arrow_pitch = (_MAIN - 11.1) / 3
    for i, row in enumerate((("Pg Up", "↑", "Pg Dn"), ("←", "↓", "→"))):
        for j, name in enumerate(row):
            yield key(name, 11.1 + j * arrow_pitch, 4.76 + i * 0.535, arrow_pitch, 0.535)
    for i, row in enumerate((("Num", "/", "*", "−"), "789", "456", "123")):
        for j, name in enumerate(row):
            yield key(name, _PAD + j * _PITCH, 0.76 + i, _PITCH)
    yield key("+", _PAD + 3 * _PITCH, 1.76, _PITCH, 2)
    yield key("Enter", _PAD + 3 * _PITCH, 3.76, _PITCH, 2.07)
    yield key("0", _PAD, 4.76, 2 * _PITCH, 1.07)
    yield key(".", _PAD + 2 * _PITCH, 4.76, _PITCH, 1.07)


def _rounded(cr, rect, radius=4):
    x, y, width, height = rect
    r = min(radius, height / 2, width / 2)
    cr.new_sub_path()
    for i, (cx, cy) in enumerate(
        (
            (x + width - r, y + r),
            (x + width - r, y + height - r),
            (x + r, y + height - r),
            (x + r, y + r),
        )
    ):
        cr.arc(cx, cy, r, (i - 1) * pi / 2, i * pi / 2)
    cr.close_path()


def _text(cr, text, x, y, size, width):
    cr.save()
    cr.set_font_size(round(size))
    left, top, w, h, *_ = cr.text_extents(text)
    cr.translate(round(x), round(y))
    cr.scale(min(1, width / max(1, w)), 1)
    cr.move_to(round(-left - w / 2), round(-top - h / 2))
    cr.show_text(text)
    cr.new_path()
    cr.restore()


def _function_icon(cr, n):
    def path(*points):
        cr.move_to(*points[0])
        for p in points[1:]:
            cr.line_to(*p)
        cr.stroke()

    if n <= 3:
        path((-6, -2), (-4, -2), (-1, -4), (-1, 4), (-4, 2), (-6, 2), (-6, -2))
        if n == 1:
            path((1, -2), (5, 2))
            path((1, 2), (5, -2))
        else:
            for r in (3, 5) if n == 3 else (3,):
                cr.arc(-1, 0, r, -0.8, 0.8)
                cr.stroke()
    elif n == 4:
        path((-5, -4), (0, 0), (-5, 4), (-5, -4))
        for x in (2, 5):
            path((x, -3), (x, 3))
    elif n == 5:
        path((-6, 3), (-4, 0), (4, 0), (6, 3), (-6, 3))
        for x in (-4, 0, 4):
            path((x * 0.8, -2), (x, -4))
    elif n in (6, 7):
        cr.arc(0, 0, 2.2, 0, 2 * pi)
        if n == 7:
            cr.fill()
        else:
            cr.stroke()
        for _ in range(8):
            cr.rotate(pi / 4)
            path((0, 4), (0, 5))
    elif n == 8:
        path((-3, -1), (-3, -4), (5, -4), (5, 1), (2, 1))
        path((-6, 4), (-5, -1), (2, -1), (3, 4), (-6, 4))
    elif n == 9:
        path((5, -3), (-3, -3), (-6, 0), (-3, 3), (5, 3), (5, 0), (1, 0))


def _legend(cr, rect, text, size, pad):
    x, y, w, h = rect
    cr.save()
    cr.translate(x + w / 2, y + h / 2)
    cr.set_line_width(1.25)
    cr.set_line_cap(cairo.LINE_CAP_ROUND)
    cr.set_line_join(cairo.LINE_JOIN_ROUND)
    small = min(size * 0.7, h * 0.53)
    if text == "Space":
        cr.move_to(-w * 0.14, h * 0.26)
        cr.line_to(w * 0.14, h * 0.26)
    elif text == "Win":
        for left in (-5, 0.5):
            for top in (-5, 0.5):
                cr.rectangle(left, top, 4.5, 4.5)
        cr.fill()
    elif text == "Power":
        cr.arc(0, 0, 4.5, -pi / 4, 5 * pi / 4)
        cr.move_to(0, -5.5)
        cr.line_to(0, 0)
    elif text == "Calc":
        _rounded(cr, (-4.5, -5.5, 9, 11), 1)
        cr.stroke()
        cr.rectangle(-3, -4, 6, 2)
        for xx in (-3, -0.7, 1.6):
            for yy in (-0.5, 2):
                cr.rectangle(xx, yy, 1.4, 1.4)
        cr.fill()
    elif text in _ARROWS:
        cr.rotate(_ARROWS[text])
        cr.set_line_width(1.6)
        cr.move_to(-3.6, 1.6)
        cr.line_to(0, -1.6)
        cr.line_to(3.6, 1.6)
    elif text.startswith("F") and text[1:].isdigit():
        n = int(text[1:])
        if h >= 20 and w >= 31:
            _text(cr, text, w * 0.24, h * 0.24, 9, w * 0.45)
            if n >= 10:
                _text(cr, ("prt sc", "home", "end")[n - 10], -2, -h * 0.15, 10, w - 7)
            else:
                cr.translate(-3, -h * 0.1)
                _function_icon(cr, n)
        else:
            _text(cr, text, 0, 0, small, w - 4)
    elif not pad and text in _SHIFTED:
        _text(cr, _SHIFTED[text], 0, -h * 0.23, size * 0.78, w - 4)
        _text(cr, text, 0, h * 0.19, size * 0.9, w - 4)
    elif text in ("Pg Up", "Pg Dn"):
        _text(cr, text.lower() if w >= 34 else text.replace(" ", ""), 0, 0, min(11, h * 0.68), w - 5)
    elif text == "Num" and w < 28:
        _text(cr, "num", 0, 0, 9, w - 4)
    elif text == "Num":
        _text(cr, "num", 0, -h * 0.19, small * 0.88, w - 3)
        _text(cr, "lock", 0, h * 0.2, small * 0.88, w - 3)
    elif text == "Backspace" and w < 63:
        cr.move_to(-8, 0)
        cr.line_to(8, 0)
        cr.move_to(-4, -4)
        cr.line_to(-8, 0)
        cr.line_to(-4, 4)
    elif text == "Enter" and pad and w < 33:
        cr.move_to(5, -5)
        cr.line_to(5, 2)
        cr.line_to(-5, 2)
        cr.move_to(-2, -1)
        cr.line_to(-5, 2)
        cr.line_to(-2, 5)
    elif len(text) == 1 or text == "CE":
        _text(cr, text, 0, 0, size if text != "CE" else small, w - 4)
    else:
        label = {
            "Caps": "caps lock" if w >= 64 else "caps",
            "Insert": "ins" if w < 55 else "insert",
            "Delete": "del" if w < 55 else "delete",
        }.get(text, text.lower())
        _text(cr, label, 0, 0, small, w - (8 if w > 36 else 5))
    cr.stroke()
    if text == "Caps":
        cr.arc(w / 2 - 4, -h / 2 + 4, 1.25, 0, 2 * pi)
        cr.fill()
    if text in ("F", "J") or (pad and text == "5"):
        cr.move_to(-4, h / 2 - 3)
        cr.line_to(4, h / 2 - 3)
        cr.stroke()
    if text in ("W", "A", "S", "D"):
        _rounded(cr, (-w / 2 + 2.5, -h / 2 + 2.5, w - 5, h - 5), 2)
        cr.set_line_width(1)
        cr.stroke()
    cr.restore()


def _case(cr, width, height):
    margin, top, _, _ = _deck(width, height)
    _rounded(cr, (0, 0, width, height), 14)
    shell = cairo.LinearGradient(0, 0, 0, height)
    for offset, gray in ((0, 0.27), (0.075, 0.19), (0.09, 0.11), (0.91, 0.08), (1, 0.16)):
        shell.add_color_stop_rgb(offset, gray, gray + 0.018, gray + 0.045)
    cr.set_source(shell)
    cr.fill()
    cr.set_line_cap(cairo.LINE_CAP_ROUND)
    for side in (-1, 1):
        for x in range(3, width // 2 - margin - top, 7):
            start = width / 2 + side * x
            end = start + side * (top - 8)
            for shift, gray in ((1, 0.32), (0, 0.07)):
                cr.set_source_rgb(gray, gray + 0.01, gray + 0.03)
                cr.set_line_width(2)
                cr.move_to(start, top - 5 + shift)
                cr.line_to(end, 4 + shift)
                cr.stroke()


def _texture(surface):
    """Upload an immutable copy of a Cairo image at its original resolution."""
    if surface.get_format() == cairo.FORMAT_A8:
        fmt = Gdk.MemoryFormat.A8
    elif sys.byteorder == "little":
        fmt = Gdk.MemoryFormat.B8G8R8A8_PREMULTIPLIED
    else:
        fmt = Gdk.MemoryFormat.A8R8G8B8_PREMULTIPLIED
    surface.flush()
    return Gdk.MemoryTexture.new(
        surface.get_width(),
        surface.get_height(),
        fmt,
        GLib.Bytes.new(bytes(surface.get_data())),
        surface.get_stride(),
    )


def _tint(snapshot, mask, bounds, rgb, alpha):
    color = Gdk.RGBA()
    color.red, color.green, color.blue, color.alpha = *rgb, alpha
    snapshot.push_mask(Gsk.MaskMode.ALPHA)
    snapshot.append_texture(mask, bounds)
    snapshot.pop()
    snapshot.append_color(color, bounds)
    snapshot.pop()


def _stripe(snapshot, left, right, y, thickness, rgb):
    radius = thickness / 2
    rect = Graphene.Rect().init(left - radius, y - radius, right - left + thickness, thickness)
    color = Gdk.RGBA()
    color.red, color.green, color.blue, color.alpha = *rgb, 1
    snapshot.push_rounded_clip(Gsk.RoundedRect().init_from_rect(rect, radius))
    snapshot.append_color(color, rect)
    snapshot.pop()


class _AnimatedArea(Gtk.DrawingArea):
    """Follow the GTK frame clock and motion preference while mapped."""

    def __init__(self, **kwargs):
        super().__init__(**kwargs)
        self._tick_id = None
        self._last_tick = 0
        self._animated = False
        self.connect("map", self._map)
        self.connect("unmap", self._unmap)

    def _map(self, *_):
        self._handler = self.get_settings().connect("notify::gtk-enable-animations", self._sync)
        self._sync()

    def _unmap(self, *_):
        self.get_settings().disconnect(self._handler)
        self._stop()

    def _stop(self):
        if self._tick_id is not None:
            self.remove_tick_callback(self._tick_id)
            self._tick_id = None

    def _sync(self, *_):
        if self._animated and self.get_mapped() and Adw.get_enable_animations(self):
            if self._tick_id is None:
                self._tick_id = self.add_tick_callback(self._tick)
        else:
            self._stop()
        self.queue_draw()


class KeyboardPreview(_AnimatedArea):
    __gsignals__ = {"zone-selected": (GObject.SignalFlags.RUN_LAST, None, (int,))}

    def __init__(self, adaptive=False):
        self.adaptive = adaptive
        super().__init__(
            content_height=190,
            hexpand=True,
            focusable=True,
            tooltip_text=tr(
                "点击按键选择灯区，或使用左右方向键切换",
                "Click a key or use the left and right arrows to select a zone",
            ),
        )
        self.update_property(
            [Gtk.AccessibleProperty.LABEL], [tr("键盘四区灯效预览", "Four-zone keyboard preview")]
        )
        self._selected = 0
        self._marker = _SPLITS[1] / 2
        self._slide = Adw.TimedAnimation.new(
            self, self._marker, self._marker, 190, Adw.CallbackAnimationTarget.new(self._move_marker)
        )
        self._slide.set_easing(Adw.Easing.EASE_OUT_CUBIC)
        self._hover = self._pressed = None
        self._frames = (("off", 1, (_BLACK,)),) * 4
        self._brightness = 0
        self._start = GLib.get_monotonic_time()
        self._colors = (_BLACK,) * 4
        self._keys = ()
        self._size = None
        self.set_draw_func(self._draw)
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", self._motion)
        motion.connect("leave", lambda *_: self._motion(None, -1, -1))
        self.add_controller(motion)
        click = Gtk.GestureClick(button=Gdk.BUTTON_PRIMARY)
        click.connect("pressed", self._press)
        click.connect("released", self._release)
        click.connect("cancel", self._cancel)
        self.add_controller(click)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key)
        self.add_controller(keys)
        self.connect("notify::has-focus", lambda *_: self.queue_draw())

    def do_get_request_mode(self):
        return Gtk.SizeRequestMode.HEIGHT_FOR_WIDTH

    def do_measure(self, orientation, for_size):
        if self.adaptive and orientation == Gtk.Orientation.VERTICAL and for_size > 0:
            height = max(205, min(342, round(for_size * 0.35) + 8))
            return height, height, -1, -1
        size = (
            self.get_content_height()
            if orientation == Gtk.Orientation.VERTICAL
            else self.get_content_width()
        )
        return size, size, -1, -1

    def set_program(self, rgb, selected):
        if type(selected) is not int or selected not in range(4):
            raise ValueError(tr("灯区编号应为 0 至 3", "Choose a zone from 0 to 3"))
        dell.validate({"dell_rgb": rgb})
        frames = tuple(_frames(rgb))
        if frames != self._frames:
            self._frames = frames
            self._start = GLib.get_monotonic_time()
        self._brightness = rgb["brightness"]
        self._select(selected, notify=False)
        self._animated = self._brightness and any(len(set(c)) > 1 for _, _, c in frames)
        self._sync()

    def _unmap(self, *_):
        self._hover = self._pressed = None
        self.set_cursor(None)
        super()._unmap()

    def _colors_at(self, now):
        elapsed = max(0, (now - self._start) // 1000)
        return tuple(_color(frame, elapsed, self._brightness) for frame in self._frames)

    def _sync(self, *_):
        super()._sync()
        self._colors = self._colors_at(GLib.get_monotonic_time() if self._tick_id else self._start)

    def _tick(self, _, clock):
        self._last_tick = clock.get_frame_time()
        colors = self._colors_at(self._last_tick)
        if colors != self._colors:
            self._colors = colors
            self.queue_draw()
        return True

    def _hit(self, x, y):
        return next(
            (
                i
                for i, (_, (left, top, w, h), _) in enumerate(self._keys)
                if left <= x <= left + w and top <= y <= top + h
            ),
            None,
        )

    def _motion(self, _, x, y):
        index = self._hit(x, y)
        if index != self._hover:
            self._hover = index
            self.set_cursor_from_name("pointer" if index is not None else "default")
            self.queue_draw()

    def _press(self, _, count, x, y):
        self.grab_focus()
        self._pressed = self._hit(x, y)
        self.queue_draw()

    def _cancel(self, *_):
        self._pressed = None
        self.queue_draw()

    def _release(self, _, count, x, y):
        index = self._pressed
        self._cancel()
        if index is not None and index == self._hit(x, y):
            self._select(self._keys[index][2])

    def _key(self, _, key, code, modifiers):
        if key not in (Gdk.KEY_Left, Gdk.KEY_Right):
            return False
        self._select((self._selected + (1 if key == Gdk.KEY_Right else -1)) % 4)
        return True

    def _move_marker(self, position):
        self._marker = position
        self.queue_draw()

    def _select(self, zone, notify=True):
        if zone != self._selected:
            self._selected = zone
            self._slide.set_value_from(self._marker)
            self._slide.set_value_to((_SPLITS[zone] + _SPLITS[zone + 1]) / 2)
            self._slide.play()
        self.update_property(
            [Gtk.AccessibleProperty.DESCRIPTION], [tr("已选择", "Selected ") + _ZONE_NAMES[zone]]
        )
        self.queue_draw()
        if notify:
            self.emit("zone-selected", zone)

    def _build_layers(self, width, height, scale):
        def layer(fmt, bounds):
            left, top, right, bottom = bounds
            image = cairo.ImageSurface(fmt, (right - left) * scale, (bottom - top) * scale)
            image.set_device_scale(scale, scale)
            context = cairo.Context(image)
            context.translate(-left, -top)
            context.select_font_face("DejaVu Sans", cairo.FONT_SLANT_NORMAL, cairo.FONT_WEIGHT_BOLD)
            return image, context

        self._keys = tuple(_layout(width, height))
        self._bounds = (0, 0, width, height)
        self._base, base = layer(cairo.FORMAT_ARGB32, self._bounds)
        _case(base, width, height)
        zones = [[] for _ in range(4)]
        for text, rect, zone in self._keys:
            if text != "Power":
                zones[zone].append(rect)
        # Leave room for the widest glow stroke and its antialiased edge.
        self._light_bounds = [
            (
                max(0, min(x for x, _, _, _ in rects) - 6),
                max(0, min(y for _, y, _, _ in rects) - 6),
                min(width, max(x + w for x, _, w, _ in rects) + 6),
                min(height, max(y + h for _, y, _, h in rects) + 6),
            )
            for rects in zones
        ]
        layers = [layer(cairo.FORMAT_A8, bounds) for bounds in self._light_bounds]
        self._masks = [surface for surface, _ in layers]
        margin, _, ux, uy = _deck(width, height)
        self._marker_unit = ux
        self._track_x = tuple(margin + ux * edge for edge in _SPLITS)
        size = max(12, min(19, round(min(ux, uy) * 0.47)))
        legends = [layer(cairo.FORMAT_A8, bounds) for bounds in self._light_bounds]
        self._legends = [surface for surface, _ in legends]
        for text, rect, zone in self._keys:
            x, y, w, h = rect
            radius = min(5, h * 0.18)
            _rounded(base, (x - 1, y - 1, w + 2, h + 3), radius + 1)
            base.set_source_rgb(0.025, 0.03, 0.045)
            base.fill()
            _rounded(base, rect, radius)
            face = cairo.LinearGradient(x, y, x + w * 0.14, y + h)
            for offset, gray in ((0, 0.245), (0.08, 0.195), (0.80, 0.145), (1, 0.105)):
                face.add_color_stop_rgb(offset, gray, gray + 0.016, gray + 0.049)
            base.set_source(face)
            base.fill_preserve()
            rim = cairo.LinearGradient(0, y, 0, y + h)
            rim.add_color_stop_rgba(0, 1, 1, 1, 0.3)
            rim.add_color_stop_rgba(1, 1, 1, 1, 0.04)
            base.set_source(rim)
            base.set_line_width(1)
            base.stroke()
            base.set_source_rgb(0.54, 0.56, 0.61)
            _legend(base, rect, text, size, zone == 3)

            if text == "Power":
                continue
            light = layers[zone][1]
            _rounded(light, rect, radius)
            for line, alpha in ((10, 0.032), (6, 0.065), (3, 0.14), (1, 0.52)):
                light.set_line_width(line)
                light.set_source_rgba(1, 1, 1, alpha)
                light.stroke_preserve()
            shine = cairo.LinearGradient(0, y, 0, y + h)
            shine.add_color_stop_rgba(0, 1, 1, 1, 0.105)
            shine.add_color_stop_rgba(0.45, 1, 1, 1, 0.025)
            shine.add_color_stop_rgba(1, 1, 1, 1, 0.115)
            light.set_source(shine)
            light.fill()
            ink = legends[zone][1]
            ink.set_source_rgb(1, 1, 1)
            _legend(ink, rect, text, size, zone == 3)
        self._textures = None
        self._lit = self._composite = None
        self._painted_colors = None
        self._size = width, height, scale

    def _update_lighting(self):
        if self._colors == self._painted_colors:
            return
        if self._lit is None:
            self._lit = self._base.create_similar_image(
                cairo.FORMAT_ARGB32, self._base.get_width(), self._base.get_height()
            )
            self._lit.set_device_scale(*self._base.get_device_scale())
            self._composite = cairo.Context(self._lit)
        if self._painted_colors is None:
            left, top, right, bottom = self._bounds
        else:
            dirty = [
                bounds
                for bounds, old, new in zip(self._light_bounds, self._painted_colors, self._colors)
                if old != new
            ]
            starts_x, starts_y, ends_x, ends_y = zip(*dirty)
            left, top, right, bottom = min(starts_x), min(starts_y), max(ends_x), max(ends_y)
        cr = self._composite
        cr.save()
        cr.rectangle(left, top, right - left, bottom - top)
        cr.clip()
        cr.set_operator(cairo.OPERATOR_SOURCE)
        cr.set_source_surface(self._base)
        cr.paint()
        for bounds, glow, ink, color in zip(
            self._light_bounds, self._masks, self._legends, self._colors
        ):
            x, y, end_x, end_y = bounds
            if color == _BLACK or end_x <= left or x >= right or end_y <= top or y >= bottom:
                continue
            rgb = tuple(c / 255 for c in color)
            cr.set_operator(cairo.OPERATOR_ADD)
            cr.set_source_rgb(*rgb)
            cr.mask_surface(glow, x, y)
            cr.set_operator(cairo.OPERATOR_OVER)
            peak = max(rgb)
            cr.set_source_rgba(*(min(1, 0.35 + 0.75 * c / peak) for c in rgb), peak)
            cr.mask_surface(ink, x, y)
        cr.restore()
        self._painted_colors = self._colors

    def do_snapshot(self, snapshot):
        native = self.get_native()
        if native is None or isinstance(native.get_renderer(), Gsk.CairoRenderer):
            Gtk.DrawingArea.do_snapshot(self, snapshot)
            return
        width, height = self.get_width(), self.get_height()
        if width < 200 or height < 120:
            return
        size = width, height, self.get_scale_factor()
        if self._size != size:
            self._build_layers(*size)
        if self._textures is None:
            layers = []
            for bounds, glow, ink in zip(self._light_bounds, self._masks, self._legends):
                x, y, right, bottom = bounds
                region = Graphene.Rect().init(x, y, right - x, bottom - y)
                layers.append((region, _texture(glow), _texture(ink)))
            self._textures = _texture(self._base), layers
        base, layers = self._textures
        bounds = Graphene.Rect().init(0, 0, width, height)
        snapshot.append_texture(base, bounds)
        for (region, glow, ink), color in zip(layers, self._colors):
            if color == _BLACK:
                continue
            peak = max(color)
            hue = tuple(c / peak for c in color)
            _tint(snapshot, glow, region, hue, peak / 255)
            _tint(snapshot, ink, region, tuple(min(1, 0.35 + 0.75 * c) for c in hue), peak / 255)
        for i, color in enumerate(self._colors):
            rgb = tuple(c / 255 for c in color)
            active = self._selected == i
            alpha = min(1 if active else 0.48, max(rgb) * 2)
            shade = tuple(a * (1 - alpha) + b * alpha for a, b in zip((0.22, 0.26, 0.32), rgb))
            x, end = self._track_x[i : i + 2]
            _stripe(snapshot, x + 5, end - 5, height - 9, 3 if active else 2, shade)
        center = self._track_x[0] + self._marker_unit * self._marker
        _stripe(snapshot, center - 10, center + 10, height - 9, 3, (0.94, 0.96, 1))
        if self._hover is not None:
            x, y, w, h = self._keys[self._hover][1]
            self._draw_hover(snapshot.append_cairo(Graphene.Rect().init(x - 2, y - 2, w + 4, h + 4)))
        if self.has_visible_focus():
            radius = Gsk.RoundedRect().init_from_rect(bounds, 12)
            blue = Gdk.RGBA()
            blue.parse("#85c9ff")
            snapshot.append_border(radius, [2] * 4, [blue] * 4)

    def _draw(self, _, cr, width, height):
        if width < 200 or height < 120:
            return
        size = width, height, self.get_scale_factor()
        if self._size != size:
            self._build_layers(*size)
        self._update_lighting()
        cr.set_source_surface(self._lit)
        cr.paint()
        self._draw_track(cr, height)
        if self._hover is not None:
            self._draw_hover(cr)
        if self.has_visible_focus():
            _rounded(cr, (1, 1, width - 2, height - 2), 12)
            cr.set_source_rgb(0.52, 0.79, 1)
            cr.set_line_width(2)
            cr.stroke()

    def _draw_track(self, cr, height):
        cr.set_line_cap(cairo.LINE_CAP_ROUND)
        for i, color in enumerate(self._colors):
            rgb = tuple(c / 255 for c in color)
            active = self._selected == i
            x, end = self._track_x[i : i + 2]
            cr.set_line_width(3 if active else 2)
            cr.move_to(x + 5, height - 9)
            cr.line_to(end - 5, height - 9)
            cr.set_source_rgb(0.22, 0.26, 0.32)
            cr.stroke_preserve()
            cr.set_source_rgba(*rgb, min(1 if active else 0.48, max(rgb) * 2))
            cr.stroke()
        center = self._track_x[0] + self._marker_unit * self._marker
        cr.set_line_width(3)
        cr.set_source_rgb(0.94, 0.96, 1)
        cr.move_to(center - 10, height - 9)
        cr.line_to(center + 10, height - 9)
        cr.stroke()

    def _draw_hover(self, cr):
        _rounded(cr, self._keys[self._hover][1])
        cr.set_source_rgba(1, 1, 1, 0.23 if self._pressed == self._hover else 0.10)
        cr.fill_preserve()
        cr.set_source_rgb(0.9, 0.94, 1)
        cr.set_line_width(1.5)
        cr.stroke()


class _Fan(_AnimatedArea):
    _SIZE = 32

    def __init__(self):
        super().__init__(
            content_width=self._SIZE,
            content_height=self._SIZE,
            valign=Gtk.Align.CENTER,
            css_classes=["accent"],
        )
        self._angle = 0
        self._speed = 0
        self._rotor = None
        self._rotor_key = None
        self._center = Graphene.Point()
        half = self._SIZE / 2
        self._rotor_bounds = Graphene.Rect().init(-half, -half, self._SIZE, self._SIZE)

    def set_speed(self, rpm):
        speed = min(5, (rpm or 0) / 1200)
        if speed != self._speed:
            self._speed = speed
            self._animated = speed > 0
            self._sync()

    def _stop(self):
        super()._stop()
        self._last_tick = 0

    def _tick(self, _, clock):
        now = clock.get_frame_time()
        if self._last_tick:
            elapsed = (now - self._last_tick) / 1e6
            self._angle = (self._angle + self._speed * elapsed) % (2 * pi)
        self._last_tick = now
        self.queue_draw()
        return True

    def _rotor_texture(self):
        # Supersample to keep the blade edges sharp during fractional rotations.
        scale = 2 * self.get_scale_factor()
        color = self.get_color()
        alpha = color.alpha * (0.95 if self._animated else 0.4)
        rgba = color.red, color.green, color.blue, alpha
        key = scale, rgba
        if key == self._rotor_key:
            return self._rotor

        size = self._SIZE * scale
        surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
        surface.set_device_scale(scale, scale)
        cr = cairo.Context(surface)
        cr.translate(self._SIZE / 2, self._SIZE / 2)
        cr.set_source_rgba(*rgba)
        cr.arc(0, 0, 2.8, 0, 2 * pi)
        cr.fill()
        for _ in range(7):
            cr.rotate(2 * pi / 7)
            cr.move_to(3.8, 0)
            cr.curve_to(8, -2, 14, -5, 13, -9)
            cr.curve_to(7, -11, 4, -7, 3.8, 0)
            cr.fill()
        self._rotor = _texture(surface)
        self._rotor_key = key
        return self._rotor

    def do_snapshot(self, snapshot):
        snapshot.save()
        snapshot.translate(self._center.init(self.get_width() / 2, self.get_height() / 2))
        snapshot.rotate(self._angle * 180 / pi)
        snapshot.append_texture(self._rotor_texture(), self._rotor_bounds)
        snapshot.restore()


class _Swatch(Gtk.Button):
    def __init__(self, title, action):
        super().__init__(tooltip_text=title)
        self.connect("clicked", lambda _: action())
        content = Gtk.Box(halign=Gtk.Align.CENTER, spacing=6)
        self.disk = Gtk.DrawingArea(content_width=14, content_height=14, valign=Gtk.Align.CENTER)
        self.disk.set_draw_func(self._draw)
        self.caption = Gtk.Label(css_classes=["caption"], ellipsize=Pango.EllipsizeMode.END)
        content.append(self.disk)
        content.append(self.caption)
        self.set_child(content)
        self.color = (0, 0, 0)

    def set_color(self, value, text):
        self.caption.set_label(text)
        self.color = tuple(c / 255 for c in _rgb(value))
        self.disk.queue_draw()

    def _draw(self, _, cr, width, height):
        cr.arc(width / 2, height / 2, 6, 0, 2 * pi)
        cr.set_source_rgb(*self.color)
        cr.fill_preserve()
        cr.set_source_rgba(0, 0, 0, 0.25)
        cr.set_line_width(1)
        cr.stroke()


def _palette_button(name, colors, choose):
    def draw(_, cr, width, height):
        step = width / len(colors)
        _rounded(cr, (0, 0, width, height), height / 2)
        cr.clip()
        for i, color in enumerate(colors):
            cr.rectangle(i * step, 0, step, height)
            cr.set_source_rgb(*(v / 255 for v in _rgb(color)))
            cr.fill()

    sample = Gtk.DrawingArea(content_height=10, content_width=28, valign=Gtk.Align.CENTER)
    sample.set_draw_func(draw)
    box = Gtk.Box(spacing=6)
    box.append(sample)
    title = _PRESET_LABELS[name]
    box.append(Gtk.Label(label=title))
    widget = button(title, lambda: choose(name))
    widget.set_child(box)
    return widget


class DellPage(Gtk.ScrolledWindow):
    __gsignals__ = {"field-edited": (GObject.SignalFlags.RUN_LAST, None, (str,))}

    def __init__(self, on_initialize=None):
        super().__init__()
        self.on_initialize = on_initialize
        self._loading = True
        self._initial_draft = False
        self.controls = {}
        self._fans = {}
        body = page_body(self)
        self.cooling = Gtk.ScrolledWindow() if on_initialize is not None else None
        fan_body = page_body(self.cooling) if self.cooling is not None else body
        self._cooling(fan_body)
        self.cooling_message = self._warning(fan_body)
        self._lighting(body)
        self._backlight(body)
        self.message = self._warning(body)
        for key, widget in self.controls.items():
            watch(widget, lambda _, k=key: self._edited(k))
        self.load({})

    def _choice(self, section, key, title):
        row = Choice(title)
        self.controls[key] = row
        section.add(row)
        return row

    def _cooling(self, body):
        cooling = group(body, tr("散热策略", "Cooling settings"))
        self.g_mode = Adw.SwitchRow(title=tr("G 模式", "G mode"))
        self.controls["dell_profile"] = self.g_mode
        cooling.add(self.g_mode)
        shortcuts = Gtk.Box(spacing=6)
        self.auto = button(
            tr("增量归零", "Clear boosts"), lambda: self._set_boosts(dict.fromkeys(self._fans, 0))
        )
        self.maximum = button(
            tr("全速", "Full speed"),
            lambda: self._set_boosts(dict.fromkeys(self._fans, _FULL_FAN_BOOST)),
        )
        shortcuts.append(self.auto)
        shortcuts.append(self.maximum)
        fans = group(body, tr("风扇增量", "Fan boost"), suffix=shortcuts)
        for role, title in (("cpu", tr("处理器", "Processor")), ("gpu", tr("显卡", "Graphics"))):
            key = "dell_fan_" + role
            row, scale, field = number_row(fans, title, 0, 255)
            fan = _Fan()
            row.add_prefix(fan)
            for widget in (scale, field):
                widget.update_property(
                    [Gtk.AccessibleProperty.LABEL], [tr("{}风扇增量", "{} fan boost").format(title)]
                )
            self.controls[key] = field
            self._fans[key] = (scale, row, fan)
        note(
            fans,
            tr(
                "风扇增量范围为 0 至 255。增量为 0 时，固件按所选模式自动调速。"
                "本机风扇在增量为 100 时即可达到全速。实际转速见上方 RPM 读数。",
                "Fan boost ranges from 0 to 255. At 0, firmware controls the fan in the selected mode. "
                "A boost of 100 reaches full speed on this machine. See the measured RPM above.",
            ),
        )

    def _backlight(self, body):
        section = group(body, tr("键盘背光", "Keyboard backlight"))
        self.brightness = self._choice(section, "dell_brightness", tr("背光亮度", "Brightness"))
        self.timeout = self._choice(
            section, "dell_timeout", tr("当前供电方式下的背光超时", "Timeout on this power source")
        )
        for key, title in (
            ("dell_trigger_keyboard", tr("按下键盘时唤醒背光", "Turn on when you press a key")),
            ("dell_trigger_touchpad", tr("使用触控板时唤醒背光", "Turn on when you use the touchpad")),
        ):
            row = Adw.SwitchRow(title=title)
            section.add(row)
            self.controls[key] = row

    def _lighting(self, body):
        self.status = Gtk.Label(css_classes=["caption", "dim-label"])
        actions = Gtk.Box(spacing=12)
        actions.append(self.status)
        self.resend = button(tr("重新发送", "Resend"), self._resend_rgb)
        actions.append(self.resend)
        self.rgb_card = group(body, tr("四区灯效", "Four-zone lighting"), suffix=actions)
        self.editor = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        self.rgb_card.add(self.editor)
        self.backlight_notice = Adw.PreferencesGroup()
        self.backlight_row = Adw.ActionRow()
        self.backlight_row.add_prefix(
            Gtk.Image(icon_name="dialog-warning-symbolic", css_classes=["warning"])
        )
        self.enable_backlight = button(tr("开启背光", "Turn on backlight"), self._enable_backlight)
        self.enable_backlight.add_css_class("suggested-action")
        self.backlight_row.add_suffix(self.enable_backlight)
        self.backlight_notice.add(self.backlight_row)
        self.editor.append(self.backlight_notice)
        self.preview = KeyboardPreview(adaptive=True)
        self.preview.connect("zone-selected", lambda _, index: self._show_zone(index))
        self.editor.append(self.preview)
        zones = Gtk.Box(homogeneous=True, spacing=6)
        self.zone_buttons = []
        for i, name in enumerate(_ZONE_NAMES):
            widget = _Swatch(name, lambda n=i: self._show_zone(n))
            widget.caption.set_justify(Gtk.Justification.CENTER)
            self.zone_buttons.append(widget)
            zones.append(widget)
        self.editor.append(zones)
        settings = Adw.PreferencesGroup()
        self.editor.append(settings)
        presets = Adw.ActionRow(title=tr("四区配色", "Color presets"))
        for name, colors in _PRESETS.items():
            presets.add_suffix(_palette_button(name, colors, self._preset))
        settings.add(presets)
        self.effect = Choice(tr("当前灯区效果", "Zone effect"))
        self.effect.populate(dell.EFFECTS, "static")
        settings.add(self.effect)
        self.primary = _Swatch(tr("主色", "Main color"), lambda: self._choose("color"))
        self.secondary = _Swatch(tr("渐变目标色", "Second color"), lambda: self._choose("color2"))
        self.copy_zone = button(tr("复制到四区", "Copy to all zones"), self._copy)
        colors = Adw.ActionRow(title=tr("灯区颜色", "Zone color"))
        for widget in (self.primary, self.secondary, self.copy_zone):
            widget.set_valign(Gtk.Align.CENTER)
            colors.add_suffix(widget)
        settings.add(colors)
        self.duration_row = Adw.ActionRow(title=tr("单步时长 (ms)", "Step time (ms)"))
        self.duration = spin(tr("单步时长 (ms)", "Step time (ms)"), 150, 10000, step=50)
        self.duration_row.add_suffix(self.duration)
        settings.add(self.duration_row)
        _, _, self.intensity = number_row(
            settings, tr("四区灯效亮度", "Lighting brightness"), 0, 100, "%"
        )
        for widget in (self.effect, self.duration, self.intensity):
            watch(widget, self._edit_zone)
        self.initialize = button(tr("应用初始灯效…", "Set initial lighting…"), self._confirm_rgb)
        self.initialize.set_halign(Gtk.Align.END)
        self.initialize.add_css_class("suggested-action")
        self.initialize.set_margin_top(2)
        self.editor.insert_child_after(self.initialize, zones)

    def _set_boosts(self, boosts):
        for key, value in boosts.items():
            if self.controls[key].get_sensitive():
                self.controls[key].set_value(value)

    def _sensor(self, key, rpm, temp):
        _, row, fan = self._fans[key]
        fan.set_speed(rpm)
        speed = f"{rpm} RPM" if rpm is not None else "— RPM"
        heat = f"{temp:.0f} °C" if temp is not None else "— °C"
        row.set_subtitle(f"{speed}   {heat}")

    def update_sensors(self, sample, devices):
        for key in self._fans:
            role = key.rsplit("_", 1)[1]
            rpm = next(
                (f.get("rpm") for f in devices.get("fans", []) if role in f.get("name", "").lower()),
                None,
            )
            self._sensor(key, rpm, sample.get(role + "_temp"))

    @staticmethod
    def _warning(body):
        label = Gtk.Label(
            xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, css_classes=["warning"]
        )
        body.append(label)
        return label

    def _edited(self, key):
        if self._loading or not self.controls[key].get_sensitive():
            return
        if key == "dell_profile":
            active = self.g_mode.get_active()
            self._profile_value = "performance" if active else "balanced"
            if active:
                self._previous_boosts = {
                    key: self.controls[key].get_value_as_int() for key in self._fans
                }
            boosts = dict.fromkeys(self._fans, _FULL_FAN_BOOST) if active else self._previous_boosts
            self._loading = True
            try:
                self._set_boosts(boosts)
            finally:
                self._loading = False
        self._status()
        self.emit("field-edited", key)

    def _show_zone(self, index):
        loading, self._loading = self._loading, True
        self._zone = index
        zone = self._rgb["zones"][index]
        self.effect.select(zone["effect"])
        self.duration.set_value(zone["duration"])
        self.intensity.set_value(self._rgb["brightness"])
        self._loading = loading
        self._paint_zones()

    def _edit_zone(self, _):
        if self._loading:
            return
        self._rgb["zones"][self._zone].update(
            effect=self.effect.value, duration=self.duration.get_value_as_int()
        )
        self._rgb["brightness"] = self.intensity.get_value_as_int()
        self._paint_zones()
        self.emit("field-edited", "dell_rgb")

    def _paint_zones(self):
        self.preview.set_program(self._rgb, self._zone)
        self._status()
        for i, (widget, zone) in enumerate(zip(self.zone_buttons, self._rgb["zones"])):
            color = zone["color"] if zone["effect"] != "off" else "#1D242E"
            name = _ZONE_NAMES[i]
            effect = dell.EFFECTS[zone["effect"]]
            widget.set_color(color, tr("{} · {}", "{}\n{}").format(name, effect))
            widget.set_tooltip_text(f"{name} · {effect}")
            widget.update_state([Gtk.AccessibleState.PRESSED], [int(i == self._zone)])
            if i == self._zone:
                widget.add_css_class("suggested-action")
            else:
                widget.remove_css_class("suggested-action")
        zone = self._rgb["zones"][self._zone]
        for widget, key in ((self.primary, "color"), (self.secondary, "color2")):
            widget.set_color(zone[key], zone[key])
        self.duration.set_sensitive(zone["effect"] not in ("static", "off"))
        self.effect.set_subtitle(
            {
                "wave": tr(
                    "按四个灯区的主色依次变换。四区使用相同颜色时，亮区会从左向右移动。",
                    "Cycle through the four main colors. If the colors match, light moves from left to right.",
                ),
                "spectrum": tr(
                    "按控制器内置的六种颜色循环。", "Cycle through the six built-in colors."
                ),
                "morph": tr("在主色和目标色之间过渡。", "Fade between the two colors."),
            }.get(zone["effect"], "")
        )
        self.primary.set_sensitive(zone["effect"] not in ("spectrum", "off"))
        self.primary.update_property(
            [Gtk.AccessibleProperty.LABEL], [tr("主色 ", "Main color ") + zone["color"]]
        )
        self.secondary.update_property(
            [Gtk.AccessibleProperty.LABEL], [tr("渐变目标色 ", "Second color ") + zone["color2"]]
        )
        self.secondary.set_visible(zone["effect"] == "morph")

    def _enable_backlight(self):
        if self.brightness.is_sensitive() and self.brightness.value == 0:
            self.brightness.select(max(self.brightness.values))

    def _backlight_status(self):
        current = self._data.get("dell_brightness")
        target = self.brightness.value
        off = target == 0 or (target is None and current == 0)
        self.backlight_notice.set_visible(off or current == 0)
        can_enable = off and self.brightness.get_sensitive() and max(self.brightness.values) > 0
        self.enable_backlight.set_visible(can_enable)
        if not self.backlight_notice.get_visible():
            return
        if off:
            title = (
                tr("键盘背光已关闭", "Backlight off")
                if current == 0
                else tr("键盘背光将关闭", "Backlight will turn off")
            )
            message = tr("开启键盘背光后才能看到灯效。", "Turn on the backlight to see the effects.")
            if can_enable and self.on_initialize is not None:
                message = tr(
                    "请开启背光并应用设置，键盘才能显示灯效。",
                    "Turn on the backlight and apply your changes to see the effects.",
                )
        else:
            title = tr("已选择", "Selected ") + dell.describe("dell_brightness", target)
            if self.on_initialize is None:
                message = tr(
                    "应用此方案后将开启键盘背光。", "Applying this profile will turn on the backlight."
                )
            elif self._known:
                message = tr("请应用设置以开启键盘背光。", "Apply changes to turn on the backlight.")
            else:
                message = tr(
                    "请先应用并保留背光设置，再单独确认初始灯效。",
                    "Apply and keep the backlight setting before setting up lighting.",
                )
        self.backlight_row.set_title(title)
        self.backlight_row.set_subtitle(message)

    def _status(self):
        if not self.editor.get_visible():
            self.status.set_css_classes(["caption", "dim-label"])
            self.status.set_label(
                tr("尚未初始化", "Not set up yet")
                if self._data.get("dell_rgb_available")
                else tr("未检测到控制器", "No controller found")
            )
            return
        self._backlight_status()
        pending = bool(self.changes())
        self.initialize.set_sensitive(self.initialize.get_visible() and not pending)
        self.resend.set_sensitive(self.resend.get_visible() and not pending)
        hint = (
            tr("请先应用或撤销其他更改。", "Apply or undo your other changes first.")
            if pending
            else None
        )
        self.initialize.set_tooltip_text(hint)
        self.resend.set_tooltip_text(
            hint
            or tr(
                "将已记录的四区灯效再次发送到键盘。",
                "Send the saved colors and effects to the keyboard again.",
            )
        )
        if not self._rgb["brightness"]:
            text = tr("灯效亮度为零", "Brightness is zero")
        elif self.brightness.value == 0:
            text = tr("仅预览", "Preview only")
        elif not self._known:
            text = tr("首次预览", "First preview")
        elif self._rgb != self._data["dell_rgb"] or self.brightness.value != self._data.get(
            "dell_brightness"
        ):
            text = (
                tr("待应用", "Pending") if self.on_initialize is not None else tr("待保存", "Unsaved")
            )
        else:
            text = tr("已记录", "Saved")
        self.status.set_label(text)
        self.status.set_css_classes(
            [
                "caption",
                "warning" if not self._rgb["brightness"] or self.brightness.value == 0 else "accent",
            ]
        )

    def _choose(self, key):
        zone = self._rgb["zones"][self._zone]
        initial = Gdk.RGBA()
        initial.parse(zone[key])
        dialog = Gtk.ColorDialog(
            title=tr("选择灯区颜色", "Choose a zone color"), with_alpha=False, modal=True
        )

        def chosen(dialog, result):
            try:
                rgba = dialog.choose_rgba_finish(result)
            except GLib.Error as error:
                if error.matches(Gtk.dialog_error_quark(), Gtk.DialogError.DISMISSED):
                    return
                raise
            if any(current is zone for current in self._rgb["zones"]):
                zone[key] = "#" + "".join(
                    f"{round(v * 255):02X}" for v in (rgba.red, rgba.green, rgba.blue)
                )
                self._paint_zones()
                self.emit("field-edited", "dell_rgb")

        dialog.choose_rgba(self.get_root(), initial, None, chosen)

    def _copy(self):
        current = self._rgb["zones"][self._zone]
        self._rgb["zones"] = [current.copy() for _ in range(4)]
        self._paint_zones()
        self.emit("field-edited", "dell_rgb")

    def _preset(self, name):
        palette = _PRESETS[name]
        for i, zone in enumerate(self._rgb["zones"]):
            zone.update(color=palette[i], color2=palette[(i + 1) % 4])
            if zone["effect"] in ("off", "spectrum"):
                zone["effect"] = "static"
        self._show_zone(self._zone)
        self.emit("field-edited", "dell_rgb")

    def _resend_rgb(self):
        if self.on_initialize is not None and self._known and self.resend.is_sensitive():
            self.on_initialize(deepcopy(self._data["dell_rgb"]))

    def _confirm_rgb(self):
        if self.on_initialize is None or not self.initialize.is_sensitive() or not self.get_root():
            return
        body = tr(
            "此次仅应用四区灯效。控制器无法读取原灯效，应用后无法恢复，也不会在 25 秒后自动撤销。",
            "This replaces the four lighting zones. The keyboard cannot report the old effect, so it cannot be restored automatically.",
        )
        if self.brightness.value == 0:
            body += tr(
                "\n\n键盘背光已关闭，开启背光后才能看到灯效。",
                "\n\nTurn on the backlight to see the effects.",
            )
        dialog = Adw.AlertDialog(heading=tr("设置初始灯效？", "Set up lighting?"), body=body)
        dialog.add_response("cancel", tr("取消", "Cancel"))
        dialog.add_response("apply", tr("设置初始灯效", "Set lighting"))
        dialog.set_response_appearance("apply", Adw.ResponseAppearance.DESTRUCTIVE)
        dialog.set_default_response("cancel")
        dialog.set_close_response("cancel")
        source = self._data
        rgb = deepcopy(self._rgb)

        def respond(_, response):
            if (
                response == "apply"
                and self._data is source
                and self.initialize.is_sensitive()
                and self.on_initialize is not None
            ):
                self.on_initialize(rgb)

        dialog.connect("response", respond)
        dialog.present(self.get_root())

    def load(self, settings):
        self._loading = True
        try:
            self._load(settings)
        finally:
            self._loading = False

    def _load(self, data):
        self._data = deepcopy({k: v for k, v in data.items() if k.startswith("dell_")})
        self._profile_value = data.get("dell_profile")
        self._previous_boosts = dict.fromkeys(self._fans, 0)
        locked = set(data.get("dell_locked", ()))
        options = {
            "dell_brightness": {
                i: dell.describe("dell_brightness", i)
                for i in range(3)
                if i <= data.get("dell_brightness_max", 2)
            },
            "dell_timeout": {t: dell.describe("dell_timeout", t) for t in dell.TIMEOUTS},
        }
        for key, widget in self.controls.items():
            enabled = key in data and key not in locked
            if key == "dell_profile":
                modes = {"balanced", "performance"}
                widget.set_active(self._profile_value == "performance")
                enabled = (
                    enabled
                    and modes.issubset(data.get("dell_profile_choices", modes))
                    and not (data.get("dell_linked") and "dell_thermal" in locked)
                )
            elif key in options:
                labels = options[key]
                choices = data.get(key + "_choices", labels)
                widget.populate({k: v for k, v in labels.items() if k in choices}, data.get(key))
                enabled = enabled and bool(widget.values)
            elif key in self._fans:
                scale, row, _ = self._fans[key]
                scale.set_sensitive(enabled)
                widget.set_value(data.get(key, 0))
                row.set_tooltip_text(
                    (
                        f"Rated maximum {data.get(key + '_max', '—')} RPM"
                        if is_english()
                        else f"额定最高转速 {data.get(key + '_max', '—')} RPM"
                    )
                )
                self._sensor(
                    key, data.get(key + "_rpm"), data.get("dell_temp_" + key.rsplit("_", 1)[1])
                )
            else:
                widget.set_active(data.get(key, False))
            widget.set_sensitive(enabled)
        for widget in (self.maximum, self.auto):
            widget.set_sensitive(any(self.controls[key].get_sensitive() for key in self._fans))
        keep_draft = self._initial_draft
        available = data.get("dell_rgb_available", False)
        self._known = available and data.get("dell_rgb_known", False) and "dell_rgb" in data
        initial = available and not self._known and self.on_initialize is not None
        self.editor.set_visible(self._known or initial)
        self.initialize.set_visible(initial)
        self.resend.set_visible(self._known and self.on_initialize is not None)
        self.initialize.set_sensitive(False)
        self.resend.set_sensitive(False)
        self._initial_draft = initial
        self.rgb_card.set_description(
            tr(
                "点击按键选择灯区。修改后请应用设置。重新发送可恢复已记录的灯效。",
                "Click a key to choose a zone. Apply changes or resend the saved effect.",
            )
            if self._known and self.on_initialize is not None
            else tr(
                "点击按键选择灯区。灯效会随方案一起保存。",
                "Click a key to choose a zone. The effect is saved with this profile.",
            )
            if self._known
            else tr(
                "点击按键选择灯区，首次设置请单独应用初始灯效。",
                "Click a key to choose a zone, then confirm the initial effect.",
            )
            if initial
            else tr(
                "请先在键盘灯效页面设置初始灯效。",
                "Set up lighting on the Keyboard lighting page first.",
            )
            if available
            else tr(
                "四区灯效需要 Dell G15 5511 的 AW-ELC 控制器。",
                "Four-zone lighting requires the AW-ELC controller on the Dell G15 5511.",
            )
        )
        if not (initial and keep_draft):
            self._rgb = deepcopy(data["dell_rgb"]) if self._known else _default_rgb()
        self._show_zone(self._zone if initial and keep_draft else 0)
        cooling, keyboard = [], []
        for text in data.get("dell_warnings", ()):
            warning = message(text)
            if self.editor.get_visible() and warning.startswith(
                ("系统键盘背光当前为零", "The keyboard backlight is off", "Backlight is off.")
            ):
                continue
            lower = warning.casefold()
            if any(
                word in lower
                for word in (
                    "风扇",
                    "热管理",
                    "散热",
                    "温控",
                    "fan",
                    "thermal",
                    "cooling",
                    "alienware-wmi",
                    "alienware_wmi",
                    "dell-pc",
                )
            ):
                cooling.append(warning)
            else:
                keyboard.append(warning)
        for label, errors in ((self.cooling_message, cooling), (self.message, keyboard)):
            label.set_label("\n".join(errors))
            label.set_visible(bool(errors))

    def changes(self):
        patch = {}
        # Firmware can reset both boosts when switching profiles.
        mode_changed = self.g_mode.get_sensitive() and self._profile_value != self._data.get(
            "dell_profile"
        )
        for key, widget in self.controls.items():
            if key in self._data and widget.get_sensitive():
                value = self._profile_value if key == "dell_profile" else field_value(widget)
                if value != self._data[key] or (mode_changed and key in self._fans):
                    patch[key] = value
        if self._known and self._data["dell_rgb"] != self._rgb:
            patch["dell_rgb"] = deepcopy(self._rgb)
        dell.validate(patch)
        return patch
