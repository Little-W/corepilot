"""在请求接管的客户端连接存续期间，暂停冲突的系统电源策略服务。"""

import json
import logging
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

# 先停止 D-Bus 前端，恢复时先启动它们所依赖的策略服务。
_ACTIVATABLE = (
    "power-profiles-daemon.service",
    "tuned-ppd.service",
    "tlp-pd.service",
)
_UNITS = (*_ACTIVATABLE, "tuned.service", "tlp.service", "auto-cpufreq.service")
_RUNTIME = Path("/run/corepilot")
_SYSTEM = Path("/run/systemd/system")


def _systemctl(*args):
    result = subprocess.run(
        ["/usr/bin/systemctl", "--system", "--no-pager", "--no-ask-password", "--job-mode=fail", *args],
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=6,
        env={"PATH": "/usr/bin:/usr/sbin", "LC_ALL": "C"},
    )
    if result.returncode and not (
        args[0] == "show"
        and result.returncode == 4
        and "LoadState=not-found" in result.stdout.splitlines()
    ):
        raise RuntimeError(result.stderr.strip()[:240] or f"systemctl {args[0]} 失败")
    return result.stdout


class PowerOwner:
    """所有 systemd 操作共用一把锁。调用方在工作线程中执行接管和恢复。"""

    def __init__(self, runtime=_RUNTIME, system=_SYSTEM, command=None):
        self.record = runtime / "power-owner.json"
        self.system = system
        self.command = command or _systemctl
        self._lock = threading.Lock()
        self._clients = set()
        self._closed = False
        self._retry_at = None
        self._status = (False, "未接管系统电源管理")

    def status(self):
        active, message = self._status
        return dict(active=active, message=message)

    def _show(self, unit):
        output = self.command("show", "--property=Id,LoadState,ActiveState,UnitFileState", unit)
        props = dict(line.split("=", 1) for line in output.splitlines() if "=" in line)
        load = props.get("LoadState")
        active = props.get("ActiveState")
        if props.get("Id") != unit or not load or not active:
            raise RuntimeError(f"无法核实 {unit} 的身份或运行状态")
        masked = load == "masked" or props.get("UnitFileState") in ("masked", "masked-runtime")
        return load, active, masked

    def _save(self, state):
        tmp = self.record.with_suffix(".tmp")
        with tmp.open("w", encoding="utf-8") as stream:
            json.dump(state, stream)
        tmp.replace(self.record)

    def _read(self):
        state = json.loads(self.record.read_text(encoding="utf-8"))
        if (
            not isinstance(state, dict)
            or state.keys() - set(_UNITS)
            or any(type(value) is not bool for value in state.values())
        ):
            raise ValueError("系统电源管理恢复记录无效")
        return state

    def _anchor(self, unit):
        return self.system / (".corepilot-" + unit)

    def _mask(self, unit):
        # 在同一目录内为符号链接创建硬链接。目标已存在时 link 会失败，不会覆盖原文件。
        anchor = self._anchor(unit)
        anchor.symlink_to("/dev/null")
        os.link(anchor, self.system / unit, follow_symlinks=False)

    def _unmask(self, unit):
        anchor = self._anchor(unit)
        mask = self.system / unit
        if not anchor.is_symlink() or os.readlink(anchor) != "/dev/null":
            return
        try:
            if os.path.samestat(anchor.lstat(), mask.lstat()):
                mask.unlink()
        except FileNotFoundError:
            pass
        anchor.unlink()

    def _acquire(self):
        state = {}
        for unit in _UNITS:
            load, active, masked = self._show(unit)
            if masked or load == "not-found":
                if active not in ("inactive", "failed"):
                    raise RuntimeError(f"{unit} 仍在运行，无法安全接管")
                continue
            if load != "loaded" or active not in ("active", "inactive", "failed"):
                raise RuntimeError(f"{unit} 状态异常或正在切换，请稍后重试")
            if unit in _ACTIVATABLE or active == "active":
                if self._anchor(unit).is_symlink() or self._anchor(unit).exists():
                    raise RuntimeError(f"{unit} 已存在待核实的恢复文件")
                state[unit] = False
        if not state:
            return []
        # 每个值表示恢复时是否需要启动该服务。先记录意图，再执行可中断的操作。
        self._save(state)
        for unit in state:
            self._mask(unit)
        self.command("daemon-reload")
        for unit in state:
            load, active, _ = self._show(unit)
            if load != "masked":
                raise RuntimeError(f"{unit} 的运行时屏蔽未生效")
            if active == "active":
                state[unit] = True
                self._save(state)
                self.command("stop", unit)
            elif active not in ("inactive", "failed"):
                raise RuntimeError(f"{unit} 正在切换状态")
        for unit in state:
            load, active, _ = self._show(unit)
            if load != "masked" or active not in ("inactive", "failed"):
                raise RuntimeError(f"无法暂停 {unit}")
        return [unit for unit in state if state[unit]]

    def _restore(self):
        if not self.record.exists():
            return
        state = self._read()
        errors = {}
        for unit in state:
            try:
                self._unmask(unit)
            except OSError as exc:
                errors[unit] = f"{unit} {exc}"
        self.command("daemon-reload")
        for unit in reversed(_UNITS):
            if unit in errors or not state.get(unit):
                continue
            try:
                load, active, masked = self._show(unit)
                runtime_unit = self.system / unit
                if masked or load == "not-found" or os.path.lexists(runtime_unit):
                    logging.warning("保留 %s 的当前状态，服务已被另行屏蔽、替换或移除", unit)
                elif active != "active":
                    if load != "loaded" or active not in ("inactive", "failed"):
                        raise RuntimeError("服务状态尚未稳定")
                    self.command("start", unit)
                    if self._show(unit)[1] != "active":
                        raise RuntimeError("启动后未进入运行状态")
                state[unit] = False
                self._save(state)
            except Exception as exc:
                errors[unit] = f"{unit} {exc}"
        if errors:
            raise RuntimeError("，".join(errors.values()))
        self.record.unlink()

    def cleanup(self):
        with self._lock:
            if not self._clients:
                self._recover()

    def _recover(self):
        self._status = (False, "正在恢复系统电源管理")
        try:
            self._restore()
        except Exception as exc:
            self._retry_at = time.monotonic() + 10
            self._status = (False, f"恢复系统电源管理失败，{exc}"[:460])
            logging.exception("Power service recovery failed")
            raise
        self._retry_at = None
        self._status = (False, "未接管系统电源管理")

    def take(self, client):
        with self._lock:
            if self._closed:
                raise RuntimeError("服务正在退出")
            if not self._clients:
                self._recover()
                try:
                    stopped = self._acquire()
                except Exception as exc:
                    self._recover()
                    self._status = (False, f"接管系统电源管理失败，{exc}"[:460])
                    raise RuntimeError(self._status[1]) from exc
                message = "CorePilot 已接管系统电源管理"
                if stopped:
                    message += "，已暂停 " + "、".join(stopped)
                self._status = (True, message)
            self._clients.add(client)
            return self.status()

    def release(self, client):
        with self._lock:
            if client in self._clients:
                self._clients.remove(client)
                if not self._clients:
                    self._recover()

    def retry_due(self):
        retry_at = self._retry_at
        return retry_at is not None and time.monotonic() >= retry_at

    def shutdown(self):
        with self._lock:
            self._closed = True
            self._clients.clear()
            self._recover()


if __name__ == "__main__":
    if sys.argv[1:] != ["--restore"] or os.geteuid() != 0:
        raise SystemExit("仅允许系统服务恢复电源管理")
    PowerOwner().cleanup()
