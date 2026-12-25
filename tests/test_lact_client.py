"""Wire-level tests with a simulated LACT Unix socket."""

import io
import json
import struct
import unittest
from copy import deepcopy
from unittest.mock import patch

import lact_client as lact


class Daemon:
    def __init__(self):
        self.state = dict(
            profiles={"游戏": None, "省电": None},
            current_profile=None,
            auto_switch=True,
            profile_hooks={"游戏": {"activated": "existing"}},
        )
        self.config = {"fan_control_enabled": False, "unknown": 17}
        self.requests = []
        self.uid = 0
        self.reply = None

    def __enter__(self):
        return self

    def __exit__(self, *args):
        pass

    def settimeout(self, value):
        assert value > 0

    def connect(self, path):
        assert path == "/run/corepilot-gpu/control.sock"

    def getsockopt(self, *args):
        return struct.pack("3i", 1, self.uid, 0)

    def sendall(self, data):
        assert data.endswith(b"\n") and data.count(b"\n") == 1
        self.requests.append(json.loads(data))

    def makefile(self, mode):
        if self.reply is not None:
            return io.BytesIO(self.reply)
        packet = self.requests[-1]
        cmd = packet["command"]
        args = packet.get("args", {})
        response = None
        if cmd == "list_profiles":
            assert args == {"include_state": False}
            response = self.state
        elif cmd == "set_profile":
            self.state.update(current_profile=args["name"], auto_switch=args["auto_switch"])
        elif cmd == "get_gpu_config":
            response = self.config
        elif cmd == "set_gpu_config":
            self.config = args["config"]
            response = 12
        elif cmd == "confirm_pending_config":
            assert args in ({"command": "confirm"}, {"command": "revert"})
        elif cmd not in {"create_profile", "delete_profile", "move_profile", "set_profile_rule"}:
            raise AssertionError(packet)
        return io.BytesIO(json.dumps(dict(status="ok", data=response)).encode() + b"\n")


class ClientTests(unittest.TestCase):
    def setUp(self):
        self.server = Daemon()
        self.sock = self.enterContext(patch("lact_client.socket.socket", return_value=self.server))
        self.client = lact.LactClient()
        self.snapshot = dict(
            id="GPU-1", profiles=deepcopy(self.server.state), config=deepcopy(self.server.config)
        )

    def writes(self):
        return [
            p for p in self.server.requests if p["command"] not in {"list_profiles", "get_gpu_config"}
        ]

    def test_service_switch_and_restore(self):
        self.assertTrue(lact.list_profiles()["auto_switch"])
        self.assertEqual(lact.set_profile("游戏")["current_profile"], "游戏")
        self.assertFalse(lact.set_profile("游戏")["auto_switch"])
        self.assertEqual(
            self.writes(), [dict(command="set_profile", args=dict(name="游戏", auto_switch=False))]
        )
        self.assertIsNone(lact.set_profile(None)["current_profile"])
        self.assertTrue(lact.set_profile(None, auto_switch=True)["auto_switch"])

    def test_invalid_profile_never_submits(self):
        for name in ("", 3, "未知", "\n", True):
            with self.assertRaises(lact.LactError):
                lact.set_profile(name)
        with self.assertRaises(lact.LactError):
            lact.set_profile("游戏", auto_switch=True)
        self.assertFalse(self.writes())

    def test_management(self):
        self.client.create_profile("训练", {"profile": "游戏"})
        self.client.move_profile("省电", 0)
        self.client.set_rule("游戏", {"type": "gamemode", "filter": None}, None)
        self.client.delete_profile("省电")
        self.assertEqual(
            [r["command"] for r in self.writes()],
            ["create_profile", "move_profile", "set_profile_rule", "delete_profile"],
        )
        self.assertEqual(self.writes()[2]["args"]["hooks"], self.server.state["profile_hooks"]["游戏"])
        with self.assertRaises(lact.LactError):
            self.client.set_rule("游戏", None, {"type": "gamemode"})

    def test_confirm_and_revert(self):
        for keep, choice in [(True, "confirm"), (False, "revert")]:
            self.snapshot["config"] = self.server.config
            value = dict(self.server.config, power_cap=103 if keep else 101)
            with patch("lact_client.time.monotonic", return_value=20):
                self.assertEqual(self.client.trial(self.snapshot, value), 32)
                with self.assertRaises(lact.LactError):
                    self.client.set_profile("游戏")
                self.client.finish(keep)
            self.assertEqual(
                self.writes()[-1], dict(command="confirm_pending_config", args=dict(command=choice))
            )
            with self.assertRaises(lact.LactError):
                self.client.finish(keep)

    def test_changed_profile_and_other_pending_config(self):
        self.server.state["current_profile"] = "省电"
        with self.assertRaises(lact.LactError):
            self.client.trial(self.snapshot, {})
        self.assertFalse(self.writes())
        self.server.state["current_profile"] = None
        self.client.trial(self.snapshot, {"power_cap": 77})
        self.server.config["power_cap"] = 88
        with self.assertRaises(lact.LactError):
            self.client.finish(True)
        self.assertEqual(len(self.writes()), 1)

    def test_timeout_never_confirms(self):
        with patch("lact_client.time.monotonic", return_value=1):
            self.client.trial(self.snapshot, {"power_cap": 105})
        with patch("lact_client.time.monotonic", return_value=14):
            with self.assertRaises(lact.LactError):
                self.client.finish(False)
        self.assertEqual(len(self.writes()), 1)

    def test_monitor_only_guards_transport(self):
        self.client.set_monitor_only(True)
        self.assertTrue(self.client.list_profiles()["auto_switch"])
        for name, args in [
            ("set_profile", ("游戏",)),
            ("create_profile", ("新方案",)),
            ("delete_profile", ("游戏",)),
            ("move_profile", ("游戏", 1)),
            ("set_rule", ("游戏", None, None)),
            ("trial", (self.snapshot, {"power_cap": 99})),
        ]:
            with self.assertRaises(lact.LactError):
                getattr(self.client, name)(*args)
        self.assertFalse(self.writes())
        self.client.set_monitor_only(False)
        self.client.trial(self.snapshot, {"power_cap": 99})
        self.client.set_monitor_only(True)
        with self.assertRaises(lact.LactError):
            self.client.finish(True)
        self.assertEqual(len(self.writes()), 1)
        self.client.close()
        self.client.close()
        with self.assertRaises(lact.LactError):
            self.client.list_profiles()

    def test_access_and_protocol_errors(self):
        self.server.uid = 1000
        with self.assertRaises(lact.LactError):
            lact.list_profiles()
        self.assertFalse(self.server.requests)
        self.server.uid = 0
        for reply in (b"", b"bad\n", b'{"status":"ok","data":null}\n', b'{"data":{},"status":"ok"}'):
            self.server.reply = reply
            with self.assertRaises(lact.LactError):
                lact.list_profiles()
        self.server.reply = (
            b'{"status":"error","data":{"description":"busy","source":{"description":"pending"}}}\n'
        )
        with self.assertRaisesRegex(lact.LactError, "busy.*pending"):
            lact.list_profiles()
        for exc in (PermissionError(), TimeoutError(), ConnectionRefusedError()):
            self.sock.side_effect = exc
            with self.assertRaises(lact.LactError):
                lact.list_profiles()


if __name__ == "__main__":
    unittest.main()
