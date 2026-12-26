"""使用模拟设备、时钟和客户端测试 CorePilot 的规则及系统服务。"""

import asyncio
import json
import struct
import subprocess
import tempfile
import threading
import unittest
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, call, patch

import automation
import controller
import dell
import firmware
import hardware
import helper
import lact_client
import service
from automation import running

FAN_CPU = "dell_fan_cpu"
FAN_GPU = "dell_fan_gpu"


class MemoryInventoryTests(unittest.TestCase):
    def test_board_read_preserves_available_information(self):
        timing = {"source": "intel_memory_controller", "channels": [{"tcl": 22}]}
        with (
            patch.object(service.board_inventory, "read", return_value={"modules": []}),
            patch.object(service.memory_timing, "read", return_value=timing),
        ):
            self.assertEqual(service.read_board(), {"modules": [], "memory_timing": timing})
        with (
            patch.object(service.board_inventory, "read", return_value={"modules": []}),
            patch.object(service.memory_timing, "read", side_effect=OSError("unavailable")),
            self.assertLogs(level="ERROR"),
        ):
            self.assertEqual(service.read_board(), {"modules": []})


def policy(*rules, fallback=""):
    return dict(
        enabled=True,
        rules=list(rules),
        profiles={"性能": {"pl1": 60}, "节能": {"pl1": 25}},
        fallback=fallback,
    )


class AutomationTests(unittest.TestCase):
    def test_full_custom_rule_list_with_supply_and_alarms(self):
        custom = [dict(profile="性能", program=f"game{i}") for i in range(128)]
        config = dict(
            rules_enabled=True,
            rules=custom,
            alarm="节能",
            temp_enabled=True,
            gpu_enabled=True,
            battery_enabled=True,
            switch=True,
            ac="性能",
            dc="节能",
        )
        for monitor in (False, True):
            with self.subTest(monitor=monitor):
                compiled = automation.compile_policy(
                    dict(config, monitor=monitor), policy()["profiles"]
                )
                automation.check_policy(compiled, controller.validate)
                self.assertEqual(compiled["enabled"], not monitor)
                if not monitor:
                    self.assertEqual(compiled["rules"][3:-2], custom)
                    self.assertEqual([r["power"] for r in compiled["rules"][-2:]], ["ac", "dc"])

    def test_alarm_then_ordered_rules_then_supply_then_fallback(self):
        saved = {
            name: {"pl1": i}
            for i, name in enumerate(("保护", "游戏", "计算", "交流", "电池", "均衡", "闲置"), 20)
        }
        config = dict(
            alarm="保护",
            temp_enabled=True,
            gpu_enabled=True,
            battery_enabled=True,
            rules_enabled=True,
            rules=[
                dict(profile="闲置", power="ac", enabled=False),
                dict(profile="游戏", program="game"),
                dict(profile="计算", metric="load", threshold=70),
            ],
            switch=True,
            ac="交流",
            dc="电池",
            fallback="均衡",
        )
        compiled = automation.compile_policy(config, saved)
        automation.check_policy(compiled, controller.validate)
        self.assertTrue(compiled["enabled"])
        self.assertNotIn("闲置", compiled["profiles"])
        engine = automation.Engine(compiled)
        for now, (values, programs, name) in enumerate(
            [
                (dict(temp=90, ac=True, load=80), {"game"}, "保护"),
                (dict(ac=True, load=80, battery=10), {"game"}, "游戏"),
                (dict(ac=True, load=70), set(), "计算"),
                (dict(ac=True), set(), "交流"),
                (dict(ac=False, battery=15), set(), "保护"),
                (dict(ac=False, battery=18), set(), "电池"),
                (dict(gpu=85), set(), "保护"),
                ({}, set(), "均衡"),
            ]
        ):
            with self.subTest(name=name):
                self.assertEqual(engine.evaluate(values, programs, 0, now)[1], name)
        for flag in ("auto_paused", "monitor"):
            self.assertFalse(automation.compile_policy({**config, flag: True}, saved)["enabled"])

    def test_delay_resets_on_interruption_and_margin_ends_at_boundary(self):
        rule = dict(profile="性能", metric="temp", threshold=80, margin=3, delay=5)
        engine = automation.Engine(policy(rule, fallback="节能"))
        for now, temp, result in (
            (0, 81, (-1, "节能")),
            (4, 79, None),
            (5, 80, None),
            (9, 81, None),
            (10, 80, (0, "性能")),
            (11, 78, None),
            (12, 77, (-1, "节能")),
            (13, 79, None),
        ):
            with self.subTest(now=now):
                self.assertEqual(engine.evaluate({"temp": temp}, set(), 0, now), result)

    def test_combined_conditions_across_midnight(self):
        rule = dict(
            profile="节能",
            power="dc",
            program="game",
            start=1380,
            end=60,
            metric="battery",
            high=False,
            threshold=15,
            margin=3,
        )
        automation.check_rule(rule)
        for minute, ac, programs, value, matches in (
            (1380, False, {"game"}, 15, True),
            (59, False, {"game"}, 17, True),
            (60, False, {"game"}, 15, False),
            (1379, False, {"game"}, 15, False),
            (0, None, {"game"}, 10, False),
            (0, False, set(), 10, False),
            (0, False, {"game"}, 18, False),
            (0, False, {"game"}, None, False),
            (0, False, {"game"}, float("nan"), False),
        ):
            with self.subTest(minute=minute, value=value, ac=ac, programs=programs):
                self.assertEqual(
                    automation.matches(rule, dict(ac=ac, battery=value), programs, minute, True),
                    matches,
                )

    def test_invalid_rules_or_profiles_are_rejected(self):
        for bad in (
            dict(profile="性能"),
            dict(profile="未知", power="ac"),
            dict(profile="性能", program="/bin/game"),
            dict(profile="性能", start=1, end=1),
            dict(profile="性能", metric="load", threshold=101),
            dict(profile="性能", power="ac", delay=True),
            dict(profile="性能", power="ac", extra=True),
        ):
            with self.subTest(rule=bad), self.assertRaises(ValueError):
                automation.check_policy(policy(bad), controller.validate)
        for invalid in (
            policy(fallback="未知"),
            dict(policy(), profiles={"固件": {"fw_thermal": "Cool"}}),
        ):
            with self.assertRaises(ValueError):
                automation.check_policy(invalid, controller.validate)


class SimulatedDevices(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(controller.gpu_target, "read", return_value=None))
        self.restore_gpu_temp = self.enterContext(patch.object(service.gpu_target, "restore"))
        self.restore_boost = self.enterContext(patch.object(service.gpu_boost, "restore"))
        self.enterContext(patch.object(service.gpu_boost, "read", return_value=None))
        self.identity = self.enterContext(
            patch.object(controller, "os", environ={"COREPILOT_UID": "1001"})
        )
        self.identity.geteuid.return_value = 1001
        self.account = self.enterContext(patch.object(controller, "pwd"))
        self.account.getpwuid.return_value = SimpleNamespace(pw_uid=1001, pw_gid=1002)
        self.worker = self.enterContext(patch.object(controller.subprocess, "run"))
        self.enterContext(patch.object(controller, "_client_path", return_value="/mock/lact_client.py"))
        self.cpu = {"pl1": 45, "turbo": True, "locked": [], "offsets": {"core": 0, "cache": -5}}
        self.device = {"dell_brightness": 1, "dell_locked": []}
        self.bios = {"fw_thermal": "Optimized", "fw_options": {"fw_thermal": ["Optimized", "Cool"]}}
        self.cpu_read = self.enterContext(
            patch.object(hardware, "read_settings", side_effect=lambda: deepcopy(self.cpu))
        )
        self.dell_read = self.enterContext(
            patch.object(dell, "read_settings", side_effect=lambda: deepcopy(self.device))
        )
        self.lact_read = self.enterContext(
            patch.object(
                lact_client,
                "list_profiles",
                return_value={
                    "auto_switch": False,
                    "current_profile": None,
                    "profiles": ["Game"],
                },
            )
        )
        self.fw_read = self.enterContext(
            patch.object(firmware, "read_settings", side_effect=lambda: deepcopy(self.bios))
        )
        self.enterContext(patch.object(firmware, "_rules", return_value=firmware._BASE))
        self.cpu_write = self.enterContext(
            patch.object(hardware, "apply_settings", side_effect=self.update_cpu)
        )
        self.dell_write = self.enterContext(
            patch.object(dell, "apply_settings", side_effect=self.device.update)
        )
        self.lact_write = self.enterContext(patch.object(lact_client, "set_profile"))
        self.fw_write = self.enterContext(
            patch.object(firmware, "apply_settings", side_effect=self.bios.update)
        )
        self.rgb_write = self.enterContext(patch.object(dell, "initialize_rgb"))
        self.writes = Mock()
        for name in ("cpu", "dell", "lact", "fw", "rgb"):
            self.writes.attach_mock(getattr(self, name + "_write"), name)

    def update_cpu(self, changes):
        for key, value in changes.items():
            if key == "offsets":
                self.cpu[key].update(value)
            else:
                self.cpu[key] = value


class ControllerTests(SimulatedDevices):
    def test_read_merges_locks_and_preserves_cpu_when_optional_devices_fail(self):
        self.cpu["locked"] = ["turbo"]
        self.device.update(dell_locked=["dell_brightness"], pl1=99)
        result = controller.read_settings()
        self.assertEqual(result["locked"], ["turbo", "dell_brightness"])
        self.assertEqual(result["pl1"], 45)
        self.assertEqual(result["lact_profiles"], ["Game"])
        self.dell_read.side_effect = OSError("Dell unavailable")
        self.lact_read.side_effect = RuntimeError("LACT unavailable")
        result = controller.read_settings()
        self.assertEqual(result["locked"], ["turbo"])
        self.assertEqual(result["dell_warnings"], ["Dell unavailable"])
        self.assertEqual(result["lact_error"], "LACT unavailable")

    def test_lact_profile_modes(self):
        for active, auto, token, target in (
            ("Game", False, "name:Game", "Game"),
            ("Game", True, "auto", None),
            (None, False, "default", None),
        ):
            with self.subTest(token=token):
                self.lact_read.return_value.update(auto_switch=auto, current_profile=active)
                self.assertEqual(controller.read_settings()["lact_profile"], token)
                controller.apply_settings({"lact_profile": token})
                self.lact_write.assert_called_with(target, auto_switch=auto)
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()

    def test_invalid_or_unavailable_group_prevents_writes(self):
        for invalid in (
            {},
            {"pl1": 151},
            {"lact_profile": "name:"},
            {"lact_profile": "name:a\n"},
            {"dell_brightness": 3},
            {"fw_thermal": "Cool"},
            {"initialize_rgb": True},
        ):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                controller.apply_settings(invalid)
        self.cpu["locked"] = ["pl1"]
        with self.assertRaises(RuntimeError):
            controller.apply_settings({"pl1": 40, "dell_brightness": 2})
        self.cpu["locked"] = []
        with self.assertRaises(ValueError):
            controller.apply_settings({"pl1": 40, "lact_profile": "name:Missing"})
        self.cpu["pl1"] = 999
        with self.assertRaises(ValueError):
            controller.apply_settings({"pl1": 40, "dell_brightness": 2})
        self.cpu["pl1"] = 45
        self.lact_read.side_effect = OSError("offline")
        with self.assertRaises(RuntimeError):
            controller.apply_settings({"pl1": 40, "lact_profile": "auto"})
        self.assertEqual(self.writes.mock_calls, [])

    def test_privileged_service_uses_configured_user_for_lact(self):
        self.identity.geteuid.return_value = 0
        self.worker.return_value.stdout = json.dumps(
            dict(profiles=["Game"], current_profile="Game", auto_switch=False)
        ).encode()
        result = controller.lact_values("name:Game")
        self.assertEqual(result["lact_profile"], "name:Game")
        args = self.worker.call_args.kwargs
        self.assertEqual((args["user"], args["group"], args["extra_groups"]), (1001, 1002, []))
        self.assertEqual(json.loads(args["input"]), "name:Game")
        self.assertGreater(args["timeout"], 0)
        self.lact_read.assert_not_called()
        self.lact_write.assert_not_called()

    def test_lact_worker_rejects_invalid_identity_and_reports_timeout(self):
        self.identity.geteuid.return_value = 0
        for uid in ("", "0", "-1", "user"):
            self.identity.environ["COREPILOT_UID"] = uid
            with self.subTest(uid=uid), self.assertRaises(PermissionError):
                controller.lact_values()
        self.worker.assert_not_called()
        self.identity.environ["COREPILOT_UID"] = "1001"
        self.worker.side_effect = subprocess.TimeoutExpired("LACT", 6)
        with self.assertRaisesRegex(RuntimeError, "超时"):
            controller.lact_values()
        self.assertEqual(self.writes.mock_calls, [])

    def test_lact_readback_mismatch_restores_previous_profile(self):
        with self.assertRaisesRegex(RuntimeError, "回读"):
            controller.apply_settings({"lact_profile": "name:Game"})
        self.assertEqual(
            self.lact_write.call_args_list,
            [call("Game", auto_switch=False), call(None, auto_switch=False)],
        )

    def test_lact_failure_restores_each_group_in_reverse_order(self):
        self.lact_write.side_effect = [RuntimeError("LACT failed"), None]
        with self.assertRaisesRegex(RuntimeError, "LACT failed"):
            controller.apply_settings(
                {"dell_brightness": 2, "offsets": {"core": -10}, "lact_profile": "name:Game"}
            )
        self.assertEqual(
            self.writes.mock_calls,
            [
                call.dell({"dell_brightness": 2}),
                call.cpu({"offsets": {"core": -10}}),
                call.lact("Game", auto_switch=False),
                call.lact(None, auto_switch=False),
                call.cpu({"offsets": {"core": 0}}),
                call.dell({"dell_brightness": 1}),
            ],
        )
        self.assertEqual(self.cpu["offsets"], {"core": 0, "cache": -5})
        self.assertEqual(self.device["dell_brightness"], 1)

    def test_rollback_continues_and_reports_failures(self):
        self.lact_write.side_effect = [RuntimeError("apply"), OSError("restore LACT")]
        self.cpu_write.side_effect = [None, RuntimeError("restore CPU")]
        with self.assertRaisesRegex(
            controller.RestoreError, "apply.*restore LACT.*restore CPU"
        ) as failure:
            controller.apply_settings({"pl1": 50, "dell_brightness": 2, "lact_profile": "auto"})
        self.assertEqual(failure.exception.pending, {"lact_profile": "default", "pl1": 45})
        self.assertEqual(self.device["dell_brightness"], 1)


class ServiceTests(SimulatedDevices):
    def setUp(self):
        super().setUp()
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(helper, "Telemetry"))
        self.board = self.enterContext(patch.object(service.board_inventory, "read", return_value={}))
        self.enterContext(patch.object(helper, "memory_info", return_value=[]))
        self.enterContext(patch.object(helper, "_stopping", False))
        self.enterContext(patch.object(service, "Telemetry"))
        self.enterContext(patch.object(service, "Peripherals"))
        self.running = self.enterContext(patch.object(automation, "running", return_value=set()))
        self.clock = self.enterContext(patch.object(service, "time"))
        self.enterContext(patch.object(helper, "time", self.clock))
        self.clock.monotonic.return_value = 100
        self.clock.localtime.return_value = SimpleNamespace(tm_hour=9, tm_min=0)
        self.app = service.Service(
            1001, self.root, power=service.PowerOwner(self.root, self.root, Mock())
        )
        self.app.power._status = (True, "CorePilot")
        self.app.power.command.side_effect = lambda *args: (
            f"Id={args[-1]}\nLoadState=not-found\nActiveState=inactive"
        )
        self.app.meter.sample.return_value = {"ac": True}
        self.meter = Mock()
        self.meter.sample.return_value = {"load": 24}
        self.first = Mock()
        self.second = Mock()
        self.device.update({FAN_CPU: 10, FAN_GPU: 20})
        self.override = dict(
            op="fan_override", patch={FAN_CPU: 80}, expected={FAN_CPU: 10}, seconds=300
        )
        self.apply = dict(op="apply", name="节能", patch={"pl1": 25}, expected={"pl1": 45})
        self.fw = dict(
            op="firmware", patch={"fw_thermal": "Cool"}, expected={"fw_thermal": "Optimized"}
        )
        zone = dict(effect="static", color="#336699", color2="#000000", duration=500)
        self.rgb = dict(
            op="initialize_rgb", rgb=dict(brightness=50, zones=[zone.copy() for _ in range(4)])
        )

    def request(self, client, **msg):
        return self.app.request(client, msg, self.meter)

    def take_power(self, client):
        self.app.clients.add(client)
        self.assertTrue(self.request(client, op="take_power")["power_owner"]["active"])

    def test_profile_switch_is_verified_and_persists_without_a_trial(self):
        self.take_power(self.first)
        reply = self.request(self.first, **dict(self.apply, op="activate_profile"))
        self.assertEqual(reply["previous"], {"pl1": 45})
        self.assertTrue(reply["kept"])
        self.assertNotIn("seconds", reply)
        self.assertEqual(reply["service"]["active"], "节能")
        self.assertEqual(reply["settings"]["pl1"], 25)
        self.assertIsNone(self.app.owner)
        self.assertIsNone(self.app.session.pending)
        self.assertIsNone(self.app.session.deadline)
        self.clock.monotonic.return_value += 60
        self.watch_once()
        self.assertEqual(self.cpu["pl1"], 25)
        self.assertEqual(self.app.revision, 1)

    def test_direct_profile_requires_power_fresh_values_and_no_existing_trial(self):
        request = dict(self.apply, op="activate_profile")
        with self.assertRaises(PermissionError):
            self.request(self.first, **request)
        self.take_power(self.first)
        for changes in (dict(name=" "), dict(expected={"pl1": 32}), dict(confirmed=True)):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.request(self.first, **(request | changes))
        self.cpu_write.assert_not_called()
        self.request(self.first, **self.apply)
        with self.assertRaises(RuntimeError):
            self.request(self.first, **request)
        self.assertIs(self.app.owner, self.first)
        self.request(self.first, op="revert")
        self.assertEqual(self.cpu["pl1"], 45)

    def test_direct_profile_readback_failure_restores_previous_settings(self):
        self.take_power(self.first)

        def select(name, *, auto_switch):
            self.lact_read.return_value.update(current_profile=name, auto_switch=auto_switch)

        self.lact_write.side_effect = select
        with (
            patch.object(helper, "lact_values", return_value={"lact_profile": "default"}),
            self.assertRaisesRegex(ValueError, "显卡方案"),
        ):
            self.request(
                self.first,
                op="activate_profile",
                name="游戏",
                patch={"pl1": 60, "lact_profile": "name:Game"},
                expected={"pl1": 45, "lact_profile": "default"},
            )
        self.assertEqual(self.cpu["pl1"], 45)
        self.lact_write.assert_called_with(None, auto_switch=False)
        self.assertIsNone(self.app.owner)
        self.assertIsNone(self.app.session.pending)
        self.assertEqual(self.app.revision, 0)

    def program_rules(self, *others):
        rules = policy(dict(name="异环", profile="性能", program="HTGame.exe", delay=3), *others)
        rules["profiles"]["性能"].update({FAN_CPU: 100, FAN_GPU: 100})
        self.app.configure(rules | {"restore_on_exit": True})
        self.app.active = "日常均衡"
        self.running.return_value = {"HTGame.exe"}
        self.app.tick(100)
        self.assertEqual(self.app.active, "日常均衡")
        self.app.tick(103)
        self.assertEqual(self.app.active, "性能")
        self.assertTrue(self.app.status()["program_active"])

    def test_last_game_releases_unlimited_fans_and_returns_to_original_profile(self):
        self.take_power(self.first)
        self.first.is_closing.return_value = False
        self.program_rules(dict(name="生化危机", profile="性能", program="re9.exe", delay=3))
        self.request(self.first, **dict(self.override, expected={FAN_CPU: 100}, seconds=0))
        self.assertFalse(self.app.status()["held"])
        self.running.return_value = {"re9.exe"}
        for now in (104, 105, 107):
            self.app.tick(now)
            self.assertEqual((self.cpu["pl1"], self.device[FAN_CPU]), (60, 80))
        self.running.return_value = set()
        self.app.tick(108)
        self.assertIsNone(self.app.owner)
        self.assertFalse(self.app.status()["program_active"])
        self.assertEqual(self.app.active, "日常均衡")
        self.assertEqual((self.cpu["pl1"], self.device[FAN_CPU], self.device[FAN_GPU]), (45, 10, 20))
        message = json.loads(self.first.write.call_args.args[0])
        self.assertTrue(message["switching_profile"])
        self.assertEqual(message["op"], "timeout")

    def test_unlimited_fans_do_not_block_program_entry(self):
        self.take_power(self.first)
        self.request(self.first, **dict(self.override, seconds=0))
        self.program_rules()
        self.assertEqual(self.device[FAN_CPU], 100)
        self.running.return_value = set()
        self.app.tick(104)
        self.assertEqual(self.device[FAN_CPU], 10)

    def test_exit_restores_unrelated_fields_and_honors_other_rules(self):
        self.app.meter.sample.return_value = {"ac": True}
        self.program_rules(dict(name="电池", profile="节能", power="dc"))
        self.device[FAN_GPU] = 72
        self.app.meter.sample.return_value = {"ac": False}
        self.running.return_value = set()
        self.app.tick(104)
        self.assertEqual(self.app.active, "节能")
        self.assertEqual((self.cpu["pl1"], self.device[FAN_CPU], self.device[FAN_GPU]), (25, 10, 72))
        self.assertIn(FAN_GPU, self.app.issue)

    def test_program_state_survives_service_restart_and_failed_restore(self):
        self.app.program_path = self.root / "program-1001.json"
        self.program_rules()
        resumed = service.Service(1001, self.root, power=self.app.power, runtime=self.root)
        self.running.return_value = set()
        with patch.object(controller, "read_settings", side_effect=OSError("busy")):
            resumed.tick(110)
        self.assertTrue(resumed.program_path.exists())
        self.assertIn("busy", resumed.issue)
        resumed.tick(141)
        self.assertFalse(resumed.program_path.exists())
        self.assertEqual((resumed.active, self.cpu["pl1"]), ("日常均衡", 45))

    def test_publishing_game_rule_while_game_runs_waits_without_applying_fallback(self):
        rules = policy(
            dict(name="异环", profile="性能", program="HTGame.exe", delay=3), fallback="节能"
        )
        self.running.return_value = {"HTGame.exe"}
        self.app.configure(rules)
        self.app.tick(100)
        self.cpu_write.assert_not_called()
        self.app.tick(103)
        self.assertEqual(self.app.active, "性能")
        rules = deepcopy(rules)
        rules["profiles"]["性能"]["pl1"] = 64
        self.app.configure(rules)
        self.app.tick(105)
        self.assertEqual(self.cpu["pl1"], 60)
        self.app.tick(108)
        self.assertEqual(self.cpu["pl1"], 64)
        self.running.return_value = set()
        self.app.tick(109)
        self.assertEqual(self.cpu["pl1"], 25)

    def watch_profiles(self, writer):
        self.app.clients.add(writer)
        writer.is_closing.return_value = False
        writer.transport.get_write_buffer_size.return_value = 0
        self.assertEqual(self.request(writer, op="watch_profiles"), {})

    def test_profile_events_only_after_success_and_on_change(self):
        with self.assertRaises(ValueError):
            self.request(self.first, op="watch_profiles")
        self.watch_profiles(self.first)
        self.watch_profiles(self.first)
        self.app.clients.add(self.second)
        self.app.configure(
            policy(
                dict(profile="性能", name="游戏一", program="game1"),
                dict(profile="性能", name="游戏二", program="game2"),
                fallback="节能",
            )
        )
        self.cpu["pl1"] = 25
        self.app.tick(100)
        self.first.write.assert_not_called()
        self.running.return_value = {"game1"}
        self.cpu_read.side_effect = OSError("busy")
        with self.assertLogs(level="WARNING"):
            self.app.tick(101)
        self.first.write.assert_not_called()
        self.cpu_read.side_effect = lambda: deepcopy(self.cpu)
        self.app.tick(132)
        self.app.tick(133)
        self.running.return_value = {"game2"}
        self.app.tick(134)
        self.running.return_value = set()
        self.app.tick(135)
        events = [json.loads(c.args[0]) for c in self.first.write.call_args_list]
        self.assertEqual([e["op"] for e in events], ["profile_changed"] * 2)
        self.assertEqual(
            [(e["service"]["active"], e["service"]["reason"]) for e in events],
            [("性能", "游戏一"), ("节能", "默认方案")],
        )
        self.second.write.assert_not_called()
        self.assertFalse(self.app.sentinel.exists())

    def test_profile_subscription_discards_failed_connection_without_changing_result(self):
        self.watch_profiles(self.first)
        self.watch_profiles(self.second)
        self.first.write.side_effect = BrokenPipeError()
        self.second.transport.get_write_buffer_size.return_value = service.LIMIT + 1
        self.app.configure(policy(fallback="性能"))
        self.app.tick(100)
        self.assertFalse(self.app.profile_watchers)
        self.assertFalse(self.app.issue)
        self.assertEqual(self.app.active, "性能")
        self.assertEqual(self.cpu["pl1"], 60)

    def test_profile_watcher_is_removed_on_disconnect_and_manual_keep_is_silent(self):
        self.watch_profiles(self.second)
        self.request(self.first, **self.apply)
        self.request(self.first, op="keep")
        self.second.write.assert_not_called()
        replies = self.connect(self.first, service.encode({"op": "watch_profiles"}))
        self.assertTrue(replies[0]["profile_events"])
        self.assertEqual(replies[1], {"op": "watch_profiles"})
        self.assertEqual(self.app.profile_watchers, {self.second})

    def test_read_sample_status_and_invalid_operations(self):
        self.fw_read.side_effect = OSError("BIOS offline")
        settings = self.request(self.first, op="read")["settings"]
        self.assertEqual(settings["fw_warnings"], ["BIOS offline"])
        self.assertEqual(settings["pl1"], 45)
        sample = self.request(self.first, op="sample")
        self.assertEqual(sample["sample"], {"load": 24})
        self.assertEqual(sample["service"], self.request(self.second, op="status")["service"])
        self.app.meter.sample.assert_not_called()
        for msg in ({}, {"op": "unknown"}, {"op": "hold", "value": 1}, {"op": False}):
            with self.assertRaises(ValueError):
                self.request(self.first, **msg)
        self.assertEqual(self.writes.mock_calls, [])

    def test_configure_persistence_and_interrupted_transition(self):
        config = policy(dict(profile="性能", power="ac"))
        reply = self.request(self.first, op="configure", policy=config)
        self.assertEqual(reply["service"]["count"], 1)
        with self.assertRaises(ValueError):
            self.request(self.second, op="configure", policy=policy(fallback="不存在"))
        self.assertEqual(self.app.policy, config)
        self.assertEqual(service.Service(1001, self.root).policy, config)
        self.assertFalse(service.Service(1002, self.root).status()["enabled"])
        self.app.sentinel.touch()
        restarted = service.Service(1001, self.root)
        self.assertFalse(restarted.status()["enabled"])
        self.assertTrue(restarted.status()["issue"])
        restarted.tick(101)
        self.assertEqual(self.writes.mock_calls, [])
        self.assertTrue(restarted.configure(config)["enabled"])
        self.assertFalse(restarted.sentinel.exists())
        self.app.path.write_text("{", encoding="utf-8")
        invalid = service.Service(1001, self.root)
        self.assertTrue(invalid.status()["issue"])
        self.assertFalse(invalid.status()["enabled"])

    def test_firmware_read_error_does_not_hide_manual_apply_or_revert(self):
        self.fw_read.side_effect = OSError("BIOS offline")
        applied = self.request(self.first, **self.apply)
        self.assertEqual(applied["settings"]["pl1"], 25)
        self.assertEqual(applied["settings"]["fw_warnings"], ["BIOS offline"])
        self.assertTrue(applied["service"]["held"])
        reverted = self.request(self.first, op="revert")
        self.assertTrue(reverted["restored"])
        self.assertEqual(reverted["settings"]["pl1"], 45)
        self.assertEqual(reverted["settings"]["fw_warnings"], ["BIOS offline"])
        self.assertFalse(reverted["service"]["held"])

    def test_failed_transition_retries_after_thirty_seconds(self):
        self.app.configure(policy(fallback="性能"))
        self.cpu_read.side_effect = OSError("busy")
        with self.assertLogs(level="WARNING"):
            self.app.tick(100)
        self.assertIn("busy", self.app.issue)
        self.cpu_read.side_effect = lambda: deepcopy(self.cpu)
        self.app.tick(129.99)
        self.cpu_write.assert_not_called()
        self.app.tick(130)
        self.app.tick(160)
        self.cpu_write.assert_called_once_with({"pl1": 60})
        self.assertEqual(self.app.active, "性能")
        self.assertFalse(self.app.issue)
        self.assertEqual(self.app.revision, 1)

    def test_hold_interrupts_delay_before_rule_activation(self):
        self.app.configure(policy(dict(profile="性能", power="ac", delay=5)))
        self.app.tick(100)
        self.request(self.first, op="hold", value=True)
        self.app.tick(104)
        self.request(self.first, op="hold", value=False)
        self.app.tick(105)
        self.app.tick(109)
        self.cpu_write.assert_not_called()
        self.app.tick(110)
        self.cpu_write.assert_called_once_with({"pl1": 60})

    def test_invalid_original_value_prevents_all_groups_in_manual_request(self):
        self.cpu["pl1"] = 999
        with self.assertRaises(ValueError):
            self.request(
                self.first,
                op="apply",
                patch={"pl1": 35, "dell_brightness": 2},
                expected={"pl1": 999, "dell_brightness": 1},
            )
        self.assertEqual(self.writes.mock_calls, [])
        self.assertIsNone(self.app.owner)

    def test_auto_selects_peak_gpu_and_applies_only_changes(self):
        config = policy(
            dict(
                name="游戏",
                profile="性能",
                program="game",
                metric="gpu_load",
                threshold=90,
                start=540,
                end=600,
            ),
            fallback="节能",
        )
        config["profiles"]["性能"].update(turbo=True, offsets={"core": -10, "cache": -5})
        self.app.configure(config)
        self.running.return_value = {"game"}
        self.app.devices.sample.return_value = {"gpus": [{"load": None}, {"load": 95}, {"load": 20}]}
        self.app.tick(100)
        self.running.assert_called_once_with(1001, {"game"})
        self.assertEqual(self.app.status()["active"], "性能")
        self.assertEqual(self.app.status()["rule"], "游戏")
        self.assertIsNone(self.app.session.pending)
        self.assertFalse(self.app.sentinel.exists())
        self.app.tick(101)
        self.cpu_write.assert_called_once_with({"pl1": 60, "offsets": {"core": -10}})
        self.assertEqual(self.app.revision, 1)
        self.app.devices.sample.return_value = {"gpus": []}
        self.app.tick(102)
        self.assertEqual(self.app.status()["active"], "节能")
        self.assertEqual(self.app.revision, 2)
        self.cpu_write.assert_called_with({"pl1": 25})

    def test_wine_htgame_takes_priority_over_ac_after_three_seconds(self):
        proc = self.root / "proc"
        proc.mkdir()
        self.enterContext(patch.object(automation, "_PROC", proc))
        self.running.side_effect = running
        self.app.uid = service.os.getuid()

        def wine_process(pid, comm, image):
            process = proc / str(pid)
            process.mkdir()
            (process / "comm").write_text(comm + "\n")
            (process / "exe").symlink_to("/opt/wine/bin/wine-preloader")
            (process / "cmdline").write_bytes(image + b"\0")
            return process

        self.app.configure(
            policy(
                dict(name="异环", profile="性能", program="HTGame.exe", delay=3),
                dict(name="接通电源", profile="节能", power="ac"),
            )
        )
        self.cpu["pl1"] = 25
        launcher = rb"Z:\Games\NTE\NTEGame.exe"
        image = rb"Z:\Games\NTE\HTGame\Binaries\Win64\HTGame.exe"
        nte = wine_process(123, "NTEGame.exe", launcher)
        self.app.tick(100)
        self.app.tick(103)
        self.assertEqual(self.app.rule, "接通电源")
        (nte / "cmdline").write_bytes(launcher + b"\0HTGame.exe\0" + image + b"\0")
        self.app.tick(104)
        self.app.tick(107)
        self.assertEqual(self.app.rule, "接通电源")
        self.cpu_write.assert_not_called()

        game = wine_process(456, "GameThread", image)
        self.app.tick(108)
        self.app.tick(110.99)
        self.assertEqual(self.app.rule, "接通电源")
        self.cpu_write.assert_not_called()
        self.app.tick(111)
        self.assertEqual((self.app.active, self.app.rule), ("性能", "异环"))
        self.cpu_write.assert_called_once_with({"pl1": 60})

        game.rename(self.root / "exited")
        self.app.tick(112)
        self.assertEqual((self.app.active, self.app.rule), ("节能", "接通电源"))
        self.assertEqual(self.cpu_write.call_args_list, [call({"pl1": 60}), call({"pl1": 25})])
        self.assertEqual(self.cpu["pl1"], 25)

    def test_holds_expire_independently_and_suspend_auto_switching(self):
        self.app.configure(policy(fallback="性能"))
        self.request(self.first, op="hold", value=True)
        self.request(self.second, op="hold", value=True)
        self.request(self.first, op="hold", value=False)
        self.app.tick(110)
        self.clock.monotonic.return_value = 110
        self.request(self.second, op="hold", value=True)
        self.app.tick(124.99)
        self.assertTrue(self.app.status()["held"])
        self.app.meter.sample.assert_not_called()
        self.app.tick(125)
        self.assertFalse(self.app.status()["held"])
        self.cpu_write.assert_called_once_with({"pl1": 60})

    def test_only_owner_can_confirm_and_pending_blocks_automatic_and_special_writes(self):
        self.app.configure(policy(fallback="性能"))
        result = self.request(self.first, **self.apply)
        self.assertEqual(result["seconds"], helper.TIMEOUT)
        self.assertTrue(result["service"]["held"])
        self.app.tick(101)
        self.app.meter.sample.assert_not_called()
        self.assertEqual(self.request(self.second, op="read")["settings"]["pl1"], 25)
        for msg in (self.apply, dict(op="keep"), dict(op="revert"), self.fw, self.rgb):
            with self.subTest(op=msg["op"]), self.assertRaises(RuntimeError):
                self.request(self.second, **msg, confirmed=True)
        for msg in (self.fw, self.rgb):
            with self.assertRaises(ValueError):
                self.request(self.first, **msg, confirmed=True)
        with self.assertRaises(RuntimeError):
            self.request(self.first, **self.apply)
        kept = self.request(self.first, op="keep")
        self.assertTrue(kept["kept"])
        self.assertEqual(kept["service"]["active"], "节能")
        self.assertEqual(kept["service"]["revision"], 1)
        self.assertFalse(kept["service"]["held"])
        self.assertEqual(self.writes.mock_calls, [call.cpu({"pl1": 25})])
        self.app.tick(102)
        self.assertEqual(self.cpu["pl1"], 60)

    def test_revert_and_late_keep_release_ownership(self):
        self.request(self.first, **self.apply)
        reply = self.request(self.first, op="revert")
        self.assertTrue(reply["restored"])
        self.assertEqual(reply["settings"]["pl1"], 45)
        self.request(self.second, **self.apply)
        self.clock.monotonic.return_value = 100 + helper.TIMEOUT
        with self.assertRaisesRegex(ValueError, "超时"):
            self.request(self.second, op="keep")
        self.assertFalse(self.app.status()["held"])
        self.assertEqual(self.app.revision, 0)
        self.assertEqual(self.cpu["pl1"], 45)

    def test_fan_override_validates_permissions_values_duration_and_current_settings(self):
        self.take_power(self.first)
        self.app.clients.add(self.second)
        with self.assertRaises(PermissionError):
            self.request(self.second, **self.override)
        for invalid in (
            {"seconds": 0.0},
            {"seconds": "0"},
            {"seconds": False},
            {"seconds": 300.0},
            {"seconds": "300"},
            {"seconds": True},
            {"seconds": 25},
            {"patch": {}},
            {"patch": {"pl1": 25}},
            {"patch": {FAN_CPU: False}},
            {"patch": {FAN_CPU: 256}},
            {"patch": {FAN_CPU: -1}},
            {"expected": {FAN_CPU: 10.0}},
            {"expected": {FAN_CPU: 256}},
            {"expected": {FAN_GPU: 20}},
            {"expected": {}},
            {"expected": {FAN_CPU: 11}},
        ):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                self.request(self.first, **(self.override | invalid))
        self.device["dell_locked"] = [FAN_CPU]
        with self.assertRaisesRegex(ValueError, "锁定"):
            self.request(self.first, **self.override)
        self.device["dell_locked"] = []
        del self.device[FAN_CPU]
        with self.assertRaisesRegex(ValueError, "无法读取"):
            self.request(self.first, **self.override)
        self.assertIsNone(self.app.owner)
        self.assertEqual(self.writes.mock_calls, [])

    def test_fan_override_renewal_retains_original_values_and_reschedules_timeout(self):
        self.take_power(self.first)
        self.first.is_closing.return_value = False
        initial = self.request(self.first, **(self.override | {"patch": {FAN_CPU: 255}}))
        self.assertEqual(initial["previous"], {FAN_CPU: 10})
        self.assertEqual(initial["seconds"], 300)
        self.assertEqual(initial["settings"][FAN_CPU], 255)
        self.assertTrue(initial["fan_override"])
        self.clock.monotonic.return_value = 390
        renewed = self.request(
            self.first,
            op="fan_override",
            patch={FAN_GPU: 0},
            expected={FAN_GPU: 20},
            seconds=900,
        )
        self.assertEqual(renewed["previous"], {FAN_CPU: 10, FAN_GPU: 20})
        self.assertEqual(renewed["seconds"], 900)
        self.assertEqual(renewed["settings"][FAN_GPU], 0)
        self.assertEqual(self.app.session.deadline, 1290)
        self.clock.monotonic.return_value = 400
        self.watch_once()
        self.first.write.assert_not_called()
        self.assertEqual(self.device[FAN_CPU], 255)
        self.clock.monotonic.return_value = 1290
        with self.assertRaisesRegex(ValueError, "恢复"):
            self.request(self.first, **(self.override | {"expected": {FAN_CPU: 255}}))
        self.watch_once()
        self.watch_once()
        self.first.write.assert_called_once()
        packet = json.loads(self.first.write.call_args.args[0])
        self.assertEqual(packet["op"], "timeout")
        self.assertTrue(packet["fan_override"])
        self.assertTrue(packet["restored"])
        self.assertEqual((self.device[FAN_CPU], self.device[FAN_GPU]), (10, 20))

    def test_fan_override_changes_duration_without_rewriting_unchanged_fans(self):
        self.take_power(self.first)
        self.first.is_closing.return_value = False
        self.request(self.first, **self.override)
        unchanged = {FAN_CPU: 80, FAN_GPU: 20}
        renewal = dict(op="fan_override", patch=unchanged, expected=unchanged)
        self.clock.monotonic.return_value = 390
        unlimited = self.request(self.first, **renewal, seconds=0)
        self.assertEqual(unlimited["seconds"], 0)
        self.assertTrue(unlimited["unlimited"])
        self.assertEqual(unlimited["previous"], {FAN_CPU: 10})
        self.assertIsNone(self.app.session.deadline)

        self.clock.monotonic.return_value = 10**15
        self.watch_once()
        self.first.write.assert_not_called()
        self.assertEqual(self.device[FAN_CPU], 80)
        self.assertEqual(
            self.app.pending_reply(self.first),
            dict(pending=True, fan_override=True, seconds=0, unlimited=True),
        )
        timed = self.request(self.first, **renewal, seconds=900)
        self.assertEqual(timed["seconds"], 900)
        self.assertNotIn("unlimited", timed)
        self.assertEqual(timed["previous"], {FAN_CPU: 10})
        self.assertEqual(self.app.session.deadline, 10**15 + 900)
        self.dell_write.assert_called_once_with({FAN_CPU: 80})

        self.clock.monotonic.return_value = self.app.session.deadline
        self.watch_once()
        packet = json.loads(self.first.write.call_args.args[0])
        self.assertEqual(packet["op"], "timeout")
        self.assertTrue(packet["restored"])
        self.assertEqual(self.device[FAN_CPU], 10)

    def test_fan_override_blocks_regular_trials_and_preserves_external_changes(self):
        self.take_power(self.first)
        self.request(self.first, **self.apply)
        with self.assertRaises(ValueError):
            self.request(self.first, **self.override)
        self.assertTrue(self.request(self.first, op="keep")["kept"])
        self.request(
            self.first,
            **(
                self.override
                | {
                    "patch": {FAN_CPU: 80, FAN_GPU: 90},
                    "expected": {FAN_CPU: 10, FAN_GPU: 20},
                    "seconds": 0,
                }
            ),
        )
        self.app.configure(policy(fallback="性能"))
        self.app.tick(101)
        self.cpu_write.assert_called_once_with({"pl1": 25})
        self.assertEqual(self.app.revision, 1)
        with self.assertRaises(RuntimeError):
            self.request(self.first, **self.apply)
        with self.assertRaisesRegex(ValueError, "恢复"):
            self.request(self.first, op="keep")
        self.device[FAN_GPU] = 70
        with self.assertRaises(ValueError):
            self.request(self.first, **(self.override | {"expected": {FAN_CPU: 80}}))
        self.assertEqual(
            self.app.pending_reply(self.first),
            dict(pending=True, fan_override=True, seconds=0, unlimited=True, recovery_only=True),
        )
        self.device[FAN_GPU] = 90
        with self.assertRaisesRegex(ValueError, "恢复"):
            self.request(self.first, **(self.override | {"expected": {FAN_CPU: 80}}))
        self.device[FAN_GPU] = 70
        reply = self.request(self.first, op="revert")
        self.assertIn(FAN_GPU, reply["error"])
        self.assertTrue(reply["fan_override"])
        self.assertIsNone(self.app.owner)
        self.dell_write.assert_called_with({FAN_CPU: 10})
        self.assertEqual(self.device[FAN_GPU], 70)

    def test_failed_fan_write_with_confirmed_state_can_be_retried(self):
        self.take_power(self.first)
        self.request(self.first, **self.override)
        self.clock.monotonic.return_value = 125
        renewed = self.override | {"patch": {FAN_CPU: 180}, "expected": {FAN_CPU: 80}, "seconds": 1800}
        self.dell_write.side_effect = OSError("write")
        with self.assertRaisesRegex(OSError, "write"):
            self.request(self.first, **(renewed | {"seconds": 0}))
        self.assertEqual(
            self.app.pending_reply(self.first), dict(pending=True, fan_override=True, seconds=275)
        )
        self.dell_write.side_effect = self.device.update
        reply = self.request(self.first, **renewed)
        self.assertEqual(reply["seconds"], 1800)
        self.assertEqual(reply["previous"], {FAN_CPU: 10})
        self.assertEqual(self.app.session.deadline, 1925)
        self.assertTrue(self.request(self.first, op="revert")["restored"])

    def test_unconfirmed_fan_write_reports_pending_and_allows_only_recovery(self):
        def write(values):
            self.device.update(values)
            if values == {FAN_CPU: 180}:
                raise OSError("write")

        self.dell_write.side_effect = write
        renewed = self.override | {"patch": {FAN_CPU: 180}, "expected": {FAN_CPU: 80}, "seconds": 900}
        retry = renewed | {"patch": {FAN_CPU: 200}, "expected": {FAN_CPU: 180}}
        packets = self.connect(
            self.first,
            *(
                service.encode(msg)
                for msg in (
                    {"op": "take_power"},
                    self.override,
                    renewed,
                    retry,
                    {"op": "keep"},
                    {"op": "revert"},
                )
            ),
        )
        for reply in packets[3:6]:
            self.assertIn("error", reply)
            self.assertTrue(reply["pending"])
            self.assertTrue(reply["fan_override"])
            self.assertTrue(reply["recovery_only"])
            self.assertEqual(reply["seconds"], 300)
        self.assertTrue(packets[-1]["restored"])
        self.assertEqual(self.device[FAN_CPU], 10)
        self.assertEqual(
            self.dell_write.call_args_list,
            [call({FAN_CPU: 80}), call({FAN_CPU: 180}), call({FAN_CPU: 10})],
        )

    def test_unlimited_failed_renewal_and_restore_keep_original_duration_until_recovered(self):
        restore_failed = False

        def write(values):
            nonlocal restore_failed
            if values == {FAN_CPU: 180}:
                self.device.update(values)
                raise OSError("write")
            if values == {FAN_CPU: 10} and not restore_failed:
                restore_failed = True
                raise OSError("restore")
            self.device.update(values)

        self.dell_write.side_effect = write
        unlimited = self.override | {"seconds": 0}
        timed = self.override | {"patch": {FAN_CPU: 180}, "expected": {FAN_CPU: 80}}
        same = timed | {"expected": {FAN_CPU: 180}}
        packets = self.connect(
            self.first,
            *(
                service.encode(msg)
                for msg in (
                    {"op": "take_power"},
                    unlimited,
                    {"op": "keep"},
                    timed,
                    same,
                    {"op": "revert"},
                    {"op": "revert"},
                )
            ),
        )
        self.assertTrue(packets[2]["unlimited"])
        self.assertNotIn("recovery_only", packets[3])
        for reply in packets[3:7]:
            self.assertIn("error", reply)
            self.assertTrue(reply["pending"])
            self.assertTrue(reply["fan_override"])
            self.assertTrue(reply["unlimited"])
            self.assertEqual(reply["seconds"], 0)
        for reply in packets[4:7]:
            self.assertTrue(reply["recovery_only"])
        self.assertTrue(packets[-1]["restored"])
        self.assertEqual(self.device[FAN_CPU], 10)
        self.assertIsNone(self.app.session.pending)

    def test_unreadable_initial_fan_write_retains_original_for_recovery(self):
        self.take_power(self.first)
        for seconds in (300, 0):
            with self.subTest(seconds=seconds):
                self.dell_read.side_effect = [
                    deepcopy(self.device),
                    OSError("readback"),
                    OSError("verify"),
                    dict(self.device, dell_fan_cpu=80),
                    deepcopy(self.device),
                ]
                with self.assertRaisesRegex(ValueError, "无法读取"):
                    self.request(self.first, **(self.override | {"seconds": seconds}))
                pending = dict(pending=True, fan_override=True, seconds=seconds, recovery_only=True)
                if seconds == 0:
                    pending["unlimited"] = True
                self.assertEqual(self.app.pending_reply(self.first), pending)
                self.assertTrue(self.request(self.first, op="revert")["restored"])
                self.assertEqual(self.device[FAN_CPU], 10)

    def test_failed_rollback_can_only_be_retried_by_owner_for_remaining_fields(self):
        self.lact_write.side_effect = [OSError("write"), OSError("restore"), None]
        with self.assertRaises(controller.RestoreError):
            self.request(
                self.first,
                op="apply",
                patch={"pl1": 60, "lact_profile": "name:Game"},
                expected={"pl1": 45, "lact_profile": "default"},
            )
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertEqual(self.app.session.pending, {"lact_profile": "default"})
        self.assertIs(self.app.owner, self.first)
        with self.assertRaises(RuntimeError):
            self.request(self.second, op="revert")
        with self.assertRaises(ValueError):
            self.request(self.first, op="keep")
        retry = self.request(self.first, op="revert")
        self.assertTrue(retry["restored"])
        self.assertFalse(retry["service"]["held"])
        self.assertEqual(self.cpu_write.call_count, 2)
        self.assertEqual(self.lact_write.call_count, 3)
        self.lact_write.assert_called_with(None, auto_switch=False)

    def test_external_lact_change_blocks_keep_and_restores_only_cpu(self):
        def select(name, *, auto_switch):
            self.lact_read.return_value.update(current_profile=name, auto_switch=auto_switch)

        self.lact_write.side_effect = select
        self.request(
            self.first,
            op="apply",
            patch={"pl1": 60, "lact_profile": "name:Game"},
            expected={"pl1": 45, "lact_profile": "default"},
        )
        select(None, auto_switch=True)
        with self.assertRaisesRegex(ValueError, "显卡方案"):
            self.request(self.first, op="keep")
        self.assertEqual(self.cpu["pl1"], 45)
        self.lact_write.assert_called_once_with("Game", auto_switch=False)
        self.assertIsNone(self.app.owner)
        self.assertEqual(self.app.revision, 0)

    def test_firmware_and_rgb_require_separate_boolean_confirmation(self):
        for msg in (self.fw, self.rgb):
            with self.assertRaises(ValueError):
                self.request(self.first, **msg)
            for confirmed in (False, 1, "true", None):
                with self.subTest(op=msg["op"], confirmed=confirmed), self.assertRaises(ValueError):
                    self.request(self.first, **msg, confirmed=confirmed)
        self.assertEqual(self.writes.mock_calls, [])
        result = self.request(self.first, **self.fw, confirmed=True)
        self.assertEqual(result["settings"]["fw_thermal"], "Cool")
        self.assertEqual(result["service"]["revision"], 1)
        with self.assertRaises(ValueError):
            self.request(self.first, **self.rgb)
        self.assertEqual(self.writes.mock_calls, [call.fw(self.fw["patch"])])
        result = self.request(self.first, **self.rgb, confirmed=True)
        self.rgb_write.assert_called_once_with(self.rgb["rgb"], confirmed=True)
        self.assertEqual(result["service"]["revision"], 2)
        self.assertIsNone(self.app.session.pending)

    def test_firmware_rechecks_availability_expected_values_and_allowed_fields(self):
        for change in (
            {"expected": None},
            {"expected": {"fw_thermal": "Quiet"}},
            {"patch": {"fw_thermal": "invalid"}},
            {"patch": {"pl1": 45}},
        ):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.request(self.first, **{**self.fw, **change}, confirmed=True)
        self.bios["fw_options"].clear()
        with self.assertRaises(ValueError):
            self.request(self.first, **self.fw, confirmed=True)
        self.assertEqual(self.writes.mock_calls, [])
        self.assertEqual(self.app.revision, 0)

    def test_special_operation_failures_do_not_confirm_or_increment_revision(self):
        self.fw_write.side_effect = OSError("BIOS")
        self.rgb_write.side_effect = RuntimeError("RGB")
        for msg, error in ((self.fw, OSError), (self.rgb, RuntimeError)):
            with self.assertRaises(error):
                self.request(self.first, **msg, confirmed=True)
            self.assertEqual(self.app.revision, 0)
            self.assertIsNone(self.app.session.pending)

    def test_automation_only_while_managing_power(self):
        self.app.configure(policy(dict(profile="性能", power="ac"), fallback="节能"))
        self.app.power._status = (False, "")
        self.app.tick(98)
        self.app.meter.sample.assert_not_called()
        self.app.power._status = (True, "")
        self.app.tick(99)
        self.assertEqual(self.app.active, "性能")
        self.app.power._status = (False, "")
        self.app.tick(100)
        self.restore_gpu_temp.assert_called_once_with()
        self.restore_boost.assert_called_once_with()
        self.assertFalse(self.app.active)
        self.cpu["pl1"] = 45
        self.app.power._status = (True, "")
        self.app.tick(101)
        self.assertEqual(self.cpu["pl1"], 60)

    def test_automatic_readback_failure_restores_and_reports_issue(self):
        self.app.configure(policy(dict(profile="性能", power="ac"), fallback="节能"))
        before = deepcopy(self.cpu)
        self.cpu_read.side_effect = [deepcopy(before), deepcopy(before), OSError("readback")]
        with self.assertLogs(level="WARNING"):
            self.app.tick(100)
        self.assertEqual(self.cpu_write.call_args_list, [call({"pl1": 60}), call({"pl1": 45})])
        self.assertIn("readback", self.app.issue)
        self.assertEqual(self.app.revision, 0)
        self.assertFalse(self.app.sentinel.exists())
        self.assertIsNone(self.app.session.pending)
        self.cpu_read.side_effect = lambda: deepcopy(self.cpu)
        self.app.meter.sample.return_value = {"ac": False}
        self.app.tick(101)
        self.assertEqual(self.app.active, "节能")
        self.assertFalse(self.app.issue)

    def test_disconnect_during_timeout_notification(self):
        self.first.is_closing.return_value = False
        self.first.write.side_effect = BrokenPipeError()
        self.request(self.first, **self.apply)
        self.clock.monotonic.return_value = self.app.session.deadline
        self.watch_once().set.assert_not_called()
        self.assertIsNone(self.app.owner)
        self.assertEqual(self.cpu["pl1"], 45)

    def test_refresh_failure_after_successful_special_operation(self):
        self.cpu_read.side_effect = OSError("read")
        reply = self.request(self.first, **self.rgb, confirmed=True)
        self.assertTrue(reply["refresh"])
        self.assertEqual(reply["service"]["revision"], 1)
        self.rgb_write.assert_called_once()

    def test_retry_after_transient_error(self):
        self.app.configure(policy(fallback="性能"))
        self.cpu_read.side_effect = OSError("busy")
        with self.assertLogs(level="WARNING"):
            self.app.tick(100)
        self.cpu_read.side_effect = lambda: deepcopy(self.cpu)
        self.app.tick(125)
        self.assertFalse(self.cpu_write.called)
        self.app.tick(130)
        self.assertEqual(self.app.active, "性能")
        self.assertEqual(self.app.issue, "")

    def test_pause_does_not_drop_an_active_delayed_rule(self):
        self.app.configure(policy(dict(profile="性能", power="ac", delay=3), fallback="节能"))
        self.app.tick(100)
        self.app.tick(103)
        self.assertEqual(self.app.active, "性能")
        self.request(self.first, op="hold", value=True)
        self.app.tick(105)
        self.request(self.first, op="hold", value=False)
        self.app.tick(106)
        self.assertEqual(self.app.active, "性能")
        self.assertEqual(self.cpu_write.call_count, 2)

    def watch_once(self):
        stopping = Mock()
        stopping.is_set.side_effect = [False, True]
        with patch.object(service, "asyncio", sleep=AsyncMock()):
            asyncio.run(self.app.watch(stopping))
        return stopping

    def test_watch_notifies_only_owner_once_at_deadline(self):
        self.first.is_closing.return_value = False
        self.request(self.first, **self.apply)
        self.request(self.second, op="hold", value=True)
        self.clock.monotonic.return_value = self.app.session.deadline - 0.01
        self.watch_once()
        self.first.write.assert_not_called()
        self.assertEqual(self.cpu["pl1"], 25)
        self.clock.monotonic.return_value = self.app.session.deadline
        self.watch_once().set.assert_not_called()
        self.watch_once()
        self.first.write.assert_called_once()
        reply = json.loads(self.first.write.call_args.args[0])
        self.assertEqual(reply["op"], "timeout")
        self.assertTrue(reply["restored"])
        self.assertEqual(reply["settings"]["pl1"], 45)
        self.assertIsNone(self.app.owner)
        self.second.write.assert_not_called()
        self.assertEqual(self.cpu_write.call_count, 2)

    def test_timeout_returns_fresh_firmware_settings_for_next_confirmation(self):
        self.first.is_closing.return_value = False
        self.request(self.first, **self.apply)
        self.bios["fw_thermal"] = "Cool"
        self.clock.monotonic.return_value = self.app.session.deadline
        self.watch_once()
        reply = json.loads(self.first.write.call_args.args[0])
        self.assertEqual(reply["op"], "timeout")
        self.assertTrue(reply["restored"])
        self.assertEqual(reply["settings"]["fw_thermal"], "Cool")
        self.assertEqual(reply["settings"]["fw_options"], self.bios["fw_options"])
        self.fw_write.assert_not_called()

    def test_timeout_preserves_external_change_and_reports_partial_recovery(self):
        self.first.is_closing.return_value = False
        self.request(
            self.first,
            op="apply",
            patch={"pl1": 25, "turbo": False},
            expected={"pl1": 45, "turbo": True},
        )
        self.cpu["pl1"] = 40
        self.clock.monotonic.return_value = self.app.session.deadline
        self.watch_once()
        packet = json.loads(self.first.write.call_args.args[0])
        self.assertFalse(packet["restored"])
        self.assertIn("pl1", packet["error"])
        self.assertEqual(self.app.issue, packet["error"])
        self.cpu_write.assert_called_with({"turbo": True})
        self.assertEqual(self.cpu["pl1"], 40)
        self.assertTrue(self.cpu["turbo"])
        self.assertIsNone(self.app.owner)

    def test_failed_timeout_restore_retains_backup_for_shutdown(self):
        self.request(self.first, **self.apply)
        self.clock.monotonic.return_value = self.app.session.deadline
        self.cpu_write.side_effect = OSError("restore")
        with self.assertLogs(level="ERROR"):
            stopping = self.watch_once()
        stopping.set.assert_called_once()
        self.assertEqual(self.app.session.pending, {"pl1": 45})
        self.assertIs(self.app.owner, self.first)
        self.cpu_write.side_effect = self.update_cpu
        self.assertTrue(self.app.recover()["restored"])
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertIsNone(self.app.owner)
        self.assertEqual(self.app.recover(), {})

    def test_fan_timeout_failure_notifies_owner_and_retains_original_values(self):
        self.take_power(self.first)
        self.first.is_closing.return_value = False
        self.request(self.first, **self.override)
        self.clock.monotonic.return_value = self.app.session.deadline
        self.dell_write.side_effect = OSError("restore")
        with self.assertLogs(level="ERROR"):
            self.watch_once().set.assert_called_once()
        packet = json.loads(self.first.write.call_args.args[0])
        self.assertEqual(packet["op"], "timeout")
        self.assertTrue(packet["pending"])
        self.assertTrue(packet["fan_override"])
        self.assertTrue(packet["recovery_only"])
        self.assertEqual(packet["seconds"], 0)
        self.assertIn("restore", packet["error"])
        with self.assertRaises(ValueError):
            self.request(self.first, **self.override)
        self.dell_write.side_effect = self.device.update
        self.assertTrue(self.app.recover()["restored"])
        self.assertEqual(self.device[FAN_CPU], 10)

    def test_transient_sampling_error_does_not_stop_watch(self):
        self.app.configure(policy(fallback="节能"))
        self.app.meter.sample.side_effect = [OSError("meter"), {"ac": False}]
        with self.assertLogs(level="ERROR"):
            self.watch_once().set.assert_not_called()
        self.assertIn("meter", self.app.issue)
        self.clock.monotonic.return_value += 1
        self.watch_once().set.assert_not_called()
        self.assertEqual(self.cpu["pl1"], 25)
        self.assertFalse(self.app.issue)

    def connect(self, writer, *packets, uid=1001):
        writer.get_extra_info.return_value.getsockopt.return_value = struct.pack("3i", 321, uid, 100)
        writer.drain = AsyncMock()
        reader = Mock(readline=AsyncMock(side_effect=[*packets, b""]))
        asyncio.run(self.app.connection(reader, writer))
        writer.close.assert_called_once()
        return [json.loads(entry.args[0]) for entry in writer.write.call_args_list]

    def test_peer_uid_and_client_limit_checked_before_hello(self):
        self.assertEqual(self.connect(self.first, uid=1002), [])
        self.app.clients.update(Mock() for _ in range(12))
        self.assertEqual(self.connect(self.second), [])
        self.assertEqual(len(self.app.clients), 12)
        helper.memory_info.assert_not_called()
        self.board.assert_not_called()

    def test_one_board_read_per_request(self):
        board = {"modules": [{"slot": "DIMM A", "mib": 8192}]}
        self.board.side_effect = [board, {"modules": []}]
        hello, invalid, updated = self.connect(
            self.first,
            service.encode({"op": "inventory", "path": "invalid"}),
            service.encode({"op": "inventory"}),
        )
        self.assertEqual(hello["board"], board)
        helper.memory_info.assert_called_once_with(board)
        self.assertIn("error", invalid)
        self.assertEqual(updated, {"op": "inventory", "board": {"modules": []}})
        self.assertEqual(self.board.call_count, 2)
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()

    def test_unreadable_board_does_not_prevent_login(self):
        self.board.side_effect = [OSError("DMI"), {"oversize": "x" * service.LIMIT}]
        with self.assertLogs(level="ERROR"):
            hello, updated = self.connect(self.first, service.encode({"op": "inventory"}))
        self.assertEqual((hello["board"], updated["board"]), ({}, {}))

    def test_ru_guide_requires_verified_connection(self):
        packet = service.encode({"op": "ru_guide"})
        with patch.object(service.memory_rom, "live") as live:
            self.assertEqual(self.connect(self.first, packet, uid=1002), [])
            with self.assertRaises((PermissionError, ValueError)):
                self.request(self.second, op="ru_guide")
            live.assert_not_called()

    def test_ru_guide_reads_in_worker_without_power_takeover(self):
        self.app.power._status = (False, "未接管系统电源管理")
        payload = {"settings": {"fw_ifr": {"status": "matched"}}, "rom": {"version": "1.29.0"}}
        event_thread = threading.get_ident()
        workers = []

        def read_live():
            workers.append(threading.get_ident())
            return deepcopy(payload)

        with (
            patch.object(service.memory_rom, "live", side_effect=read_live) as live,
            patch.object(self.app.power, "take") as take,
        ):
            hello, bad_path, bad_offset, bad_patch, guide = self.connect(
                self.first,
                service.encode({"op": "ru_guide", "path": "other.rom"}),
                service.encode({"op": "ru_guide", "offset": 0}),
                service.encode({"op": "ru_guide", "patch": {"fw_mem_gear": 2}}),
                service.encode({"op": "ru_guide"}),
            )
        self.assertFalse(hello["power_owner"]["active"])
        for rejected in (bad_path, bad_offset, bad_patch):
            self.assertEqual(rejected["op"], "ru_guide")
            self.assertTrue(rejected["error"])
        self.assertEqual(guide, {"op": "ru_guide", **payload})
        live.assert_called_once_with()
        self.assertNotEqual(workers[0], event_thread)
        take.assert_not_called()
        self.app.power.command.assert_not_called()
        self.assertEqual(self.writes.mock_calls, [])

    def test_ru_guide_read_error_allows_status_and_retry(self):
        payload = {"settings": {"fw_memory": []}, "rom": {"version": "1.29.0"}}
        packet = service.encode({"op": "ru_guide"})
        with patch.object(
            service.memory_rom, "live", side_effect=[OSError("ROM 读取失败"), payload]
        ) as live:
            _, failed, status, retried = self.connect(
                self.first, packet, service.encode({"op": "status"}), packet
            )
        self.assertEqual(failed["op"], "ru_guide")
        self.assertIn("ROM 读取失败", failed["error"])
        self.assertNotIn("rom", failed)
        self.assertNotIn("settings", failed)
        self.assertEqual(status["op"], "status")
        self.assertNotIn("error", status)
        self.assertEqual(retried, {"op": "ru_guide", **payload})
        self.assertEqual(live.call_args_list, [call(), call()])
        self.assertEqual(self.writes.mock_calls, [])

    def test_protocol_continues_after_error_and_recovers_on_eof(self):
        hello, error, hold, applied, rejected, status = self.connect(
            self.first,
            b"{\n",
            service.encode(dict(op="hold", value=True)),
            service.encode(self.apply),
            service.encode(self.rgb),
            service.encode(dict(op="status")),
        )
        self.assertEqual((hello["op"], hello["protocol"]), ("hello", 2))
        self.assertIn("error", error)
        self.assertFalse(error["pending"])
        self.assertTrue(hold["service"]["held"])
        self.assertEqual(applied["settings"]["pl1"], 25)
        self.assertIn("error", rejected)
        self.assertTrue(rejected["pending"])
        self.assertTrue(status["service"]["held"])
        self.assertFalse(self.app.clients)
        self.assertFalse(self.app.status()["held"])
        self.assertEqual(self.writes.mock_calls, [call.cpu({"pl1": 25}), call.cpu({"pl1": 45})])

    def test_concurrent_fan_override_requests_are_serialized_and_owner_eof_restores(self):
        self.app.uid = service.os.getuid()
        socket = str(self.root / "test.sock")
        unlimited = self.override | {"seconds": 0}

        async def send(pair, msg):
            reader, writer = pair
            writer.write(service.encode(msg))
            await writer.drain()
            return json.loads(await reader.readline())

        async def exercise():
            async with await asyncio.start_unix_server(self.app.connection, socket):
                pairs = [await asyncio.open_unix_connection(socket) for _ in range(2)]
                try:
                    for reader, _ in pairs:
                        self.assertEqual(json.loads(await reader.readline())["op"], "hello")
                    for pair in pairs:
                        reply = await send(pair, {"op": "take_power"})
                        self.assertTrue(reply["power_owner"]["active"])
                    replies = await asyncio.gather(*(send(pair, unlimited) for pair in pairs))
                    owners = [i for i, reply in enumerate(replies) if reply.get("fan_override")]
                    self.assertEqual(len(owners), 1)
                    owner = owners[0]
                    self.assertTrue(replies[owner]["unlimited"])
                    observer = 1 - owner
                    self.assertFalse(replies[observer]["pending"])
                    self.assertIn("error", replies[observer])
                    for op in ("revert", "keep"):
                        denied = await send(pairs[observer], {"op": op})
                        self.assertIn("error", denied)
                        self.assertFalse(denied["pending"])
                    self.assertEqual(self.device[FAN_CPU], 80)
                    pairs[owner][1].close()
                    await pairs[owner][1].wait_closed()
                    while (await send(pairs[observer], {"op": "status"}))["service"]["held"]:
                        await asyncio.sleep(0.01)
                    self.assertEqual(self.device[FAN_CPU], 10)
                    self.assertTrue((await send(pairs[observer], self.override))["fan_override"])
                    self.assertTrue((await send(pairs[observer], {"op": "revert"}))["restored"])
                finally:
                    for _, writer in pairs:
                        writer.close()
                        await writer.wait_closed()
                    while self.app.clients or self.app._power_clients:
                        await asyncio.sleep(0.01)

        asyncio.run(asyncio.wait_for(exercise(), timeout=3))
        self.assertEqual(
            self.dell_write.call_args_list,
            [call({FAN_CPU: 80}), call({FAN_CPU: 10})] * 2,
        )

    def test_invalid_frame_disconnects_without_reverting_other_client(self):
        self.request(self.first, **self.apply)
        for packet in (b'{"op":"status"}', b" " * service.LIMIT + b"\n"):
            with self.subTest(size=len(packet)):
                replies = self.connect(Mock(), packet, service.encode(dict(op="status")))
                self.assertEqual([r["op"] for r in replies], ["hello"])
                self.assertIs(self.app.owner, self.first)
        self.cpu_write.assert_called_once_with({"pl1": 25})
        self.request(self.first, op="revert")

    def test_disconnect_restore_failure_retries_on_watch(self):
        self.request(self.first, **self.apply)
        self.cpu_write.side_effect = OSError("restore")
        with self.assertLogs(level="ERROR"):
            self.connect(self.first)
        self.assertEqual(self.app.session.deadline, self.clock.monotonic.return_value)
        self.assertEqual(self.app.session.pending, {"pl1": 45})
        self.first.is_closing.return_value = True
        self.cpu_write.side_effect = self.update_cpu
        self.watch_once().set.assert_not_called()
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertFalse(self.app.status()["held"])
        self.assertIsNone(self.app.session.pending)
        self.first.write.assert_called_once()

    def test_unlimited_fan_restore_retries_on_watch_after_disconnect(self):
        self.take_power(self.first)
        self.request(self.first, **(self.override | {"seconds": 0}))
        self.assertIsNone(self.app.session.deadline)
        self.dell_write.side_effect = OSError("restore")
        with self.assertLogs(level="ERROR"):
            self.connect(self.first)
        self.assertEqual(self.app.session.deadline, self.clock.monotonic.return_value)
        self.assertEqual(self.app.session.pending, {FAN_CPU: 10})
        self.first.is_closing.return_value = True
        self.dell_write.side_effect = self.device.update
        self.watch_once().set.assert_not_called()
        self.assertEqual(self.device[FAN_CPU], 10)
        self.assertIsNone(self.app.session.pending)

    def test_unexpected_watch_exit_restores_power(self):
        server = Mock(wait_closed=AsyncMock())
        self.app.watch = AsyncMock(side_effect=RuntimeError("watch failed"))
        self.app.power.shutdown = Mock()
        with (
            patch.object(service, "Service", return_value=self.app),
            patch.object(service, "SOCKET", str(self.root / "control.sock")),
            patch.object(service, "os"),
            patch.object(
                service,
                "asyncio",
                wraps=asyncio,
                get_running_loop=Mock(),
                start_unix_server=AsyncMock(return_value=server),
            ),
            self.assertRaisesRegex(RuntimeError, "watch failed"),
        ):
            asyncio.run(asyncio.wait_for(service.run(1001), timeout=2))
        self.app.power.shutdown.assert_called_once()
        server.wait_closed.assert_awaited_once()

    def test_shutdown_recovers_before_waiting_for_clients_and_rejects_new_writes(self):
        self.request(self.first, **self.apply)
        self.app.clients.update((self.first, self.second))
        self.app.power.command.side_effect = lambda *args: (
            f"Id={args[-1]}\nLoadState=not-found\nActiveState=inactive"
        )
        self.assertTrue(self.request(self.first, op="take_power")["power_owner"]["active"])
        stopping = asyncio.Event()
        stopping.set()

        async def wait_closed():
            self.assertFalse(self.app.power.status()["active"])
            self.assertEqual(self.cpu["pl1"], 45)
            self.assertIsNone(self.app.owner)
            with self.assertRaises(RuntimeError):
                self.request(self.second, **self.apply)

        server = Mock(wait_closed=AsyncMock(side_effect=wait_closed))
        with (
            patch.object(service, "Service", return_value=self.app),
            patch.object(service, "SOCKET", str(self.root / "control.sock")),
            patch.object(service, "os"),
            patch.object(
                service,
                "asyncio",
                wraps=asyncio,
                Event=Mock(return_value=stopping),
                get_running_loop=Mock(),
                start_unix_server=AsyncMock(return_value=server),
            ),
        ):
            asyncio.run(service.run(1001))
        server.close.assert_called_once()
        server.wait_closed.assert_awaited_once()
        self.first.close.assert_called_once()
        self.second.close.assert_called_once()
        self.assertEqual(self.cpu_write.call_args_list, [call({"pl1": 25}), call({"pl1": 45})])

    def test_shutdown_restores_fans_before_releasing_system_power_management(self):
        self.take_power(self.first)
        self.request(self.first, **(self.override | {"seconds": 0}))
        self.assertIsNone(self.app.session.deadline)
        stopping = asyncio.Event()
        stopping.set()
        server = Mock(wait_closed=AsyncMock())
        shutdown = self.app.power.shutdown

        def check_shutdown():
            self.assertEqual(self.device[FAN_CPU], 10)
            self.assertIsNone(self.app.owner)
            shutdown()

        with (
            patch.object(self.app.power, "shutdown", side_effect=check_shutdown) as restore_power,
            patch.object(service, "Service", return_value=self.app),
            patch.object(service, "SOCKET", str(self.root / "control.sock")),
            patch.object(service, "os"),
            patch.object(
                service,
                "asyncio",
                wraps=asyncio,
                Event=Mock(return_value=stopping),
                get_running_loop=Mock(),
                start_unix_server=AsyncMock(return_value=server),
            ),
        ):
            asyncio.run(service.run(1001))
        restore_power.assert_called_once()
        self.assertFalse(self.app.power.status()["active"])
        self.assertEqual(self.dell_write.call_args_list, [call({FAN_CPU: 80}), call({FAN_CPU: 10})])


if __name__ == "__main__":
    unittest.main()
