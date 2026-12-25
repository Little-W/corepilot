"""使用模拟的固件服务数据检查 GTK 页面。"""

import unittest
from unittest.mock import Mock, call

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import firmware as fw
from gtk_firmware import FirmwarePage
from i18n import tr


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(100, loop.quit)
    loop.run()


def visible_widgets(root, kind):
    child = root.get_first_child()
    while child:
        if child.get_visible():
            if isinstance(child, kind):
                yield child
            yield from visible_widgets(child, kind)
        child = child.get_next_sibling()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class PageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.send, self.refresh, self.notify = Mock(), Mock(), Mock()
        self.device = Mock()
        self.page = FirmwarePage(self.send, self.refresh, self.notify, on_device=self.device)
        self.window = Adw.Window(default_width=610, default_height=540, content=self.page)
        self.addCleanup(self.window.destroy)
        self.data = dict(
            fw_info=dict(
                product="Dell G15 5511",
                bios="1.29.0",
                date="04/11/2024",
                battery_mode="Adaptive",
                profiles={"alienware-wmi": {"profile": "performance", "choices": ["performance"]}},
            ),
            fw_memory=[
                dict(
                    slot="DIMM " + slot,
                    mib=8192,
                    type="DDR4",
                    rated_mt=3200,
                    mt=2933,
                    width=64,
                    rank=1,
                    mv=1200,
                )
                for slot in ("A", "B")
            ],
            fw_memory_status=dict.fromkeys(fw.MEMORY_NAMES, "固件未公开"),
            fw_charge_mode="Adaptive",
            fw_charge_start=50,
            fw_charge_stop=90,
            fw_thermal="Quiet",
            fw_options=dict(
                fw_charge_mode=["Adaptive", "Custom"],
                fw_charge_start=[50, 85, 95],
                fw_charge_stop=[90, 100],
                fw_thermal=["Quiet", "Cool"],
            ),
        )
        self.page.load(self.data)
        self.window.present()
        render()

    def select(self, key, value):
        row = self.page.controls[key]
        self.assertTrue(row.is_sensitive())
        row.set_selected(self.page._values[key].index(value))

    def answer(self, response):
        dialog = self.page._dialog
        self.assertIsNotNone(dialog)
        self.assertEqual(dialog.get_default_response(), "cancel")
        dialog.emit("response", response)
        dialog.force_close()
        render()

    def test_unified_cooling_uses_the_profile_editor_only(self):
        self.page.load(
            self.data | dict(dell_profile="balanced", dell_profile_choices=["balanced", "performance"])
        )
        self.assertFalse(self.page.cooling.get_visible())
        self.assertFalse(self.page.controls["fw_thermal"].get_sensitive())
        self.assertEqual(self.page.changes(), {})
        self.page.load(self.data)
        self.assertTrue(self.page.cooling.get_visible())

    def test_layout_and_tuning_readings(self):
        p = self.page
        style = Adw.StyleManager.get_default()
        self.addCleanup(style.set_color_scheme, style.get_color_scheme())
        for width, scheme in [(610, Adw.ColorScheme.FORCE_LIGHT), (1150, Adw.ColorScheme.FORCE_DARK)]:
            style.set_color_scheme(scheme)
            self.window.set_default_size(width, 530)
            render()
            self.assertLessEqual(p.get_width(), width)
            self.assertGreater(p.get_width(), 550)
            paint = Gtk.WidgetPaintable.new(p)
            frame = Gtk.Snapshot.new()
            paint.snapshot(frame, p.get_width(), p.get_height())
            texture = self.window.get_renderer().render_texture(frame.to_node(), None)
            self.assertGreater(texture.get_width(), 550)
            self.assertGreater(texture.save_to_png_bytes().get_size(), 2000)
            self.assertLessEqual(p.get_hadjustment().get_upper(), p.get_hadjustment().get_page_size())
            self.assertGreater(p.get_vadjustment().get_upper(), p.get_vadjustment().get_page_size())
        text = "\n".join(w.get_text() for w in visible_widgets(p, Gtk.Label))
        for detail in (
            "Dell G15 5511",
            "1.29.0",
            "04/11/2024",
            "DIMM",
            "16 GiB",
            "3200 MT/s",
            "2933 MT/s",
            "1466.5 MHz",
            "总容量",
            "标称速率",
            "配置速率",
            "估算时钟",
        ):
            self.assertNotIn(detail, text)
        self.assertIn(tr("G 模式已开启", "G Mode on"), p.runtime.get_text())
        self.assertIn(tr("自适应", "Adaptive"), p.battery.get_text())
        self.assertEqual(p.memory.data["fw_memory"], self.data["fw_memory"])
        for key in fw.MEMORY_NAMES:
            self.assertNotIn(key, p.controls)
            self.assertFalse(p.readings[key][0].get_visible())
        self.assertEqual(p.changes(), {})
        self.assertFalse(p.apply_button.is_sensitive())

    def test_device_links_preserve_changes_and_allow_monitoring(self):
        buttons = {w.get_label(): w for w in visible_widgets(self.page, Gtk.Button)}
        self.select("fw_thermal", "Cool")
        for label in (tr("主板与 BIOS", "Motherboard and BIOS"), tr("内存详情", "Memory details")):
            button = buttons[label]
            self.assertTrue(button.get_mapped())
            self.assertTrue(button.is_sensitive())
            button.emit("clicked")
            self.assertEqual(self.page.changes(), {"fw_thermal": "Cool"})
        self.assertEqual(self.device.call_args_list, [call("board"), call("memory")])
        self.page.set_monitor_only(True)
        self.page.load({})
        self.device.reset_mock()
        for label in (tr("内存详情", "Memory details"), tr("主板与 BIOS", "Motherboard and BIOS")):
            self.assertTrue(buttons[label].is_sensitive())
            buttons[label].emit("clicked")
        self.assertEqual(self.device.call_args_list, [call("memory"), call("board")])
        self.send.assert_not_called()
        self.refresh.assert_not_called()

    def test_standalone_page_omits_device_links(self):
        page = FirmwarePage(self.send, self.refresh, self.notify)
        page.load(self.data)
        labels = {w.get_label() for w in visible_widgets(page, Gtk.Button)}
        self.assertFalse(
            labels.intersection(
                {tr("主板与 BIOS", "Motherboard and BIOS"), tr("内存详情", "Memory details")}
            )
        )
        self.assertIn(tr("重新读取", "Refresh"), labels)
        page.refresh.emit("clicked")
        self.refresh.assert_called_once_with()

    def test_unavailable_service(self):
        self.page.load({"fw_warnings": ["未连接服务"], "fw_pending_reboot": True})
        self.assertFalse(any(c.is_sensitive() for c in self.page.controls.values()))
        self.assertIn("未连接服务", self.page.notice.get_text())
        self.assertIn(tr("重新启动", "restart"), self.page.notice.get_text())
        self.assertFalse(self.page.memory.get_visible())
        self.assertFalse(self.page.timing.get_visible())

    def test_service_warnings_and_custom_names(self):
        self.data["fw_warnings"] = ["此机型仅提供固件信息查看。"]
        self.data["fw_info"]["profiles"]["dell-pc"] = {"profile": "安静办公"}
        self.page.load(self.data)
        self.assertIn(tr("固件信息查看", "read-only"), self.page.notice.get_text())
        self.assertIn("安静办公", self.page.runtime.get_text())
        self.assertEqual(self.data["fw_warnings"], ["此机型仅提供固件信息查看。"])

    def test_thresholds_and_reset(self):
        self.assertFalse(self.page.controls["fw_charge_start"].is_sensitive())
        self.select("fw_charge_mode", "Custom")
        self.select("fw_charge_start", 95)
        self.assertFalse(self.page.apply_button.get_sensitive())
        with self.assertRaises(ValueError):
            self.page.changes()
        self.select("fw_charge_stop", 100)
        self.assertEqual(
            self.page.changes(), dict(fw_charge_mode="Custom", fw_charge_start=95, fw_charge_stop=100)
        )
        self.select("fw_charge_mode", "Adaptive")
        self.assertEqual(self.page.changes(), {})
        self.select("fw_charge_mode", "Custom")
        self.page.reset.emit("clicked")
        self.assertEqual(self.page.changes(), {})
        self.send.assert_not_called()

    def test_dialog(self):
        self.select("fw_thermal", "Cool")
        self.page.apply_button.emit("clicked")
        self.assertIn(tr("安静", "Quiet"), self.page._dialog.get_body())
        self.assertIn(tr("清凉", "Cool"), self.page._dialog.get_body())
        self.answer("cancel")
        self.send.assert_not_called()
        self.page.apply_button.emit("clicked")
        self.answer("apply")
        self.send.assert_called_once_with({"fw_thermal": "Cool"})

    def test_invalidate_and_monitor(self):
        for invalidate in (lambda: self.page.load(self.data), lambda: self.page.set_monitor_only(True)):
            self.select("fw_thermal", "Cool")
            self.page.apply_button.emit("clicked")
            dialog = self.page._dialog
            invalidate()
            dialog.emit("response", "apply")
            render()
            self.assertEqual(self.page.changes(), {})
        self.assertFalse(any(c.is_sensitive() for c in self.page.controls.values()))
        self.page.refresh.emit("clicked")
        self.refresh.assert_called_once_with()
        self.send.assert_not_called()
        self.page.set_monitor_only(False)
        self.assertTrue(self.page.controls["fw_thermal"].is_sensitive())

    def test_memory_readings_are_separate_from_controls(self):
        self.page.load(
            dict(
                self.data,
                fw_mem_rate=2933,
                fw_mem_gear="1",
                fw_options=dict(
                    self.data["fw_options"], fw_mem_rate=[2933, 3200], fw_mem_gear=["1", "2"]
                ),
            )
        )
        for key, expected in (("fw_mem_rate", "2933 MT/s"), ("fw_mem_gear", "Gear 1")):
            self.assertNotIn(key, self.page.controls)
            row, label = self.page.readings[key]
            self.assertTrue(row.get_visible())
            self.assertFalse(row.get_activatable())
            self.assertEqual(label.get_text(), expected)
        self.assertFalse(self.page.apply_button.is_sensitive())
        self.select("fw_thermal", "Cool")
        self.assertEqual(self.page.changes(), {"fw_thermal": "Cool"})
        self.page.apply_button.emit("clicked")
        self.assertNotIn("MT/s", self.page._dialog.get_body())
        self.answer("apply")
        self.send.assert_called_once_with({"fw_thermal": "Cool"})


if __name__ == "__main__":
    unittest.main()
