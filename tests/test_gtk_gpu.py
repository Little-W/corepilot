"""用模拟服务检验显卡页面与试用流程。"""

import time
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event, get_ident
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_gpu import GpuPage, _validate_rule
from gtk_gpu_diagnostics import Diagnostics
from gtk_inventory import Devices
from lact_client import LactError

_PCI = "0000:0a:00.0"
_ID = "10DE:2560-1028:0A70-" + _PCI


def widgets(root, kind):
    if isinstance(root, kind):
        yield root
    for child in root:
        yield from widgets(child, kind)


def render(ms=100):
    loop = GLib.MainLoop()
    GLib.timeout_add(ms, loop.quit)
    loop.run()


def snapshot():
    return dict(
        system={"version": "0.10.1"},
        devices=[dict(id="test", name="NVIDIA Mobile GPU")],
        id="test",
        profiles=dict(current_profile="游戏", auto_switch=False, profiles={"游戏": None, "办公": None}),
        info=dict(driver="nvidia", flags=["ConfigurableFanControl", "AutoFanThreshold"]),
        stats=dict(
            temps={"GPU": {"current": 64}, "Hotspot": {"display_only": True}},
            fan={"pwm_current": 90, "speed_current": 1300},
            voltage={"gpu": 800},
            power=dict(current=45, cap_current=110, cap_default=115, cap_min=1, cap_max=130),
            busy_percent=52,
            supported_power_mizer_modes=["Auto", "Adaptive"],
            active_power_mizer_mode="Auto",
            clockspeed=dict(gpu_clockspeed=1020),
        ),
        config={
            "fan_control_enabled": False,
            "extra_field": {"value": "keep"},
            "gpu_clock_offsets": {"0": 10},
        },
        clocks=dict(
            table=dict(
                type="nvidia",
                value=dict(
                    gpu_offsets={"0": dict(current=10, min=-500, max=500)},
                    mem_offsets={"3": dict(current=0, min=-1000, max=1000)},
                    gpu_clock_range=[210, 2115],
                    vram_clock_range=[405, 7001],
                    voltage_boost=dict(current=0, min=0, max=100),
                    gpu_vf_curve=[
                        dict(index=idx, voltage=mv, freq=freq, base_freq=freq)
                        for idx, mv, freq in ((2, 600, 900), (4, 650, 1020), (8, 700, 1200))
                    ],
                ),
            )
        ),
        states={},
        warnings=[],
    )


def intel_snapshot():
    d = snapshot()
    d.update(
        id="intel",
        devices=[dict(id="intel", name="Intel Graphics")],
        config=None,
        info=dict(flags=[]),
        stats=dict(fan={}, power={}, temps={}, nvidia_thermal_info=None),
        clocks=dict(
            table=dict(
                type="intel",
                value=dict(rpn_freq=350, rp0_freq=1450, rpe_freq=600, gt_freq=[350, 1450]),
            )
        ),
    )
    return d


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class PageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.client = Mock()
        self.client.snapshot.side_effect = lambda gpu: snapshot()
        self.client.poll.return_value = (snapshot()["stats"], snapshot()["profiles"])
        self.enterContext(patch("gtk_gpu.LactClient", return_value=self.client))
        self.profiles, self.notify = Mock(), Mock()
        self.on_device = Mock()
        self.page = GpuPage(self.profiles, self.notify, on_device=self.on_device)
        self.window = Adw.Window(default_width=610, default_height=640, content=self.page)
        self.addCleanup(self.cleanup_page)
        self.window.present()
        self.wait()
        self.assertTrue(self.page._loaded, self.page.notice.get_text())

    def cleanup_page(self):
        self.page.shutdown()
        self.page._pool.shutdown(wait=True)
        self.window.destroy()
        render(5)

    def wait(self, page=None):
        page = page or self.page
        end = time.monotonic() + 3
        while page._job and time.monotonic() < end:
            render(10)
        self.assertIsNone(page._job)

    def answer(self, accept=True):
        dialog = self.page._dialog
        self.assertIsNotNone(dialog)
        dialog.emit("response", "accept" if accept else "cancel")
        dialog.force_close()
        self.wait()

    def test_layout(self):
        p = self.page
        self.assertEqual(p.config(), snapshot()["config"])
        self.profiles.assert_called_with(snapshot()["profiles"])
        style = Adw.StyleManager.get_default()
        self.addCleanup(style.set_color_scheme, style.get_color_scheme())
        for width, scheme in [(610, Adw.ColorScheme.FORCE_LIGHT), (1150, Adw.ColorScheme.FORCE_DARK)]:
            style.set_color_scheme(scheme)
            self.window.set_default_size(width, 640)
            for i in range(4):
                p.select(i)
                if i == 1:
                    p.tuning.vf_mode.set_active(True)
                if i == 2:
                    p.fans.mode.choose("curve")
                render(210)
                self.assertLessEqual(p.get_width(), width)
                self.assertGreater(p.get_width(), 550)
                paint = Gtk.WidgetPaintable.new(p)
                frame = Gtk.Snapshot.new()
                paint.snapshot(frame, p.get_width(), p.get_height())
                texture = self.window.get_renderer().render_texture(frame.to_node(), None)
                self.assertGreater(texture.get_width(), 550)
                self.assertGreater(texture.save_to_png_bytes().get_size(), 2000)
                adj = p.scroll.get_hadjustment()
                self.assertLessEqual(adj.get_upper(), adj.get_page_size())
                self.assertTrue(p._tab_pages[i].get_mapped())
        self.client.trial.assert_not_called()
        self.client.set_profile.assert_not_called()
        self.window.set_visible(False)
        self.assertFalse(p._timer)

    def test_voltage_curve(self):
        p = self.page
        p.select(1)
        t = p.tuning
        t.vf_mode.set_active(True)
        render(300)
        c = t.curve
        self.assertTrue(c.plot.get_mapped())
        x, y = c.plot.xy(650, 1020)
        c.drag.emit("drag-begin", x, y)
        c.drag.emit("drag-update", 0, c.plot.xy(650, 1100)[1] - y)
        c.drag.emit("drag-end", 0, -10)
        self.assertEqual(c.pick.get_selected(), 1)
        self.assertEqual(c.y.get_value_as_int(), 1100)
        c.flatten()
        config = p.config()
        self.assertNotIn("gpu_clock_offsets", config)
        self.assertEqual(config["nvidia_gpu_vf_curve"]["4"], dict(voltage=650, clockspeed_offset=80))
        self.assertEqual(config["nvidia_gpu_vf_curve"]["8"]["clockspeed_offset"], -100)
        self.assertEqual(config["extra_field"], {"value": "keep"})
        self.assertEqual(p._snapshot, snapshot())
        c.restore_base()
        self.assertEqual(c.plot.points, c.plot.base)
        t.vf_mode.set_active(False)
        self.assertEqual(p.config(), snapshot()["config"])
        self.assertFalse(p.has_edits())

    def test_curve_trial_preserves_other_points(self):
        p = self.page
        data = snapshot()
        cfg = data["config"]
        del cfg["gpu_clock_offsets"]
        data["clocks"]["table"]["value"]["gpu_vf_curve"][1]["freq_offset"] = 7
        cfg["nvidia_gpu_vf_curve"] = {
            "4": dict(voltage=650, clockspeed_offset=7),
        }
        p._build(data)
        p.select(1)
        p._open_curve()
        c = p.tuning.curve
        self.assertFalse(c.try_btn.get_sensitive())
        c.select(2)
        c.y.set_value(1250)
        self.assertTrue(c.try_btn.get_sensitive())
        self.client.trial.return_value = time.monotonic() + 20
        c.try_btn.emit("clicked")
        self.assertIsNone(c.window)
        self.assertIn("电压频率曲线", p._dialog.get_body())
        self.client.trial.assert_not_called()
        self.answer()
        expected = cfg | {
            "nvidia_gpu_vf_curve": {
                "4": dict(voltage=650, clockspeed_offset=7),
                "8": dict(voltage=700, clockspeed_offset=50),
            }
        }
        self.client.trial.assert_called_once_with(data, expected)
        self.assertTrue(p.revert_btn.get_visible())
        p.finish(False)
        self.wait()
        self.client.finish.assert_called_once_with(False)

    def test_preview_while_monitoring(self):
        p = self.page
        p.tuning.vf_mode.set_active(True)
        p._open_curve()
        c = p.tuning.curve
        p.set_monitor_only(True)
        self.assertIsNone(c.window)
        p._open_curve()
        self.assertFalse(c.try_btn.get_visible())
        self.assertFalse(c.y.is_sensitive())
        c.flatten()
        c._trial()
        self.assertFalse(c.model.changed)
        self.assertIsNone(p._dialog)
        self.client.trial.assert_not_called()

    def test_limits(self):
        p = self.page
        t = p.tuning
        enabled, lo, hi, _ = t.ranges["core"]
        enabled.set_active(True)
        lo.set_value(1200)
        hi.set_value(1100)
        with self.assertRaises(LactError):
            p.config()
        p.trial()
        self.client.trial.assert_not_called()
        self.notify.assert_called_once()
        hi.set_value(1900)
        for key, val in [("power_cap", 101.5), ("voltage_boost", 12)]:
            check, field, _ = t.inputs["", key]
            check.set_active(True)
            field.set_value(val)
        t.mizer.choose("Adaptive")
        cfg = p.config()
        self.assertEqual((cfg["min_core_clock"], cfg["max_core_clock"]), (1200, 1900))
        self.assertEqual(
            (cfg["power_cap"], cfg["voltage_boost"], cfg["power_mizer_mode"]), (101.5, 12, "Adaptive")
        )

    def test_fan_modes(self):
        p = self.page
        f = p.fans
        self.assertEqual(f.sensor.values, ["GPU"])
        f.mode.choose("curve")
        f.curve.add_point()
        self.assertEqual(len(f.curve.plot.points), 6)
        f.curve.remove_point()
        f.curve.y.set_value(31)
        f.interval.set_value(750)
        f.delay.set_value(1200)
        f.auto.set_value(38)
        cfg = p.config()["fan_control_settings"]
        self.assertEqual(cfg["mode"], "curve")
        self.assertEqual(cfg["temperature_key"], "GPU")
        self.assertEqual(cfg["curve"]["40"], 0.31)
        self.assertEqual(cfg["interval_ms"], 750)
        self.assertEqual(cfg["spindown_delay_ms"], 1200)
        self.assertEqual(cfg["auto_threshold"], 38)
        f.curve.y.set_value(90)
        with self.assertRaises(LactError):
            p.config()
        f.mode.choose("static")
        f.fixed.set_value(45)
        self.assertEqual(p.config()["fan_control_settings"]["static_speed"], 0.45)
        f.mode.choose("auto")
        self.assertFalse(p.config()["fan_control_enabled"])
        f.curve.reset()
        self.assertEqual(f.curve.plot.points, f.curve.initial)
        f.mode.choose("curve")
        f.sensor.fill([])
        with self.assertRaisesRegex(LactError, "传感器"):
            p.config()

    def test_switch_gpu(self):
        p = self.page
        nv, intel = snapshot(), intel_snapshot()
        nv["stats"]["nvidia_thermal_info"] = dict(target_temp=dict(current=80, allowed_range=[60, 90]))
        nv["devices"] = intel["devices"] = nv["devices"] + intel["devices"]
        self.client.snapshot.side_effect = {d["id"]: d for d in (nv, intel)}.__getitem__
        p.reload()
        self.wait()
        self.assertIn(("nvidia_thermal_options", "target_temperature"), p.tuning.inputs)
        p.select(1)
        p.tuning.vf_mode.set_active(True)
        p.gpu.choose("intel")
        self.answer(False)
        self.assertEqual(p.gpu.value, "test")
        p.gpu.choose("intel")
        self.answer()
        self.client.snapshot.assert_called_with("intel")
        self.assertEqual(p.gpu.value, "intel")
        self.assertEqual(set(p.tuning.ranges), {"core"})
        self.assertFalse(p.fans.supported)
        self.assertFalse(p.has_edits())
        enabled, lo, hi, _ = p.tuning.ranges["core"]
        enabled.set_active(True)
        hi.set_value(950)
        self.assertEqual(
            p.config(), dict(fan_control_enabled=False, min_core_clock=350, max_core_clock=950)
        )
        self.assertEqual(lo.get_range(), (350, 1450))
        enabled.set_active(False)
        p.gpu.choose("test")
        self.wait()
        self.assertEqual(set(p.tuning.ranges), {"core", "memory"})
        self.client.trial.assert_not_called()

    def test_service_and_no_device(self):
        p = self.page
        self.assertIn("当前显卡方案", p.status.get_text())
        self.client.snapshot.side_effect = LactError("连接失败")
        p.reload()
        self.wait()
        self.assertIn("corepilot-gpu.service", p.status.get_text())
        self.assertFalse(p._loaded)
        self.client.snapshot.side_effect = None
        self.client.snapshot.return_value = dict(id=None, devices=[], profiles=snapshot()["profiles"])
        p.reload()
        self.wait()
        self.assertTrue(p._loaded)
        self.assertFalse(p.has_edits())
        self.assertFalse(p.gpu.get_sensitive())
        p.select(3)
        self.assertTrue(p.profiles.is_sensitive())

    def begin_trial(self):
        p = self.page
        self.client.trial.return_value = time.monotonic() + 20
        p.select(1)
        p.tuning.inputs["", "power_cap"][0].set_active(True)
        self.assertTrue(p.has_edits())
        p.trial()
        self.assertIn("功率上限", p._dialog.get_body())
        self.answer()
        self.assertTrue(p.busy())
        self.assertTrue(p.keep_btn.get_visible())
        self.assertEqual(p._selected, 0)

    def test_trial(self):
        p = self.page
        for keep in (True, False):
            self.begin_trial()
            p.finish(keep)
            self.wait()
            self.client.finish.assert_called_with(keep)
            self.assertFalse(p.busy())
            self.assertFalse(p.keep_btn.get_visible())
        self.assertEqual(self.client.trial.call_count, 2)

    def test_monitor_only_and_timeout(self):
        p = self.page
        self.begin_trial()
        p.set_monitor_only(True)
        p.finish(True)
        p.finish(False)
        self.client.finish.assert_not_called()
        self.assertTrue(p.busy())
        self.assertFalse(p.keep_btn.is_sensitive())
        self.window.set_visible(False)
        self.assertTrue(p._timer)
        p._deadline = time.monotonic() - 1
        p._tick()
        self.wait()
        self.assertFalse(p.busy())
        self.assertFalse(p._timer)
        self.client.finish.assert_not_called()

    def test_monitor_only(self):
        p = self.page
        p.select(1)
        p.set_monitor_only(True)
        self.assertEqual(p._selected, 0)
        for w in (p.tuning, p.profiles, p.fans):
            self.assertFalse(w.is_sensitive())
        self.assertTrue(p.monitor.is_sensitive())
        self.assertTrue(p.gpu.is_sensitive())
        self.assertTrue(p.reload_btn.is_sensitive())
        p.trial()
        action = Mock()
        p.change(action)
        p._next_poll = 0
        p._tick()
        self.assertFalse(p.busy())
        self.wait()
        self.client.poll.assert_called()
        self.client.trial.assert_not_called()
        action.assert_not_called()
        p.reload_btn.emit("clicked")
        self.wait()
        self.assertFalse(p.tuning.get_sensitive())
        p.set_monitor_only(False)
        self.assertTrue(p.tuning.get_sensitive())

    def test_shutdown(self):
        p = self.page
        gate = Event()
        p._pool.submit(gate.wait, 2)
        action = Mock()
        p.change(action)
        self.assertTrue(p.busy())
        p.shutdown()
        gate.set()
        p.shutdown()
        p.reload()
        p._tick()
        p._pool.shutdown(wait=True)
        self.assertFalse(p._timer)
        self.assertFalse(p.busy())
        self.assertFalse(p.is_sensitive())
        action.assert_not_called()
        self.client.close.assert_called_once()
        self.client.finish.assert_not_called()

    def test_profiles(self):
        p = self.page
        p.select(3)
        editor = p.profiles
        self.assertEqual(editor.names.value, "游戏")
        editor.kind.choose("process")
        editor.process.set_text("game")
        editor.args.set_text("--fast")
        editor.save()
        self.wait()
        self.client.set_rule.assert_called_once_with(
            "游戏", {"type": "process", "filter": {"name": "game", "args": "--fast"}}, None
        )
        _validate_rule(
            {
                "type": "and",
                "filter": [{"type": "gamemode"}, {"type": "process", "filter": {"name": "game"}}],
            }
        )
        with self.assertRaises(LactError):
            _validate_rule({"type": "and", "filter": []})
        p.profiles.kind.choose("compound")
        p.profiles.compound.set_text('{"type":"or","filter":[]}')
        p.profiles.save()
        self.assertEqual(self.client.set_rule.call_count, 1)
        p.profiles.move(1)
        self.wait()
        self.client.move_profile.assert_called_once_with("游戏", 1)
        p.profiles.activate()
        self.answer()
        self.client.set_profile.assert_called_with("游戏")
        p.profiles.automatic()
        self.answer()
        self.client.set_profile.assert_called_with(None, auto_switch=True)
        p.profiles.create(True)
        p._dialog.get_extra_child().set_text("副本")
        self.answer()
        self.client.create_profile.assert_called_once_with("副本", {"profile": "游戏"})
        p.profiles.delete()
        self.answer()
        self.client.delete_profile.assert_called_once_with("游戏")

    def test_device_button_uses_selected_pci_address(self):
        p = self.page
        self.assertEqual(len(p._tab_pages), 4)
        self.assertNotIn("设备信息", p._TABS)
        self.assertFalse(p.device_btn.is_sensitive())
        nv, intel = snapshot(), intel_snapshot()
        nv["id"], intel["id"] = _ID.upper(), "8086:9A60-1028:0A70-0000:00:02.0"
        nv["devices"] = intel["devices"] = [dict(id=d["id"]) for d in (nv, intel)]
        self.client.snapshot.side_effect = {d["id"]: d for d in (nv, intel)}.__getitem__
        p._build(nv)
        p.device_btn.emit("clicked")
        self.on_device.assert_called_once_with(_PCI)
        self.on_device.reset_mock()
        p.gpu.choose(intel["id"])
        self.wait()
        p.set_monitor_only(True)
        p.device_btn.emit("clicked")
        self.on_device.assert_called_once_with("0000:00:02.0")
        self.assertFalse(p.has_edits())
        p._build(dict(id=None, devices=[], profiles=nv["profiles"]))
        self.assertFalse(p.device_btn.is_sensitive())
        p.device_btn.emit("clicked")
        self.on_device.assert_called_once()
        self.client.trial.assert_not_called()

    def diagnostics(self, query_api=None):
        data = snapshot()
        data.update(id=_ID, devices=[dict(id=_ID, name="GPU")])
        self.page._build(data)
        self.pci_root = Path(self.enterContext(TemporaryDirectory()))
        self.enterContext(patch("gtk_gpu_diagnostics.inventory._PCI", self.pci_root))
        self.details = Mock()
        self.enterContext(patch("gtk_gpu_diagnostics.LactClient", return_value=self.details))
        self.enterContext(
            patch(
                "gtk_gpu_diagnostics.inventory._identity",
                return_value=("10de:2560", "1028:0a70", "nvidia", "a1"),
            )
        )
        self.awake = self.enterContext(patch("gtk_gpu_diagnostics.inventory._awake", return_value=True))
        panel = Diagnostics(self.page, query_api=query_api)
        self.addCleanup(panel._pool.shutdown, wait=True)
        self.addCleanup(panel.shutdown)
        return panel

    def test_diagnostics_are_lazy_and_refresh_preserves_trial_snapshot(self):
        d = self.diagnostics()
        self.assertFalse(d.get_visible())
        d.select(_PCI)
        self.assertTrue(d.get_visible())
        self.assertIsNone(d.category.value)
        self.assertEqual(d.category.get_selected_item().get_string(), "硬件参数")
        self.assertEqual(next(widgets(d, Adw.ActionRow)).get_title(), "显示内容")
        self.assertEqual(d.text(), "")
        self.assertFalse(d.refresh.is_sensitive())
        self.assertFalse(d.viewer.get_visible())
        with patch.object(d.viewer, "show_data") as display:
            for key in ("info", "states", "clocks", "config"):
                d.category.choose(key)
                display.assert_called_with(key, self.page._snapshot[key])
            self.awake.assert_not_called()
            self.details._request.assert_not_called()
            self.details.details.assert_not_called()
            self.details._request.return_value = {"power_cap": 113}
            d.refresh.emit("clicked")
            self.wait(d)
            self.details._request.assert_called_once_with("get_gpu_config", id=_ID)
            display.assert_called_with("config", {"power_cap": 113})
            d.category.choose("states")
            d.category.choose("config")
            display.assert_called_with("config", {"power_cap": 113})
        self.assertEqual(self.page._snapshot["config"], snapshot()["config"])
        self.assertFalse(self.page.has_edits())
        self.details.set_monitor_only.assert_called_once_with(True)
        self.client.snapshot.assert_called_once()
        self.client.trial.assert_not_called()

    def test_device_page_shows_and_copies_only_the_selected_details(self):
        d = self.diagnostics()
        reload_devices = Mock()
        view = Devices(None, diagnostics=d, refresh=reload_devices)
        self.on_device.side_effect = lambda pci: view.select("graphics", pci)
        window = Adw.Window(content=view, default_width=610, default_height=620)
        self.addCleanup(window.destroy)
        window.present()
        report = {
            "graphics": {
                "0000:00:02.0": dict(pci="0000:00:02.0", name="集成显卡"),
                _PCI: dict(pci=_PCI, name="独立显卡", driver="nvidia", state="active"),
            }
        }
        view.feed(report)
        self.page.device_btn.emit("clicked")
        render(60)
        self.assertEqual(view.pci, _PCI)
        self.assertTrue(view.table.get_mapped())
        self.assertFalse(d.refresh.get_visible())
        d.category.choose("stats")
        view.feed(report)
        render(40)
        self.assertFalse(view.table.get_visible())
        self.assertTrue(d.viewer.get_mapped())
        with patch.object(view, "get_clipboard") as clipboard:
            view.copy_button.emit("clicked")
            text = clipboard.return_value.set.call_args.args[0]
            self.assertIn(_PCI, text)
            self.assertIn("核心电压\t800 mV", text)
            self.assertNotIn("nvidia", text)
            d.category.choose(None)
            self.assertTrue(view.table.get_visible())
            self.assertFalse(d.viewer.get_visible())
            view.copy_button.emit("clicked")
            self.assertEqual(clipboard.return_value.set.call_args.args[0], view.page.text())
        d.category.choose("config")
        self.details._request.return_value = {"power_cap": 95}
        view.refresh_button.emit("clicked")
        self.wait(d)
        reload_devices.assert_called_once_with()
        self.assertIn("功率上限\t95 W", d.text())
        self.assertNotIn("power_cap", self.page._snapshot["config"])
        view.select("cpu")
        self.assertFalse(d.get_visible())
        self.assertEqual(d.text(), "")

    def test_live_sensors_follow_tuning_sample_without_another_request(self):
        d = self.diagnostics()
        d.select(_PCI)
        window = Adw.Window(content=Gtk.ScrolledWindow(child=d), default_width=610, default_height=540)
        self.addCleanup(window.destroy)
        window.present()
        render(40)
        d.category.choose("stats")
        labels = list(widgets(d.viewer, Gtk.Label))
        texts = [label.get_text() for label in labels]
        for reading in ("800 mV", "110 W", "115 W", "1300 rpm", "64 °C", "GPU 热点"):
            self.assertIn(reading, texts)
        for summary in ("52 %", "45 W", "1020 MHz"):
            self.assertNotIn(summary, texts)
        data = snapshot()
        data["stats"]["voltage"]["gpu"] = 743
        self.page._polled((data["stats"], data["profiles"]))
        d.select(_PCI.upper())
        self.assertEqual(labels, list(widgets(d.viewer, Gtk.Label)))
        self.assertIn("743 mV", [label.get_text() for label in labels])
        self.assertIn("核心电压\t743 mV", d.text())
        self.assertNotIn("800 mV", d.text())
        self.awake.assert_not_called()
        self.details._request.assert_not_called()
        self.assertFalse(self.page.has_edits())

    def test_inactive_tuning_page_requests_sensors_and_only_matching_fans(self):
        d = self.diagnostics()
        self.window.set_visible(False)
        for pci, rpm in ((_PCI, "1710"), ("0000:00:02.0", "3310")):
            hw = self.pci_root / pci / "hwmon/hwmon1"
            hw.mkdir(parents=True)
            (hw / "fan1_input").write_text("0")
            (hw / "fan2_input").write_text(rpm)
            (hw / "fan2_label").write_text("显存散热")
            (hw / "fan3_input").write_text("-1")
        self.details._request.return_value = {"voltage": {"gpu": 889}}
        d.select(_PCI)
        d.category.choose("stats")
        self.wait(d)
        self.details._request.assert_called_once_with("device_stats", id=_ID)
        texts = [label.get_text() for label in widgets(d.viewer, Gtk.Label)]
        for value in ("889 mV", "0 rpm", "1710 rpm", "显存散热"):
            self.assertIn(value, texts)
        self.assertTrue({"800 mV", "3310 rpm", "-1 rpm"}.isdisjoint(texts))
        self.assertEqual(self.page._snapshot["stats"]["voltage"]["gpu"], 800)
        self.assertNotIn("fan_channels", self.details._request.return_value)
        self.assertIn("显存散热\t1710 rpm", d.text())
        self.details._request.reset_mock()
        self.awake.return_value = False
        d.refresh.emit("clicked")
        self.wait(d)
        self.assertTrue(d.message.get_visible())
        self.assertFalse(d.viewer.get_visible())
        self.assertEqual(d.text(), "")
        self.details._request.assert_not_called()
        d.select("")
        self.assertIsNone(d.viewer.get_first_child())

    def test_other_card_hardware_query_excludes_graphics_api(self):
        query = Mock()
        d = self.diagnostics(query)
        self.details._request.return_value = {"drm_info": {"family_id": 146}}
        d.select("0000:00:02.0")
        d.category.choose("info")
        self.wait(d)
        self.details._request.assert_called_once_with(
            "device_info", id="10DE:2560-1028:0A70-0000:00:02.0", include_api_info=False
        )
        self.assertIn("146", [label.get_text() for label in widgets(d.viewer, Gtk.Label)])
        query.assert_not_called()

    def test_new_tuning_snapshot_updates_visible_config_without_service_query(self):
        d = self.diagnostics()
        d.select(_PCI)
        d.category.choose("config")
        updated = snapshot()
        updated.update(id=_ID, devices=[dict(id=_ID, name="GPU")])
        updated["config"]["power_cap"] = 112
        self.page._build(updated)
        with patch.object(d.viewer, "show_data") as display:
            d.select(_PCI)
            d.select(_PCI)
            display.assert_called_once_with("config", updated["config"])
        self.details._request.assert_not_called()

    def test_probe_other_gpu_does_not_switch_tuning_or_wake_sleeping_gpu(self):
        d = self.diagnostics()
        d.select("0001:0B:00.0")
        self.awake.return_value = False
        d.category.choose("clocks")
        self.wait(d)
        self.assertTrue(d.message.get_visible())
        self.details._request.assert_not_called()
        self.awake.return_value = True
        self.details._request.return_value = snapshot()["clocks"]
        d.refresh.emit("clicked")
        self.wait(d)
        self.assertFalse(d.message.get_visible())
        self.details._request.assert_called_once_with(
            "device_clocks_info", id="10DE:2560-1028:0A70-0001:0b:00.0"
        )
        self.assertEqual(self.page.gpu.value, _ID)
        self.assertEqual(self.page._snapshot["id"], _ID)
        self.details.snapshot.assert_not_called()

    def test_diagnostic_categories_and_unsupported_response(self):
        d = self.diagnostics()
        d.select(_PCI)
        self.details.details.return_value = {"processes": ["游戏"]}
        d.category.choose("process_list")
        self.wait(d)
        self.details.details.assert_called_once_with(_ID, "process_list")
        texts = [label.get_text() for label in widgets(d.viewer, Gtk.Label)]
        self.assertIn("游戏", texts)
        self.assertNotIn("processes", "".join(texts))
        self.details.details.side_effect = LactError("Not supported on Nvidia")
        for key in ("device_power_profile_modes", "displays_info", "device_api_info"):
            d.category.choose(key)
            self.wait(d)
            self.details.details.assert_called_with(_ID, key)
            self.assertIn("没有提供", d.viewer.get_first_child().get_text())
            self.assertFalse(d.message.get_visible())
        self.notify.assert_not_called()

    def test_unified_api_query_runs_in_worker_and_preserves_search(self):
        calls = []

        def query(pci):
            calls.append((pci, get_ident()))
            return dict(
                vulkan_instances=[
                    dict(
                        api_version="1.4.351",
                        extensions={f"VK_EXT_feature_{i:03}": True for i in range(100)},
                    )
                ],
                opencl_instances=[dict(device_name="Compute GPU", version="OpenCL 3.0")],
            )

        d = self.diagnostics(query)
        scroll = Gtk.ScrolledWindow(child=d, hscrollbar_policy=Gtk.PolicyType.NEVER)
        window = Adw.Window(content=scroll, default_width=610, default_height=540)
        self.addCleanup(window.destroy)
        d.select(_PCI.upper())
        window.present()
        render(50)
        self.assertFalse(calls)
        d.category.choose("device_api_info")
        self.wait(d)
        render(80)
        self.assertEqual([pci for pci, _ in calls], [_PCI])
        self.assertNotEqual(calls[0][1], get_ident())
        self.details.details.assert_not_called()
        self.assertIn("OpenCL 3.0", [label.get_text() for label in widgets(d.viewer, Gtk.Label)])
        search = next(widgets(d.viewer, Gtk.SearchEntry))
        self.assertEqual(d.text().count("VK_EXT_feature_"), 100)
        self.assertIn("API 版本\t1.4.351", d.text())
        self.assertIn("名称\t支持情况", d.text())
        search.set_text("feature_097")
        self.assertIn("VK_EXT_feature_097\t支持", d.text())
        self.assertEqual(d.text().count("VK_EXT_feature_"), 1)
        self.assertNotIn("下一页", d.text())
        d.select(_PCI)
        self.assertIs(next(widgets(d.viewer, Gtk.SearchEntry)), search)
        self.assertIn(
            "VK_EXT_feature_097", [label.get_text() for label in widgets(d.viewer, Gtk.Label)]
        )
        self.assertEqual(len(calls), 1)
        self.assertLessEqual(
            scroll.get_hadjustment().get_upper(), scroll.get_hadjustment().get_page_size()
        )
        d.refresh.set_visible(False)
        d.refresh.emit("clicked")
        d.refresh.emit("clicked")
        self.assertEqual(d.text(), "")
        self.wait(d)
        self.assertEqual(len(calls), 2)
        self.assertIn("OpenCL 3.0", d.text())
        d.category.choose(None)
        self.assertEqual(d.text(), "")
        d.select("")
        self.assertFalse(d.get_visible())
        self.assertIsNone(d.viewer.get_first_child())

    def test_api_unavailable_does_not_fall_back_to_another_query(self):
        query = Mock(side_effect=[{}, LactError("读取超时")])
        d = self.diagnostics(query)
        d.select(_PCI)
        d.category.choose("device_api_info")
        self.wait(d)
        self.assertIn("没有提供", d.viewer.get_first_child().get_text())
        d.refresh.emit("clicked")
        self.wait(d)
        self.assertIn("读取超时", d.message.get_text())
        self.details.details.assert_not_called()
        self.details._request.assert_not_called()

    def test_late_result_cannot_replace_another_device_or_closed_panel(self):
        entered, release = Event(), Event()

        def query(pci):
            entered.set()
            release.wait(2)
            return {"vulkan_instances": [{"device_name": "旧设备"}]}

        d = self.diagnostics(query)
        self.addCleanup(release.set)
        d.select(_PCI)
        d.category.choose("device_api_info")
        self.assertTrue(entered.wait(1))
        d.select("0000:00:02.0")
        self.assertIsNone(d.category.value)
        release.set()
        self.details._request.return_value = {"power_cap": 42}
        d.category.choose("config")
        self.wait(d)
        self.assertNotIn("旧设备", [label.get_text() for label in widgets(d.viewer, Gtk.Label)])
        entered.clear()
        release.clear()
        d.category.choose("device_api_info")
        self.assertTrue(entered.wait(1))
        d.shutdown()
        release.set()
        d._pool.shutdown(wait=True)
        render(10)
        d.select(_PCI)
        self.assertFalse(d.get_visible())
        self.assertIsNone(d.viewer.get_first_child())
        self.details.close.assert_called_once()
        self.client.close.assert_not_called()

    def test_monitor_history_and_profile_changes(self):
        p = self.page
        p.monitor.series.choose("mhz")
        p.monitor.feed({})
        p.monitor.feed(snapshot()["stats"])
        render(320)
        self.assertEqual(p.monitor.plot.points[-1][1], 1.02)
        self.assertIsNone(p.monitor.plot.points[-2][1])
        self.assertEqual(p.monitor.plot.units[1], "GHz")
        p._polled((snapshot()["stats"], dict(snapshot()["profiles"], auto_switch=True)))
        self.assertIn("已变化", p.notice.get_text())


if __name__ == "__main__":
    unittest.main()
