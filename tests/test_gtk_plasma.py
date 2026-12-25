"""Exercise the native popup's protocol without accessing hardware."""

import json
import os
import re
import select
import shlex
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from gi.repository import Gio, GLib

from gtk_plasma import PlasmaPanel
from gtk_session import DEFAULTS, Session


class PanelTests(unittest.TestCase):
    def setUp(self):
        c = self.client = Mock()
        c.pending = c.closing = c.working = c.temporary_fans = c.recovery_only = False
        c.last = {"cpu_temp": 60, "ac": True}
        c.hardware = {"fans": [{"name": "CPU Fan", "rpm": 2350}]}
        c.fan_duration = 0
        c.quick_block.return_value = ""
        c.settings = {"dell_fan_cpu": 15, "dell_fan_gpu": 3, "locked": ["dell_fan_gpu"]}
        c.saved = {"均衡": {"turbo": True}, "安静": {"turbo": False}}
        c.selected_profile = "均衡"
        c.selection_title.return_value = "均衡"
        self.panel = PlasmaPanel(c, "mock")
        self.panel.proc = Mock()
        self.panel.position = (0, 0)
        self.panel.refresh = Mock()

    def test_platform_selection_only_changes_the_popup_environment(self):
        for session, expected in (
            ({"WAYLAND_DISPLAY": "wayland-test"}, "wayland"),
            ({"WAYLAND_DISPLAY": "wayland-test", "DISPLAY": ":90"}, "wayland;xcb"),
            ({"XDG_SESSION_TYPE": "wayland", "DISPLAY": ":90"}, "wayland;xcb"),
            ({"XDG_SESSION_TYPE": "x11", "DISPLAY": ":90"}, "xcb"),
            ({}, None),
        ):
            environment = {"QT_QPA_PLATFORM": "minimal", **session}
            with (
                self.subTest(session=session),
                patch.dict(os.environ, environment, clear=True),
                patch.object(Gio.SubprocessLauncher, "new") as new_launcher,
                patch.object(Gio.DataInputStream, "new"),
            ):
                self.panel.proc = None
                self.panel.position = None
                self.panel.toggle(18, 42)
                launcher = new_launcher.return_value
                launcher.spawnv.assert_called_once_with(["mock", "--standby"])
                if expected is None:
                    launcher.setenv.assert_not_called()
                else:
                    launcher.setenv.assert_called_once_with("QT_QPA_PLATFORM", expected, True)
                self.assertEqual(dict(os.environ), environment)

    def test_native_launch_errors_open_the_gtk_panel_at_the_same_position(self):
        with (
            patch.object(Gio.SubprocessLauncher, "new") as new_launcher,
            patch("gtk_plasma.QuickPanel") as quick,
        ):
            launcher = new_launcher.return_value
            launcher.spawnv.side_effect = GLib.Error("cannot start")
            self.panel.proc = None
            self.panel.position = None
            self.panel.toggle(18, 42)
            quick.return_value.toggle.assert_called_once_with(18, 42)
            self.assertIs(self.client.quick, quick.return_value)
            self.assertFalse(self.panel.get_visible())

    def test_native_process_failure_opens_the_gtk_panel(self):
        panel = self.panel
        panel.position = (18, 42)
        proc = panel.proc
        proc.get_successful.return_value = False
        with patch("gtk_plasma.QuickPanel") as quick:
            panel._exited(proc, None)
            quick.return_value.toggle.assert_called_once_with(18, 42)
        self.assertFalse(panel.get_visible())

    def test_prepare_is_hidden_and_a_failed_idle_process_does_not_restart(self):
        panel = self.panel
        proc, panel.proc = panel.proc, None
        panel.position = None
        proc.get_successful.return_value = False
        with patch.object(GLib, "idle_add", return_value=12) as idle, patch.object(panel, "_start"):
            panel.prepare()
            panel.prepare()
            idle.assert_called_once_with(panel._prepare)
            panel._prepare()
            panel._start.assert_called_once()
            panel.proc = proc
            self.assertFalse(panel.get_visible())
            panel._exited(proc, None)
            idle.assert_called_once()
        panel.refresh.assert_not_called()
        self.assertIsNone(panel.proc)

    def test_first_frame_has_position_and_subsequent_frames_update_state(self):
        panel = self.panel
        panel.position = None
        del panel.refresh
        proc = panel.proc
        stream = proc.get_stdin_pipe()
        panel.toggle(18, 42)
        request = json.loads(stream.write_all_async.call_args.args[0])
        self.assertEqual(request, {"show": [18, 42], "state": panel.state()})
        panel.message = "更新"
        panel.until = time.monotonic() + 1
        panel.refresh()
        stream.write_all_async.assert_called_once()
        panel._written(stream, None, proc)
        self.assertEqual(json.loads(stream.write_all_async.call_args.args[0]), panel.state())

    def test_close_reaps_before_showing_again_and_shutdown_cancels_preparation(self):
        panel = self.panel
        proc = panel.proc
        stream = proc.get_stdin_pipe()
        stream.is_closed.return_value = False
        stream.has_pending.return_value = True
        with patch.object(panel, "_show") as show, patch.object(GLib, "idle_add", return_value=12):
            panel.set_visible(False)
            panel.toggle(25, 50)
            show.assert_not_called()
            stream.close_async.assert_not_called()
            stream.has_pending.return_value = False
            panel._written(stream, None, proc)
            stream.close_async.assert_called_once()
            panel._exited(proc, None)
            show.assert_called_once()
            self.assertEqual(panel.position, (25, 50))
            panel.set_visible(False)
            panel.prepare()
            with patch.object(GLib, "source_remove") as remove:
                panel.shutdown()
                remove.assert_called_once_with(12)
        self.assertFalse(panel.get_visible())

    def localized_state(self, language):
        c = self.client
        c.saved = {**DEFAULTS, "工作室": {}, "Performance": {}}
        c.selected_profile = "日常均衡"
        c.selection_title.side_effect = lambda name: Session.selection_title(c, name)
        c.last["battery"] = 78
        with patch("i18n._language", language):
            return self.panel.state()

    def test_profile_labels_and_commands(self):
        zh = self.localized_state("zh")
        en = self.localized_state("en")
        for state, language in ((zh, "zh"), (en, "en")):
            self.assertEqual(state["language"], language)
            self.assertEqual(state["profiles"], list(DEFAULTS))
            self.assertEqual(state["customProfiles"], ["工作室", "Performance"])
            self.assertEqual(state["selected"], "日常均衡")
            self.assertEqual(state["title"], state["profileLabels"]["日常均衡"])
        self.assertEqual(zh["profileLabels"], {name: name for name in DEFAULTS})
        self.assertEqual(
            en["profileLabels"],
            {
                "性能优先": "Performance (built-in)",
                "日常均衡": "Balanced",
                "安静节能": "Quiet",
                "电池续航": "Battery saver",
            },
        )
        self.assertIn("电量 78%", zh["summary"])
        self.assertIn("Battery 78%", en["summary"])
        for name in ("性能优先", "Performance", "工作室"):
            self.panel.command("profile", name)
            self.client.submit.assert_called_with(
                self.client.saved[name], name, confirm=self.panel._review
            )

    @unittest.skipUnless(shutil.which("qmltestrunner6"), "需要 Qt 6 Quick Test")
    def test_qml_languages(self):
        zh = self.localized_state("zh")
        legacy = {k: v for k, v in zh.items() if k not in ("language", "profileLabels")}
        states = [legacy, self.localized_state("en"), zh]
        with tempfile.TemporaryDirectory() as work:
            shutil.copy2(Path(__file__).resolve().parents[1] / "plasma/PowerPanel.qml", work)
            test = Path(work) / "tst_languages.qml"
            test.write_text(QML_TEST.replace("STATES", json.dumps(states)), encoding="utf-8")
            result = subprocess.run(
                ["qmltestrunner6", "-input", test],
                cwd=work,
                env=panel_environment(work),
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=20,
            )
            self.assertEqual(result.returncode, 0, result.stdout)

    def test_display_and_read_only(self):
        panel, c = self.panel, self.client
        state = panel.state()
        self.assertEqual((state["title"], state["cpu"], state["gpu"]), ("均衡", 15, -1))
        self.assertIn("2350 RPM", state["cpuText"])
        c.quick_block.return_value = "仅监测"
        panel.command("profile", "安静")
        panel.command("fans", '{"cpu":5,"seconds":300}')
        c.submit.assert_not_called()
        c.adjust_fans.assert_not_called()

    def test_profile_review_confirm_and_revert(self):
        panel, c = self.panel, self.client
        send = Mock()
        c.submit.side_effect = lambda data, name, confirm: confirm(name, "差异", "应用", send)
        panel.command("profile", "安静")
        self.assertIn("安静", panel.state()["review"])
        self.assertTrue(c.quick_editing)
        panel.command("cancel", "")
        panel.command("confirm", "")
        send.assert_not_called()
        panel.command("profile", "安静")
        panel.command("confirm", "")
        panel.command("confirm", "")
        send.assert_called_once()
        self.assertFalse(c.quick_editing)
        c.pending = True
        panel.command("keep", "")
        c.finish.assert_called_once_with(True)
        c.temporary_fans = True
        panel.command("keep", "")
        c.finish.assert_called_once()
        panel.command("revert", "")
        c.finish.assert_called_with(False)

    def test_only_changed_fans_and_authorized_durations(self):
        panel, c = self.panel, self.client
        panel.command("edit", "1")
        self.assertTrue(c.quick_editing)
        for data in (
            {"cpu": True},
            {"cpu": 256},
            {"cpu": -1},
            {"x": 4},
            {"cpu": 4, "seconds": 25},
            {"cpu": 4, "seconds": False},
            {"cpu": 4, "seconds": 0.0},
            {},
        ):
            with self.assertRaises(ValueError):
                panel.command("fans", json.dumps({"seconds": 900} | data))
        c.adjust_fans.assert_not_called()
        panel.command("fans", '{"cpu":8,"seconds":900}')
        c.adjust_fans.assert_called_once_with({"dell_fan_cpu": 8}, 900)
        self.assertFalse(c.quick_editing)

    def test_close_discards_preview_and_delayed_commands(self):
        panel, c = self.panel, self.client
        send = Mock()
        panel._review("安静", "关闭睿频", "应用", send)
        panel.command("close", "")
        panel.command("confirm", "")
        panel.command("profile", "安静")
        self.assertFalse(c.quick_editing)
        self.assertFalse(panel.get_visible())
        send.assert_not_called()
        c.submit.assert_not_called()

    def test_custom_profile_choices_follow_saved_names(self):
        c, panel = self.client, self.panel
        c.saved = {"工作室": {"pl1": 46}, "安静节能": {}, "日常均衡": {}, "渲染": {"pl1": 60}}
        c.selected_profile = "工作室"
        state = panel.state()
        self.assertEqual(state["profiles"], ["日常均衡", "安静节能"])
        self.assertEqual(state["customProfiles"], ["工作室", "渲染"])
        self.assertEqual(state["selected"], "工作室")
        del c.saved["工作室"]
        panel.command("profile", "工作室")
        c.submit.assert_not_called()
        panel.command("profile", "渲染")
        c.submit.assert_called_once_with({"pl1": 60}, "渲染", confirm=panel._review)
        del c.saved["渲染"]
        self.assertEqual(panel.state()["customProfiles"], [])

    def test_unlimited_fans_and_switch_to_timer(self):
        c, panel = self.client, self.panel
        self.assertFalse(panel.state()["unlimited"])
        panel.command("fans", '{"cpu":50,"seconds":0}')
        c.adjust_fans.assert_called_once_with({"dell_fan_cpu": 50}, 0)
        c.pending = c.temporary_fans = True
        c.deadline = 0
        state = panel.state()
        self.assertTrue(state["unlimited"])
        self.assertEqual((state["seconds"], state["fanDuration"]), (0, 0))
        panel.command("fans", '{"cpu":50,"seconds":300}')
        c.adjust_fans.assert_called_with({"dell_fan_cpu": 50}, 300)
        c.fan_duration = 300
        self.assertFalse(panel.state()["unlimited"])
        self.assertEqual(panel.state()["fanDuration"], 300)

    @unittest.skipUnless(shutil.which("c++") and shutil.which("pkg-config"), "需要 Qt 编译环境")
    def test_tray_position(self):
        if subprocess.run(["pkg-config", "--exists", "Qt6Core"]).returncode:
            self.skipTest("需要 Qt 6 Core 开发文件")
        root = Path(__file__).resolve().parents[1]
        flags = subprocess.check_output(["pkg-config", "--cflags", "--libs", "Qt6Core"], text=True)
        with tempfile.TemporaryDirectory() as work:
            program = Path(work) / "placement"
            subprocess.run(
                [
                    "c++",
                    "-std=c++17",
                    "-fPIC",
                    "-I",
                    root / "plasma",
                    root / "tests/plasma_placement.cpp",
                    "-o",
                    program,
                    *shlex.split(flags),
                ],
                check=True,
            )
            subprocess.run([program], check=True, cwd=work)

    def test_native_popup(self):
        root = Path(__file__).resolve().parents[1]
        executable = Path(os.getenv("COREPILOT_TEST_PLASMA", root / "build/plasma/corepilot-plasma"))
        if not executable.is_file():
            self.skipTest("先构建 Plasma 面板")
        with tempfile.TemporaryDirectory() as work:
            executable = shutil.copy2(executable, work)
            for name in ("Main.qml", "PowerPanel.qml"):
                shutil.copy2(root / "plasma" / name, work)
            env = panel_environment(work)
            proc = subprocess.Popen(
                [str(executable), "0", "0"],
                env=env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                proc.stdin.write(json.dumps(self.panel.state()) + "\n")
                proc.stdin.flush()
                self.assertTrue(select.select([proc.stdout], [], [], 12)[0])
                line = proc.stdout.readline()
                out, err = proc.communicate(timeout=7)
                self.assertEqual(proc.returncode, 0, err[-1000:])
                self.assertEqual(json.loads(line)["op"], "ready", out)
                self.assertNotIn("TypeError:", err)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.communicate()

    def test_native_standby_waits_for_a_show_request(self):
        root = Path(__file__).resolve().parents[1]
        executable = Path(os.getenv("COREPILOT_TEST_PLASMA", root / "build/plasma/corepilot-plasma"))
        if not executable.is_file():
            self.skipTest("先构建 Plasma 面板")
        with (
            tempfile.TemporaryDirectory() as work,
            subprocess.Popen(
                [str(executable.resolve()), "--standby"],
                env=panel_environment(work),
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            ) as proc,
        ):
            try:
                self.assertTrue(select.select([proc.stdout], [], [], 12)[0])
                self.assertEqual(json.loads(proc.stdout.readline())["op"], "prepared")
                proc.stdin.write(b"{}\n")
                proc.stdin.flush()
                self.assertFalse(select.select([proc.stdout], [], [], 0.15)[0])
                request = {"show": [60, 10], "state": self.panel.state()}
                proc.stdin.write((json.dumps(request) + "\n").encode())
                proc.stdin.flush()
                self.assertTrue(select.select([proc.stdout], [], [], 8)[0])
                self.assertEqual(json.loads(proc.stdout.readline())["op"], "ready")
                _, err = proc.communicate(timeout=5)
                self.assertEqual(proc.returncode, 0, err)
                self.assertNotIn(b"TypeError:", err)
            finally:
                if proc.poll() is None:
                    proc.kill()

    @unittest.skipUnless(os.getenv("COREPILOT_TEST_KWIN_SLIDE") == "1", "需要隔离的 KWin Wayland 会话")
    def test_kwin_tray_slide(self):
        """Run on a private 1200×850 KWin output with Sliding Popups enabled."""
        executable = Path(os.environ["COREPILOT_TEST_PLASMA"]).resolve()
        env = dict(os.environ, QT_QPA_PLATFORM="wayland", WAYLAND_DEBUG="client")
        state = self.panel.state()

        def active_effects():
            return subprocess.check_output(
                [
                    "gdbus",
                    "call",
                    "--session",
                    "--dest",
                    "org.kde.KWin",
                    "--object-path",
                    "/Effects",
                    "--method",
                    "org.freedesktop.DBus.Properties.Get",
                    "org.kde.kwin.Effects",
                    "activeEffects",
                ],
                text=True,
                timeout=3,
            )

        for x, y, direction in ((760, 20, 1), (760, 830, 3), (20, 420, 0), (1180, 420, 2), (0, 0, 1)):
            with self.subTest(x=x, y=y), tempfile.TemporaryFile(mode="w+t") as trace:
                deadline = time.monotonic() + 3
                while "'slidingpopups'" in active_effects():
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.03)
                with subprocess.Popen(
                    [executable, "--standby"],
                    env=env,
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    stderr=trace,
                    text=True,
                ) as proc:
                    try:
                        self.assertTrue(select.select([proc.stdout], [], [], 8)[0])
                        self.assertEqual(json.loads(proc.stdout.readline())["op"], "prepared")
                        proc.stdin.write(json.dumps({"show": [x, y], "state": state}) + "\n")
                        proc.stdin.flush()
                        self.assertTrue(select.select([proc.stdout], [], [], 8)[0])
                        response = proc.stdout.readline()
                        effects = active_effects()
                        trace.seek(0)
                        requests = trace.read()
                        self.assertTrue(response, requests)
                        self.assertEqual(json.loads(response)["op"], "ready")
                        self.assertIn("'slidingpopups'", effects)
                        self.assertNotIn("'fadingpopups'", effects)
                        directions = re.findall(
                            r"org_kde_kwin_slide[#@]\d+\.set_location\((\d+)\)", requests
                        )
                        self.assertEqual(directions, [str(direction)])
                        self.assertRegex(requests, r"org_kde_kwin_slide[#@]\d+\.set_offset\(-1\)")
                        proc.stdin.close()
                        self.assertEqual(proc.wait(timeout=5), 0)
                    finally:
                        if proc.poll() is None:
                            proc.kill()


def panel_environment(work):
    return dict(
        os.environ,
        QT_QPA_PLATFORM="offscreen",
        DBUS_SESSION_BUS_ADDRESS="unix:path=" + work + "/private-bus",
        DBUS_SYSTEM_BUS_ADDRESS="unix:path=" + work + "/system-bus",
        QT_QPA_PLATFORMTHEME="generic",
        QT_QUICK_BACKEND="software",
        HOME=work,
        XDG_CONFIG_HOME=work,
        XDG_RUNTIME_DIR=work,
        XDG_DATA_HOME=work,
        XDG_STATE_HOME=work,
        XDG_CACHE_HOME=work,
    )


QML_TEST = """
import QtQuick
import QtTest

Item {
    width: 460
    height: 550
    PowerPanel { id: panel; dataState: ({}) }
    SignalSpy { id: commands; target: panel; signalName: "command" }

    TestCase {
        name: "PanelLanguages"
        when: windowShown

        function control(name) {
            const item = findChild(panel, name)
            verify(item && item.visible, name)
            return item
        }

        function click(name, op, value) {
            commands.clear()
            mouseClick(control(name))
            compare(commands.count, 1)
            compare(commands.signalArguments[0][0], op)
            compare(commands.signalArguments[0][1], value)
        }

        function test_language() {
            for (const state of STATES) {
                const en = state.language === "en"
                panel.dataState = state
                compare(control("panelHeading").text, en ? "Power" : "电源管理")
                compare(control("powerSummary").text, state.summary)
                compare(control("profileTitle").text, state.title)
                compare(control("gpuBoost").text, en ? "N/A" : "不可调")
                compare(control("fanDuration").displayText, en ? "No time limit" : "不限时")
                for (const key of state.profiles) {
                    const card = control("profile:" + key)
                    compare(card.text, en ? state.profileLabels[key] : key)
                    compare(card.checked, key === state.selected)
                }
                waitForRendering(panel)
                click("profile:性能优先", "profile", "性能优先")
                panel.dataState = Object.assign({}, state, {selected: "性能优先", title: "性能优先"})
                compare(control("profileTitle").text, en ? "Performance (built-in)" : "性能优先")
                verify(control("profile:性能优先").checked)
                const combo = control("customProfileBox")
                commands.clear()
                combo.activated(1)
                compare(commands.signalArguments[0][0], "profile")
                compare(commands.signalArguments[0][1], "Performance")
                panel.dataState = Object.assign({}, state, {selected: "工作室", title: "工作室"})
                compare(control("customProfileBox").displayText, "工作室")
                compare(control("profileTitle").text, "工作室")
                panel.dataState = Object.assign({}, state, {pending: true, seconds: 65})
                compare(control("pendingStatus").text,
                    en ? "Profile preview · 1:05 left" : "方案试用 · 剩余 1:05")
                panel.dataState = Object.assign({}, state, {
                    pending: true, temporary: true, fanDuration: 300, seconds: 65
                })
                compare(control("fanDuration").displayText, en ? "5 min" : "5 分钟")
                compare(control("pendingStatus").text,
                    en ? "Temporary fan settings · 1:05 left" : "风扇临时调节 · 剩余 1:05")
                panel.dataState = Object.assign({}, state, {review: state.title})
                compare(control("backButton").text, en ? "Back" : "返回")
                click("backButton", "cancel", "")
                panel.dataState = state
                compare(control("backButton").text, en ? "Close" : "关闭")
                click("backButton", "close", "")
            }
        }
    }
}
"""


if __name__ == "__main__":
    unittest.main()
