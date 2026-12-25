"""Exercise both trays with a simulated notification host on a private session bus."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import gtk_tray as tray
from gtk_tray import Gio, GLib, V

WATCH = Gio.DBusNodeInfo.new_for_xml(f"""
<node>
  <interface name="{tray.WATCHER}">
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <method name="RegisterStatusNotifierItem"><arg type="s"/></method>
    <signal name="StatusNotifierHostRegistered"/>
    <signal name="StatusNotifierHostUnregistered"/>
  </interface>
</node>
""")


def until(predicate):
    end = GLib.get_monotonic_time() + 3000000
    context = GLib.MainContext.default()
    while not predicate():
        if GLib.get_monotonic_time() > end:
            raise TimeoutError("未收到预期的 D-Bus 响应")
        if not context.iteration(False):
            GLib.usleep(1000)


class TrayTest(unittest.TestCase):
    def test_private_session(self):
        with tempfile.TemporaryDirectory() as home:
            env = dict(
                os.environ,
                HOME=home,
                XDG_CONFIG_HOME=home,
                XDG_DATA_HOME=home,
                XDG_CACHE_HOME=home,
                XDG_RUNTIME_DIR=home,
                GSETTINGS_BACKEND="memory",
                DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={home}/no-system-bus",
            )
            env.pop("DISPLAY", None)
            env.pop("WAYLAND_DISPLAY", None)
            result = subprocess.run(
                [
                    "dbus-run-session",
                    "--",
                    sys.executable,
                    "-B",
                    "-m",
                    "tests.test_gtk_tray",
                    "--private",
                ],
                cwd=Path(__file__).resolve().parents[1],
                env=env,
                timeout=25,
                text=True,
                capture_output=True,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("OK", result.stderr)


if __name__ == "__main__" and sys.argv[1:] == ["--private"]:

    class Session(unittest.TestCase):
        def setUp(self):
            self.client = Gio.DBusConnection.new_for_address_sync(
                os.environ["DBUS_SESSION_BUS_ADDRESS"],
                Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
                | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
                None,
                None,
            )
            self.addCleanup(self.client.close_sync, None)
            self.services = []
            self.host = True
            self.events = []
            self.signals = []
            obj = self.client.register_object(
                tray.WATCHER_PATH,
                WATCH.interfaces[0],
                self.register,
                lambda *_: V("b", self.host),
                None,
            )
            self.addCleanup(self.client.unregister_object, obj)
            self.app = Gio.Application(
                application_id="io.corepilot.TestTray." + self._testMethodName,
                flags=Gio.ApplicationFlags.NON_UNIQUE,
            )
            self.app.register(None)
            self.tray = tray.Tray(self.app, lambda: self.events.append("activate"))
            self.addCleanup(self.tray.close)
            self.power = tray.Tray(self.app, lambda x, y: self.events.append((x, y)), power=True)
            self.addCleanup(self.power.close)
            self.assertFalse(self.tray.available)
            self.assertFalse(self.power.available)
            self.start()
            until(lambda: self.tray.available and self.power.available)
            self.sender = self.app.get_dbus_connection().get_unique_name()
            self.assertEqual(len(self.services), 2)
            services = dict(self.services)
            self.service = services.pop(self.sender)
            ((self.power_sender, self.power_service),) = services.items()
            sub = self.client.signal_subscribe(
                None,
                None,
                None,
                None,
                None,
                Gio.DBusSignalFlags.NONE,
                lambda *args: self.signals.append((args[1], args[4])),
            )
            self.addCleanup(self.client.signal_unsubscribe, sub)

        def register(self, bus, sender, path, interface, method, args, invocation):
            self.services.append((sender, args.unpack()[0]))
            invocation.return_value(None)

        def start(self):
            self.owner = Gio.bus_own_name_on_connection(
                self.client, tray.WATCHER, Gio.BusNameOwnerFlags.NONE, None, None
            )
            self.addCleanup(self.stop)

        def stop(self):
            if self.owner:
                Gio.bus_unown_name(self.owner)
                self.owner = 0

        def call(self, method, args=None, interface=tray.MENU, path=tray.MENU_PATH, *, service=None):
            results = []
            self.client.call(
                service or self.service,
                path,
                interface,
                method,
                args,
                None,
                Gio.DBusCallFlags.NONE,
                2000,
                None,
                lambda _, result: results.append(result),
            )
            until(lambda: results)
            return self.client.call_finish(results[0]).unpack()

        def properties(self, *, service=None):
            return self.call(
                "GetAll", V("(s)", (tray.ITEM,)), tray.PROPERTIES, tray.ITEM_PATH, service=service
            )[0]

        def layout(self, root=0, depth=-1, keys=(), *, service=None):
            return self.call("GetLayout", V("(iias)", (root, depth, keys)), service=service)

        def name_has_owner(self, name):
            return self.call(
                "NameHasOwner",
                V("(s)", (name,)),
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                service="org.freedesktop.DBus",
            )[0]

        def signal_names(self, sender=None):
            return {signal for source, signal in self.signals if source == (sender or self.sender)}

        def test_item(self):
            props = self.properties()
            self.assertEqual(props["IconName"], tray.ICON)
            self.assertEqual(props["Menu"], tray.MENU_PATH)
            self.assertFalse(props["ItemIsMenu"])
            self.call("Activate", V("(ii)", (5, 4)), tray.ITEM, tray.ITEM_PATH)
            self.assertEqual(self.events, ["activate"])
            self.tray.update("键盘 & CPU", 92, True)
            props = self.properties()
            self.assertEqual(props["Status"], "NeedsAttention")
            self.assertEqual(props["ToolTip"][3], "键盘 &amp; CPU")
            self.assertEqual(props["IconName"], "")
            w, h, data = props["IconPixmap"][0]
            self.assertEqual(len(data), w * h * 4)
            self.assertIn([255, 255, 255, 255], [data[i : i + 4] for i in range(0, len(data), 4)])
            self.assertTrue(
                any(a == 255 and r > b for a, r, b in zip(data[::4], data[1::4], data[3::4]))
            )
            self.assertTrue({"NewToolTip", "NewStatus", "NewIcon"} <= self.signal_names())
            self.assertFalse(self.signal_names(self.power_sender))
            self.tray.update("设备", None, False)
            self.assertEqual(self.properties()["IconName"], tray.ICON)

        def test_power_item(self):
            ordinary = self.properties()
            power = self.properties(service=self.power_service)
            self.assertNotEqual(self.power_service, self.service)
            self.assertNotEqual(self.power_sender, self.sender)
            self.assertEqual((ordinary["Id"], ordinary["Title"]), (tray.ICON, "CorePilot"))
            self.assertEqual(
                (power["Id"], power["Title"]), ("io.corepilot.CorePilot.Power", "CorePilot 电源管理")
            )
            self.assertEqual(ordinary["Category"], "ApplicationStatus")
            self.assertEqual(power["Category"], "Hardware")
            self.assertEqual(power["IconName"], "speedometer-symbolic")
            self.assertEqual(power["Menu"], tray.MENU_PATH)
            self.assertFalse(power["ItemIsMenu"])
            self.assertEqual(power["IconPixmap"], [])
            self.assertEqual(power["ToolTip"][:3], (tray.POWER_ICON, [], power["Title"]))

            coords = V("(ii)", (-260, 400))
            self.call("ContextMenu", coords, tray.ITEM, tray.ITEM_PATH, service=self.power_service)
            self.assertEqual(self.events, [])
            self.call("Activate", coords, tray.ITEM, tray.ITEM_PATH, service=self.power_service)
            self.assertEqual(self.events, [(-260, 400)])
            self.call("Activate", coords, tray.ITEM, tray.ITEM_PATH)
            self.assertEqual(self.events, [(-260, 400), "activate"])

            self.power.update("电源 & 风扇", 92, True)
            updated = self.properties(service=self.power_service)
            self.assertEqual(updated["Status"], "NeedsAttention")
            self.assertEqual(updated["IconPixmap"], power["IconPixmap"])
            self.assertEqual(updated["ToolTip"][3], "电源 &amp; 风扇")
            self.assertEqual(self.properties(), ordinary)
            self.assertTrue({"NewStatus", "NewToolTip"} <= self.signal_names(self.power_sender))
            self.assertFalse(self.signal_names())

        def test_menu(self):
            def entries(action):
                return [
                    (
                        "切换方案",
                        [("均衡", action, True, True), ("节能", action, False, False)],
                        True,
                        None,
                    ),
                    None,
                    ("退出", action, True, None),
                ]

            self.tray.set_menu(entries(lambda: self.events.append(1)))
            revision, (_, _, children) = self.layout()
            self.assertIn("LayoutUpdated", self.signal_names())
            self.assertEqual(children[1][1]["type"], "separator")
            self.assertEqual(children[2][1]["icon-name"], "application-exit")
            parent, attrs, sub = children[0]
            self.assertEqual(attrs["children-display"], "submenu")
            self.assertEqual(len(sub), 2)
            checked, disabled = sub[0][0], sub[1][0]
            self.assertEqual(sub[0][1]["toggle-state"], 1)
            self.assertFalse(sub[1][1]["enabled"])
            self.assertEqual(self.layout(parent, 0, ["label"])[1], (parent, {"label": "切换方案"}, []))
            self.assertEqual(
                self.call("GetGroupProperties", V("(aias)", ([disabled], ["enabled"]))),
                ([(disabled, {"enabled": False})],),
            )
            self.assertEqual(self.call("GetProperty", V("(is)", (checked, "label"))), ("均衡",))
            self.assertEqual(self.call("AboutToShow", V("(i)", (parent,))), (False,))
            self.assertEqual(self.call("AboutToShowGroup", V("(ai)", ([0, -5],))), ([], [-5]))
            self.tray.set_menu(entries(lambda: self.events.append(2)))
            self.assertEqual(self.layout()[0], revision)

            def click(i):
                return (i, "clicked", V("i", 0), 0)

            self.call("Event", V("(isvu)", click(checked)))
            self.assertEqual(self.events, [2])
            self.assertEqual(
                self.call(
                    "EventGroup", V("(a(isvu))", ([click(disabled), click(-1), click(children[2][0])],))
                ),
                ([-1],),
            )
            self.assertEqual(self.events, [2, 2])
            self.tray.set_menu([])
            with self.assertRaises(GLib.Error):
                self.call("Event", V("(isvu)", click(checked)))
            self.assertEqual(self.events, [2, 2])

        def test_live_readings(self):
            self.tray.set_menu([("CPU 52 °C", None, False, None), ("暂停", lambda: None, True, False)])
            revision, (_, _, old) = self.layout()
            self.signals.clear()
            self.tray.set_menu([("CPU 60 °C", None, False, None), ("暂停", lambda: None, True, True)])
            new_revision, (_, _, new) = self.layout()
            self.assertEqual(revision, new_revision)
            self.assertEqual(new[0][0], old[0][0])
            self.assertEqual(new[0][1]["label"], "CPU 60 °C")
            self.assertEqual(new[1][1]["toggle-state"], 1)
            self.assertIn("ItemsPropertiesUpdated", self.signal_names())
            self.assertNotIn("LayoutUpdated", self.signal_names())

        def test_independent_menus(self):
            self.tray.set_menu([("退出", lambda: self.events.append("exit"), True, None)])
            ordinary = self.layout()
            self.signals.clear()
            self.power.set_menu([("切换方案", lambda: self.events.append("profile"), True, None)])
            _, (_, _, children) = self.layout(service=self.power_service)
            item, attrs, _ = children[0]
            self.assertEqual(attrs["label"], "切换方案")
            self.assertEqual(self.layout(), ordinary)
            self.assertIn("LayoutUpdated", self.signal_names(self.power_sender))
            self.assertNotIn("LayoutUpdated", self.signal_names())

            event = V("(isvu)", (item, "clicked", V("i", 0), 0))
            self.assertEqual(ordinary[1][2][0][0], item)
            self.call("Event", event, service=self.power_service)
            self.assertEqual(self.events, ["profile"])
            self.call("Event", event)
            self.assertEqual(self.events, ["profile", "exit"])

            self.power.close()
            self.power.close()
            self.assertFalse(self.power.available)
            until(lambda: not self.name_has_owner(self.power_sender))
            self.assertFalse(self.name_has_owner(self.power_service))
            with self.assertRaises(GLib.Error):
                self.layout(service=self.power_service)
            self.assertTrue(self.tray.available)
            self.assertEqual(self.layout(), ordinary)
            self.call("Event", event)
            self.assertEqual(self.events, ["profile", "exit", "exit"])

        def test_lifecycle(self):
            initial_registrations = self.services.copy()
            self.client.emit_signal(
                None, tray.WATCHER_PATH, tray.WATCHER, "StatusNotifierHostUnregistered", None
            )
            until(lambda: not self.tray.available and not self.power.available)
            self.client.emit_signal(
                None, tray.WATCHER_PATH, tray.WATCHER, "StatusNotifierHostRegistered", None
            )
            until(lambda: self.tray.available and self.power.available)
            self.stop()
            until(lambda: not self.tray.available and not self.power.available)
            self.host = False
            self.start()
            until(lambda: len(self.services) == 4)
            self.assertFalse(self.tray.available)
            self.assertFalse(self.power.available)
            self.host = True
            self.client.emit_signal(
                None, tray.WATCHER_PATH, tray.WATCHER, "StatusNotifierHostRegistered", None
            )
            until(lambda: self.tray.available and self.power.available)
            self.assertCountEqual(self.services, initial_registrations * 2)
            self.tray.close()
            self.tray.close()
            self.assertFalse(self.tray.available)
            with self.assertRaises(GLib.Error):
                self.properties()
            with self.assertRaises(GLib.Error):
                self.layout(service=self.sender)
            self.assertTrue(self.name_has_owner(self.sender))
            self.assertTrue(self.power.available)
            self.assertEqual(self.properties(service=self.power_service)["Title"], tray.POWER_TITLE)
            self.call(
                "Activate", V("(ii)", (10, 20)), tray.ITEM, tray.ITEM_PATH, service=self.power_service
            )
            self.assertEqual(self.events, [(10, 20)])

    unittest.main(argv=[sys.argv[0], "Session"], verbosity=2)
elif __name__ == "__main__":
    unittest.main()
