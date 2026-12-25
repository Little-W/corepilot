# ruff: noqa: E402
"""CorePilot appearance, sampling and desktop integration preferences."""

import os
from pathlib import Path

import gi

from i18n import LANGUAGES, is_english, language, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GLib, Gtk

from gtk_style import choice_factory, page_body

PERIODS = {
    250: tr("0.25 秒", "0.25 seconds"),
    500: tr("0.5 秒", "0.5 seconds"),
    1000: tr("1 秒", "1 second"),
    2000: tr("2 秒", "2 seconds"),
    5000: tr("5 秒", "5 seconds"),
}
ICONS = {
    "app": tr("应用图标", "App icon"),
    "temp": tr("CPU 温度", "Processor temperature"),
    "load": tr("CPU 负载", "Processor load"),
    "watts": tr("封装功耗", "Processor power"),
    "gpu": tr("GPU 温度", "Graphics temperature"),
}
THEMES = {"system": tr("跟随系统", "System"), "dark": tr("深色", "Dark"), "light": tr("浅色", "Light")}
SCHEMES = {
    "system": Adw.ColorScheme.DEFAULT,
    "dark": Adw.ColorScheme.FORCE_DARK,
    "light": Adw.ColorScheme.FORCE_LIGHT,
}


def _autostart_file():
    base = os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config"
    return Path(base) / "autostart" / "corepilot.desktop"


def _autostart_enabled():
    path = _autostart_file()
    if not path.is_file():
        return False
    entry = GLib.KeyFile()
    try:
        entry.load_from_file(str(path), GLib.KeyFileFlags.NONE)
        if not entry.get_string("Desktop Entry", "Exec").strip():
            return False
        if "Hidden" in entry.get_keys("Desktop Entry")[0]:
            return not entry.get_boolean("Desktop Entry", "Hidden")
        return True
    except GLib.Error:
        return False


def _autostart(enabled):
    path = _autostart_file()
    if not enabled:
        path.unlink(missing_ok=True)
        return
    binary = os.environ.get("COREPILOT_BIN") or str(Path.home() / ".local/bin/corepilot")
    if not Path(binary).is_absolute() or not binary.isprintable():
        raise ValueError(
            tr("请检查 CorePilot 启动程序的路径", "Check the path to the CorePilot launcher")
        )
    # Escape the quoted Exec argument before KeyFile applies desktop entry escaping.
    escaped = "".join("\\" + c if c in '\\"$`' else c for c in binary).replace("%", "%%")
    entry = GLib.KeyFile()
    for key, value in {
        "Type": "Application",
        "Name": "CorePilot",
        "Exec": f'"{escaped}" --tray',
        "TryExec": str(binary),
        "Icon": "io.corepilot.CorePilot",
        "Terminal": "false",
        "StartupNotify": "false",
    }.items():
        entry.set_string("Desktop Entry", key, value)
    path.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
    entry.save_to_file(str(path))


class Prefs(Gtk.ScrolledWindow):
    """Shared config values are persisted by the host. Display pause is session-local."""

    def __init__(self, config, on_change, notify, on_restart=None):
        super().__init__(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True, hexpand=True)
        self.config = config
        self.on_change = on_change
        self.notify = notify
        self.paused = False
        self._loading = False
        self._busy = False
        self._animations_disabled = False
        self._switches = {}
        self._choices = {}
        self._box = page_body(self)

        group = self._group(tr("外观", "Appearance"))
        self.language = self._combo(
            group,
            "language",
            tr("界面语言", "Language"),
            LANGUAGES,
            language(),
            "preferences-desktop-locale-symbolic",
        )
        self.restart = Gtk.Button(
            label=tr("重新启动", "Restart"), valign=Gtk.Align.CENTER, css_classes=["suggested-action"]
        )
        self.restart_row = Adw.ActionRow(
            title=tr("重启 CorePilot 后切换语言", "Restart CorePilot to change the language")
        )
        if on_restart:
            self.restart.connect("clicked", lambda *_: on_restart())
            self.restart_row.add_suffix(self.restart)
        group.add(self.restart_row)
        self.theme = self._combo(
            group,
            "theme",
            tr("颜色主题", "Color theme"),
            THEMES,
            "system",
            "applications-graphics-symbolic",
        )
        self.sidebar_pinned = self._switch(
            group,
            "sidebar_pinned",
            tr("固定显示侧边栏", "Pin the sidebar"),
            tr(
                "缩小窗口时，侧边栏仍与页面并排显示。",
                "Keep the sidebar beside the page when you narrow the window.",
            ),
        )
        self.animations = self._switch(
            group,
            "animations",
            tr("平滑动画", "Smooth scrolling"),
            tr(
                "让鼠标滚轮平滑滚动，界面动画遵循系统设置。",
                "Smooth mouse wheel scrolling. Animations follow your system settings.",
            ),
            True,
        )

        group = self._group(tr("实时监测", "Monitoring"))
        self.interval = self._combo(
            group,
            "period",
            tr("采样间隔", "Update interval"),
            PERIODS,
            1000,
            "preferences-system-time-symbolic",
        )
        self.pause = Adw.SwitchRow(
            title=tr("暂停显示", "Pause updates"),
            subtitle=tr(
                "暂停期间仍会记录数据、检查提醒条件并更新托盘读数。",
                "Recording, alerts and tray readings stay active while updates are paused.",
            ),
        )
        self.pause.connect("notify::active", self._pause)
        group.add(self.pause)
        self.monitor = self._switch(group, "monitor", tr("仅监测", "Monitor only"))
        self.safe = self._switch(
            group,
            "safe",
            tr("异常退出后暂停自动切换", "Pause automatic switching after a crash"),
            tr(
                "再次启动时保留自动切换设置，待手动恢复后生效。",
                "Your rules stay saved. Resume them when you are ready.",
            ),
            True,
        )

        group = self._group(tr("桌面集成", "Desktop"))
        self.notifications = self._switch(
            group,
            "notifications",
            tr("桌面通知", "Notifications"),
            tr(
                "方案自动切换、温度或电量达到提醒条件时显示通知。",
                "Show notifications for automatic profile changes, temperature and battery alerts.",
            ),
            True,
        )
        self.launch = Adw.SwitchRow(
            title=tr("登录时启动 CorePilot", "Start CorePilot at sign-in"),
            subtitle=tr(
                "登录桌面后在后台启动，托盘不可用时显示主窗口。",
                "Run in the background. Show the window if the system tray is unavailable.",
            ),
        )
        self.launch.connect("notify::active", self._launch)
        group.add(self.launch)
        self.top = Adw.SwitchRow(
            title=tr("窗口置顶", "Keep on top"),
            subtitle=tr(
                "请使用桌面环境的窗口菜单设置置顶。",
                "Use your desktop's window menu to keep CorePilot on top.",
            ),
            sensitive=False,
        )
        group.add(self.top)

        self.tray_group = self._group(tr("系统托盘", "System tray"))
        self.icon = self._combo(
            self.tray_group, "icon", tr("应用托盘图标", "Tray icon"), ICONS, "app", "computer-symbolic"
        )
        self.power_tray = self._switch(
            self.tray_group,
            "power_tray",
            tr("显示电源管理图标", "Show power icon"),
            tr(
                "点击电源管理图标切换性能方案或临时调节风扇。",
                "Click the power icon to switch profiles or adjust the fans.",
            ),
            True,
        )
        self.hide = self._switch(
            self.tray_group, "start_hidden", tr("启动时隐藏主窗口", "Hide the main window at startup")
        )
        self.tray = self._switch(
            self.tray_group, "tray", tr("关闭窗口时最小化到托盘", "Minimize to the tray when closing")
        )
        self.set_tray_available(True)
        self.set_busy(False)
        self.refresh()

    def _group(self, title):
        group = Adw.PreferencesGroup(title=title)
        self._box.append(group)
        return group

    def _switch(self, group, key, title, subtitle="", default=False):
        row = Adw.SwitchRow(title=title, subtitle=subtitle)
        self._switches[key] = (row, default)
        row.connect("notify::active", self._toggle, key)
        group.add(row)
        return row

    def _combo(self, group, key, title, choices, default, icon):
        row = Adw.ComboRow(title=title, model=Gtk.StringList.new(list(choices.values())))
        row.set_list_factory(choice_factory())
        row.add_prefix(Gtk.Image(icon_name=icon))
        self._choices[key] = (row, list(choices), default)
        row.connect("notify::selected", self._select, key)
        group.add(row)
        return row

    def _select(self, row, _, key):
        if self._loading:
            return
        value = self._choices[key][1][row.get_selected()]
        if self.config.get(key) != value:
            self.config[key] = value
            if key == "language":
                self.restart_row.set_visible(value != language())
            if key == "theme":
                self._appearance()
            self.on_change()

    def _toggle(self, row, _, key):
        value = row.get_active()
        if self._loading or self.config.get(key, self._switches[key][1]) is value:
            return
        if not row.get_sensitive():
            self.refresh()
            return
        self.config[key] = value
        if key == "animations":
            self._appearance()
        self.on_change()

    def _appearance(self):
        theme = self._choices["theme"][1][self.theme.get_selected()]
        Adw.StyleManager.get_default().set_color_scheme(SCHEMES[theme])
        settings = Gtk.Settings.get_default()
        if self.animations.get_active():
            if self._animations_disabled:
                settings.reset_property("gtk-enable-animations")
                self._animations_disabled = False
        else:
            settings.set_property("gtk-enable-animations", False)
            self._animations_disabled = True

    def _launch(self, row, _):
        if self._loading or row.get_active() == _autostart_enabled():
            return
        try:
            _autostart(row.get_active())
        except (GLib.Error, OSError, ValueError) as exc:
            self.refresh()
            self.notify(
                (
                    f"Could not change startup settings. {exc}"
                    if is_english()
                    else f"无法更改登录启动设置，{exc}"
                )
            )
            return
        self.on_change()

    def _pause(self, row, _):
        if not self._loading and self.paused != row.get_active():
            self.paused = row.get_active()
            self.on_change()

    def toggle_pause(self):
        self.pause.set_active(not self.paused)

    def set_busy(self, busy):
        self._busy = bool(busy)
        self.monitor.set_sensitive(not self._busy)
        self.restart.set_sensitive(not self._busy)
        self.monitor.set_subtitle(
            tr("请等待参数调整完成后再切换。", "Wait for the current change to finish.")
            if self._busy
            else tr(
                "暂停手动调校及自动切换方案，继续监测硬件。",
                "Pause manual changes and automatic switching. Keep monitoring.",
            )
        )

    def set_tray_available(self, available):
        for row in (self.icon, self.power_tray, self.hide, self.tray):
            row.set_sensitive(available)
        self.tray_group.set_description(
            tr(
                "托盘不可用时，主窗口会保持可见。",
                "The main window stays visible if the tray is unavailable.",
            )
            if available
            else tr(
                "当前桌面未提供系统托盘，已保留原有设置。",
                "This desktop has no system tray. Your settings are saved.",
            )
        )

    def refresh(self):
        self._loading = True
        try:
            for key, (row, default) in self._switches.items():
                value = self.config.get(key, default)
                row.set_active(value if type(value) is bool else default)
            for key, (row, keys, default) in self._choices.items():
                value = self.config.get(key, default)
                row.set_selected(keys.index(value if value in keys else default))
            self.restart_row.set_visible(list(LANGUAGES)[self.language.get_selected()] != language())
            self.launch.set_active(_autostart_enabled())
            self.pause.set_active(self.paused)
            self._appearance()
        finally:
            self._loading = False
