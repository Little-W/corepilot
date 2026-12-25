"""Set COREPILOT_TEST_X11_ANCHOR=1 to exercise the native window on an isolated X server."""

import ctypes
import os
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import gi

import gtk_anchor as anchor


def monitor(x, y, width, height):
    geometry = SimpleNamespace(x=x, y=y, width=width, height=height)
    return Mock(get_geometry=Mock(return_value=geometry), is_valid=Mock(return_value=True))


class PlacementTests(unittest.TestCase):
    def test_screen_selection(self):
        left, center, upper = (
            monitor(-1200, 0, 1200, 800),
            monitor(0, 0, 1600, 900),
            monitor(-20, -720, 1300, 720),
        )
        display = Mock(get_monitors=Mock(return_value=[left, center, upper]))
        for point, selected in (
            ((-1, 700), left),
            ((0, 899), center),
            ((1279, -1), upper),
            ((1500, -1), None),
            ((0, 0), None),
            ((-1, -1), None),
            ((None, 4), None),
            ((-1201, 10), None),
        ):
            with self.subTest(point=point):
                self.assertIs(anchor._monitor(display, *point), selected)
        left.is_valid.return_value = False
        self.assertIsNone(anchor._monitor(display, -4, 700))

    def test_top_bottom_and_side_panels(self):
        bounds = anchor._Bounds(-1200, -100, 0, 800)
        area = anchor._Bounds(-1140, -50, -55, 740)
        for point, expected in (
            ((-400, 780), (-550, 532)),
            ((-400, -83), (-550, -42)),
            ((-1185, 350), (-1132, 250)),
            ((-15, 350), (-363, 250)),
            ((-4, 785), (-363, 532)),
            (None, (-363, 532)),
        ):
            with self.subTest(point=point):
                self.assertEqual(anchor._origin(bounds, area, point, (300, 200)), expected)

    def test_panel_on_only_one_monitor_at_scale_two(self):
        first = anchor._Bounds(0, 0, 800, 500)
        second = anchor._Bounds(800, 0, 1600, 500)
        strut = (0, 0, 0, 101, 0, 0, 0, 0, 0, 0, 1600, 3199)
        self.assertEqual(anchor._apply_strut(first, first, strut, 3200, 1000, 2), first)
        self.assertEqual(
            anchor._apply_strut(second, second, strut, 3200, 1000, 2),
            anchor._Bounds(800, 0, 1600, 449),
        )

    def test_oversize_window_starts_inside_work_area(self):
        bounds = anchor._Bounds(200, 100, 500, 300)
        self.assertEqual(anchor._origin(bounds, bounds, (490, 295), (600, 400)), (200, 100))


class WaylandTests(unittest.TestCase):
    def setUp(self):
        self.monitor = monitor(1400, -500, 1000, 750)
        display = Mock(__gtype__=SimpleNamespace(name="GdkWaylandDisplay"))
        display.get_monitors.return_value = [self.monitor]
        self.window = Mock(
            spec=["get_display", "get_realized", "get_default_size", "get_preferred_size"],
        )
        self.window.get_display.return_value = display
        self.window.get_realized.return_value = False
        self.window.get_default_size.return_value = (300, 200)
        self.window.get_preferred_size.return_value = (None, SimpleNamespace(width=250, height=180))
        self.shell = Mock()
        self.shell.Edge = SimpleNamespace(LEFT="left", RIGHT="right", TOP="top", BOTTOM="bottom")
        self.shell.is_supported.return_value = True
        self.shell.get_protocol_version.return_value = 4
        self.shell.get_monitor.return_value = None

    def test_layer_window_tracks_output_and_resets_missing_coordinates(self):
        with patch.object(anchor, "_layer_shell", return_value=self.shell):
            anchor.prepare(self.window)
            anchor.prepare(self.window)
        self.shell.init_for_window.assert_called_once_with(self.window)
        self.shell.set_exclusive_zone.assert_called_once_with(self.window, 0)
        self.shell.set_keyboard_mode.assert_called_once_with(
            self.window, self.shell.KeyboardMode.ON_DEMAND
        )
        anchor.position(self.window, 1800, -480)
        self.shell.set_monitor.assert_called_once_with(self.window, self.monitor)
        self.shell.set_anchor.assert_any_call(self.window, "top", True)
        self.shell.set_margin.assert_any_call(self.window, "top", 44)
        self.shell.set_margin.assert_any_call(self.window, "left", 250)
        self.shell.get_monitor.return_value = self.monitor
        self.shell.reset_mock()
        anchor.position(self.window, 0, 0)
        self.shell.set_monitor.assert_called_once_with(self.window, None)
        self.shell.set_anchor.assert_any_call(self.window, "top", False)
        self.shell.set_anchor.assert_any_call(self.window, "bottom", True)
        self.shell.set_margin.assert_any_call(self.window, "right", 8)

    def test_missing_or_unsupported_layer_shell_keeps_plain_window(self):
        for supported, version in ((False, 4), (True, 3)):
            self.shell.is_supported.return_value = supported
            self.shell.get_protocol_version.return_value = version
            with patch.object(anchor, "_layer_shell", return_value=self.shell):
                anchor.prepare(self.window)
        with patch.object(anchor, "_layer_shell", return_value=None):
            anchor.prepare(self.window)
        anchor.position(self.window, 12, 15)
        self.shell.init_for_window.assert_not_called()
        self.shell.set_monitor.assert_not_called()

    def test_late_layer_shell_is_ignored(self):
        function = ctypes.CFUNCTYPE(None)
        shim = SimpleNamespace(wl_proxy_marshal_array_flags=function(lambda: None))
        process = SimpleNamespace(wl_proxy_marshal_array_flags=function(lambda: None))
        with (
            patch.object(anchor.ctypes, "CDLL", side_effect=[shim, process]),
            patch.object(anchor.gi, "require_version") as require,
        ):
            self.assertIsNone(anchor._layer_shell())
        require.assert_not_called()


@unittest.skipUnless(os.getenv("COREPILOT_TEST_X11_ANCHOR") == "1", "需要隔离的 X11 服务器")
class X11Tests(unittest.TestCase):
    def test_native_position_on_first_show_and_after_hiding(self):
        gi.require_version("Gtk", "4.0")
        from gi.repository import GLib, Gtk

        window = Gtk.Window()
        self.addCleanup(window.destroy)
        window.set_decorated(False)
        window.set_default_size(300, 200)
        backend = anchor._x11()
        display = window.get_display()
        screen = display.get_primary_monitor()
        bounds = anchor._Bounds.from_rectangle(screen.get_geometry())
        scale = screen.get_scale_factor()
        connection = backend.xdisplay(backend.capsule_pointer(display.__gpointer__, None))
        root = display.get_xrootwindow()
        translate = ctypes.CDLL("libX11.so.6").XTranslateCoordinates
        coord = ctypes.POINTER(ctypes.c_int)
        translate.argtypes = (
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_ulong,
            ctypes.c_int,
            ctypes.c_int,
            coord,
            coord,
            ctypes.POINTER(ctypes.c_ulong),
        )
        translate.restype = ctypes.c_int

        def wait_until(predicate):
            context = GLib.MainContext.default()
            end = GLib.get_monotonic_time() + 2000000
            while GLib.get_monotonic_time() < end:
                while context.pending():
                    context.iteration(False)
                if predicate():
                    return
                GLib.usleep(1000)
            self.fail("窗口未在预期位置显示")

        def position():
            x, y, child = ctypes.c_int(), ctypes.c_int(), ctypes.c_ulong()
            xid = window.get_surface().get_xid()
            self.assertTrue(translate(connection, xid, root, 0, 0, x, y, child))
            return x.value, y.value

        anchor.prepare(window)
        for point in (
            (bounds.right - 80, bounds.bottom - 20),
            (bounds.left + 20, bounds.top + 350),
            None,
        ):
            with self.subTest(point=point):
                area = backend.workarea(screen, connection, root, scale, bounds)
                expected = tuple(
                    value * scale for value in anchor._origin(bounds, area, point, (300, 200))
                )
                anchor.position(window, bounds.left + 20, bounds.top + 20)
                anchor.position(window, *(point or (0, 0)))
                window.present()
                wait_until(lambda expected=expected: window.get_mapped() and position() == expected)
                self.assertEqual(position(), expected)
                window.set_visible(False)
                wait_until(lambda: not window.get_mapped())
