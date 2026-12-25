"""Hold the desktop's idle inhibitor while the selected profile requests it."""

from gi.repository import Gio, GLib, Gtk

from i18n import tr


class ScreenIdle:
    BUS = "org.freedesktop.ScreenSaver"
    PATH = "/org/freedesktop/ScreenSaver"

    def __init__(self, app, window, notify):
        self.app = app
        self.window = window
        self.notify = notify
        self.watch = 0
        self.request = None
        self.desktop = None
        self.gtk_cookie = 0

    def set_active(self, active):
        if bool(self.watch) == active:
            return
        if active:
            self.watch = Gio.bus_watch_name(
                Gio.BusType.SESSION,
                self.BUS,
                Gio.BusNameWatcherFlags.NONE,
                self._appeared,
                self._vanished,
            )
        else:
            Gio.bus_unwatch_name(self.watch)
            self.watch = 0
            self.request = None
            self._release()

    def _reason(self):
        return tr("当前性能方案需要保持屏幕常亮", "Keep the screen on for the active profile")

    def _appeared(self, bus, name, owner):
        if not self.watch:
            return
        self.request = request = object()

        def acquired(connection, result):
            try:
                (cookie,) = connection.call_finish(result).unpack()
            except GLib.Error:
                if request is self.request:
                    self._fallback()
                return
            # A slow reply may arrive after switching profiles or restarting the desktop service.
            if request is not self.request:
                self._release_desktop(connection, owner, cookie)
                return
            self._release()
            self.desktop = (connection, owner, cookie)

        bus.call(
            owner,
            self.PATH,
            self.BUS,
            "Inhibit",
            GLib.Variant("(ss)", ("CorePilot", self._reason())),
            GLib.VariantType.new("(u)"),
            Gio.DBusCallFlags.NO_AUTO_START,
            -1,
            None,
            acquired,
        )

    def _vanished(self, *_):
        self.request = None
        self.desktop = None
        if self.watch:
            self._fallback()

    def _fallback(self):
        if not self.gtk_cookie:
            self.gtk_cookie = self.app.inhibit(
                self.window, Gtk.ApplicationInhibitFlags.IDLE, self._reason()
            )
        if not self.gtk_cookie:
            self.notify(tr("桌面无法保持屏幕常亮。", "The desktop could not keep the screen on."))

    def _release_desktop(self, bus, owner, cookie):
        bus.call(
            owner,
            self.PATH,
            self.BUS,
            "UnInhibit",
            GLib.Variant("(u)", (cookie,)),
            None,
            Gio.DBusCallFlags.NO_AUTO_START,
            -1,
            None,
            None,
        )

    def _release(self):
        if self.desktop:
            self._release_desktop(*self.desktop)
            self.desktop = None
        if self.gtk_cookie:
            self.app.uninhibit(self.gtk_cookie)
            self.gtk_cookie = 0
