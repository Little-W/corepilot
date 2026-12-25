"""English GPU UI tests. Run with COREPILOT_LANGUAGE=en before importing GTK."""

import json
import time
import unittest
from concurrent.futures import Future
from copy import deepcopy
from unittest.mock import Mock, patch

try:
    import cairo
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_gpu import GpuPage
from gtk_gpu_diagnostics import Diagnostics
from gtk_gpu_fan import Fans
from i18n import is_english
from lact_client import LactClient, LactError, _description
from tests.test_gtk_gpu import intel_snapshot, render, snapshot, widgets
from tests.test_gtk_gpu_fan import firmware_snapshot


def choices(dropdown):
    return [item.get_string() for item in dropdown.get_model()]


@unittest.skipUnless(is_english() and Gdk.Display.get_default(), "Requires English and a GTK display")
class EnglishGpuTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.data = snapshot()
        self.client = Mock()
        self.client.poll.return_value = self.data["stats"], self.data["profiles"]
        self.enterContext(patch("gtk_gpu.LactClient", return_value=self.client))
        self.page = GpuPage(Mock(), Mock())
        self.page._build(self.data)
        self.window = Adw.Window(default_width=610, default_height=640, content=self.page)
        self.addCleanup(self.window.destroy)
        self.addCleanup(self.page.shutdown)
        self.window.present()
        render()

    def check_labels(self, root, *expected):
        labels = [label.get_text() for label in widgets(root, Gtk.Label)]
        labels.extend(filter(None, (w.get_tooltip_text() for w in widgets(root, Gtk.Widget))))
        for dropdown in widgets(root, Gtk.DropDown):
            labels.extend(choices(dropdown))
        text = "\n".join(labels)
        self.assertNotRegex(text.replace("游戏", "").replace("办公", ""), r"[\u4e00-\u9fff，。、（）]")
        for value in expected:
            self.assertIn(value, text)

    def test_tabs_and_charts(self):
        p = self.page
        self.assertEqual(
            [p.menu.get_toggle(i).get_label() for i in range(4)],
            ["Monitor", "Clocks and power", "Fan", "GPU profiles"],
        )
        self.assertEqual(p.config(), self.data["config"])
        for i, label in enumerate(("Last 60 seconds", "Power limit", "Fan control", "Manage profiles")):
            p.select(i)
            render(210)
            self.assertTrue(p._tab_pages[i].get_mapped())
            self.check_labels(p._tab_pages[i], label)
        p.select(0)
        chart = p.monitor
        chart.feed(
            self.data["stats"]
            | dict(throttle_info={"SW_POWER_CAP": []}, active_power_states={"memory": {"Index": 3}})
        )
        self.check_labels(chart, "Software power limit", "VRAM  P3", "Core clock (GHz)")
        self.assertEqual(
            choices(chart.series), ["GPU load (%)", "Temperature (°C)", "Core clock (GHz)", "Power (W)"]
        )
        for key, unit in (("load", "%"), ("temp", "°C"), ("mhz", "GHz"), ("watts", "W")):
            chart.series.choose(key)
            chart.plot._motion(None, 100, 10)
            self.assertTrue(chart.plot.get_tooltip_text().endswith(unit))
        self.client.trial.assert_not_called()

    def test_profile_and_trial(self):
        p = self.page
        self.assertIn("Active GPU profile  游戏", p.status.get_text())
        self.assertEqual(choices(p.profiles.names), ["Default profile", "游戏", "办公"])
        p._status(self.data["profiles"] | {"current_profile": None, "auto_switch": True})
        self.assertIn("Default profile", p.status.get_text())
        self.assertIn("Automatic", p.status.get_text())
        p.profiles.kind.choose("compound")
        self.assertEqual(
            json.loads(p.profiles.example.get_text().removeprefix("Example  "))["type"], "and"
        )
        p.profiles.kind.choose("process")
        p.profiles.process.set_text("程序")
        p.profiles.args.set_text("--name=原样")
        with patch.object(p, "change") as change:
            p.profiles.save()
            change.call_args.args[0]()
        self.client.set_rule.assert_called_once_with(
            "游戏", {"type": "process", "filter": {"name": "程序", "args": "--name=原样"}}, None
        )
        p.profiles.activate()
        self.assertIn("“游戏”", p._dialog.get_body())
        p._dismiss()
        p.select(1)
        p.trial()
        self.assertEqual(p.notice.get_text(), "No settings have changed.")
        p.tuning.inputs["", "power_cap"][0].set_active(True)
        p.trial()
        self.assertIn("Power limit", p._dialog.get_body())
        self.assertEqual(p._dialog.get_response_label("cancel"), "Cancel")
        p._dismiss()
        p._started(time.monotonic() + 20)
        self.assertRegex(p.countdown.get_text(), r"Reverting in \d+ s")
        self.assertIn("Trial started", p.notice.get_text())

    def test_curves(self):
        p = self.page
        p.select(1)
        e = p.tuning.curve
        self.assertIn("Read-only preview", e.hint.get_text())
        p.tuning.vf_mode.set_active(True)
        e.model.selection = (600, 650)
        e.model.set_clock(0, 950)
        e.refresh()
        p._open_curve()
        render()
        self.assertIn("curve editor", e.window.get_title())
        self.check_labels(
            e.window, "Selected  2", "dashed line", "800 mV", "1020 MHz", "NVIDIA", "Undo"
        )
        self.check_labels(e.actions.get_popover(), "Flatten selection")
        e.feed({})
        self.assertEqual(e.live.get_text(), "No live readings")
        p._close_curve()
        p._build(intel_snapshot())
        self.check_labels(p.tuning, "Efficient clock speed  600 MHz", "Integrated GPU")
        self.check_labels(p.fans, "Cooling")
        data = snapshot()
        data["clocks"]["table"] = dict(
            type="amd",
            value=dict(
                kind="rdna",
                data=dict(
                    vddc_curve=[dict(clockspeed=1351, voltage=770)],
                    od_range=dict(curve_sclk_points=[dict(min=800, max=2150)]),
                ),
            ),
        )
        p._build(data)
        self.check_labels(p.tuning, "Core curve · Frequency", "Point 1", "800 to 2150")

    def test_fan_readings_and_validation(self):
        fans = self.page.fans
        self.assertEqual(choices(fans.mode), ["Firmware control", "Fixed speed", "Temperature curve"])
        fans.mode.choose("curve")
        self.assertEqual(fans.sensor.value, "GPU")
        self.check_labels(fans, "1,300 RPM", "Duty cycle", "Temperature (°C)", "Remove last point")
        labels = []
        plot = fans.curve.plot
        cr = cairo.Context(cairo.ImageSurface(cairo.FORMAT_ARGB32, 500, 262))
        with patch(
            "gtk_gpu_fan.PangoCairo.show_layout", lambda _, layout: labels.append(layout.get_text())
        ):
            plot._draw(plot, cr, 500, 262)
        self.assertIn("Duty cycle", labels)
        self.assertIn("Temperature (°C)", labels)
        fans.feed({})
        self.assertIn("No reading", fans.readings.get_text())
        fans.curve.plot.points = [(40, 50), (60, 30)]
        with self.assertRaisesRegex(LactError, "Fan duty cycle"):
            fans.curve.config()
        firmware = Fans(firmware_snapshot())
        self.check_labels(firmware, "Zero RPM mode", "Fan stop temperature (°C)")
        firmware.curve.plot.points.pop()
        with self.assertRaisesRegex(LactError, "5 control points"):
            firmware.curve.config()

    def test_diagnostics_and_copy(self):
        d = Diagnostics(self.page)
        self.addCleanup(d.shutdown)
        self.assertEqual(
            choices(d.category),
            [
                "Hardware specifications",
                "Sensor details",
                "GPU and VRAM details",
                "Performance states",
                "Clocks and voltages",
                "Active GPU profile settings",
                "Graphics and compute APIs",
                "Displays",
                "GPU processes",
                "Power mode",
            ],
        )
        data = self.data
        samples = {
            "stats": (data["stats"] | {"temps": {"vram_ch_0": {"current": 55}}}, "VRAM channel 0"),
            "info": (data["info"], "Adjustable fan control"),
            "states": ({"core": [{"id": {"Index": 0}, "enabled": True}]}, "Core performance states"),
            "clocks": (data["clocks"], "NVIDIA core voltage–frequency curve"),
            "config": (data["config"], "extra_field / value\tkeep"),
            "displays_info": ({"displays": {"DP-1": {"connector_type": "DisplayPort"}}}, "DisplayPort"),
            "process_list": ({"processes": ["游戏"]}, "Process name\n游戏"),
            "device_power_profile_modes": (
                {"modes": {"0": {"name": "BOOTUP_DEFAULT"}}},
                "Boot default",
            ),
            "device_api_info": (
                {
                    "vulkan_instances": [{"extensions": {f"VK_EXT_{i}": True for i in range(30)}}],
                    "opencl_instances": [{"compute_units": 32}],
                },
                "OpenCL device 1",
            ),
        }
        for key, (payload, expected) in samples.items():
            with self.subTest(key=key):
                original = deepcopy(payload)
                d._display(key, payload)
                self.check_labels(d.viewer)
                self.assertIn(expected, d.viewer.text())
                self.assertEqual(payload, original)
        search = next(widgets(d.viewer, Gtk.SearchEntry))
        self.assertEqual(search.get_placeholder_text(), "Search by name")
        self.check_labels(d.viewer, "1–12 of 30", "Previous", "Next")
        search.set_text("VK_EXT_1")
        self.assertIn("Extensions (11 matched)", d.viewer.text())
        self.assertIn("VK_EXT_19\tSupported", d.viewer.text())
        search.set_text("missing")
        self.check_labels(d.viewer, "No matches")
        d._display("info", None)
        self.check_labels(d.viewer, "This device has no data")

    def test_service_errors(self):
        p = self.page
        for operation in ("poll", "load"):
            job = Future()
            job.set_exception(LactError("offline"))
            p._job = (operation, job)
            p._complete(operation, job, Mock())
            self.assertIn("corepilot-gpu.service", p.status.get_text())
            self.assertNotRegex(p.status.get_text(), r"[\u4e00-\u9fff]")
        d = Diagnostics(p)
        self.addCleanup(d.shutdown)
        d._job = Future()
        d._job.set_exception(LactError("offline"))
        d._complete(d._job, "info")
        self.assertEqual(d.message.get_text(), "Cannot read GPU details. offline")

    def test_client_messages(self):
        self.assertEqual(
            _description({"description": "忙", "source": {"description": "pending"}}), "忙. pending"
        )
        client = LactClient()
        client.set_monitor_only(True)
        with self.assertRaisesRegex(LactError, "Monitor-only mode"):
            client._guard("set_gpu_config")
        with patch.object(client, "list_profiles", return_value=self.data["profiles"]):
            with self.assertRaisesRegex(LactError, "GPU profile “不存在” was not found"):
                client.set_profile("不存在")
