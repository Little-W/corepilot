"""Measure the native window from its first paint in a private GTK session."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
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


@unittest.skipUnless((ASSETS / "libcorepilot_monitor.so").is_file(), "需要已构建的监测组件")
@unittest.skipUnless(shutil.which("xvfb-run") and shutil.which("dbus-run-session"), "需要隔离图形环境")
class StartupTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.settings = root / "config/corepilot/settings.json"
        self.env = os.environ.copy()
        for key in ("DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
            self.env.pop(key, None)
        for name in ("cache", "config", "data", "runtime", "state"):
            folder = root / name
            folder.mkdir(mode=0o700)
            self.env[f"XDG_{name.upper()}_{'DIR' if name == 'runtime' else 'HOME'}"] = str(folder)
        self.env.update(
            DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={root / 'system-bus'}",
            GDK_BACKEND="x11",
            GSETTINGS_BACKEND="memory",
            GSK_RENDERER="cairo",
            GTK_A11Y="none",
        )

    def run_client(self, scenario):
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
                scenario,
            ],
            env=self.env,
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=25,
        )
        self.assertEqual(run.returncode, 0, (run.stdout + run.stderr)[-4000:])
        return run.stdout

    def test_sidebar_width_stays_stable_while_monitor_loads(self):
        trace = next(
            line.removeprefix("sidebar: ")
            for line in self.run_client("measure").splitlines()
            if line.startswith("sidebar: ")
        )
        frames = json.loads(trace)
        self.assertGreaterEqual(frames[-1][0], 3_000, frames)
        self.assertGreater(frames[0][1], 0, frames)
        self.assertEqual({tuple(frame[1:]) for frame in frames}, {tuple(frames[0][1:])}, frames)

    def test_sidebar_reserves_the_expanded_resource_width(self):
        trace = next(
            line.removeprefix("sidebar: ")
            for line in self.run_client("expand").splitlines()
            if line.startswith("sidebar: ")
        )
        frames = json.loads(trace)
        self.assertGreaterEqual(frames[-1][0], 3_000, frames)
        self.assertEqual({frame[1] for frame in frames}, {frames[0][1]}, frames)

    def test_about_button_and_list_scrollbars(self):
        self.run_client("navigation")

    def seed_pinned_sidebar(self):
        self.settings.parent.mkdir()
        self.settings.write_text(json.dumps({"sidebar_pinned": True}))

    def test_pinned_sidebar_docks_on_narrow_startup(self):
        self.seed_pinned_sidebar()
        self.run_client("pinned")

    def test_sidebar_pin_survives_page_changes_compact_view_and_restart(self):
        self.seed_pinned_sidebar()
        self.run_client("toggle")
        self.assertIs(json.loads(self.settings.read_text())["sidebar_pinned"], False)
        self.run_client("unpinned")


def record_startup(expand=False):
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
                    if expand:
                        GLib.timeout_add(
                            1_450, lambda: (desktop.client.shell.go("performance-page"), False)[1]
                        )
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


def exercise_navigation():
    sys.path.insert(0, str(ROOT))
    from gi.repository import Adw, GLib, Gtk

    import app
    from gtk_host import children

    bridge = Mock(ready=False, send=Mock(return_value=True))
    desktop = app.setup(
        app.gtk_host.application(),
        factory=lambda a, w, cmd: app.Window(a, w, cmd, transport=lambda *_: bridge),
    )
    completed = False

    def walk(widget):
        yield widget
        for child in children(widget):
            yield from walk(child)

    def exercise():
        nonlocal completed
        try:
            client = desktop.client
            button = client.shell.parts["system_about"]
            assert button.get_action_name() == "app.about-corepilot"
            assert button.is_sensitive()
            assert button.get_tooltip_text() in ("关于 CorePilot", "About CorePilot")
            button.emit("clicked")
            dialog = client.win.get_visible_dialog()
            assert isinstance(dialog, Adw.AboutDialog)
            assert dialog.get_license_type() == Gtk.License.GPL_3_0_ONLY
            dialog.force_close()
            for name in ("apps-page", "services-page"):
                page = client.shell.stack.get_child_by_name(name)
                tables = [widget for widget in walk(page) if isinstance(widget, Gtk.ColumnView)]
                assert tables, name
                for table in tables:
                    area = table.get_ancestor(Gtk.ScrolledWindow)
                    assert area is not None and not area.get_overlay_scrolling(), name
            completed = True
        except Exception:
            traceback.print_exc()
        finally:
            desktop.quit()
        return GLib.SOURCE_REMOVE

    desktop.connect("window-added", lambda *_: GLib.timeout_add(800, exercise))
    GLib.timeout_add_seconds(12, lambda: (desktop.quit(), GLib.SOURCE_REMOVE)[1])
    result = desktop.run(["corepilot"])
    return result or int(desktop.failure or not completed)


def exercise_sidebar_pin(scenario):
    sys.path.insert(0, str(ROOT))
    from gi.repository import GLib

    import app

    checks = unittest.TestCase()
    bridge = Mock(ready=True, send=Mock(return_value=True))

    def create(a, window, command):
        window.set_default_size(880, 820)
        client = app.Window(a, window, command, transport=lambda *_: bridge)
        GLib.idle_add(exercise)
        return client

    desktop = app.setup(app.gtk_host.application(), factory=create)
    completed = False

    def process_layout(milliseconds):
        loop = GLib.MainLoop()
        GLib.timeout_add(milliseconds, loop.quit)
        loop.run()

    def exercise():
        nonlocal completed
        try:
            client = desktop.client
            shell = client.shell
            split = shell.split
            sidebar, content = split.get_sidebar(), split.get_content()

            def wait_for_layout(check, *args):
                clock = client.win.get_frame_clock()
                previous_frame = clock.get_frame_counter()
                client.win.queue_draw()
                deadline = time.monotonic() + 3
                while True:
                    process_layout(16)
                    try:
                        checks.assertGreater(clock.get_frame_counter(), previous_frame)
                        check(*args)
                        return
                    except AssertionError:
                        if time.monotonic() >= deadline:
                            raise

            def check_narrow_window():
                checks.assertLessEqual(abs(client.win.get_width() - 880), 20)
                checks.assertIsNotNone(client.win.get_current_breakpoint())

            def check_preference(expected):
                checks.assertIs(shell.pin.get_active(), expected)
                checks.assertIs(client.prefs.sidebar_pinned.get_active(), expected)
                checks.assertIs(client.config["sidebar_pinned"], expected)
                checks.assertIs(json.loads(client.filename.read_text())["sidebar_pinned"], expected)

            def check_docked(page):
                checks.assertEqual(shell.current, page)
                checks.assertFalse(split.get_collapsed(), f"{page} at {client.win.get_width()} px")
                checks.assertTrue(split.get_show_sidebar())
                checks.assertTrue(sidebar.get_mapped())
                side_ok, side = sidebar.compute_bounds(split)
                main_ok, main = content.compute_bounds(split)
                checks.assertTrue(side_ok and main_ok)
                checks.assertGreater(side.get_width(), 0)
                checks.assertGreaterEqual(main.get_x(), side.get_x() + side.get_width() - 1)
                checks.assertAlmostEqual(main.get_x() + main.get_width(), split.get_width(), delta=1)

            def check_overlay_open():
                checks.assertTrue(split.get_collapsed())
                checks.assertTrue(split.get_show_sidebar())
                checks.assertTrue(sidebar.get_mapped())
                side_ok, side = sidebar.compute_bounds(split)
                checks.assertTrue(side_ok)
                checks.assertGreater(side.get_width(), 0)
                checks.assertAlmostEqual(side.get_x(), 0, delta=1)

            def check_collapsed():
                checks.assertTrue(split.get_collapsed())
                checks.assertFalse(split.get_show_sidebar())
                if sidebar.get_mapped():
                    side_ok, side = sidebar.compute_bounds(split)
                    checks.assertTrue(side_ok)
                    checks.assertLessEqual(side.get_x() + side.get_width(), 1)
                checks.assertAlmostEqual(content.get_width(), split.get_width(), delta=1)

            client.receive({"op": "take_power", "power_owner": {"active": True}})
            client.receive({"op": "read", "settings": {"dell_fan_cpu": 0, "dell_fan_gpu": 0}})
            wait_for_layout(check_narrow_window)
            check_preference(scenario != "unpinned")
            if scenario == "pinned":
                wait_for_layout(check_docked, "dashboard")
                rows = shell.parts["sidebar"]
                deadline = time.monotonic() + 3
                while rows.get_row_at_index(0) is None and time.monotonic() < deadline:
                    process_layout(50)
                    check_docked("dashboard")
                checks.assertIsNotNone(rows.get_row_at_index(0), "Monitor did not populate the sidebar")
                process_layout(300)
                check_docked("dashboard")
                check_preference(True)
                client.open("preferences")
                wait_for_layout(check_docked, "preferences")
            else:
                if scenario == "toggle":
                    shell.pin.set_active(False)
                    wait_for_layout(check_collapsed)
                    check_preference(False)
                    client.open("preferences")
                    client.prefs.sidebar_pinned.set_active(True)
                    wait_for_layout(check_docked, "preferences")
                    check_preference(True)
                    for page in ("frequency", app.RESOURCES, "dashboard"):
                        client.open(page)
                        wait_for_layout(check_docked, page)

                    client.compact()
                    wait_for_layout(check_collapsed)
                    checks.assertTrue(client.win.props.summary_mode)
                    check_preference(True)
                    client.open("preferences")
                    wait_for_layout(check_docked, "preferences")
                    checks.assertFalse(client.win.props.summary_mode)
                    shell.pin.set_active(False)
                wait_for_layout(check_collapsed)
                check_preference(False)
                shell.parts["toggle_sidebar_button"].set_active(True)
                wait_for_layout(check_overlay_open)
                client.open("frequency")
                wait_for_layout(check_collapsed)
            completed = True
        except Exception:
            traceback.print_exc()
        finally:
            desktop.quit()
        return GLib.SOURCE_REMOVE

    GLib.timeout_add_seconds(12, lambda: (desktop.quit(), GLib.SOURCE_REMOVE)[1])
    result = desktop.run(["corepilot"])
    return result or int(desktop.failure or not completed)


if __name__ == "__main__":
    if "--child" in sys.argv:
        options = sys.argv[sys.argv.index("--child") + 1 :]
        scenario = options[0] if options else "measure"
        if scenario in ("measure", "expand"):
            sys.exit(record_startup(expand=scenario == "expand"))
        if scenario == "navigation":
            sys.exit(exercise_navigation())
        sys.exit(exercise_sidebar_pin(scenario))
    unittest.main()
