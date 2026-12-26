"""Exercise the native CorePilot window on a private session bus."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import traceback
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]
ASSETS = Path(os.environ.get("COREPILOT_MONITOR", ROOT / "build/gtk/out"))


class DesktopTests(unittest.TestCase):
    @unittest.skipUnless((ASSETS / "libcorepilot_monitor.so").exists(), "先构建监测组件")
    @unittest.skipUnless(
        os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"), "需要图形显示环境"
    )
    @unittest.skipUnless(shutil.which("dbus-run-session"), "需要独立的会话总线")
    def test_sidebar_and_shared_controls(self):
        with tempfile.TemporaryDirectory() as temp:
            env = os.environ.copy()
            env.update(
                XDG_CONFIG_HOME=temp,
                XDG_CACHE_HOME=temp,
                GTK_A11Y="none",
                GSETTINGS_BACKEND="memory",
                GSK_RENDERER="cairo",
            )
            log = Path(temp) / "client.log"
            with log.open("w") as output:
                run = subprocess.run(
                    ["dbus-run-session", "--", sys.executable, __file__, "--child"],
                    env=env,
                    cwd=ROOT,
                    stdout=output,
                    stderr=output,
                    text=True,
                    timeout=35,
                )
            logs = log.read_text()
            self.assertEqual(run.returncode, 0, logs[-3000:])
            for issue in ("Traceback", "CRITICAL **", "panicked at"):
                self.assertNotIn(issue, logs, logs[-3000:])
            saved = json.loads((Path(temp) / "corepilot/settings.json").read_text())
            self.assertNotIn("unclean", saved)
            self.assertEqual(saved["profiles"]["工作站"]["pl1"], 52)
            self.assertEqual(saved["profiles"]["工作站"]["dell_fan_cpu"], 17)
            self.assertEqual(saved["profiles"]["工作站"]["epp_value"], 115)
            self.assertEqual(saved["profiles"]["我的配置"]["pl1"], 49)


def exercise():
    sys.path.insert(0, str(ROOT))
    from gi.repository import GLib, Gtk

    import app
    from i18n import tr

    failed = True
    client_bus = Mock(ready=True)
    checks = unittest.TestCase()
    dialog = Mock()
    desktop = app.setup(
        app.gtk_host.application(),
        factory=lambda a, w, cmd: app.Window(a, w, transport=lambda *_: client_bus),
    )

    def run():
        nonlocal failed
        try:
            c = desktop.client
            ui = c.shell
            checks.assertEqual(ui.current, "dashboard")
            checks.assertEqual(set(ui.buttons), set(app.TITLES))
            checks.assertEqual(ui.stack.get_pages().get_n_items(), len(ui.buttons))
            checks.assertIsNone(ui.stack.get_child_by_name("tuning"))
            c.receive({"op": "hello"})
            checks.assertEqual(client_bus.send.call_args_list[0].args, ("take_power",))
            c.receive({"op": "take_power", "power_owner": {"active": True, "message": "已接管"}})
            c.receive(
                {
                    "op": "read",
                    "settings": {
                        "epp": "performance",
                        "epp_value": 0,
                        "turbo": True,
                        "pl1": 45,
                        "pl2": 75,
                        "dell_fan_cpu": 0,
                        "dell_fan_gpu": 0,
                        "dell_brightness": 1,
                        "dell_brightness_max": 2,
                        "locked": [],
                    },
                }
            )
            for name, b in ui.buttons.items():
                if b.get_sensitive():
                    c.command("page:" + name)
                    checks.assertEqual(ui.current, name)
                    checks.assertEqual(ui.parts["page_title"].get_title(), app.TITLES[name])
            client_bus.report = {"board": {"modules": [{"slot": "DIMM A", "mt": 2933, "type": "DDR4"}]}}
            c.device_update({})
            c.open_device("memory")
            checks.assertEqual(ui.current, "devices")
            checks.assertIn("2933 MT/s", c.devices.page.text())
            with patch.object(c.gpu, "reload") as tuning:
                c.reload()
                client_bus.refresh_inventory.assert_called_once_with()
                tuning.assert_not_called()
            c.command("page:preferences")
            checks.assertIsNot(c.pages["cooling"], c.pages["dell"])
            checks.assertEqual(ui.mode.get_label(), tr("性能优先", "Performance"))
            ui.mode_button.popup()
            menu = ui.mode_popover.get_child().get_child()
            while not isinstance(menu, app.Gtk.Box):
                menu = menu.get_child()

            def actions(widget):
                if isinstance(widget, app.Gtk.Button):
                    yield widget
                elif isinstance(widget, app.Gtk.Box):
                    for child in widget:
                        yield from actions(child)

            choices = {w.get_tooltip_text(): w for w in actions(menu)}
            checks.assertTrue(choices[tr("性能优先", "Performance")].has_css_class("selected"))
            with patch.object(c, "profile") as choose:
                choices[tr("日常均衡", "Balanced")].emit("clicked")
                choose.assert_called_once_with("日常均衡")
            custom = c.settings | {"pl1": 49}
            c.receive(dict(op="read", settings=custom))
            checks.assertEqual(ui.mode.get_label(), tr("自定义", "Custom"))
            ui.mode_button.popup()
            menu = ui.mode_popover.get_child().get_child()
            while not isinstance(menu, app.Gtk.Box):
                menu = menu.get_child()
            save = next(
                w
                for w in menu
                if isinstance(w, app.Gtk.Button)
                and w.get_tooltip_text()
                == tr("保存当前配置为方案", "Save current settings as a profile")
            )
            save.emit("clicked")
            checks.assertEqual(client_bus.send.call_args.args, ("read",))
            c.receive(dict(op="read", settings=custom))
            naming = c.win.get_visible_dialog()
            naming.get_extra_child().entry.set_text("我的配置")
            naming.emit("response", "save")
            naming.force_close()
            checks.assertEqual(ui.mode.get_label(), "我的配置")
            checks.assertIn(tr("已应用", "Active"), c.modes.profile_rows["我的配置"].get_subtitle())
            c.receive(dict(op="read", settings=custom | {"pl1": 45}))
            checks.assertEqual(ui.mode.get_label(), tr("性能优先", "Performance"))
            c.config["auto_paused"] = True
            c.sync()
            checks.assertEqual(ui.owner.get_label(), tr("自动切换已暂停", "Auto switching paused"))
            c.config["auto_paused"] = False
            c.sync()
            checks.assertIsNotNone(c.power_tray)
            checks.assertNotEqual(c.tray._service, c.power_tray._service)
            checks.assertNotEqual(c.tray._bus.get_unique_name(), c.power_tray._bus.get_unique_name())
            primary = c.tray
            c.win.set_visible(False)
            c.command("quick")
            checks.assertTrue(c.quick.get_visible())
            checks.assertFalse(c.win.get_visible())
            c.quick.scales["dell_fan_cpu"].set_value(21)
            checks.assertEqual(client_bus.send.call_args.args, ("fan_override",))
            checks.assertEqual(client_bus.send.call_args.kwargs["patch"], {"dell_fan_cpu": 21})
            checks.assertEqual(client_bus.send.call_args.kwargs["seconds"], 0)
            original = c.settings
            c.receive(
                dict(
                    op="fan_override",
                    previous={"dell_fan_cpu": 0},
                    seconds=0,
                    unlimited=True,
                    settings=original | {"dell_fan_cpu": 21},
                )
            )
            checks.assertFalse(ui.keep.get_visible())
            checks.assertTrue(c.quick.restore.get_visible())
            checks.assertIn(tr("不限时", "until you restore"), c.status_text())
            c.quick.restore.emit("clicked")
            checks.assertEqual(client_bus.send.call_args.args, ("revert",))
            c.receive(dict(op="revert", restored=True, settings=original))
            previous_panel = c.quick
            c.config["power_tray"] = False
            c.sync()
            checks.assertIsNone(c.power_tray)
            checks.assertFalse(previous_panel.get_visible())
            checks.assertIsNone(c.quick)
            checks.assertIs(c.tray, primary)
            c.config["power_tray"] = True
            c.sync()
            checks.assertIsNotNone(c.power_tray)
            c.present()
            c.config["monitor"] = True
            c.sync()
            checks.assertFalse(c.dell.cooling.get_sensitive())
            checks.assertFalse(c.dell.get_sensitive())
            c.config["monitor"] = False
            c.sync()
            c.open("frequency")
            c.controls.fields["epp_value"].set_value(115)
            c.open("power")
            c.controls.fields["pl1"].set_value(52)
            c.open("cooling")
            c.dell.controls["dell_fan_cpu"].set_value(17)
            c.sync()
            checks.assertTrue(ui.store.get_visible())
            with patch.object(c.modes, "_name_dialog") as capture:
                c.save_draft()
                draft = capture.call_args.kwargs["draft"]
            checks.assertNotIn("epp", draft)
            c.modes._store("工作站", draft)
            with patch.object(ui, "confirm", dialog):
                c.apply()
                dialog.call_args.args[3]()
            checks.assertEqual(client_bus.send.call_args.args, ("apply",))
            changes = client_bus.send.call_args.kwargs["patch"]
            checks.assertEqual(changes["dell_fan_cpu"], 17)
            checks.assertEqual(changes["pl1"], 52)
            settings = c.settings | changes
            c.receive(dict(op="apply", previous={"pl1": 45}, seconds=25, settings=settings))
            c.open("dashboard")
            checks.assertTrue(ui.keep.get_visible())
            checks.assertTrue(ui.bar.get_reveal_child())
            c.receive(dict(op="timeout", restored=True, settings=settings | {"pl1": 45}))
            checks.assertFalse(ui.keep.get_visible())
            checks.assertEqual(c.controls.fields["pl1"].get_value_as_int(), 45)
            c.limit_details()
            checks.assertEqual(ui.current, "inspector")
            c.open("preferences")
            c.prefs.toggle_pause()
            checks.assertTrue(c.prefs.paused)
            c.open("dashboard")
            ui.make_menu(ui.popover)
            c.compact()
            checks.assertTrue(c.win.props.summary_mode)
            c.open("dell")
            checks.assertFalse(c.win.props.summary_mode)
            c.guide()
            checks.assertIsNotNone(c.win.get_visible_dialog())
            c.win.get_visible_dialog().force_close()
            c.about()
            dlg = c.win.get_visible_dialog()
            checks.assertIsNotNone(dlg)
            checks.assertEqual(dlg.get_license_type(), Gtk.License.GPL_3_0_ONLY)
            checks.assertEqual(dlg.get_website(), "https://github.com/Little-W/corepilot")
            checks.assertIn("CorePilot", dlg.get_debug_info())
            c.about()
            checks.assertIs(c.win.get_visible_dialog(), dlg)
            dlg.force_close()
            failed = False
        except Exception:
            traceback.print_exc()
        finally:
            desktop.quit()

    GLib.timeout_add(2600, run)
    desktop.register(None)
    result = desktop.run(["corepilot"])
    if not client_bus.close.called:
        return 2
    return result or int(failed or desktop.failure)


if __name__ == "__main__":
    if "--child" in sys.argv:
        sys.exit(exercise())
    unittest.main()
