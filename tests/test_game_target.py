"""模拟 CPU、Dell、独显温度和 LACT 的方案切换与恢复。"""

import json
import unittest
from copy import deepcopy
from unittest.mock import MagicMock, Mock, call, patch

import automation
import controller
import helper
import profiles
import service

_TARGET = "gpu_temp_target"
_BIOS = {_TARGET: 0}
_BOOST = {_TARGET: 87}
_NORMAL = dict(pl1=45, temp_limit=100, dell_fan_gpu=0, lact_profile="default", **_BIOS)
_GAME = dict(pl1=90, temp_limit=90, dell_fan_gpu=120, lact_profile="name:Game", **_BOOST)


class GameTargetTests(unittest.TestCase):
    def setUp(self):
        self.cpu = dict(pl1=45, temp_limit=100, locked=[])
        self.dell = dict(dell_fan_gpu=0)
        self.target = 0
        self.lact = "default"
        self.writes = []
        self.boost = None
        self.enterContext(patch.object(controller.gpu_boost, "read", side_effect=lambda: self.boost))
        self.boost_write = self.enterContext(
            patch.object(controller.gpu_boost, "apply", side_effect=lambda v: setattr(self, "boost", v))
        )

        self.enterContext(patch.object(helper, "Telemetry"))
        self.enterContext(patch.object(helper, "_stopping", False))
        self.clock = self.enterContext(patch.object(helper, "time"))
        self.clock.monotonic.return_value = 100
        self.enterContext(patch.object(service, "Telemetry"))
        self.enterContext(patch.object(service, "Peripherals"))
        self.enterContext(patch.object(service.firmware, "read_settings", return_value={}))
        self.enterContext(patch.object(automation, "running", return_value=set()))
        self.enterContext(patch.object(profiles, "store"))
        self.cpu_read = self.enterContext(
            patch.object(controller.hardware, "read_settings", side_effect=lambda: deepcopy(self.cpu))
        )
        self.dell_read = self.enterContext(
            patch.object(controller.dell, "read_settings", side_effect=self.dell.copy)
        )
        self.gpu_read = self.enterContext(
            patch.object(controller.gpu_target, "read", side_effect=lambda: self.target)
        )
        self.cpu_write = self.enterContext(
            patch.object(controller.hardware, "apply_settings", side_effect=self.set_cpu)
        )
        self.dell_write = self.enterContext(
            patch.object(controller.dell, "apply_settings", side_effect=self.set_dell)
        )
        self.gpu_write = self.enterContext(
            patch.object(controller.gpu_target, "apply", side_effect=self.set_target)
        )
        self.lact_state = self.enterContext(
            patch.object(controller, "_lact_state", side_effect=self.select_lact)
        )
        self.session = helper.Session()

    def set_cpu(self, patch):
        self.assertLessEqual(patch.keys(), {"pl1", "temp_limit"})
        self.writes.append(patch.copy())
        self.cpu.update(patch)

    def set_dell(self, patch):
        self.assertEqual(patch.keys(), {"dell_fan_gpu"})
        self.writes.append(patch.copy())
        self.dell.update(patch)

    def set_target(self, value):
        self.assertIs(type(value), int)
        self.assertIn(value, (0, 87))
        self.writes.append({_TARGET: value})
        self.target = value

    def select_lact(self, selection):
        if selection is not None:
            self.writes.append({"lact_profile": selection})
            self.lact = selection
        return dict(
            profiles=["Game", "Other"],
            auto_switch=self.lact == "auto",
            current_profile=self.lact[5:] if self.lact.startswith("name:") else None,
        )

    def assert_state(self, expected):
        actual = profiles.snapshot(controller.read_settings())
        self.assertEqual(actual, expected)
        self.assertIs(type(actual[_TARGET]), int)

    def apply_game(self):
        return self.session.handle(dict(op="apply", expected=_NORMAL.copy(), patch=_GAME.copy()))

    def test_only_exact_integers_are_valid_in_requests_and_saved_profiles(self):
        for value in (0, 87):
            patch_data = {_TARGET: value}
            controller.validate(patch_data)
            profiles.validate_saved(patch_data)
        for value in (False, True, 0.0, 87.0, -1, 1, 75, 85, 86, 88, "87", "0", None, [], {}):
            bad = _GAME | {_TARGET: value}
            with self.subTest(value=value):
                for validate in (
                    controller.validate,
                    profiles.validate_saved,
                    controller.apply_settings,
                ):
                    with self.assertRaises(ValueError):
                        validate(bad)
                checked = profiles.checked_config({"switch": True, "profiles": {"Game": bad}})
                self.assertFalse(checked["switch"])
                self.assertEqual(checked["profiles"], {})
        self.assertEqual(self.writes, [])

    def test_profiles_preserve_zero_and_compare_gpu_and_lact_independently(self):
        config = dict(profiles={"Normal": _NORMAL, "Game": _GAME}, profile_reference=_NORMAL)
        self.assertEqual(profiles.checked_config(json.loads(json.dumps(config))), config)
        self.assertIn("BIOS", profiles.describe(_TARGET, 0))
        self.assertIn("85", profiles.describe(_TARGET, 0))
        self.assertIn("87", profiles.describe(_TARGET, 87))
        self.assert_state(_NORMAL)
        self.assertNotIn(_TARGET, profiles.snapshot(_NORMAL | {"locked": [_TARGET]}))
        self.assertEqual(profiles.diff(_NORMAL, _BOOST), _BOOST)
        self.assertEqual(profiles.diff(_GAME, _BIOS), _BIOS)
        self.assertEqual(profiles.diff(_NORMAL, _BIOS), {})
        self.assertEqual(profiles.expected(_NORMAL, _BOOST), _BIOS)
        self.assertEqual(helper.previous(_NORMAL, _BOOST), _BIOS)
        self.assertTrue(profiles.matches_context(_NORMAL | _BOOST, _BOOST, _NORMAL))
        self.assertFalse(profiles.matches_context(_GAME, _BOOST, _NORMAL))
        self.assertEqual(profiles.diff(_GAME, {"lact_profile": "auto"}), {"lact_profile": "auto"})
        self.assertEqual(self.writes, [])

    def test_unsupported_target_never_starts_combined_write(self):
        self.target = None
        settings = controller.read_settings()
        self.assertNotIn(_TARGET, settings)
        self.assertEqual(settings["lact_profile"], "default")
        with self.assertRaises(ValueError):
            profiles.diff(settings, _GAME)
        with self.assertRaises(ValueError):
            self.apply_game()
        with self.assertRaises((ValueError, RuntimeError)):
            controller.apply_settings(_GAME.copy())
        self.assertEqual(self.writes, [])
        controller.apply_settings({"lact_profile": "name:Game"})
        self.assertEqual(self.lact, "name:Game")
        self.gpu_write.assert_not_called()

    def test_recovery_reads_only_requested_device(self):
        self.assertEqual(controller.read_settings(recovering=_BIOS)[_TARGET], 0)
        self.cpu_read.assert_not_called()
        self.dell_read.assert_not_called()
        self.lact_state.assert_not_called()
        self.gpu_read.assert_called_once_with()
        self.gpu_read.reset_mock()
        self.assertNotIn(_TARGET, controller.read_settings(recovering={"lact_profile": "auto"}))
        self.gpu_read.assert_not_called()

    def test_target_only_round_trip_without_lact(self):
        self.lact_state.side_effect = RuntimeError("LACT unavailable")
        for before, target in ((_BIOS, _BOOST), (_BOOST, _BIOS)):
            with self.subTest(target=target):
                reply = self.session.handle(dict(op="apply", expected=before, patch=target))
                self.assertEqual(reply["previous"], before)
                self.assertEqual(reply["settings"][_TARGET], target[_TARGET])
                self.assertTrue(self.session.handle({"op": "keep"})["kept"])
        self.assertEqual(self.writes, [_BOOST, _BIOS])

    def test_stale_or_locked_target_prevents_other_writes(self):
        self.target = 87
        with self.assertRaises(ValueError):
            self.apply_game()
        self.target = 0
        self.cpu["locked"] = ["pl1"]
        with self.assertRaises(ValueError):
            self.apply_game()
        self.assertIsNone(self.session.pending)
        self.assertEqual(self.writes, [])

    def test_combined_apply_revert_and_keep(self):
        reply = self.apply_game()
        self.assertEqual(reply["previous"], _NORMAL)
        self.assertEqual(self.session.pending, _NORMAL)
        self.assertEqual(self.session.applied, _GAME)
        self.assertEqual(reply["seconds"], helper.TIMEOUT)
        self.assert_state(_GAME)
        self.assertTrue(self.session.handle({"op": "revert"})["restored"])
        self.assert_state(_NORMAL)
        self.assertIsNone(self.session.pending)
        self.apply_game()
        self.assertTrue(self.session.handle({"op": "keep"})["kept"])
        self.session.restore()
        self.assert_state(_GAME)
        self.assertEqual(self.gpu_write.call_args_list, [call(87), call(0), call(87)])

    def test_timeout_restores_all_devices_and_preserves_external_changes(self):
        self.apply_game()
        self.cpu["pl1"] = 60
        self.lact = "name:Other"
        self.clock.monotonic.return_value = self.session.deadline
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.assert_state(_NORMAL | {"pl1": 60, "lact_profile": "name:Other"})
        self.assertIsNone(self.session.pending)
        self.assertEqual(self.gpu_write.call_args_list, [call(87), call(0)])

    def test_mismatched_gpu_readback_restores_other_devices(self):
        self.gpu_write.side_effect = None
        with self.assertRaises(ValueError):
            self.apply_game()
        self.assert_state(_NORMAL)
        self.assertIsNone(self.session.pending)

    def test_changed_target_cannot_be_confirmed(self):
        self.apply_game()
        self.target = 0
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.assert_state(_NORMAL)
        self.assertIsNone(self.session.pending)
        self.gpu_write.assert_called_once_with(87)

    def fail_after_change(self, value):
        self.set_target(value)
        if value == 87:
            raise RuntimeError("GPU readback failed")

    def test_gpu_failure_after_change_restores_each_attempted_device(self):
        self.gpu_write.side_effect = self.fail_after_change
        with self.assertRaises(RuntimeError):
            self.apply_game()
        self.assert_state(_NORMAL)
        self.assertIsNone(self.session.pending)
        self.assertEqual(self.gpu_write.call_args_list, [call(87), call(0)])
        attempted = self.writes[: self.writes.index(_BOOST) + 1]
        rollback = [profiles.expected(_NORMAL, group) for group in reversed(attempted)]
        self.assertEqual(self.writes, attempted + rollback)

    def test_lact_failure_after_switch_rolls_back_other_devices(self):
        def fail_after_switch(selection):
            state = self.select_lact(selection)
            if selection == "name:Game":
                raise RuntimeError("LACT readback failed")
            return state

        self.lact_state.side_effect = fail_after_switch
        with self.assertRaises(RuntimeError):
            self.apply_game()
        self.assert_state(_NORMAL)
        self.assertIsNone(self.session.pending)
        self.assertIn({"lact_profile": "name:Game"}, self.writes)
        self.assertIn({"lact_profile": "default"}, self.writes)

    def test_failed_gpu_rollback_can_be_retried_without_replaying_other_devices(self):
        def fail_twice(value):
            if value == 87:
                self.set_target(value)
                raise RuntimeError("GPU readback failed")
            raise RuntimeError("GPU unavailable")

        self.gpu_write.side_effect = fail_twice
        with self.assertRaises(controller.RestoreError) as failure:
            self.apply_game()
        self.assertEqual(failure.exception.pending, _BIOS)
        self.assertEqual(self.session.pending, _BIOS)
        self.assert_state(_NORMAL | _BOOST)
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.writes.clear()
        self.gpu_write.side_effect = self.set_target
        self.session.restore()
        self.assertEqual(self.writes, [_BIOS])
        self.assert_state(_NORMAL)
        self.assertIsNone(self.session.pending)

    def test_gpu_restore_failure_does_not_block_cpu_dell_or_lact(self):
        self.apply_game()
        self.gpu_write.side_effect = RuntimeError("GPU offline")
        with self.assertRaises(controller.RestoreError):
            self.session.restore()
        self.assertEqual(self.session.pending, _BIOS)
        self.assertEqual(self.session.applied, _BOOST)
        self.assert_state(_NORMAL | _BOOST)
        self.writes.clear()
        self.gpu_write.side_effect = self.set_target
        self.session.restore()
        self.assertEqual(self.writes, [_BIOS])
        self.assert_state(_NORMAL)

    def test_lact_restore_failure_does_not_block_gpu(self):
        self.apply_game()
        self.lact_state.side_effect = RuntimeError("LACT offline")
        with self.assertRaises(controller.RestoreError):
            self.session.restore()
        self.assertEqual(self.session.pending, {"lact_profile": "default"})
        self.assertEqual(self.target, 0)
        self.lact_state.side_effect = self.select_lact
        self.session.restore()
        self.assert_state(_NORMAL)
        self.assertEqual(self.gpu_write.call_args_list, [call(87), call(0)])

    def test_revert_skips_target_already_restored_by_firmware(self):
        self.apply_game()
        self.target = 0
        self.session.restore()
        self.assert_state(_NORMAL)
        self.gpu_write.assert_called_once_with(87)

    def automatic_service(self, game, normal):
        config = dict(switch=True, ac="Game", dc="Normal", profiles=dict(Game=game, Normal=normal))
        checked = profiles.checked_config(deepcopy(config))
        policy = automation.compile_policy(checked, checked["profiles"])
        self.assertTrue(policy["enabled"])
        root = MagicMock()
        root.__truediv__.return_value.exists.return_value = False
        power = Mock()
        power.status.return_value = {"active": True}
        app = service.Service(1001, root, power=power)
        app.configure(policy)
        app.meter.sample.return_value = {"ac": True}
        return app

    def test_game_exit_restores_graphics_and_processor_without_saved_fallback(self):
        self.boost = False
        game = _GAME | {"gpu_dynamic_boost": True}
        app = self.automatic_service(game, _NORMAL)
        app.configure(
            dict(
                enabled=True,
                rules=[dict(profile="Game", program="HTGame.exe")],
                profiles={"Game": game},
                fallback="",
                restore_on_exit=True,
            )
        )
        with patch.object(automation, "running", return_value={"HTGame.exe"}):
            app.tick(100)
        self.assert_state(game)
        app.tick(101)
        self.assert_state(_NORMAL | {"gpu_dynamic_boost": False})
        self.assertIsNone(app.program)
        self.assertFalse(app.issue)

    def test_boost_released_when_switching_to_existing_profile(self):
        self.boost = False
        app = self.automatic_service(_GAME | {"gpu_dynamic_boost": True}, _NORMAL)
        app.tick(100)
        self.assertEqual(app.active, "Game")
        self.assertTrue(self.boost)
        self.assert_state(_GAME | {"gpu_dynamic_boost": True})
        app.tick(101)
        app.meter.sample.return_value = {"ac": False}
        app.tick(102)
        self.assertEqual(app.active, "Normal")
        self.assert_state(_NORMAL | {"gpu_dynamic_boost": False})
        self.assertEqual(self.boost_write.call_args_list, [call(True), call(False)])
        self.assertEqual(
            profiles.diff({"gpu_dynamic_boost": True, "pl1": 25}, {"pl1": 35}), {"pl1": 35}
        )

    def test_boost_type_readback_and_trial_restore(self):
        key = "gpu_dynamic_boost"
        self.boost = False
        for invalid in (0, 1, None, "true"):
            with self.assertRaises(ValueError):
                profiles.validate_saved({key: invalid})
            with self.assertRaises(ValueError):
                controller.validate({key: invalid})
        request = dict(op="apply", expected={key: False}, patch={key: True})
        self.session.handle(request)
        self.assertTrue(self.boost)
        self.session.handle({"op": "revert"})
        self.assertFalse(self.boost)
        self.session.handle(request)
        self.boost = False
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.assertFalse(self.boost)
        self.boost_write.side_effect = lambda _: None
        with self.assertRaises(ValueError):
            self.session.handle(request)

    def test_boost_failure_recovers_gaming_controls(self):
        self.boost = False

        def fail(value):
            self.boost = value
            if value:
                raise RuntimeError("unavailable")

        self.boost_write.side_effect = fail
        with self.assertRaises(RuntimeError):
            controller.apply_settings(_GAME | {"gpu_dynamic_boost": True})
        self.assert_state(_NORMAL | {"gpu_dynamic_boost": False})

    def test_ac_and_battery_switch_full_profiles_once(self):
        app = self.automatic_service(_GAME, _NORMAL)
        app.tick(100)
        self.assertEqual(app.active, "Game")
        self.assert_state(_GAME)
        self.assertIsNone(app.session.pending)
        self.assertEqual(len(self.writes), 4)
        app.tick(101)
        self.assertEqual(len(self.writes), 4)
        app.meter.sample.return_value = {"ac": False}
        app.tick(102)
        self.assertEqual(app.active, "Normal")
        self.assert_state(_NORMAL)
        self.assertEqual(self.gpu_write.call_args_list, [call(87), call(0)])
        self.assertIsNone(app.session.pending)

    def test_automatic_partial_profiles_do_not_switch_lact(self):
        self.lact = "auto"
        app = self.automatic_service(_BOOST, _BIOS)
        app.tick(100)
        self.assertEqual(self.target, 87)
        app.meter.sample.return_value = {"ac": False}
        app.tick(101)
        self.assertEqual(self.lact, "auto")
        self.assertEqual(self.writes, [_BOOST, _BIOS])

    def test_automatic_failure_restores_previous_profile_then_retries(self):
        app = self.automatic_service(_GAME, _NORMAL)
        app.meter.sample.return_value = {"ac": False}
        app.tick(100)
        self.assertEqual(app.active, "Normal")
        self.assertEqual(self.writes, [])

        self.gpu_write.side_effect = self.fail_after_change
        app.meter.sample.return_value = {"ac": True}
        with self.assertLogs(level="WARNING"):
            app.tick(101)
        self.assertTrue(app.issue)
        self.assertEqual(app.active, "Normal")
        self.assert_state(_NORMAL)
        self.assertIsNone(app.session.pending)
        self.gpu_write.side_effect = self.set_target
        self.writes.clear()
        app.tick(130)
        self.assertEqual(self.writes, [])
        app.tick(131)
        self.assertEqual(app.active, "Game")
        self.assertFalse(app.issue)
        self.assert_state(_GAME)
