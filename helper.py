#!/usr/bin/python3 -I
"""CorePilot hardware session. JSON over inherited pipes. No file or shell API."""

import fcntl
import json
import os
import select
import signal
import subprocess
import sys
import time
from copy import deepcopy
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import board_inventory
from controller import (
    FIELDS,
    RestoreError,
    apply_settings,
    device_parts,
    lact_values,
    mode_originals,
    read_settings,
    validate,
)
from profiles import COOLING_MODES, MODE_CONTROLS
from telemetry import Telemetry

TIMEOUT = 25
_VERIFIED = {"lact_profile", "gpu_temp_target", "gpu_dynamic_boost"} | COOLING_MODES
_FAN_FIELDS = {"dell_fan_cpu", "dell_fan_gpu"}
_FAN_DURATIONS = (0, 300, 900, 1800)
_stopping = False


def memory_info(board=None):
    """Return configured DIMM speeds for protocol 1 or an existing board snapshot."""
    return [
        {"mib": m["mib"], "mt": m["mt"], "type": m["type"]}
        for m in board_inventory.memory_modules(board)
        if m["mt"]
    ]


def previous(current, patch):
    if type(patch) is not dict or not patch or patch.keys() - FIELDS:
        raise ValueError("无法识别调校参数")
    if not isinstance(current, dict) or patch.keys() - current.keys():
        raise ValueError("无法读取当前参数，未执行修改")
    result = {k: current[k] for k in patch}
    if "offsets" in patch:
        offsets = patch["offsets"]
        if (
            type(offsets) is not dict
            or not offsets
            or not isinstance(current["offsets"], dict)
            or offsets.keys() - current["offsets"].keys()
        ):
            raise ValueError("电压域不可用")
        result["offsets"] = {k: current["offsets"][k] for k in offsets}
    return deepcopy(result)


def _restore_patch(before, applied, current, attempted=None):
    """保留已知的外部改动。无法读取的参数优先恢复原值。"""
    skipped = []

    def select_values(old, written, now, prefix=""):
        result = {}
        for key, value in old.items():
            if key in now and now[key] == value:
                continue
            if (
                key in now
                and now[key] is not None
                and now[key] != written[key]
                and (attempted is None or now[key] != attempted.get(key))
            ):
                skipped.append(prefix + key)
            else:
                result[key] = value
        return result

    ordinary = {k: v for k, v in before.items() if k != "offsets"}
    patch = select_values(ordinary, applied, current)
    if patch.keys() & COOLING_MODES:
        for key in MODE_CONTROLS & ordinary.keys():
            if current.get(key) == ordinary[key]:
                patch[key] = ordinary[key]
    if "offsets" in before:
        offsets = select_values(
            before["offsets"], applied["offsets"], current.get("offsets") or {}, "offsets."
        )
        if offsets:
            patch["offsets"] = offsets
    warnings = []
    if skipped:
        warnings.append("保留了外部修改的参数 " + "、".join(skipped))
    # 功率上限相互约束，保留外部设置时仍可恢复其他独立参数。
    if "pl1" in patch and "pl2" not in patch and current.get("pl2") is not None:
        if patch["pl1"] > current["pl2"]:
            del patch["pl1"]
            warnings.append("原 pl1 高于当前 pl2，未恢复 pl1")
    if "pl2" in patch and "pl1" not in patch and current.get("pl1") is not None:
        if patch["pl2"] < current["pl1"]:
            del patch["pl2"]
            warnings.append("原 pl2 低于当前 pl1，未恢复 pl2")
    for low, high in (
        ("mmio_pl1", "mmio_pl2"),
        ("ring_min", "ring_max"),
        ("min_perf_pct", "max_perf_pct"),
    ):
        if (
            low in patch
            and high not in patch
            and current.get(high) is not None
            and patch[low] > current[high]
        ):
            del patch[low]
            warnings.append(f"原 {low} 高于当前 {high}，未恢复 {low}")
        if (
            high in patch
            and low not in patch
            and current.get(low) is not None
            and patch[high] < current[low]
        ):
            del patch[high]
            warnings.append(f"原 {high} 低于当前 {low}，未恢复 {high}")
    return patch, warnings


class Session:
    def __init__(self):
        self._clear()
        self.expired = False
        self.meter = Telemetry()

    def _clear(self):
        self.deadline = None
        self.pending = None
        self.applied = None
        self._restoring = False
        self.fan_override = False
        self._fan_attempt = None

    def restore(self):
        if self.pending is None:
            return ""
        self._restoring = True
        patch, warnings = self.pending, []
        if self.applied is not None:
            try:
                current = read_settings(recovering=self.pending)
            except Exception:
                current = {}
            patch, warnings = _restore_patch(
                self.pending, self.applied, current or {}, self._fan_attempt
            )
        failed = {}
        errors = []
        for part in device_parts(patch):
            try:
                if _VERIFIED & part.keys():
                    apply_settings(part, restoring=True)
                else:
                    apply_settings(part)
            except Exception as exc:
                failed.update(part)
                errors.append(exc)
        if failed:
            self.pending = failed
            if self.applied is not None:
                self.applied = previous(self.applied, failed)
            if len(errors) == 1 and failed == patch and not warnings:
                raise errors[0]
            details = "。".join([*warnings, *(str(error) for error in errors)])
            raise RestoreError(f"未能恢复 {'、'.join(failed)}。{details}", failed) from errors[0]
        self._clear()
        if warnings and patch:
            restored = [key for key in patch if key != "offsets"]
            restored.extend("offsets." + key for key in patch.get("offsets", {}))
            warnings.append("已恢复 " + "、".join(restored))
        return "。".join(warnings)

    def restore_reply(self):
        warning = self.restore()
        reply = {"restored": not warning}
        if warning:
            reply["error"] = warning
        try:
            reply["settings"] = read_settings()
        except Exception as exc:
            detail = warning or "已恢复参数"
            reply["error"] = f"{detail}，恢复后读取失败，{exc}"[:500]
        return reply

    def override_fans(self, msg):
        deadline = self.deadline
        if self.pending is not None:
            if not self.fan_override:
                raise ValueError("请先确认或恢复当前参数")
            if self._restoring or (deadline is not None and time.monotonic() >= deadline):
                raise ValueError("请先恢复当前风扇设置")
        patch, expected, seconds = msg.get("patch"), msg.get("expected"), msg.get("seconds")
        if type(seconds) is not int or seconds not in _FAN_DURATIONS:
            raise ValueError("风扇临时调节时长须为 0、300、900 或 1800 秒")
        if (
            type(patch) is not dict
            or not patch
            or patch.keys() - _FAN_FIELDS
            or type(expected) is not dict
            or expected.keys() != patch.keys()
        ):
            raise ValueError("风扇临时调节须提供相同字段的目标值和当前值")
        validate(patch)
        validate(expected)

        tracked = self.applied or {}
        try:
            current = read_settings(recovering=tracked | patch)
            if tracked:
                self._verify_fans(current, tracked)
        except Exception:
            if tracked:
                self._restoring = True
            raise
        before = previous(current, patch)
        validate(before)
        changes = {key: value for key, value in patch.items() if before[key] != value}
        if (changes if tracked else patch).keys() & set(current.get("locked", [])):
            raise ValueError("部分参数已锁定")
        if before != expected:
            raise ValueError("系统参数已有变化，请重新读取后再应用")
        if _stopping:
            raise RuntimeError("服务正在退出")
        if deadline is not None and time.monotonic() >= deadline:
            raise ValueError("请先恢复当前风扇设置")

        if tracked:
            before = {key: before[key] for key in changes}
        prior = tracked | before
        original = before | (self.pending or {})
        target = prior | changes
        try:
            if changes:
                apply_settings(changes)
            settings = read_settings()
            self._verify_fans(settings, target)
        except Exception:
            try:
                self._verify_fans(read_settings(recovering=prior), prior)
            except Exception:
                # 恢复时识别本次尝试的值和上一次确认的值，保留其他外部改动。
                self._fan_attempt = changes
                self._restoring = True
                self.fan_override = True
                self.pending = original
                self.applied = prior
                if not tracked and seconds:
                    self.deadline = time.monotonic() + seconds
            raise
        self.fan_override = True
        self.pending = original
        self.applied = target
        self.deadline = time.monotonic() + seconds if seconds else None
        self.expired = False
        reply = {"previous": original.copy(), "settings": settings, "seconds": seconds}
        if not seconds:
            reply["unlimited"] = True
        return reply

    @staticmethod
    def _verify_fans(settings, values):
        actual = previous(settings, values)
        validate(actual)
        if actual != values:
            raise ValueError("风扇回读与预期不一致，请先恢复当前设置")

    def handle(self, msg):
        op = msg["op"]
        if op == "sample":
            return {"sample": self.meter.sample()}
        if op == "read":
            return {"settings": read_settings()}
        if op == "apply":
            if self.pending is not None:
                raise ValueError("请先确认或恢复当前参数")
            patch = msg["patch"]
            current = read_settings()
            before = previous(current, patch)
            if patch.keys() & set(current.get("locked", [])):
                raise ValueError("部分参数已锁定")
            if before != msg.get("expected"):
                raise ValueError("系统参数已有变化，请重新读取后再应用")
            if patch.keys() & COOLING_MODES:
                before = mode_originals(current, patch)
            try:
                validate(before)
            except ValueError as exc:
                raise ValueError(f"原参数无法恢复，未执行修改。{exc}") from exc
            if _stopping:
                raise RuntimeError("服务正在退出")
            try:
                apply_settings(patch)
            except RestoreError as exc:
                self.pending = exc.pending
                self.deadline = time.monotonic() + TIMEOUT
                self.expired = False
                self._restoring = True
                raise
            self.pending = before
            self.expired = False
            try:
                self.deadline = time.monotonic() + TIMEOUT
                settings = read_settings()
                try:
                    actual = previous(settings, before)
                    validate(actual)
                except ValueError as exc:
                    raise ValueError("写入后未能完整读取有效的调校参数") from exc
                if actual.get("lact_profile") != patch.get("lact_profile"):
                    raise ValueError("显卡方案回读与请求不一致")
                if actual.get("gpu_temp_target") != patch.get("gpu_temp_target"):
                    raise ValueError("显卡目标温度回读与请求不一致")
                if actual.get("gpu_dynamic_boost") is not patch.get("gpu_dynamic_boost"):
                    raise ValueError("NVIDIA 动态加速状态与请求不一致")
                if any(actual[k] != patch[k] for k in (COOLING_MODES | _FAN_FIELDS) & patch.keys()):
                    raise ValueError("散热策略或风扇增量与请求不一致")
                self.applied = actual
                return {"settings": settings, "seconds": TIMEOUT, "previous": before}
            except Exception:
                self.restore()
                raise
        if op == "keep":
            if self.fan_override:
                raise ValueError("临时风扇设置仅可恢复")
            if self.pending is not None and time.monotonic() >= self.deadline:
                self.expired = True
                warning = self.restore()
                raise ValueError("确认已超时，" + (warning or "已恢复参数"))
            if self.expired:
                raise ValueError("确认已超时")
            if self.applied is None or self._restoring or _stopping:
                raise ValueError("请求已失效")
            if _VERIFIED & self.applied.keys():
                try:
                    if COOLING_MODES & self.applied.keys():
                        controls = {k: v for k, v in self.applied.items() if k in MODE_CONTROLS}
                        actual = read_settings(recovering=controls)
                        if previous(actual, controls) != controls:
                            raise ValueError("散热模式切换后，硬件参数再次发生变化")
                    if "gpu_temp_target" in self.applied:
                        current = read_settings(recovering={"gpu_temp_target": 0})
                        if current.get("gpu_temp_target") != self.applied["gpu_temp_target"]:
                            raise ValueError("显卡目标温度回读与请求不一致")
                    if "gpu_dynamic_boost" in self.applied:
                        current = read_settings(recovering={"gpu_dynamic_boost": False})
                        if current.get("gpu_dynamic_boost") is not self.applied["gpu_dynamic_boost"]:
                            raise ValueError("NVIDIA 动态加速状态与请求不一致")
                    if (
                        "lact_profile" in self.applied
                        and lact_values()["lact_profile"] != self.applied["lact_profile"]
                    ):
                        raise ValueError("显卡方案已变化，无法确认")
                    if _stopping:
                        raise RuntimeError("服务正在退出")
                    if time.monotonic() >= self.deadline:
                        self.expired = True
                        raise ValueError("确认已超时")
                except Exception:
                    self.restore()
                    raise
            self._clear()
            return {"kept": True}
        if op == "revert":
            return self.restore_reply()
        raise ValueError("请求已失效")


def send(data):
    print(json.dumps(data, ensure_ascii=True, allow_nan=False), flush=True)


def serve():
    if os.geteuid() != 0:
        raise PermissionError("硬件控制进程需要管理员授权")
    lock = os.open("/run/corepilot.lock", os.O_CREAT | os.O_NOFOLLOW | os.O_RDWR, 0o600)
    try:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            send({"error": "已有程序正在调校硬件，请先关闭另一个实例"})
            return
        if not Path("/dev/cpu/0/msr").exists():
            try:
                subprocess.run(
                    ["/usr/sbin/modprobe", "msr"],
                    timeout=5,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    env={"PATH": "/usr/sbin:/usr/bin"},
                )
            except (OSError, subprocess.TimeoutExpired):
                pass
        session = Session()
        try:
            _serve_requests(session)
        finally:
            session.restore()
    finally:
        os.close(lock)


def _serve_requests(session):
    send({"op": "hello", "protocol": 1, "memory": memory_info()})
    buf = b""
    while not _stopping:
        if session.deadline is not None and time.monotonic() >= session.deadline:
            session.expired = True
            try:
                reply = session.restore_reply()
            except Exception as exc:
                send({"op": "timeout", "restored": False, "error": f"超时恢复失败，{exc}"[:500]})
                return
            send({"op": "timeout", **reply})
            continue
        if b"\n" not in buf:
            if not select.select([0], [], [], 0.25)[0]:
                continue
            chunk = os.read(0, 8192)
            if not chunk:
                break
            buf += chunk
            if len(buf) > 16384:
                break
            continue
        line, buf = buf.split(b"\n", 1)
        op = ""
        try:
            msg = json.loads(line)
            op = msg["op"]
            response = session.handle(msg)
        except Exception as exc:
            response = {"error": str(exc)[:500]}
            if session.pending is not None and op in ("apply", "revert", "keep"):
                response.update(
                    pending=True, seconds=max(0, (session.deadline or 0) - time.monotonic())
                )
        if not _stopping:
            send({"op": op, **response})


def stop(*args):
    # 信号处理期间不打断硬件写入，服务循环退出时统一恢复。
    global _stopping
    _stopping = True


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGHUP, stop)
    serve()
