"""以模拟设备和可控的服务响应顺序测试 GTK 客户端会话。"""

import json
import tempfile
import unittest
from collections import deque
from copy import deepcopy
from pathlib import Path
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import automation
import controller
import dell
import firmware
import gtk_session
import hardware
import helper
import profiles
import service
from gtk_controls import Controls
from gtk_dell import DellPage, _default_rgb
from gtk_firmware import FirmwarePage
from gtk_modes import Modes
from gtk_quick import QuickPanel
from i18n import tr


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class SessionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.clock = Mock()
        self.clock.monotonic.return_value = 100
        for module in (service, helper, gtk_session):
            self.enterContext(patch.object(module, "time", self.clock))
        for module in (service, helper):
            self.enterContext(patch.object(module, "Telemetry"))
        self.enterContext(patch.object(service, "Peripherals"))
        self.enterContext(patch.object(helper, "_stopping", False))
        self.cpu = dict(
            pl1=45,
            pl2=70,
            turbo=True,
            epp="balance_performance",
            epp_value=128,
            offsets={"core": 0, "cache": -5},
            locked=["mmio_tau2"],
            mmio_tau2=0.00244,
            mmio_pl1=45,
            mmio_pl2=70,
            ring_min=12,
            ring_max=35,
            min_perf_pct=15,
            max_perf_pct=100,
            ratios=profiles.STOCK.copy(),
        )
        self.device = dict(
            dell_brightness=1,
            dell_profile="balanced",
            dell_thermal="balanced",
            dell_linked=True,
            dell_rgb_available=True,
        )
        self.bios = dict(fw_thermal="Cool", fw_options={"fw_thermal": ["Cool", "Quiet", "Optimized"]})
        for driver, data in ((hardware, self.cpu), (dell, self.device), (firmware, self.bios)):
            self.enterContext(
                patch.object(driver, "read_settings", side_effect=lambda d=data: deepcopy(d))
            )
        self.cpu_write = self.enterContext(
            patch.object(hardware, "apply_settings", side_effect=self.update_cpu)
        )
        self.dell_write = self.enterContext(
            patch.object(dell, "apply_settings", side_effect=self.device.update)
        )
        self.fw_write = self.enterContext(
            patch.object(firmware, "apply_settings", side_effect=self.bios.update)
        )
        self.enterContext(patch.object(firmware, "_rules", return_value=firmware._BASE))
        self.rgb_write = self.enterContext(patch.object(dell, "initialize_rgb"))
        for module in (controller, helper):
            self.enterContext(
                patch.object(
                    module,
                    "lact_values",
                    return_value=dict(lact_profile="auto", lact_profiles=["游戏"]),
                )
            )
        self.power = Mock()
        self.power.status.return_value = {"active": True}
        self.server = service.Service(1001, self.root, power=self.power)
        self.client = object()
        self.server.clients.add(self.client)
        self.requests = deque()
        s = self.s = gtk_session.Session()
        s.init_session(self.root / "settings.json")
        s.sync, s.notify, s.display, s.command = Mock(), Mock(), Mock(), Mock()
        s.shell, s.win = Mock(), Mock()
        s.win.get_visible_dialog.return_value = None
        s.bench = Mock(running=False)
        s.gpu = Mock()
        s.gpu.busy.return_value = s.gpu.has_edits.return_value = False
        s.controls = Controls()
        s.dell = DellPage(s.rgb)
        s.firmware = FirmwarePage(s.write_fw, s.reload, s.notify)
        s.modes = Modes(s.config, s.saved, s.changed, s.profile, s.notify)
        s.modes.on_save = lambda: s.changed(require_save=True)
        s.bridge = Mock(ready=True)
        s.bridge.send.side_effect = self.enqueue
        self.hello()
        self.reply("take_power")
        self.reply("read")
        self.assertTrue(s.available)
        s.bridge.send.reset_mock()
        s.sync.reset_mock()

    def test_scroll_keeps_sampling_and_refreshes_control_changes(self):
        s = self.s
        s.scroll = Mock(tick=1)
        s.quick = None
        sample = self.server.power_reply(op="sample", sample={"load": 38})
        s.receive(sample)
        s.display.assert_called_with({"load": 38})
        s.sync.assert_not_called()
        s.receive(sample | {"power_owner": {"active": False}})
        s.sync.assert_called_once()
        s.receive(sample)
        s.sync.reset_mock()
        s.pending = True
        s.receive(sample)
        s.sync.assert_called_once()
        s.pending = False
        s.quick = Mock()
        s.quick.get_visible.return_value = True
        s.receive(sample)
        self.assertEqual(s.sync.call_count, 2)

    def test_game_and_original_with_identical_settings_keep_distinct_names(self):
        s = self.s
        self.clock.localtime.return_value = Mock(tm_hour=12, tm_min=30)
        s.remember_profile("日常均衡")
        s.saved["游戏模式"] = deepcopy(s.saved["日常均衡"])
        self.server.configure(
            dict(
                enabled=True,
                rules=[dict(profile="游戏模式", program="HTGame.exe")],
                profiles={"游戏模式": s.saved["游戏模式"]},
                fallback="",
                restore_on_exit=True,
            )
        )
        with patch.object(automation, "running", return_value={"HTGame.exe"}) as running:
            self.server.tick(100)
            s.read()
            self.reply("read")
            self.assertEqual(s.selected_profile, "游戏模式")
            self.assertEqual(s.config["selected_profile"], "日常均衡")
            running.return_value = set()
            self.server.tick(101)
            s.read()
            self.reply("read")
        self.assertEqual(s.selected_profile, "日常均衡")
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()

    def test_automatic_switch_notification_and_reconnect(self):
        s = self.s
        self.server.revision = 5
        self.server.active = "游戏模式"
        hello = self.server.power_reply(op="hello", profile_events=True)
        s.receive(hello)
        self.reply("watch_profiles")
        self.reply("take_power")
        self.reply("read")
        s.notify.assert_not_called()
        self.server.revision += 1
        self.server.active = "性能优先"
        self.server.reason = "异环"
        event = self.server.power_reply(op="profile_changed")
        with patch("i18n._language", "zh"):
            s.receive(event)
            s.receive(event)
            s.receive(self.server.power_reply(op="sample", sample={}))
        s.notify.assert_called_once_with("已自动切换至「性能优先」 · 异环", automatic=True)
        s.notify.reset_mock()
        s.lost("offline")
        s.receive(self.server.power_reply(op="hello", profile_events=True))
        s.receive(event)
        s.notify.assert_not_called()

    def test_notification_disabled_and_english_switch(self):
        from service_text import localize_reply

        s = self.s
        s.config["notifications"] = False
        self.server.active = "游戏模式"
        self.server.revision = 1
        s.receive(self.server.power_reply(op="profile_changed"))
        s.config["notifications"] = True
        s.receive(self.server.power_reply(op="profile_changed"))
        s.notify.assert_not_called()
        self.server.revision = 2
        self.server.active = "日常均衡"
        self.server.reason = "默认方案"
        with patch("i18n._language", "en"):
            s.receive(localize_reply(self.server.power_reply(op="profile_changed")))
        s.notify.assert_called_once()
        self.assertIn("Balanced", s.notify.call_args.args[0])
        self.assertIn("Default profile", s.notify.call_args.args[0])
        s.receive({"op": "profile_changed", "service": {"revision": 1, "active": "游戏模式"}})
        self.assertEqual(s.service["active"], "日常均衡")
        s.closing = True
        self.server.revision += 1
        s.receive(self.server.power_reply(op="profile_changed"))
        s.notify.assert_called_once()

    def test_switch_uses_desktop_notification_in_window_and_tray(self):
        from app import Window

        s = self.s
        s.app = Mock()
        s.alerting = False
        for visible in (True, False):
            s.win.get_visible.return_value = visible
            s.app.reset_mock()
            with patch("app.Gio.Notification") as factory:
                Window.notify(s, "异环", automatic=True)
                note = factory.new.return_value
                note.set_body.assert_called_once_with("异环")
                note.set_default_action.assert_called_once_with("app.modes")
                s.app.send_notification.assert_called_once_with("profile-switch", note)
        s.shell.toast.assert_not_called()

    def test_save_cooling_draft_and_snapshot_use_single_mode(self):
        m = self.s.modes
        with patch.object(m, "_name_dialog") as dialog:
            m.save_draft({"dell_profile": "performance"})
            draft = dialog.call_args.kwargs["draft"]
            self.assertEqual(draft["dell_profile"], "performance")
            self.assertNotIn("dell_thermal", draft)
            m.capture_settings(self.device)
            current = dialog.call_args.kwargs["current"]
            self.assertEqual(current["dell_profile"], "balanced")
            self.assertNotIn("dell_thermal", current)

    def update_cpu(self, changes):
        for key, value in changes.items():
            if key == "offsets":
                self.cpu[key].update(value)
            else:
                self.cpu[key] = value

    def hello(self):
        self.s.bridge.ready = True
        self.s.receive(self.server.power_reply(op="hello", protocol=2, memory=[{"mib": 8192}]))

    def enqueue(self, op, **kwargs):
        if not self.s.bridge.ready:
            return False
        self.requests.append(json.loads(service.encode(dict(op=op, **kwargs))))
        return True

    def reply(self, op, *, error=None):
        """从发送队列取出一项，允许在两个响应之间操作客户端。"""
        request = self.requests.popleft()
        self.assertEqual(request["op"], op)
        if error is None:
            payload = self.server.request(self.client, request, self.server.meter)
        else:
            payload = self.server.power_reply(error=error, pending=self.server.owner is self.client)
        self.s.receive(json.loads(service.encode(dict(op=op, **payload))))
        return request

    def saved_config(self):
        return json.loads(self.s.filename.read_text(encoding="utf8"))

    def confirm(self):
        self.s.shell.confirm.assert_called_once()
        accept = self.s.shell.confirm.call_args.args[-1]
        self.s.shell.confirm.reset_mock()
        accept()

    def trial(self, watts=35):
        self.s.controls.fields["pl1"].set_value(watts)
        self.s.apply()
        self.confirm()
        self.reply("apply")
        self.assertTrue(self.s.pending)
        self.assertEqual(self.cpu["pl1"], watts)

    def panel(self):
        self.device.update(dell_fan_cpu=7, dell_fan_gpu=0)
        s = self.s
        s.read()
        self.reply("read")
        s.hardware = {"fans": [{"name": "GPU Fan", "rpm": 2210}, {"name": "CPU Fan", "rpm": 2150}]}
        s.last = {"ac": True, "battery": 88, "cpu_temp": 53, "gpu_temp": 49}
        q = QuickPanel(s)
        self.addCleanup(q.shutdown)
        s.sync.side_effect = lambda: q.refresh() if q.get_visible() else None
        q.toggle(900, 750)
        return q

    def test_tray_custom_list_tracks_profiles_separately_from_default_cards(self):
        q = self.panel()
        s = self.s
        self.assertFalse(q.custom.get_sensitive())
        self.assertFalse(q.custom_buttons)
        for i, name in enumerate(gtk_session.DEFAULTS):
            self.assertIs(q.plans.get_child_at(i % 2, i // 2), q.plan_buttons[name])
        s.saved["游戏"] = {"pl1": 55}
        s.saved["编译"] = {"pl1": 56}
        q.refresh()
        self.assertEqual(list(q.plan_buttons), list(gtk_session.DEFAULTS))
        self.assertEqual(list(q.custom_buttons), ["游戏", "编译"])
        self.assertTrue(q.custom.get_sensitive())
        q.custom.popup()
        with patch.object(q, "is_active", return_value=False):
            q._focus()
        self.assertTrue(q.get_visible())
        q.custom_buttons["游戏"].emit("clicked")
        self.assertFalse(q.custom.get_popover().get_visible())
        self.reply("read")
        self.assertEqual(self.reply("activate_profile")["name"], "游戏")
        self.assertEqual(self.cpu["pl1"], 55)
        self.assertFalse(s.quick_editing)
        self.assertFalse(self.requests)
        del s.saved["游戏"], s.saved["编译"]
        q.refresh()
        self.assertFalse(q.custom.get_sensitive())
        self.assertFalse(q.custom_buttons)

    def test_tray_profile_activates_once_and_keeps_main_window_hidden(self):
        q = self.panel()
        s = self.s
        s.saved["渲染"] = {"pl1": 52, "dell_fan_gpu": 31}
        q.refresh()
        q.custom_buttons["渲染"].emit("clicked")
        q.custom_buttons["渲染"].emit("clicked")
        self.assertFalse(q.custom.get_sensitive())
        self.assertFalse(q.plans.get_sensitive())
        self.reply("read")
        self.assertEqual(self.reply("activate_profile")["name"], "渲染")
        self.assertFalse(s.pending)
        self.assertIsNone(self.server.session.pending)
        self.assertEqual(s.undo, {"pl1": 45, "dell_fan_gpu": 0})
        self.assertFalse(self.requests)
        self.assertEqual(q.custom_name.get_label(), "渲染")
        self.assertTrue(q.custom_buttons["渲染"].has_css_class("selected"))
        self.assertEqual(self.device["dell_fan_gpu"], 31)
        self.assertEqual(self.cpu["pl1"], 52)
        self.assertFalse(s.quick_editing)
        s.win.present.assert_not_called()
        s.shell.confirm.assert_not_called()

    def test_quick_profile_switch_can_finish_after_hiding_panel(self):
        q = self.panel()
        q.plan_buttons["性能优先"].emit("clicked")
        q.set_visible(False)
        self.reply("read")
        self.reply("activate_profile")
        self.assertEqual(self.s.selected_profile, "性能优先")
        self.assertFalse(self.s.pending or self.s.quick_editing)
        q.plan_buttons["日常均衡"].emit("clicked")
        self.assertFalse(self.requests)
        self.s.win.present.assert_not_called()
        self.s.shell.confirm.assert_not_called()

    def test_profile_switch_rechecks_saved_profile_and_recovers_on_error(self):
        q = self.panel()
        s = self.s
        s.saved["游戏"] = {"pl1": 60}
        q.refresh()
        q.custom_buttons["游戏"].emit("clicked")
        s.saved["游戏"]["pl1"] = 56
        self.reply("read")
        self.assertFalse(self.requests)
        q.custom_buttons["游戏"].emit("clicked")
        self.reply("read")
        self.reply("activate_profile", error="无法切换")
        self.reply("read")
        self.assertFalse(s.pending or s.working or self.requests)
        self.assertNotEqual(s.selected_profile, "游戏")
        self.assertFalse(s.undo)
        self.assertTrue(q.plans.get_sensitive())

    def test_quick_panel_cannot_accept_or_cancel_main_window_trial(self):
        q = self.panel()
        self.trial()
        self.assertFalse(q.plans.get_sensitive())
        self.assertFalse(q.restore.get_visible())
        self.assertFalse(q.auto.get_visible())
        q.restore.emit("clicked")
        self.assertFalse(self.requests)
        self.s.finish(False)
        self.reply("revert")

    def test_slider_drag_submits_on_release_and_resets_on_error(self):
        q = self.panel()
        slider = q.scales["dell_fan_cpu"]
        slider.set_state_flags(Gtk.StateFlags.ACTIVE, False)
        for value in (22, 58, 91):
            slider.set_value(value)
        self.assertTrue(self.s.quick_editing)
        self.assertFalse(self.requests)
        slider.unset_state_flags(Gtk.StateFlags.ACTIVE)
        request = self.reply("fan_override", error="未能修改风扇")
        self.assertEqual(request["patch"], {"dell_fan_cpu": 91})
        self.reply("read")
        self.assertEqual(slider.get_value(), 7)
        self.assertFalse(self.s.pending or self.s.quick_editing or self.requests)

    def test_both_fans_auto_sends_one_request(self):
        q = self.panel()
        self.device.update(dell_fan_gpu=28)
        self.s.read()
        self.reply("read")
        q.auto.emit("clicked")
        self.assertEqual(self.reply("fan_override")["patch"], {"dell_fan_cpu": 0, "dell_fan_gpu": 0})
        self.assertFalse(self.requests)

    def test_temporary_fans_allow_switches_and_end_with_a_profile_change(self):
        s = self.s
        self.panel()
        s.adjust_fans({"dell_fan_cpu": 80}, 0)
        self.reply("fan_override")
        self.assertTrue(s.temporary_fans)
        s.maintain(100)
        self.assertFalse(any(x.get("op") == "hold" and x["value"] for x in self.requests))
        s.receive(dict(op="timeout", switching_profile=True, restored=True, fan_override=True))
        self.assertFalse(s.pending)
        self.assertFalse(s.temporary_fans)

    def test_tray_fans_timer_and_renewal_preserve_profile_and_first_readings(self):
        q = self.panel()
        s = self.s
        saved = deepcopy(s.saved)
        self.assertIn("2210", q.readouts["dell_fan_gpu"].get_label())
        self.assertIn("88%", q.summary.get_label())
        q.duration_buttons[1800].set_active(True)
        self.assertFalse(self.requests)
        q.scales["dell_fan_cpu"].set_value(90)
        self.assertEqual(
            self.reply("fan_override"),
            {
                "op": "fan_override",
                "seconds": 1800,
                "patch": {"dell_fan_cpu": 90},
                "expected": {"dell_fan_cpu": 7},
            },
        )
        self.assertTrue(q.restore.get_visible())
        self.assertTrue(s.temporary_fans)
        self.assertTrue(s.pending)
        self.assertFalse(s.available)
        with patch.object(s.modes, "capture_settings") as capture:
            s.capture_profile()
            self.assertEqual(capture.call_args.args[0]["dell_fan_cpu"], 7)
            self.assertTrue(capture.call_args.kwargs["temporary_fans"])
        s.finish(True)
        self.assertFalse(self.requests)
        q.set_visible(False)
        self.assertTrue(s.pending)
        self.assertFalse(s.quick_editing)
        q.toggle()
        self.assertTrue(q.duration_buttons[1800].get_active())
        q.duration_buttons[300].set_active(True)
        self.assertEqual(self.reply("fan_override")["seconds"], 300)
        q.scales["dell_fan_gpu"].set_value(56)
        self.assertEqual(self.reply("fan_override")["seconds"], 300)
        self.assertIn("5:00", s.status_text())
        q.restore.emit("clicked")
        self.reply("revert")
        self.assertFalse(s.pending)
        self.assertFalse(s.temporary_fans)
        self.assertEqual(self.device["dell_fan_cpu"], 7)
        self.assertEqual(self.device["dell_fan_gpu"], 0)
        self.assertEqual(s.saved, saved)
        self.assertEqual(s.undo, {})

    def test_tray_fan_duration_only_and_unlimited_restore(self):
        q = self.panel()
        s = self.s
        self.assertEqual(tuple(q.duration_buttons), (0, 300, 900, 1800))
        self.assertTrue(q.duration_buttons[0].get_active())
        self.assertEqual(q.duration_buttons[0].get_label(), tr("不限时", "No limit"))
        q.duration_buttons[300].set_active(True)
        self.assertFalse(s.quick_editing)
        q.set_visible(False)
        q.toggle()
        self.assertEqual(q.seconds, 0)
        q.scales["dell_fan_gpu"].set_value(42)
        self.assertEqual(self.reply("fan_override")["seconds"], 0)
        self.assertIn(tr("不限时", "until you restore"), q.hint.get_label())
        self.dell_write.reset_mock()
        with patch.object(s, "adjust_fans", wraps=s.adjust_fans) as adjust:
            q.duration_buttons[900].set_active(True)
            adjust.assert_called_once_with({"dell_fan_cpu": 7, "dell_fan_gpu": 42}, 900)
        renewal = self.reply("fan_override")
        self.assertEqual(renewal["patch"], {"dell_fan_gpu": 42})
        self.assertEqual(renewal["expected"], renewal["patch"])
        self.assertEqual(s.fan_duration, 900)
        self.assertIn("15:00", q.hint.get_label())
        self.assertFalse(s.quick_editing)
        q.duration_buttons[0].set_active(True)
        self.assertEqual(self.reply("fan_override")["seconds"], 0)
        self.dell_write.assert_not_called()
        self.assertEqual(s.fan_duration, 0)
        self.assertTrue(s.temporary_fans)
        q.duration_buttons[300].set_active(True)
        self.assertEqual(self.reply("fan_override")["seconds"], 300)
        q.restore.emit("clicked")
        self.reply("revert")
        self.assertFalse(s.pending or s.quick_editing)
        self.assertTrue(q.duration_buttons[0].get_active())
        self.assertEqual(self.device["dell_fan_gpu"], 0)
        self.assertEqual(self.device["dell_fan_cpu"], 7)

    def test_tray_protects_edited_values_locked_fans_and_monitor_only(self):
        q = self.panel()
        s = self.s
        s.saved["游戏"] = {"pl1": 55}
        s.settings["locked"].append("dell_fan_gpu")
        q.refresh()
        self.assertFalse(q.scales["dell_fan_gpu"].get_sensitive())
        q.auto.emit("clicked")
        self.assertEqual(self.reply("fan_override")["patch"], {"dell_fan_cpu": 0})
        q.restore.emit("clicked")
        self.reply("revert")
        for flag in ("monitor", "edited", "lost"):
            s.config["monitor"] = flag == "monitor"
            s.bridge.ready = flag != "lost"
            s.controls.fields["pl1"].set_value(55 if flag == "edited" else 45)
            q.refresh()
            self.assertFalse(q.scales["dell_fan_cpu"].get_sensitive())
            self.assertFalse(q.custom.get_sensitive())
            self.assertFalse(q.duration.get_sensitive())
            q.custom_buttons["游戏"].emit("clicked")
            self.assertFalse(s.quick_editing)
            q.auto.emit("clicked")
            self.assertFalse(self.requests)
        q.set_visible(False)
        self.assertFalse(s.quick_editing)

    def test_tray_fan_errors_and_automatic_recovery(self):
        q = self.panel()
        s = self.s
        q.duration_buttons[300].set_active(True)
        q.scales["dell_fan_cpu"].set_value(70)
        self.reply("fan_override")
        s.receive(
            dict(
                op="fan_override",
                error="风扇不可用",
                pending=True,
                seconds=50,
                fan_override=True,
                recovery_only=True,
            )
        )
        self.assertTrue(s.recovery_only)
        self.assertFalse(q.scales["dell_fan_cpu"].get_sensitive())
        self.assertTrue(q.restore.get_sensitive())
        s.receive(dict(op="timeout", **self.server.recover()))
        self.assertFalse(s.pending or s.temporary_fans)
        self.assertTrue(q.duration_buttons[0].get_active())
        self.assertEqual(q.scales["dell_fan_cpu"].get_value(), 7)
        self.assertFalse(s.quick_editing)

    def test_initial_read_and_profile_recheck(self):
        s = self.s
        self.assertEqual(s.memory, [{"mib": 8192}])
        self.assertNotIn("mmio_tau2", s.startup)
        self.assertNotIn("epp", s.startup)
        s.saved["剪辑"] = {"pl1": 55, "turbo": True, "offsets": {"core": -20}}
        s.profile("剪辑")
        self.assertTrue(s.working)
        s.shell.confirm.assert_not_called()
        self.cpu.update(pl1=42)
        self.reply("read")
        self.assertEqual(s.startup["pl1"], 45)
        self.assertEqual(
            self.reply("activate_profile"),
            dict(
                op="activate_profile",
                name="剪辑",
                patch={"pl1": 55, "offsets": {"core": -20}},
                expected={"pl1": 42, "offsets": {"core": 0}},
            ),
        )
        self.assertFalse(s.pending)
        s.shell.confirm.assert_not_called()
        self.assertFalse(self.requests)
        self.assertTrue(s.available)
        self.assertEqual(s.service["active"], "剪辑")
        self.assertEqual(s.undo, {"pl1": 42, "offsets": {"core": 0}})
        s.undo_change()
        self.reply("read")
        self.confirm()
        self.assertEqual(self.reply("apply")["patch"], s.undo)
        self.assertEqual(self.cpu["offsets"], {"core": 0, "cache": -5})
        s.finish(False)
        self.reply("revert")
        self.assertEqual(self.cpu["pl1"], 55)
        self.assertEqual(self.cpu["offsets"], {"core": -20, "cache": -5})

    def test_selection_on_first_read_and_unmatched_hardware(self):
        s = self.s
        self.assertEqual(s.selected_profile, "日常均衡")
        self.assertTrue(s.profile_applied)
        s.config.pop("selected_profile", None)
        self.cpu.update(epp="default")
        s.read()
        self.reply("read")
        self.assertEqual(s.profile_title, tr("自定义", "Custom"))
        self.assertFalse(s.selected_profile)
        self.assertFalse(s.profile_applied)
        self.assertFalse(self.requests)
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()
        self.cpu.update(epp="performance")
        s.read()
        self.reply("read")
        self.assertEqual(s.selected_profile, "性能优先")
        self.assertTrue(s.profile_applied)

    def test_successful_profile_selection_survives_restart(self):
        s = self.s
        s.saved["静音工作"] = {"pl1": 30}
        s.profile("静音工作")
        self.reply("read")
        self.assertEqual(s.selected_profile, "日常均衡")
        self.reply("activate_profile")
        self.assertEqual(s.selected_profile, "静音工作")
        self.assertTrue(s.profile_applied)
        self.assertFalse(s.pending)
        bridge = s.bridge
        s.init_session(s.filename)
        self.assertEqual(s.config["selected_profile"], "静音工作")
        self.assertFalse(s.profile_applied)
        s.bridge = bridge
        self.hello()
        self.reply("take_power")
        self.reply("read")
        self.assertEqual(s.profile_title, "静音工作")

    def test_capture_reads_applied_settings_and_preserves_draft(self):
        s = self.s
        s.controls.fields["pl1"].set_value(36)
        self.cpu["pl1"] = 48
        with patch.object(s.modes, "capture_settings") as capture:
            s.capture_profile()
            self.reply("read")
            self.assertEqual(capture.call_args.args[0]["pl1"], 48)
            self.assertEqual(s.cpu_changes(), {"pl1": 36})
            self.assertEqual(s.profile_title, tr("自定义", "Custom"))
            s.saved["办公"] = profiles.snapshot(capture.call_args.args[0])
            self.assertEqual(s.profile_title, "办公")
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()

    def test_overwrite_preserves_rule_target_and_survives_restart(self):
        s = self.s
        name = "性能优先"
        s.config.update(switch=True, ac=name)
        s.changed()
        self.reply("configure")
        s.controls.fields["pl1"].set_value(36)
        self.cpu["pl1"] = 48
        with patch.object(s.modes, "_name_dialog") as dialog:
            s.capture_profile()
            self.reply("read")
        current = dialog.call_args.kwargs["current"]
        self.assertEqual(current["pl1"], 48)
        self.assertNotIn("mmio_tau2", current)
        with patch("gtk_modes._confirm") as confirm:
            s.modes._save_snapshot(name, current, active=True)
            confirm.call_args.args[4]()
        self.assertEqual(s.cpu_changes(), {"pl1": 36})
        self.assertFalse(s.config.get("auto_paused"))
        self.assertEqual(s.selected_profile, name)
        self.assertEqual(self.saved_config()["profiles"][name], current)
        policy = self.reply("configure")["policy"]
        self.assertTrue(policy["enabled"])
        self.assertEqual(policy["rules"][0]["profile"], name)
        self.assertEqual(policy["profiles"][name], current)
        restored = gtk_session.Session()
        restored.init_session(s.filename)
        self.assertEqual(restored.saved[name], current)
        self.assertEqual(restored.config["selected_profile"], name)
        self.assertEqual(restored.config["ac"], name)
        self.assertEqual(restored.config["selected_context"], current)
        self.assertTrue(restored.last_policy["enabled"])
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()

    def test_failed_overwrite_keeps_selection_and_published_policy(self):
        s = self.s
        name = "性能优先"
        s.config.update(switch=True, ac=name)
        s.changed()
        self.reply("configure")
        before = deepcopy(s.config)
        policy = deepcopy(s.last_policy)
        s.notify.reset_mock()
        s.bridge.send.reset_mock()
        with patch("gtk_modes._confirm") as confirm:
            s.modes._save_snapshot(name, {"pl1": 48}, active=True)
            with patch.object(profiles, "store", side_effect=OSError("disk full")):
                confirm.call_args.args[4]()
        self.assertEqual(s.config, before)
        self.assertEqual(s.saved, before["profiles"])
        self.assertEqual(s.last_policy, policy)
        self.assertEqual(self.saved_config(), before)
        s.bridge.send.assert_not_called()
        s.notify.assert_called_once()
        self.assertIn("disk full", s.notify.call_args.args[0])

    def test_partial_profile_detects_unrelated_changes_across_restart(self):
        s = self.s
        self.cpu["pl1"] = 65
        s.read()
        self.reply("read")
        self.assertEqual(s.profile_title, tr("自定义", "Custom"))
        bridge = s.bridge
        s.init_session(s.filename)
        s.bridge = bridge
        self.hello()
        self.reply("take_power")
        self.reply("read")
        self.assertEqual(s.profile_title, tr("自定义", "Custom"))
        s.profile("日常均衡")
        self.reply("read")
        self.assertEqual(s.profile_title, tr("日常均衡", "Balanced"))
        self.cpu_write.assert_not_called()
        self.cpu["offsets"]["cache"] = -10
        s.read()
        self.reply("read")
        self.assertEqual(s.profile_title, tr("自定义", "Custom"))

    def test_trial_keeps_name_and_manual_change_becomes_custom(self):
        s = self.s
        self.trial(63)
        self.assertEqual(s.profile_title, tr("日常均衡", "Balanced"))
        self.assertFalse(s.can_capture)
        s.finish(True)
        self.reply("keep")
        self.assertEqual(s.profile_title, tr("自定义", "Custom"))
        self.assertTrue(s.can_capture)

    def test_capture_error_does_not_open_dialog_on_next_read(self):
        s = self.s
        with patch.object(s.modes, "capture_settings") as capture:
            s.capture_profile()
            self.reply("read", error="读取失败")
            s.read()
            self.reply("read")
            capture.assert_not_called()

    def test_profile_already_matched_changes_selection_without_write(self):
        s = self.s
        s.saved["相同功耗"] = {"pl1": 45}
        s.profile("相同功耗")
        self.reply("read")
        self.assertEqual(self.saved_config()["selected_profile"], "相同功耗")
        self.assertTrue(s.profile_applied)
        self.assertFalse(self.requests)
        self.cpu_write.assert_not_called()
        s.shell.confirm.assert_not_called()
        s.saved.clear()
        self.assertEqual(s.selected_profile, "")
        self.assertFalse(s.profile_applied)
        s.saved["高效"] = {"pl1": 36}
        self.assertEqual(s.profile_title, tr("自定义", "Custom"))
        self.assertFalse(s.profile_applied)

    def test_g_mode_and_gpu_profile_updates(self):
        s = self.s
        s.controls.fields["pl1"].set_value(40)
        state = dict(auto_switch=False, current_profile="游戏", profiles={"游戏": {}})
        s.gpu_profiles(state)
        self.assertEqual(s.modes.settings["lact_profile"], "name:游戏")
        self.assertEqual(s.modes.settings["lact_profiles"], ["游戏"])
        s.gpu_profiles(dict(state, auto_switch=True))
        self.assertEqual(s.settings["lact_profile"], "auto")
        self.assertEqual(s.cpu_changes(), {"pl1": 40})
        s.controls.fields["pl1"].set_value(45)
        s.game()
        self.reply("read")
        self.confirm()
        self.assertEqual(
            self.reply("apply")["patch"], {"dell_profile": "performance", "dell_thermal": "performance"}
        )
        s.finish(True)
        self.reply("keep")
        s.game()
        self.assertEqual(s.scheduled, ("", {"dell_profile": "balanced"}))

    def test_blocked_writes_and_conflicts(self):
        s = self.s
        for change in (
            {"pl1": 71},
            {"mmio_pl2": 40},
            {"ring_min": 36},
            {"max_perf_pct": 10},
            {"mmio_tau2": 1},
            {"ratios": [42] * 7 + [43]},
            {"turbo": True},
        ):
            with self.subTest(change=change):
                s.submit(change)
                s.shell.confirm.assert_not_called()
        for obj, key in ((s.config, "monitor"), (s.power_owner, "active")):
            original = obj.get(key, False)
            obj[key] = not original
            self.assertFalse(s.available)
            s.submit({"pl1": 35})
            s.write_fw({"fw_thermal": "Quiet"})
            s.rgb(_default_rgb())
            obj[key] = original
        s.bench.running = True
        s.submit({"pl1": 35})
        s.bench.running = False
        s.gpu.busy.return_value = True
        s.submit({"pl1": 35})
        s.shell.confirm.assert_not_called()
        s.bridge.send.assert_not_called()

    def test_queued_policy_sends_latest_after_ack_and_retries_after_error(self):
        s = self.s
        s.config.update(switch=True, ac="性能优先")
        s.changed()
        first = deepcopy(s.inflight)
        self.assertTrue(first["enabled"])
        self.assertEqual(first["rules"][0]["power"], "ac")
        self.assertEqual(first["profiles"], {"性能优先": s.saved["性能优先"]})
        s.config["ac"] = "日常均衡"
        s.changed()
        s.config["monitor"] = True
        s.changed()
        self.assertEqual(s.inflight, first)
        self.assertEqual(len(self.requests), 1)
        self.assertEqual(self.reply("configure")["policy"], first)
        self.assertEqual(self.reply("configure", error="保存失败")["policy"], automation.IDLE)
        self.assertTrue(self.saved_config()["sync_policy"])
        self.assertEqual(self.saved_config()["ac"], "日常均衡")
        s.notify.assert_called_with("保存失败")
        s.bridge.ready = False
        s.lost("连接中断")
        self.hello()
        self.reply("take_power")
        self.assertEqual(self.reply("configure")["policy"], automation.IDLE)
        self.assertNotIn("sync_policy", self.saved_config())
        self.assertTrue(s.working)
        self.reply("read")
        self.assertFalse(s.available)
        self.assertFalse(self.requests)

    def test_retry_refused_send_and_reload_policy_from_disk(self):
        s = self.s
        s.config.update(switch=True, dc="电池续航")
        with patch.object(s.bridge, "send", return_value=False):
            s.changed()
        self.assertIsNone(s.inflight)
        self.assertTrue(self.saved_config()["sync_policy"])
        self.assertFalse(self.requests)
        s.publish()
        self.assertEqual(self.reply("configure")["policy"], s.last_policy)
        self.assertNotIn("sync_policy", self.saved_config())
        restarted = gtk_session.Session()
        restarted.init_session(s.filename)
        self.assertEqual(restarted.last_policy, self.server.policy)
        self.assertEqual(restarted.last_policy["rules"][0]["profile"], "电池续航")

    def test_disconnect_during_publish_and_scheduled_read(self):
        s = self.s
        s.config.update(switch=True, dc="电池续航")
        s.changed()
        s.profile("性能优先")
        self.assertIsNotNone(s.inflight)
        self.assertIsNotNone(s.scheduled)
        self.requests.clear()
        s.bridge.ready = False
        s.lost("服务已停止")
        self.assertFalse(s.available)
        self.assertFalse(s.working)
        self.assertIsNone(s.scheduled)
        self.assertIsNone(s.inflight)
        self.assertIsNone(s.revision)
        self.assertTrue(self.saved_config()["sync_policy"])
        s.maintain(101)
        self.assertFalse(self.requests)
        self.hello()
        self.reply("take_power")
        self.reply("configure")
        self.reply("read")
        self.assertTrue(s.available)
        self.assertEqual(self.server.policy, s.last_policy)
        s.shell.confirm.assert_not_called()
        self.assertFalse(self.requests)

    def test_automatic_transition_reloads_only_after_edits_end(self):
        s = self.s
        s.config.update(switch=True, ac="性能优先")
        s.changed()
        self.reply("configure")
        self.assertTrue(self.server.transition(0, "性能优先"))
        sample = {"ac": True, "temp": 70}
        s.receive(self.server.power_reply(op="sample", sample=sample))
        s.display.assert_called_once_with(sample)
        s.controls.fields["pl1"].set_value(35)
        s.maintain(100)
        self.assertTrue(self.reply("hold")["value"])
        s.maintain(105.99)
        self.assertFalse(self.requests)
        s.maintain(106)
        self.assertTrue(self.reply("hold")["value"])
        self.assertEqual(s.cpu_changes(), {"pl1": 35})
        s.controls.fields["pl1"].set_value(45)
        s.maintain(107)
        self.assertFalse(self.reply("hold")["value"])
        self.assertTrue(s.working)
        self.reply("read")
        self.assertEqual(s.settings["epp"], "performance")
        self.assertEqual(s.selected_profile, "性能优先")
        self.assertEqual(s.revision, self.server.revision)
        s.maintain(108)
        self.assertFalse(self.requests)

    def test_hold_while_gpu_edit_or_confirmation_dialog_is_open(self):
        s = self.s
        s.gpu.has_edits.return_value = True
        s.maintain(100)
        self.assertTrue(self.reply("hold")["value"])
        s.gpu.has_edits.return_value = False
        s.win.get_visible_dialog.return_value = object()
        s.maintain(101)
        self.assertFalse(self.requests)
        s.win.get_visible_dialog.return_value = None
        s.maintain(102)
        self.assertFalse(self.reply("hold")["value"])

    def test_unsaved_edits_block_restore_undo_profile_and_reload_until_confirmed(self):
        s = self.s
        s.undo = {"pl1": 35}
        s.controls.offsets["cache"].set_value(-15)
        s.undo_change()
        s.restore()
        s.profile("日常均衡")
        s.reload()
        self.assertEqual(s.cpu_changes(), {"offsets": {"cache": -15}})
        s.gpu.reload.assert_not_called()
        s.bridge.send.assert_not_called()
        self.confirm()
        s.gpu.reload.assert_called_once_with()
        self.reply("read")
        self.assertFalse(s.edited())

    def test_reconnect_preserves_drafts_until_explicit_reload(self):
        s = self.s
        s.controls.fields["pl1"].set_value(35)
        s.dell.brightness.select(2)
        s.firmware.controls["fw_thermal"].set_selected(1)
        s.bridge.ready = False
        s.lost("连接中断")
        self.cpu["pl1"] = 50
        self.bios["fw_thermal"] = "Optimized"
        self.hello()
        self.reply("take_power")
        self.reply("read")
        self.assertEqual(s.cpu_changes(), {"pl1": 35, "dell_brightness": 2})
        self.assertEqual(s.firmware.changes(), {"fw_thermal": "Quiet"})
        self.assertEqual(s.settings["pl1"], 45)
        self.assertEqual(s.settings["fw_thermal"], "Cool")
        s.reload()
        self.confirm()
        self.reply("read")
        self.assertFalse(s.edited())
        self.assertEqual(s.settings["pl1"], 50)
        self.assertEqual(s.settings["fw_thermal"], "Optimized")

    def test_processor_and_dell_edits_must_precede_firmware_and_rgb(self):
        s = self.s
        s.firmware.controls["fw_thermal"].set_selected(1)
        for key in ("pl1", "dell_brightness"):
            with self.subTest(key=key):
                if key == "pl1":
                    s.controls.fields["pl1"].set_value(35)
                else:
                    s.dell.brightness.select(2)
                s.rgb(_default_rgb())
                s.write_fw(s.firmware.changes())
                self.assertIn(key, s.cpu_changes())
                self.assertEqual(s.firmware.changes(), {"fw_thermal": "Quiet"})
                s.bridge.send.assert_not_called()
                self.assertFalse(s.working)
                s.controls.load(s.settings)
                s.dell.load(s.settings)

    def test_combined_trial_and_keep_preserve_firmware_edit(self):
        s = self.s
        s.firmware.controls["fw_thermal"].set_selected(1)
        s.dell.brightness.select(2)
        self.trial()
        self.assertEqual(self.device["dell_brightness"], 2)
        self.assertEqual(s.previous, {"pl1": 45, "dell_brightness": 1})
        self.assertEqual(s.firmware.changes(), {"fw_thermal": "Quiet"})
        s.finish(True)
        self.reply("keep")
        self.assertFalse(s.pending)
        self.assertEqual(s.firmware.changes(), {"fw_thermal": "Quiet"})
        s.write_fw(s.firmware.changes())
        self.assertEqual(
            self.reply("firmware"),
            dict(
                op="firmware",
                confirmed=True,
                patch={"fw_thermal": "Quiet"},
                expected={"fw_thermal": "Cool"},
            ),
        )
        self.fw_write.assert_called_once_with({"fw_thermal": "Quiet"})
        self.assertEqual(s.settings["fw_thermal"], "Quiet")
        self.assertFalse(s.edited())

    def test_rgb_initialization_preserves_firmware_draft(self):
        s = self.s
        s.firmware.controls["fw_thermal"].set_selected(1)
        rgb = _default_rgb()
        s.rgb(rgb)
        self.assertEqual(
            self.reply("initialize_rgb"), dict(op="initialize_rgb", confirmed=True, rgb=rgb)
        )
        self.rgb_write.assert_called_once_with(rgb, confirmed=True)
        self.fw_write.assert_not_called()
        self.assertEqual(s.firmware.changes(), {"fw_thermal": "Quiet"})
        self.assertFalse(s.pending)
        self.assertTrue(s.available)

    def test_rgb_readback_retry_preserves_firmware_edit_without_repeating_write(self):
        s = self.s
        s.firmware.controls["fw_thermal"].set_selected(1)
        rgb = _default_rgb()
        s.rgb(rgb)
        with patch.object(service, "full_settings", side_effect=OSError("设备暂时不可用")):
            self.reply("initialize_rgb")
        self.assertTrue(s.working)
        self.reply("read")
        self.rgb_write.assert_called_once_with(rgb, confirmed=True)
        self.assertFalse(self.requests)
        self.assertEqual(s.firmware.changes(), {"fw_thermal": "Quiet"})
        self.assertFalse(s.preserve_fw)
        self.assertFalse(s.preserve_hw)

    def test_deferred_profile_command_runs_once_after_successful_read(self):
        s = self.s
        s.requested = "name:性能优先"
        s.read()
        self.reply("read", error="读取失败")
        s.command.assert_not_called()
        s.read()
        with patch.object(firmware, "read_settings", side_effect=OSError("固件暂时不可用")):
            self.reply("read")
        self.assertEqual(s.settings["fw_thermal"], "Cool")
        self.assertEqual(s.settings["fw_options"], self.bios["fw_options"])
        self.assertFalse(s.requested)
        s.read()
        self.reply("read")
        s.command.assert_called_once_with("name:性能优先")

    def test_timeout_restores_cpu_and_refreshes_firmware_for_next_write(self):
        s = self.s
        self.trial()
        self.assertEqual(s.deadline, 100 + helper.TIMEOUT)
        self.assertIn("25", s.status_text())
        self.bios["fw_thermal"] = "Optimized"
        self.clock.monotonic.return_value = s.deadline
        s.finish(True)
        self.assertFalse(self.requests)
        s.receive(dict(op="timeout", **self.server.recover()))
        self.assertFalse(s.pending)
        self.assertTrue(s.available)
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertEqual(s.controls.fields["pl1"].get_value(), 45)
        self.assertEqual(s.settings["fw_thermal"], "Optimized")
        s.firmware.controls["fw_thermal"].set_selected(1)
        s.write_fw(s.firmware.changes())
        self.assertEqual(self.reply("firmware")["expected"], {"fw_thermal": "Optimized"})
        self.assertFalse(s.undo)

    def test_timeout_keeps_external_change_and_updates_form(self):
        s = self.s
        self.trial()
        self.cpu["pl1"] = 39
        self.clock.monotonic.return_value = s.deadline
        s.receive(dict(op="timeout", **self.server.recover()))
        self.assertTrue(s.available)
        self.assertEqual(s.controls.fields["pl1"].get_value(), 39)
        self.assertEqual(s.settings["pl1"], 39)
        self.assertFalse(s.edited())
        self.assertIn("外部", s.notify.call_args.args[0])
        self.cpu_write.assert_called_once_with({"pl1": 35})

    def test_late_keep_requests_fresh_settings_after_service_rollback(self):
        s = self.s
        self.trial()
        self.clock.monotonic.return_value = s.deadline - 0.1
        s.finish(True)
        self.clock.monotonic.return_value = s.deadline
        self.failed_reply("keep", ValueError, "超时")
        self.assertFalse(s.pending)
        self.assertTrue(s.working)
        self.reply("read")
        self.assertEqual(s.settings["pl1"], 45)
        self.assertFalse(s.undo)
        self.assertTrue(s.available)

    def failed_reply(self, op, error_type, message):
        request = self.requests.popleft()
        self.assertEqual(request["op"], op)
        with self.assertRaisesRegex(error_type, message) as failure:
            self.server.request(self.client, request, self.server.meter)
        self.s.receive(
            self.server.power_reply(
                op=op, error=str(failure.exception), pending=self.server.owner is self.client
            )
        )

    def test_external_change_between_confirmation_and_write_is_rejected(self):
        s = self.s
        s.controls.fields["pl1"].set_value(35)
        s.apply()
        self.cpu["pl1"] = 50
        self.confirm()
        self.failed_reply("apply", ValueError, "已有变化")
        self.cpu_write.assert_not_called()
        self.assertFalse(s.pending)
        self.assertFalse(s.working)
        self.assertEqual(s.cpu_changes(), {"pl1": 35})
        self.assertIn("重新读取", s.notify.call_args.args[0])

    def test_failed_rollback_only_allows_retry(self):
        s = self.s
        self.trial()
        self.cpu_write.side_effect = OSError("暂时无法恢复")
        s.finish(False)
        self.failed_reply("revert", OSError, "暂时无法恢复")
        self.assertTrue(s.pending)
        self.assertTrue(s.recovery_only)
        self.assertFalse(s.working)
        s.finish(True)
        self.assertFalse(self.requests)
        self.cpu_write.side_effect = self.update_cpu
        s.finish(False)
        self.reply("revert")
        self.assertFalse(s.pending)
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertTrue(s.available)

    def test_service_shutdown_recovers_trial_and_discards_client_confirmation(self):
        s = self.s
        self.trial()
        s.finish(True)
        self.server.stopping = True
        self.failed_reply("keep", RuntimeError, "服务正在退出")
        self.assertTrue(s.recovery_only)
        self.assertTrue(self.server.recover()["restored"])
        self.assertEqual(self.cpu["pl1"], 45)
        s.bridge.ready = False
        s.lost("服务已停止")
        self.assertFalse(s.pending)
        self.assertFalse(s.recovery_only)
        self.assertFalse(s.available)
        self.assertFalse(s.undo)
        s.finish(True)
        s.finish(False)
        self.assertFalse(self.requests)

    def test_closing_ignores_incoming_messages_and_delayed_confirmation(self):
        s = self.s
        s.submit({"pl1": 35})
        previous = deepcopy(s.settings)
        s.closing = True
        s.receive(dict(op="read", settings={"pl1": 55}))
        s.receive(dict(op="sample", sample={"ac": False}))
        s.lost("连接中断")
        s.changed()
        self.confirm()
        self.assertEqual(s.settings, previous)
        s.display.assert_not_called()
        s.sync.assert_not_called()
        s.bridge.send.assert_not_called()
        self.assertFalse(s.available)

    def test_closing_blocks_window_activation_and_late_gpu_callbacks(self):
        s = self.s
        s.controls.fields["pl1"].set_value(40)
        s.reload()
        s.closing = True
        self.confirm()
        s.profile("日常均衡")
        s.gpu_profiles(dict(auto_switch=False, current_profile="游戏", profiles={"游戏": {}}))
        s.win.present.assert_not_called()
        s.gpu.reload.assert_not_called()
        self.assertEqual(s.settings["lact_profile"], "auto")
        self.assertEqual(s.modes.settings["lact_profile"], "auto")
        s.bridge.send.assert_not_called()

    def test_closing_blocks_new_requests_and_policy_updates(self):
        s = self.s
        s.config.update(sync_policy=True)
        s.closing = True
        s.bench.running = True
        s.publish()
        s.maintain(100)
        s.reload()
        s.read()
        s.request("read")
        s.pending = True
        s.finish(False)
        s.bridge.send.assert_not_called()
        s.gpu.reload.assert_not_called()

    def test_failed_power_takeover_disables_manual_writes(self):
        s = self.s
        s.receive(dict(op="take_power", error="电源服务不可用"))
        self.assertFalse(s.available)
        self.assertIn("电源服务不可用", s.status_text())
        s.submit({"pl1": 35})
        s.write_fw({"fw_thermal": "Quiet"})
        s.rgb(_default_rgb())
        s.shell.confirm.assert_not_called()
        s.bridge.send.assert_not_called()
        s.receive(self.server.power_reply(op="status"))
        self.assertTrue(s.available)

    def test_unclean_launch_persists_pause_and_sends_idle(self):
        s = self.s
        s.config.update(switch=True, ac="性能优先", unclean=True, safe=True)
        s.save()
        filename = s.filename
        bridge = s.bridge
        s.init_session(filename)
        s.bridge = bridge
        self.assertTrue(s.safe_start)
        self.assertTrue(s.config["auto_paused"])
        self.hello()
        self.reply("take_power")
        self.assertEqual(self.reply("configure")["policy"], automation.IDLE)
        self.reply("read")
        self.assertTrue(self.saved_config()["auto_paused"])
        self.assertFalse(self.saved_config().get("sync_policy"))
        self.assertEqual(s.config["ac"], "性能优先")

    def test_client_save_failure_leaves_previous_settings_intact(self):
        s = self.s
        s.save()
        before = self.saved_config()
        s.config["period"] = 250
        with patch.object(profiles, "store", side_effect=OSError("没有写入权限")):
            s.changed()
        self.assertIn("没有写入权限", s.notify.call_args.args[0])
        self.assertEqual(self.saved_config(), before)
        s.save()
        self.assertEqual(self.saved_config()["period"], 250)
        s.bridge.send.assert_not_called()

    def test_unreadable_config_is_preserved(self):
        s = self.s
        path = s.filename
        path.write_text('{"profiles":', encoding="utf8")
        s.init_session(path)
        self.assertTrue(s.save_error)
        s.config["monitor"] = True
        s.changed()
        self.assertEqual(path.read_text(encoding="utf8"), '{"profiles":')


if __name__ == "__main__":
    unittest.main()
