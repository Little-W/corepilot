"""在临时目录中模拟 NVIDIA 驱动和 nvidia-powerd 的生命周期。"""

import json
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import gpu_boost as boost
import power_owner

UNIT = "nvidia-powerd.service"
FIRST = "a" * 32
SECOND = "b" * 32


class BoostTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.gpus = root / "gpus"
        self.power = self.gpus / "0000:01:00.0" / "power"
        self.power.parent.mkdir(parents=True)
        self.power.write_text("Runtime D3 status: Disabled\nNotebook Dynamic Boost:     Supported\n")
        self.mark = root / "run" / "gpu-boost.json"
        self.mark.parent.mkdir()
        self.enterContext(patch.object(boost, "_GPUS", self.gpus))
        self.enterContext(patch.object(boost, "_MARK", self.mark))
        self.uid = self.enterContext(patch.object(boost.os, "geteuid", return_value=0))
        self.enterContext(patch.object(subprocess, "run", side_effect=AssertionError))
        self.command = self.enterContext(patch.object(boost, "_systemctl", side_effect=self.systemctl))
        self.props = dict(Id=UNIT, LoadState="loaded", UnitFileState="disabled")
        self.state("")
        self.actions = []
        self.on_start = lambda: self.state(FIRST)
        self.on_stop = lambda: self.state("")

    def state(self, invocation):
        self.props.update(
            InvocationID=invocation,
            ActiveState="active" if invocation else "inactive",
            SubState="running" if invocation else "dead",
        )

    def systemctl(self, action, *args):
        self.assertEqual(args[-1], UNIT)
        if action == "show":
            self.assertIn("InvocationID", args[0])
            return "".join(f"{key}={value}\n" for key, value in self.props.items())
        self.assertEqual(args, (UNIT,))
        self.actions.append(action)
        if action == "start":
            self.on_start()
        elif action == "stop":
            self.on_stop()
        else:
            self.fail(action)
        return ""

    def test_own_request_and_repeated_operations(self):
        self.assertIs(boost.read(), False)
        boost.apply(True)
        boost.apply(True)
        self.assertIs(boost.read(), True)
        self.assertEqual(json.loads(self.mark.read_text()), {"requested": True, "invocation_id": FIRST})
        self.assertEqual(self.mark.stat().st_mode & 0o777, 0o600)
        boost.apply(False)
        boost.restore()
        self.assertIs(boost.read(), False)
        self.assertFalse(self.mark.exists())
        self.assertEqual(self.actions, ["start", "stop"])

    def test_existing_service_only_records_request(self):
        self.state(FIRST)
        self.assertIs(boost.read(), False)
        boost.apply(False)
        boost.apply(True)
        self.assertIs(boost.read(), True)
        self.assertEqual(json.loads(self.mark.read_text()), {"requested": True, "invocation_id": ""})
        boost.apply(False)
        self.assertIs(boost.read(), False)
        self.assertFalse(self.mark.exists())
        self.assertEqual(self.actions, [])

    def test_external_restart_releases_ownership(self):
        boost.apply(True)
        self.state(SECOND)
        self.assertIs(boost.read(), False)
        boost.restore()
        self.assertFalse(self.mark.exists())
        self.assertEqual(self.actions, ["start"])
        self.assertEqual(self.props["InvocationID"], SECOND)

    def test_new_request_after_external_restart_does_not_claim_instance(self):
        boost.apply(True)
        self.state(SECOND)
        boost.apply(True)
        self.assertIs(boost.read(), True)
        boost.restore()
        self.assertEqual(self.actions, ["start"])

    def test_external_stop_and_driver_disappearance(self):
        boost.apply(True)
        self.state("")
        self.assertIs(boost.read(), False)
        boost.restore()
        self.assertFalse(self.mark.exists())
        boost.apply(True)
        self.power.unlink()
        self.assertIsNone(boost.read())
        boost.restore()
        self.assertEqual(self.actions, ["start", "start", "stop"])

    def test_only_exact_driver_support_on_any_gpu(self):
        for value in ("Not Supported", "?", "Supported (disabled)", ""):
            self.power.write_text(f"Notebook Dynamic Boost: {value}\nOther: Supported\n")
            self.assertIsNone(boost.read())
            with self.assertRaises(RuntimeError):
                boost.apply(True)
        self.command.assert_not_called()
        other = self.gpus / "0000:02:00.0" / "power"
        other.parent.mkdir()
        other.write_text("Notebook Dynamic Boost:\tSupported\n")
        self.assertIs(boost.read(), False)

    def test_no_service_access_for_non_root_or_invalid_requests(self):
        for value in (1, 0, 1.0, None, "", "false"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                boost.apply(value)
        self.uid.return_value = 1000
        self.assertIsNone(boost.read())
        with self.assertRaises(PermissionError):
            boost.apply(True)
        with self.assertRaises(PermissionError):
            boost.apply(False)
        boost.restore()
        self.command.assert_not_called()

    def test_unavailable_or_unstable_units(self):
        for change in (
            dict(Id="alias.service"),
            dict(LoadState="not-found"),
            dict(LoadState="masked"),
            dict(UnitFileState="masked-runtime"),
            dict(UnitFileState="masked"),
            dict(UnitFileState="transient"),
            dict(ActiveState="activating"),
            dict(ActiveState="deactivating"),
            dict(ActiveState="active", SubState="exited", InvocationID=FIRST),
            dict(ActiveState="active", SubState="running", InvocationID="0" * 32),
        ):
            with self.subTest(change=change), patch.dict(self.props, change):
                self.assertIsNone(boost.read())
                with self.assertRaises(RuntimeError):
                    boost.apply(True)
        self.assertEqual(self.actions, [])
        self.assertFalse(self.mark.exists())

    def test_start_did_not_reach_running_state(self):
        self.on_start = lambda: self.props.update(ActiveState="failed")
        with self.assertRaises(RuntimeError):
            boost.apply(True)
        self.assertEqual(self.actions, ["start"])
        self.assertEqual(list(self.mark.parent.iterdir()), [])

    def test_start_timeout_does_not_claim_unknown_instance(self):
        def timeout():
            raise subprocess.TimeoutExpired("systemctl", 6)

        self.on_start = timeout
        with self.assertRaises(RuntimeError):
            boost.apply(True)
        self.state(SECOND)
        boost.restore()
        self.assertEqual(self.actions, ["start"])
        self.assertEqual(list(self.mark.parent.iterdir()), [])

    def test_unidentified_instance_after_start_is_not_stopped(self):
        self.on_start = lambda: self.state("invalid")
        with self.assertRaises(RuntimeError):
            boost.apply(True)
        self.assertEqual(self.actions, ["start"])
        self.assertEqual(list(self.mark.parent.iterdir()), [])

    def test_external_restart_during_verification(self):
        def show_or_change(action, *args):
            if action == "show" and self.mark.exists():
                self.state(SECOND)
            return self.systemctl(action, *args)

        self.command.side_effect = show_or_change
        with self.assertRaises(RuntimeError):
            boost.apply(True)
        self.assertEqual(self.actions, ["start"])
        self.assertFalse(self.mark.exists())
        self.assertEqual(self.props["InvocationID"], SECOND)

    def test_temporary_verification_failure_releases_own_instance(self):
        def fail_once(action, *args):
            if action == "show" and self.mark.exists():
                self.command.side_effect = self.systemctl
                raise subprocess.TimeoutExpired("systemctl", 6)
            return self.systemctl(action, *args)

        self.command.side_effect = fail_once
        with self.assertRaises(RuntimeError):
            boost.apply(True)
        self.assertEqual(self.actions, ["start", "stop"])
        self.assertEqual(list(self.mark.parent.iterdir()), [])

    def test_record_failure_rolls_back_only_known_instance(self):
        with (
            patch.object(Path, "replace", side_effect=OSError("full")),
            self.assertRaises(RuntimeError),
        ):
            boost.apply(True)
        self.assertEqual(self.actions, ["start", "stop"])
        self.assertEqual(list(self.mark.parent.iterdir()), [])

    def test_stop_failure_keeps_record_for_retry(self):
        boost.apply(True)
        self.on_stop = lambda: None
        with self.assertRaises(RuntimeError):
            boost.restore()
        self.assertIs(boost.read(), True)
        self.on_stop = lambda: self.state("")
        boost.restore()
        self.assertFalse(self.mark.exists())
        self.assertEqual(self.actions, ["start", "stop", "stop"])

    def test_stop_verification_preserves_new_instance(self):
        boost.apply(True)
        self.on_stop = lambda: self.state(SECOND)
        boost.restore()
        self.assertFalse(self.mark.exists())
        self.assertEqual(self.actions, ["start", "stop"])
        self.assertEqual(self.props["InvocationID"], SECOND)

    def test_invalid_record_cannot_authorize_stop(self):
        self.state(FIRST)
        for record in (
            "invalid",
            json.dumps(dict(requested=1, invocation_id=FIRST)),
            json.dumps(dict(requested=True, invocation_id="invalid")),
            json.dumps(dict(requested=True, invocation_id=FIRST)) + " " * 512,
            json.dumps(dict(requested=True, invocation_id=FIRST, unit="other.service")),
        ):
            self.mark.write_text(record)
            self.assertIsNone(boost.read())
            with self.assertRaises(RuntimeError):
                boost.restore()
        self.assertEqual(self.actions, [])

    def test_exec_stop_post_with_no_request(self):
        with (
            patch.object(sys, "path", sys.path.copy()),
            patch.object(power_owner, "_systemctl", side_effect=AssertionError),
            patch.object(Path, "open", autospec=True, side_effect=FileNotFoundError) as opened,
        ):
            runpy.run_path(boost.__file__, run_name="__main__")
        self.assertEqual(opened.call_args.args[0], Path("/run/corepilot/gpu-boost.json"))
