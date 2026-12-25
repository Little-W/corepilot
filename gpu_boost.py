"""按方案请求 NVIDIA Dynamic Boost，退出时只停止 CorePilot 启动的服务实例。"""

import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from power_owner import _systemctl

_UNIT = "nvidia-powerd.service"
_GPUS = Path("/proc/driver/nvidia/gpus")
_MARK = Path("/run/corepilot/gpu-boost.json")
_LOCK = threading.Lock()
_UNAVAILABLE = "当前无法使用 NVIDIA 动态加速"


def _supported():
    # 驱动通过 procfs 提供平台支持状态，无需打开显卡设备或初始化 NVML。
    for path in _GPUS.glob("*/power"):
        try:
            with path.open(encoding="ascii", errors="replace") as stream:
                for line in stream.read(8192).splitlines():
                    key, _, value = line.partition(":")
                    if key.strip() == "Notebook Dynamic Boost" and value.strip() == "Supported":
                        return True
        except OSError:
            continue
    return False


def _valid_id(value):
    return (
        isinstance(value, str) and value != "0" * 32 and re.fullmatch("[0-9a-f]{32}", value) is not None
    )


def _state():
    """运行时返回实例 ID，已停止时返回空字符串，未安装或已屏蔽时返回 None。"""
    output = _systemctl(
        "show", "--property=Id,LoadState,UnitFileState,ActiveState,SubState,InvocationID", _UNIT
    )
    info = dict(line.split("=", 1) for line in output.splitlines() if "=" in line)
    if info.get("Id") != _UNIT:
        raise RuntimeError("无法核实 NVIDIA 动态加速服务的名称")
    if info.get("LoadState") in ("masked", "not-found") or info.get("UnitFileState") in (
        "masked",
        "masked-runtime",
    ):
        return None
    if info.get("LoadState") != "loaded" or info.get("UnitFileState") not in (
        "enabled",
        "enabled-runtime",
        "disabled",
        "static",
        "indirect",
        "linked",
        "linked-runtime",
    ):
        raise RuntimeError(_UNAVAILABLE)
    if info.get("ActiveState") in ("inactive", "failed"):
        return ""
    invocation = info.get("InvocationID")
    if (
        info.get("ActiveState") == "active"
        and info.get("SubState") == "running"
        and _valid_id(invocation)
    ):
        return invocation
    raise RuntimeError("无法确认 NVIDIA 动态加速服务的运行实例")


def _record():
    """无请求返回 None。空 ID 表示使用已有服务，CorePilot 无权停止它。"""
    try:
        with _MARK.open(encoding="ascii") as stream:
            raw = stream.read(513)
    except FileNotFoundError:
        return None
    if len(raw) > 512:
        raise RuntimeError("动态加速请求记录过长")
    data = json.loads(raw)
    if (
        not isinstance(data, dict)
        or data.keys() != {"requested", "invocation_id"}
        or data["requested"] is not True
        or (data["invocation_id"] != "" and not _valid_id(data["invocation_id"]))
    ):
        raise RuntimeError("动态加速请求记录无效")
    return data["invocation_id"]


def read() -> bool | None:
    """返回 CorePilot 当前持有的请求状态。"""
    if os.geteuid() != 0:
        return None
    with _LOCK:
        try:
            if not _supported():
                return None
            current = _state()
            if current is None:
                return None
            return bool(current) and _record() in ("", current)
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError):
            return None


def _stop(invocation):
    if invocation and _state() == invocation:
        _systemctl("stop", _UNIT)
        if _state() == invocation:
            raise RuntimeError("NVIDIA 动态加速服务尚未停止")


def restore():
    """恢复时即使驱动已卸载，也能核对 systemd 实例。停止失败时保留记录供重试。"""
    if os.geteuid() != 0:
        return
    with _LOCK:
        try:
            invocation = _record()
            if invocation is not None:
                _stop(invocation)
                _MARK.unlink(missing_ok=True)
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            raise RuntimeError("无法恢复 NVIDIA 动态加速服务") from exc


def _request():
    if not _supported():
        raise RuntimeError(_UNAVAILABLE)
    current = _state()
    if current is None:
        raise RuntimeError(_UNAVAILABLE)
    old = _record()
    if current and old in ("", current):
        return
    if old is not None:
        _MARK.unlink()
    # 在启动前确认运行目录可写。仅在服务启动成功且取得实例 ID 后记录所有权。
    invocation = ""
    stream = tempfile.NamedTemporaryFile(dir=_MARK.parent, mode="w", delete=False)
    tmp = Path(stream.name)
    try:
        with stream:
            if not current:
                _systemctl("start", _UNIT)
                invocation = _state()
                if not invocation:
                    raise RuntimeError("NVIDIA 动态加速服务启动后未运行")
            json.dump({"requested": True, "invocation_id": invocation}, stream)
        tmp.replace(_MARK)
        if _state() != (invocation or current):
            raise RuntimeError("NVIDIA 动态加速服务实例已变化")
    except Exception:
        _stop(invocation)
        _MARK.unlink(missing_ok=True)
        raise
    finally:
        tmp.unlink(missing_ok=True)


def apply(enabled: bool):
    if type(enabled) is not bool:
        raise ValueError("动态加速请求必须为布尔值")
    if os.geteuid() != 0:
        raise PermissionError(_UNAVAILABLE)
    if not enabled:
        restore()
        return
    with _LOCK:
        try:
            _request()
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            raise RuntimeError(_UNAVAILABLE) from exc


if __name__ == "__main__":
    restore()
