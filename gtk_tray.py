"""KDE StatusNotifierItem and D-Bus menu for CorePilot."""

import os
import sys
from itertools import count

import cairo
from gi.repository import Gio, GLib

from i18n import is_english, tr

ICON = "io.corepilot.CorePilot"
POWER_ID = "io.corepilot.CorePilot.Power"
POWER_TITLE = tr("CorePilot 电源管理", "CorePilot Power")
POWER_ICON = "speedometer-symbolic"
ITEM = "org.kde.StatusNotifierItem"
ITEM_PATH = "/StatusNotifierItem"
WATCHER = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
MENU = "com.canonical.dbusmenu"
MENU_PATH = "/Menu"
PROPERTIES = "org.freedesktop.DBus.Properties"
V = GLib.Variant
_INSTANCES = count(1)

_INTERFACES = Gio.DBusNodeInfo.new_for_xml(f"""
<node>
  <interface name="{ITEM}">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="IconThemePath" type="s" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionMovieName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <method name="ContextMenu"><arg type="i"/><arg type="i"/></method>
    <method name="Activate"><arg type="i"/><arg type="i"/></method>
    <method name="SecondaryActivate"><arg type="i"/><arg type="i"/></method>
    <method name="Scroll"><arg type="i"/><arg type="s"/></method>
    <signal name="NewTitle"/>
    <signal name="NewIcon"/>
    <signal name="NewOverlayIcon"/>
    <signal name="NewAttentionIcon"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus"><arg type="s"/></signal>
  </interface>
  <interface name="{MENU}">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg type="i"/><arg type="i"/><arg type="as"/>
      <arg type="u" direction="out"/><arg type="(ia{{sv}}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg type="ai"/><arg type="as"/><arg type="a(ia{{sv}})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg type="i"/><arg type="s"/><arg type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i"/><arg type="s"/><arg type="v"/><arg type="u"/>
    </method>
    <method name="EventGroup">
      <arg type="a(isvu)"/><arg type="ai" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg type="i"/><arg type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg type="ai"/><arg type="ai" direction="out"/><arg type="ai" direction="out"/>
    </method>
    <signal name="ItemsPropertiesUpdated"><arg type="a(ia{{sv}})"/><arg type="a(ias)"/></signal>
    <signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
    <signal name="ItemActivationRequested"><arg type="i"/><arg type="u"/></signal>
  </interface>
</node>
""")


def _pixmap(number, alert):
    if number is None:
        return V("a(iiay)", [])
    size = 64
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    cr = cairo.Context(surface)
    cr.arc(32, 32, 31, 0, 6.284)
    cr.set_source_rgb(*((0.78, 0.13, 0.15) if alert else (0.12, 0.29, 0.51)))
    cr.fill()
    cr.select_font_face("Sans", cairo.FONT_SLANT_NORMAL, cairo.FONT_WEIGHT_BOLD)
    text = str(number)
    cr.set_font_size(48)
    width = cr.text_extents(text).width
    cr.set_font_size(48 * min(1, 53 / width))
    x, y, w, h, *_ = cr.text_extents(text)
    cr.move_to((size - w) / 2 - x, (size - h) / 2 - y)
    cr.set_source_rgb(1, 1, 1)
    cr.show_text(text)
    return _surface_pixmap(surface)


def _surface_pixmap(surface):
    surface.flush()
    # SNI uses network byte order for each ARGB32 pixel.
    pixels = bytes(surface.get_data())
    if sys.byteorder == "little":
        pixels = b"".join(pixels[i : i + 4][::-1] for i in range(0, len(pixels), 4))
    raw = V.new_from_bytes(GLib.VariantType.new("ay"), GLib.Bytes.new(pixels), True)
    image = V.new_tuple(V("i", surface.get_width()), V("i", surface.get_height()), raw)
    return V.new_array(GLib.VariantType.new("(iiay)"), [image])


def _menu_icon(label):
    for word, icon in (
        (tr("退出", "Quit"), "application-exit"),
        (tr("设置", "settings"), "preferences-system"),
        (tr("暂停", "Pause"), "media-playback-pause"),
        (tr("恢复", "Restore"), "media-playback-start"),
        (tr("方案", "profile"), "preferences-system-performance"),
        (tr("散热", "Cooling"), "fan"),
        (tr("键盘", "Keyboard"), "input-keyboard"),
        (tr("记录", "record"), "document-save"),
        (tr("显示", "updates"), "window-restore"),
        (tr("打开", "Open"), ICON),
        (tr("硬件", "hardware"), "computer"),
    ):
        if word.casefold() in label.casefold():
            return icon
    return ""


class Tray:
    """Publish a tray item and its menu on the session bus.

    The power item's activation callback receives the screen coordinates.
    """

    def __init__(self, app, activate, *, power=False):
        self.available = False
        self._activate = activate
        self._power = power
        self._bus = None
        self._service = f"{ITEM}-{os.getpid()}-{next(_INSTANCES)}"
        self._objects = []
        self._owner = self._watch = self._subscription = 0
        self._registration = None
        self._watcher = None
        self._registered = self._host = False
        self._closed = False
        self._revision = 0
        self._nodes = {}
        self._menu_shape = None
        self._ids = {}
        self._actions = {}
        self._next_id = count(1)
        self._icon = None
        self._tooltip = None
        title = POWER_TITLE if power else "CorePilot"
        self._props = {
            ITEM: {
                "Category": V("s", "Hardware" if power else "ApplicationStatus"),
                "Id": V("s", POWER_ID if power else ICON),
                "Title": V("s", title),
                "WindowId": V("i", 0),
                "IconThemePath": V("s", ""),
                "OverlayIconName": V("s", ""),
                "OverlayIconPixmap": V("a(iiay)", []),
                "AttentionMovieName": V("s", ""),
                "ItemIsMenu": V("b", False),
                "Menu": V("o", MENU_PATH),
            },
            MENU: {
                "Version": V("u", 3),
                "TextDirection": V("s", "ltr"),
                "Status": V("s", "normal"),
                "IconThemePath": V("as", []),
            },
        }
        self.update(title, None, False)
        self.set_menu([])
        try:
            if power:
                # Both items use the standard paths. Separate senders distinguish their signals.
                self._bus = Gio.DBusConnection.new_for_address_sync(
                    Gio.dbus_address_get_for_bus_sync(Gio.BusType.SESSION),
                    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
                    | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
                    None,
                    None,
                )
            else:
                self._bus = app.get_dbus_connection()
            if self._bus is None or self._bus.is_closed():
                return
            for path, interface in ((ITEM_PATH, ITEM), (MENU_PATH, MENU)):
                self._objects.append(
                    self._bus.register_object(
                        path, _INTERFACES.lookup_interface(interface), self._call, self._property, None
                    )
                )
            self._owner = Gio.bus_own_name_on_connection(
                self._bus, self._service, Gio.BusNameOwnerFlags.DO_NOT_QUEUE, self._acquired, self._lost
            )
        except GLib.Error:
            self.close()

    def _acquired(self, bus, name):
        if not self._closed:
            self._watch = Gio.bus_watch_name_on_connection(
                bus, WATCHER, Gio.BusNameWatcherFlags.NONE, self._appeared, self._vanished
            )

    def _lost(self, *_):
        self.close()

    def _vanished(self, *_):
        self.available = self._registered = self._host = False
        self._watcher = None
        if self._registration:
            self._registration.cancel()
            self._registration = None
        if self._subscription:
            self._bus.signal_unsubscribe(self._subscription)
            self._subscription = 0

    def _appeared(self, bus, name, owner):
        self._vanished()
        if self._closed:
            return
        self._watcher = owner
        self._registration = Gio.Cancellable()
        self._subscription = bus.signal_subscribe(
            owner, WATCHER, None, WATCHER_PATH, None, Gio.DBusSignalFlags.NONE, self._host_changed
        )
        bus.call(
            owner,
            WATCHER_PATH,
            WATCHER,
            "RegisterStatusNotifierItem",
            V("(s)", (self._service,)),
            GLib.VariantType.new("()"),
            Gio.DBusCallFlags.NONE,
            5000,
            self._registration,
            self._registered_item,
            self._registration,
        )

    def _registered_item(self, bus, result, request):
        try:
            bus.call_finish(result)
        except GLib.Error:
            return
        if request is not self._registration:
            return
        self._registered = True
        bus.call(
            self._watcher,
            WATCHER_PATH,
            PROPERTIES,
            "Get",
            V("(ss)", (WATCHER, "IsStatusNotifierHostRegistered")),
            GLib.VariantType.new("(v)"),
            Gio.DBusCallFlags.NONE,
            3000,
            request,
            self._host_status,
            request,
        )

    def _host_status(self, bus, result, request):
        try:
            host = bus.call_finish(result).unpack()[0]
        except GLib.Error as error:
            host = error.matches(Gio.dbus_error_quark(), Gio.DBusError.UNKNOWN_PROPERTY)
        if request is self._registration:
            self._host = bool(host)
            self.available = self._registered and self._host

    def _host_changed(self, bus, sender, path, interface, signal, args):
        if sender != self._watcher:
            return
        if signal in ("StatusNotifierHostRegistered", "StatusNotifierHostUnregistered"):
            self._host = signal == "StatusNotifierHostRegistered"
            self.available = self._registered and self._host

    def _emit(self, path, interface, signal, args=None):
        if self._objects and not self._bus.is_closed():
            self._bus.emit_signal(None, path, interface, signal, args)

    def update(self, tooltip, number, alert):
        if self._closed:
            return
        props = self._props[ITEM]
        changed = {}
        signals = []
        icon_state = () if self._power else (number, alert)
        if self._icon != icon_state:
            self._icon = icon_state
            pixels = _pixmap(None if self._power else number, alert)
            icon = V("s", POWER_ICON if self._power else ICON if number is None else "")
            changed.update(
                IconName=icon, IconPixmap=pixels, AttentionIconName=icon, AttentionIconPixmap=pixels
            )
            signals.extend([("NewIcon", None), ("NewAttentionIcon", None)])
        status = "NeedsAttention" if alert else "Active"
        if "Status" not in props or props["Status"].unpack() != status:
            changed["Status"] = V("s", status)
            signals.append(("NewStatus", V("(s)", (status,))))
        if tooltip != self._tooltip:
            self._tooltip = tooltip
            tooltip_icon = (V("s", POWER_ICON if self._power else ICON), V("a(iiay)", []))
            changed["ToolTip"] = V.new_tuple(
                *tooltip_icon, props["Title"], V("s", GLib.markup_escape_text(tooltip))
            )
            signals.append(("NewToolTip", None))
        if changed:
            props.update(changed)
            self._emit(ITEM_PATH, PROPERTIES, "PropertiesChanged", V("(sa{sv}as)", (ITEM, changed, [])))
            for signal, args in signals:
                self._emit(ITEM_PATH, ITEM, signal, args)

    def set_menu(self, entries):
        if self._closed:
            return
        # Refresh callbacks without serializing an unchanged menu on every sample.
        callbacks = []

        def shape(children, enabled):
            result = []
            for entry in children:
                if entry is None:
                    result.append(None)
                    continue
                label, action, usable, checked = entry
                active = bool(enabled and usable)
                nested = None
                if isinstance(action, list):
                    nested = shape(action, active)
                elif active and callable(action):
                    callbacks.append(action)
                result.append((label, usable, checked, nested, callable(action)))
            return result

        layout = shape(entries, True)
        if layout == self._menu_shape:
            self._actions = dict(zip(self._actions, callbacks, strict=True))
            return
        nodes, ids, actions = {}, {}, {}

        def build(parent, children, enabled):
            result = []
            for index, entry in enumerate(children):
                label, action, usable, checked = entry if entry is not None else ("", None, False, None)
                submenu = isinstance(action, list)
                # Read-only telemetry labels change at the sampling rate.
                identity = label if usable or submenu else None
                key = (parent, index, identity, submenu, entry is None)
                item = self._ids.get(key)
                if item is None:
                    item = next(self._next_id)
                ids[key] = item
                result.append(item)
                if entry is None:
                    nodes[item] = ({"type": V("s", "separator")}, [])
                    continue
                active = bool(enabled and usable)
                attrs = {
                    "label": V("s", label.replace("_", "__")),
                    "enabled": V("b", active),
                    "visible": V("b", True),
                }
                if checked is not None:
                    attrs.update(
                        {"toggle-type": V("s", "checkmark"), "toggle-state": V("i", int(checked))}
                    )
                elif icon := _menu_icon(label):
                    attrs["icon-name"] = V("s", icon)
                nested = []
                if submenu:
                    attrs["children-display"] = V("s", "submenu")
                    nested = build(item, action, active)
                elif active and callable(action):
                    actions[item] = action
                nodes[item] = (attrs, nested)
            return result

        nodes[0] = ({"children-display": V("s", "submenu")}, build(0, entries, True))
        self._actions = actions
        self._menu_shape = layout
        if nodes == self._nodes:
            return
        old = self._nodes
        self._ids, self._nodes = ids, nodes
        if old.keys() == nodes.keys():
            updated, removed = [], []
            for item, (attrs, _) in nodes.items():
                previous = old[item][0]
                delta = {k: v for k, v in attrs.items() if previous.get(k) != v}
                if delta:
                    updated.append((item, delta))
                if missing := previous.keys() - attrs.keys():
                    removed.append((item, list(missing)))
            self._emit(
                MENU_PATH, MENU, "ItemsPropertiesUpdated", V("(a(ia{sv})a(ias))", (updated, removed))
            )
            return
        self._revision = (self._revision + 1) % (1 << 32)
        self._emit(MENU_PATH, MENU, "LayoutUpdated", V("(ui)", (self._revision, 0)))

    def _property(self, bus, sender, path, interface, key):
        return self._props[interface].get(key)

    def _attributes(self, item, keys):
        props = self._nodes[item][0]
        return {k: v for k, v in props.items() if not keys or k in keys}

    def _layout(self, item, depth, keys):
        children = self._nodes[item][1] if depth else []
        return (
            item,
            self._attributes(item, keys),
            [V("(ia{sv}av)", self._layout(child, depth - 1, keys)) for child in children],
        )

    def _call(self, bus, sender, path, interface, method, parameters, invocation):
        args = parameters.unpack()
        if interface == ITEM:
            invocation.return_value(None)
            if method in ("Activate", "SecondaryActivate") and not self._closed:
                self._activate(*(args if self._power else ()))
            return
        callbacks = []
        reply = None
        try:
            if method == "GetLayout":
                reply = V("(u(ia{sv}av))", (self._revision, self._layout(*args)))
            elif method == "GetGroupProperties":
                items, keys = args
                reply = V(
                    "(a(ia{sv}))",
                    (
                        [
                            (i, self._attributes(i, keys))
                            for i in (items or self._nodes)
                            if i in self._nodes
                        ],
                    ),
                )
            elif method == "GetProperty":
                item, key = args
                reply = V("(v)", (self._nodes[item][0][key],))
            elif method == "AboutToShow":
                if args[0] not in self._nodes:
                    raise KeyError(args[0])
                reply = V("(b)", (False,))
            elif method == "AboutToShowGroup":
                reply = V("(aiai)", ([], [i for i in args[0] if i not in self._nodes]))
            elif method in ("Event", "EventGroup"):
                errors = []
                for item, event, _, _ in [args] if method == "Event" else args[0]:
                    if item not in self._nodes:
                        errors.append(item)
                    elif event == "clicked" and item in self._actions:
                        callbacks.append(self._actions[item])
                if method == "EventGroup":
                    reply = V("(ai)", (errors,))
                elif errors:
                    raise KeyError(errors[0])
        except KeyError as exc:
            invocation.return_dbus_error(
                MENU + ".Error.InvalidMenuItem",
                (
                    f"Menu item or property not found. {exc}"
                    if is_english()
                    else f"菜单项目或属性不存在，{exc}"
                ),
            )
            return
        invocation.return_value(reply)
        for callback in callbacks:
            if not self._closed:
                callback()

    def close(self):
        if self._closed:
            return
        self._closed = True
        self._vanished()
        if self._watch:
            Gio.bus_unwatch_name(self._watch)
        if self._owner:
            Gio.bus_unown_name(self._owner)
        for registration in self._objects:
            self._bus.unregister_object(registration)
        self._objects.clear()
        self._actions.clear()
        if self._power and self._bus is not None and not self._bus.is_closed():
            self._bus.close(None, None, None)
