"""Allowlisted platform controls used by the system service."""

import json
import os
import pwd
import stat
import subprocess
from pathlib import Path

import dell
import gpu_boost
import gpu_target
import hardware
from profiles import COOLING_MODES, FAN_BOOSTS, expected, validate_boost, validate_gpu_target

_LACT = frozenset({"lact_profile"})
_TARGET = frozenset({"gpu_temp_target"})
_BOOST = frozenset({"gpu_dynamic_boost"})
_GRAPHICS = _LACT | _TARGET | _BOOST
FIELDS = frozenset(hardware._FIELDS | set(dell.FIELDS) | _GRAPHICS)

# 仅在子进程切换身份后加载客户端。通过标准输入传递方案名。
_LACT_WORKER = """
import json, os, runpy, sys
uid, gid = map(int, sys.argv[2:])
if (not uid or not gid or os.getresuid() != (uid,) * 3
        or os.getresgid() != (gid,) * 3 or os.getgroups()):
    sys.exit(1)
client = runpy.run_path(sys.argv[1])
selection = json.load(sys.stdin)
try:
    if selection is None:
        state = client["list_profiles"]()
    else:
        state = client["set_profile"](
            selection[5:] if selection.startswith("name:") else None,
            auto_switch=selection == "auto",
        )
    print(json.dumps(dict(profiles=list(state["profiles"]), auto_switch=state["auto_switch"],
                          current_profile=state["current_profile"])))
except Exception as exc:
    print(json.dumps({"error": str(exc)[:400]}))
"""


def _client_path():
    path = Path(__file__).with_name("lact_client.py")
    if not path.is_absolute() or ".." in path.parts:
        raise PermissionError("显卡通信模块路径无效")
    for entry in (*reversed(path.parents), path):
        info = entry.lstat()
        valid_type = stat.S_ISREG if entry == path else stat.S_ISDIR
        if info.st_uid != 0 or info.st_mode & 0o022 or not valid_type(info.st_mode):
            raise PermissionError("显卡通信模块及其上级目录必须由 root 持有且仅允许 root 写入")
    return str(path)


def _user_lact(selection):
    raw = os.environ.get("COREPILOT_UID", "")
    if not (raw.isascii() and raw.isdecimal() and len(raw) <= 10 and 0 < int(raw) < 2**32 - 1):
        raise PermissionError("COREPILOT_UID 必须指定普通用户")
    uid = int(raw)
    try:
        account = pwd.getpwuid(uid)
    except (KeyError, OverflowError) as exc:
        raise PermissionError("COREPILOT_UID 指定的用户不存在") from exc
    gid = account.pw_gid
    if account.pw_uid != uid or not 0 < gid < 2**32 - 1:
        raise PermissionError("显卡服务用户身份无效")
    try:
        response = subprocess.run(
            [
                "/usr/bin/python3",
                "-I",
                "-B",
                "-S",
                "-c",
                _LACT_WORKER,
                _client_path(),
                str(uid),
                str(gid),
            ],
            user=uid,
            group=gid,
            extra_groups=[],
            umask=0o077,
            cwd="/",
            env={"LC_ALL": "C.UTF-8"},
            close_fds=True,
            input=json.dumps(selection).encode("ascii"),
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=6,
            check=True,
        )
        state = json.loads(response.stdout)
    except subprocess.TimeoutExpired as exc:
        raise RuntimeError("显卡服务用户进程超时") from exc
    except (subprocess.SubprocessError, ValueError, RecursionError) as exc:
        raise RuntimeError("显卡服务用户进程未返回有效结果") from exc
    if isinstance(state, dict) and "error" in state:
        raise RuntimeError(f"显卡服务请求失败，{state['error']}")
    return state


def _lact_state(selection):
    if os.geteuid() == 0:
        return _user_lact(selection)
    import lact_client

    if selection is not None:
        lact_client.set_profile(
            selection[5:] if selection.startswith("name:") else None, auto_switch=selection == "auto"
        )
    return lact_client.list_profiles()


def _part(patch, keys):
    return {k: v for k, v in patch.items() if k in keys}


def device_parts(patch):
    for keys in (dell.FIELDS, hardware._FIELDS, _LACT, _TARGET, _BOOST):
        if subset := _part(patch, keys):
            yield subset


def lact_values(selection=None):
    """读取 LACT 状态。指定方案时先切换，再核对活动方案。"""
    if selection is not None:
        validate({"lact_profile": selection})
    state = _lact_state(selection)
    if not (
        isinstance(state, dict)
        and isinstance(state.get("auto_switch"), bool)
        and isinstance(state.get("profiles"), (list, dict))
        and all(isinstance(name, str) for name in state["profiles"])
        and "current_profile" in state
        and (state["current_profile"] is None or isinstance(state["current_profile"], str))
    ):
        raise RuntimeError("显卡方案信息无效")
    active = state["current_profile"]
    current = "auto" if state["auto_switch"] else "default" if active is None else "name:" + active
    if selection is not None and current != selection:
        raise RuntimeError("显卡方案回读与请求不一致")
    return dict(lact_profile=current, lact_profiles=list(state["profiles"]), lact_current=active)


def read_settings(*, recovering=None):
    """恢复时仅查询待恢复的设备，单个设备的读取失败不影响其他设备。"""
    keys = FIELDS if recovering is None else recovering.keys()
    result = {"locked": []}
    if keys & hardware._FIELDS:
        try:
            result.update(hardware.read_settings())
        except (RuntimeError, ValueError, OSError) as exc:
            if recovering is None:
                raise
            result["warnings"] = [str(exc)]
    if keys & dell.FIELDS:
        try:
            device = dell.read_settings()
            result.update({k: v for k, v in device.items() if k.startswith("dell_")})
            result["locked"].extend(device.get("dell_locked", []))
        except (RuntimeError, ValueError, OSError) as exc:
            result["dell_warnings"] = [str(exc)]
    if "gpu_dynamic_boost" in keys:
        boost = gpu_boost.read()
        if boost is not None:
            result["gpu_dynamic_boost"] = boost
    if "gpu_temp_target" in keys:
        target = gpu_target.read()
        if target is not None:
            result["gpu_temp_target"] = target
    if "lact_profile" in keys:
        try:
            result.update(lact_values())
        except (RuntimeError, OSError, ValueError) as exc:
            result["lact_error"] = str(exc)
    return result


def validate(patch):
    if not isinstance(patch, dict) or not patch or patch.keys() - FIELDS:
        raise ValueError("无法识别调校参数")
    cpu = _part(patch, hardware._FIELDS)
    device = _part(patch, dell.FIELDS)
    if cpu:
        hardware._validate(cpu)
    if device:
        dell.validate(device)
    if "gpu_temp_target" in patch:
        validate_gpu_target(patch["gpu_temp_target"])
    if "gpu_dynamic_boost" in patch:
        validate_boost(patch["gpu_dynamic_boost"])
    if "lact_profile" in patch:
        name = patch["lact_profile"]
        if (
            not isinstance(name, str)
            or not name.isprintable()
            or not (
                name in ("auto", "default")
                or name.startswith("name:")
                and name[5:].strip()
                and len(name) <= 200
            )
        ):
            raise ValueError("显卡方案标识无效")


class RestoreError(RuntimeError):
    def __init__(self, message, pending):
        super().__init__(message)
        self.pending = pending


def _write_device(part):
    if "lact_profile" in part:
        lact_values(part["lact_profile"])
    elif "gpu_temp_target" in part:
        gpu_target.apply(part["gpu_temp_target"])
    elif "gpu_dynamic_boost" in part:
        gpu_boost.apply(part["gpu_dynamic_boost"])
    elif part.keys() & dell.FIELDS:
        dell.apply_settings(part)
    else:
        hardware.apply_settings(part)


def mode_originals(current, patch):
    """Preserve limits and fans that firmware can change with a profile."""
    original = expected(current, patch)
    if not patch.keys() & COOLING_MODES:
        return original
    related = COOLING_MODES | FAN_BOOSTS | {"pl1", "pl2", "mmio_pl1", "mmio_pl2", "temp_limit"}
    if "epp" not in patch and "epp_value" not in patch:
        related |= {"epp_value" if "epp_value" in current else "epp"}
    for key in (related & current.keys()) - patch.keys() - set(current.get("locked", ())):
        try:
            validate({key: current[key]})
        except ValueError:
            continue
        original[key] = current[key]
    return original


def apply_settings(patch, *, restoring=False):
    validate(patch)
    groups = list(device_parts(patch))
    # CPU 和 Dell 设备各自在驱动锁内恢复参数。
    if len(groups) == 1 and (restoring or not patch.keys() & (_GRAPHICS | COOLING_MODES)):
        return _write_device(patch)
    if len(groups) > 1 or patch.keys() & COOLING_MODES:
        values = read_settings()
    elif "lact_profile" in patch:
        values = lact_values()
    else:
        values = read_settings(recovering=patch)
    if patch.keys() - values.keys() or patch.keys() & set(values.get("locked", [])):
        raise RuntimeError("部分参数无法读取或已锁定")
    name = patch.get("lact_profile", "")
    if name.startswith("name:") and name[5:] not in values["lact_profiles"]:
        raise ValueError("显卡方案不存在")
    try:
        before = mode_originals(values, patch)
    except (KeyError, TypeError) as exc:
        raise ValueError("无法读取原参数") from exc
    validate(before)
    backups = []
    try:
        for part in groups:
            old = expected(before, part)
            # 显卡已接受更改后，通信或回读仍可能失败。
            needs_backup = bool(part.keys() & _GRAPHICS)
            if needs_backup:
                backups.append(old)
            _write_device(part)
            if not needs_backup:
                backups.append(old)
    except Exception as exc:
        errors = []
        pending = {}
        if patch.keys() & COOLING_MODES:
            # Changing a thermal profile can reset the CPU limits even before
            # their own write starts. Restore the mode before those limits.
            restore = [
                p
                for p in device_parts(before)
                if p.keys() & hardware._FIELDS or any(p.keys() & old.keys() for old in backups)
            ]
        else:
            restore = reversed(backups)
        for old in restore:
            try:
                _write_device(old)
            except Exception as error:
                pending.update(old)
                errors.append(str(error))
        if errors:
            raise RestoreError(f"{exc}。恢复失败，" + "、".join(errors), pending) from exc
        raise
