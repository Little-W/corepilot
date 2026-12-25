"""Control a native Plasma popup over private pipes owned by the desktop client."""

import json
import math
import os
import time
from pathlib import Path

from gi.repository import Gio, GLib

from gtk_quick import QuickPanel, power_summary
from gtk_session import DEFAULTS, DURATIONS
from gtk_stats import fmt
from i18n import language, profile_name, tr

ROOT = Path(__file__).resolve().parent
PANEL = ROOT / "plasma/corepilot-plasma"


def _native_panel(client):
    if "KDE" in os.environ.get("XDG_CURRENT_DESKTOP", "").upper().split(":") and os.access(
        PANEL, os.X_OK
    ):
        return PlasmaPanel(client, PANEL)
    return None


def power_panel(client):
    return _native_panel(client) or QuickPanel(client)


def prepare_power_panel(client):
    """Schedule the native panel after startup and leave GTK construction lazy."""
    panel = _native_panel(client)
    if panel is not None:
        panel.prepare()
    return panel


class PlasmaPanel:
    def __init__(self, client, executable):
        self.client = client
        self.executable = str(executable)
        self.proc = None
        self.position = None
        self._prepare_source = 0
        self._stopping = self._closed = False
        self.last_close = 0
        self._clear()

    def _clear(self):
        self.review = self.message = ""
        self.until = 0
        self.pending_action = None
        self.client.quick_editing = False
        self.sent = self.writing = None
        self.latest = None

    def get_visible(self):
        return self.position is not None

    def prepare(self):
        if not (self.proc or self._prepare_source or self._closed or self.client.closing):
            self._prepare_source = GLib.idle_add(self._prepare)

    def _prepare(self):
        self._prepare_source = 0
        if not (self.proc or self._closed or self.client.closing):
            self._start()
        return GLib.SOURCE_REMOVE

    def _cancel_prepare(self):
        if self._prepare_source:
            GLib.source_remove(self._prepare_source)
            self._prepare_source = 0

    def toggle(self, x=0, y=0):
        if self.get_visible():
            self.set_visible(False)
            return
        if self._closed or self.client.closing or time.monotonic() - self.last_close < 0.18:
            return
        self.position = int(x), int(y)
        if not self._stopping:
            self._show()

    def _show(self):
        self._cancel_prepare()
        if self.proc is None:
            self._start()
        if self.proc is None:
            self._fallback()
        else:
            self.refresh()

    def _start(self):
        flags = Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE
        launcher = Gio.SubprocessLauncher.new(flags)
        if os.environ.get("WAYLAND_DISPLAY") or os.environ.get("XDG_SESSION_TYPE") == "wayland":
            platform = "wayland;xcb" if os.environ.get("DISPLAY") else "wayland"
            launcher.setenv("QT_QPA_PLATFORM", platform, True)
        elif os.environ.get("DISPLAY"):
            launcher.setenv("QT_QPA_PLATFORM", "xcb", True)
        try:
            self.proc = launcher.spawnv([self.executable, "--standby"])
        except GLib.Error:
            return
        self.proc.wait_async(None, self._exited)
        stream = Gio.DataInputStream.new(self.proc.get_stdout_pipe())
        stream.read_line_async(GLib.PRIORITY_DEFAULT, None, self._read, self.proc)

    def _fallback(self):
        position, self.position = self.position, None
        if not self.client.closing:
            self.client.quick = QuickPanel(self.client)
            self.client.quick.toggle(*position)

    def _exited(self, proc, result):
        proc.wait_finish(result)
        if self.proc is not proc:
            return
        self.proc = None
        stopping, self._stopping = self._stopping, False
        if self._closed or self.client.closing:
            return
        if stopping:
            if self.get_visible():
                self._show()
            else:
                self.prepare()
        elif self.get_visible():
            self.last_close = time.monotonic()
            self._clear()
            if proc.get_successful():
                self.position = None
                self.prepare()
            else:
                self._fallback()

    def set_visible(self, visible):
        if visible or not self.get_visible():
            return
        self.position = None
        self._clear()
        if self.proc is not None and not self._stopping:
            self._stopping = True
            stream = self.proc.get_stdin_pipe()
            if not stream.is_closed() and not stream.has_pending():
                stream.close_async(GLib.PRIORITY_DEFAULT, None, None)

    def shutdown(self):
        self._closed = True
        self._cancel_prepare()
        proc, self.proc = self.proc, None
        self.position = None
        self._clear()
        if proc is not None:
            proc.force_exit()

    def _read(self, stream, result, proc):
        if proc is not self.proc or self._stopping or self.client.closing:
            return
        try:
            line, _ = stream.read_line_finish_utf8(result)
            if line is None:
                return
            data = json.loads(line)
            if isinstance(data, dict):
                self.command(data.get("op"), data.get("value", ""))
        except GLib.Error:
            return
        except (ValueError, TypeError, KeyError) as exc:
            self.toast(str(exc))
        if self.proc is proc and not self._stopping:
            stream.read_line_async(GLib.PRIORITY_DEFAULT, None, self._read, proc)

    def _review(self, name, text, title, callback):
        self.review = name + "\n\n" + text
        self.pending_action = callback
        self.client.quick_editing = True

    def command(self, op, value):
        c = self.client
        if c.closing or not self.get_visible() or not self.proc or not isinstance(value, str):
            return
        if op in ("prepared", "ready"):
            return
        if op in ("close", "settings"):
            self.set_visible(False)
            if op == "settings":
                c.open("profiles")
        elif op == "edit":
            c.quick_editing = bool(self.pending_action or value == "1")
        elif op == "cancel":
            self.review = ""
            self.pending_action = None
            c.quick_editing = False
        elif op == "confirm" and self.pending_action and not c.quick_block():
            callback, self.pending_action = self.pending_action, None
            self.review = ""
            c.quick_editing = False
            callback()
        elif op == "revert" and c.pending:
            c.finish(False)
        elif op == "keep" and c.pending and not c.temporary_fans:
            c.finish(True)
        elif not self.pending_action and not c.quick_block():
            if op == "profile" and not c.pending and value in c.saved:
                c.submit(c.saved[value], value, confirm=self._review)
            elif op == "fans":
                raw = json.loads(value)
                if not isinstance(raw, dict) or set(raw) - {"cpu", "gpu", "seconds"}:
                    raise ValueError(tr("风扇设置无效", "Invalid fan settings"))
                duration = raw.pop("seconds", None)
                if type(duration) is not int or duration not in DURATIONS:
                    raise ValueError(tr("调节时长无效", "Invalid duration"))
                if not raw or any(type(n) is not int or not 0 <= n <= 255 for n in raw.values()):
                    raise ValueError(tr("风扇增量无效", "Invalid fan boost"))
                c.adjust_fans({"dell_fan_" + k: v for k, v in raw.items()}, duration)
                c.quick_editing = False
        self.refresh()

    def toast(self, text):
        self.message = str(text)
        self.until = time.monotonic() + 3
        self.refresh()

    def state(self):
        c = self.client
        now = time.monotonic()
        selected = c.selected_profile
        unlimited = c.temporary_fans and c.fan_duration == 0
        state = dict(
            language=language(),
            profileLabels={name: profile_name(name, c.saved) for name in DEFAULTS},
            summary=power_summary(c),
            title=c.selection_title(selected),
            selected=selected,
            profiles=[name for name in DEFAULTS if name in c.saved],
            customProfiles=[name for name in c.saved if name not in DEFAULTS],
            blocked=c.quick_block(),
            temporary=c.temporary_fans,
            pending=c.pending,
            seconds=max(0, math.ceil(c.deadline - now)) if c.pending and not unlimited else 0,
            unlimited=unlimited,
            fanDuration=c.fan_duration if c.temporary_fans else 0,
            recovery=c.recovery_only,
            working=c.working,
            review=self.review,
            message=self.message if now < self.until else "",
        )
        for role in ("cpu", "gpu"):
            field = "dell_fan_" + role
            state[role] = -1 if field in c.settings.get("locked", ()) else c.settings.get(field, -1)
            rpm = next(
                (
                    fan["rpm"]
                    for fan in c.hardware.get("fans", ())
                    if role in fan.get("name", "").lower() and fan.get("rpm") is not None
                ),
                c.settings.get(field + "_rpm"),
            )
            temp = (c.last or {}).get(role + "_temp")
            state[role + "Text"] = f"{fmt(temp)} °C  ·  {fmt(rpm)} RPM"
        return state

    def refresh(self):
        if not self.get_visible() or not self.proc or self._stopping or self.client.closing:
            return
        self.latest = self.state()
        self._write()

    def _write(self):
        if self.writing is not None or self.sent == self.latest:
            return
        message = {"show": self.position, "state": self.latest} if self.sent is None else self.latest
        self.sent = self.latest
        self.writing = (json.dumps(message, ensure_ascii=False) + "\n").encode()
        self.proc.get_stdin_pipe().write_all_async(
            self.writing, GLib.PRIORITY_DEFAULT, None, self._written, self.proc
        )

    def _written(self, stream, result, proc):
        try:
            stream.write_all_finish(result)
        except GLib.Error:
            if proc is self.proc and not self._stopping:
                proc.force_exit()
                return
        if proc is not self.proc or self._stopping:
            if not stream.is_closed() and not stream.has_pending():
                stream.close_async(GLib.PRIORITY_DEFAULT, None, None)
            return
        self.writing = None
        if self.get_visible():
            self._write()
