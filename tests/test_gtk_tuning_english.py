# SPDX-License-Identifier: GPL-3.0-only
"""Run with COREPILOT_LANGUAGE=en using simulated client and device data."""

import io
import json
import time
import unittest
from copy import deepcopy
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import gtk_modes as modes
from gtk_controls import Controls
from gtk_dell import DellPage
from gtk_quick import QuickPanel
from gtk_session import DEFAULTS, Session
from i18n import is_english
from service_text import localize_reply
from tests.test_gtk_controls import SETTINGS as CPU
from tests.test_gtk_dell import SETTINGS as DELL
from tests.test_gtk_modes import RULE, wait


def widgets(parent, kind):
    for child in parent:
        if isinstance(child, kind):
            yield child
        yield from widgets(child, kind)


@unittest.skipUnless(is_english() and Gdk.Display.get_default(), "Requires English and a GTK display")
class EnglishTuningTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.saved = deepcopy(DEFAULTS)
        self.settings = deepcopy(CPU | DELL)
        self.config = dict(profiles=self.saved, rules=[RULE | dict(profile="电池续航")])
        self.page = modes.Modes(self.config, self.saved, Mock(), Mock(), Mock())
        self.page.load(self.settings)

    def show(self, page):
        window = Adw.Window(default_width=610, default_height=690, content=page)
        self.addCleanup(window.destroy)
        window.present()
        wait()
        return window

    def test_existing_names_and_new_name_validation(self):
        for key in ("选择性能方案", "保持当前参数"):
            with self.assertRaises(ValueError):
                modes._name(key)
        data = {"profiles": {"Keep current settings": {"pl1": 36}, "Performance": {"pl1": 50}}}
        source = Mock()
        source.open.return_value = io.BytesIO(json.dumps(data).encode())
        self.assertEqual(modes._read_backup(source), data)
        editor = modes.ProfileDialog(self.page)
        editor.name.set_text("Performance")
        with self.assertRaisesRegex(ValueError, "name is taken"):
            editor.commit()
        window = self.show(self.page.profiles)
        self.page.capture_settings(self.settings)
        wait()
        dialog = window.get_visible_dialog()
        dialog.get_extra_child().entry.set_text("Balanced")
        self.assertFalse(dialog.get_response_enabled("save"))
        dialog.get_extra_child().entry.set_text("工作室")
        self.assertTrue(dialog.get_response_enabled("save"))
        dialog.emit("response", "save")
        self.assertIn("工作室", self.saved)
        self.assertNotIn("Balanced", self.saved)

    def test_replace_builtin_by_key_with_duplicate_translation(self):
        self.saved["Balanced"] = {"pl1": 25}
        self.page.refresh()
        window = self.show(self.page.profiles)
        self.page.capture_settings(self.settings)
        dialog = window.get_visible_dialog()
        picker = dialog.get_extra_child()
        picker.mode.set_active_name("replace")
        picker.target.set_selected(picker.target.keys.index("日常均衡"))
        self.assertEqual(picker.target.get_selected_item().get_string(), "Balanced (built-in)")
        with patch.object(modes, "_confirm") as confirmation:
            dialog.emit("response", "save")
            self.assertIn("Balanced (built-in)", confirmation.call_args.args[2])
            confirmation.call_args.args[4]()
        self.assertEqual(self.saved["Balanced"], {"pl1": 25})
        self.assertEqual(self.config["selected_profile"], "日常均衡")
        self.assertIn("pl1", self.saved["日常均衡"])

    def test_imported_names_and_profile_edits(self):
        key, custom = "电池续航", "Battery saver"
        self.saved[custom] = {"pl1": 30}
        self.page.refresh()
        title = "Battery saver (built-in)"
        self.assertEqual(self.page.profile_rows[key].get_title(), title)
        self.assertEqual(self.page.profile_rows[custom].get_title(), custom)
        self.assertIn("1 setting", self.page.profile_rows[custom].get_subtitle())
        self.assertNotIn("1 settings", self.page.profile_rows[custom].get_subtitle())
        self.assertIn(title, self.page.rule_rows[0].get_title())
        target = self.page.targets["ac"]
        self.assertEqual(target.get_model().get_string(target.keys.index(key)), title)
        for name in (key, custom):
            editor = modes.ProfileDialog(self.page, name)
            self.assertEqual(editor.name.get_text(), title if name == key else custom)
            self.assertEqual(editor.groups["键盘"].get_title(), "Keyboard")
            editor.commit()
            self.page.apply_buttons[name].emit("clicked")
            self.page.on_apply.assert_called_with(name)
        self.assertEqual(self.saved, DEFAULTS | {custom: {"pl1": 30}})
        copy = modes.ProfileDialog(self.page, key, copy=True)
        self.assertEqual(copy.name.get_text(), "Battery saver copy")
        self.saved["长" * 24] = {"pl1": 45}
        copy = modes.ProfileDialog(self.page, "长" * 24, copy=True)
        self.assertEqual(copy.name.get_text(), "长" * 19 + " copy")
        del self.saved[custom]
        self.page.refresh()
        self.assertNotIn("(built-in)", self.page.rule_rows[0].get_title())

    def test_rename_with_matching_custom_profile(self):
        self.saved["Battery saver"] = {"pl1": 30}
        self.page.refresh()
        window = self.show(self.page.profiles)
        self.page._name_dialog("电池续航")
        wait()
        dialog = window.get_visible_dialog()
        entry = dialog.get_extra_child()
        self.assertEqual(entry.get_text(), "Battery saver (built-in)")
        self.assertFalse(dialog.get_response_enabled("save"))
        entry.set_text("Battery saver")
        self.assertFalse(dialog.get_response_enabled("save"))
        name = "自定义" * 8
        entry.set_text(name)
        self.assertTrue(dialog.get_response_enabled("save"))
        dialog.emit("response", "save")
        self.assertEqual(self.saved[name], DEFAULTS["电池续航"])
        self.assertEqual(self.saved["Battery saver"], {"pl1": 30})
        self.assertEqual(self.config["rules"][0]["profile"], name)

    def test_rule_labels_and_keys(self):
        rule = modes.RuleDialog(self.page, 0)
        expected = "23:00 to 02:00 the next day"
        self.assertEqual(rule.timed.get_subtitle(), expected)
        self.assertIn(expected, self.page.rule_rows[0].get_subtitle())
        self.assertEqual(rule.collect()["profile"], "电池续航")
        self.assertEqual(rule.target.get_selected_item().get_string(), "Battery saver")
        self.assertEqual(
            self.page.switches["temp_enabled"].get_tooltip_text(), "Enable processor temperature alerts"
        )
        self.assertIn(" (°C)", self.page.thresholds["gpu"].get_tooltip_text())

    def test_cpu_readings_and_presets(self):
        controls = Controls()
        controls.load(self.settings)
        self.show(controls.frequency)
        for key in ("balance_power", "balance_performance"):
            controls.epp.select(key)
            wait()
            self.assertEqual(controls.changes(), {"epp": key})
            for label in widgets(controls.epp, Gtk.Label):
                if label.get_mapped():
                    self.assertFalse(label.get_layout().is_ellipsized(), label.get_text())
        self.assertIn("EPP", controls.epp.get_title())
        self.assertIn("EPB", controls.rows["energy_perf_bias"].get_title())
        self.assertIn("MMIO", controls.mmio.get_text())
        for code in ("PP0", "PP1", "TDP"):
            self.assertIn(code, controls.planes.get_text())
        controls.load(self.settings | dict(ratios=[55, 52] + [46] * 6))
        self.assertIn("55, 52, 46", controls.hint.get_text())

    def test_dell_controls_and_warnings(self):
        page = DellPage(Mock())
        raw = dict(
            settings=self.settings
            | dict(
                dell_warnings=[
                    "处理器风扇增量读取失败，Permission denied",
                    "无法唯一确定 alienware_wmi 设备",
                    "系统键盘背光当前为零，若灯效不可见，请调高背光亮度。",
                ],
                dell_brightness=0,
            )
        )
        for reply in (raw, localize_reply(raw)):
            page.load(reply["settings"])
            self.assertIn("fan boost", page.cooling_message.get_text())
            self.assertIn("alienware_wmi", page.cooling_message.get_text())
            self.assertFalse(page.message.get_visible())
        page.load(self.settings)
        self.show(page.cooling)
        self.assertIsInstance(page.g_mode, Adw.SwitchRow)
        self.assertTrue(page.g_mode.get_mapped())
        self.assertEqual(page.g_mode.get_title(), "G mode")
        self.assertEqual(page.maximum.get_label(), "Full speed")
        self.assertEqual(page.auto.get_label(), "Clear boosts")
        page.g_mode.set_active(True)
        self.assertEqual(
            page.changes(), dict(dell_profile="performance", dell_fan_cpu=100, dell_fan_gpu=100)
        )
        page.auto.emit("clicked")
        self.assertEqual(
            page.changes(), dict(dell_profile="performance", dell_fan_cpu=0, dell_fan_gpu=0)
        )
        self.show(page)
        for button in page.zone_buttons:
            self.assertFalse(button.caption.get_layout().is_ellipsized())
        moonlight = next(w for w in widgets(page, Gtk.Label) if w.get_text() == "Moonlight")
        moonlight.get_ancestor(Gtk.Button).emit("clicked")
        self.assertEqual({z["color"] for z in page.changes()["dell_rgb"]["zones"]}, {"#E6F3FF"})

    def test_quick_panel_actions(self):
        client = Mock(
            saved=self.saved,
            selected_profile="电池续航",
            last={"ac": True},
            settings=self.settings,
            hardware={},
            pending=False,
            temporary_fans=False,
            recovery_only=False,
            working=False,
            deadline=time.monotonic() + 30,
        )
        client.selection_title.side_effect = lambda key: Session.selection_title(client, key)
        client.quick_block.return_value = ""
        self.saved["Battery saver"] = {"pl1": 30}
        panel = QuickPanel(client)
        self.addCleanup(panel.shutdown)
        with patch("gtk_anchor.position"):
            panel.toggle()
        wait()
        self.assertEqual(panel.plan_state.get_text(), "Battery saver (built-in)")
        self.assertFalse(panel.plan_state.get_layout().is_ellipsized())
        for name, button in (
            ("电池续航", panel.plan_buttons["电池续航"]),
            ("Battery saver", panel.custom_buttons["Battery saver"]),
        ):
            expected = "Battery saver (built-in)" if name == "电池续航" else name
            self.assertEqual(button.get_tooltip_text(), expected)
            button.emit("clicked")
            client.submit.assert_called_with(self.saved[name], name, confirm=panel._review)
        self.settings["locked"].append("dell_fan_gpu")
        panel.refresh()
        self.assertEqual(panel.auto.get_label(), "Auto CPU fan")
        panel.auto.emit("clicked")
        panel.duration_buttons[300].set_active(True)
        panel.apply.emit("clicked")
        client.adjust_fans.assert_called_once_with({"dell_fan_cpu": 0}, 300)
        panel._key(None, Gdk.KEY_Escape)
        self.assertFalse(panel.get_visible())
