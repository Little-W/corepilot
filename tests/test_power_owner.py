"""在临时目录中模拟 systemd 单元和 D-Bus 激活，并通过本地套接字验证服务协议。"""

import asyncio
import json
import os
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import power_owner
import service

PPD = "power-profiles-daemon.service"
TLP = "tlp.service"
TUNED = "tuned.service"
FRONT = "tuned-ppd.service"


class SimulatedSystem:
    def __init__(self, root):
        self.root = root
        self.units = root / "units"
        self.units.mkdir()
        self.states = {PPD: "active"}
        self.permanent = set()
        self.override = set()
        self.masks = set()
        self.calls = []
        self.fail = None

    def owner(self):
        return power_owner.PowerOwner(self.root, self.units, self)

    def activate(self, unit):
        if unit in self.masks or unit in self.permanent:
            return False
        self.states[unit] = "active"
        return True

    def __call__(self, verb, *args):
        self.calls.append((verb, *args))
        if self.fail:
            self.fail(verb, *args)
        if verb == "daemon-reload":
            self.masks = {
                p.name
                for p in self.units.iterdir()
                if p.is_symlink()
                and os.readlink(p) == "/dev/null"
                and not p.name.startswith(".")
                and p.name not in self.override
            }
            return ""
        unit = args[-1]
        if verb == "show":
            load = "loaded" if unit in self.states else "not-found"
            file = "enabled"
            if unit in self.masks or unit in self.permanent:
                load = "masked"
                file = "masked" if unit in self.permanent else "masked-runtime"
            return (
                f"Id={unit}\nLoadState={load}\nActiveState={self.states.get(unit, 'inactive')}\n"
                f"UnitFileState={file}\n"
            )
        if verb == "stop":
            assert unit in self.masks
            self.states[unit] = "inactive"
            assert not self.activate(unit)
        elif verb == "start":
            assert self.activate(unit)
        else:
            raise AssertionError(verb)
        return ""

    def actions(self, verb):
        return [call[-1] for call in self.calls if call[0] == verb]


class OwnerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.system = SimulatedSystem(self.root)
        self.owner = self.system.owner()
        self.enterContext(patch.object(power_owner.subprocess, "run", side_effect=AssertionError))

    def test_shared_and_idempotent(self):
        first, second = object(), object()
        self.assertTrue(self.owner.take(first)["active"])
        self.owner.take(first)
        self.owner.take(second)
        self.assertFalse(self.system.activate(PPD))
        self.owner.release(first)
        self.owner.release(object())
        self.assertTrue(self.owner.status()["active"])
        self.assertFalse(self.system.activate(PPD))
        self.owner.release(second)
        self.owner.shutdown()
        self.assertEqual(self.system.actions("stop"), [PPD])
        self.assertEqual(self.system.actions("start"), [PPD])
        self.assertEqual(list(self.system.units.iterdir()), [])
        self.assertFalse(self.owner.record.exists())
        self.assertFalse(self.owner.status()["active"])
        with self.assertRaises(RuntimeError):
            self.owner.take(first)

    def test_selected_services_and_order(self):
        self.system.states = {
            PPD: "inactive",
            FRONT: "active",
            TUNED: "active",
            TLP: "inactive",
            "system76-power.service": "active",
            "upower.service": "active",
            "thermald.service": "active",
            "plasma-powerdevil.service": "active",
        }
        self.owner.take(1)
        self.assertFalse(self.system.activate(PPD))
        self.assertNotIn(TLP, self.system.masks)
        self.owner.shutdown()
        self.assertEqual(self.system.actions("stop"), [FRONT, TUNED])
        self.assertEqual(self.system.actions("start"), [TUNED, FRONT])
        self.assertEqual(self.system.states[PPD], "inactive")
        for unit in (
            "system76-power.service",
            "upower.service",
            "thermald.service",
            "plasma-powerdevil.service",
        ):
            self.assertNotIn(unit, self.system.actions("show"))
            self.assertEqual(self.system.states[unit], "active")

    def test_existing_masks_and_replaced_files(self):
        mask = self.system.units / PPD
        mask.symlink_to("/dev/null")
        self.system.states[PPD] = "inactive"
        self.system.permanent.add(FRONT)
        self.system("daemon-reload")
        original = mask.lstat()
        self.owner.take(1)
        self.owner.release(1)
        self.assertTrue(os.path.samestat(mask.lstat(), original))
        self.assertEqual(self.system.actions("start"), [])
        self.assertEqual(self.system.actions("stop"), [])
        mask.unlink()
        self.system("daemon-reload")
        self.system.states[PPD] = "active"
        self.owner.take(1)
        mask.unlink()
        mask.symlink_to("/dev/null")
        replaced = mask.lstat()
        with self.assertLogs(level="WARNING"):
            self.owner.release(1)
        self.assertTrue(os.path.samestat(mask.lstat(), replaced))
        self.assertEqual(self.system.actions("start"), [])
        self.assertEqual(self.system.permanent, {FRONT})

    def test_never_overwrite_existing_runtime_unit_or_stop_without_mask(self):
        mask = self.system.units / PPD
        mask.write_text("custom unit")
        with self.assertRaises(RuntimeError):
            self.owner.take(1)
        self.assertEqual(mask.read_text(), "custom unit")
        mask.unlink()
        self.system.override.add(PPD)
        with self.assertRaisesRegex(RuntimeError, "未生效"):
            self.owner.take(1)
        self.assertFalse(self.owner.status()["active"])
        self.assertEqual(self.system.actions("stop"), [])
        self.assertEqual(list(self.system.units.iterdir()), [])

    def test_external_replacement_is_not_started(self):
        self.owner.take(1)
        unit = self.system.units / PPD
        unit.unlink()
        unit.write_text("custom service")
        with self.assertLogs(level="WARNING"):
            self.owner.shutdown()
        self.assertEqual(self.system.actions("start"), [])
        self.assertEqual(unit.read_text(), "custom service")

    def test_partial_failure(self):
        self.system.states[TLP] = "active"

        def fail(verb, *args):
            if verb == "stop" and args[-1] == TLP:
                raise subprocess.TimeoutExpired("systemctl", 6)

        self.system.fail = fail
        with self.assertRaisesRegex(RuntimeError, "接管"):
            self.owner.take("client")
        self.assertFalse(self.owner.status()["active"])
        self.assertEqual(self.system.states, {PPD: "active", TLP: "active"})
        self.assertEqual(self.system.actions("start"), [PPD])
        self.assertFalse(self.owner.record.exists())
        self.assertFalse(self.system.masks)

    def test_interrupted_stop_and_exec_stop_post(self):
        def interrupt(verb, *args):
            if verb == "stop":
                self.system.states[PPD] = "inactive"
                raise SystemExit

        self.system.fail = interrupt
        with self.assertRaises(SystemExit):
            self.owner.take("client")
        self.assertFalse(self.system.activate(PPD))
        self.system.fail = None
        self.system.owner().cleanup()
        self.system.owner().cleanup()
        self.assertEqual(self.system.actions("start"), [PPD])
        self.assertFalse(self.owner.record.exists())
        self.assertEqual(list(self.system.units.iterdir()), [])

    def test_interrupted_before_link_and_before_stop(self):
        for stage in ("link", "reload"):
            with self.subTest(stage=stage):
                if stage == "link":
                    with (
                        patch.object(power_owner.os, "link", side_effect=SystemExit),
                        self.assertRaises(SystemExit),
                    ):
                        self.owner.take(1)
                else:

                    def interrupt(verb, *args):
                        if verb == "daemon-reload":
                            raise SystemExit

                    self.system.fail = interrupt
                    with self.assertRaises(SystemExit):
                        self.owner.take(1)
                    self.system.fail = None
                self.system.owner().cleanup()
                self.assertEqual(list(self.system.units.iterdir()), [])
                self.assertFalse(self.owner.record.exists())
                self.assertEqual(self.system.actions("start"), [])

    def test_mask_removal_failure_keeps_restart_record(self):
        self.owner.take(1)
        with (
            patch.object(self.owner, "_unmask", side_effect=PermissionError("read only")),
            self.assertLogs(level="ERROR"),
            self.assertRaises(RuntimeError),
        ):
            self.owner.release(1)
        self.assertTrue(json.loads(self.owner.record.read_text())[PPD])
        self.assertFalse(self.system.activate(PPD))
        self.assertFalse(self.owner.retry_due())
        with patch.object(power_owner.time, "monotonic", return_value=float("inf")):
            self.assertTrue(self.owner.retry_due())
        self.owner.cleanup()
        self.assertEqual(self.system.actions("start"), [PPD])
        self.assertFalse(self.owner.record.exists())
        self.assertFalse(self.owner.retry_due())

    def test_interrupted_after_mask_removal(self):
        self.owner.take(1)

        def interrupt(verb, *args):
            if verb == "daemon-reload":
                raise SystemExit

        self.system.fail = interrupt
        with self.assertRaises(SystemExit):
            self.owner.shutdown()
        self.assertEqual(list(self.system.units.iterdir()), [])
        self.system.fail = None
        self.system.owner().cleanup()
        self.assertEqual(self.system.actions("start"), [PPD])

    def test_no_installed_provider(self):
        self.system.states.clear()
        self.assertTrue(self.owner.take(1)["active"])
        self.owner.release(1)
        self.assertFalse(self.owner.record.exists())
        self.assertTrue(all(cmd[0] == "show" for cmd in self.system.calls))

    def test_failed_restore_retries_only_unfinished_units(self):
        self.system.states[TLP] = "active"
        self.owner.take(1)

        def fail(verb, *args):
            if verb == "start" and args[-1] == PPD:
                raise OSError("temporarily unavailable")

        self.system.fail = fail
        with self.assertLogs(level="ERROR"), self.assertRaises(RuntimeError):
            self.owner.release(1)
        self.assertTrue(self.owner.record.exists())
        self.assertFalse(self.owner.status()["active"])
        self.system.states[TLP] = "inactive"
        self.system.fail = None
        self.system.owner().cleanup()
        self.assertEqual(self.system.actions("start"), [TLP, PPD, PPD])
        self.assertEqual(self.system.states[TLP], "inactive")

    def test_invalid_record_and_alias(self):
        self.owner.record.write_text('{"upower.service":true}')
        with self.assertLogs(level="ERROR"), self.assertRaises(ValueError):
            self.owner.cleanup()
        self.assertEqual(self.system.calls, [])
        self.owner.record.unlink()
        self.owner.command = Mock(
            return_value="Id=upower.service\nLoadState=loaded\nActiveState=active"
        )
        with self.assertRaisesRegex(RuntimeError, "身份"):
            self.owner.take(1)
        self.assertFalse(self.owner.record.exists())

    def test_command_and_not_found(self):
        with patch.object(power_owner.subprocess, "run") as run:
            run.return_value = subprocess.CompletedProcess([], 4, "LoadState=not-found\n", "")
            self.assertIn("not-found", power_owner._systemctl("show", PPD))
            args, kw = run.call_args
            self.assertEqual(args[0][0], "/usr/bin/systemctl")
            self.assertIn("--no-ask-password", args[0])
            self.assertGreater(kw["timeout"], 0)
            self.assertNotIn("shell", kw)
            run.return_value = subprocess.CompletedProcess([], 1, "", "system manager unavailable")
            with self.assertRaises(RuntimeError):
                power_owner._systemctl("stop", PPD)


class ProtocolTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.system = SimulatedSystem(self.root)
        for module, attr in (
            (service, "Telemetry"),
            (service.helper, "Telemetry"),
            (service, "Peripherals"),
        ):
            self.enterContext(patch.object(module, attr)).return_value.sample.return_value = {
                "load": 12
            }
        self.enterContext(patch.object(service.helper, "memory_info", return_value=[]))
        self.enterContext(patch.object(power_owner.subprocess, "run", side_effect=AssertionError))
        self.app = service.Service(os.getuid(), self.root, power=self.system.owner())
        self.path = str(self.root / "test.sock")
        self.server = await asyncio.start_unix_server(self.app.connection, self.path)
        self.connections = []

    async def asyncTearDown(self):
        for _, writer in self.connections:
            writer.close()
            await writer.wait_closed()
        self.server.close()
        await asyncio.wait_for(self.server.wait_closed(), 3)
        await asyncio.to_thread(self.app.power.shutdown)

    async def connect(self):
        reader, writer = await asyncio.open_unix_connection(self.path)
        pair = (reader, writer)
        self.connections.append(pair)
        hello = await asyncio.wait_for(reader.readline(), 2)
        if not hello:
            return None
        reply = json.loads(hello)
        self.assertEqual(reply["protocol"], 2)
        self.assertEqual(reply["power_owner"], reply["service"]["power_owner"])
        return pair

    async def send(self, pair, op, **extra):
        reader, writer = pair
        writer.write(service.encode(dict(op=op, **extra)))
        await writer.drain()
        return json.loads(await asyncio.wait_for(reader.readline(), 2))

    async def test_multiple_connections_and_observer(self):
        observer = await self.connect()
        first = await self.connect()
        second = await self.connect()
        self.assertFalse((await self.send(observer, "sample"))["power_owner"]["active"])
        self.assertEqual(self.system.calls, [])
        for pair in (first, first, second):
            reply = await self.send(pair, "take_power")
            self.assertEqual(reply["power_owner"], reply["service"]["power_owner"])
            self.assertTrue(reply["power_owner"]["active"])
        self.assertEqual((await self.send(observer, "sample"))["sample"], {"load": 12})
        first[1].close()
        await first[1].wait_closed()
        self.assertTrue((await self.send(observer, "status"))["power_owner"]["active"])
        second[1].close()
        await second[1].wait_closed()
        async with asyncio.timeout(2):
            while (await self.send(observer, "sample"))["power_owner"][
                "active"
            ] or self.app.power.record.exists():
                await asyncio.sleep(0.01)
        self.assertEqual(self.system.actions("stop"), [PPD])
        self.assertEqual(self.system.actions("start"), [PPD])
        self.assertEqual(len(self.app.clients), 1)

    async def test_rejected_and_invalid_requests(self):
        with patch.object(service, "peer_uid", return_value=os.getuid() + 1):
            self.assertIsNone(await self.connect())
        with self.assertRaises(PermissionError):
            self.app.request(object(), {"op": "take_power"}, None)
        client = await self.connect()
        reply = await self.send(client, "take_power", unit="upower.service")
        self.assertIn("error", reply)
        self.assertFalse(reply["power_owner"]["active"])
        self.assertEqual(self.system.calls, [])

    async def test_take_failure_and_retry(self):
        client = await self.connect()
        self.system.override.add(PPD)
        reply = await self.send(client, "take_power")
        self.assertIn("error", reply)
        self.assertFalse(reply["power_owner"]["active"])
        self.system.override.clear()
        self.assertTrue((await self.send(client, "take_power"))["power_owner"]["active"])
        await asyncio.to_thread(self.app.power.shutdown)
        self.assertEqual(self.system.actions("start"), [PPD])

    async def test_disconnect_during_stop_does_not_block_sampling(self):
        client = await self.connect()
        observer = await self.connect()
        started, finish = threading.Event(), threading.Event()

        def delay(verb, *args):
            if verb == "stop":
                started.set()
                finish.wait(3)

        self.system.fail = delay
        client[1].write(service.encode({"op": "take_power"}))
        await client[1].drain()
        self.assertTrue(await asyncio.to_thread(started.wait, 2))
        client[1].close()
        try:
            reply = await self.send(observer, "sample")
            self.assertEqual(reply["sample"], {"load": 12})
        finally:
            finish.set()
        async with asyncio.timeout(2):
            while self.system.states[PPD] != "active" or self.app.power.record.exists():
                await asyncio.sleep(0.01)
        self.assertEqual(self.system.actions("start"), [PPD])


if __name__ == "__main__":
    unittest.main()
