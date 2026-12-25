# SPDX-License-Identifier: GPL-3.0-only
"""使用模拟的服务和传感器，在后台采样线程与受控回调队列之间验证设备数据。"""

import json
import queue
import struct
import threading
import unittest
from copy import deepcopy
from functools import partial
from unittest.mock import Mock, call, patch

import inventory

try:
    import gtk_bridge as bridge
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

PCI = "0000:0a:00.0"
OTHER = "0001:0a:00.0"


def peripherals(pci=PCI, load=12):
    return {
        "gpus": [dict(pci=pci, name="GPU", load=load, memory_total=6144, state="active")],
        "fans": [{"rpm": 1200}],
        "batteries": [{"percent": 80}],
        "ac": False,
    }


def snapshot(pci=PCI, model="A"):
    return dict(
        cpu={"groups": [{"model": "Example"}]},
        usage={"used": 4096},
        system={"name": "Test Linux"},
        board={"bios": {"version": "local"}},
        graphics={pci: dict(device_name=model, vram_mib=8192)},
    )


class ReportTests(unittest.TestCase):
    def test_merge_preserves_sensor_input_and_separates_power(self):
        devices = peripherals(PCI.upper(), 0)
        details = snapshot()
        board = {"bios": {"version": "service"}}
        original = deepcopy((details, devices, board))
        result = inventory.report(details, devices, board)
        self.assertEqual((details, devices, board), original)
        self.assertEqual(result["board"], board)
        for key in ("system", "cpu", "usage"):
            self.assertEqual(result[key], details[key])
        self.assertEqual(result["power"], {k: v for k, v in devices.items() if k != "gpus"})
        self.assertEqual(
            result["graphics"],
            {PCI: dict(pci=PCI, name="A", load=0, memory_total=6144, vram_mib=6144, state="active")},
        )
        self.assertEqual(json.loads(json.dumps(result, allow_nan=False)), result)

    def test_deduplicate_by_full_pci_and_omit_absent_cards(self):
        devices = peripherals()
        devices["gpus"].extend(
            [
                dict(pci=PCI.upper(), name="GPU"),
                dict(pci=OTHER, name="GPU"),
                dict(pci="0000:0a:00.1"),
                dict(name="no address"),
            ]
        )
        details = snapshot()
        details["graphics"].update(
            {
                OTHER: dict(model="fallback", vram_mib=2048),
                "0000:0a:00.1": dict(model="display"),
                "0000:02:00.0": dict(device_name="disconnected"),
            }
        )
        cards = inventory.report(details, devices)["graphics"]
        self.assertEqual(set(cards), {PCI, OTHER, "0000:0a:00.1"})
        self.assertEqual(cards[PCI]["name"], "A")
        self.assertEqual(cards[OTHER]["name"], "GPU")
        self.assertEqual(cards[OTHER]["vram_mib"], 2048)
        self.assertEqual(cards["0000:0a:00.1"]["name"], "display")

    def test_missing_sources_and_local_board(self):
        self.assertEqual(inventory.report({}, {}), dict(board={}, graphics={}, power={}))
        details = snapshot()
        result = inventory.report(details, {}, {})
        self.assertEqual(result["board"], details["board"])
        self.assertEqual(result["graphics"], {})
        card = inventory.report({}, peripherals())["graphics"][PCI]
        self.assertEqual((card["name"], card["vram_mib"]), ("GPU", 6144))


class BridgeTests(unittest.TestCase):
    def setUp(self):
        self.pending = queue.Queue()
        self.enterContext(patch.object(bridge, "later", self.enqueue))
        self.sock = self.enterContext(
            patch.object(bridge, "socket")
        ).socket.return_value.__enter__.return_value
        self.sock.getsockopt.return_value = struct.pack("3i", 10, 0, 0)
        self.enterContext(patch.object(bridge, "select")).select.return_value = ([self.sock], [], [])
        self.telemetry = self.enterContext(patch.object(bridge, "Telemetry")).return_value
        self.telemetry.sample.return_value = {"load": 23}
        self.sensors = self.enterContext(patch.object(bridge, "Peripherals")).return_value
        self.sensors.sample.side_effect = peripherals
        self.details = self.enterContext(patch.object(bridge, "Inventory")).return_value
        self.details.sample.return_value = snapshot()
        self.receive, self.lost, self.devices = Mock(), Mock(), Mock()
        self.outgoing = queue.Queue()

    def start(self, *, transport=False):
        if not transport:
            self.enterContext(patch.object(bridge.Bridge, "_run"))
        self.b = bridge.Bridge(self.receive, self.lost, self.devices)
        self.addCleanup(self.b.close)
        return self.b

    def enqueue(self, callback, *args):
        self.pending.put(partial(callback, *args))

    def dispatch(self, count=1):
        for _ in range(count):
            self.pending.get(timeout=3)()

    def deliver(self, op, **data):
        self.b._deliver(self.outgoing, dict(op=op, **data))

    def hold(self, method, result):
        entered, release = threading.Event(), threading.Event()
        self.addCleanup(release.set)

        def wait(*_):
            entered.set()
            if not release.wait(5):
                raise TimeoutError("等待测试释放后台任务超时")
            return result

        method.side_effect = wait
        return entered, release

    def test_service_sampling_and_board_updates_reuse_snapshot(self):
        b = self.start()
        self.deliver("hello", board={"name": "first"})
        b.poll(peripherals=True)
        b.poll()
        self.assertEqual(json.loads(self.outgoing.get_nowait()), {"op": "sample"})
        self.assertTrue(self.outgoing.empty())
        self.dispatch(2)
        self.details.sample.assert_called_once_with(b.latest["gpus"], False, False)
        self.assertEqual(b.report["board"], {"name": "first"})
        self.assertEqual(b.snapshot["board"], snapshot()["board"])
        self.deliver("sample", sample={"load": 35})
        self.assertFalse(b.sampling)
        self.deliver("inventory", board={"name": "second"})
        self.assertEqual(b.report["board"], {"name": "second"})
        self.assertEqual(b.report, inventory.report(b.snapshot, b.latest, b.board))
        self.devices.assert_called_with(b.latest)
        self.details.sample.assert_called_once()
        self.telemetry.sample.assert_not_called()

    def test_refresh_from_device_callback_publishes_one_coherent_update(self):
        b = self.start()
        self.deliver("hello", board={"name": "first"})

        def ready(_):
            if self.devices.call_count == 1:
                b.refresh_inventory()

        self.devices.side_effect = ready
        b._peripherals_ready(peripherals())
        self.dispatch()
        self.deliver("inventory", board={"name": "updated"})
        self.dispatch(2)
        self.assertEqual(b.report["board"], {"name": "updated"})
        self.assertEqual(self.details.sample.call_count, 2)
        self.assertEqual(self.devices.call_count, 2)
        self.deliver("inventory", board={"name": "updated"})
        self.assertEqual(self.devices.call_count, 2)

    def test_two_completed_jobs_waiting_for_delivery_collect_only_twice(self):
        b = self.start()
        first, second = peripherals(), peripherals(OTHER)
        self.details.sample.side_effect = [snapshot(), snapshot(OTHER, "B")]
        b._peripherals_ready(first)
        old = self.pending.get(timeout=3)
        b._peripherals_ready(second)
        new = self.pending.get(timeout=3)
        old()
        self.assertEqual(b.snapshot, {})
        self.devices.assert_not_called()
        new()
        b.detail_pool.submit(lambda: None).result(timeout=3)
        self.assertEqual(self.details.sample.call_count, 2)
        self.assertEqual(set(b.report["graphics"]), {OTHER})
        self.devices.assert_called_once_with(second)

    def test_board_cannot_publish_an_earlier_generation_at_same_pci(self):
        b = self.start()
        self.deliver("hello", board={"id": 1})
        b._peripherals_ready(peripherals())
        self.dispatch()
        self.devices.reset_mock()
        entered, release = self.hold(self.details.sample, snapshot(model="old"))
        first = peripherals(load=0)
        b._peripherals_ready(first)
        self.assertTrue(entered.wait(3))
        self.assertEqual(b.snapshot, {})
        self.deliver("inventory", board={"id": 2})
        self.devices.assert_not_called()

        latest = deepcopy(first)
        b._peripherals_ready(latest)
        self.details.sample.side_effect = None
        self.details.sample.return_value = snapshot(model="new")
        release.set()
        self.dispatch()
        self.assertEqual(b.snapshot, {})
        self.deliver("inventory", board={"id": 3})
        self.devices.assert_not_called()
        self.dispatch()
        self.devices.assert_called_once_with(latest)
        self.assertIs(self.devices.call_args.args[0], latest)
        self.assertEqual(b.report["board"], {"id": 3})
        self.assertEqual(b.report["graphics"][PCI]["name"], "new")

    def test_background_jobs_and_pending_refresh(self):
        b = self.start()
        self.deliver("hello", board={"name": "board"})
        started, release = self.hold(self.sensors.sample, peripherals())
        b.poll(peripherals=True)
        self.assertTrue(started.wait(3))
        b.poll(peripherals=True)
        self.sensors.sample.assert_called_once()
        release.set()
        entered, finish = self.hold(self.details.sample, snapshot())
        self.dispatch()
        self.assertTrue(entered.wait(3))
        b.poll(peripherals=True)
        self.sensors.sample.assert_called_once()
        self.sensors.sample.side_effect = lambda: peripherals(OTHER)
        b.refresh_inventory()
        self.dispatch()
        self.assertEqual(
            [json.loads(self.outgoing.get_nowait())["op"] for _ in range(2)], ["sample", "inventory"]
        )
        self.details.sample.side_effect = None
        self.details.sample.return_value = snapshot(OTHER)
        finish.set()
        self.dispatch(2)
        self.assertEqual(
            self.details.sample.call_args_list,
            [call(peripherals()["gpus"], False, False), call(peripherals(OTHER)["gpus"], False, True)],
        )
        self.assertEqual(set(b.report["graphics"]), {OTHER})
        self.devices.assert_called_once()

    def test_inventory_cache_and_active_refresh_without_service(self):
        self.enterContext(patch.object(inventory, "system_info", return_value={"name": "test"}))
        self.enterContext(patch.object(inventory, "_read", return_value="0-3"))
        usage = self.enterContext(
            patch.object(inventory, "usage", side_effect=[{"used": i} for i in range(3)])
        )
        cpu = self.enterContext(patch.object(inventory, "cpu_inventory")).read
        cpu.return_value = {"arch": "aarch64"}
        board = self.enterContext(patch.object(inventory, "board_inventory")).read
        board.side_effect = [PermissionError(), {"name": "local"}]
        gpu = self.enterContext(patch.object(inventory, "GPUInventory")).return_value
        gpu.read.return_value = {}
        b = self.start()
        b.details = inventory.Inventory()
        for i in range(2):
            b._peripherals_ready(peripherals(load=i))
            self.dispatch()
            self.assertEqual(b.report["usage"]["used"], i)
            self.assertEqual(b.report["graphics"][PCI]["load"], i)
            self.assertEqual(b.report["board"], {})
        cpu.assert_called_once()
        board.assert_called_once()
        b.refresh_inventory()
        self.dispatch(2)
        self.assertEqual(b.report["board"], {"name": "local"})
        self.assertEqual((cpu.call_count, board.call_count, usage.call_count), (2, 2, 3))
        gpu.probe_apis.assert_not_called()

    def test_graphics_queries_are_explicit_and_follow_device_changes(self):
        b = self.start()
        self.deliver("hello")
        b.poll(peripherals=True)
        self.dispatch(2)
        b.refresh_inventory()
        self.dispatch(2)
        api = self.details.gpus.probe_apis
        api.assert_not_called()
        api.side_effect = [{"call": 1}, {"call": 2}, {"call": 3}]
        self.assertEqual(b.graphics_info(PCI), {"call": 1})
        self.assertEqual(b.graphics_info(PCI), {"call": 2})
        b._peripherals_ready(peripherals(OTHER))
        self.dispatch()
        self.assertEqual(b.graphics_info(OTHER), {"call": 3})
        self.assertEqual(
            api.call_args_list,
            [call(peripherals()["gpus"], PCI, full=True)] * 2
            + [call(peripherals(OTHER)["gpus"], OTHER, full=True)],
        )
        b.close()
        self.assertEqual(b.graphics_info(OTHER), {})
        self.assertEqual(api.call_count, 3)

    def test_permission_denied_still_returns_local_samples(self):
        self.sock.connect.side_effect = PermissionError("permission denied")
        b = self.start(transport=True)
        self.dispatch(2)
        self.lost.assert_called_once_with("permission denied")
        self.assertFalse(b.ready)
        self.assertFalse(b.send("inventory"))
        self.details.sample.assert_called_once_with([], True, False)
        b.poll()
        self.dispatch()
        self.receive.assert_called_once_with({"sample": {"load": 23}})
        self.sock.sendall.assert_not_called()

    def test_non_root_service_is_rejected_before_reading(self):
        self.sock.getsockopt.return_value = struct.pack("3i", 10, 1000, 1000)
        b = self.start(transport=True)
        self.dispatch(2)
        self.assertFalse(b.ready)
        self.assertIn("身份", self.lost.call_args.args[0])
        self.sock.recv.assert_not_called()
        self.receive.assert_not_called()

    def test_fragmented_hello_disconnect_and_reconnect(self):
        self.sock.recv.side_effect = [
            b'{"op":"hel',
            b'lo","protocol":2,"board":{"name":"service"}}\n{"op":"sample"}\n',
            b"",
        ]
        b = self.start(transport=True)
        self.dispatch()
        self.assertTrue(b.ready)
        self.assertTrue(b.send("sample"))
        self.dispatch(2)
        self.assertFalse(b.ready)
        self.assertFalse(b.sampling)
        self.assertIsNone(b.queue)
        self.assertEqual(b.board, {})
        self.lost.assert_called_once()
        self.dispatch()
        self.assertEqual(b.report["board"], snapshot()["board"])
        self.deliver("hello", board={"name": "replacement"})
        self.assertEqual(b.report["board"], {"name": "replacement"})
        self.assertTrue(b.ready)

    def test_queued_local_sample_is_discarded_after_close(self):
        b = self.start()
        b.poll()
        posted = self.pending.get(timeout=3)
        b.close()
        posted()
        self.receive.assert_not_called()
        self.assertFalse(b.worker.is_alive())

    def test_service_connection_supersedes_pending_local_sample(self):
        b = self.start()
        b.poll()
        posted = self.pending.get(timeout=3)
        self.deliver("hello", protocol=2)
        posted()
        self.receive.assert_called_once_with({"op": "hello", "protocol": 2})
