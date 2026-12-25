"""Run with xvfb-run -a -s "-screen 0 1366x1000x24" /usr/bin/python3 -m unittest tests.test_gtk_modes."""

import json
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import Mock, patch

import automation
import gtk_dell
import gtk_modes as modes
import profiles
from gtk_modes import Adw, GLib, Gtk, Modes, ProfileDialog, RuleDialog
from i18n import tr

LIVE = dict(
    turbo=True,
    epp="power",
    epp_value=128,
    pl1=30,
    pl2=75,
    offsets={"core": -12, "cache": -10},
    ratios=profiles.STOCK,
    mmio_tau2=0.01,
    locked=["mmio_tau2"],
    lact_profile="auto",
    lact_profiles=["游戏"],
    dell_brightness=1,
    dell_rgb_available=True,
    dell_rgb_known=False,
)
RULE = dict(
    name="夜间游戏",
    profile="均衡",
    power="ac",
    program="Game.exe",
    delay=7,
    enabled=True,
    start=1380,
    end=120,
    metric="gpu",
    high=True,
    threshold=75,
    margin=4,
)


def wait():
    loop = GLib.MainLoop()
    GLib.timeout_add(90, loop.quit)
    loop.run()


class ModesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.saved = {
            "均衡": {"turbo": True, "epp": "balance_performance"},
            "安静": {"offsets": {"core": -30}},
        }
        self.config = dict(profiles=self.saved, rules=[RULE.copy()], ac="均衡", dc="安静", period=250)
        self.changed, self.apply, self.notify = Mock(), Mock(), Mock()
        self.m = Modes(self.config, self.saved, self.changed, self.apply, self.notify)
        self.m.load(LIVE)

    def test_screen_setting_follows_profile_rename_and_backup(self):
        switch = self.m.awake_switches["均衡"]
        self.assertFalse(switch.get_active())
        switch.set_active(True)
        self.assertEqual(self.config["awake_profiles"], ["均衡"])
        self.assertFalse(self.m.awake_switches["安静"].get_active())
        self.m._rename("均衡", "办公")
        self.m.refresh()
        self.assertTrue(self.m.awake_switches["办公"].get_active())
        data = modes._backup(self.config, self.saved)
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "profiles.json"
            path.write_text(json.dumps(data))
            self.assertEqual(modes._read_backup(path)["awake_profiles"], ["办公"])
            data.pop("awake_profiles")
            data.pop("restore_on_exit")
            path.write_text(json.dumps(data))
            self.assertEqual(modes._read_backup(path)["awake_profiles"], [])
        self.config["awake_profiles"] = []
        self.m.refresh()
        self.assertFalse(self.m.awake_switches["办公"].get_active())

    def test_return_to_actual_profile_is_separate_from_fixed_fallback(self):
        row = self.m.targets["fallback"]
        row.set_selected(row.keys.index(None))
        self.assertTrue(self.config["restore_on_exit"])
        self.assertEqual(self.config["fallback"], "")
        self.m.refresh()
        self.assertIsNone(row.keys[row.get_selected()])
        rules = automation.compile_policy(self.config | {"rules_enabled": True}, self.saved)
        self.assertTrue(rules["restore_on_exit"])
        self.assertNotIn(None, self.saved)
        row.set_selected(row.keys.index("安静"))
        self.assertFalse(self.config["restore_on_exit"])
        self.assertEqual(self.config["fallback"], "安静")

    def test_full_and_partial(self):
        d = ProfileDialog(self.m, "安静")
        self.assertFalse(d.dell.initialize.get_visible())
        self.assertEqual(d.collect(), self.saved["安静"])
        d.partial.set_active(False)
        self.assertEqual(d.collect()["offsets"], dict(core=-30, cache=-10))
        d.controls.offsets["cache"].set_value(-40)
        self.assertEqual(d.collect()["offsets"], dict(core=-30, cache=-40))
        self.assertEqual(LIVE["offsets"]["cache"], -10)
        self.assertEqual(self.saved["安静"], dict(offsets={"core": -30}))

    def test_copy_epp_and_groups(self):
        d = ProfileDialog(self.m, "均衡", True)
        self.assertEqual(d.collect(), self.saved["均衡"])
        numeric = d.controls.fields["epp_value"]
        numeric.set_value(99)
        numeric.set_value(128)
        self.assertEqual(d.collect(), dict(turbo=True, epp_value=128))
        d.controls.fields["pl1"].set_value(40)
        d.dell.emit("field-edited", "dell_rgb")
        d.lact.set_selected(d.lact.keys.index("name:游戏"))
        d.commit()
        self.assertEqual(
            self.saved[tr("均衡 副本", "均衡 copy")],
            dict(
                turbo=True, epp_value=128, pl1=40, pl2=75, dell_brightness=1, lact_profile="name:游戏"
            ),
        )
        self.assertIn("epp", self.saved["均衡"])
        self.changed.assert_called_once_with()

    def test_dynamic_boost_request_belongs_to_one_profile(self):
        self.m.load({"gpu_dynamic_boost": False})
        d = ProfileDialog(self.m)
        self.assertTrue(d.gpu_boost.get_visible())
        d.name.set_text("独立游戏设置")
        d.gpu_boost.set_active(True)
        d.commit()
        self.assertEqual(self.saved["独立游戏设置"], {"gpu_dynamic_boost": True})
        self.m.load({})
        d = ProfileDialog(self.m, "独立游戏设置")
        self.assertFalse(d.gpu_boost.get_sensitive())
        self.assertEqual(d.collect(), {"gpu_dynamic_boost": True})
        self.assertFalse(ProfileDialog(self.m).gpu_boost.get_visible())

    def test_gpu_target_without_graphics_profile(self):
        self.m.load({"gpu_temp_target": 87})
        d = ProfileDialog(self.m)
        self.assertFalse(d.lact.get_sensitive())
        row = d.gpu_temp_target
        self.assertTrue(row.get_visible())
        self.assertEqual(row.keys, [None, 0, 87])
        self.assertIsNone(modes._value(row))
        with self.assertRaises(ValueError):
            d.collect()
        d.name.set_text("跟随固件")
        row.set_selected(row.keys.index(0))
        self.assertIn("BIOS", row.get_selected_item().get_string())
        self.assertIn("85", row.get_selected_item().get_string())
        d.commit()
        self.assertEqual(self.saved["跟随固件"], {"gpu_temp_target": 0})
        self.assertIs(type(self.saved["跟随固件"]["gpu_temp_target"]), int)
        self.assertIn("85", self.m.profile_rows["跟随固件"].get_subtitle())
        copy = ProfileDialog(self.m, "跟随固件", True)
        self.assertEqual(modes._value(copy.gpu_temp_target), 0)
        copy.gpu_temp_target.set_selected(copy.gpu_temp_target.keys.index(87))
        copy.name.set_text("游戏温度")
        copy.commit()
        self.assertEqual(self.saved["游戏温度"], {"gpu_temp_target": 87})
        self.assertIn("87", self.m.profile_rows["游戏温度"].get_subtitle())
        self.assertEqual(self.saved["跟随固件"], {"gpu_temp_target": 0})
        self.apply.assert_not_called()

    def test_gpu_target_and_graphics_profile_are_independent(self):
        self.m.load(dict(LIVE, gpu_temp_target=0))
        d = ProfileDialog(self.m, "均衡")
        self.assertNotIn("gpu_temp_target", d.collect())
        d.lact.set_selected(d.lact.keys.index("name:游戏"))
        d.gpu_temp_target.set_selected(d.gpu_temp_target.keys.index(87))
        d.commit()
        self.assertEqual(self.saved["均衡"]["lact_profile"], "name:游戏")
        self.assertEqual(self.saved["均衡"]["gpu_temp_target"], 87)
        self.assertIn("87", self.m.profile_rows["均衡"].get_subtitle())
        d = ProfileDialog(self.m, "均衡")
        d.partial.set_active(False)
        d.gpu_temp_target.set_selected(0)
        self.assertNotIn("gpu_temp_target", d.collect())
        self.assertEqual(d.collect()["lact_profile"], "name:游戏")
        self.apply.assert_not_called()

    def test_gpu_target_requires_integer_and_keeps_unavailable_saved_value(self):
        self.assertFalse(ProfileDialog(self.m).gpu_temp_target.get_visible())
        for value in (False, True, None, "87", 87.0):
            with self.subTest(value=value):
                self.m.load(dict(LIVE, gpu_temp_target=value))
                d = ProfileDialog(self.m)
                self.assertFalse(d.gpu_temp_target.get_visible())
                self.assertNotIn("gpu_temp_target", d.collect())
        self.m.load(LIVE)
        title = profiles.NAMES["gpu_temp_target"]
        for language, warning, target in (("zh", "不可用", 0), ("en", "unavailable", 87)):
            with self.subTest(language=language), patch("i18n._language", language):
                self.saved["外接显卡"] = {"turbo": True, "gpu_temp_target": target}
                self.m.refresh()
                d = ProfileDialog(self.m, "外接显卡")
                row = d.gpu_temp_target
                self.assertTrue(row.get_visible())
                self.assertEqual(row.get_title(), title)
                self.assertEqual(row.keys, [None, target])
                self.assertIn(warning, row.get_selected_item().get_string())
                self.assertIn(title, self.m.profile_rows["外接显卡"].get_subtitle())
                self.assertEqual(d.collect(), self.saved["外接显卡"])
                row.set_selected(0)
                self.assertEqual(d.collect(), {"turbo": True})
        self.changed.assert_not_called()
        self.apply.assert_not_called()

    def test_color_only_edit_selects_keyboard_and_preserves_live_zones(self):
        rgb = gtk_dell._default_rgb()
        self.m.load(dict(LIVE, dell_rgb_known=True, dell_rgb=rgb))
        d = ProfileDialog(self.m, "均衡")
        self.assertFalse(d.groups["键盘"].get_active())
        color = gtk_dell.Gdk.RGBA()
        color.parse("#123456")
        with patch.object(Gtk, "ColorDialog") as picker:
            dialog = picker.return_value
            dialog.choose_rgba_finish.return_value = color
            d.dell.primary.emit("clicked")
            callback = dialog.choose_rgba.call_args.args[-1]
            callback(dialog, None)
        self.assertTrue(d.groups["键盘"].get_active())
        d.commit()
        expected = deepcopy(rgb)
        expected["zones"][0]["color"] = "#123456"
        self.assertEqual(self.saved["均衡"]["dell_rgb"], expected)
        self.assertEqual(self.m.settings["dell_rgb"], gtk_dell._default_rgb())
        self.apply.assert_not_called()

    def test_combined_profile_keeps_live_values_and_per_domain_locks(self):
        live = dict(
            LIVE,
            power_balance_core=16,
            power_balance_gpu=16,
            locked=["mmio_tau2", "power_balance_core"],
        )
        self.m.load(live)
        before = deepcopy(self.m.settings)
        d = ProfileDialog(self.m)
        d.name.set_text("游戏")
        self.assertFalse(d.controls.fields["power_balance_core"].get_sensitive())
        d.controls.fields["power_balance_gpu"].set_value(20)
        d.controls.fields["pl1"].set_value(50)
        d.controls.ratios[-1].set_value(40)
        d.controls.offsets["core"].set_value(-30)
        d.lact.set_selected(d.lact.keys.index("name:游戏"))
        d.commit()
        saved = self.saved["游戏"]
        self.assertNotIn("power_balance_core", saved)
        self.assertNotIn("mmio_tau2", saved)
        self.assertNotIn("epp", saved)
        self.assertEqual(self.m.settings, before)
        self.assertEqual(
            profiles.diff(before, saved),
            dict(
                power_balance_gpu=20,
                pl1=50,
                ratios=before["ratios"][:-1] + [40],
                offsets={"core": -30},
                lact_profile="name:游戏",
            ),
        )
        self.apply.assert_not_called()

    def test_new_name_limits_and_locked_fields(self):
        d = ProfileDialog(self.m)
        for name in ("", "选择性能方案", "均衡"):
            d.name.set_text(name)
            with self.assertRaises(ValueError):
                d.commit()
        d.name.set_text("工作")
        d.controls.fields["pl1"].set_value(80)
        with self.assertRaises(ValueError):
            d.commit()
        d.controls.fields["pl1"].set_value(50)
        d.commit()
        self.assertNotIn("mmio_tau2", self.saved["工作"])
        self.assertNotIn("lact_profile", self.saved["工作"])
        self.assertNotIn("epp", self.saved["工作"])
        self.assertEqual(self.saved["工作"]["pl1"], 50)
        self.apply.assert_not_called()

    def test_partial_profile_limits_use_the_other_live_setting(self):
        live = dict(
            LIVE, ring_min=12, ring_max=30, mmio_pl1=45, mmio_pl2=65, min_perf_pct=20, max_perf_pct=90
        )
        for edit in (
            dict(ring_min=31),
            dict(mmio_pl2=40),
            dict(max_perf_pct=10),
            dict(pl1=80),
            dict(ratios=[42] * 7 + [43]),
        ):
            with self.subTest(edit=edit), self.assertRaises(ValueError):
                modes.check_limits(edit, live)
        modes.check_limits(dict(ring_min=31, ring_max=32), live)

    def test_selection_updates_status_without_rebuilding_rows_or_saving(self):
        self.config["selected_profile"] = "均衡"
        page = Modes(self.config, self.saved, self.changed, self.apply, self.notify)
        balanced, quiet = (page.profile_rows[name] for name in ("均衡", "安静"))
        self.assertIn(tr("已选中", "Selected"), balanced.get_subtitle())
        self.assertNotIn(tr("已应用", "Active"), balanced.get_subtitle())
        balanced.set_expanded(True)
        page.set_selection("均衡", True)
        self.assertIn(tr("已选中 · 已应用", "Selected · Active"), balanced.get_subtitle())
        page.set_selection("安静", False)
        self.assertNotIn(tr("已选中", "Selected"), balanced.get_subtitle())
        self.assertNotIn(tr("已应用", "Active"), balanced.get_subtitle())
        self.assertIn(tr("已选中", "Selected"), quiet.get_subtitle())
        self.assertNotIn(tr("已应用", "Active"), quiet.get_subtitle())
        page.set_selection("安静", False)
        page.refresh()
        self.assertIs(page.profile_rows["均衡"], balanced)
        self.assertIs(page.profile_rows["安静"], quiet)
        self.assertTrue(balanced.get_expanded())
        page.apply_buttons["安静"].emit("clicked")
        self.apply.assert_called_once_with("安静")
        self.assertEqual(self.config["selected_profile"], "均衡")
        self.changed.assert_not_called()
        page.set_selection(None, False)
        self.assertNotIn(tr("已选中", "Selected"), quiet.get_subtitle())

    def test_shared_references(self):
        self.config.update(alarm="均衡", fallback="均衡", rules_enabled=True, selected_profile="均衡")
        self.m.set_selection("均衡", True)
        self.m.profile_rows["均衡"].set_expanded(True)
        items = self.m.items
        d = ProfileDialog(self.m, "均衡")
        d.name.set_text("办公")
        d.commit()
        self.assertFalse(self.config.get("auto_paused"))
        self.assertIs(self.config["profiles"], self.saved)
        self.assertEqual(list(self.saved), ["办公", "安静"])
        self.assertEqual(self.config["selected_profile"], "办公")
        self.assertIn(
            tr("已选中 · 已应用", "Selected · Active"), self.m.profile_rows["办公"].get_subtitle()
        )
        self.assertTrue(self.m.profile_rows["办公"].get_expanded())
        self.assertEqual(items[0]["profile"], "办公")
        for key in ("ac", "alarm", "fallback"):
            self.assertEqual(self.config[key], "办公")
            self.assertEqual(modes._value(self.m.targets[key]), "办公")
        with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
            self.m._delete_profile("办公")
        self.assertIs(self.config["rules"], items)
        self.assertEqual(items, [])
        self.assertFalse(self.config["rules_enabled"])
        self.assertNotIn("alarm", self.config)
        self.assertNotIn("selected_profile", self.config)
        self.assertNotIn(tr("已选中", "Selected"), self.m.profile_rows["安静"].get_subtitle())

    def test_delete_last_rule_target_does_not_apply_an_unrelated_fallback(self):
        self.config.update(rules_enabled=True, fallback="安静")
        self.m.refresh()
        with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
            self.m._delete_profile("均衡")
            self.assertTrue(self.m.pause.get_active())
            self.m.pause.set_active(False)
        restored = profiles.checked_config(json.loads(json.dumps(self.config)))
        self.assertIn("安静", restored["profiles"])
        self.assertFalse(restored["auto_paused"])
        self.assertFalse(restored["rules_enabled"])
        self.assertFalse(self.m.enabled.get_active())
        self.assertEqual(automation.compile_policy(restored, restored["profiles"]), automation.IDLE)

    def test_cross_midnight_copy_move_and_remove(self):
        self.config["rules_enabled"] = True
        d = RuleDialog(self.m, 0, True)
        self.assertEqual(d.collect(), RULE)
        values = dict(ac=True, gpu=77)
        for minute, match in ((1379, False), (1380, True), (0, True), (119, True), (120, False)):
            self.assertEqual(automation.matches(d.collect(), values, {"Game.exe"}, minute), match)
        d.name.set_text("复制")
        d.commit()
        self.assertFalse(self.config["rules_enabled"])
        self.m._move(1, -1)
        self.assertEqual(self.m.items[0]["name"], "复制")
        with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
            self.m._delete_rule(0)
        self.assertEqual(self.m.items, [RULE])

    def test_rule_validation(self):
        d = RuleDialog(self.m)
        d.save()
        self.assertTrue(d.hint.get_visible())
        self.assertIn(tr("触发条件", "at least one condition"), d.hint.get_text())
        self.changed.assert_not_called()
        d.timed.set_enable_expansion(True)
        d.times[1][0].set_value(9)
        with self.assertRaises(ValueError):
            d.commit()
        d.timed.set_enable_expansion(False)
        d.metric.set_selected(d.metric.keys.index("watts"))
        d.threshold.set_value(190)
        d.metric.set_selected(d.metric.keys.index("battery"))
        self.assertEqual(d.collect()["threshold"], 100)
        d.program.set_text("/bin/test")
        with self.assertRaises(ValueError):
            d.commit()
        self.m.items[:] = [RULE.copy() for _ in range(automation.MAX_RULES)]
        with self.assertRaises(ValueError):
            self.m._save_rule(None, RULE.copy())

    def test_switches_and_priority(self):
        self.m.items.clear()
        self.m.enabled.set_active(True)
        self.assertFalse(self.m.enabled.get_active())
        self.changed.assert_not_called()

    def test_automatic_policy(self):
        with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
            self.m.targets["fallback"].set_selected(2)
            self.m.enabled.set_active(True)
            self.m.supply.set_active(True)
            self.m.targets["alarm"].set_selected(2)
            self.m.switches["temp_enabled"].set_active(True)
            policy = automation.compile_policy(self.config, self.saved)
            automation.check_policy(policy, profiles.validate_saved)
            self.assertTrue(policy["enabled"])
            self.assertEqual([r["profile"] for r in policy["rules"]], ["安静", "均衡", "均衡", "安静"])
            self.assertEqual(policy["fallback"], "安静")
            self.m.pause.set_active(True)
            self.assertFalse(automation.compile_policy(self.config, self.saved)["enabled"])
            self.m.pause.set_active(False)
            self.m.targets["ac"].set_selected(0)
            self.assertFalse(self.config["switch"])
            self.m.targets["fallback"].set_selected(0)
            self.assertFalse(self.config["rules_enabled"])

    def test_alerts_and_monitor_only(self):
        self.m.apply_buttons["均衡"].emit("clicked")
        self.m.set_monitor_only(True)
        self.m.apply_buttons["安静"].emit("clicked")
        self.apply.assert_called_once_with("均衡")
        self.assertFalse(self.m.supply.get_sensitive())
        for key in modes.ALARMS:
            self.m.switches[key + "_enabled"].set_active(True)
        self.m.thresholds["temp"].set_value(80)
        for value in (80, 79, 78, 80, 77, 80):
            self.m.check_alerts(dict(temp=value, battery=10, ac=True))
        self.assertEqual(self.notify.call_count, 2)
        self.m.check_alerts(dict(gpu=86, battery=15, ac=False))
        self.assertEqual(self.m.alerted, {"temp", "gpu", "battery"})
        self.m.check_alerts(dict(temp=76, gpu=82, battery=18, ac=False))
        self.assertFalse(self.m.alerted)

    def test_invalid_saved_profile_disables_automation_and_keeps_valid_profiles(self):
        raw = dict(
            self.config,
            records=[None],
            switch=True,
            rules_enabled=True,
            alarm="均衡",
            temp_enabled=True,
            profiles=self.saved | {"损坏": {"offsets": 123}},
        )
        checked = profiles.checked_config(raw)
        page = Modes(checked, checked["profiles"], self.changed, self.apply, self.notify)
        self.assertEqual(checked["records"], [])
        self.assertEqual(page.saved, self.saved)
        self.assertFalse(page.supply.get_active())
        self.assertFalse(page.enabled.get_active())
        self.assertEqual(modes._value(page.targets["alarm"]), "")
        self.assertEqual(automation.compile_policy(checked, page.saved), automation.IDLE)
        self.changed.assert_not_called()

    def test_import_single_profile_cancel_overwrite_and_edit(self):
        self.config.update(rules_enabled=True, selected_profile="均衡")
        self.m.set_selection("均衡", False)
        self.m.profile_rows["均衡"].set_expanded(True)
        self.m.refresh()
        before = deepcopy(self.config)
        replacement = dict(epp_value=90, lact_profile="name:外接显卡", offsets={"core": -20})
        window = Adw.Window(content=self.m.profiles, default_width=610, default_height=740)
        self.addCleanup(window.destroy)
        window.present()
        wait()
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "profile.json"
            profiles.store(path, {"profiles": {"均衡": replacement}})
            with patch.object(modes, "_choose", side_effect=lambda *a: a[2](path)):
                self.m._import()
                dialog = window.get_visible_dialog()
                self.assertEqual(dialog.get_default_response(), "cancel")
                dialog.close()
                wait()
                self.assertEqual(self.config, before)
                self.changed.assert_not_called()
                self.m._import()
                dialog = window.get_visible_dialog()
                dialog.emit("response", "ok")
                dialog.close()
                wait()
        self.assertIs(self.config["profiles"], self.saved)
        self.assertEqual(self.config["selected_profile"], "均衡")
        self.assertIn(tr("已选中", "Selected"), self.m.profile_rows["均衡"].get_subtitle())
        self.assertTrue(self.m.profile_rows["均衡"].get_expanded())
        self.assertEqual(self.saved["安静"], before["profiles"]["安静"])
        self.assertEqual(self.m.items, [RULE])
        self.assertTrue(self.m.pause.get_active())
        self.changed.assert_called_once_with()
        d = ProfileDialog(self.m, "均衡")
        self.assertEqual(d.collect(), replacement)
        d.controls.epp.select("performance")
        d.commit()
        self.assertEqual(
            self.saved["均衡"],
            dict(epp="performance", lact_profile="name:外接显卡", offsets={"core": -20}),
        )
        self.apply.assert_not_called()

    def test_import_edit_resume_and_evaluate_overnight_rule(self):
        self.config.update(rules_enabled=True, fallback="安静")
        items = self.m.items
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "settings.json"
            with patch.object(modes, "_choose", side_effect=lambda *a: a[2](path)):
                self.m._export()
                self.saved.clear()
                items.clear()
                self.config.update(rules_enabled=False, fallback="")
                self.m.refresh()
                with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
                    self.m._import()
        self.assertIs(self.m.items, items)
        self.assertIs(self.config["profiles"], self.saved)
        self.assertTrue(self.m.enabled.get_active())
        self.assertFalse(automation.compile_policy(self.config, self.saved)["enabled"])
        profile = ProfileDialog(self.m, "均衡")
        profile.name.set_text("剪辑")
        profile.controls.fields["epp_value"].set_value(111)
        profile.commit()
        rule = RuleDialog(self.m, 0)
        self.assertEqual(rule.collect(), dict(RULE, profile="剪辑"))
        rule.delay.set_value(5)
        rule.commit()
        self.assertFalse(self.m.enabled.get_active())
        with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
            self.m.enabled.set_active(True)
            self.m.pause.set_active(False)
        restored = profiles.checked_config(json.loads(json.dumps(self.config)))
        policy = automation.compile_policy(restored, restored["profiles"])
        automation.check_policy(policy, profiles.validate_saved)
        self.assertTrue(policy["enabled"])
        self.assertEqual(policy["rules"], [dict(RULE, profile="剪辑", delay=5)])
        self.assertEqual(policy["profiles"]["剪辑"], dict(turbo=True, epp_value=111))
        engine = automation.Engine(policy)
        values, programs = dict(ac=True, gpu=78), {"Game.exe"}
        self.assertEqual(engine.evaluate(values, programs, 1439, now=0), (-1, "安静"))
        self.assertEqual(engine.evaluate(values, programs, 0, now=5), (0, "剪辑"))
        self.assertEqual(engine.evaluate(values, programs, 120, now=7205), (-1, "安静"))
        self.m.apply_buttons["剪辑"].emit("clicked")
        self.apply.assert_called_once_with("剪辑")

    def test_backup_restore(self):
        self.config["selected_profile"] = "均衡"
        self.m.set_selection("均衡", False)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "settings.json"
            with patch.object(modes, "_choose", side_effect=lambda *a: a[2](path)):
                self.m._export()
            data = modes._read_backup(path)
            self.assertNotIn("period", data)
            self.assertNotIn("selected_profile", data)
            self.saved.clear()
            with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
                self.m._preview(path)
            self.assertEqual(self.saved, data["profiles"])
            self.assertEqual(self.config["selected_profile"], "均衡")
            self.assertTrue(self.config["auto_paused"])
            self.assertEqual(self.config["period"], 250)
            old = deepcopy(self.config)
            for bad in (
                {"profiles": {"测试": {"pl1": 80, "pl2": 50}}},
                data | {"rules": [dict(RULE, profile="不存在")]},
                data | {"gpu_threshold": 101},
                data | {"unexpected": True},
            ):
                path.write_text(json.dumps(bad))
                with self.assertRaises(ValueError):
                    self.m._preview(path)
                self.assertEqual(self.config, old)
            path.write_text(json.dumps({"profiles": {"导入": {"turbo": False}}}))
            with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
                self.m._preview(path)
            self.assertEqual(len(self.saved), 3)
            profiles.store(path, modes._backup({}, {}))
            with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
                self.m._preview(path)
            self.assertNotIn("selected_profile", self.config)
            self.assertEqual(list(self.m.profile_rows), [""])
            self.m.set_selection("均衡", True)
            self.assertEqual(
                self.m.profile_rows[""].get_title(), tr("尚未保存方案", "No saved profiles")
            )

    def test_capture_replace_cancel_and_confirm(self):
        window = Adw.Window(content=self.m.profiles, default_width=610, default_height=740)
        self.addCleanup(window.destroy)
        self.config.update(rules_enabled=True, fallback="均衡", selected_profile="安静")
        self.m.set_selection("安静", True)
        window.present()
        wait()
        before = deepcopy(self.config)
        for response in ("cancel", "ok"):
            self.m.capture.emit("activated")
            dialog = window.get_visible_dialog()
            picker = dialog.get_extra_child()
            self.assertIsNone(picker.destination())
            picker.entry.set_text("临时名称")
            picker.mode.set_active_name("replace")
            self.assertEqual(picker.destination(), "安静")
            self.assertEqual(picker.pages.get_visible_child_name(), "replace")
            picker.target.set_selected(picker.target.keys.index("均衡"))
            picker.mode.set_active_name("new")
            self.assertEqual(picker.entry.get_text(), "临时名称")
            picker.mode.set_active_name("replace")
            self.assertTrue(dialog.get_response_enabled("save"))
            dialog.emit("response", "save")
            dialog.close()
            wait()
            confirm = window.get_visible_dialog()
            self.assertIn("均衡", confirm.get_body())
            self.assertIn(tr("更新后的方案", "updated profile"), confirm.get_body())
            self.assertEqual(confirm.get_default_response(), "cancel")
            self.assertEqual(self.config, before)
            confirm.emit("response", response)
            confirm.close()
            wait()
            if response == "cancel":
                self.assertEqual(self.config, before)
                self.changed.assert_not_called()
        self.assertEqual(list(self.saved), ["均衡", "安静"])
        self.assertEqual(self.saved["安静"], before["profiles"]["安静"])
        self.assertEqual(self.saved["均衡"], profiles.snapshot(LIVE))
        self.assertEqual(self.config["selected_profile"], "均衡")
        self.assertEqual(self.config["selected_context"], self.saved["均衡"])
        self.assertEqual(self.config["rules"], before["rules"])
        self.assertFalse(self.config.get("auto_paused"))
        for key in ("ac", "dc", "fallback"):
            self.assertEqual(self.config[key], before[key])
        self.apply.assert_not_called()
        self.changed.assert_called_once_with()

    def test_replace_needs_a_destination_and_preserves_active_selection_for_drafts(self):
        window = Adw.Window(content=self.m.profiles, default_width=610, default_height=740)
        self.addCleanup(window.destroy)
        self.config.update(selected_profile="安静")
        window.present()
        wait()
        self.m.save_draft({"pl1": 40})
        dialog = window.get_visible_dialog()
        picker = dialog.get_extra_child()
        picker.mode.set_active_name("replace")
        self.assertFalse(dialog.get_response_enabled("save"))
        self.assertEqual(picker.destination(), "")
        picker.target.set_selected(picker.target.keys.index("均衡"))
        self.assertTrue(dialog.get_response_enabled("save"))
        with patch.object(modes, "_confirm", side_effect=lambda *a: a[4]()):
            dialog.emit("response", "save")
        dialog.close()
        self.assertEqual(self.saved["均衡"]["pl1"], 40)
        self.assertEqual(self.config["selected_profile"], "安静")
        self.assertNotIn("auto_paused", self.config)
        self.apply.assert_not_called()

    def test_profile_edits_preserve_manual_pause_and_rules(self):
        self.config.update(rules_enabled=True, auto_paused=True)
        self.m._store("均衡", {"pl1": 60}, "均衡")
        self.assertTrue(self.config["auto_paused"])
        self.config["auto_paused"] = False
        self.m._store("均衡", {"pl1": 52}, "均衡")
        self.assertFalse(self.config["auto_paused"])
        self.assertEqual(self.m.items[0]["profile"], "均衡")

    def test_replace_same_values_or_changed_target(self):
        self.config.update(rules_enabled=True)
        with patch.object(modes, "_confirm") as confirm:
            self.m._save_snapshot("均衡", deepcopy(self.saved["均衡"]), active=True)
            confirm.call_args.args[4]()
            self.assertNotIn("auto_paused", self.config)
            self.m._save_snapshot("均衡", profiles.snapshot(LIVE), active=True)
            self.saved["均衡"] = {"pl1": 27}
            confirm.call_args.args[4]()
            self.assertEqual(self.saved["均衡"], {"pl1": 27})
            self.changed.assert_called_once_with()

    def test_capture_with_empty_library(self):
        self.saved.clear()
        self.m.refresh()
        window = Adw.Window(content=self.m.profiles)
        self.addCleanup(window.destroy)
        window.present()
        wait()
        self.m.capture.emit("activated")
        dialog = window.get_visible_dialog()
        self.assertIsInstance(dialog.get_extra_child(), Gtk.Entry)
        dialog.get_extra_child().set_text("工作")
        dialog.emit("response", "save")
        dialog.close()
        self.assertEqual(self.saved, {"工作": profiles.snapshot(LIVE)})

    def test_capture_rename_and_cancel_delete(self):
        window = Adw.Window(content=self.m.profiles, default_width=610, default_height=740)
        self.addCleanup(window.destroy)
        window.present()
        wait()
        self.m.capture.emit("activated")
        dialog = window.get_visible_dialog()
        self.assertFalse(dialog.get_response_enabled("save"))
        dialog.get_extra_child().entry.set_text("工作")
        dialog.emit("response", "save")
        dialog.close()
        wait()
        self.assertEqual(self.saved["工作"], profiles.snapshot(LIVE))
        self.assertEqual(self.config["selected_profile"], "工作")
        self.m._name_dialog("均衡")
        dialog = window.get_visible_dialog()
        dialog.get_extra_child().set_text("工作")
        self.assertFalse(dialog.get_response_enabled("save"))
        dialog.get_extra_child().set_text("办公")
        dialog.emit("response", "save")
        dialog.close()
        wait()
        self.assertEqual(self.m.items[0]["profile"], "办公")
        self.assertNotIn("auto_paused", self.config)
        self.m._delete_profile("办公")
        dialog = window.get_visible_dialog()
        self.assertEqual(dialog.get_default_response(), "cancel")
        dialog.close()
        wait()
        self.assertIn("办公", self.saved)
        self.assertEqual(self.changed.call_count, 2)

    def test_render(self):
        style = Adw.StyleManager.get_default()
        self.addCleanup(style.set_color_scheme, style.get_color_scheme())
        window = Adw.Window()
        self.addCleanup(window.destroy)
        self.saved["测" * 24] = {"lact_profile": "name:" + "A" * 170}
        self.m.items[0].update(name="B" * 48, program="C" * 128)
        self.m.refresh()
        self.m.set_selection("测" * 24, True)
        for width, scheme in [(610, Adw.ColorScheme.FORCE_LIGHT), (1150, Adw.ColorScheme.FORCE_DARK)]:
            style.set_color_scheme(scheme)
            window.set_default_size(width, 740)
            for page in (self.m.profiles, self.m.rules):
                window.set_content(page)
                window.present()
                wait()
                self.assertTrue(page.get_mapped())
                self.assertLessEqual(page.get_width(), width)
                self.assertGreater(page.get_width(), 500)
                self.assertEqual(page.get_policy()[0], Gtk.PolicyType.NEVER)
                self.assertLessEqual(page.get_hadjustment().get_upper(), page.get_width() + 1)
        for editor in (RuleDialog(self.m, 0), ProfileDialog(self.m, "均衡")):
            self.assertLessEqual(editor.toolbar.measure(Gtk.Orientation.HORIZONTAL, -1).minimum, 530)
            editor.present(window)
            wait()
            self.assertTrue(editor.get_mapped())
            editor.close()
            wait()


if __name__ == "__main__":
    unittest.main()
