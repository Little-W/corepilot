"""Measure the native window from its first paint in a private GTK session."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock

ROOT = Path(__file__).resolve().parents[1]
ASSETS = Path(
    os.environ.get(
        "COREPILOT_MONITOR",
        ROOT / "monitor"
        if (ROOT / "monitor/libcorepilot_monitor.so").is_file()
        else ROOT / "build/gtk/out",
    )
)


class StartupTests(unittest.TestCase):
    @unittest.skipUnless((ASSETS / "libcorepilot_monitor.so").is_file(), "需要已构建的监测组件")
    @unittest.skipUnless(
        shutil.which("xvfb-run") and shutil.which("dbus-run-session"), "需要隔离图形环境"
    )
    def test_sidebar_width_stays_stable_while_monitor_loads(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            env = os.environ.copy()
            for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
                env.pop(key, None)
            for name in ("cache", "config", "data", "runtime", "state"):
                folder = root / name
                folder.mkdir(mode=0o700)
                env[f"XDG_{name.upper()}_{'DIR' if name == 'runtime' else 'HOME'}"] = str(folder)
            env.update(
                DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={root / 'system-bus'}",
                GDK_BACKEND="x11",
                GSETTINGS_BACKEND="memory",
                GSK_RENDERER="cairo",
                GTK_A11Y="none",
            )
            run = subprocess.run(
                [
                    "xvfb-run",
                    "-a",
                    "-s",
                    "-screen 0 1440x1000x24 -extension MIT-SHM -extension GLX",
                    "dbus-run-session",
                    "--",
                    sys.executable,
                    "-B",
                    __file__,
                    "--child",
                ],
                env=env,
                cwd=ROOT,
                capture_output=True,
                text=True,
                timeout=25,
            )
        self.assertEqual(run.returncode, 0, (run.stdout + run.stderr)[-4000:])
        trace = next(
            line.removeprefix("sidebar: ")
            for line in run.stdout.splitlines()
            if line.startswith("sidebar: ")
        )
        frames = json.loads(trace)
        self.assertGreaterEqual(frames[-1][0], 3_000, frames)
        self.assertGreater(frames[0][1], 0, frames)
        self.assertEqual({tuple(frame[1:]) for frame in frames}, {tuple(frames[0][1:])}, frames)


def record_startup():
    sys.path.insert(0, str(ROOT))
    from gi.repository import GLib

    import app

    bridge = Mock(ready=False, send=Mock(return_value=True))
    desktop = app.setup(
        app.gtk_host.application(),
        factory=lambda a, w, cmd: app.Window(a, w, cmd, transport=lambda *_: bridge),
    )
    frames = []
    started = None
    loaded = False

    def added(_, window):
        def mapped(w):
            split = w.get_template_child(w.__gtype__, "split_view")

            def sample(*_):
                nonlocal started
                if not w.get_width():
                    return
                now = time.monotonic()
                if started is None:
                    started = now
                    GLib.timeout_add(350, connected)
                    GLib.timeout_add(850, authorized)
                    GLib.timeout_add(3_100, finish)
                frames.append(
                    [
                        round((now - started) * 1_000),
                        split.get_sidebar().get_width(),
                        split.get_content().get_width(),
                    ]
                )

            def finish():
                nonlocal loaded
                sample()
                loaded = desktop.client.shell.parts["sidebar"].get_row_at_index(0) is not None
                desktop.quit()
                return GLib.SOURCE_REMOVE

            w.get_frame_clock().connect("after-paint", sample)

        window.connect("map", mapped)

    def connected():
        bridge.ready = True
        desktop.client.sync()
        return GLib.SOURCE_REMOVE

    def authorized():
        desktop.client.receive({"op": "take_power", "power_owner": {"active": True}})
        desktop.client.receive({"op": "read", "settings": {"dell_fan_cpu": 0, "dell_fan_gpu": 0}})
        return GLib.SOURCE_REMOVE

    desktop.connect("window-added", added)
    GLib.timeout_add(12_000, lambda: (desktop.quit(), GLib.SOURCE_REMOVE)[1])
    result = desktop.run(["corepilot"])
    print("sidebar:", json.dumps(frames))
    return result or int(desktop.failure or not loaded)


if __name__ == "__main__":
    if "--child" in sys.argv:
        sys.exit(record_startup())
    unittest.main()
