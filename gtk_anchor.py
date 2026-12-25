"""Position the power tray window before presenting it."""

import ctypes
import os
from dataclasses import dataclass
from functools import cache

import gi

_GAP = 8
_ICON_CLEARANCE = 24
_LAYER_LIBRARY = "libgtk4-layer-shell.so.0"
_XA_CARDINAL = 6
_XA_WINDOW = 33
_USER_POSITION = 1


@dataclass(frozen=True)
class _Bounds:
    left: int
    top: int
    right: int
    bottom: int

    @classmethod
    def from_rectangle(cls, rect):
        return cls(rect.x, rect.y, rect.x + rect.width, rect.y + rect.height)

    def contains(self, x, y):
        return self.left <= x < self.right and self.top <= y < self.bottom

    def intersect(self, other):
        return _Bounds(
            max(self.left, other.left),
            max(self.top, other.top),
            min(self.right, other.right),
            min(self.bottom, other.bottom),
        )


def _monitor(display, x, y):
    if not isinstance(x, int) or not isinstance(y, int) or (x, y) in ((0, 0), (-1, -1)):
        return None
    for monitor in display.get_monitors():
        if monitor.is_valid() and _Bounds.from_rectangle(monitor.get_geometry()).contains(x, y):
            return monitor
    return None


def _size(window):
    _, natural = window.get_preferred_size()
    width, height = window.get_default_size()
    return max(1, width, natural.width), max(1, height, natural.height)


def _nearest_edge(bounds, x, y):
    distances = {
        "bottom": bounds.bottom - 1 - y,
        "top": y - bounds.top,
        "right": bounds.right - 1 - x,
        "left": x - bounds.left,
    }
    return min(distances, key=distances.get)


def _fit(start, size, low, high):
    gap = min(_GAP, max(0, (high - low - size) // 2))
    return max(low + gap, min(start, high - gap - size))


def _origin(bounds, area, point, size):
    width, height = size
    left, top = area.right - width - _GAP, area.bottom - height - _GAP
    if point is not None:
        x, y = point
        left, top = x - width // 2, y - height // 2
        edge = _nearest_edge(bounds, x, y)
        if edge == "bottom":
            top = min(top, y - _ICON_CLEARANCE - height)
        elif edge == "top":
            top = max(top, y + _ICON_CLEARANCE)
        elif edge == "right":
            left = min(left, x - _ICON_CLEARANCE - width)
        else:
            left = max(left, x + _ICON_CLEARANCE)
    return _fit(left, width, area.left, area.right), _fit(top, height, area.top, area.bottom)


def _layer_shell():
    # Only use a shim that the main program loaded globally before libwayland-client.
    try:
        shim = ctypes.CDLL(_LAYER_LIBRARY, mode=os.RTLD_NOLOAD)
        symbol = "wl_proxy_marshal_array_flags"
        if (
            ctypes.cast(getattr(shim, symbol), ctypes.c_void_p).value
            != ctypes.cast(getattr(ctypes.CDLL(None), symbol), ctypes.c_void_p).value
        ):
            return None
        gi.require_version("Gtk4LayerShell", "1.0")
        from gi.repository import Gtk4LayerShell

        return Gtk4LayerShell
    except (AttributeError, ImportError, OSError, ValueError):
        return None


class _Wayland:
    def __init__(self, shell):
        self.shell = shell

    def position(self, window, x, y):
        shell = self.shell
        monitor = _monitor(window.get_display(), x, y)
        margins = {"right": _GAP, "bottom": _GAP}
        if monitor is not None:
            bounds = _Bounds.from_rectangle(monitor.get_geometry())
            width, height = _size(window)
            left, top = _origin(bounds, bounds, (x, y), (width, height))
            if x - bounds.left <= bounds.right - 1 - x:
                horizontal = "left", left - bounds.left
            else:
                horizontal = "right", max(_GAP, bounds.right - left - width)
            if y - bounds.top <= bounds.bottom - 1 - y:
                vertical = "top", top - bounds.top
            else:
                vertical = "bottom", max(_GAP, bounds.bottom - top - height)
            margins = dict((horizontal, vertical))
        for name in ("left", "right", "top", "bottom"):
            edge = getattr(shell.Edge, name.upper())
            shell.set_margin(window, edge, margins.get(name, 0))
            shell.set_anchor(window, edge, name in margins)
        if shell.get_monitor(window) != monitor:
            shell.set_monitor(window, monitor)


class _SizeHints(ctypes.Structure):
    # ICCCM XSizeHints, including the fields retained from GTK's existing hints.
    _fields_ = [("flags", ctypes.c_long)] + [
        (name, ctypes.c_int)
        for name in (
            "x",
            "y",
            "width",
            "height",
            "min_width",
            "min_height",
            "max_width",
            "max_height",
            "width_inc",
            "height_inc",
            "min_aspect_x",
            "min_aspect_y",
            "max_aspect_x",
            "max_aspect_y",
            "base_width",
            "base_height",
            "win_gravity",
        )
    ]


def _bind(library, name, result, *args):
    function = getattr(library, name)
    function.restype = result
    function.argtypes = args
    return function


@cache
def _x11():
    try:
        return _X11()
    except (AttributeError, OSError):
        return None


class _X11:
    def __init__(self):
        xlib = ctypes.CDLL("libX11.so.6")
        gtk = ctypes.CDLL("libgtk-4.so.1")
        ptr, xid, integer = ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int
        hints = ctypes.POINTER(_SizeHints)
        self.capsule_pointer = _bind(
            ctypes.pythonapi, "PyCapsule_GetPointer", ptr, ctypes.py_object, ptr
        )
        self.xdisplay = _bind(gtk, "gdk_x11_display_get_xdisplay", ptr, ptr)
        self.move = _bind(xlib, "XMoveWindow", integer, ptr, xid, integer, integer)
        self.get_hints = _bind(
            xlib, "XGetWMNormalHints", integer, ptr, xid, hints, ctypes.POINTER(ctypes.c_long)
        )
        self.set_hints = _bind(xlib, "XSetWMNormalHints", None, ptr, xid, hints)
        self.atom = _bind(xlib, "XInternAtom", xid, ptr, ctypes.c_char_p, integer)
        self.screen = _bind(xlib, "XDefaultScreenOfDisplay", ptr, ptr)
        self.width = _bind(xlib, "XWidthOfScreen", integer, ptr)
        self.height = _bind(xlib, "XHeightOfScreen", integer, ptr)
        self.get_property = _bind(
            xlib,
            "XGetWindowProperty",
            integer,
            ptr,
            xid,
            xid,
            ctypes.c_long,
            ctypes.c_long,
            integer,
            xid,
            ctypes.POINTER(xid),
            ctypes.POINTER(integer),
            ctypes.POINTER(xid),
            ctypes.POINTER(xid),
            ctypes.POINTER(ctypes.POINTER(xid)),
        )
        self.free = _bind(xlib, "XFree", integer, ptr)

    def property(self, connection, window, name, kind, limit):
        atom = self.atom(connection, name, True)
        if not atom:
            return []
        actual, count, remaining = (ctypes.c_ulong() for _ in range(3))
        format_bits = ctypes.c_int()
        data = ctypes.POINTER(ctypes.c_ulong)()
        result = self.get_property(
            connection,
            window,
            atom,
            0,
            limit,
            False,
            kind,
            ctypes.byref(actual),
            ctypes.byref(format_bits),
            ctypes.byref(count),
            ctypes.byref(remaining),
            ctypes.byref(data),
        )
        try:
            if result == 0 and actual.value == kind and format_bits.value == 32 and data:
                return [value & 0xFFFFFFFF for value in data[: count.value]]
            return []
        finally:
            if data:
                self.free(data)

    def workarea(self, monitor, connection, root, scale, bounds):
        area = bounds.intersect(_Bounds.from_rectangle(monitor.get_workarea()))
        # The EWMH work area is desktop-wide. Read the partial struts for panels
        # on individual monitors, including those outside GTK's primary work area.
        screen = self.screen(connection)
        width, height = self.width(screen), self.height(screen)
        desktop = self.property(connection, root, b"_NET_CURRENT_DESKTOP", _XA_CARDINAL, 1)
        for client in self.property(connection, root, b"_NET_CLIENT_LIST", _XA_WINDOW, 4096):
            strut = self.property(connection, client, b"_NET_WM_STRUT_PARTIAL", _XA_CARDINAL, 12)
            if len(strut) != 12:
                continue
            owner = self.property(connection, client, b"_NET_WM_DESKTOP", _XA_CARDINAL, 1)
            if desktop and owner and owner != desktop and owner != [0xFFFFFFFF]:
                continue
            area = _apply_strut(area, bounds, strut, width, height, scale)
        return area if area.left < area.right and area.top < area.bottom else bounds

    def position(self, window, x, y):
        display = window.get_display()
        monitor = _monitor(display, x, y)
        point = (x, y) if monitor is not None else None
        if monitor is None:
            monitor = display.get_primary_monitor()
        if monitor is None:
            monitor = display.get_monitors().get_item(0)
        if monitor is None:
            return
        connection = self.xdisplay(self.capsule_pointer(display.__gpointer__, None))
        if not connection:
            return
        window.realize()
        surface = window.get_surface()
        if surface is None:
            return
        xid = surface.get_xid()
        scale = monitor.get_scale_factor()
        bounds = _Bounds.from_rectangle(monitor.get_geometry())
        display.error_trap_push()
        try:
            area = self.workarea(monitor, connection, display.get_xrootwindow(), scale, bounds)
            left, top = _origin(bounds, area, point, _size(window))
            left, top = left * scale, top * scale
            if not window.get_mapped():
                # Preserve GTK's size hints and reapply the position after the
                # map request, when the window manager can honor it.
                hints, supplied = _SizeHints(), ctypes.c_long()
                self.get_hints(connection, xid, ctypes.byref(hints), ctypes.byref(supplied))
                hints.flags |= _USER_POSITION
                hints.x, hints.y = left, top
                self.set_hints(connection, xid, ctypes.byref(hints))
                if handler := getattr(window, "_tray_anchor_map", 0):
                    window.disconnect(handler)

                def mapped(widget):
                    widget.disconnect(widget._tray_anchor_map)
                    widget._tray_anchor_map = 0
                    self.move(connection, widget.get_surface().get_xid(), left, top)
                    display.flush()

                window._tray_anchor_map = window.connect_after("map", mapped)
            self.move(connection, xid, left, top)
        finally:
            display.error_trap_pop_ignored()
            display.flush()


def _apply_strut(area, bounds, strut, width, height, scale):
    left, right, top, bottom = area.left, area.right, area.top, area.bottom
    for index, (start, end) in enumerate(zip(strut[4::2], strut[5::2])):
        low, high = (bounds.top, bounds.bottom) if index < 2 else (bounds.left, bounds.right)
        if strut[index] == 0 or end < low * scale or start >= high * scale:
            continue
        size = strut[index]
        if index == 0 and bounds.left * scale < size:
            left = max(left, (size + scale - 1) // scale)
        elif index == 1 and bounds.right * scale > width - size:
            right = min(right, (width - size) // scale)
        elif index == 2 and bounds.top * scale < size:
            top = max(top, (size + scale - 1) // scale)
        elif index == 3 and bounds.bottom * scale > height - size:
            bottom = min(bottom, (height - size) // scale)
    return _Bounds(left, top, right, bottom)


def prepare(window):
    """Prepare a newly constructed Gtk.Window before its first realization."""
    if getattr(window, "_tray_anchor", None) is not None or window.get_realized():
        return
    display = window.get_display()
    if display is None:
        return
    if display.__gtype__.name == "GdkX11Display":
        window._tray_anchor = _x11()
    elif display.__gtype__.name == "GdkWaylandDisplay":
        shell = _layer_shell()
        if shell is None or not shell.is_supported() or shell.get_protocol_version() < 4:
            return
        shell.init_for_window(window)
        if not shell.is_layer_window(window):
            return
        shell.set_namespace(window, "corepilot-power-tray")
        shell.set_layer(window, shell.Layer.TOP)
        shell.set_exclusive_zone(window, 0)
        shell.set_keyboard_mode(window, shell.KeyboardMode.ON_DEMAND)
        window._tray_anchor = _Wayland(shell)


def position(window, x, y):
    """Use the SNI screen coordinates, or a corner if the coordinates are missing."""
    anchor = getattr(window, "_tray_anchor", None)
    if anchor is not None:
        anchor.position(window, x, y)
