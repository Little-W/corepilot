# ruff: noqa: E402
"""CorePilot desktop application."""

import argparse
import ctypes
import os
import re
import signal
import sys
import time
import traceback
from datetime import datetime
from pathlib import Path

import gtk_runtime
from i18n import configure, is_english, profile_name, tr

if __name__ == "__main__":
    gtk_runtime.select()
    configure()

# Layer Shell needs to intercept Wayland requests before GTK loads libwayland-client.
if os.environ.get("WAYLAND_DISPLAY"):
    try:
        ctypes.CDLL("libgtk4-layer-shell.so.0", mode=ctypes.RTLD_GLOBAL)
    except OSError:
        pass

import gi

gi.require_version("Gdk", "4.0")
from gi.repository import Gdk

gtk_runtime.prefer_wayland(Gdk)
gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gio, GLib, GLibUnix, GObject, Gtk

import gtk_host
from gtk_bench import Bench
from gtk_bridge import Bridge
from gtk_controls import Controls
from gtk_dell import DellPage
from gtk_firmware import FirmwarePage
from gtk_gpu import GpuPage
from gtk_gpu_diagnostics import Diagnostics
from gtk_idle import ScreenIdle
from gtk_inspector import Inspector
from gtk_inventory import Devices
from gtk_modes import Modes
from gtk_plasma import power_panel, prepare_power_panel
from gtk_prefs import PERIODS, Prefs
from gtk_quick import power_summary
from gtk_resources import Resources
from gtk_scroll import WheelScroll
from gtk_session import DEFAULTS, Session
from gtk_shell import RESOURCES, TITLES, Shell
from gtk_stats import Dashboard, fmt
from gtk_style import plan_icon
from gtk_tray import Tray
from recorder import Recorder

CONF = Path(GLib.get_user_config_dir()) / "corepilot/settings.json"
EDITABLE = ("frequency", "power", "voltage", "cooling", "dell")


class Window(Session):
    def __init__(self, app, win, command="", filename=CONF, transport=Bridge):
        self.app, self.win = app, win
        self.scroll = WheelScroll(win)
        self.screen_idle = ScreenIdle(app, win, self.notify)
        self.init_session(filename)
        self.shell = None
        self.alerting = False
        self.hardware = {}
        self.inventory_requested = False
        self.recorder = None
        self.last = None
        self.flags = None
        self.tray_available = None
        self.power_tray = self.quick = None
        self.next_sample = self.next_devices = self.next_slow = 0
        self.hidden_until = 0
        self.prefs = Prefs(self.config, self.changed, self.notify, self.restart_language)
        self.controls = Controls()
        self.dell = DellPage(on_initialize=self.rgb)
        self.dell.cooling.connect(
            "map", lambda *_: self.dell.update_sensors(self.last or {}, self.hardware)
        )
        self.gpu = GpuPage(
            self.gpu_profiles, self.notify, on_device=lambda pci: self.open_device("graphics", pci)
        )
        self.diagnostics = Diagnostics(self.gpu, query_api=lambda pci: self.bridge.graphics_info(pci))
        self.firmware = FirmwarePage(
            self.write_fw, self.reload, self.notify, on_device=self.open_device
        )
        self.bench = Bench(self.records, self.changed, self.notify)
        self.modes = Modes(self.config, self.saved, self.changed, self.profile, self.notify)
        self.modes.on_capture = self.capture_profile
        self.modes.on_save = lambda: self.changed(require_save=True)
        self.inspector = Inspector()
        self.devices = Devices(
            self.open,
            notify=self.notify,
            refresh=self.refresh_inventory,
            diagnostics=self.diagnostics,
        )
        self.dashboard = Dashboard(self.reset, self.limit_details)
        self.pages = dict(
            dashboard=self.dashboard,
            inspector=self.inspector,
            devices=self.devices,
            frequency=self.controls.frequency,
            power=self.controls.power,
            voltage=self.controls.voltage,
            cooling=self.dell.cooling,
            dell=self.dell,
            gpu=self.gpu,
            bench=self.bench,
            firmware=self.firmware,
            preferences=self.prefs,
            profiles=self.modes.profiles,
            rules=self.modes.rules,
        )
        self.tray = Tray(app, self.toggle_visibility)
        self.shell = Shell(win, self.pages, self)
        self.prefs.sidebar_pinned.bind_property(
            "active",
            self.shell.pin,
            "active",
            GObject.BindingFlags.BIDIRECTIONAL | GObject.BindingFlags.SYNC_CREATE,
        )
        self.resources = Resources(self.shell.stack.get_child_by_name(RESOURCES), self.open_device)
        self.win.connect("close-request", self.close_requested)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self.cancel_trial)
        self.win.add_controller(keys)
        self.controls.connect("field-edited", self.edited_field)
        self.dell.connect("field-edited", self.edited_field)
        self.bench.action.connect_after("clicked", lambda *_: self.sync())
        self.win.lookup_action("interface-style").connect_after("activate", self.theme)
        self.bridge = transport(self.receive, self.lost, self.device_update)
        self.config["unclean"] = True
        self.save()
        self.sync()
        self.timer = GLib.timeout_add(125, self.tick)
        if self.save_error:
            self.notify(self.save_error)
        elif self.safe_start:
            self.notify(
                tr(
                    "上次未正常退出，自动切换已暂停。",
                    "CorePilot closed unexpectedly. Automatic switching is paused.",
                )
            )
        if command in ("tray", "quick") or (not command and self.config.get("start_hidden")):
            self.hidden_until = time.monotonic() + 5
            self.win.set_visible(False)
        if command:
            self.command(command)

    def theme(self, _, value):
        self.config["theme"] = {"force-light": "light", "force-dark": "dark"}.get(
            value.get_string(), "system"
        )
        self.prefs.refresh()
        self.changed()

    def save_draft(self):
        if not self.available:
            return
        try:
            self.modes.save_draft(self.cpu_changes())
        except (KeyError, ValueError) as e:
            self.notify(str(e))

    def reconnect(self):
        if not self.closing and self.bridge.ready and not self.power_owner.get("active"):
            self.bridge.send("take_power")
            self.read()

    def edited_field(self, *_):
        if self.shell:
            self.sync()
            self.maintain(time.monotonic())

    def tick(self):
        if self.closing:
            return False
        now = time.monotonic()
        if now >= self.next_sample:
            period = self.config.get("period", 1000)
            self.next_sample = now + (period if period in PERIODS else 1000) / 1000
            self.bridge.poll(now >= self.next_devices)
            if now >= self.next_devices:
                self.next_devices = now + 2
        if now >= self.next_slow:
            self.next_slow = now + 0.5
            self.bench.poll()
            self.maintain(now)
            self.sync()
        if self.tray_available != self.tray.available:
            self.tray_available = self.tray.available
            self.prefs.set_tray_available(self.tray_available)
            if not self.tray_available and not self.hidden_until and not self.win.get_visible():
                self.present()
        if self.hidden_until:
            if self.tray.available:
                self.win.set_visible(False)
                self.hidden_until = 0
            elif now > self.hidden_until:
                self.present()
        return True

    def reset(self):
        self.dashboard.reset()
        self.inspector.reset()
        self.devices.peaks.clear()
        self.notify(tr("已重置本次监测的峰值和限制记录。", "Peak readings and limit history cleared."))

    def limit_details(self):
        self.inspector.select(2)
        self.open("inspector")

    def open_device(self, section, pci=None):
        if not self.closing:
            self.devices.select(section, pci)
            self.open("devices")

    def refresh_inventory(self):
        if not self.closing:
            self.inventory_requested = True
            self.bridge.refresh_inventory()

    def reload(self):
        if self.closing:
            return
        if self.shell and self.shell.current == "devices":
            self.devices.reload()
        else:
            super().reload()

    def device_update(self, data):
        if self.closing:
            return
        board_update = data is self.hardware
        self.hardware = data
        if not self.prefs.paused or not self.devices.data or self.inventory_requested or board_update:
            if not board_update:
                self.inventory_requested = False
            self.devices.feed({**self.bridge.report, "firmware_memory": self.settings.get("fw_ifr")})

    def display(self, r):
        now = datetime.now()
        r.update(
            time=now.strftime("%H:%M:%S"),
            timestamp=now.isoformat(timespec="milliseconds"),
            monotonic=time.monotonic(),
        )
        if not self.prefs.paused:
            self.dashboard.set_devices(self.hardware, self.settings)
        self.dashboard.enrich(r, self.hardware, self.settings, self.dashboard.gpu_id)
        r["gpu"] = max(
            (g["temp"] for g in self.hardware.get("gpus", []) if g.get("temp") is not None),
            default=None,
        )
        self.last = r
        self.alerting = True
        try:
            self.modes.check_alerts(r)
        finally:
            self.alerting = False
        if not self.prefs.paused:
            self.dashboard.feed(r)
            self.inspector.feed(r, devices=self.hardware, render=self.inspector.get_mapped())
            self.devices.sample(r)
            if self.dell.cooling.get_mapped():
                self.dell.update_sensors(r, self.hardware)
        if self.recorder:
            try:
                self.recorder.write(r, self.hardware)
            except (ValueError, OSError) as exc:
                self.stop_recording()
                self.notify(
                    (f"Could not save the log. {exc}" if is_english() else f"无法写入 CSV，{exc}")
                )
        detail = (
            f"CPU  {fmt(r.get('temp'))} °C   ·   {fmt(r.get('load'))}%   ·   {fmt(r.get('watts'), 1)} W"
        )
        value = r.get(self.config.get("icon", "app"))
        self.tray.update(
            "CorePilot   " + detail,
            round(value) if isinstance(value, (float, int)) else None,
            bool(self.modes.alerted),
        )

    def log(self):
        if self.recorder:
            self.stop_recording()
            self.notify(tr("已停止记录。", "Recording stopped."))
            return
        self.present()
        if not self.last:
            self.notify(tr("请等待首次采样。", "Waiting for the first reading."))
            return

        def done(dialog, res):
            try:
                f = dialog.save_finish(res)
                if not f or self.closing or self.recorder:
                    return
                if not f.get_path():
                    raise ValueError(tr("请选择本地文件。", "Choose a local file."))
                self.recorder = Recorder(f.get_path(), self.last, self.hardware)
                self.recorder.write(self.last, self.hardware)
            except GLib.Error as exc:
                if not exc.matches(Gtk.DialogError.quark(), Gtk.DialogError.DISMISSED):
                    self.notify(str(exc))
                return
            except (ValueError, OSError) as exc:
                self.stop_recording()
                self.notify(str(exc))
                return
            self.shell.rec.set_icon_name("media-playback-stop-symbolic")
            self.shell.rec.add_css_class("error")
            self.shell.rec.set_tooltip_text(tr("停止记录 CSV", "Stop recording"))
            self.notify(tr("正在记录传感器数据。", "Recording sensor readings."))

        dialog = Gtk.FileDialog(
            title=tr("将监测数据保存为 CSV", "Save readings as a CSV file"),
            initial_name=datetime.now().strftime("CorePilot-%Y%m%d-%H%M%S.csv"),
        )
        dialog.save(self.win, None, done)

    def stop_recording(self):
        if self.recorder:
            try:
                self.recorder.close()
            except OSError as e:
                self.notify(str(e))
            self.recorder = None
        self.shell.rec.set_icon_name("media-record-symbolic")
        self.shell.rec.remove_css_class("error")
        self.shell.rec.set_tooltip_text(tr("开始记录 CSV", "Record sensor readings"))

    def pause_auto(self):
        if self.config.get("monitor") or self.pending:
            return

        def update():
            self.config["auto_paused"] = not self.config.get("auto_paused", False)
            self.config["sync_policy"] = True
            self.changed()
            self.modes.refresh()

        if self.config.get("auto_paused"):
            self.present()
            self.shell.confirm(
                tr("恢复自动切换", "Resume automatic switching"),
                tr(
                    "条件满足时会立即应用对应方案。",
                    "Matching rules will apply their profiles immediately.",
                ),
                tr("恢复", "Resume"),
                update,
            )
        else:
            update()

    def toggle_power(self, x=0, y=0):
        if self.closing:
            return
        if self.quick is None:
            self.quick = power_panel(self)
        self.quick.toggle(x, y)

    def power_menu(self, title, selected):
        enabled = self.config.get("power_tray", True)
        if not enabled and self.power_tray is not None:
            self.power_tray.close()
            self.power_tray = None
            if self.quick:
                self.quick.shutdown()
                self.quick = None
        if not enabled:
            return
        if self.power_tray is None:
            self.power_tray = Tray(self.app, self.toggle_power, power=True)
            if self.quick is None:
                self.quick = prepare_power_panel(self)
        can_restore = self.pending and (self.temporary_fans or self.recovery_only)
        state = self.status_text() if can_restore else title
        self.power_tray.update(f"{power_summary(self)}\n{state}", None, False)
        entries = [
            (tr("电源管理", "Power management"), self.toggle_power, True, None),
            (state, None, False, None),
        ]
        if can_restore:
            entries.append(
                (tr("恢复原值", "Restore"), lambda: self.finish(False), not self.working, None)
            )
        custom = [
            (
                profile_name(name, self.saved),
                lambda n=name: self.profile(n),
                self.available,
                selected == name,
            )
            for name in self.saved
            if name not in DEFAULTS
        ]
        if custom:
            entries.append((tr("其他方案", "Other profiles"), custom, self.available, None))
        entries.extend(
            [
                None,
                (tr("管理性能方案", "Manage profiles"), lambda: self.open("profiles"), True, None),
                (tr("风扇与散热", "Cooling"), lambda: self.open("cooling"), True, None),
                (tr("打开 CorePilot", "Open CorePilot"), self.present, True, None),
            ]
        )
        self.power_tray.set_menu(entries)

    def tray_menu(self, selected, title, can_capture):
        self.power_menu(title, selected)
        available = self.available
        listed = [
            (
                profile_name(name, self.saved),
                lambda n=name: self.profile(n),
                available,
                selected == name,
            )
            for name in self.saved
        ]
        if not selected:
            listed.insert(0, (title, None, False, True))
        listed.extend(
            [
                None,
                (
                    tr("保存当前配置为方案", "Save current settings as a profile"),
                    self.capture_profile,
                    can_capture,
                    None,
                ),
            ]
        )
        entries = [
            (tr("打开 CorePilot", "Open CorePilot"), self.present, True, None),
            (tr("电源快捷面板", "Quick settings"), self.toggle_power, True, None),
            (tr("性能方案", "Profiles"), listed, bool(listed), None),
            (
                tr("暂停自动切换", "Pause automatic switching"),
                self.pause_auto,
                not self.config.get("monitor") and not self.pending,
                bool(self.config.get("auto_paused")),
            ),
            (tr("风扇与散热", "Cooling"), lambda: self.open("cooling"), True, None),
            (tr("键盘灯效", "Keyboard lighting"), lambda: self.open("dell"), True, None),
            None,
            (tr("暂停显示", "Pause updates"), self.prefs.toggle_pause, True, self.prefs.paused),
            (
                tr("停止记录", "Stop recording")
                if self.recorder
                else tr("记录 CSV", "Record readings"),
                self.log,
                True,
                None,
            ),
            (tr("精简视图", "Compact view"), self.compact, True, bool(self.win.props.summary_mode)),
            (tr("重置峰值", "Clear peaks"), self.reset, True, None),
            (tr("偏好设置", "Preferences"), lambda: self.open("preferences"), True, None),
            None,
            (tr("退出", "Quit"), self.quit, True, None),
        ]
        self.tray.set_menu(entries)

    def sync(self):
        s = self.shell
        if not s or self.closing:
            return
        active = self.power_owner.get("active", False)
        connected = bool(self.bridge and self.bridge.ready)
        mode = self.selected_profile
        title = self.selection_title(mode)
        can_capture = self.can_capture
        busy = self.pending or self.working
        blocked = bool(not self.available)
        s.prepare_profile_menus(mode, title, not blocked, can_capture)
        guard = busy or self.bench.running
        monitoring = bool(self.config.get("monitor"))
        self.screen_idle.set_active(
            active
            and connected
            and not monitoring
            and bool(mode)
            and mode in self.config.get("awake_profiles", ())
            and (not self.pending or self.temporary_fans)
        )
        flags = blocked, guard, monitoring, self.gpu.busy(), connected, active
        if flags != self.flags:
            self.flags = flags
            self.prefs.set_busy(guard or self.gpu.busy())
            for page in EDITABLE:
                self.pages[page].set_sensitive(not blocked)
            self.firmware.set_monitor_only(blocked)
            self.devices.set_monitor_only(monitoring)
            self.gpu.set_monitor_only(guard or monitoring or not active)
            self.modes.set_monitor_only(blocked)
            self.bench.set_monitor_only(busy or self.gpu.busy())
        paused = self.config.get("auto_paused") and not monitoring
        state = (
            tr("自动切换已暂停", "Automatic switching paused")
            if paused or (self.service.get("held") and self.service.get("enabled"))
            else tr("自动切换运行中", "Automatic switching on")
            if self.service.get("enabled")
            else tr("自动切换已停用", "Automatic switching off")
        )
        self.modes.set_status(
            "  ·  ".join(
                filter(
                    None,
                    (
                        state,
                        title if self.service.get("active") else None,
                        self.service.get("reason"),
                        self.service.get("issue"),
                    ),
                )
            )
        )
        self.modes.set_selection(mode, bool(mode) and (not self.pending or self.temporary_fans))
        self.modes.capture.set_sensitive(can_capture)
        s.mode.set_label(title)
        icon = plan_icon(mode, self.saved.get(mode, {}))
        if s.power_icon.get_icon_name() != icon:
            s.power_icon.set_from_icon_name(icon)
        if not active:
            detail = (
                tr("电源管理未接管", "System manages power")
                if connected
                else tr("硬件服务未连接", "Service disconnected")
            )
        elif monitoring:
            detail = tr("仅监测", "Monitor only")
        elif self.temporary_fans:
            detail = (
                tr("风扇调节不限时", "Fans set until exit")
                if not self.fan_duration
                else tr("临时调节风扇", "Temporary fan settings")
            )
        elif self.pending:
            detail = (
                tr("等待恢复", "Restore pending") if self.recovery_only else tr("试用中", "Preview")
            )
        elif paused:
            detail = tr("自动切换已暂停", "Auto switching paused")
        else:
            detail = (
                tr("自动切换", "Automatic switching")
                if self.service.get("enabled")
                else tr("CorePilot 管理电源", "CorePilot manages power")
            )
        s.owner.set_label(
            detail + (tr("  ·  已暂停显示", "  ·  Updates paused") if self.prefs.paused else "")
        )
        power_status = (
            self.power_owner.get("message")
            or self.service.get("issue")
            or tr("正在连接硬件服务", "Connecting to the hardware service")
        )
        s.mode_button.set_tooltip_text(
            (
                f"{title} · {detail}\n{power_status}\nClick to switch profiles"
                if is_english()
                else f"{title} · {detail}\n{power_status}\n点击切换性能方案"
            )
        )
        (s.power_icon.add_css_class if active else s.power_icon.remove_css_class)("status-active")
        try:
            dirty = bool(self.cpu_changes())
        except ValueError:
            dirty = True
        s.bar.set_reveal_child(
            self.pending
            or (
                not self.win.props.summary_mode
                and (dirty or s.current in EDITABLE or s.current == "profiles")
            )
        )
        s.keep.set_visible(self.pending and not self.recovery_only and not self.temporary_fans)
        s.keep.set_sensitive(not self.working and time.monotonic() < self.deadline)
        s.revert.set_visible(self.pending)
        s.revert.set_sensitive(not self.working)
        for b in (s.reload, s.undo, s.apply):
            b.set_visible(not self.pending)
        s.reload.set_sensitive(connected and not self.working)
        s.undo.set_sensitive(not blocked and bool(self.undo))
        s.store.set_visible(not self.pending and dirty)
        s.store.set_sensitive(not blocked)
        s.retry.set_visible(not active and connected and not self.working)
        s.apply.set_sensitive(not blocked and dirty)
        note = (
            tr("有未应用的修改", "Unapplied changes")
            if dirty and not busy and not blocked
            else self.status_text()
        )
        s.status.set_label(note)
        s.status.set_tooltip_text(note)
        self.tray_menu(mode, title, can_capture)
        if self.quick and self.quick.get_visible():
            self.quick.refresh()

    def compact(self):
        self.present()
        if not self.win.props.summary_mode:
            self.shell.go(RESOURCES)
        self.shell.stack.get_child_by_name(RESOURCES).activate_action("graph.summary", None)

    def notify(self, text, *, automatic=False):
        if self.closing or not self.shell:
            return
        if not automatic:
            if self.quick and self.quick.get_visible() and not self.alerting:
                self.quick.toast(text)
                return
            self.shell.toast(text)
        if self.config.get("notifications", True) and (
            automatic or self.alerting or not self.win.get_visible()
        ):
            note = Gio.Notification.new("CorePilot")
            note.set_body(str(text))
            note.set_default_action("app.modes" if automatic else "app.show")
            self.app.send_notification("profile-switch" if automatic else None, note)

    def cancel_trial(self, _keys, key, *_):
        if key == Gdk.KEY_Escape and self.pending and not self.win.get_visible_dialog():
            self.finish(False)
            return True
        return False

    def toggle_visibility(self):
        if (
            self.win.get_visible()
            and self.tray.available
            and not ((self.pending and not self.temporary_fans) or self.working or self.gpu.busy())
        ):
            self.win.set_visible(False)
        else:
            self.present()

    def present(self):
        if self.closing:
            return
        if self.quick:
            self.quick.set_visible(False)
        self.hidden_until = 0
        self.win.present()

    def open(self, page):
        self.present()
        self.shell.go(page)

    def command(self, cmd):
        if self.closing or cmd == "tray":
            return
        if cmd == "quick":
            self.toggle_power()
            return
        self.present()
        if not cmd:
            return
        if cmd.startswith("page:"):
            self.shell.go(cmd[5:])
            return
        if not self.settings:
            self.requested = cmd
            return
        if cmd == "g":
            self.game()
        elif cmd.startswith("name:"):
            name = cmd[5:]
            if name not in self.saved:
                name = next((k for k in self.saved if profile_name(k, self.saved) == name), name)
            self.profile(name)
        elif cmd in ("1", "2", "3", "4"):
            i = int(cmd) - 1
            if i < len(self.saved):
                self.profile(list(self.saved)[i])
            else:
                self.notify(tr("此位置尚未保存方案。", "No profile saved here."))

    def about(self):
        if isinstance(self.win.get_visible_dialog(), Adw.AboutDialog):
            return
        display = self.win.get_display()
        backend = type(display).__name__ if display is not None else "unknown"
        debug_info = "\n".join(
            [
                f"CorePilot: {gtk_host.VERSION} ({gtk_host.APP_ID})",
                f"Python: {sys.version.split()[0]}",
                f"GTK: {Gtk.get_major_version()}.{Gtk.get_minor_version()}.{Gtk.get_micro_version()}",
                f"Libadwaita: {Adw.get_major_version()}.{Adw.get_minor_version()}.{Adw.get_micro_version()}",
                f"Display: {backend} ({os.environ.get('XDG_SESSION_TYPE', 'unknown')})",
                f"Language: {tr('简体中文 (zh)', 'English (en)')}",
            ]
        )
        dlg = Adw.AboutDialog(
            application_name="CorePilot",
            application_icon=gtk_host.APP_ID,
            developer_name="Yusen",
            developers=["Yusen https://github.com/Little-W"],
            version=gtk_host.VERSION,
            website="https://github.com/Little-W/corepilot",
            issue_url="https://github.com/Little-W/corepilot/issues",
            copyright="© 2026 Yusen",
            license_type=Gtk.License.GPL_3_0_ONLY,
            comments=tr(
                "面向 Linux 桌面的系统监测、性能调校与电源管理应用。\n\n"
                "集成实时传感器监测、应用与系统服务管理、设备硬件信息、"
                "处理器与显卡性能调校、风扇与键盘灯效控制，以及基于方案与条件的自动切换。",
                "A Linux desktop application for system monitoring, performance tuning "
                "and power management.\n\n"
                "Brings together live telemetry, process and service management, hardware "
                "details, CPU and GPU tuning, fan and keyboard lighting controls, and "
                "rule-based automatic profile switching.",
            ),
            debug_info=debug_info,
            debug_info_filename="corepilot-debug-info.txt",
        )
        dlg.add_link(
            tr("使用指南", "User Guide"),
            tr(
                "https://github.com/Little-W/corepilot/blob/main/GUIDE.md",
                "https://github.com/Little-W/corepilot/blob/main/GUIDE.en.md",
            ),
        )
        dlg.add_link(
            tr("构建与许可说明", "Build and License Notes"),
            "https://github.com/Little-W/corepilot/blob/main/BUILD.md",
        )
        dlg.add_credit_section(
            tr("集成与改编的开源项目", "Open Source Components"),
            [
                "Mission Center 1.2.0 https://gitlab.com/mission-center-devs/mission-center",
                "LACT 0.10.1 https://github.com/ilya-zlobintsev/LACT",
                "undervolt https://github.com/georgewhewell/undervolt",
                "libcpuid 0.8.2 https://github.com/anrieff/libcpuid",
                "NVTOP https://github.com/Syllo/nvtop",
                "Waywallen (WheelScrollAnimator)",
            ],
        )
        dlg.add_acknowledgement_section(
            tr("参考资料与致谢", "References and Acknowledgements"),
            [
                "CPU-X https://github.com/TheTumultuousUnicornOfDarkness/CPU-X",
                "Linux Kernel (turbostat / Alienware WMI) https://www.kernel.org",
                "PowerMonkey https://github.com/psyq321/PowerMonkey",
                "OpenRGB https://github.com/CalcProgrammer1/OpenRGB",
                "AlienFX Tools https://github.com/T-Troll/alienfx-tools",
                "alienfx-leds https://github.com/Zeecka/alienfx-leds",
                "Dell G Series Controller https://github.com/cemkaya-mpi/Dell-G-Series-Controller",
            ],
        )
        dlg.add_legal_section(
            "Mission Center 1.2.0",
            "© Mission Center Developers",
            Gtk.License.GPL_3_0_ONLY,
            None,
        )
        dlg.add_legal_section(
            "LACT 0.10.1",
            "© 2023 Ilya Zlobintsev",
            Gtk.License.MIT_X11,
            None,
        )
        dlg.add_legal_section(
            "undervolt",
            "© George Whewell",
            Gtk.License.GPL_2_0,
            None,
        )
        dlg.add_legal_section(
            "libcpuid 0.8.2",
            "© 2008 Veselin Georgiev",
            Gtk.License.BSD,
            None,
        )
        dlg.add_legal_section(
            "Waywallen (WheelScrollAnimator)",
            "© 2026 hypengw",
            Gtk.License.MIT_X11,
            None,
        )
        dlg.add_legal_section(
            "NVTOP (Magpie)",
            "© Maxime Schmitt and contributors",
            Gtk.License.GPL_3_0,
            None,
        )
        dlg.present(self.win)

    def guide(self):
        f = gtk_host.ROOT / tr("GUIDE.md", "GUIDE.en.md")
        try:
            lines = f.read_text(encoding="utf8").splitlines()
        except OSError as exc:
            self.notify(str(exc))
            return
        dialog = Adw.Dialog(
            title=tr("CorePilot 使用指南", "CorePilot user guide"),
            content_width=740,
            content_height=660,
        )
        view = Adw.ToolbarView()
        view.add_top_bar(Adw.HeaderBar())
        body = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL,
            spacing=10,
            margin_top=12,
            margin_bottom=24,
            margin_start=24,
            margin_end=24,
        )
        for raw in lines:
            if not raw or raw.startswith("# "):
                continue
            text = re.sub(r"\[([^]]+)\]\([^)]+\)", r"\1", raw.replace(chr(96), ""))
            heading = text.startswith("## ")
            row = Gtk.Label(
                label=text.removeprefix("## ").removeprefix("- "), xalign=0, selectable=True, wrap=True
            )
            if heading:
                row.add_css_class("title-3")
                row.set_margin_top(12)
            body.append(row)
        view.set_content(Gtk.ScrolledWindow(child=body, hscrollbar_policy=Gtk.PolicyType.NEVER))
        dialog.set_child(view)
        dialog.present(self.win)

    def close_requested(self, *_):
        if (
            self.config.get("tray")
            and self.tray.available
            and not ((self.pending and not self.temporary_fans) or self.working or self.gpu.busy())
        ):
            self.win.set_visible(False)
            return True
        self.quit()
        return True

    def quit(self):
        if self.closing:
            return
        if self.pending or self.edited() or self.gpu.busy() or self.bench.running:
            self.present()
            self.shell.confirm(
                tr("退出 CorePilot", "Quit CorePilot"),
                tr(
                    "停止正在执行的测试，放弃尚未提交的编辑，并恢复未确认的调校参数。",
                    "This stops any tests, discards unsaved edits and restores unconfirmed settings.",
                ),
                tr("退出", "Quit"),
                self.app.quit,
            )
        else:
            self.app.quit()

    def restart_language(self):
        if self.closing or self.save_error:
            return
        if (
            self.pending
            or self.working
            or self.gpu.busy()
            or self.edited()
            or self.quick_editing
            or self.bench.running
            or self.recorder
            or self.win.get_visible_dialog()
        ):
            self.notify(
                tr(
                    "请先处理未保存的更改、测试或记录，再重新启动。",
                    "Finish pending changes, tests or recording before restarting.",
                )
            )
            return
        if not self.save():
            return
        self.app.restart_language = True
        self.app.quit()

    def shutdown(self):
        if self.closing:
            return
        self.closing = True
        self.screen_idle.set_active(False)
        GLib.source_remove(self.timer)
        if getattr(self.app, "restart_language", False) is True:
            self.app.power_connection = self.bridge.handover()
        self.bridge.close()
        self.diagnostics.shutdown()
        self.gpu.shutdown()
        self.bench.stop()
        self.stop_recording()
        if self.quick:
            self.quick.shutdown()
        if self.power_tray:
            self.power_tray.close()
        self.tray.close()
        self.config.pop("unclean", None)
        self.save()


def setup(app, command="", factory=Window):
    app.client = None
    app.failure = app.restart_language = False

    def activated(a):
        if a.client is not None:
            return
        try:
            a.client = factory(a, a.get_active_window(), command)
        except Exception:
            traceback.print_exc()
            a.failure = True
            a.quit()

    def register(name, callback, keys=(), string=False):
        act = Gio.SimpleAction.new(name, GLib.VariantType.new("s") if string else None)

        def call(_, arg):
            if app.client:
                if string:
                    callback(app.client, arg.get_string())
                else:
                    callback(app.client)

        act.connect("activate", call)
        app.add_action(act)
        if keys:
            app.set_accels_for_action("app." + name, keys)

    register("control", Window.command, string=True)
    register("show", Window.present)
    register("quick-power", Window.toggle_power, ["<Control><Shift>p"])
    register("guide", Window.guide, ["F1"])
    register("tuning-preferences", lambda c: c.open("preferences"), ["<Control>comma"])
    register("about-corepilot", Window.about)
    register("dashboard", lambda c: c.open("dashboard"), ["<Alt>4", "<Control>4"])
    register("modes", lambda c: c.open("profiles"), ["<Control>6"])
    register("pause", lambda c: c.prefs.toggle_pause(), ["<Control>p"])
    register("compact", Window.compact, ["<Control>m"])
    for index, panel in ((5, "bench"), (7, "inspector"), (8, "devices"), (9, "preferences")):
        register("panel-" + panel, lambda c, p=panel: c.open(p), [f"<Control>{index}"])
    register("reload", Window.reload, ["F5"])
    register("log", Window.log, ["<Control>l"])
    register("quit", Window.quit, ["<Control>q"])
    for n in range(1, 5):
        register("profile" + str(n), lambda c, i=n: c.command(str(i)), [f"<Control><Shift>{n}"])
    app.connect_after("activate", activated)
    app.connect("shutdown", lambda a: a.client.shutdown() if a.client else None)
    return app


def main():
    parser = argparse.ArgumentParser(
        prog="corepilot",
        description=tr(
            "CorePilot 系统监测与性能调校", "CorePilot system monitor and performance controls"
        ),
    )
    parser.add_argument("--version", action="version", version=gtk_host.VERSION)
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument(
        "--tray", action="store_true", help=tr("启动到系统托盘", "Start in the system tray")
    )
    actions.add_argument(
        "--quick", action="store_true", help=tr("打开电源快捷面板", "Open quick settings")
    )
    actions.add_argument(
        "--profile",
        type=int,
        choices=range(1, 5),
        help=tr("选择前四个方案之一", "Select one of the first four profiles"),
    )
    actions.add_argument(
        "--profile-name",
        metavar=tr("名称", "NAME"),
        help=tr("按名称选择已保存的方案", "Select a saved profile by name"),
    )
    actions.add_argument("--page", choices=TITLES, help=tr("打开面板", "Open a page"))
    actions.add_argument(
        "--g-mode",
        action="store_true",
        help=tr("切换风扇的 G 模式并请求确认", "Toggle G mode and ask for confirmation"),
    )
    args = parser.parse_args()
    cmd = (
        "quick"
        if args.quick
        else "tray"
        if args.tray
        else "g"
        if args.g_mode
        else "page:" + args.page
        if args.page
        else "name:" + args.profile_name
        if args.profile_name
        else str(args.profile or "")
    )
    app = setup(gtk_host.application(), cmd)
    app.register(None)
    if app.get_is_remote():
        app.activate_action("control", GLib.Variant("s", cmd))
        app.get_dbus_connection().flush_sync(None)
        return 0
    for sig in (signal.SIGINT, signal.SIGTERM):
        GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, sig, lambda *_: app.quit())
    status = app.run(["corepilot"])
    if app.restart_language and not status and not app.failure:
        os.environ.pop("COREPILOT_LANGUAGE", None)
        if app.power_connection is not None:
            app.power_connection.set_inheritable(True)
            os.environ["COREPILOT_RESTART_FD"] = str(app.power_connection.fileno())
        os.execv(
            sys.executable,
            [sys.executable, "-sE", str(Path(__file__).resolve()), "--page", "preferences"],
        )
    return 1 if app.failure else status


if __name__ == "__main__":
    sys.exit(main())
