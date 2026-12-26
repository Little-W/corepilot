"""Offscreen dashboard tests using only simulated telemetry."""

import unittest
from copy import deepcopy
from unittest.mock import Mock

try:
    import cairo
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_stats import SERIES, Dashboard


def sample(t=0):
    return dict(
        time="12:00:00",
        monotonic=t,
        cores=[dict(id=i, mhz=3200, temp=55, load=12) for i in range(8)],
        limits=[],
        limits_available=True,
        load=20,
        mhz=3300,
        temp=64,
        watts=25,
        fan=1100,
        battery=78,
    )


def devices():
    return dict(
        fans=[
            dict(name="GPU Fan", source="alienware_wmi", rpm=3525, max_rpm=None),
            dict(name="CPU Fan", source="dell_smm", rpm=300),
            dict(name="CPU Fan", source="alienware_wmi", rpm=2200, max_rpm=4400),
        ],
        gpus=[
            dict(vendor="Intel", state="active", load=99, temp=65),
            dict(
                vendor="NVIDIA",
                state="active",
                load=24,
                temp=52,
                watts=19.7,
                memory_used=768,
                memory_total=6144,
                memory_load=4,
                fan_pct=11,
            ),
        ],
    )


class EnrichTests(unittest.TestCase):
    def test_discrete_gpu_and_named_fans(self):
        r = sample()
        info = devices()
        original = deepcopy(info)
        result = Dashboard.enrich(r, info, {"dell_fan_gpu_max": 4700})
        self.assertIs(result, r)
        self.assertEqual(info, original)
        self.assertEqual({k: r[k] for k in sample()}, sample())
        self.assertEqual([r[k] for k in Dashboard.GROUPS["散热"]], [64, 50, 52, 75])
        self.assertEqual([r[k] for k in Dashboard.GROUPS["系统"]], [24, 19.7, 12.5, 78])

    def test_missing_max_speed_and_stopped_fan(self):
        r = Dashboard.enrich(sample(), None, None)
        self.assertIsNone(r["cpu_fan_pct"])
        self.assertIsNone(r["gpu_fan_pct"])
        info = devices()
        info["fans"] = []
        Dashboard.enrich(r, info, {"dell_fan_cpu_max": 4400})
        self.assertEqual(r["cpu_fan_pct"], 25)
        self.assertEqual(r["gpu_fan_pct"], 11)
        info["fans"] = [dict(name="GPU Fan", rpm=0, max_rpm=4700)]
        Dashboard.enrich(r, info, {"dell_fan_cpu_max": 900})
        self.assertEqual(r["cpu_fan_pct"], 100)
        self.assertEqual(r["gpu_fan_pct"], 0)

    def test_sleeping_gpu_does_not_switch_to_intel(self):
        info = devices()
        r = Dashboard.enrich(sample(), info, {})
        info["gpus"][1]["state"] = "suspended"
        Dashboard.enrich(r, info, {"dell_fan_gpu_max": 4700, "dell_temp_gpu": 55})
        for key in ("gpu_temp", "gpu_load", "gpu_watts", "vram_pct"):
            self.assertIsNone(r[key])
        self.assertEqual(r["gpu_fan_pct"], 75)

    def test_invalid_readings_and_zero_utilization(self):
        gpu = dict(temp=float("nan"), watts=-1, load=0, memory_used=0, memory_total=0, fan_pct=101)
        r = Dashboard.enrich(sample(), {"gpus": [gpu]}, {"dell_fan_cpu_max": 0})
        self.assertEqual(r["gpu_load"], 0)
        for key in ("gpu_temp", "gpu_watts", "vram_pct", "cpu_fan_pct", "gpu_fan_pct"):
            self.assertIsNone(r[key])


def render(milliseconds=100):
    loop = GLib.MainLoop()
    GLib.timeout_add(milliseconds, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class DashboardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.details = Mock()
        self.d = Dashboard(lambda: self.d.reset(), self.details)
        self.d.feed(Dashboard.enrich(sample(), devices(), {"dell_fan_gpu_max": 4700}))

    def present(self, width=700, height=700):
        self.window = Gtk.Window(
            child=self.d, default_width=width, default_height=height, decorated=False
        )
        self.addCleanup(self.window.destroy)
        self.window.present()
        render()

    def visible_keys(self):
        by_title = {series[0]: key for key, series in SERIES.items()}
        return tuple(by_title[dial.title.get_label()] for dial in self.d.dials if dial.get_mapped())

    def test_gpu_selection_uses_the_selected_device_and_separate_history(self):
        d = self.d
        info = devices()
        info["gpus"][0].update(pci="0000:00:02.0", name="Intel UHD", active_pct=32, mhz=600)
        info["gpus"][1].update(pci="0000:01:00.0", name="NVIDIA RTX")
        d.set_devices(info, {"dell_fan_gpu_max": 4700})
        d.feed(d.enrich(sample(1), info, {"dell_fan_gpu_max": 4700}, d.gpu_id))
        self.assertEqual(d.gpu_id, "0000:01:00.0")
        self.assertFalse(d.gpu_bar.get_visible())
        d.switch(1)
        self.assertFalse(d.gpu_bar.get_visible())
        d.switch(2)
        self.assertTrue(d.gpu_bar.get_visible())
        self.assertTrue(d.gpu_selector.get_visible())
        self.assertEqual(d.history[-1]["gpu_load"], 24)
        d.gpu_choice.set_selected(0)
        self.assertEqual(d.gpu_id, "0000:00:02.0")
        self.assertEqual(d.history[-1]["gpu_load"], 99)
        self.assertIsNone(d.history[-1]["gpu_fan_pct"])
        self.assertIn("活跃时间 32.0%", d.gpu_status.get_label())
        self.assertIn("600 MHz", d.gpu_status.get_label())
        self.assertIsNone(d.history[0]["gpu_load"])
        self.assertEqual(d.history[0]["mhz"], 3300)
        self.assertEqual(d.peaks["gpu_load"], 99)
        info["gpus"][0]["load"] = None
        d.set_devices(info, {})
        d.feed(d.enrich(sample(1.5), info, {}, d.gpu_id))
        d.refresh()
        self.assertEqual(d.history[-1]["gpu_load"], 32)
        self.assertEqual(d.dials[0].title.get_label(), "GPU 活跃时间")
        self.assertEqual(
            d.metric.get_model().get_string(tuple(SERIES).index("gpu_load")), "GPU 活跃时间"
        )
        self.assertIn("RC6", d.dials[0].get_tooltip_text())
        info["gpus"][0]["state"] = "suspended"
        d.set_devices(info, {})
        d.feed(d.enrich(sample(2), info, {}, d.gpu_id))
        self.assertIsNone(d.history[-1]["gpu_load"])
        self.assertIn("显卡已休眠", d.gpu_status.get_label())
        self.assertIsNone(d.history[-1]["gpu_fan_pct"])
        d.switch(0)
        self.assertFalse(d.gpu_bar.get_visible())

    def test_gpu_selection_fits_narrow_window(self):
        info = devices()
        info["gpus"][0].update(pci="0000:00:02.0", name="Intel UHD Graphics Long Model Name")
        info["gpus"][1].update(pci="0000:01:00.0", name="NVIDIA GeForce RTX 3060 Laptop GPU", mhz=1200)
        self.d.set_devices(info, {})
        self.d.feed(self.d.enrich(sample(), info, {}, self.d.gpu_id))
        self.d.switch(2)
        self.present(width=610, height=700)
        self.assertTrue(self.d.gpu_bar.get_visible())
        self.assertEqual(self.window.get_width(), 610)
        self.assertLessEqual(
            self.d.get_hadjustment().get_upper(), self.d.get_hadjustment().get_page_size() + 1
        )

    def assert_reading(self, key):
        d = self.d
        title, unit, _, scale, precision = SERIES[key]
        self.assertEqual(d._selected[d.group], key)
        self.assertEqual(d.metric.get_selected_item().get_string(), title)
        chosen = [dial for dial in d.dials if dial.has_css_class("chosen")]
        self.assertEqual(len(chosen), 1)
        self.assertEqual(chosen[0].title.get_label(), title)
        self.assertEqual(chosen[0].unit.get_label(), unit)
        value = d.history[-1].get(key)
        self.assertEqual(
            chosen[0].reading.get_label(), "—" if value is None else f"{value / scale:.{precision}f}"
        )

    def paint_chart(self):
        d = self.d
        width, height = d.chart.get_width(), d.chart.get_height()
        self.assertGreater(min(width, height), 0)
        surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, width, height)
        d.draw(d.chart, cairo.Context(surface), width, height)
        surface.flush()
        pixels = bytes(surface.get_data())
        self.assertTrue(any(pixels))
        return pixels

    def test_trend_starts_at_first_sample(self):
        d = self.d
        d.history.clear()
        for t in (0, 30):
            d.feed(dict(sample(t), mhz=4000))
        surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, 400, 160)
        d.draw(d.chart, cairo.Context(surface), 400, 160)
        surface.flush()
        pixels = bytes(surface.get_data())
        # At 4 GHz the line stays near the top and the fill fades below it.
        for x in range(238, 375):
            y = int(30 + (x - 199) * 0.62)
            self.assertLess(pixels[y * surface.get_stride() + 4 * x + 3], 200)

    def test_hover_draws_only_the_cursor(self):
        d = self.d
        chart = Mock(wraps=d.draw)
        cursor = Mock(wraps=d.draw_cursor)
        d.chart.set_draw_func(chart)
        d.cursor.set_draw_func(cursor)
        self.present()
        render(350)
        self.assertTrue(chart.called)
        self.assertEqual(d.cursor.get_width(), d.chart.get_width())
        self.assertEqual(d.cursor.get_height(), d.chart.get_height())
        self.assertIs(d.chart.get_parent().pick(20, 20, Gtk.PickFlags.DEFAULT), d.chart)
        chart.reset_mock()
        cursor.reset_mock()

        d.hover(d.chart.get_width() - 3)
        render()
        self.assertIn("3.30 GHz", d.legend.get_label())
        cursor.assert_called_once()
        chart.assert_not_called()

        d.hover(None)
        render()
        self.assertEqual(d.legend.get_label(), "")
        self.assertEqual(cursor.call_count, 2)
        chart.assert_not_called()

    def test_dial_continues_towards_same_target_and_restarts_from_current_value(self):
        self.present()
        d = self.d
        dial = d.dials[0]
        settings = dial.get_settings()
        animations = settings.get_property("gtk-enable-animations")
        self.addCleanup(settings.set_property, "gtk-enable-animations", animations)
        settings.set_property("gtk-enable-animations", True)
        render(350)
        self.assertAlmostEqual(dial.fraction, 0.66)

        d.feed(dict(sample(1), mhz=4200))
        render()
        fraction = dial.fraction
        self.assertLess(0.66, fraction)
        self.assertLess(fraction, 0.84)
        d.feed(dict(sample(2), mhz=4200))
        self.assertAlmostEqual(dial.anim.get_value_from(), 0.66)
        self.assertEqual(dial.fraction, fraction)

        d.feed(dict(sample(3), mhz=2000))
        self.assertAlmostEqual(dial.anim.get_value_from(), fraction)
        self.assertAlmostEqual(dial.fraction, fraction)
        render(350)
        self.assertAlmostEqual(dial.fraction, 0.4)

        settings.set_property("gtk-enable-animations", False)
        d.feed(dict(sample(4), mhz=2500))
        self.assertAlmostEqual(dial.fraction, 0.5)

    def test_default_and_click_history(self):
        self.present()
        d = self.d
        self.assertEqual(self.visible_keys(), ("mhz", "temp", "watts", "load"))
        self.assert_reading("mhz")
        for name, keys in d.GROUPS.items():
            d.groups[name].emit("clicked")
            self.assertEqual(self.visible_keys(), keys)
            self.assertEqual([k for k, v in d.groups.items() if v.get_active()], [name])
            for dial, key in zip(d.dials, keys):
                dial.emit("clicked")
                self.assert_reading(key)
                self.paint_chart()
        self.assertEqual(len(d.history), 1)

    def test_dropdown_and_remembered_selection(self):
        self.present()
        d = self.d
        d.period.set_selected(1)
        d.metric.set_selected(tuple(SERIES).index("gpu_fan_pct"))
        self.assertTrue(d.groups["散热"].get_active())
        self.assertEqual(self.visible_keys(), d.GROUPS["散热"])
        d.groups["系统"].emit("clicked")
        d.groups["散热"].emit("clicked")
        self.assert_reading("gpu_fan_pct")
        self.assertEqual(d.period.get_selected(), 1)
        self.assertIn("5", d.period.get_selected_item().get_string())
        d.feed(Dashboard.enrich(sample(180), devices(), {"dell_fan_gpu_max": 4700}))
        long_chart = self.paint_chart()
        d.period.set_selected(0)
        self.assertNotEqual(self.paint_chart(), long_chart)

    def test_gaps_peaks_and_reset_while_hidden(self):
        self.present()
        d = self.d
        d.feed(sample(1))
        self.assertIsNone(d.history[-1].get("gpu_load"))
        self.assertEqual(d.peaks["gpu_load"], 24)
        info = devices()
        info["gpus"][1]["load"] = 4
        d.feed(Dashboard.enrich(sample(2), info, {}))
        d.choose("gpu_load")
        self.assertEqual([s.get("gpu_load") for s in d.history], [24, None, 4])
        self.assert_reading("gpu_load")
        self.assertIn("24", d.dials[0].peak.get_label())
        motion = next(
            c for c in d.chart.observe_controllers() if isinstance(c, Gtk.EventControllerMotion)
        )
        motion.emit("motion", d.chart.get_width() - 3, 40)
        self.assertIn("4 %", d.legend.get_label())
        motion.emit("motion", (d.chart.get_width() - 4) * 59 / 60, 40)
        self.assertIn("—", d.legend.get_label())
        self.paint_chart()
        motion.emit("leave")
        d.reset()
        self.assertEqual(d.peaks["gpu_load"], 4)
        self.assertIn("4", d.dials[0].peak.get_label())
        self.assertEqual(len(d.history), 3)

    def test_compact_mode(self):
        d = self.d
        info = devices()
        info["gpus"][0].update(pci="0000:00:02.0", name="Intel UHD")
        info["gpus"][1].update(pci="0000:01:00.0", name="NVIDIA RTX", mhz=1200)
        d.set_devices(info, {})
        cores = d.grid.get_ancestor(Adw.PreferencesGroup)
        cores.set_visible(False)
        d.reason.get_parent().set_visible(False)
        self.present(648, 420)
        for name in d.GROUPS:
            d.groups[name].emit("clicked")
            render()
            self.assertEqual((d.get_width(), d.get_height()), (648, 420))
            self.assertEqual(len(self.visible_keys()), 4)
            self.assertTrue(d.chart.get_mapped())
            self.assertFalse(d.grid.get_mapped())
            for dial in d.dials:
                ok, bounds = dial.compute_bounds(d)
                self.assertTrue(ok)
                self.assertGreaterEqual(bounds.get_x(), 0)
                self.assertGreaterEqual(bounds.get_y(), 0)
                self.assertLessEqual(bounds.get_x() + bounds.get_width(), d.get_width())
                self.assertLessEqual(bounds.get_y() + bounds.get_height(), d.get_height())


if __name__ == "__main__":
    unittest.main()
