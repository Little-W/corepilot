"""Exercise real pointer crossings inside a private X server."""

import os
import shutil
import subprocess
import sys
import unittest
from pathlib import Path

import gtk_runtime


def check_crossings():
    import gi

    gi.require_version("Gtk", "4.0")
    from gi.repository import GLib, Gtk

    def wait_for_frame():
        loop = GLib.MainLoop()
        GLib.timeout_add(80, loop.quit)
        loop.run()

    def move(x, y):
        subprocess.run(["xdotool", "mousemove", "--sync", str(x), str(y)], check=True)
        wait_for_frame()

    def hover(widget):
        return bool(widget.get_state_flags() & Gtk.StateFlags.PRELIGHT)

    group = Gtk.Box(homogeneous=True)
    left = Gtk.Button(label="Left")
    right = Gtk.Button(label="Right")
    group.append(left)
    group.append(right)
    window = Gtk.Window(child=group, decorated=False, default_width=300, default_height=100)
    window.present()
    wait_for_frame()
    move(55, 45)
    assert hover(left) and hover(group)
    changes = []
    group.connect("state-flags-changed", lambda widget, old: changes.append(hover(widget)))
    move(245, 45)
    assert not hover(left) and hover(right)
    assert hover(group) and all(changes), changes
    move(450, 300)
    assert not hover(right) and not hover(group)
    window.destroy()


class CrossingTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("xvfb-run") and shutil.which("xdotool"), "需要 Xvfb 和 xdotool")
    def test_crossing_between_children_keeps_parent_hover(self):
        root = Path(__file__).resolve().parents[1]
        library = root / "build/gtk/out/tables"
        if not gtk_runtime.compatible(library):
            self.skipTest("需要当前系统的 CorePilot GTK 库")
        env = dict(
            os.environ,
            GDK_BACKEND="x11",
            GSK_RENDERER="cairo",
            GTK_A11Y="none",
            GSETTINGS_BACKEND="memory",
            LD_LIBRARY_PATH=str(library),
        )
        for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        subprocess.run(
            [
                "xvfb-run",
                "-a",
                "-s",
                "-screen 0 800x600x24",
                sys.executable,
                "-c",
                "from tests.test_gtk_hover import check_crossings; check_crossings()",
            ],
            env=env,
            cwd=root,
            check=True,
            timeout=10,
        )
