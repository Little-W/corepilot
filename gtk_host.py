# ruff: noqa: E402
"""Load the native Mission Center application into the same GTK main context."""

import ctypes
import locale
import os
from pathlib import Path

import gi

from i18n import is_english, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi import _gi
from gi.repository import Adw, GLib

ROOT = Path(__file__).resolve().parent
VERSION = "3.7.0"
APP_ID = "io.corepilot.CorePilot"


def application():
    default = ROOT / "monitor"
    if not (default / "libcorepilot_monitor.so").exists():
        default = ROOT / "build/gtk/out"
    assets = Path(os.getenv("COREPILOT_MONITOR", default)).resolve()
    for file in (
        "libcorepilot_monitor.so",
        "missioncenter-magpie",
        "missioncenter.gresource",
        "hw.db",
        "gschemas.compiled",
    ):
        if not (assets / file).is_file():
            raise RuntimeError(
                (
                    f"The monitor is missing {file}. Run ./monitor/build.sh"
                    if is_english()
                    else f"系统监测组件缺少 {file}，请运行 ./monitor/build.sh"
                )
            )
    os.environ.update(
        MC_RESOURCE_DIR=str(assets),
        COREPILOT_LOCALE=str(assets / "locale"),
        GSETTINGS_SCHEMA_DIR=str(assets),
        MC_MAGPIE_HW_DB=str(assets / "hw.db"),
        PATH=str(assets) + ":" + os.environ.get("PATH", os.defpath),
    )
    os.environ.setdefault("COREPILOT_BIN", str(Path.home() / ".local/bin/corepilot"))
    os.environ["LANGUAGE"] = tr("zh_CN:zh", "en_US:en")
    for loc in (tr("zh_CN.UTF-8", "en_US.UTF-8"), "C.UTF-8", ""):
        try:
            locale.setlocale(locale.LC_MESSAGES, loc)
            break
        except locale.Error:
            pass
    GLib.set_application_name("CorePilot")
    GLib.set_prgname(APP_ID)
    lib = ctypes.CDLL(str(assets / "libcorepilot_monitor.so"))
    lib.corepilot_application.argtypes = []
    lib.corepilot_application.restype = ctypes.c_void_p
    app = _gi.pygobject_new_full(lib.corepilot_application(), True)
    app._monitor = lib
    if not isinstance(app, Adw.Application):
        raise RuntimeError(tr("系统监测组件未能初始化", "Could not start the system monitor"))
    return app


def get_stack(window):
    stack = window.get_template_child(window.__gtype__, "stack")
    if not isinstance(stack, Adw.ViewStack) or stack.get_child_by_name("performance-page") is None:
        raise RuntimeError(
            tr(
                "系统监测组件与当前客户端版本不匹配",
                "The system monitor and client versions do not match",
            )
        )
    return stack


def later(callback, *args):
    def invoke():
        callback(*args)
        return GLib.SOURCE_REMOVE

    return GLib.idle_add(invoke)


def children(widget):
    child = widget.get_first_child()
    while child:
        yield child
        child = child.get_next_sibling()


def widgets(widget):
    from gi.repository import Gtk

    result = {}

    def visit(w):
        if isinstance(w, Gtk.Buildable):
            name = Gtk.Buildable.get_buildable_id(w)
            if name:
                result.setdefault(name, w)
                if name in {"performance_page", "apps_page", "services_page"}:
                    return
        for c in children(w):
            visit(c)

    visit(widget)
    return result
