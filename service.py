"""Local, single-owner CorePilot service. One serialized hardware transaction at a time."""

import asyncio
import fcntl
import json
import logging
import os
import signal
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
import automation
import board_inventory
import controller
import dell
import firmware
import gpu_boost
import gpu_target
import helper
import memory_rom
import memory_timing
import profiles
from peripherals import Peripherals
from power_owner import PowerOwner
from telemetry import Telemetry

LIMIT = 512 * 1024
SOCKET = "/run/corepilot/control.sock"


def encode(value):
    return (json.dumps(value, ensure_ascii=False, allow_nan=False) + "\n").encode("utf-8")


def peer_uid(sock):
    return struct.unpack(
        "3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
    )[1]


def full_settings():
    return include_firmware(controller.read_settings())


def read_board():
    """只向本机桌面账户提供长度受限、可序列化的主板与插槽信息。"""
    try:
        board = board_inventory.read()
        if isinstance(board, dict):
            try:
                timing = memory_timing.read()
            except Exception:
                logging.exception("Cannot read memory timings")
                timing = None
            if timing:
                board["memory_timing"] = timing
        if isinstance(board, dict) and len(encode(board)) <= LIMIT:
            return board
    except Exception:
        logging.exception("Cannot read board information")
    return {}


def include_firmware(data):
    try:
        data.update(firmware.read_settings())
    except Exception as exc:
        data["fw_warnings"] = [str(exc)]
    return data


def configure_memory():
    if not Path("/dev/cpu/0/msr").exists() and Path("/usr/sbin/modprobe").exists():
        try:
            subprocess.run(
                ["/usr/sbin/modprobe", "msr"], timeout=5, stdin=subprocess.DEVNULL, check=True
            )
        except (OSError, subprocess.SubprocessError) as exc:
            logging.warning("msr: %s", exc)


class Service:
    def __init__(self, uid, root, power=None, *, runtime=None):
        self.uid = uid
        self.path = root / f"automation-{uid}.json"
        self.sentinel = root / f"applying-{uid}"
        self.program_path = runtime / f"program-{uid}.json" if runtime else None
        self.program = None
        self.session = helper.Session()
        self.owner = None
        self.clients = set()
        self.profile_watchers = set()
        self.power = power if power is not None else PowerOwner()
        self._power_clients = set()
        self._power_retry = None
        self._owned = False
        self.holds = {}
        self.meter = Telemetry()
        self.devices = Peripherals()
        self.revision = 0
        self.active = ""
        self.candidate = ""
        self._candidate_controls = {}
        self._watched = {}
        self._changed = ()
        self._next_check = 0
        self.reason = ""
        self.issue = ""
        self.rule = ""
        self.policy = automation.IDLE.copy()
        if self.path.exists():
            try:
                pending = json.loads(self.path.read_text())
                automation.check_policy(pending, controller.validate)
                self.policy = pending
            except Exception as exc:
                self.issue = f"规则未加载，{exc}"
        if self.sentinel.exists():
            self.policy["enabled"] = False
            self.issue = "上次自动切换未完成，已暂停规则"
        self.engine = automation.Engine(self.policy, resuming=True)
        if self.program_path and self.program_path.exists():
            try:
                data = json.loads(self.program_path.read_text())
                automation.string(data["name"], 24, True)
                for key in ("original", "applied"):
                    if type(data[key]) is not dict:
                        raise ValueError(key)
                    if data[key]:
                        controller.validate(data[key])
                if profiles.expected(data["applied"], data["original"]) != data["applied"]:
                    raise ValueError("参数不匹配")
                self.program = data
            except (OSError, ValueError, TypeError, KeyError) as exc:
                self.issue = f"无法读取程序启动前的设置，{exc}"
        self.retry_time = 0
        self.failed = None
        self.stopping = False

    def _blocked(self):
        return bool(
            self.holds
            or (
                self.session.pending is not None
                and (not self.session.fan_override or self.session._restoring)
            )
        )

    def status(self):
        return dict(
            enabled=self.policy["enabled"],
            active=self.active,
            rule=self.rule,
            reason=self.reason,
            issue=self.issue or self._notice(),
            revision=self.revision,
            held=self._blocked(),
            program_active=self.program is not None,
            count=len(self.policy["rules"]),
            power_owner=self.power.status(),
        )

    def power_reply(self, **payload):
        status = self.status()
        return dict(service=status, power_owner=status["power_owner"], **payload)

    def _notice(self):
        if not self._changed:
            return ""
        return "下列设置与方案不一致或暂时无法读取，" + "、".join(
            profiles.NAMES[key] for key in self._changed
        )

    def _track(self, settings):
        self._watched = {}
        if settings.get("dell_profile") == "performance":
            # Use the accepted hardware values, including rounded voltage offsets.
            self._watched = {
                key: value
                for key, value in profiles.snapshot(settings).items()
                if key in profiles.MODE_CONTROLS
            }
        self._changed = ()
        self._next_check = 0

    def _check_controls(self, now):
        if not self._watched or now < self._next_check:
            return
        self._next_check = now + 5
        current = controller.read_settings(recovering=self._watched)
        changed = tuple(key for key, value in self._watched.items() if current.get(key) != value)
        if changed != self._changed:
            self._changed = changed
            self.revision += 1
            if changed:
                logging.warning("%s", self._notice())

    def pending_reply(self, client):
        reply = {"pending": client is not None and self.owner is client}
        if reply["pending"] and self.session.fan_override:
            reply["fan_override"] = True
            deadline = self.session.deadline
            if deadline is None:
                reply.update(seconds=0, unlimited=True)
            else:
                reply["seconds"] = max(0, deadline - time.monotonic())
            if self.session._restoring:
                reply["recovery_only"] = True
        return reply

    def configure(self, policy):
        automation.check_policy(policy, controller.validate)
        if self.policy != policy or self.sentinel.exists():
            profiles.store(self.path, policy)
            self.policy = policy
            if policy["enabled"] and not policy.get("restore_on_exit"):
                self._save_program(None)
            self.engine = automation.Engine(policy, resuming=True)
            self.failed = None
            self.retry_time = 0
            self.sentinel.unlink(missing_ok=True)
            self.issue = self.rule = ""
        return self.status()

    def request(self, client, msg, meter):
        if self.stopping:
            raise RuntimeError("服务正在退出")
        if type(msg) is not dict or type(msg.get("op")) is not str:
            raise ValueError("请求无效")
        op = msg["op"]
        if op == "watch_profiles":
            if client not in self.clients or msg.keys() != {"op"}:
                raise ValueError("只能从已验证的连接订阅方案切换通知")
            self.profile_watchers.add(client)
            return {}
        if op == "take_power":
            if client not in self.clients:
                raise PermissionError("客户端连接未通过验证")
            if msg.keys() != {"op"}:
                raise ValueError("接管请求不接受额外参数")
            self.power.take(client)
            if client in self.clients and self.power.status()["active"]:
                self._power_clients.add(client)
            return self.power_reply()
        if op == "sample":
            return self.power_reply(sample=meter.sample())
        if op == "inventory":
            if msg.keys() != {"op"} or client not in self.clients:
                raise ValueError("只能从已验证的连接读取本机设备信息")
            return {"board": read_board()}
        if op == "ru_guide":
            if msg.keys() != {"op"} or client not in self.clients:
                raise ValueError("只能从已验证的连接核对本机 BIOS，不能指定路径或偏移。")
            return memory_rom.live()
        if op == "read":
            return {"settings": full_settings(), "service": self.status()}
        if op == "status":
            return self.power_reply()
        if op == "hold":
            if msg.get("value") is True:
                self.holds[client] = time.monotonic() + 15
            elif msg.get("value") is False:
                self.holds.pop(client, None)
            else:
                raise ValueError("暂停状态无效")
            return {"service": self.status()}
        if op == "configure":
            return {"service": self.configure(msg["policy"])}
        if self.owner is not None and self.owner is not client:
            raise RuntimeError("另一个窗口正在等待确认")
        if op in ("firmware", "initialize_rgb"):
            if self.session.pending is not None or msg.get("confirmed") is not True:
                raise ValueError("请先完成确认")
            if op == "firmware":
                patch = msg["patch"]
                firmware.validate(patch)
                current = firmware.read_settings()
                if patch.keys() - current["fw_options"].keys() or profiles.expected(
                    current, patch
                ) != msg.get("expected"):
                    raise ValueError("固件状态已改变，请重新读取后确认")
                firmware.apply_settings(patch)
            else:
                dell.initialize_rgb(msg["rgb"], confirmed=True)
            self.revision += 1
            self.active = ""
            self._track({})
            self.reason = "固件设置已更新" if op == "firmware" else "已发送键盘灯效"
            self.issue = ""
            try:
                result = full_settings()
            except Exception as exc:
                self.issue = f"{self.reason}，重新读取硬件时出错，{exc}"[:460]
                return {"service": self.status(), "refresh": True}
            return {"settings": result, "service": self.status()}
        if op not in ("apply", "activate_profile", "fan_override", "keep", "revert"):
            raise ValueError("未知操作")
        if op in ("activate_profile", "fan_override"):
            if client not in self._power_clients or not self.power.status()["active"]:
                raise PermissionError("请先通过当前连接接管系统电源管理")
        if op in ("apply", "activate_profile"):
            if op == "activate_profile" and msg.keys() != {"op", "name", "patch", "expected"}:
                raise ValueError("请求无效")
            name = automation.string(msg.get("name", ""), 24, op == "apply")
            if self.owner is not None:
                raise RuntimeError("已有待确认的设置")
            self.candidate = name
        elif op == "fan_override":
            if self.session.pending is not None and self.owner is not client:
                raise RuntimeError("请等待当前设置恢复")
        elif self.owner is not client:
            raise RuntimeError("没有可确认的设置")
        fan_override = op == "fan_override" or self.session.fan_override
        try:
            if op == "fan_override":
                reply = self.session.override_fans(msg)
            elif op == "activate_profile":
                reply = self._apply_profile(msg["patch"], msg["expected"])
            else:
                reply = self.session.handle(msg)
        finally:
            self.owner = client if self.session.pending is not None else None
        if op in ("apply", "activate_profile"):
            self._candidate_controls = reply["settings"]
        if op in ("keep", "activate_profile"):
            self._save_program(None)
            self._track(self._candidate_controls)
            self.active = self.candidate
            self.rule = self.issue = ""
            self.reason = "手动应用"
            self.failed = None
            self.revision += 1
        if "settings" in reply:
            include_firmware(reply["settings"])
        if fan_override:
            reply["fan_override"] = True
        reply["service"] = self.status()
        return reply

    def _apply_profile(self, patch, expected):
        """Apply and verify the profile within a single service request."""
        result = self.session.handle(dict(op="apply", patch=patch, expected=expected))
        self.session.handle({"op": "keep"})
        return {"kept": True, "settings": result["settings"], "previous": result["previous"]}

    def recover(self):
        if self.session.pending is None:
            return {}
        fan_override = self.session.fan_override
        try:
            reply = self.session.restore_reply()
            if fan_override:
                reply["fan_override"] = True
            if "settings" in reply:
                include_firmware(reply["settings"])
            if "error" in reply:
                self.issue = reply["error"]
            return reply
        finally:
            if self.session.pending is None:
                self.owner = None

    def _save_program(self, state):
        if self.program == state:
            return
        self.program = state
        if self.program_path:
            try:
                if state is None:
                    self.program_path.unlink(missing_ok=True)
                else:
                    profiles.store(self.program_path, state)
            except OSError:
                logging.exception("Could not update the current program's settings in /run")

    @staticmethod
    def _overlay(base, changes):
        result = base | changes
        if "offsets" in changes:
            result["offsets"] = base.get("offsets", {}) | changes["offsets"]
        if "epp" in changes:
            result.pop("epp_value", None)
        elif "epp_value" in changes:
            result.pop("epp", None)
        return result

    def _end_fan_override(self):
        writer = self.owner
        try:
            reply = self.recover()
        except Exception as exc:
            self.issue = f"风扇恢复失败，{exc}"[:460]
            reply = dict(error=self.issue, **self.pending_reply(writer))
        if writer and not writer.is_closing():
            try:
                writer.write(encode(dict(op="timeout", switching_profile=True, **reply)))
            except (OSError, RuntimeError):
                pass
        return self.session.pending is None

    def transition(self, index, name):
        self.rule = "" if index < 0 else self.policy["rules"][index].get("name") or f"规则 {index + 1}"
        entering = (
            self.policy.get("restore_on_exit")
            and index >= 0
            and self.policy["rules"][index].get("program")
        )
        returning = self.program is not None and not entering
        if not name and not returning:
            gpu_boost.restore()
            return True
        if self.session.fan_override:
            if name == self.active and not returning:
                self.reason = self.rule or "默认方案"
                return True
            if not self._end_fan_override():
                return False
        self.sentinel.touch(mode=0o600)
        try:
            old = controller.read_settings()
            desired = self.policy["profiles"][name] if name else {}
            warnings = []
            if returning:
                restore, warnings = helper._restore_patch(
                    self.program["original"], self.program["applied"], old
                )
                desired = self._overlay(restore, desired)
            changes = profiles.mode_diff(old, desired) if name else profiles.diff(old, desired)
            patch = profiles.mode_patch(old, desired, changes)
            settings = old
            previous = {}
            if patch:
                reply = self._apply_profile(patch, profiles.expected(old, patch))
                settings = reply["settings"]
                previous = reply["previous"]
            reason = self.rule or "默认方案"
            if entering:
                state = self.program or dict(name=self.active, original={}, applied={})
                # Keep one representation across programs using numeric and named preferences.
                for key, other in (("epp", "epp_value"), ("epp_value", "epp")):
                    if key in previous and other in state["original"]:
                        previous = {k: v for k, v in previous.items() if k != key}
                        previous[other] = state["original"][other]
                        break
                self._save_program(
                    dict(
                        name=state["name"],
                        original=self._overlay(previous, state["original"]),
                        applied=self._overlay(state["applied"], profiles.expected(settings, previous)),
                    )
                )
            elif returning:
                if not name:
                    name = self.program["name"] if not warnings else ""
                    reason = "程序已退出"
                self._save_program(None)
            announce = name != self.active and bool(self.active or patch or self.rule or returning)
            self._track(settings)
            self.active = name
            self.reason = reason
            self.issue = "。".join(warnings)
            self.revision += 1
            logging.info("Applied profile %r", name)
        except Exception as exc:
            self.issue = f"自动应用 {name or '原设置'} 失败，{exc}"[:460]
            logging.warning("%s", self.issue)
            self.recover()
            self.sentinel.unlink(missing_ok=True)
            return False
        self.sentinel.unlink(missing_ok=True)
        if announce and self.profile_watchers:
            packet = encode(dict(op="profile_changed", service=self.status()))
            for writer in tuple(self.profile_watchers):
                try:
                    if writer.is_closing() or writer.transport.get_write_buffer_size() > LIMIT:
                        self.profile_watchers.discard(writer)
                        continue
                    writer.write(packet)
                except (OSError, RuntimeError):
                    self.profile_watchers.discard(writer)
        return True

    def tick(self, now):
        for c, until in list(self.holds.items()):
            if now >= until:
                self.holds.pop(c, None)
        if not self.power.status()["active"]:
            if self._owned:
                gpu_boost.restore()
                gpu_target.restore()
                self._owned = False
                self._track({})
                self.engine = automation.Engine(self.policy, resuming=True)
                self.active = self.rule = self.reason = ""
                self.failed = None
            return
        self._owned = True
        if self.owner is None and not self.holds:
            self._check_controls(now)
        if self._blocked() or not self.policy["enabled"]:
            self.engine.since = {
                i: start for i, start in self.engine.since.items() if i in self.engine.latched
            }
            return
        rules = self.policy["rules"]
        names = {r["program"] for r in rules if r.get("program")}
        if self.session.fan_override and self.engine.active is None and not (names or self.program):
            return
        programs = automation.running(self.uid, names)
        values = self.meter.sample()
        if any(r.get("metric") in ("gpu", "gpu_load") for r in rules):
            gpus = self.devices.sample().get("gpus", [])
            for k, src in (("gpu", "temp"), ("gpu_load", "load")):
                values[k] = max((g[src] for g in gpus if g.get(src) is not None), default=None)
        local = time.localtime()
        target = self.engine.evaluate(values, programs, local.tm_hour * 60 + local.tm_min, now)
        if target is None:
            if self.failed is None or now < self.retry_time:
                return
            target = self.failed
        self.failed = None
        if not self.transition(*target):
            self.failed = target
            self.retry_time = now + 30

    async def restore_power(self, action, *args):
        try:
            await asyncio.to_thread(action, *args)
        except Exception:
            logging.exception("Power service recovery will be retried")

    async def watch(self, stopping):
        due = 0
        while not stopping.is_set():
            now = time.monotonic()
            if self.session.deadline is not None and now >= self.session.deadline:
                writer = self.owner
                fan_override = self.session.fan_override
                recovery_failed = False
                try:
                    reply = self.recover()
                except Exception as exc:
                    logging.exception("Timeout recovery failed")
                    stopping.set()
                    if not fan_override:
                        return
                    recovery_failed = True
                    reply = self.power_reply(
                        restored=False,
                        error=f"超时恢复失败，{exc}"[:460],
                        **self.pending_reply(writer),
                    )
                if writer and not writer.is_closing():
                    try:
                        writer.write(encode({"op": "timeout", **reply}))
                    except (OSError, RuntimeError):
                        pass
                if recovery_failed:
                    return
            if now >= due:
                if self.power.retry_due() and (self._power_retry is None or self._power_retry.done()):
                    self._power_retry = asyncio.create_task(self.restore_power(self.power.cleanup))
                try:
                    self.tick(now)
                except Exception as exc:
                    self.issue = str(exc)[:460]
                    logging.exception("Rule evaluation failed")
                    if self.session.pending is not None:
                        stopping.set()
                        return
                due = now + 1
            await asyncio.sleep(0.2)

    async def connection(self, reader, writer):
        requested_power = False
        try:
            if (
                self.stopping
                or peer_uid(writer.get_extra_info("socket")) != self.uid
                or len(self.clients) >= 12
            ):
                return
            self.clients.add(writer)
            meter = Telemetry()
            board = await asyncio.to_thread(read_board)
            hello = self.power_reply(
                op="hello",
                protocol=2,
                memory=helper.memory_info(board),
                board=board,
                profile_events=True,
            )
            writer.write(encode(hello))
            await writer.drain()
            while True:
                data = await reader.readline()
                if not data:
                    break
                if len(data) > LIMIT or not data.endswith(b"\n"):
                    break
                op = ""
                try:
                    msg = json.loads(data)
                    if type(msg) is dict and type(msg.get("op")) is str:
                        op = msg["op"][:32]
                    if op == "take_power":
                        requested_power = True
                        reply = await asyncio.to_thread(self.request, writer, msg, meter)
                    elif op in ("inventory", "ru_guide"):
                        reply = await asyncio.to_thread(self.request, writer, msg, meter)
                    else:
                        reply = self.request(writer, msg, meter)
                    packet = encode(dict(op=op, **reply))
                except Exception as exc:
                    packet = encode(
                        self.power_reply(
                            op=op,
                            error=str(exc)[:460] or "请求格式不正确",
                            **self.pending_reply(writer),
                        )
                    )
                writer.write(packet)
                await asyncio.wait_for(writer.drain(), 2)
                await asyncio.sleep(0)
        except (OSError, TimeoutError, ValueError):
            pass
        finally:
            self.holds.pop(writer, None)
            self.profile_watchers.discard(writer)
            self.clients.discard(writer)
            try:
                writer.close()
                if writer is self.owner:
                    try:
                        self.recover()
                    except Exception:
                        self.session.deadline = time.monotonic()
                        logging.exception("Client disconnect recovery failed")
            finally:
                if requested_power:
                    await self.restore_power(self.power.release, writer)
                self._power_clients.discard(writer)


async def run(uid):
    app = Service(uid, Path("/var/lib/corepilot"), runtime=Path(SOCKET).parent)
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)
    await app.restore_power(app.power.cleanup)
    server = await asyncio.start_unix_server(app.connection, SOCKET, limit=LIMIT)
    os.chmod(SOCKET, 0o600)
    os.chown(SOCKET, uid, -1)
    task = asyncio.create_task(app.watch(stop))
    task.add_done_callback(lambda _: stop.set())
    try:
        await stop.wait()
        if task.done():
            task.result()
    finally:
        app.stopping = True
        try:
            server.close()
            task.cancel()
            for writer in list(app.clients):
                writer.close()
            app.recover()
        finally:
            await app.restore_power(app.power.shutdown)
        await server.wait_closed()
        Path(SOCKET).unlink(missing_ok=True)


if __name__ == "__main__":
    uid = int(os.environ["COREPILOT_UID"])
    if os.geteuid() != 0 or uid <= 0:
        raise SystemExit("Invalid service identity")
    lock = os.open("/run/corepilot.lock", os.O_CREAT | os.O_NOFOLLOW | os.O_RDWR, 0o600)
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    configure_memory()
    asyncio.run(run(uid))
