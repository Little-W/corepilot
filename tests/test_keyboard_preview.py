"""Offscreen painting, playback and input tests for the four-zone keyboard."""

import sys
import unittest
from unittest.mock import Mock, patch

try:
    import cairo
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    gi.require_version("Gsk", "4.0")
    gi.require_version("Graphene", "1.0")
    from gi.repository import Adw, Gdk, GLib, Graphene, Gsk, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_dell import KeyboardPreview, _color, _Fan, _frames


def program(effect="static", brightness=100):
    return {
        "brightness": brightness,
        "zones": [
            dict(effect=effect, duration=1000, color=c, color2="#0000ff")
            for c in ("#ff0000", "#00ff00", "#0000ff", "#ff00ff")
        ],
    }


class EffectTests(unittest.TestCase):
    def test_keyframes(self):
        for effect, times in {
            "static": {0: "#ff0000", 750: "#ff0000"},
            "off": {0: "#000000"},
            "flash": {999: "#ff0000", 1000: "#000000", 2000: "#ff0000"},
            "pulse": {0: "#ff0000", 500: "#000000", 1000: "#ff0000"},
            "morph": {0: "#ff0000", 500: "#800080", 1000: "#0000ff", 2000: "#ff0000"},
            "spectrum": {0: "#ff1840", 1000: "#ff9d00", 6000: "#ff1840"},
            "wave": {0: "#ff0000", 1000: "#ff00ff", 4000: "#ff0000"},
        }.items():
            frame = next(_frames(program(effect)))
            for elapsed, expected in times.items():
                with self.subTest(effect=effect, elapsed=elapsed):
                    self.assertEqual("#" + bytes(_color(frame, elapsed, 100)).hex(), expected)

    def test_monochrome_wave_and_duration(self):
        data = program("wave")
        for zone in data["zones"]:
            zone.update(color="#ffffff", duration=250)
        frames = tuple(_frames(data))
        for i in range(4):
            values = [max(_color(frame, 250 * i, 40)) for frame in frames]
            self.assertEqual(values, [102 if j == i else 0 for j in range(4)])


def render(ready=None):
    loop = GLib.MainLoop()
    deadline = GLib.get_monotonic_time() + (2000000 if ready else 100000)

    def poll():
        if (ready and ready()) or GLib.get_monotonic_time() >= deadline:
            loop.quit()
            return False
        return True

    GLib.timeout_add(15, poll)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class KeyboardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.view = KeyboardPreview()
        self.edits = []
        self.view.connect("zone-selected", lambda _, zone: self.edits.append(zone))
        self.view.set_program(program(), 1)
        self.host = Gtk.Window(child=self.view, decorated=False)
        self.addCleanup(self.host.destroy)
        self.click = next(c for c in self.view.observe_controllers() if isinstance(c, Gtk.GestureClick))
        self.keys = next(
            c for c in self.view.observe_controllers() if isinstance(c, Gtk.EventControllerKey)
        )
        self.resize(760, 190)

    def resize(self, width, height):
        self.view.set_content_height(height)
        self.host.set_default_size(width, height)
        self.host.present()
        render(lambda: bool(self.view._size and self.view._size[:2] == (width, height)))
        self.assertEqual((self.view.get_width(), self.view.get_height()), (width, height))
        self.assertEqual(self.view._size[:2], (width, height))
        self.assertGreater(self.view._base.get_width(), 0)

    def test_dimensions_and_regions(self):
        for w, h in ((630, 170), (630, 210), (760, 190), (950, 170), (950, 210)):
            self.resize(w, h)
            keys = self.view._keys
            self.assertGreaterEqual(len(keys), 98)
            self.assertEqual(len({r[1] for _, r, _ in keys}), 7)
            main = {k: r for k, r, z in keys if z < 3}
            pad = {k: r for k, r, z in keys if z == 3}
            for k in ("Calc", "CE", "±", "Power"):
                self.assertEqual(pad[k][1], main["Esc"][1])
            self.assertEqual(main["↑"][0], main["↓"][0])
            for top, bottom in zip(("Pg Up", "↑", "Pg Dn"), ("←", "↓", "→")):
                self.assertEqual(main[top][0], main[bottom][0])
                self.assertEqual(main[top][1], main["Space"][1])
                self.assertEqual(main[bottom][1], main["↓"][1])
            self.assertGreater(pad["0"][2], 2 * pad["1"][2])
            self.assertGreater(pad["+"][3], 2 * pad["7"][3])
            self.assertGreater(pad["Enter"][3], 2 * pad["1"][3])
            self.assertGreater(main["Enter"][2], pad["Enter"][2])
            for i, (name, (x, y, width, height), _) in enumerate(keys):
                self.assertTrue(0 <= x < x + width <= w and 0 <= y < y + height <= h, name)
                self.assertEqual(self.view._hit(x + width / 2, y + height / 2), i)
                for _, (a, b, c, d), _ in keys[:i]:
                    self.assertTrue(x + width <= a or a + c <= x or y + height <= b or b + d <= y, name)
            self.assertEqual({z for _, _, z in keys}, {0, 1, 2, 3})

    def test_click_each_zone_at_two_sizes(self):
        for width in (630, 950):
            self.resize(width, 190)
            self.edits.clear()
            for key in ("W", "Space", "Enter", "+"):
                x, y, w, h = next(r for name, r, _ in self.view._keys if name == key)
                self.click.emit("pressed", 1, x + w / 2, y + h / 2)
                self.click.emit("released", 1, x + w / 2, y + h / 2)
            self.assertEqual(self.edits, [0, 1, 2, 3])
            self.assertEqual(self.view._selected, 3)

    def test_navigation_and_cancelled_click(self):
        self.assertEqual(self.click.get_button(), Gdk.BUTTON_PRIMARY)
        self.click.emit("pressed", 1, 1, 1)
        self.click.emit("released", 1, 1, 1)
        self.click.emit("pressed", 1, 40, 45)
        self.click.emit("released", 1, 400, 45)
        self.click.emit("pressed", 1, 40, 45)
        self.click.emit("cancel", None)
        self.click.emit("released", 1, 40, 45)
        self.assertFalse(self.edits)
        self.view.set_program(program(), 0)
        for key in (Gdk.KEY_Left, Gdk.KEY_Right):
            self.assertTrue(self.keys.emit("key-pressed", key, 0, Gdk.ModifierType(0)))
        self.assertEqual(self.edits, [3, 0])

    def _paint(self):
        width, height = self.view.get_width(), self.view.get_height()
        surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, width, height)
        self.view._draw(self.view, cairo.Context(surface), width, height)
        surface.flush()
        return bytes(surface.get_data())

    def test_brightness_and_layer_reuse(self):
        initial = self._paint()
        masks = tuple(self.view._masks)
        base = self.view._base
        self.view.set_program(program(), 3)
        self.assertNotEqual(initial, self._paint())
        totals = []
        for brightness in (0, 50, 100):
            self.view.set_program(program(brightness=brightness), 2)
            pixels = self._paint()
            red = 2 if sys.byteorder == "little" else 1
            totals.append(sum(pixels[red::4]))
            self.assertEqual(
                _color(self.view._frames[0], 0, self.view._brightness)[0], round(255 * brightness / 100)
            )
            self.assertIs(base, self.view._base)
            for old, new in zip(masks, self.view._masks):
                self.assertIs(old, new)
        self.assertLess(totals[0], totals[1])
        self.assertLess(totals[1], totals[2])
        self.assertFalse(self.edits)

    def test_incremental_lighting_matches_a_fresh_composite(self):
        reference = KeyboardPreview()
        width, height = self.view.get_width(), self.view.get_height()
        for scale in (1, 2):
            data = program()
            self.view.set_program(data, 0)
            self.view._build_layers(width, height, scale)
            self.view._update_lighting()
            for zone, color in ((0, "#ffdc1d"), (1, "#000000"), (2, "#19c3ff"), (0, "#ff0000")):
                with self.subTest(scale=scale, zone=zone, color=color):
                    data["zones"][zone]["color"] = color
                    self.view.set_program(data, 0)
                    self.view._update_lighting()
                    reference.set_program(data, 0)
                    reference._build_layers(width, height, scale)
                    reference._update_lighting()
                    for view in (self.view, reference):
                        view._lit.flush()
                        self.assertEqual(view._lit.get_device_scale(), (scale, scale))
                    self.assertEqual(bytes(self.view._lit.get_data()), bytes(reference._lit.get_data()))

    def test_high_refresh_animation_uses_frame_timestamps(self):
        data = program("morph")
        self.view.set_program(data, 1)
        clock = Mock()
        first = self.view._start
        images = []
        for offset in (0, 6_250, 12_500, 18_750, 25_000, 31_250, 407_500):
            clock.get_frame_time.return_value = first + offset
            self.assertTrue(self.view._tick(self.view, clock))
            self.assertEqual(self.view._last_tick, first + offset)
            self.assertEqual(
                self.view._colors, tuple(_color(frame, offset // 1000, 100) for frame in _frames(data))
            )
            images.append(self._paint())
        self.assertEqual(len(set(images)), len(images))

    def test_texture_preview_reuses_masks_and_updates_each_zone(self):
        from io import BytesIO

        view = self.view
        width, height = view.get_width(), view.get_height()
        bounds = Graphene.Rect().init(0, 0, width, height)
        renderer = self.host.get_renderer()

        def pixels():
            snapshot = Gtk.Snapshot.new()
            # Exercise the same render nodes on the software test display.
            with patch.object(Gsk, "CairoRenderer", type(None)):
                view.do_snapshot(snapshot)
            texture = renderer.render_texture(snapshot.to_node(), bounds)
            raw = texture.save_to_png_bytes().get_data()
            image = cairo.ImageSurface.create_from_png(BytesIO(raw))
            self.assertEqual((image.get_width(), image.get_height()), (width, height))
            return bytes(image.get_data())

        view.set_program(program("wave"), 0)
        view._hover = 3
        with patch.object(view, "has_visible_focus", return_value=True):
            initial = pixels()
        cache = view._textures
        self.assertEqual(len(cache[1]), 4)
        view._hover = None
        images = []
        for elapsed in (0, 250_000, 500_000, 1_000_000):
            view._colors = view._colors_at(view._start + elapsed)
            images.append(pixels())
            self.assertIs(view._textures, cache)
        self.assertEqual(len(set(images)), 4)
        self.assertNotEqual(initial, images[0])
        for zone in range(4):
            x, y, w, h = next(rect for key, rect, z in view._keys if z == zone and key != "Power")
            indices = [4 * (row * width + x) for row in range(y, y + h)]
            self.assertTrue(any(images[0][i : i + w * 4] != images[-1][i : i + w * 4] for i in indices))

    def test_flash_does_not_redraw_until_the_color_changes(self):
        self.view.set_program(program("flash"), 1)
        clock = Mock()
        with patch.object(self.view, "queue_draw") as redraw:
            for offset in (6_250, 12_500, 999_000):
                clock.get_frame_time.return_value = self.view._start + offset
                self.view._tick(self.view, clock)
            redraw.assert_not_called()
            clock.get_frame_time.return_value = self.view._start + 1_000_000
            self.view._tick(self.view, clock)
            redraw.assert_called_once_with()

    def test_only_visible_animation_runs(self):
        settings = self.view.get_settings()
        self.addCleanup(
            settings.set_property, "gtk-enable-animations", settings.props.gtk_enable_animations
        )
        settings.props.gtk_enable_animations = True
        self.assertIsNone(self.view._tick_id)
        self.view.set_program(program("wave"), 1)
        self.assertIsNotNone(self.view._tick_id)
        render(lambda: self.view._last_tick > 0)
        self.assertGreater(self.view._last_tick, 0)
        self.host.set_visible(False)
        self.assertIsNone(self.view._tick_id)
        self.view.set_program(program("pulse"), 2)
        previous = self.view._last_tick
        render()
        self.assertEqual(previous, self.view._last_tick)
        self.host.present()
        render(lambda: self.view._last_tick > previous)
        self.assertIsNotNone(self.view._tick_id)
        self.assertGreater(self.view._last_tick, previous)
        self.view.set_program(program("flash", 0), 0)
        self.assertIsNone(self.view._tick_id)
        self.view.set_program(program("off"), 2)
        self.assertIsNone(self.view._tick_id)
        self.assertFalse(self.edits)

    def test_input_is_detached_and_invalid_edits_are_rejected(self):
        data = program()
        self.view.set_program(data, 1)
        initial = self._paint()
        data["zones"][0]["color"] = "bad"
        with self.assertRaises(ValueError):
            self.view.set_program(data, 0)
        for index in (-1, 4, True):
            with self.assertRaises(ValueError):
                self.view.set_program(program(), index)
        self.assertEqual(self._paint(), initial)
        self.assertEqual(_color(self.view._frames[0], 0, 100), (255, 0, 0))
        self.assertEqual(self.view._selected, 1)
        self.assertFalse(self.edits)


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class FanTests(unittest.TestCase):
    def test_fan_advances_at_frame_rate_and_stops_when_hidden_or_idle(self):
        Adw.init()
        fan = _Fan()
        window = Gtk.Window(child=fan, decorated=False)
        self.addCleanup(window.destroy)
        settings = fan.get_settings()
        self.addCleanup(
            settings.set_property, "gtk-enable-animations", settings.props.gtk_enable_animations
        )
        settings.props.gtk_enable_animations = True
        window.present()
        render(fan.get_mapped)
        self.assertIsNone(fan._tick_id)
        fan.set_speed(3600)
        self.assertIsNotNone(fan._tick_id)

        clock = Mock()
        with patch.object(fan, "queue_draw") as redraw:
            fan.set_speed(3600)
            redraw.assert_not_called()
            for offset in (0, 6_250, 12_500, 100_000):
                clock.get_frame_time.return_value = 1_000_000 + offset
                self.assertTrue(fan._tick(fan, clock))
                self.assertAlmostEqual(fan._angle, 3 * offset / 1e6)
            self.assertEqual(redraw.call_count, 4)

        settings.props.gtk_enable_animations = False
        angle = fan._angle
        self.assertIsNone(fan._tick_id)
        render()
        self.assertEqual(fan._angle, angle)
        settings.props.gtk_enable_animations = True
        self.assertIsNotNone(fan._tick_id)
        window.set_visible(False)
        self.assertIsNone(fan._tick_id)
        window.present()
        render(fan.get_mapped)
        self.assertIsNotNone(fan._tick_id)
        fan.set_speed(0)
        self.assertIsNone(fan._tick_id)

    def test_rotor_texture_is_reused_and_updates_for_theme_and_scale(self):
        from io import BytesIO

        Adw.init()
        fan = _Fan()
        fan.set_speed(3600)
        fan.add_css_class("test-fan-rotor")
        provider = Gtk.CssProvider()
        provider.load_from_string(".test-fan-rotor { color: #e21a35; }")
        display = Gdk.Display.get_default()
        Gtk.StyleContext.add_provider_for_display(
            display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        self.addCleanup(Gtk.StyleContext.remove_provider_for_display, display, provider)
        window = Gtk.Window(child=fan, decorated=False)
        self.addCleanup(window.destroy)
        window.present()
        render(lambda: fan._rotor is not None)

        def rgb(texture):
            data = texture.save_to_png_bytes().get_data()
            surface = cairo.ImageSurface.create_from_png(BytesIO(data))
            width, height = surface.get_width(), surface.get_height()
            offset = height // 2 * surface.get_stride() + width // 2 * 4
            return int.from_bytes(surface.get_data()[offset : offset + 4], sys.byteorder) & 0xFFFFFF

        initial = fan._rotor
        self.assertIsInstance(initial, Gdk.MemoryTexture)
        self.assertGreaterEqual(initial.get_width(), 32 * fan.get_scale_factor())
        self.assertGreater(rgb(initial) >> 16, 0xC0)
        fan.set_speed(4800)
        for angle in (0.05, 0.1, 0.15):
            fan._angle = angle
            fan.do_snapshot(Gtk.Snapshot.new())
            self.assertIs(fan._rotor, initial)

        provider.load_from_string(".test-fan-rotor { color: #16e231; }")
        render(lambda: fan._rotor is not initial)
        recolored = fan._rotor
        self.assertIsNot(recolored, initial)
        self.assertGreater((rgb(recolored) >> 8) & 0xFF, 0xC0)
        with patch.object(fan, "get_scale_factor", return_value=2 * fan.get_scale_factor()):
            fan.do_snapshot(Gtk.Snapshot.new())
        self.assertEqual(fan._rotor.get_width(), 2 * recolored.get_width())
        self.assertEqual(fan._rotor.get_height(), 2 * recolored.get_height())


if __name__ == "__main__":
    unittest.main()
