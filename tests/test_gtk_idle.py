"""Desktop screen idle control for active performance profiles."""

import unittest
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    from gi.repository import GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_idle import ScreenIdle


class ScreenIdleTests(unittest.TestCase):
    def setUp(self):
        self.watch = self.enterContext(patch("gtk_idle.Gio.bus_watch_name", return_value=23))
        self.unwatch = self.enterContext(patch("gtk_idle.Gio.bus_unwatch_name"))
        self.app, self.window, self.notify, self.bus = (Mock() for _ in range(4))
        self.app.inhibit.return_value = 72
        self.idle = ScreenIdle(self.app, self.window, self.notify)

    def connect_screen(self, owner=":1.4"):
        self.idle.set_active(True)
        self.watch.call_args.args[-2](self.bus, ScreenIdle.BUS, owner)
        args = self.bus.call.call_args.args
        self.assertEqual(args[:4], (owner, ScreenIdle.PATH, ScreenIdle.BUS, "Inhibit"))
        self.assertEqual(args[4].unpack()[0], "CorePilot")
        return args[-1]

    def test_one_request_until_exit(self):
        self.idle.set_active(False)
        self.watch.assert_not_called()
        done = self.connect_screen()
        self.bus.call_finish.return_value = GLib.Variant("(u)", (15,))
        done(self.bus, object())
        self.idle.set_active(True)
        self.watch.assert_called_once()
        self.bus.call.assert_called_once()
        self.idle.set_active(False)
        self.idle.set_active(False)
        self.unwatch.assert_called_once_with(23)
        args = self.bus.call.call_args.args
        self.assertEqual(args[3], "UnInhibit")
        self.assertEqual(args[4].unpack(), (15,))
        self.assertEqual(self.bus.call.call_count, 2)
        self.app.inhibit.assert_not_called()

    def test_late_reply_after_exit_releases_the_original_request(self):
        done = self.connect_screen()
        self.idle.set_active(False)
        self.bus.call_finish.return_value = GLib.Variant("(u)", (21,))
        done(self.bus, object())
        args = self.bus.call.call_args.args
        self.assertEqual((args[0], args[3], args[4].unpack()), (":1.4", "UnInhibit", (21,)))
        self.assertIsNone(self.idle.desktop)

    def test_desktop_restart_uses_gtk_until_the_new_owner_replies(self):
        self.idle.set_active(True)
        self.watch.call_args.args[-1](self.bus, ScreenIdle.BUS)
        self.assertEqual(self.app.inhibit.call_args.args[1], Gtk.ApplicationInhibitFlags.IDLE)
        done = self.connect_screen(":1.9")
        self.bus.call_finish.return_value = GLib.Variant("(u)", (13,))
        done(self.bus, object())
        self.app.uninhibit.assert_called_once_with(72)
        self.idle.set_active(False)
        self.assertEqual(self.bus.call.call_args.args[0], ":1.9")
        self.notify.assert_not_called()

    def test_desktop_request_fails_then_gtk_releases_on_exit(self):
        done = self.connect_screen()
        self.bus.call_finish.side_effect = GLib.Error("not available")
        done(self.bus, object())
        self.idle.set_active(False)
        self.app.uninhibit.assert_called_once_with(72)
        self.notify.assert_not_called()
