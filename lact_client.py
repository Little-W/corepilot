"""Linux LACT 0.10.1 client. No GUI imports or privilege escalation.

The system service can call list_profiles() and set_profile(name) directly.
A manual selection overrides LACT's automatic profile selection. Pass None
for the default profile or set_profile(None, auto_switch=True) for LACT rules.
Calls are synchronous. The GUI runs them on a worker thread.

Protocol: https://github.com/ilya-zlobintsev/LACT/tree/v0.10.1/lact-schema/src
"""

import json
import math
import socket
import struct
import threading
import time
from copy import deepcopy

# The system service runs this module in an isolated worker with standard library imports only.
if __name__ == "<run_path>":

    def tr(zh, en):
        return zh
else:
    from i18n import tr

_SOCKET = "/run/corepilot-gpu/control.sock"
_MAX_REPLY = 16 * 1024 * 1024
_READ_ONLY = frozenset(
    {
        "system_info",
        "list_devices",
        "list_profiles",
        "device_info",
        "device_stats",
        "get_gpu_config",
        "device_clocks_info",
        "get_power_states",
        "device_api_info",
        "displays_info",
        "process_list",
        "device_power_profile_modes",
    }
)


class LactError(RuntimeError):
    """The daemon rejected the request or the result could not be verified."""


def _description(error):
    fallback = tr("显卡服务请求失败", "GPU service request failed")
    parts = []
    while isinstance(error, dict):
        parts.append(str(error.get("description", fallback)))
        error = error.get("source")
    if error:
        parts.append(str(error))
    return tr("。", ". ").join(parts) or fallback


def _same(a, b):
    # LACT serializes fan duty fractions as Rust f32.
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(_same(v, b[k]) for k, v in a.items())
    if isinstance(a, float) and isinstance(b, float):
        return math.isclose(a, b, rel_tol=1e-6)
    return a == b


def _context(state):
    return state["current_profile"], state["auto_switch"]


def _valid_name(name):
    if not isinstance(name, str) or not name.strip() or any(ord(c) < 32 for c in name):
        raise LactError(tr("请输入有效的显卡方案名称。", "Enter a valid GPU profile name."))


class LactClient:
    """One client per sequential caller. No implicit retries of write requests."""

    def __init__(self, path=_SOCKET, timeout=4.0):
        self.path = str(path)
        self.timeout = timeout
        self._pending = None
        self._monitor_only = threading.Event()
        self._closed = threading.Event()
        self._active_socket = None

    def set_monitor_only(self, enabled):
        if enabled:
            self._monitor_only.set()
        else:
            self._monitor_only.clear()

    def close(self):
        """Interrupt a pending read and prevent further daemon requests."""
        self._closed.set()
        active = self._active_socket
        if active is not None:
            try:
                active.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def _guard(self, operation):
        if self._closed.is_set():
            raise LactError(tr("显卡连接已关闭。", "The GPU connection is closed."))
        if self._monitor_only.is_set() and operation not in _READ_ONLY:
            raise LactError(
                tr(
                    "仅监测模式下不能更改显卡设置或方案。",
                    "Monitor-only mode prevents changes to GPU settings and profiles.",
                )
            )

    def _request(self, operation, **args):
        self._guard(operation)
        request = {"command": operation}
        if args:
            request["args"] = args
        try:
            line = json.dumps(request, allow_nan=False, separators=(",", ":")).encode() + b"\n"
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
                self._active_socket = sock
                sock.settimeout(self.timeout)
                sock.connect(self.path)
                if self.path == _SOCKET:
                    _, uid, _ = struct.unpack(
                        "3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
                    )
                    if uid != 0:
                        raise LactError(
                            tr("显卡服务进程不属于 root。", "The GPU service is not running as root.")
                        )
                self._guard(operation)
                sock.sendall(line)
                with sock.makefile("rb") as stream:
                    reply = stream.readline(_MAX_REPLY + 1)
            if len(reply) > _MAX_REPLY or not reply.endswith(b"\n"):
                raise LactError(
                    tr(
                        "显卡服务响应不完整或超过长度限制。",
                        "The GPU service response is incomplete or too large.",
                    )
                )
            packet = json.loads(reply)
        except PermissionError as exc:
            raise LactError(
                tr("当前用户无权连接 {}。", "You do not have permission to connect to {}.").format(
                    self.path
                )
            ) from exc
        except (OSError, ValueError, TypeError) as exc:
            raise LactError(
                tr("显卡服务请求 {} 失败。{}", "GPU service request {} failed. {}").format(
                    operation, exc
                )
            ) from exc
        finally:
            self._active_socket = None
        if not isinstance(packet, dict) or "data" not in packet:
            raise LactError(tr("显卡服务响应格式无效。", "Invalid GPU service response."))
        if packet.get("status") != "ok":
            raise LactError(_description(packet["data"]))
        return packet["data"]

    def list_profiles(self):
        state = self._request("list_profiles", include_state=False)
        if not (
            isinstance(state, dict)
            and isinstance(state.get("profiles"), dict)
            and isinstance(state.get("auto_switch"), bool)
            and "current_profile" in state
        ):
            raise LactError(tr("显卡方案列表格式无效。", "Invalid GPU profile list."))
        return state

    def _idle(self):
        if self._pending and time.monotonic() < self._pending[0]:
            raise LactError(
                tr("请先确认或撤销当前显卡设置。", "Confirm or revert the current GPU settings first.")
            )
        self._pending = None

    def set_profile(self, name, *, auto_switch=False):
        self._idle()
        if type(auto_switch) is not bool or (auto_switch and name is not None):
            raise LactError(
                tr(
                    "启用显卡自动切换时不能同时指定方案名称。",
                    "Select either automatic switching or a specific GPU profile.",
                )
            )
        if name is not None:
            _valid_name(name)
        state = self.list_profiles()
        if name is not None and name not in state["profiles"]:
            raise LactError(
                tr("找不到名为“{}”的显卡方案。", "GPU profile “{}” was not found.").format(name)
            )
        if state["auto_switch"] == auto_switch and (auto_switch or state["current_profile"] == name):
            return state
        self._request("set_profile", name=name, auto_switch=auto_switch)
        result = self.list_profiles()
        if result["auto_switch"] != auto_switch or (
            not auto_switch and result["current_profile"] != name
        ):
            raise LactError(
                tr(
                    "显卡服务返回的活动方案与所选方案不一致。",
                    "The GPU service reported a different active profile from the one selected.",
                )
            )
        return result

    def create_profile(self, name, base="empty"):
        self._idle()
        _valid_name(name)
        profiles = self.list_profiles()["profiles"]
        if name in profiles:
            raise LactError(tr("方案名称已存在。", "A profile with this name already exists."))
        if base not in ("empty", "default") and not (
            isinstance(base, dict) and set(base) == {"profile"} and base["profile"] in profiles
        ):
            raise LactError(
                tr("请选择现有方案作为副本来源。", "Select an existing profile to duplicate.")
            )
        self._request("create_profile", name=name, base=base)

    def delete_profile(self, name):
        self._idle()
        _valid_name(name)
        self._request("delete_profile", name=name)

    def move_profile(self, name, position):
        self._idle()
        _valid_name(name)
        self._request("move_profile", name=name, new_position=position)

    def set_rule(self, name, rule, original):
        self._idle()
        state = self.list_profiles()
        if name not in state["profiles"] or state["profiles"][name] != original:
            raise LactError(
                tr("方案规则已变化，请重新读取。", "The profile rule has changed. Reload it.")
            )
        hooks = state.get("profile_hooks", {}).get(name, {})
        self._request("set_profile_rule", name=name, rule=rule, hooks=hooks)

    def details(self, gpu, command):
        if command not in (
            "device_api_info",
            "displays_info",
            "process_list",
            "device_power_profile_modes",
        ):
            raise LactError(tr("未知的显卡信息类别。", "Unknown GPU information category."))
        return self._request(command, id=gpu)

    def poll(self, gpu):
        return self._request("device_stats", id=gpu), self.list_profiles()

    def snapshot(self, gpu=None):
        system = self._request("system_info")
        devices = self._request("list_devices")
        profiles = self.list_profiles()
        ids = [d["id"] for d in devices]
        if gpu is None and ids:
            gpu = ids[0]
        if gpu is not None and gpu not in ids:
            raise LactError(
                tr(
                    "所选显卡已不可用，请重新读取设备列表。",
                    "The selected GPU is no longer available. Reload the device list.",
                )
            )
        result = dict(system=system, devices=devices, profiles=profiles, id=gpu)
        if gpu is None:
            return result
        result["info"] = self._request("device_info", id=gpu, include_api_info=False)
        result["stats"] = self._request("device_stats", id=gpu)
        result["config"] = self._request("get_gpu_config", id=gpu)
        result["warnings"] = []
        for key, command in (("clocks", "device_clocks_info"), ("states", "get_power_states")):
            try:
                result[key] = self._request(command, id=gpu) or {}
            except LactError as exc:
                result[key] = {}
                result["warnings"].append(str(exc))
        return result

    def _verify(self, gpu, expected, context):
        if _context(self.list_profiles()) != context or not _same(
            self._request("get_gpu_config", id=gpu), expected
        ):
            raise LactError(
                tr(
                    "显卡方案或显卡配置已在其他位置改变，请重新读取。",
                    "The GPU profile or settings changed elsewhere. Reload them.",
                )
            )

    def trial(self, snapshot, config):
        """Submit a single complete GPU config and return a monotonic deadline."""
        self._idle()
        gpu = snapshot["id"]
        context = _context(snapshot["profiles"])
        self._verify(gpu, snapshot["config"], context)
        start = time.monotonic()
        seconds = self._request("set_gpu_config", id=gpu, config=config)
        if type(seconds) is not int or seconds <= 0:
            raise LactError(
                tr(
                    "显卡服务未返回有效的确认时间，请重新读取配置。",
                    "The GPU service returned an invalid confirmation period. Reload the settings.",
                )
            )
        deadline = start + seconds
        self._pending = deadline, gpu, deepcopy(config), context
        return deadline

    def finish(self, keep):
        """Only confirm the pending change created and checked by this client."""
        if self._pending is None or type(keep) is not bool:
            raise LactError(tr("没有可确认的显卡设置。", "No GPU settings are awaiting confirmation."))
        deadline, gpu, config, context = self._pending
        self._pending = None
        if time.monotonic() >= deadline:
            raise LactError(
                tr(
                    "显卡设置的确认时间已过。",
                    "The confirmation period for the GPU settings has expired.",
                )
            )
        self._verify(gpu, config, context)
        if time.monotonic() >= deadline:
            raise LactError(
                tr(
                    "显卡设置的确认时间已过。",
                    "The confirmation period for the GPU settings has expired.",
                )
            )
        self._request("confirm_pending_config", command="confirm" if keep else "revert")


def list_profiles():
    """Return named profiles and the current manual or automatic selection."""
    return LactClient().list_profiles()


def set_profile(name, *, auto_switch=False):
    """Select an existing profile and return the verified LACT profile state."""
    return LactClient().set_profile(name, auto_switch=auto_switch)
