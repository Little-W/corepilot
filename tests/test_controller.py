"""使用模拟身份、LACT 客户端和硬件验证系统服务的设置与恢复。"""

import io
import json
import os
import stat
import subprocess
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, call, patch

import controller
import helper
import lact_client


def state(active=None, auto=False):
    return dict(profiles={"游戏": {}, "安静": {}}, current_profile=active, auto_switch=auto)


class IdentityTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(controller.os, "geteuid", return_value=0))
        self.enterContext(patch.dict(os.environ, COREPILOT_UID="1234", PYTHONPATH="/home/example"))
        self.account = self.enterContext(patch.object(controller.pwd, "getpwuid"))
        self.account.return_value = SimpleNamespace(pw_uid=1234, pw_gid=100)
        self.enterContext(patch.object(controller, "__file__", "/opt/corepilot/controller.py"))
        self.metadata = {
            Path(p): SimpleNamespace(st_uid=0, st_mode=stat.S_IFDIR | 0o755)
            for p in ("/", "/opt", "/opt/corepilot")
        }
        self.client = Path("/opt/corepilot/lact_client.py")
        self.metadata[self.client] = SimpleNamespace(st_uid=0, st_mode=stat.S_IFREG | 0o644)
        self.enterContext(patch.object(Path, "lstat", lambda path: self.metadata[path]))
        self.run = self.enterContext(patch.object(subprocess, "run"))
        for name in ("set_profile", "list_profiles"):
            self.enterContext(
                patch.object(lact_client, name, side_effect=AssertionError("root 调用了 LACT"))
            )

    def test_isolated_reader_and_writer(self):
        self.run.side_effect = [
            SimpleNamespace(stdout=json.dumps(data)) for data in (state(), state("游戏"))
        ]
        controller.apply_settings({"lact_profile": "name:游戏"})
        self.assertEqual(self.run.call_count, 2)
        for args, selection in zip(self.run.call_args_list, [None, "name:游戏"]):
            cmd = args.args[0]
            self.assertEqual(cmd[:5], ["/usr/bin/python3", "-I", "-B", "-S", "-c"])
            self.assertEqual(cmd[6:], [str(self.client), "1234", "100"])
            self.assertNotIn("游戏", "".join(cmd))
            kw = args.kwargs
            self.assertEqual((kw["user"], kw["group"], kw["extra_groups"]), (1234, 100, []))
            self.assertEqual(kw["cwd"], "/")
            self.assertEqual(kw["env"], {"LC_ALL": "C.UTF-8"})
            self.assertTrue(kw["close_fds"])
            self.assertTrue(kw["check"])
            self.assertGreater(kw["timeout"], 0)
            self.assertEqual(json.loads(kw["input"]), selection)

    def test_invalid_account_never_starts_child(self):
        for raw in ("", "0", "-1", " +1", "１", "4294967295", "999999999999"):
            with (
                self.subTest(raw=raw),
                patch.dict(os.environ, COREPILOT_UID=raw),
                self.assertRaises(PermissionError),
            ):
                controller.lact_values()
        self.account.return_value.pw_gid = 0
        with self.assertRaises(PermissionError):
            controller.lact_values()
        self.account.side_effect = KeyError()
        with self.assertRaises(PermissionError):
            controller.lact_values()
        self.run.assert_not_called()

    def test_reject_untrusted_ancestors_and_module(self):
        for path, field, value in (
            (Path("/opt"), "st_uid", 1234),
            (Path("/opt/corepilot"), "st_mode", stat.S_IFDIR | 0o775),
            (self.client, "st_mode", stat.S_IFLNK | 0o777),
            (self.client, "st_mode", stat.S_IFREG | 0o666),
        ):
            with (
                self.subTest(path=path),
                patch.object(self.metadata[path], field, value),
                self.assertRaises(PermissionError),
            ):
                controller.lact_values()
        self.run.assert_not_called()

    def test_child_failure_never_falls_back_to_root(self):
        for out in (
            b"bad",
            b'{"error":"denied"}',
            b'{"auto_switch":false}',
            b'{"profiles":[],"current_profile":1,"auto_switch":false}',
        ):
            self.run.return_value.stdout = out
            with self.assertRaises(RuntimeError):
                controller.lact_values()
        self.run.side_effect = subprocess.TimeoutExpired("python3", 6)
        with self.assertRaisesRegex(RuntimeError, "超时"):
            controller.lact_values()

    def test_worker_checks_identity_before_loading_client(self):
        with (
            patch("sys.argv", ["-c", str(self.client), "1234", "100"]),
            patch("os.getresuid", return_value=(1234,) * 3),
            patch("os.getresgid", return_value=(100,) * 3),
            patch("os.getgroups", return_value=[0]) as groups,
            patch("runpy.run_path") as loader,
        ):
            with self.assertRaises(SystemExit):
                exec(controller._LACT_WORKER, {})
            loader.assert_not_called()
            groups.return_value = []
            for selection, active, auto in (
                (None, None, False),
                ("name:游戏", "游戏", False),
                ("default", None, False),
                ("auto", None, True),
            ):
                select = Mock(return_value=state(active, auto))
                loader.return_value = dict(list_profiles=Mock(return_value=state()), set_profile=select)
                output = io.StringIO()
                with (
                    patch("sys.stdin", io.StringIO(json.dumps(selection))),
                    patch("sys.stdout", output),
                ):
                    exec(controller._LACT_WORKER, {})
                result = json.loads(output.getvalue())
                self.assertEqual(result["current_profile"], active)
                self.assertEqual(result["auto_switch"], auto)
                self.assertEqual(result["profiles"], ["游戏", "安静"])
                if selection is None:
                    select.assert_not_called()
                else:
                    select.assert_called_once_with(active, auto_switch=auto)


class RecoveryTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(helper, "Telemetry"))
        self.enterContext(patch.object(helper, "_stopping", False))
        self.enterContext(patch.object(controller.os, "geteuid", return_value=1234))
        self.cpu = {"pl1": 45, "locked": []}
        self.dell = {"dell_brightness": 1}
        self.lact = state()
        self.cpu_read = self.enterContext(
            patch.object(controller.hardware, "read_settings", side_effect=self.cpu.copy)
        )
        self.dell_read = self.enterContext(
            patch.object(controller.dell, "read_settings", side_effect=self.dell.copy)
        )
        self.lact_read = self.enterContext(
            patch.object(lact_client, "list_profiles", side_effect=self.lact.copy)
        )
        self.cpu_write = self.enterContext(
            patch.object(controller.hardware, "apply_settings", side_effect=self.cpu.update)
        )
        self.dell_write = self.enterContext(
            patch.object(controller.dell, "apply_settings", side_effect=self.dell.update)
        )
        self.lact_write = self.enterContext(
            patch.object(lact_client, "set_profile", side_effect=self.select)
        )
        self.before = dict(pl1=45, dell_brightness=1, lact_profile="default")
        self.target = dict(pl1=35, dell_brightness=2, lact_profile="name:游戏")
        self.session = helper.Session()

    def select(self, name, *, auto_switch):
        self.lact.update(state(name, auto_switch))
        return self.lact

    def apply(self):
        return self.session.handle(dict(op="apply", expected=self.before, patch=self.target))

    def test_single_lact_write_loses_reply_after_switch(self):
        def interrupted(name, *, auto_switch):
            self.select(name, auto_switch=auto_switch)
            if name:
                raise OSError("连接中断")

        self.lact.update(state("安静", True))
        self.lact_write.side_effect = interrupted
        with self.assertRaisesRegex(OSError, "连接中断"):
            controller.apply_settings({"lact_profile": "name:游戏"})
        self.assertTrue(self.lact["auto_switch"])
        self.assertEqual(
            self.lact_write.call_args_list,
            [call("游戏", auto_switch=False), call(None, auto_switch=True)],
        )
        self.cpu_read.assert_not_called()
        self.dell_read.assert_not_called()

    def test_single_profile_readback_mismatch_restores_named_profile(self):
        self.lact.update(state("安静"))
        self.lact_write.side_effect = None
        with self.assertRaisesRegex(RuntimeError, "回读"):
            controller.apply_settings({"lact_profile": "default"})
        self.lact_write.assert_called_with("安静", auto_switch=False)

    def test_invalid_profile_prevents_all_writes(self):
        for name in ("name:   ", "name:缺失"):
            with self.assertRaises(ValueError):
                controller.apply_settings(dict(self.target, lact_profile=name))
        self.cpu_write.assert_not_called()
        self.dell_write.assert_not_called()
        self.lact_write.assert_not_called()

    def test_failed_apply_and_rollback_keep_only_failed_fields(self):
        self.lact_write.side_effect = [OSError("应用失败"), OSError("LACT 离线")]
        with self.assertRaisesRegex(controller.RestoreError, "应用失败.*LACT 离线"):
            self.apply()
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertEqual(self.dell["dell_brightness"], 1)
        self.assertEqual(self.session.pending, {"lact_profile": "default"})
        self.assertIsNotNone(self.session.deadline)
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.lact_write.side_effect = self.select
        self.session.restore()
        self.assertIsNone(self.session.pending)
        self.assertEqual(self.cpu_write.call_count, 2)

    def test_offline_lact_does_not_prevent_cpu_or_dell_restore(self):
        self.apply()
        self.lact_read.side_effect = OSError("连接中断")
        self.lact_write.side_effect = OSError("离线")
        with self.assertRaisesRegex(controller.RestoreError, "lact_profile"):
            self.session.restore()
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertEqual(self.dell["dell_brightness"], 1)
        self.assertEqual(self.session.pending, {"lact_profile": "default"})
        with self.assertRaises(ValueError):
            self.session.handle({"op": "keep"})
        self.lact_read.side_effect = self.lact.copy
        self.lact_write.side_effect = self.select
        self.session.restore()
        self.assertIsNone(self.session.pending)
        self.assertIsNone(self.lact["current_profile"])
        self.assertEqual(self.cpu_write.call_count, 2)
        self.assertEqual(self.dell_write.call_count, 2)

    def test_multiple_failures_and_external_change_before_retry(self):
        self.apply()
        self.cpu_write.side_effect = OSError("CPU")
        self.dell_write.side_effect = OSError("Dell")
        with self.assertRaisesRegex(controller.RestoreError, "Dell.*CPU"):
            self.session.restore()
        self.assertIsNone(self.lact["current_profile"])
        self.assertEqual(self.session.pending, {"pl1": 45, "dell_brightness": 1})
        self.cpu["pl1"] = 40
        self.dell_write.side_effect = self.dell.update
        self.assertIn("外部", self.session.restore())
        self.assertEqual(self.cpu["pl1"], 40)
        self.assertEqual(self.dell["dell_brightness"], 1)
        self.assertIsNone(self.session.pending)
        self.assertEqual(self.lact_write.call_count, 2)

    def test_session_rejects_valid_but_different_profile_on_readback(self):
        self.lact_read.side_effect = [state(), state(), state("游戏"), state("游戏", True), state()]
        with self.assertRaisesRegex(ValueError, "显卡方案.*回读"):
            self.apply()
        self.assertIsNone(self.session.pending)
        self.assertIsNone(self.lact["current_profile"])
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertEqual(self.dell["dell_brightness"], 1)

    def test_changed_profile_cannot_be_confirmed(self):
        self.apply()
        self.lact.update(state("安静"))
        with self.assertRaisesRegex(ValueError, "显卡方案"):
            self.session.handle({"op": "keep"})
        self.assertIsNone(self.session.pending)
        self.assertEqual(self.lact["current_profile"], "安静")
        self.assertEqual(self.cpu["pl1"], 45)
        self.lact_write.assert_called_once_with("游戏", auto_switch=False)

    def test_restore_readback_mismatch_remains_pending(self):
        self.apply()
        self.lact_write.side_effect = None
        with self.assertRaisesRegex(controller.RestoreError, "回读"):
            self.session.restore()
        self.assertEqual(self.session.pending, {"lact_profile": "default"})
        self.lact_write.assert_called_with(None, auto_switch=False)
        self.assertEqual(self.lact_write.call_count, 2)

    def test_cpu_read_error_preserves_independent_external_changes(self):
        self.apply()
        self.cpu_read.side_effect = OSError("CPU 离线")
        self.lact.update(state("安静"))
        self.dell["dell_brightness"] = 0
        self.assertIn("外部", self.session.restore())
        self.assertEqual(self.cpu["pl1"], 45)
        self.assertEqual(self.dell["dell_brightness"], 0)
        self.assertEqual(self.lact["current_profile"], "安静")

    def test_confirmation_must_finish_before_deadline(self):
        self.apply()
        with patch.object(helper, "time") as clock:
            clock.monotonic.side_effect = [self.session.deadline - 1, self.session.deadline]
            with self.assertRaisesRegex(ValueError, "超时"):
                self.session.handle({"op": "keep"})
        self.assertIsNone(self.session.pending)
        self.assertIsNone(self.lact["current_profile"])
        self.assertEqual(self.cpu["pl1"], 45)

    def test_automatic_selection_can_change_active_name(self):
        self.target["lact_profile"] = "auto"
        self.apply()
        self.lact.update(state("安静", True))
        self.assertTrue(self.session.handle({"op": "keep"})["kept"])
        self.assertIsNone(self.session.pending)
