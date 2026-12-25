"""Cooling profile transitions with simulated firmware and two independent fans."""

import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import Mock, patch

import controller
import helper
import profiles
import service
from service_text import message


class CoolingTests(unittest.TestCase):
    def setUp(self):
        self.cpu = dict(
            pl1=90,
            pl2=110,
            mmio_pl1=90,
            mmio_pl2=110,
            temp_limit=90,
            offsets={"core": -75.1953125},
            epp_value=128,
        )
        self.dell = dict(
            dell_profile="balanced",
            dell_thermal="balanced",
            dell_fan_cpu=0,
            dell_fan_gpu=0,
            dell_linked=True,
        )
        self.initial = deepcopy(self.cpu | self.dell)
        self.desired = dict(
            dell_profile="performance", dell_fan_cpu=100, dell_fan_gpu=100, **deepcopy(self.cpu)
        )
        self.actions = []
        self.enterContext(
            patch.object(controller.hardware, "read_settings", side_effect=lambda: deepcopy(self.cpu))
        )
        self.enterContext(patch.object(controller.hardware, "apply_settings", side_effect=self.set_cpu))
        self.enterContext(
            patch.object(controller.dell, "read_settings", side_effect=lambda: self.dell.copy())
        )
        self.enterContext(patch.object(controller.dell, "apply_settings", side_effect=self.set_mode))
        self.enterContext(patch.object(controller.gpu_target, "read", return_value=None))
        self.enterContext(patch.object(controller, "lact_values", return_value={}))
        self.enterContext(patch.object(service.firmware, "read_settings", return_value={}))
        for module, name in ((service, "Telemetry"), (service, "Peripherals"), (helper, "Telemetry")):
            self.enterContext(patch.object(module, name))
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        power = Mock()
        power.status.return_value = {"active": True}
        self.app = service.Service(1000, root, power)
        self.client = object()

    def set_mode(self, values):
        self.actions.append("mode")
        self.dell.update(values)
        self.cpu.update(pl1=32, mmio_pl1=32, temp_limit=95, epp_value=64)

    def set_cpu(self, values):
        self.actions.append("cpu")
        self.cpu.update(deepcopy(values))

    def submit(self, op, **kwargs):
        return self.app.request(self.client, dict(op=op, **kwargs), None)

    def start(self):
        self.app.policy["profiles"] = {"game": self.desired}
        self.assertTrue(self.app.transition(-1, "game"))
        self.assertEqual(self.actions, ["mode", "cpu"])
        self.assertEqual(
            self.cpu | self.dell, self.initial | self.desired | {"dell_thermal": "performance"}
        )

    def test_automatic_rechecks_matching_limits_after_mode_change(self):
        self.start()
        self.app.policy["profiles"]["normal"] = profiles.selected(self.initial)
        self.assertTrue(self.app.transition(-1, "normal"))
        self.assertEqual(self.cpu | self.dell, self.initial)
        self.assertFalse(self.app._watched)

    def test_manual_undo_preserves_power_if_firmware_resets_it_twice(self):
        change = profiles.diff(self.initial, self.desired)
        target = profiles.mode_patch(self.initial, self.desired, change)
        self.assertEqual(target["pl1"], 90)
        self.submit("apply", patch=target, expected=profiles.expected(self.initial, target))
        self.assertTrue(self.submit("revert")["restored"])
        self.assertEqual(self.cpu | self.dell, self.initial)
        self.assertEqual(self.actions, ["mode", "cpu", "mode", "cpu"])

    def test_only_mode_restore_includes_affected_limits(self):
        target = profiles.diff(self.initial, {"dell_profile": "performance"})
        self.submit("apply", patch=target, expected=profiles.expected(self.initial, target))
        self.assertEqual(self.cpu["pl1"], 32)
        self.submit("revert")
        self.assertEqual(self.cpu | self.dell, self.initial)

    def test_apply_failure_recovers_mode_before_power(self):
        def change_on_first_write(values):
            if self.actions == ["mode"]:
                self.actions.append("failed")
                raise OSError("offline")
            self.set_cpu(values)

        with patch.object(controller.hardware, "apply_settings", side_effect=change_on_first_write):
            with self.assertRaises(OSError):
                controller.apply_settings(self.desired | {"dell_thermal": "performance"})
        self.assertEqual(self.cpu | self.dell, self.initial)
        self.assertEqual(self.actions, ["mode", "failed", "mode", "cpu"])

    def test_changes_before_keep_prevent_confirmation(self):
        target = profiles.mode_patch(
            self.initial, self.desired, profiles.diff(self.initial, self.desired)
        )
        self.submit("apply", patch=target, expected=profiles.expected(self.initial, target))
        self.dell["dell_fan_cpu"] = 70
        with self.assertRaises(ValueError):
            self.submit("keep")
        self.assertEqual(self.dell["dell_profile"], "balanced")
        self.assertEqual(self.dell["dell_fan_cpu"], 70)
        self.assertIsNone(self.app.session.pending)

    def test_scan_reports_changes_once_and_does_not_rewrite(self):
        self.start()
        self.app.tick(100)
        rev = self.app.revision
        self.dell.update(dell_fan_gpu=44)
        self.cpu.update(mmio_pl1=75)
        self.app.tick(103)
        self.assertEqual(self.app.revision, rev)
        self.app.tick(105)
        self.assertEqual(self.app.revision, rev + 1)
        self.assertIn("MMIO", self.app.status()["issue"])
        self.assertIn("GPU", self.app.status()["issue"])
        with patch("i18n._language", "en"):
            self.assertIn("Graphics fan boost", message(self.app.status()["issue"]))
        self.app.tick(110)
        self.assertEqual(self.app.revision, rev + 1)
        self.dell.update(dell_fan_gpu=100)
        self.cpu.update(mmio_pl1=90)
        self.app.tick(115)
        self.assertEqual(self.app.revision, rev + 2)
        self.assertEqual(self.app.status()["issue"], "")
        self.assertEqual(self.actions, ["mode", "cpu"])

    def test_confirmation_arms_monitor_without_auto_switching(self):
        target = profiles.mode_patch(
            self.initial, self.desired, profiles.diff(self.initial, self.desired)
        )
        self.submit(
            "apply", patch=target, expected=profiles.expected(self.initial, target), name="performance"
        )
        self.submit("keep")
        self.cpu["offsets"]["core"] = 0
        self.app.tick(120)
        self.assertIn("电压", self.app.status()["issue"])

    def test_hidden_thermal_pair_is_one_option(self):
        self.assertEqual(
            profiles.visible_settings(self.initial).keys(),
            profiles.selected(self.initial).keys() - {"dell_thermal"},
        )
        self.assertNotEqual(
            profiles.describe("dell_profile", "balanced"),
            profiles.describe("dell_profile", "performance"),
        )
