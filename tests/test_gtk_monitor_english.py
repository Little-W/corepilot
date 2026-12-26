# SPDX-License-Identifier: GPL-3.0-only
"""Run with COREPILOT_LANGUAGE=en in a private GTK session."""

import os
import unittest
import xml.etree.ElementTree as ET
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gio, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import cpu_inventory
import gtk_specs as specs
import telemetry
from gtk_bench import Bench
from gtk_host import children, widgets
from gtk_inspector import Inspector
from gtk_inventory import KEYS, TABS, Devices
from gtk_resources import Resources
from gtk_stats import Dashboard
from i18n import is_english
from inventory import report

ROOT = Path(__file__).resolve().parents[1]
ASSETS = Path(os.environ.get("COREPILOT_MONITOR", ROOT / "build/gtk/out"))
RESOURCE = ASSETS / "missioncenter.gresource"
HAN = r"[\u4e00-\u9fff、，。]"


def device_report():
    flags = cpu_inventory._instructions("aes vmx sse4_2 bmi smep clwb lm".split(), "x86_64")
    group = dict(instructions=flags, online=[0], address_sizes="39 bits physical, 48 bits virtual")
    cpu = dict(groups=[group], cores=1, threads=1, caches=[dict(level=1, type="Data", ways=8)])
    module = dict(type="DDR4", mt=3200, mv=1200, mib=8192, source="dmi", width=64)
    details = dict(cpu=cpu, board=dict(modules=[module], bios=dict(secure_boot=True)))
    return report(
        details,
        dict(
            gpus=[
                dict(name="GPU A", pci="0000:01:00.0"),
                dict(name="GPU B", pci="000a:03:1f.7", state="suspended"),
            ],
            fans=[dict(name="CPU Fan", rpm=3200)],
            batteries=[dict(name="BAT0", status="Charging", seconds=5520)],
            cpu=dict(epp="balance_performance", governor="schedutil, future", turbo=True),
        ),
    )


@unittest.skipUnless(is_english() and Gdk.Display.get_default(), "Requires English and a display")
class EnglishMonitorTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def test_device_pages_and_copy(self):
        data = device_report()
        original = deepcopy(data)
        self.assertIn("虚拟化", data["cpu"]["groups"][0]["instructions"])
        self.assertEqual(TABS, ("CPU", "Cache", "Board", "Memory", "GPU", "System", "Power"))
        devices = Devices(None)
        devices.feed(data)
        for key in KEYS:
            devices.select(key)
            self.assertNotRegex(devices.page.text(), HAN)
        self.assertIn("Balanced", devices.page.text())
        self.assertIn("1 h 32 min", devices.page.text())
        self.assertIn("3200 RPM", devices.page.text())
        devices.select("cpu")
        for phrase in ("Virtualization", "VT-x", "SSE4.2", "1 core", "1 thread", "48 bits virtual"):
            self.assertIn(phrase, devices.page.text())
        devices.select("memory")
        with patch.object(devices, "get_clipboard") as clipboard:
            devices.copy()
            clipboard.return_value.set.assert_called_once_with(devices.page.text())
        for value in ("DDR4", "3200 MT/s", "1600 MHz", "1200 mV", "64 bits", "SMBIOS"):
            self.assertIn(value, devices.page.text())
        self.assertEqual(data, original)
        self.assertEqual(specs.graphics(dict(name="显卡甲")).title, "显卡甲")
        self.assertIn("自定义", specs.power(dict(cpu=dict(platform_profile="自定义"))).text())

    def test_compact_device_tabs(self):
        devices = Devices(None)
        devices.feed(device_report())
        window = Gtk.Window(default_width=610, default_height=480, child=devices)
        self.addCleanup(window.destroy)
        window.present()
        loop = GLib.MainLoop()
        GLib.timeout_add(100, loop.quit)
        loop.run()

        def labels(parent):
            for widget in children(parent):
                if isinstance(widget, Gtk.Label) and widget.get_mapped():
                    yield widget
                yield from labels(widget)

        tabs = list(labels(devices.switcher))
        self.assertEqual([label.get_text() for label in tabs], list(TABS))
        self.assertEqual(window.get_width(), 610)
        for label in tabs:
            self.assertFalse(label.get_layout().is_ellipsized(), label.get_text())

    def test_service_limits_and_history(self):
        reasons = {domain: telemetry._reason(domain, 0xFFFFFFFF) for domain in ("CORE", "GPU", "RING")}
        limits = telemetry._limits(0x1401, 0)
        self.assertIn("处理器温度限制", limits)
        self.assertIn("核显温度限制", reasons["GPU"]["logged"])
        sample = dict(time="10:05:01", limits=limits, limit_reasons=reasons)
        original = deepcopy(sample)
        dashboard = Dashboard(Mock(), Mock())
        dashboard.feed(sample)
        dashboard.refresh()
        self.assertIn("CPU thermal limit", dashboard.reason.get_label())
        self.assertNotRegex(dashboard.reason.get_label(), HAN)
        self.assertNotRegex(dashboard.reason.get_tooltip_text(), HAN)
        self.assertEqual(specs.limit_name("OEM 限制"), "OEM 限制")
        inspector = Inspector()
        inspector.feed(sample)
        inspector.select(2)
        for _, current, history, logged in inspector.reasons.values():
            for label in current, history, logged:
                self.assertIn("PL2/PL3", label.get_label())
                self.assertIn("PROCHOT", label.get_label())
                self.assertNotRegex(label.get_label(), HAN)
            self.assertIn(sample["time"], history.get_label())
        self.assertEqual(sample, original)

    def test_nvidia_limits_and_gpu_selection(self):
        gpus = [
            dict(
                pci="0000:00:02.0",
                name="Intel UHD",
                vendor="Intel",
                state="active",
                active_pct=24,
                mhz=600,
            ),
            dict(
                pci="0000:01:00.0",
                name="NVIDIA RTX",
                vendor="NVIDIA",
                state="active",
                clock_reasons=0x44,
                load=50,
            ),
        ]
        devices = {"gpus": gpus}
        inspector = Inspector()
        inspector.feed({"time": "12:00"}, devices=devices)
        inspector.select(2)
        _, raw, current, history = inspector.nvidia_rows["0000:01:00.0"]
        self.assertEqual(raw.get_label(), "0x44")
        self.assertIn("Power limit", current.get_label())
        self.assertIn("Hardware thermal limit", current.get_label())
        self.assertIn("12:00", history.get_label())

        dashboard = Dashboard(lambda: None, lambda: None)
        dashboard.set_devices(devices, {})
        self.assertEqual(dashboard.gpu_id, "0000:01:00.0")
        self.assertFalse(dashboard.gpu_bar.get_visible())
        dashboard.switch(2)
        self.assertTrue(dashboard.gpu_bar.get_visible())
        dashboard.gpu_choice.set_selected(0)
        self.assertEqual(dashboard.gpu_id, "0000:00:02.0")
        self.assertIn("Active time 24.0%", dashboard.gpu_status.get_label())
        self.assertIn("Clock 600 MHz", dashboard.gpu_status.get_label())
        self.assertNotRegex(dashboard.gpu_status.get_label(), HAN)
        window = Gtk.Window(default_width=610, default_height=700, child=dashboard)
        self.addCleanup(window.destroy)
        window.present()
        loop = GLib.MainLoop()
        GLib.timeout_add(100, loop.quit)
        loop.run()
        self.assertEqual(window.get_width(), 610)

        from app import Window

        win = Adw.Window(default_width=640, default_height=480)
        self.addCleanup(win.destroy)
        win.present()
        Window.about(SimpleNamespace(win=win))
        dlg = win.get_visible_dialog()
        self.assertIsInstance(dlg, Adw.AboutDialog)
        self.assertEqual(dlg.get_license_type(), Gtk.License.GPL_3_0_ONLY)
        self.assertNotRegex(dlg.get_comments(), HAN)
        self.assertNotRegex(dlg.get_debug_info(), HAN)
        dlg.force_close()

    def test_memory_timings_and_system_information(self):
        data = {
            "memory_timing": {
                "channels": [
                    {
                        "controller": 0,
                        "channel": 0,
                        "tcl": 22,
                        "trcd": 22,
                        "trp": 22,
                        "tras": 52,
                        "tcwl": 20,
                    }
                ]
            },
            "firmware_memory": {"status": "matched", "values": {"tcl": 22, "tcwl": 0}},
        }
        text = specs.memory(data, {}, {}).text()
        self.assertIn("Current timings", text)
        self.assertIn("Intel memory controller", text)
        self.assertIn("Timings saved in BIOS", text)
        self.assertIn("tCWL\tAutomatic", text)
        self.assertEqual(specs.operating({}, {}).title, "System information")

    def test_benchmark_history_and_live_result(self):
        records = [dict(state="stopped", message="处理器温度达到 93.5 °C，已停止测试。", size="按时长")]
        original = deepcopy(records)
        notify = Mock()
        with patch("gtk_bench.Benchmark") as worker:
            view = Bench(records, Mock(), notify)
            self.assertEqual(records, original)
            self.assertIn("Timed", view.lines[0].get_title())
            self.assertIn("93.5 °C", view.lines[0].get_tooltip_text())
            self.assertNotRegex(view.lines[0].get_tooltip_text(), HAN)
            result = dict(
                state="finished",
                message="测试完成，计算校验通过。",
                elapsed=2,
                score=42,
                progress=1,
                errors=0,
                peak_temp=65,
            )
            worker.return_value.poll.return_value = result
            view.toggle()
            worker.return_value.poll.assert_called_once()
            self.assertEqual(records[0]["size"], "按时长")
            self.assertEqual(records[0]["message"], result["message"])
            self.assertIn("runs/s", view.lines[0].get_subtitle())
            self.assertNotRegex(view.message.get_label(), HAN)
            notify.assert_called_once_with(view.message.get_label())

    @unittest.skipUnless(RESOURCE.is_file(), "Requires the built Mission Center resources")
    def test_monitor_headers_open_device_pages(self):
        from app import Window

        # Load the bundled header widgets without starting Mission Center's sampler.
        resource = Gio.Resource.load(str(RESOURCE))

        def template(name):
            path = f"/io/missioncenter/MissionCenter/ui/performance_page/{name}.ui"
            data = resource.lookup_data(path, Gio.ResourceLookupFlags.NONE)
            return ET.fromstring(data.get_data()).find("template")

        page = template("page")
        interface = ET.Element("interface")
        shell = ET.SubElement(
            interface, "template", {"class": "EnglishMonitorPage", "parent": "GtkBox"}
        )
        for name in ("page_stack", "info_bar"):
            ET.SubElement(shell, "child").append(page.find(f".//object[@id='{name}']"))

        @Gtk.Template(string=ET.tostring(interface, encoding="unicode"))
        class Page(Gtk.Box):
            __gtype_name__ = "EnglishMonitorPage"
            page_stack = Gtk.Template.Child()
            info_bar = Gtk.Template.Child()

        monitor = Page()
        stack = monitor.page_stack
        devices = Devices(None)
        devices.feed(device_report())
        pages = Gtk.Stack()
        pages.add_named(monitor, "performance-page")
        pages.add_named(devices, "devices")
        client = SimpleNamespace(closing=False, devices=devices, open=pages.set_visible_child_name)
        Resources(monitor, lambda *args: Window.open_device(client, *args))
        for kind, name, section in (
            ("memory", "memory", "memory"),
            ("cpu", "cpu", "cpu"),
            ("gpu", "gpu-000A:03:1F.7", "graphics"),
            ("battery", "battery-1-BAT0", "power"),
            ("fan", "fan-6-1", "power"),
        ):
            pages.set_visible_child(monitor)
            source = template(kind)
            panel = ET.Element("object", {"class": source.get("parent"), "id": source.get("class")})
            ET.SubElement(panel, "child").append(source.find(".//object[@id='description']"))
            xml = "<interface>" + ET.tostring(panel, encoding="unicode") + "</interface>"
            graph = Gtk.Builder.new_from_string(xml, -1).get_object(source.get("class"))
            stack.add_named(graph, name)
            stack.set_visible_child(graph)
            header = widgets(graph)["description"]
            buttons = [
                w
                for box in (header, *children(header))
                for w in children(box)
                if isinstance(w, Gtk.Button) and w.get_label() == "Device information"
            ]
            self.assertEqual(len(buttons), 1, kind)
            buttons[0].emit("clicked")
            self.assertEqual(pages.get_visible_child_name(), "devices")
            self.assertEqual(devices.section, section)
            if section == "graphics":
                self.assertEqual(devices.pci, "000a:03:1f.7")
                self.assertIn("Suspended", devices.page.text())
