"""Select the desktop client's local GTK build before importing PyGObject."""

import hashlib
import os
import sys
from pathlib import Path


def prefer_wayland(gdk):
    """Select the session's native display before GTK opens its first window."""
    if "GDK_BACKEND" not in os.environ and (
        os.environ.get("WAYLAND_DISPLAY") or os.environ.get("WAYLAND_SOCKET")
    ):
        gdk.set_allowed_backends("wayland,x11")


def compatible(directory):
    try:
        digest, system = (directory / "system.sha256").read_text().strip().split("  ", 1)
        if not (directory / "libgtk-4.so.1").is_file():
            return False
        with Path(system).open("rb") as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest() == digest
    except (OSError, ValueError):
        return False


def select():
    root = Path(__file__).resolve().parent
    default = root / "monitor"
    if not (default / "libcorepilot_monitor.so").is_file():
        default = root / "build/gtk/out"
    directory = Path(os.environ.get("COREPILOT_MONITOR", default)).resolve() / "tables"
    search = os.environ.get("LD_LIBRARY_PATH", "")
    prefix = str(directory)
    # The loader reads its search path at exec time. Keep it local to the
    # client so child processes use the desktop's normal libraries.
    if os.environ.pop("COREPILOT_TABLES_ACTIVE", None) == prefix:
        _, _, previous = search.partition(":")
        if previous:
            os.environ["LD_LIBRARY_PATH"] = previous
        else:
            os.environ.pop("LD_LIBRARY_PATH", None)
        return
    if os.environ.get("COREPILOT_SYSTEM_GTK") == "1" or not compatible(directory):
        return
    env = os.environ.copy()
    env["COREPILOT_TABLES_ACTIVE"] = prefix
    env["LD_LIBRARY_PATH"] = prefix + (":" + search if search else "")
    os.execve(sys.executable, sys.orig_argv, env)
