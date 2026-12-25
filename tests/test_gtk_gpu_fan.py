"""Test fan editing and telemetry with simulated LACT snapshots."""

import struct
import unittest
from copy import deepcopy

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_gpu_fan import Fans
from lact_client import LactError


def snapshot():
    return dict(
        info={"flags": ["ConfigurableFanControl", "AutoFanThreshold"]},
        config={"fan_control_enabled": False, "extra_field": {"enabled": True}},
        stats={
            "fan": {"pwm_current": 90, "speed_current": 1300},
            "temps": {"GPU": {"current": 64}, "Hotspot": {"current": 79, "display_only": True}},
        },
    )


def firmware_snapshot():
    data = snapshot()
    data["info"]["flags"] = ["ConfigurableFanControl", "HasPmfw"]
    data["stats"]["fan"].update(
        temperature_range=[65, 90],
        pwm_min=135,
        pwm_max=229,
        pmfw_info={
            "zero_rpm_enable": False,
            "zero_rpm_temperature": {"current": 50, "allowed_range": [30, 65]},
        },
    )
    data["stats"]["temps"] = {"edge": {"current": 62}, "junction": {"current": 79}}
    data["config"]["pmfw_options"] = {"acoustic_limit": 2200}
    return data


def render(ms=110):
    loop = GLib.MainLoop()
    GLib.timeout_add(ms, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class FansTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def test_modes_and_validation(self):
        data = snapshot()
        original = deepcopy(data)
        fans = Fans(data)
        config = deepcopy(data["config"])
        fans.apply_to(config)
        self.assertEqual(data, original)
        self.assertEqual(config, data["config"])
        self.assertEqual(fans.sensor.values, ["GPU"])
        fans.mode.choose("curve")
        curve = fans.curve
        curve.add_point()
        self.assertEqual(curve.plot.points[-1], (115, 100))
        curve.remove_point()
        curve.y.set_value(31)
        fans.interval.set_value(750)
        fans.delay.set_value(1200)
        fans.threshold.set_value(3)
        fans.auto.set_value(38)
        fans.apply_to(config)
        settings = config["fan_control_settings"]
        self.assertEqual(config["extra_field"], {"enabled": True})
        self.assertEqual(
            settings,
            dict(
                mode="curve",
                temperature_key="GPU",
                static_speed=0.5,
                interval_ms=750,
                curve={"40": 0.31, "50": 0.35, "60": 0.5, "70": 0.75, "80": 1},
                spindown_delay_ms=1200,
                change_threshold=3,
                auto_threshold=38,
            ),
        )
        curve.y.set_value(90)
        applied = deepcopy(config)
        with self.assertRaisesRegex(LactError, "占空比"):
            fans.apply_to(config)
        self.assertEqual(config, applied)
        fans.mode.choose("static")
        fans.fixed.set_value(45)
        fans.apply_to(config)
        self.assertEqual(config["fan_control_settings"]["static_speed"], 0.45)
        self.assertEqual(config["fan_control_settings"]["curve"], settings["curve"])
        curve.y.set_value(32)
        fans.apply_to(config)
        self.assertEqual(config["fan_control_settings"]["curve"]["40"], 0.32)
        fans.mode.choose("auto")
        fans.apply_to(config)
        self.assertFalse(config["fan_control_enabled"])
        curve.reset()
        self.assertEqual(curve.plot.points, curve.initial)
        self.assertEqual((fans.delay.get_value(), fans.threshold.get_value()), (5000, 2))
        fans.mode.choose("curve")
        fans.auto.set_value(0)
        fans.apply_to(config)
        self.assertNotIn("auto_threshold", config["fan_control_settings"])
        fans.sensor.fill([])
        with self.assertRaisesRegex(LactError, "传感器"):
            fans.apply_to(config)

    def test_default_curve_and_endpoints(self):
        data = snapshot()
        data["config"]["fan_control_settings"] = {"curve": {"110": 0.7, "114": 0.8, "115": 0.9}}
        fans = Fans(data)
        curve = fans.curve
        curve.add_point()
        self.assertEqual(curve.plot.points, [(110, 70), (113, 80), (114, 90), (115, 100)])
        for _ in range(4):
            curve.remove_point()
        self.assertEqual(curve.plot.points, [(110, 70)])
        self.assertFalse(curve.remove_btn.get_sensitive())
        curve.reset()
        self.assertEqual(curve.plot.points[0], (40, 30))
        self.assertEqual(curve.plot.points[-1], (80, 100))

    def test_pmfw_curve_and_zero_rpm(self):
        data = firmware_snapshot()
        data["config"]["fan_control_settings"] = {
            "mode": "curve",
            "temperature_key": "edge",
            "interval_ms": 1450,
            "static_speed": 0.6,
            "curve": {"45": 0.2, "100": 1},
            "spindown_delay_ms": 7500,
            "change_threshold": 7,
        }
        fans = Fans(data)
        self.assertEqual(fans.curve.limits, (65, 90, 53, 90))
        self.assertEqual(fans.sensor.value, "junction")
        curve = fans.curve
        self.assertFalse(curve.add_btn.get_visible())
        self.assertFalse(curve.remove_btn.get_visible())
        points = curve.plot.points.copy()
        curve.add_point()
        curve.remove_point()
        self.assertEqual(curve.plot.points, points)
        self.assertEqual(len(points), 5)
        curve.reset()
        curve.y.set_value(53)
        self.assertFalse(fans.zero_rpm_temp.get_parent().get_sensitive())
        fans.zero_rpm.set_active(True)
        self.assertTrue(fans.zero_rpm_temp.get_parent().get_sensitive())
        fans.zero_rpm_temp.set_value(55)
        fans.mode.choose("curve")
        config = deepcopy(data["config"])
        fans.apply_to(config)
        saved = config["fan_control_settings"]
        self.assertEqual(saved["temperature_key"], "edge")
        self.assertEqual(saved["interval_ms"], 1450)
        self.assertEqual(saved["spindown_delay_ms"], 7500)
        self.assertEqual(saved["change_threshold"], 7)
        self.assertEqual(len(saved["curve"]), 5)
        self.assertEqual(len(set(saved["curve"])), 5)

        def f32(value):
            return struct.unpack("f", struct.pack("f", value))[0]

        for (temp, speed), (key, duty) in zip(curve.plot.points, saved["curve"].items(), strict=True):
            self.assertEqual(int(key), temp)
            self.assertEqual(int(f32(f32(duty) * 100)), speed)
        self.assertEqual(
            config["pmfw_options"], {"acoustic_limit": 2200, "zero_rpm": True, "zero_rpm_threshold": 55}
        )

    def test_single_temperature_and_zero_pwm_limits(self):
        data = snapshot()
        data["stats"]["fan"].update(temperature_range=[50, 50], pwm_max=0)
        fans = Fans(data)
        self.assertEqual(fans.curve.plot.points, [(50, 0)])
        self.assertFalse(fans.curve.add_btn.get_sensitive())
        self.assertEqual(fans.fixed.get_range(), (0, 0))
        fans.mode.choose("curve")
        config = deepcopy(data["config"])
        fans.apply_to(config)
        self.assertEqual(config["fan_control_settings"]["curve"], {"50": 0})

    def test_feed_and_missing_readings(self):
        data = snapshot()
        data["stats"]["temps"]["edge"] = {"current": 66}
        fans = Fans(data)
        self.assertEqual(fans.sensor.value, "edge")
        fans.sensor.choose("GPU")
        self.assertEqual(fans.curve.plot.live[0], 64)
        self.assertNotIn("Hotspot", fans.sensor.values)
        original = fans.values()
        stats = {"temps": {"GPU": {"current": 70}}, "fan": {"pwm_current": 0, "speed_current": 0}}
        fans.feed(stats)
        self.assertEqual(fans.values(), original)
        self.assertEqual(fans.curve.plot.live, (70, 0, 0))
        self.assertIn("0 RPM", fans.readings.get_text())
        fans.feed({"temps": {"GPU": {"current": 71}}, "fan": {"speed_current": 1780}})
        self.assertEqual(fans.curve.plot.live, (71, None, 1780))
        self.assertIn("1,780 RPM", fans.readings.get_text())
        fans.feed({})
        self.assertEqual(fans.curve.plot.live, (None, None, None))
        self.assertIn("暂无读数", fans.readings.get_text())
        self.assertEqual(fans.values(), original)

    def test_unsupported(self):
        data = snapshot()
        data["info"]["flags"] = []
        fans = Fans(data)
        self.assertFalse(fans.supported)
        config = deepcopy(data["config"])
        fans.feed({})
        fans.apply_to(config)
        self.assertEqual(config, data["config"])

    def test_drag_and_render_at_540px(self):
        fans = Fans(snapshot())
        fans.mode.choose("curve")
        window = Adw.Window(default_width=540, default_height=620)
        body = Gtk.Box(margin_start=18, margin_end=18)
        body.append(fans)
        fans.set_hexpand(True)
        scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, child=body)
        window.set_content(scroll)
        self.addCleanup(window.destroy)
        window.present()
        render(320)
        curve = fans.curve
        self.assertTrue(curve.plot.get_mapped())
        x, y = curve.plot.xy(50, 35)
        nx, ny = curve.plot.xy(68, 48)
        curve.drag.emit("drag-begin", x, y)
        curve.drag.emit("drag-update", nx - x, ny - y)
        curve.drag.emit("drag-end", nx - x, ny - y)
        self.assertEqual(curve.plot.points[1], (59, 48))
        self.assertEqual(curve.pick.value, 1)
        self.assertEqual(curve.x.get_value(), 59)
        self.assertEqual(curve.y.get_value(), 48)
        style = Adw.StyleManager.get_default()
        self.addCleanup(style.set_color_scheme, style.get_color_scheme())
        frames = []
        for scheme in (Adw.ColorScheme.FORCE_LIGHT, Adw.ColorScheme.FORCE_DARK):
            style.set_color_scheme(scheme)
            render(140)
            self.assertGreaterEqual(window.get_width(), 520)
            self.assertLessEqual(window.get_width(), 540)
            self.assertLessEqual(fans.get_width(), 504)
            adj = scroll.get_hadjustment()
            self.assertLessEqual(adj.get_upper(), adj.get_page_size())
            self.assertTrue(curve.reset_btn.get_mapped())
            self.assertGreater(curve.reset_btn.get_width(), 40)
            frame = Gtk.Snapshot.new()
            plot = curve.plot
            paintable = Gtk.WidgetPaintable.new(plot)
            paintable.snapshot(frame, plot.get_width(), plot.get_height())
            texture = window.get_renderer().render_texture(frame.to_node(), None)
            png = texture.save_to_png_bytes()
            self.assertGreater(png.get_size(), 3500)
            frames.append(png.get_data())
        self.assertNotEqual(*frames)


if __name__ == "__main__":
    unittest.main()
