"""Verify settings page layout with simulated device readings."""

import unittest

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Graphene, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_controls import Controls
from gtk_dell import DellPage, _default_rgb
from gtk_firmware import FirmwarePage
from gtk_modes import Modes
from gtk_prefs import Prefs
from gtk_style import BASE_CSS, Fields, choice_factory


def ignore(*_):
    pass


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class SettingsLayoutTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()
        display = Gdk.Display.get_default()
        provider = Gtk.CssProvider()
        provider.load_from_string(BASE_CSS)
        Gtk.StyleContext.add_provider_for_display(
            display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        cls.addClassCleanup(Gtk.StyleContext.remove_provider_for_display, display, provider)

    def setUp(self):
        style = Adw.StyleManager.get_default()
        self.addCleanup(style.set_color_scheme, style.get_color_scheme())
        settings = dict(
            turbo=True,
            epp="balance_performance",
            epp_value=128,
            ratios=[42] * 8,
            pl1=45,
            pl2=75,
            offsets={"core": -20, "cache": -10},
            ring_min=8,
            ring_max=38,
            dell_profile="balanced",
            dell_fan_cpu=0,
            dell_fan_gpu=0,
            dell_brightness=2,
            dell_timeout=60,
            dell_rgb_available=True,
            dell_rgb_known=True,
            dell_rgb=_default_rgb(),
        )
        controls = Controls()
        controls.load(settings)
        dell = DellPage(on_initialize=ignore)
        dell.load(settings)
        name = "日常使用与外接电源性能方案"
        saved = {name: {"turbo": True, "pl1": 45}}
        modes = Modes(
            {"profiles": saved, "rules": [{"profile": name, "power": "ac", "delay": 3}]},
            saved,
            ignore,
            ignore,
            ignore,
        )
        modes.load(settings)
        modes.set_selection(name, True)
        modes.profile_rows[name].set_expanded(True)
        firmware = FirmwarePage(ignore, ignore, ignore)
        firmware.load(
            {
                "fw_info": {"product": "Dell G15 5511", "bios": "1.29.0", "battery_mode": "Custom"},
                "fw_charge_mode": "Custom",
                "fw_charge_start": 50,
                "fw_charge_stop": 90,
                "fw_options": {"fw_charge_start": [50, 80], "fw_charge_stop": [90, 100]},
            }
        )
        self.pages = {
            "frequency": controls.frequency,
            "power": controls.power,
            "voltage": controls.voltage,
            "dell": dell,
            "cooling": dell.cooling,
            "preferences": Prefs({}, ignore, ignore),
            "profiles": modes.profiles,
            "rules": modes.rules,
            "firmware": firmware,
        }

    def content(self, page):
        self.assertIsInstance(page, Gtk.ScrolledWindow)
        clamp = page.get_child()
        if isinstance(clamp, Gtk.Viewport):
            clamp = clamp.get_child()
        self.assertIsInstance(clamp, Adw.Clamp)
        body = clamp.get_child()
        self.assertIsInstance(body, Gtk.Box)
        return clamp, body

    def test_shared_clamp_margins_and_spacing(self):
        first_clamp, first_body = self.content(self.pages["frequency"])
        for name, page in self.pages.items():
            with self.subTest(page=name):
                clamp, body = self.content(page)
                self.assertEqual(
                    (clamp.get_maximum_size(), clamp.get_tightening_threshold()),
                    (first_clamp.get_maximum_size(), first_clamp.get_tightening_threshold()),
                )
                self.assertEqual(
                    (body.get_margin_start(), body.get_margin_end(), body.get_margin_top()),
                    (first_body.get_margin_start(),) * 3,
                )
                self.assertEqual(body.get_margin_bottom(), first_body.get_margin_bottom())
                self.assertEqual(body.get_spacing(), first_body.get_spacing())

    def test_choice_checkmarks_follow_selection_and_share_right_edge(self):
        selector = Gtk.DropDown.new_from_strings(["短", "带有较多文字的电源方案"])
        selector.set_list_factory(choice_factory())
        win = Gtk.Window(child=selector, default_width=320, decorated=False)
        self.addCleanup(win.destroy)
        win.present()
        self.wait_for_layout()
        popover = next(w for w in selector if isinstance(w, Gtk.Popover))
        popover.popup()
        self.wait_for_layout()

        def descendants(parent):
            for child in parent:
                yield child
                yield from descendants(child)

        checks = [
            w
            for w in descendants(popover)
            if isinstance(w, Gtk.Image) and w.get_icon_name() == "object-select-symbolic"
        ]
        self.assertEqual(len(checks), 2)
        for index in (0, 1):
            selector.set_selected(index)
            self.wait_for_layout()
            self.assertEqual([w.get_visible() for w in checks], [index == 0, index == 1])
            self.assertTrue(checks[index].get_mapped())
            self.assertGreater(checks[index].get_width(), 0)
            ok, bounds = checks[index].compute_bounds(popover)
            self.assertTrue(ok)
            if not index:
                x = bounds.get_x()
            else:
                self.assertAlmostEqual(bounds.get_x(), x, delta=1)
        popover.popdown()

    def test_readings_hide_caret_but_preserve_selection_and_entry_caret(self):
        settings = Gtk.Settings.get_default()
        self.addCleanup(settings.set_property, "gtk-cursor-blink", settings.props.gtk_cursor_blink)
        settings.props.gtk_cursor_blink = False
        fields = Fields("Fans")
        fields.set_values([("GPU", "2260 RPM")])
        value = fields.rows[0][2]
        entry = Gtk.Entry(text="2260 RPM")
        body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        body.append(fields)
        body.append(entry)
        win = Adw.Window(content=body, default_width=440, default_height=220)
        self.addCleanup(win.destroy)
        win.present()
        self.wait_for_layout()

        self.assertTrue(value.get_selectable())
        for _ in range(2):
            value.set_cursor_from_name("text")
            self.assertEqual(value.get_cursor().get_name(), "default")
        self.assertEqual(entry.get_first_child().get_cursor().get_name(), "text")

        def pixels(widget, start, end):
            widget.select_region(start, end)
            self.wait_for_layout()
            width, height = widget.get_width(), widget.get_height()
            frame = Gtk.Snapshot.new()
            Gtk.WidgetPaintable.new(widget).snapshot(frame, width, height)
            bounds = Graphene.Rect().init(0, 0, width, height)
            texture = win.get_renderer().render_texture(frame.to_node(), bounds)
            return texture.save_to_png_bytes().get_data()

        value.grab_focus()
        plain = pixels(value, 0, 0)
        self.assertEqual(plain, pixels(value, 4, 4))
        self.assertNotEqual(plain, pixels(value, 0, 4))
        self.assertEqual(tuple(value.get_selection_bounds()), (True, 0, 4))
        entry.grab_focus()
        self.assertNotEqual(pixels(entry, 0, 0), pixels(entry, 4, 4))

    def test_charging_popup_keeps_width_and_position_across_selections(self):
        page = self.pages["firmware"]
        modes = ["Adaptive", "Standard", "Express", "PrimAcUse", "Custom"]
        page.load({"fw_charge_mode": modes[0], "fw_options": {"fw_charge_mode": modes}})
        selector = page.controls["fw_charge_mode"]
        win = Adw.Window(content=page, default_width=700, default_height=600)
        self.addCleanup(win.destroy)
        win.present()
        self.wait_for_layout()
        adj = page.get_vadjustment()
        adj.set_value(adj.get_upper() - adj.get_page_size())
        self.wait_for_layout()

        def descendants(parent):
            for child in parent:
                yield child
                yield from descendants(child)

        menu = next(w for w in descendants(selector) if isinstance(w, Gtk.Popover))
        bounds = set()
        for index in (0, 3, 2, 4, 1, 0):
            selector.set_selected(index)
            self.wait_for_layout()
            menu.popup()
            self.wait_for_layout()
            self.assertTrue(menu.get_mapped())
            surface = menu.get_surface()
            bounds.add((surface.get_width(), surface.get_position_x()))
            menu.popdown()
            self.wait_for_layout()
        self.assertEqual(len(bounds), 1)

    @staticmethod
    def wait_for_layout():
        loop = GLib.MainLoop()
        GLib.timeout_add(100, loop.quit)
        loop.run()

    def test_pages_align_and_fit_at_both_widths(self):
        for width in (610, 1150):
            reference = None
            for name, page in self.pages.items():
                with self.subTest(width=width, page=name):
                    edges = self.rendered_edges(page, width)
                    if reference is None:
                        reference = edges
                    for edge, value, expected in zip(("left", "right", "top"), edges, reference):
                        self.assertAlmostEqual(value, expected, delta=1, msg=f"{edge} edge")

    def rendered_edges(self, page, width):
        window = Gtk.Window(child=page, default_width=width, default_height=680, decorated=False)
        try:
            window.present()
            self.wait_for_layout()

            self.assertTrue(page.get_mapped())
            self.assertEqual(page.get_width(), width)
            horizontal = page.get_hadjustment()
            self.assertGreater(horizontal.get_page_size(), 0)
            self.assertLessEqual(
                horizontal.get_upper() - horizontal.get_lower(), horizontal.get_page_size()
            )

            _, body = self.content(page)
            measured, bounds = body.compute_bounds(page)
            self.assertTrue(measured)
            self.assertGreater(bounds.get_width(), 0)
            left = bounds.get_x()
            right = page.get_width() - left - bounds.get_width()
            self.assertGreaterEqual(left, 0)
            self.assertGreaterEqual(right, 0)
            self.assertAlmostEqual(left, right, delta=1)
            return left, right, bounds.get_y()
        finally:
            window.destroy()
