"""Exercise the keyboard renderer and simulated Dell controls."""

import unittest

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import dell
import profiles
from gtk_dell import DellPage, KeyboardPreview, _color, _default_rgb, _frames, _layout
from i18n import tr

SETTINGS = dict(
    dell_profile="balanced",
    dell_thermal="balanced",
    dell_linked=True,
    dell_fan_cpu=88,
    dell_fan_gpu=65,
    dell_fan_cpu_rpm=3210,
    dell_fan_gpu_rpm=2220,
    dell_temp_cpu=65.5,
    dell_temp_gpu=55,
    dell_brightness=2,
    dell_timeout=60,
    dell_trigger_keyboard=True,
    dell_trigger_touchpad=False,
    dell_rgb_available=True,
    dell_rgb_known=True,
    dell_rgb=_default_rgb(),
)
SETTINGS["dell_rgb"]["zones"][0]["effect"] = "morph"
SETTINGS["dell_rgb"]["zones"][3]["effect"] = "spectrum"


class LightingTests(unittest.TestCase):
    def test_effects(self):
        rgb = _default_rgb()
        for zone, color in zip(rgb["zones"], ("#ff0000", "#00ff00", "#0000ff", "#ff00ff")):
            zone.update(color=color, color2="#0000ff", duration=1000)
        for effect, times in {
            "static": {750: "ff0000"},
            "off": {0: "000000"},
            "flash": {999: "ff0000", 1000: "000000", 2000: "ff0000"},
            "pulse": {0: "ff0000", 500: "000000", 1000: "ff0000"},
            "morph": {500: "800080", 1000: "0000ff", 2000: "ff0000"},
            "spectrum": {0: "ff1840", 1000: "ff9d00", 6000: "ff1840"},
            "wave": {1000: "ff00ff", 4000: "ff0000"},
        }.items():
            rgb["zones"][0]["effect"] = effect
            for elapsed, expected in times.items():
                self.assertEqual(bytes(_color(next(_frames(rgb)), elapsed, 100)).hex(), expected)
        for zone in rgb["zones"]:
            zone.update(effect="wave", color="#ffffff", duration=250)
        for i in range(4):
            self.assertEqual(
                [max(_color(f, 250 * i, 40)) for f in _frames(rgb)],
                [102 if i == j else 0 for j in range(4)],
            )

    def test_geometry(self):
        for width in (550, 760, 950):
            keys = list(_layout(width, 190))
            self.assertGreaterEqual(len(keys), 98)
            for i, (name, (x, y, w, h), _) in enumerate(keys):
                self.assertTrue(0 < x < x + w < width and 0 < y < y + h < 190, name)
                for _, (a, b, c, d), _ in keys[:i]:
                    self.assertTrue(x + w <= a or a + c <= x or y + h <= b or b + d <= y, name)


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(100, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class DellTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.calls = []
        self.edits = []
        self.page = DellPage(self.calls.append)
        self.page.connect("field-edited", lambda _, key: self.edits.append(key))
        self.page.load(SETTINGS)

    def present(self):
        win = Adw.Window(default_width=610, default_height=500, content=self.page)
        self.addCleanup(win.destroy)
        win.present()
        render()
        return win

    def test_modes(self):
        p = self.page
        self.assertEqual(set(p.controls) | {"dell_rgb", "dell_thermal"}, set(profiles.DELL_FIELDS))
        self.assertNotIn("dell_thermal", p.controls)
        self.assertIsInstance(p.g_mode, Adw.SwitchRow)
        self.assertIs(p.g_mode, p.controls["dell_profile"])
        self.assertEqual(p.g_mode.get_title(), tr("G 模式", "G mode"))
        self.assertFalse(p.g_mode.get_active())
        self.assertFalse(p.changes())
        self.assertFalse(self.edits)
        captured = []
        p.connect("field-edited", lambda page, key: captured.append((key, page.changes())))
        p.controls["dell_fan_cpu"].set_value(187)
        p.g_mode.set_active(True)
        enabled = dict(dell_profile="performance", dell_fan_cpu=100, dell_fan_gpu=100)
        self.assertEqual(captured[-1], ("dell_profile", enabled))
        self.assertEqual(self.edits, ["dell_fan_cpu", "dell_profile"])
        p.controls["dell_fan_gpu"].set_value(255)
        self.assertEqual(captured[-1], ("dell_fan_gpu", enabled | {"dell_fan_gpu": 255}))
        p.g_mode.set_active(False)
        self.assertEqual(captured[-1], ("dell_profile", {"dell_fan_cpu": 187}))
        self.assertEqual(p.controls["dell_fan_gpu"].get_value_as_int(), SETTINGS["dell_fan_gpu"])

    def test_legacy_modes_remain_until_edited(self):
        p = self.page
        for profile in ("cool", "quiet", "balanced-performance", "custom"):
            with self.subTest(profile=profile):
                p.load(SETTINGS | {"dell_profile": profile})
                self.assertFalse(p.g_mode.get_active())
                self.assertFalse(p.changes())
                p.controls["dell_fan_cpu"].set_value(20)
                self.assertEqual(p.changes(), {"dell_fan_cpu": 20})
                p.g_mode.set_active(True)
                p.g_mode.set_active(False)
                self.assertEqual(
                    p.changes(), dict(dell_profile="balanced", dell_fan_cpu=20, dell_fan_gpu=65)
                )

    def test_load_g_mode_and_turn_it_off(self):
        p = self.page
        p.g_mode.set_active(True)
        self.edits.clear()
        p.load(SETTINGS | {"dell_profile": "quiet"})
        self.assertFalse(p.g_mode.get_active())
        self.assertFalse(p.changes())
        p.load(SETTINGS | dict(dell_profile="performance", dell_thermal="performance"))
        self.assertTrue(p.g_mode.get_active())
        self.assertEqual(p.controls["dell_fan_cpu"].get_value_as_int(), 88)
        self.assertEqual(p.controls["dell_fan_gpu"].get_value_as_int(), 65)
        self.assertFalse(p.changes())
        self.assertFalse(self.edits)
        p.g_mode.set_active(False)
        self.assertEqual(p.changes(), dict(dell_profile="balanced", dell_fan_cpu=0, dell_fan_gpu=0))

    def test_switch_respects_unavailable_and_locked_settings(self):
        p = self.page
        for settings in (
            {},
            SETTINGS | {"dell_locked": ["dell_profile"]},
            SETTINGS | {"dell_locked": ["dell_thermal"]},
            SETTINGS | {"dell_profile_choices": ["balanced", "quiet"]},
        ):
            p.load(settings)
            self.assertFalse(p.g_mode.get_sensitive())
            self.assertFalse(p.changes())
        self.assertFalse(self.edits)
        p.load(SETTINGS | {"dell_locked": ["dell_fan_cpu"]})
        p.g_mode.set_active(True)
        self.assertEqual(p.changes(), dict(dell_profile="performance", dell_fan_gpu=100))
        self.assertEqual(p.controls["dell_fan_cpu"].get_value_as_int(), 88)

    def test_split_pages_and_combined_profile(self):
        p = self.page
        self.assertIsInstance(p.cooling, Gtk.ScrolledWindow)
        self.assertTrue(p.g_mode.is_ancestor(p.cooling))
        self.assertFalse(p.g_mode.is_ancestor(p))
        self.assertTrue(p.preview.is_ancestor(p))
        self.assertTrue(p.brightness.is_ancestor(p))
        for page in (p, p.cooling):
            self.assertEqual(page.get_policy()[0], Gtk.PolicyType.NEVER)
            self.assertLessEqual(page.measure(Gtk.Orientation.HORIZONTAL, -1).minimum, 610)
        editor = DellPage()
        editor.load(SETTINGS)
        self.assertIsNone(editor.cooling)
        self.assertTrue(editor.g_mode.is_ancestor(editor))
        self.assertTrue(editor.preview.is_ancestor(editor))
        self.assertFalse(editor.initialize.get_visible())
        self.assertFalse(editor.resend.get_visible())
        for page in (p, editor):
            page.controls["dell_fan_cpu"].set_value(132)
            page.zone_buttons[1].emit("clicked")
            page.effect.select("flash")
            page.duration.set_value(725)
            page.brightness.select(1)
            changes = page.changes()
            self.assertEqual(set(changes), {"dell_brightness", "dell_fan_cpu", "dell_rgb"})
            self.assertEqual(changes["dell_rgb"]["zones"][1]["duration"], 725)
        self.assertEqual(editor.changes(), p.changes())

    def test_cooling_layout(self):
        editor = DellPage()
        editor.load(SETTINGS)
        for page, cooling in ((self.page, self.page.cooling), (editor, editor)):
            page.g_mode.set_active(True)
            with self.subTest(editor=page is editor):
                win = Gtk.Window(child=cooling, default_width=610, default_height=500, decorated=False)
                try:
                    win.present()
                    render()
                    self.assertEqual(cooling.get_width(), 610)
                    scroll = cooling.get_hadjustment()
                    self.assertLessEqual(
                        scroll.get_upper() - scroll.get_lower(), scroll.get_page_size()
                    )
                    self.assertTrue(page.g_mode.get_mapped())
                    for control in (page.g_mode, page.auto, page.maximum):
                        measured, bounds = control.compute_bounds(cooling)
                        self.assertTrue(measured)
                        self.assertGreaterEqual(bounds.get_x(), 0)
                        self.assertLessEqual(bounds.get_x() + bounds.get_width(), cooling.get_width())
                finally:
                    win.destroy()

    def test_zero_boost_keeps_g_mode_and_measured_speed(self):
        p = self.page
        base = SETTINGS | dict(dell_fan_cpu=0, dell_fan_gpu=100)
        p.load(base)
        p.g_mode.set_active(True)
        self.assertEqual(
            p.changes(), dict(dell_fan_cpu=100, dell_fan_gpu=100, dell_profile="performance")
        )
        p.controls["dell_fan_cpu"].set_value(0)
        self.assertEqual(
            p.changes(), dict(dell_fan_cpu=0, dell_fan_gpu=100, dell_profile="performance")
        )
        p.auto.emit("clicked")
        self.assertEqual(p.changes(), dict(dell_fan_cpu=0, dell_fan_gpu=0, dell_profile="performance"))
        p.load(base | p.changes() | {"dell_thermal": "performance"})
        cpu = p._fans["dell_fan_cpu"][1]
        gpu = p._fans["dell_fan_gpu"][1]
        self.assertIn("3210 RPM", cpu.get_subtitle())
        self.assertIn("2220 RPM", gpu.get_subtitle())
        p.update_sensors(
            {}, {"fans": [{"name": "CPU Fan", "rpm": 4000}, {"name": "GPU Fan", "rpm": 0}]}
        )
        self.assertTrue(cpu.get_subtitle().startswith("4000 RPM"))
        self.assertTrue(gpu.get_subtitle().startswith("0 RPM"))
        p.update_sensors({}, {})
        self.assertIn("— RPM", cpu.get_subtitle())
        self.assertIn("— RPM", gpu.get_subtitle())
        self.assertTrue(p.g_mode.get_active())
        self.assertFalse(p.changes())

    def test_fans_and_backlight(self):
        p = self.page
        self.assertEqual(p.maximum.get_label(), tr("全速", "Full speed"))
        p.maximum.emit("clicked")
        p.update_sensors({"cpu_temp": 70.1}, {"fans": [{"name": "CPU Fan", "rpm": 3700}]})
        self.assertIn("3700 RPM", p._fans["dell_fan_cpu"][1].get_subtitle())
        self.assertEqual(p.changes(), dict(dell_fan_cpu=100, dell_fan_gpu=100))
        self.assertFalse(p.g_mode.get_active())
        p.auto.emit("clicked")
        p.brightness.select(1)
        p.timeout.select(300)
        p.controls["dell_trigger_touchpad"].set_active(True)
        self.assertEqual(
            p.changes(),
            dict(
                dell_fan_cpu=0,
                dell_fan_gpu=0,
                dell_brightness=1,
                dell_timeout=300,
                dell_trigger_touchpad=True,
            ),
        )
        p.load(dict(dell_fan_cpu=12, dell_brightness=1, dell_brightness_max=1))
        self.assertNotIn(2, p.brightness.values)
        p.maximum.emit("clicked")
        self.assertEqual(p.changes(), dict(dell_fan_cpu=100))

    def test_editor(self):
        p = self.page
        p.zone_buttons[2].emit("clicked")
        self.assertFalse(self.edits)
        self.assertFalse(p.duration.get_sensitive())
        p.effect.select("morph")
        self.assertTrue(p.secondary.get_visible())
        p.duration.set_value(555)
        p.intensity.set_value(40)
        p.copy_zone.emit("clicked")
        rgb = p.changes()["dell_rgb"]
        self.assertEqual(rgb["brightness"], 40)
        self.assertTrue(all(z["duration"] == 555 for z in rgb["zones"]))
        rgb["zones"][0]["duration"] = 999
        self.assertEqual(p.changes()["dell_rgb"]["zones"][0]["duration"], 555)
        p._preset("月白")
        self.assertEqual(set(self.edits), {"dell_rgb"})
        self.assertEqual(p.effect.value, "morph")
        self.assertTrue(all(z["color"] == "#E6F3FF" for z in p.changes()["dell_rgb"]["zones"]))
        self.assertEqual(SETTINGS["dell_rgb"]["brightness"], 100)
        dell.validate(p.changes())

    def test_palette_and_zone_changes(self):
        p = self.page
        p.effect.select("wave")
        p._preset("冰川")
        p.duration.set_text("835")
        p.duration.update()
        p.zone_buttons[3].emit("clicked")
        self.assertEqual(p.effect.value, "static")
        p.effect.select("flash")
        p._preset("余晖")
        rgb = p.changes()["dell_rgb"]
        self.assertEqual(rgb["zones"][0]["effect"], "wave")
        self.assertEqual(rgb["zones"][0]["duration"], 835)
        self.assertEqual(rgb["zones"][3]["effect"], "flash")
        self.assertEqual(p.preview._frames, tuple(_frames(rgb)))

    def test_backlight_shortcut(self):
        p = self.page
        self.assertFalse(p.backlight_notice.get_visible())
        for top in (1, 2):
            with self.subTest(top=top):
                p.load(SETTINGS | dict(dell_brightness=0, dell_brightness_max=top))
                self.assertTrue(p.backlight_notice.get_visible())
                self.assertIn(tr("背光已关闭", "Backlight off"), p.backlight_row.get_title())
                self.assertTrue(p.enable_backlight.get_visible())
                p.enable_backlight.emit("clicked")
                self.assertEqual(p.changes(), {"dell_brightness": top})
                self.assertEqual(self.edits[-1], "dell_brightness")
                self.assertIn(tr("应用", "Apply"), p.backlight_row.get_subtitle())
                self.assertFalse(p.enable_backlight.get_visible())
                self.assertFalse(p.resend.get_sensitive())
                self.assertFalse(self.calls)
                p.load(SETTINGS | dict(dell_brightness=top, dell_brightness_max=top))
                self.assertFalse(p.backlight_notice.get_visible())
                self.assertTrue(p.resend.get_sensitive())
        p.load(SETTINGS | dict(dell_brightness=0, dell_locked=["dell_brightness"]))
        self.assertFalse(p.enable_backlight.get_visible())
        p.enable_backlight.emit("clicked")
        self.assertFalse(p.changes())
        p.load(SETTINGS | dict(dell_brightness=0, dell_brightness_max=0))
        self.assertFalse(p.enable_backlight.get_visible())
        editor = DellPage()
        editor.load(SETTINGS | dict(dell_brightness=0))
        editor.enable_backlight.emit("clicked")
        self.assertEqual(editor.changes(), {"dell_brightness": 2})
        self.assertIn(tr("方案", "profile"), editor.backlight_row.get_subtitle())

    def test_resend_only_recorded_program(self):
        p = self.page
        self.assertTrue(p.resend.get_visible())
        self.assertFalse(p.initialize.get_visible())
        p.zone_buttons[2].emit("clicked")
        p.resend.emit("clicked")
        self.assertEqual(self.calls, [SETTINGS["dell_rgb"]])
        self.calls[0]["zones"][0]["color"] = "#112233"
        self.assertFalse(p.changes())
        p.intensity.set_value(15)
        self.assertFalse(p.resend.get_sensitive())
        p.resend.emit("clicked")
        self.assertEqual(len(self.calls), 1)
        self.assertEqual(p.changes()["dell_rgb"]["brightness"], 15)
        p.intensity.set_value(100)
        self.assertTrue(p.resend.get_sensitive())
        p.resend.emit("clicked")
        self.assertEqual(self.calls[1], SETTINGS["dell_rgb"])
        p.load(dict(dell_rgb_available=True))
        self.assertFalse(p.resend.get_visible())
        p.resend.emit("clicked")
        self.assertEqual(len(self.calls), 2)

    def test_initial_draft_survives_backlight_application(self):
        p = self.page
        data = dict(dell_rgb_available=True, dell_brightness=0)
        p.load(data)
        win = self.present()
        p.zone_buttons[3].emit("clicked")
        p.effect.select("pulse")
        p.intensity.set_value(45)
        self.assertTrue(p.initialize.get_sensitive())
        p.initialize.emit("clicked")
        render()
        dialog = win.get_visible_dialog()
        self.assertIn(tr("背光已关闭", "Turn on the backlight"), dialog.get_body())
        dialog.force_close()
        render()
        p.enable_backlight.emit("clicked")
        self.assertEqual(p.changes(), {"dell_brightness": 2})
        self.assertFalse(p.initialize.get_sensitive())
        p.initialize.emit("clicked")
        self.assertIsNone(win.get_visible_dialog())
        p.load(data | p.changes())
        self.assertTrue(p.initialize.get_sensitive())
        self.assertEqual(p._zone, 3)
        self.assertEqual(p.effect.value, "pulse")
        p.initialize.emit("clicked")
        render()
        dialog = win.get_visible_dialog()
        self.assertFalse(self.calls)
        dialog.emit("response", "apply")
        dialog.force_close()
        self.assertEqual(len(self.calls), 1)
        self.assertEqual(self.calls[0]["brightness"], 45)
        self.assertEqual(self.calls[0]["zones"][3]["effect"], "pulse")
        self.assertFalse(p.changes())
        p.load(SETTINGS | dict(dell_rgb=self.calls[0]))
        self.assertTrue(p.resend.get_visible())
        self.assertFalse(p.initialize.get_visible())
        self.assertFalse(p.changes())

    def test_initial_confirmation_expires_after_reload(self):
        p = self.page
        p.load(dict(dell_rgb_available=True))
        win = self.present()
        p.initialize.emit("clicked")
        render()
        dialog = win.get_visible_dialog()
        p.load(SETTINGS)
        dialog.emit("response", "apply")
        dialog.force_close()
        self.assertFalse(self.calls)
        self.assertFalse(p.changes())
        self.assertTrue(p.resend.get_sensitive())

    def test_initial_confirmation_and_profiles(self):
        data = dict(dell_rgb_available=True)
        editor = DellPage()
        editor.load(data)
        self.assertFalse(editor.initialize.get_sensitive())
        self.assertFalse(editor.editor.get_visible())
        editor.load(SETTINGS)
        self.assertTrue(editor.editor.get_visible())
        p = self.page
        p.load(data)
        p.intensity.set_value(35)
        self.assertFalse(p.changes())
        win = self.present()
        for response in ("cancel", "apply"):
            p.initialize.emit("clicked")
            render()
            dialog = win.get_visible_dialog()
            self.assertIsInstance(dialog, Adw.AlertDialog)
            self.assertEqual(dialog.get_default_response(), "cancel")
            self.assertFalse(self.calls)
            dialog.emit("response", response)
            dialog.force_close()
            render()
        self.assertEqual(len(self.calls), 1)
        self.assertEqual(self.calls[0]["brightness"], 35)
        self.assertFalse(p.changes())

    def test_preview(self):
        p = self.page
        win = self.present()
        self.assertLessEqual(p.get_hadjustment().get_upper(), 610)
        view = p.preview
        self.assertIsInstance(view, KeyboardPreview)
        for i, key in enumerate(("W", "Space", "Enter", "+")):
            x, y, w, h = next(rect for name, rect, _ in view._keys if name == key)
            view._press(None, 1, x + w / 2, y + h / 2)
            view._release(None, 1, x + w / 2, y + h / 2)
            self.assertEqual(p._zone, i)
        view._key(None, Gdk.KEY_Right, 0, 0)
        self.assertEqual(p._zone, 0)
        view._press(None, 1, x + w / 2, y + h / 2)
        view._release(None, 1, 1, 1)
        self.assertEqual(p._zone, 0)
        self.assertFalse(self.edits)
        with self.assertRaises(ValueError):
            view.set_program(_default_rgb(), True)
        with self.assertRaises(ValueError):
            view.set_program({}, 0)
        settings = Gtk.Settings.get_default()
        original = settings.props.gtk_enable_animations
        self.addCleanup(settings.set_property, "gtk-enable-animations", original)
        settings.props.gtk_enable_animations = True
        render()
        self.assertIsNotNone(view._tick_id)
        self.assertGreater(view._last_tick, 0)
        mask = view._masks[0]
        settings.props.gtk_enable_animations = False
        self.assertIsNone(view._tick_id)
        settings.props.gtk_enable_animations = True
        p.intensity.set_value(0)
        self.assertIsNone(view._tick_id)
        self.assertIs(view._masks[0], mask)
        p.intensity.set_value(100)
        win.set_visible(False)
        self.assertIsNone(view._tick_id)
