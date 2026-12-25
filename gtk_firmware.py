"""由系统服务提供数据的固件与内存页面。"""

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango  # noqa: E402

from firmware import MEMORY_NAMES, NAMES, describe  # noqa: E402
from gtk_memory import MemoryGroup  # noqa: E402
from gtk_style import choice_factory, page_body  # noqa: E402
from i18n import is_english, tr  # noqa: E402

_PROFILES = {
    "cool": tr("清凉", "Cool"),
    "quiet": tr("安静", "Quiet"),
    "balanced": tr("均衡", "Balanced"),
    "balanced-performance": tr("均衡性能", "Balanced performance"),
    "performance": tr("高性能", "Performance"),
    "custom": tr("自定义", "Custom"),
}
_WARNINGS = {
    "此机型仅提供固件信息查看。": "Firmware settings are read-only on this model.",
    "未取得可恢复的 Dell BIOS 参数，请检查系统服务和固件接口。": "No editable Dell BIOS settings found. Check the system service and firmware interface.",
    "部分参数不可读取或受固件限制，仅允许修改可恢复的项目。": "Some firmware settings are unavailable. Only settings that can be restored are editable.",
}
_THRESHOLDS = ("fw_charge_start", "fw_charge_stop")


def _label(text="", *styles):
    return Gtk.Label(
        label=text,
        wrap=True,
        wrap_mode=Pango.WrapMode.WORD_CHAR,
        xalign=0,
        hexpand=True,
        css_classes=list(styles),
    )


class FirmwarePage(Gtk.ScrolledWindow):
    """显示内存读数，并在用户确认后提交其他固件设置。"""

    def __init__(self, on_apply, on_refresh, notify, *, on_device=None):
        super().__init__(hscrollbar_policy=Gtk.PolicyType.NEVER, vexpand=True)
        self._apply = on_apply
        self._notify = notify
        self._monitor_only = False
        self._loading = False
        self._dialog = None
        self.controls = {}
        self._values = {}
        body = page_body(self)

        def group(title, description=""):
            section = Adw.PreferencesGroup(title=title, description=description or None)
            body.append(section)
            return section

        def fields(section, keys):
            for key in keys:
                row = Adw.ComboRow(title=NAMES[key], use_markup=False)
                row.set_list_factory(choice_factory())
                row.connect("notify::selected", self._update)
                self.controls[key] = row
                section.add(row)

        head = Gtk.Box(spacing=8)
        if on_device is not None:
            for title, target in (
                (tr("主板与 BIOS", "Motherboard and BIOS"), "board"),
                (tr("内存详情", "Memory details"), "memory"),
            ):
                button = Gtk.Button(label=title, valign=Gtk.Align.CENTER)
                button.connect("clicked", lambda _, key: on_device(key), target)
                head.append(button)
        self.refresh = Gtk.Button(
            label=tr("重新读取", "Refresh"), valign=Gtk.Align.CENTER, halign=Gtk.Align.END, hexpand=True
        )
        self.refresh.connect("clicked", lambda *_: on_refresh())
        head.append(self.refresh)
        body.append(head)

        self.memory = MemoryGroup(notify)
        body.append(self.memory)
        self.timing = group(tr("Dell 内存设置（只读）", "Dell memory settings (read-only)"))
        self.readings = {}
        for key, name in MEMORY_NAMES.items():
            row = Adw.ActionRow(title=name, use_markup=False)
            value = Gtk.Label(css_classes=["numeric", "dim-label"])
            row.add_suffix(value)
            self.timing.add(row)
            self.readings[key] = row, value
        self.cooling = cooling = group(
            tr("散热与游戏模式", "Cooling and G Mode"),
            tr("Alienware 平台驱动管理 G 模式。", "The Alienware platform driver controls G Mode."),
        )
        self.runtime = _label("", "accent")
        self.runtime.set_margin_top(10)
        cooling.add(self.runtime)
        fields(cooling, ["fw_thermal"])
        power = group(
            tr("电池充电", "Battery charging"),
            tr(
                "充电上下限至少相差 5 个百分点。",
                "Keep the charge thresholds at least 5 percentage points apart.",
            ),
        )
        self.battery = _label("", "accent")
        self.battery.set_margin_top(10)
        power.add(self.battery)
        fields(power, ["fw_charge_mode", *_THRESHOLDS])
        fields(
            group(tr("键盘背光", "Keyboard backlight")),
            ["fw_keyboard", "fw_timeout_ac", "fw_timeout_battery"],
        )

        self.notice = _label("", "warning")
        self.warning = Gtk.Revealer(
            child=self.notice, transition_type=Gtk.RevealerTransitionType.SLIDE_DOWN
        )
        body.append(self.warning)
        footer = Gtk.Box(spacing=10)
        footer.append(
            _label(
                tr("固件设置在重启后仍会保留。", "Firmware settings persist after restart."),
                "dim-label",
            )
        )
        self.reset = Gtk.Button(label=tr("放弃更改", "Discard changes"), valign=Gtk.Align.CENTER)
        self.reset.connect("clicked", lambda *_: self.load(self._data))
        self.apply_button = Gtk.Button(
            label=tr("确认固件更改", "Review changes"),
            css_classes=["suggested-action"],
            valign=Gtk.Align.CENTER,
        )
        self.apply_button.connect("clicked", self._confirm)
        footer.append(self.reset)
        footer.append(self.apply_button)
        body.append(footer)
        self.load({})

    def _dismiss(self):
        if self._dialog:
            self._dialog.force_close()
            self._dialog = None

    def set_monitor_only(self, enabled):
        self._monitor_only = bool(enabled)
        self.memory.set_monitor_only(enabled)
        if enabled:
            self._dismiss()
        self._update()

    def load(self, settings):
        self._dismiss()
        self._data = data = settings
        info = data.get("fw_info", {})
        self.memory.load(data)
        unified = "dell_profile" in data and "performance" in data.get("dell_profile_choices", ())
        self.cooling.set_visible(not unified)
        profiles = info.get("profiles", {})
        aw = profiles.get("alienware-wmi", {})
        mode = aw.get("profile")
        runtime = []
        if mode:
            runtime.append("Alienware   " + _PROFILES.get(mode, mode))
            if info.get("product") == "Dell G15 5511" and "performance" in aw.get("choices", []):
                runtime.append(
                    tr("G 模式已开启", "G Mode on")
                    if mode == "performance"
                    else tr("G 模式已关闭", "G Mode off")
                )
        dell = profiles.get("dell-pc", {}).get("profile")
        if dell:
            runtime.append("Dell   " + _PROFILES.get(dell, dell))
        self.runtime.set_text(
            "    ·    ".join(runtime) or tr("未读取到平台散热模式。", "Cooling mode unavailable.")
        )
        battery = info.get("battery_mode")
        text = tr("系统充电策略   ", "System charging mode   ") + describe("fw_charge_mode", battery)
        if info.get("battery_start") is not None and info.get("battery_stop") is not None:
            text += tr("    ·    自定义范围   {}% 至 {}%", "    ·    Custom range   {}% to {}%").format(
                info["battery_start"], info["battery_stop"]
            )
        self.battery.set_text(text)
        self._editable = set()
        self._loading = True
        try:
            for key, row in self.controls.items():
                current = data.get(key)
                options = list(data.get("fw_options", {}).get(key, []))
                hidden = key == "fw_thermal" and unified
                if not hidden and current is not None and current in options and len(options) > 1:
                    self._editable.add(key)
                else:
                    options = [current]
                self._values[key] = options
                labels = [describe(key, value) for value in options]
                row.set_model(Gtk.StringList.new(labels))
                row.set_selected(options.index(current))
        finally:
            self._loading = False
        for key, (row, label) in self.readings.items():
            current = data.get(key)
            row.set_visible(current is not None)
            label.set_text(describe(key, current) if current is not None else "")
        self.timing.set_visible(any(row.get_visible() for row, _ in self.readings.values()))
        self._update()

    def _value(self, key):
        return self._values[key][self.controls[key].get_selected()]

    def _update(self, *_):
        if self._loading:
            return
        custom = self._value("fw_charge_mode") == "Custom"
        for key, row in self.controls.items():
            row.set_sensitive(
                not self._monitor_only and key in self._editable and (key not in _THRESHOLDS or custom)
            )
        messages = list(self._data.get("fw_warnings", []))
        if is_english():
            messages = [_WARNINGS.get(message, message) for message in messages]
        if self._data.get("fw_pending_reboot"):
            messages.append(
                tr(
                    "部分固件设置将在重新启动后生效。",
                    "Some firmware changes take effect after restart.",
                )
            )
        try:
            changed = valid = bool(self.changes())
        except ValueError as exc:
            messages.append(str(exc))
            changed, valid = True, False
        self.notice.set_text("\n".join(messages))
        self.warning.set_reveal_child(bool(messages))
        self.reset.set_sensitive(changed)
        self.apply_button.set_sensitive(valid)

    def changes(self) -> dict:
        if self._monitor_only:
            return {}
        patch = {
            key: self._value(key)
            for key, row in self.controls.items()
            if row.get_sensitive() and self._value(key) != self._data.get(key)
        }
        if patch.keys() & set(_THRESHOLDS):
            start, stop = map(self._value, _THRESHOLDS)
            if start is None or stop is None or stop - start < 5:
                raise ValueError(
                    tr(
                        "停止充电的电量须比开始充电的电量至少高 5 个百分点。",
                        "The stop threshold must be at least 5 percentage points above the start threshold.",
                    )
                )
        return patch

    def _confirm(self, *_):
        if self._dialog or not self.get_root() or not self.apply_button.get_sensitive():
            return
        patch = self.changes()
        if not patch:
            return
        details = "\n".join(
            f"{NAMES[k]}    {describe(k, self._data[k])}  →  {describe(k, v)}" for k, v in patch.items()
        )
        dialog = Adw.AlertDialog(
            heading=tr("确认更改 BIOS 设置", "Confirm BIOS changes"),
            body=tr("以下设置将在重启后保留。", "These settings will persist after restart.")
            + "\n\n"
            + details,
        )
        self._dialog = dialog
        dialog.add_response("cancel", tr("取消", "Cancel"))
        dialog.add_response("apply", tr("确认写入", "Apply changes"))
        dialog.set_default_response("cancel")
        dialog.set_close_response("cancel")
        dialog.set_response_appearance("apply", Adw.ResponseAppearance.SUGGESTED)

        def answered(source, response):
            if source is not self._dialog:
                return
            self._dialog = None
            if response == "apply" and not self._monitor_only and self.get_root():
                if self.apply_button.get_sensitive() and self.changes() == patch:
                    self._apply(patch)
                else:
                    self._notify(
                        tr(
                            "固件设置已变化，请重新确认。",
                            "Firmware settings changed. Review them again.",
                        )
                    )

        dialog.connect("response", answered)
        dialog.present(self.get_root())
