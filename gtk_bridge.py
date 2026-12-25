"""Serial JSON transport for the local system service, independent of GTK's event loop."""

import json
import os
import queue
import select
import socket
import struct
import threading
from concurrent.futures import ThreadPoolExecutor

from gtk_host import later
from i18n import tr
from inventory import Inventory, report
from peripherals import Peripherals
from service_text import localize_reply, message
from telemetry import Telemetry

SOCKET = "/run/corepilot/control.sock"
MAX = 1024 * 1024


def _previous_connection(path):
    value = os.environ.pop("COREPILOT_RESTART_FD", "")
    if not value.isdecimal() or len(value) > 8 or int(value) < 3:
        return None
    try:
        old = socket.socket(fileno=int(value))
        if old.family != socket.AF_UNIX or old.getpeername() != path:
            old.detach()
            return None
        old.set_inheritable(False)
        return old
    except OSError:
        return None


class Bridge:
    def __init__(self, receive, lost, devices, path=SOCKET):
        self.receive, self.lost, self.devices = receive, lost, devices
        self.path = path
        self.sock = None
        self._handover = False
        self._previous = _previous_connection(path)
        self.ready = self.sampling = False
        self.stop = threading.Event()
        self.queue = None
        self.local = ThreadPoolExecutor(2, thread_name_prefix="telemetry")
        self.fallback = Telemetry()
        self.peripherals = Peripherals()
        self.details = Inventory()
        self.detail_pool = ThreadPoolExecutor(1, thread_name_prefix="inventory")
        self.refresh_details = False
        self.report = {}
        self.latest = {}
        self.snapshot = {}
        self._collecting = None
        self.board = {}
        self.jobs = {}
        self.worker = threading.Thread(target=self._run, name="corepilot-control", daemon=True)
        self.worker.start()

    def _run(self):
        while not self.stop.is_set():
            try:
                with socket.socket(socket.AF_UNIX) as sock:
                    self.sock = sock
                    sock.settimeout(5)
                    sock.connect(self.path)
                    uid = struct.unpack(
                        "3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
                    )[1]
                    if self.path == SOCKET and uid != 0:
                        raise PermissionError(
                            tr("系统服务身份无效", "Could not verify the system service")
                        )
                    outgoing = queue.Queue()
                    buf = bytearray()
                    hello = False
                    while not self.stop.is_set():
                        while not outgoing.empty():
                            sock.sendall(outgoing.get_nowait())
                        if not select.select([sock], [], [], 0.05 if hello else 5)[0]:
                            if not hello:
                                raise TimeoutError(
                                    tr("系统服务没有响应", "The system service did not respond")
                                )
                            continue
                        block = sock.recv(65536)
                        if not block:
                            raise ConnectionError(tr("系统服务已断开", "System service disconnected"))
                        buf.extend(block)
                        while b"\n" in buf:
                            line, _, buf = buf.partition(b"\n")
                            msg = json.loads(line)
                            if not isinstance(msg, dict):
                                raise ValueError(tr("服务响应无效", "Invalid service response"))
                            if not hello:
                                if msg.get("op") != "hello" or msg.get("protocol") != 2:
                                    raise ValueError(
                                        msg.get(
                                            "error",
                                            tr("系统服务版本不匹配", "Service version mismatch"),
                                        )
                                    )
                                hello = True
                            later(self._deliver, outgoing, msg)
                        if len(buf) > MAX:
                            raise ValueError(
                                tr("系统服务响应过长", "The service response is too large")
                            )
            except (OSError, ValueError) as error:
                later(self._disconnect, str(error))
            self.sock = None
            self.stop.wait(3)

    def _deliver(self, outgoing, msg):
        if self.stop.is_set():
            return
        if self._previous is not None and msg.get("op") == "take_power":
            self._previous.close()
            self._previous = None
        self.ready = True
        self.queue = outgoing
        if msg.get("op") == "sample":
            self.sampling = False
        if msg.get("op") in ("hello", "inventory"):
            previous, self.board = self.board, msg.get("board") or {}
            if self.snapshot and not self.refresh_details and previous != self.board:
                self._publish()
        self.receive(localize_reply(msg))

    def _disconnect(self, reason):
        if self.stop.is_set():
            return
        self.ready = self.sampling = False
        self.board = {}
        self.queue = None
        self.lost(message(reason))
        self._collect()

    def send(self, op, **data):
        if not self.ready:
            return False
        raw = json.dumps(dict(op=op, **data), ensure_ascii=False, allow_nan=False).encode() + b"\n"
        if len(raw) > MAX // 2:
            later(
                self.receive,
                dict(
                    op=op,
                    error=tr(
                        "设置过大，请减少规则数量。", "Too many rules. Remove some and try again."
                    ),
                ),
            )
            return False
        self.queue.put(raw)
        return True

    def _submit(self, key, fn, callback, *, pool=None):
        if self.stop.is_set() or (key in self.jobs and not self.jobs[key].done()):
            return False

        def complete(f):
            if not self.stop.is_set() and not f.cancelled() and not f.exception():
                later(callback, f.result())

        job = self.jobs[key] = (pool or self.local).submit(fn)
        job.add_done_callback(complete)
        return True

    def _publish(self):
        self.report = report(self.snapshot, self.latest, self.board)
        self.devices(self.latest)

    def _details_ready(self, result):
        if self.stop.is_set():
            return
        devices, details = result
        if self._collecting is devices:
            self._collecting = None
        if devices is self.latest and not self.refresh_details:
            self.snapshot = details
            self._publish()
        elif devices is not self.latest and self._collecting is not self.latest:
            self._collect()

    def _collect(self):
        devices = self.latest
        local, refresh = not self.board, self.refresh_details
        if self._submit(
            "inventory",
            lambda: (devices, self.details.sample(devices.get("gpus", []), local, refresh)),
            self._details_ready,
            pool=self.detail_pool,
        ):
            self._collecting = devices
            self.refresh_details = False

    def _peripherals_ready(self, devices):
        if not self.stop.is_set():
            self.snapshot = {}
            self.latest = devices
            self._collect()

    def refresh_inventory(self):
        if self.ready:
            self.send("inventory")
        self.refresh_details = True
        self._submit("devices", self.peripherals.sample, self._peripherals_ready)

    def graphics_info(self, pci):
        """由显卡诊断后台线程按需读取，热插拔后丢弃过期结果。"""
        if self.stop.is_set():
            return {}
        return self.details.gpus.probe_apis(self.latest.get("gpus", []), pci, full=True)

    def poll(self, peripherals=False):
        if peripherals and ("inventory" not in self.jobs or self.jobs["inventory"].done()):
            self._submit("devices", self.peripherals.sample, self._peripherals_ready)
        if not self.ready:
            self._submit(
                "local",
                self.fallback.sample,
                lambda r: None if self.ready or self.stop.is_set() else self.receive({"sample": r}),
            )
        elif not self.sampling:
            self.sampling = self.send("sample")

    def handover(self):
        """Keep the existing power lease until the new client takes over."""
        if self.ready and self.sock is not None:
            try:
                connection = self.sock.dup()
            except OSError:
                return None
            self._handover = True
            return connection
        return None

    def close(self):
        self.stop.set()
        sock = self.sock
        if self._previous is not None:
            self._previous.close()
            self._previous = None
        if sock is not None and not self._handover:
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        self.local.shutdown(wait=False, cancel_futures=True)
        self.detail_pool.shutdown(wait=False, cancel_futures=True)
        self.worker.join(timeout=0.5)
