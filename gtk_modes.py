# ruff: noqa: E402
"""GTK editors for local performance profiles and service automation."""

import json
import math
import os
from copy import deepcopy
from pathlib import Path

import gi

from i18n import is_english, profile_name, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GLib, Gtk

import automation
import profiles
from gtk_style import choice_factory, menu_item, page_body, reading
from gtk_style import popover as choice_popover

POWER = {
    "pl1",
    "pl2",
    "tau",
    "tau2",
    "temp_limit",
    "pl1_clamp",
    "pl2_clamp",
    "mmio_pl1",
    "mmio_pl2",
    "mmio_tau",
    "mmio_tau2",
    "power_balance_core",
    "power_balance_gpu",
}
VOLTAGE = {"offsets", "ring_min", "ring_max"}
COOLING = {"dell_profile", "dell_thermal", "dell_fan_cpu", "dell_fan_gpu"}
GROUPS = {
    "频率": set(profiles.CPU_FIELDS) - POWER - VOLTAGE,
    "功耗": POWER,
    "电压与缓存": VOLTAGE,
    "散热": COOLING,
    "键盘": set(profiles.DELL_FIELDS) - COOLING,
}
GROUP_LABELS = {
    "频率": tr("频率", "Frequency"),
    "功耗": tr("功耗", "Power"),
    "电压与缓存": tr("电压与缓存", "Voltage and cache"),
    "散热": tr("散热", "Cooling"),
    "键盘": tr("键盘", "Keyboard"),
}
RESERVED = {"保持当前参数", "选择性能方案"}
TARGETS = {
    "alarm": tr("触发提醒时", "On alert"),
    "ac": tr("接通电源", "Plugged in"),
    "dc": tr("使用电池", "On battery"),
    "fallback": tr("没有匹配条件时", "If no conditions match"),
}
ALARMS = {
    "temp": (tr("CPU 温度达到", "Processor temperature reaches"), 50, 100, 90, "°C"),
    "gpu": (tr("GPU 温度达到", "Graphics temperature reaches"), 50, 100, 85, "°C"),
    "battery": (tr("使用电池时电量降至", "Battery level falls to"), 1, 95, 15, "%"),
}
MAX_BYTES = 8 * 1024 * 1024


def _name(text):
    name = text.strip()
    automation.string(name, 24)
    if name in RESERVED:
        raise ValueError(tr("请使用其他方案名称", "Choose another profile name"))
    return name


def _check_new_name(name, saved, *, replace=False):
    if replace and name in saved:
        return
    if (
        name in saved
        or profile_name(name) in saved
        or any(profile_name(key, saved) == name for key in saved)
    ):
        raise ValueError(
            tr("该名称已被使用，请填写其他方案名称", "That name is taken. Enter a different name.")
        )


def check_limits(changes, settings):
    values = settings | changes
    for lo, hi, title in (
        (
            "pl1",
            "pl2",
            tr("持续功耗 PL1 不得高于短时功耗 PL2", "PL1 cannot exceed PL2"),
        ),
        (
            "mmio_pl1",
            "mmio_pl2",
            tr(
                "MMIO 持续功耗不得高于短时功耗",
                "MMIO PL1 cannot exceed MMIO PL2",
            ),
        ),
        (
            "ring_min",
            "ring_max",
            tr(
                "缓存最低倍率不得高于最高倍率",
                "The minimum cache ratio cannot exceed the maximum ratio",
            ),
        ),
        (
            "min_perf_pct",
            "max_perf_pct",
            tr("最低性能不得超过最高性能", "Minimum performance cannot exceed maximum performance"),
        ),
    ):
        if changes.keys() & {lo, hi} and lo in values and hi in values and values[lo] > values[hi]:
            raise ValueError(title)
    profiles.validate_saved(changes)


def _backup(config, saved):
    data = dict(profiles=saved, rules=config.get("rules", []))
    for key in TARGETS:
        value = config.get(key, "")
        data[key] = value if value in saved else ""
    for key in ("switch", "rules_enabled", "restore_on_exit"):
        data[key] = bool(config.get(key))
    data["awake_profiles"] = [name for name in saved if name in config.get("awake_profiles", ())]
    for key, (_, _, _, default, _) in ALARMS.items():
        data[key + "_enabled"] = bool(config.get(key + "_enabled"))
        data[key + "_threshold"] = config.get(key + "_threshold", default)
    return data


def _read_backup(path):
    with path.open("rb") as stream:
        raw = stream.read(MAX_BYTES + 1)
    if len(raw) > MAX_BYTES:
        raise ValueError(tr("文件大小超过 8 MiB", "File exceeds 8 MiB"))
    data = json.loads(raw)
    if type(data) is not dict or type(data.get("profiles")) is not dict:
        raise ValueError(tr("请选择包含性能方案的 JSON 文件", "Select a JSON file containing profiles"))
    saved = data["profiles"]
    for name, values in saved.items():
        if _name(name) != name or type(values) is not dict:
            raise ValueError(tr("请检查方案名称和参数", "Check the profile name and settings"))
        check_limits(values, {})
    if data.keys() == {"profiles"} and saved:
        return data
    data.setdefault("restore_on_exit", False)
    data.setdefault("awake_profiles", [])
    template = _backup({}, {})
    if data.keys() != template.keys() or any(type(data[k]) is not type(v) for k, v in template.items()):
        raise ValueError(
            tr("自动切换设置不完整或格式错误", "Automatic switching settings are incomplete or invalid")
        )
    if any(type(name) is not str or name not in saved for name in data["awake_profiles"]):
        raise ValueError(tr("保持屏幕常亮的方案无效", "Invalid keep-screen-on profile"))
    for key in TARGETS:
        if data[key] and data[key] not in saved:
            raise ValueError(
                tr("自动切换引用了不存在的方案", "A switching rule refers to a missing profile")
            )
    for key, (_, low, high, _, _) in ALARMS.items():
        automation.integer(data[key + "_threshold"], low, high)
    if len(data["rules"]) > automation.MAX_RULES:
        raise ValueError(tr("最多可保存 128 条自定义规则", "You can save up to 128 rules"))
    for rule in data["rules"]:
        automation.check_rule(rule)
        if rule["profile"] not in saved:
            raise ValueError(tr("请检查规则中的目标方案", "Check which profile the rule selects"))
    return data


def _page():
    page = Gtk.ScrolledWindow(hexpand=True)
    return page, page_body(page)


def _button(title, action, icon=None, style=None):
    button = Gtk.Button(valign=Gtk.Align.CENTER, tooltip_text=title)
    if icon:
        button.set_icon_name(icon)
        button.add_css_class("flat")
    else:
        button.set_label(title)
    if style:
        button.add_css_class(style)
    button.connect("clicked", lambda _: action())
    return button


def _combo(title, options, current):
    row = Adw.ComboRow(title=title, use_subtitle=True, use_markup=False, subtitle_lines=1)
    row.set_list_factory(choice_factory())
    _options(row, options, current)
    return row


def _options(row, options, current):
    row.keys = list(options)
    row.set_model(Gtk.StringList.new(list(options.values())))
    row.set_enable_search(len(options) > 8)
    row.set_selected(row.keys.index(current) if current in options else 0)


def _value(row):
    return row.keys[row.get_selected()]


class _SaveDestination(Gtk.Box):
    """Keep profile keys separate from their translated labels."""

    def __init__(self, saved, selected, entry):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.mode = Adw.ToggleGroup(homogeneous=True)
        self.mode.add(Adw.Toggle(name="new", label=tr("新建方案", "New profile")))
        self.mode.add(Adw.Toggle(name="replace", label=tr("覆盖已有方案", "Replace existing")))
        self.append(self.mode)
        self.pages = Gtk.Stack()
        self.append(self.pages)
        self.entry = entry
        entry.set_valign(Gtk.Align.CENTER)
        self.pages.add_named(entry, "new")
        options = {"": tr("请选择方案", "Choose a profile")}
        options.update({name: profile_name(name, saved) for name in saved})
        self.target = _combo(tr("要覆盖的方案", "Profile to replace"), options, selected)
        group = Adw.PreferencesGroup()
        group.add(self.target)
        self.pages.add_named(group, "replace")
        self.mode.connect("notify::active-name", self._switch)

    def _switch(self, *_):
        self.pages.set_visible_child_name(self.mode.get_active_name())

    def destination(self):
        if self.mode.get_active_name() == "replace":
            return _value(self.target)
        return None


def _confirm(widget, title, body, label, action, destructive=False):
    dialog = Adw.AlertDialog(heading=title, body=body, body_use_markup=False)
    dialog.add_response("cancel", tr("取消", "Cancel"))
    dialog.add_response("ok", label)
    dialog.set_default_response("cancel")
    dialog.set_close_response("cancel")
    dialog.set_response_appearance(
        "ok", Adw.ResponseAppearance.DESTRUCTIVE if destructive else Adw.ResponseAppearance.SUGGESTED
    )
    dialog.connect("response", lambda _, response: action() if response == "ok" else None)
    dialog.present(widget.get_root())


def _choose(widget, title, selected, error, filename=None):
    dialog = Gtk.FileDialog(title=title, initial_name=filename)

    def finish(source, result):
        try:
            file = source.save_finish(result) if filename else source.open_finish(result)
            if not file.get_path():
                raise ValueError(tr("请选择本地文件", "Select a local file"))
            selected(Path(file.get_path()))
        except GLib.Error as exc:
            if not exc.matches(Gtk.dialog_error_quark(), Gtk.DialogError.DISMISSED):
                error(exc.message)
        except (OSError, ValueError, TypeError, KeyError, OverflowError, RecursionError) as exc:
            error((f"Could not process the file. {exc}" if is_english() else f"无法处理文件，{exc}"))

    (dialog.save if filename else dialog.open)(widget.get_root(), None, finish)


class _Editor(Adw.Dialog):
    def __init__(self, title, width, height):
        super().__init__(title=title, content_width=width, content_height=height)
        self.toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar(show_start_title_buttons=False, show_end_title_buttons=False)
        header.pack_start(_button(tr("取消", "Cancel"), self.close))
        save = _button(tr("保存", "Save"), self.save, style="suggested-action")
        header.pack_end(save)
        self.toolbar.add_top_bar(header)
        self.hint = Gtk.Label(
            wrap=True,
            visible=False,
            margin_bottom=10,
            margin_top=8,
            margin_start=16,
            margin_end=16,
            css_classes=["error"],
        )
        self.toolbar.add_bottom_bar(self.hint)
        self.set_child(self.toolbar)
        self.set_default_widget(save)

    def save(self):
        try:
            self.commit()
        except (ValueError, TypeError, KeyError) as exc:
            self.hint.set_text(str(exc))
            self.hint.set_visible(True)
            return
        self.close()


class ProfileDialog(_Editor):
    def __init__(self, owner, source="", copy=False):
        from gtk_controls import Controls
        from gtk_dell import DellPage

        super().__init__(
            tr("复制性能方案", "Duplicate profile")
            if copy
            else tr("编辑性能方案", "Edit profile")
            if source
            else tr("新建性能方案", "New profile"),
            880,
            750,
        )
        self.owner = owner
        self.original = "" if copy else source
        self.source = deepcopy(owner.saved.get(source, {}))
        self.settings = deepcopy(owner.settings)
        self.base = deepcopy(self.settings)
        for key, value in self.source.items():
            if key not in self.base:
                continue
            if key == "offsets":
                self.base[key].update({k: v for k, v in value.items() if k in self.base[key]})
            else:
                self.base[key] = deepcopy(value)
        if "epp_value" in self.source and "epp" in self.base:
            self.base["epp"] = None

        overview, box = _page()
        group = Adw.PreferencesGroup()
        label = profile_name(source, owner.saved)
        self.original_label = "" if copy else label
        if copy:
            suffix = tr(" 副本", " copy")
            if label != source:
                label = label.removesuffix(" (built-in)")
            label = label[: 24 - len(suffix)] + suffix
        self.name = Adw.EntryRow(
            title=tr("方案名称", "Profile name"),
            max_length=24,
            activates_default=True,
            text=label,
        )
        group.add(self.name)
        chosen = self.source.get("lact_profile", "")
        options = {
            "": tr("保持当前状态", "Keep current settings"),
            "auto": tr("显卡自动切换", "Automatic graphics switching"),
            "default": tr("默认显卡方案", "Default graphics profile"),
        }
        options.update({"name:" + name: name for name in self.settings.get("lact_profiles", [])})
        if chosen not in options:
            options[chosen] = profiles.describe("lact_profile", chosen) + tr(
                "（不可用）", " (unavailable)"
            )
        self.lact = _combo(tr("显卡方案", "Graphics profile"), options, chosen)
        self.lact.set_sensitive("lact_profile" in self.settings or bool(chosen))
        group.add(self.lact)
        target = self.source.get("gpu_temp_target")
        target_available = type(self.settings.get("gpu_temp_target")) is int
        targets = {None: tr("保持当前状态", "Keep current settings")}
        if target_available:
            targets.update({v: profiles.describe("gpu_temp_target", v) for v in (0, 87)})
        elif target is not None:
            targets[target] = profiles.describe("gpu_temp_target", target) + tr(
                " · 当前不可用，保留原值", " · Currently unavailable, keep saved value"
            )
        self.gpu_temp_target = _combo(profiles.NAMES["gpu_temp_target"], targets, target)
        self.gpu_temp_target.set_visible(target_available or target is not None)
        group.add(self.gpu_temp_target)
        available = type(self.settings.get("gpu_dynamic_boost")) is bool
        self.gpu_boost = Adw.SwitchRow(
            title=profiles.NAMES["gpu_dynamic_boost"],
            subtitle=tr(
                "使用此方案时，NVIDIA 会按负载在处理器和显卡之间分配功率。可在设备信息中查看生效的功率上限。",
                "NVIDIA shares power between the processor and graphics card based on load. Check the current limit in Device information.",
            )
            if available
            else tr(
                "当前设备不可用，保留原设置。",
                "Unavailable on this device. Your saved setting is kept.",
            ),
            active=self.source.get("gpu_dynamic_boost") is True,
            visible=available or "gpu_dynamic_boost" in self.source,
            sensitive=available,
        )
        group.add(self.gpu_boost)
        box.append(group)
        group = Adw.PreferencesGroup(
            title=tr("保存项目", "Settings to save"),
            description=tr(
                "修改参数后会自动选中所属项目。保存方案不会立即改变硬件参数。",
                "Editing a setting selects its group. Saving a profile does not apply it.",
            ),
        )
        self.groups = {}
        available = profiles.snapshot(self.settings).keys() | self.source.keys()
        for title, keys in GROUPS.items():
            active = bool(
                keys & (self.source.keys() if source else available & set(profiles.CPU_FIELDS))
            )
            option = Adw.SwitchRow(
                title=GROUP_LABELS[title], active=active, sensitive=bool(keys & available)
            )
            self.groups[title] = option
            group.add(option)
        box.append(group)
        self.partial = Adw.SwitchRow(
            title=tr("仅保留原参数及本次修改的参数", "Save only existing and edited settings"),
            active=bool(source),
            subtitle=tr(
                "关闭后会保存所选项目中的全部可调参数。",
                "Turn this off to save every available setting in the selected groups.",
            ),
        )
        if source:
            group = Adw.PreferencesGroup()
            group.add(self.partial)
            box.append(group)

        self.controls = Controls()
        self.dell = DellPage(on_initialize=None)
        for editor in (self.controls, self.dell):
            editor.load(self.base)
            editor.connect("field-edited", self._edited)
        self.tabs = Gtk.Stack(transition_type=Gtk.StackTransitionType.SLIDE_LEFT_RIGHT, vexpand=True)
        switcher = Adw.ToggleGroup(halign=Gtk.Align.CENTER, margin_top=4, margin_bottom=8)
        for key, title, page in (
            ("general", tr("方案", "Profile"), overview),
            ("frequency", tr("频率", "Frequency"), self.controls.frequency),
            ("power", tr("功耗", "Power"), self.controls.power),
            ("voltage", tr("电压", "Voltage"), self.controls.voltage),
            ("dell", tr("散热与灯效", "Cooling and lighting"), self.dell),
        ):
            self.tabs.add_titled(page, key, title)
            switcher.add(Adw.Toggle(name=key, label=title))
        switcher.connect(
            "notify::active-name",
            lambda group, _: self.tabs.set_visible_child_name(group.get_active_name()),
        )
        self.toolbar.add_top_bar(switcher)
        self.toolbar.set_content(self.tabs)
        self.set_focus(self.name)

    def _edited(self, editor, key):
        for title, keys in GROUPS.items():
            if key in keys and self.groups[title].get_sensitive():
                self.groups[title].set_active(True)

    def collect(self):
        edits = self.controls.changes() | self.dell.changes()
        data = profiles.snapshot(self.base) | deepcopy(self.source)
        partial = self.partial.get_active()
        mode = self.controls.epp_mode
        if mode == "epp_value":
            edits[mode] = self.controls.fields[mode].get_value_as_int()
        elif mode == "epp" and self.controls.epp.get_selected() < len(profiles.EPP):
            edits[mode] = list(profiles.EPP)[self.controls.epp.get_selected()]
        for key, other in (("epp", "epp_value"), ("epp_value", "epp")):
            if key in edits or key in self.source and other not in edits:
                data.pop(other, None)
        if not partial and "offsets" in self.source:
            data["offsets"] = self.base.get("offsets", {}) | self.source["offsets"]
        if "offsets" in edits:
            edits["offsets"] = data.get("offsets", {}) | edits["offsets"]
        data.update(edits)
        selected = set()
        for title, keys in GROUPS.items():
            if self.groups[title].get_active():
                if partial and keys & self.source.keys():
                    keys = keys & (self.source.keys() | edits.keys())
                selected.update(keys)
        value = {k: v for k, v in data.items() if k in selected}
        if self.settings.get("dell_linked") and "dell_profile" in value:
            if "dell_profile" in edits or "dell_thermal" not in self.source:
                value.pop("dell_thermal", None)
        if _value(self.lact):
            value["lact_profile"] = _value(self.lact)
        target = _value(self.gpu_temp_target)
        if target is not None:
            value["gpu_temp_target"] = target
        if self.gpu_boost.get_active() or "gpu_dynamic_boost" in self.source:
            value["gpu_dynamic_boost"] = self.gpu_boost.get_active()
        if not value:
            raise ValueError(tr("请选择要保存的项目", "Select settings to save"))
        check_limits(value, self.settings)
        return deepcopy(value)

    def commit(self):
        name = _name(self.name.get_text())
        if self.original and name == self.original_label:
            name = self.original
        if name != self.original:
            _check_new_name(name, self.owner.saved)
        self.owner._store(name, self.collect(), self.original)


def programs():
    names = set(automation.process_names(os.getuid()))
    return sorted(
        (s for s in names if s and s.isprintable() and "/" not in s and len(s) <= 128), key=str.casefold
    )


def _spin(title, low, high, value):
    spin = Adw.SpinRow.new_with_range(low, high, 1)
    spin.set_title(title)
    spin.set_value(value)
    spin.set_numeric(True)
    return spin


def _time(row, minutes):
    box = Gtk.Box(spacing=6, valign=Gtk.Align.CENTER)
    fields = []

    def pad(spin):
        spin.set_text(f"{spin.get_value_as_int():02d}")
        return True

    for value, limit, unit in (
        (minutes // 60, 23, tr("小时", " hours")),
        (minutes % 60, 59, tr("分钟", " minutes")),
    ):
        if fields:
            box.append(Gtk.Label(label=":"))
        spin = Gtk.SpinButton.new_with_range(0, limit, 1)
        spin.set_tooltip_text(row.get_title() + unit)
        spin.set_numeric(True)
        spin.set_wrap(True)
        spin.set_width_chars(2)
        spin.connect("output", pad)
        spin.set_value(value)
        pad(spin)
        box.append(spin)
        fields.append(spin)
    row.add_suffix(box)
    return fields


def _time_range(start, end):
    template = (
        tr("{} 至次日 {}", "{} to {} the next day") if end < start else tr("{} 至 {}", "{} to {}")
    )
    return template.format(automation.clock_text(start), automation.clock_text(end))


class RuleDialog(_Editor):
    def __init__(self, owner, index=None, copy=False):
        super().__init__(
            tr("复制切换规则", "Duplicate rule")
            if copy
            else tr("添加切换规则", "Add rule")
            if index is None
            else tr("编辑切换规则", "Edit rule"),
            640,
            720,
        )
        self.owner = owner
        self.index = None if copy else index
        rule = {} if index is None else owner.items[index]
        page, box = _page()
        self.toolbar.set_content(page)
        group = Adw.PreferencesGroup()
        self.name = Adw.EntryRow(
            title=tr("规则名称（可选）", "Rule name (optional)"),
            text=rule.get("name", ""),
            max_length=48,
        )
        self.enabled = Adw.SwitchRow(
            title=tr("启用此规则", "Enable this rule"), active=rule.get("enabled", True)
        )
        self.target = _combo(
            tr("应用方案", "Apply profile"),
            {k: profile_name(k, owner.saved) for k in owner.saved},
            rule.get("profile"),
        )
        for row in (self.name, self.target, self.enabled):
            group.add(row)
        box.append(group)

        group = Adw.PreferencesGroup(
            title=tr("触发条件", "Conditions"),
            description=tr(
                "仅检查当前用户的程序。所有条件都满足时才会切换。Windows 游戏请填写游戏本体的 .exe 文件名。",
                "All conditions must match. Only your processes count. For Windows games, enter the game's .exe file name.",
            ),
        )
        self.power = _combo(tr("供电方式", "Power source"), automation.POWER, rule.get("power", "any"))
        group.add(self.power)
        self.program = Adw.EntryRow(
            title=tr("程序或游戏的文件名（可选）", "Program or game file name (optional)"),
            text=rule.get("program", ""),
            max_length=128,
        )
        picker = Gtk.MenuButton(
            icon_name="view-list-symbolic",
            tooltip_text=tr("选择正在运行的程序", "Choose a running program"),
            valign=Gtk.Align.CENTER,
            css_classes=["flat"],
        )
        picker.set_create_popup_func(self._programs)
        self.program.add_suffix(picker)
        self.program.add_suffix(
            _button(tr("浏览文件", "Browse files"), self._browse, "document-open-symbolic")
        )
        group.add(self.program)
        self.timed = Adw.ExpanderRow(
            title=tr("限定时间段", "Limit to a time range"),
            show_enable_switch=True,
            enable_expansion="start" in rule,
            expanded="start" in rule,
        )
        self.times = []
        for title, minutes in (
            (tr("开始时间", "Start time"), rule.get("start", 540)),
            (tr("结束时间", "End time"), rule.get("end", 1080)),
        ):
            row = Adw.ActionRow(title=title)
            self.times.append(_time(row, minutes))
            self.timed.add_row(row)
        for pair in self.times:
            for spin in pair:
                spin.connect("value-changed", self._time_label)
        self.timed.connect("notify::enable-expansion", self._time_label)
        self._time_label()
        group.add(self.timed)
        box.append(group)

        group = Adw.PreferencesGroup(
            title=tr("监测指标", "Sensor"),
            description=tr(
                "例如温度达到 85 °C 时触发，回差为 3 °C 时，温度降至 82 °C 才解除。",
                "With a limit of 85 °C and a reset gap of 3 °C, the rule turns on at 85 °C and turns off at 82 °C.",
            ),
        )
        options = {"": tr("不限制指标", "Any reading")} | {
            k: v[0] for k, v in automation.METRICS.items()
        }
        self.metric = _combo(tr("指标", "Reading"), options, rule.get("metric", ""))
        self.direction = _combo(
            tr("触发条件", "Conditions"),
            {True: tr("达到或高于", "At or above"), False: tr("达到或低于", "At or below")},
            rule.get("high", True),
        )
        self.threshold = _spin(tr("阈值", "Threshold"), 0, 250, rule.get("threshold", 80))
        self.margin = _spin(tr("回差", "Reset gap"), 0, 50, rule.get("margin", 3))
        self.metric.connect("notify::selected", self._metric)
        self._metric()
        self.delay = _spin(
            tr("条件连续满足的时间（秒）", "Time the conditions must hold (seconds)"),
            0,
            600,
            rule.get("delay", 3),
        )
        for row in (self.metric, self.direction, self.threshold, self.margin, self.delay):
            group.add(row)
        box.append(group)
        self.set_focus(self.name)

    def _programs(self, button):
        popover = choice_popover()
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        search = Gtk.SearchEntry(placeholder_text=tr("搜索进程", "Search processes"))
        listing = Gtk.ListBox(selection_mode=Gtk.SelectionMode.NONE, css_classes=["choice-options"])
        listing.set_placeholder(Gtk.Label(label=tr("未找到程序", "No programs found")))
        for name in programs():
            listing.append(Gtk.Label(label=name, xalign=0, ellipsize=3, margin_top=5, margin_bottom=5))
        listing.set_filter_func(
            lambda row: search.get_text().casefold() in row.get_child().get_text().casefold()
        )
        search.connect("search-changed", lambda _: listing.invalidate_filter())

        def select(_, row):
            self.program.set_text(row.get_child().get_text())
            popover.popdown()

        listing.connect("row-activated", select)
        box.append(search)
        box.append(
            Gtk.ScrolledWindow(
                child=listing,
                hscrollbar_policy=Gtk.PolicyType.NEVER,
                min_content_height=220,
                min_content_width=280,
            )
        )
        popover.set_child(box)
        button.set_popover(popover)

    def _browse(self):
        _choose(
            self,
            tr("选择程序或游戏", "Choose a program or game"),
            lambda path: self.program.set_text(path.name),
            self.owner.notify,
        )

    def _minutes(self):
        return tuple(h.get_value_as_int() * 60 + m.get_value_as_int() for h, m in self.times)

    def _time_label(self, *_):
        start, end = self._minutes()
        label = tr("可跨越午夜", "Can span midnight")
        if self.timed.get_enable_expansion():
            label = _time_range(start, end)
        self.timed.set_subtitle(label)

    def _metric(self, *_):
        key = _value(self.metric)
        _, unit, maximum = automation.METRICS.get(key, ("", "", 250))
        self.threshold.get_adjustment().set_upper(maximum)
        self.threshold.set_value(min(maximum, self.threshold.get_value()))
        self.threshold.set_title((f"Threshold ({unit})" if is_english() else f"阈值（{unit}）"))
        self.margin.set_title((f"Reset gap ({unit})" if is_english() else f"回差（{unit}）"))
        for row in (self.direction, self.threshold, self.margin):
            row.set_visible(bool(key))

    def collect(self):
        rule = dict(
            name=self.name.get_text().strip(),
            profile=_value(self.target),
            enabled=self.enabled.get_active(),
            power=_value(self.power),
            program=self.program.get_text().strip(),
            delay=int(self.delay.get_value()),
        )
        if self.timed.get_enable_expansion():
            rule["start"], rule["end"] = self._minutes()
        if _value(self.metric):
            rule.update(
                metric=_value(self.metric),
                high=_value(self.direction),
                threshold=int(self.threshold.get_value()),
                margin=int(self.margin.get_value()),
            )
        automation.check_rule(rule)
        return rule

    def commit(self):
        self.owner._save_rule(self.index, self.collect())


class Modes:
    """The host persists changes, publishes service policy and handles manual applications."""

    def __init__(self, config, saved, on_change, on_apply, notify):
        self.config, self.saved = config, saved
        self.on_change, self.on_apply, self.notify = on_change, on_apply, notify
        self.settings = {}
        self.monitor = bool(config.get("monitor"))
        self.alerted = set()
        self._updating = False
        self._shown_profiles = self._shown_rules = None
        self._selection = (None, False)
        self.profiles, box = _page()
        self.library = Adw.PreferencesGroup(
            title=tr("已保存的方案", "Saved profiles"),
            description=tr(
                "展开方案可查看全部参数。应用前可以检查即将更改的设置。",
                "Expand a profile to see its settings. Review changes before applying them.",
            ),
        )
        self.new = _button(
            tr("新建方案", "New profile"), lambda: self._edit_profile(), style="suggested-action"
        )
        self.library.set_header_suffix(self.new)
        box.append(self.library)
        self.profile_rows = {}
        self.apply_buttons = {}
        self.on_capture = None
        self.on_save = on_change
        group = Adw.PreferencesGroup(title=tr("管理", "Manage"))
        self.capture = self._action(
            group,
            tr("保存当前配置为方案", "Save current settings as a profile"),
            "document-save-as-symbolic",
            lambda: self.on_capture() if self.on_capture else self.capture_settings(self.settings),
            tr(
                "用当前生效的参数新建方案或覆盖已有方案。",
                "Save active settings to a new or existing profile.",
            ),
        )
        self._action(
            group,
            tr("导入方案", "Import profiles"),
            "document-open-symbolic",
            self._import,
            tr(
                "选择单个方案文件或包含自动切换设置的备份。",
                "Choose a profile file or a backup that includes switching rules.",
            ),
        )
        self.export = self._action(
            group,
            tr("导出全部方案和自动切换设置", "Export all profiles and switching rules"),
            "document-save-symbolic",
            lambda: self._export(),
        )
        box.append(group)

        self.rules, box = _page()
        self.switches = {}
        self.targets = {}
        self.thresholds = {}
        group = Adw.PreferencesGroup(
            description=tr(
                "系统服务会依次检查提醒方案、自定义规则和供电方案。在托盘运行期间，规则继续生效。退出客户端后暂停。",
                "The service checks alerts, rules and power sources in that order. Switching continues in the tray and stops when you quit.",
            )
        )
        self.pause = self._switch(
            group, "auto_paused", tr("暂停所有自动切换", "Pause automatic switching")
        )
        self.status = Adw.ActionRow(
            title=tr("系统服务", "System service"), use_markup=False, visible=False
        )
        self.status.add_prefix(Gtk.Image(icon_name="network-server-symbolic"))
        group.add(self.status)
        box.append(group)

        self.conditions = Adw.PreferencesGroup(
            title=tr("自定义规则", "Rules"),
            description=tr(
                "执行首条符合条件的规则。修改规则或默认方案后，请重新启用。",
                "The first matching rule wins. Turn rules back on after changing a rule or the default profile.",
            ),
        )
        self.add = _button(
            tr("添加规则", "Add rule"), lambda: self._edit_rule(), style="suggested-action"
        )
        self.conditions.set_header_suffix(self.add)
        self.enabled = self._switch(
            self.conditions, "rules_enabled", tr("启用自定义规则", "Enable rules")
        )
        self.rule_rows = []
        box.append(self.conditions)

        group = Adw.PreferencesGroup(
            title=tr("供电方式", "Power source"),
            description=tr(
                "接通或断开外接电源时切换方案。更改对应方案后需要重新启用。",
                "Switch when you plug in or unplug. Turn switching back on after changing a profile.",
            ),
        )
        self.supply = self._switch(group, "switch", tr("按供电方式切换", "Switch by power source"))
        for key in ("ac", "dc"):
            self._target(group, key)
        box.append(group)

        group = Adw.PreferencesGroup(
            title=tr("默认方案", "Default profile"),
            description=tr(
                "选择恢复原方案时，最后一个匹配的程序退出后会恢复启动前的设置。其他生效的规则优先。",
                "Restore the previous profile when the last matching app exits. Other matching rules take priority.",
            ),
        )
        self._target(group, "fallback")
        box.append(group)
        group = Adw.PreferencesGroup(
            title=tr("温度与电量提醒", "Temperature and battery alerts"),
            description=tr(
                "每次达到阈值时提醒一次。温度下降 3 °C 或电量回升 3 个百分点后可再次提醒。",
                "Alerts reset after a temperature drop of 3 °C or a battery increase of 3 percentage points.",
            ),
        )
        for key, (title, low, high, default, unit) in ALARMS.items():
            row = Adw.ActionRow(title=title)
            metric = automation.METRICS[key][0]
            switch = Gtk.Switch(
                valign=Gtk.Align.CENTER,
                tooltip_text=tr("启用{}提醒", "Enable {} alerts").format(
                    metric.lower() if is_english() else metric
                ),
            )
            value = Gtk.SpinButton.new_with_range(low, high, 1)
            value.set_numeric(True)
            value.set_valign(Gtk.Align.CENTER)
            value.set_tooltip_text(tr("{}（{}）", "{} ({})").format(title, unit))
            row.add_suffix(value)
            row.add_suffix(Gtk.Label(label=unit, width_chars=3))
            row.add_suffix(switch)
            row.set_activatable_widget(switch)
            group.add(row)
            self.switches[key + "_enabled"] = switch
            self.thresholds[key] = value
            switch.connect("notify::active", self._toggled, key + "_enabled")
            value.connect("value-changed", self._threshold, key)
        self._target(group, "alarm")
        box.append(group)
        self.refresh()
        self.set_selection(config.get("selected_profile"), False)

    @property
    def items(self):
        return self.config.setdefault("rules", [])

    def _action(self, group, title, icon, action, subtitle=""):
        row = Adw.ActionRow(title=title, subtitle=subtitle, activatable=True)
        row.add_prefix(Gtk.Image(icon_name=icon))
        row.add_suffix(Gtk.Image(icon_name="go-next-symbolic", css_classes=["dim-label"]))
        row.connect("activated", lambda _: action())
        group.add(row)
        return row

    def _switch(self, group, key, title):
        switch = Adw.SwitchRow(title=title)
        self.switches[key] = switch
        group.add(switch)
        switch.connect("notify::active", self._toggled, key)
        return switch

    def _target(self, group, key):
        row = Adw.ComboRow(title=TARGETS[key], use_subtitle=True, use_markup=False, subtitle_lines=1)
        row.set_list_factory(choice_factory())
        row.connect("notify::selected", self._selected, key)
        self.targets[key] = row
        group.add(row)

    def load(self, settings):
        self.settings = deepcopy(settings)
        self.refresh()

    def set_monitor_only(self, value):
        self.monitor = bool(value)
        self.refresh()

    def set_status(self, text):
        self.status.set_subtitle(text or "")
        self.status.set_visible(bool(text))

    def set_selection(self, name, applied):
        """Show the selected profile and whether its settings are applied."""
        if not isinstance(name, str) or name not in self.saved:
            name = None
        selection = (name, name is not None and bool(applied))
        if selection == self._selection:
            return
        previous, _ = self._selection
        self._selection = selection
        for profile in {previous, name}:
            if profile in self.saved and profile in self.profile_rows:
                self.profile_rows[profile].set_subtitle(self._profile_subtitle(profile))

    def refresh(self):
        self._updating = True
        try:
            if self._shown_profiles != list(self.saved.items()):
                self._profiles()
                self._shown_rules = None
                self._shown_profiles = deepcopy(list(self.saved.items()))
            else:
                for name, switch in self.awake_switches.items():
                    switch.set_active(name in self.config.get("awake_profiles", ()))
            if self._shown_rules != self.items:
                self._rules()
                self._shown_rules = deepcopy(self.items)
            for key, row in self.targets.items():
                name = self.config.get(key, "")
                keys = ["", *self.saved]
                if key == "fallback":
                    keys.append(None)
                    if not name and self.config.get("restore_on_exit"):
                        name = None
                if getattr(row, "keys", None) != keys:
                    empty = (
                        tr("仅提醒", "Notify only")
                        if key == "alarm"
                        else tr("保持当前参数", "Keep current settings")
                    )
                    choices = {"": empty} | {
                        k: (tr("应用 ", "Apply ") if key == "alarm" else "")
                        + profile_name(k, self.saved)
                        for k in self.saved
                    }
                    if key == "fallback":
                        choices[None] = tr("恢复程序启动前的方案", "Restore the previous profile")
                    _options(row, choices, name)
                else:
                    row.set_selected(row.keys.index(name) if name in row.keys else 0)
                row.set_sensitive(bool(self.saved) and (key != "alarm" or not self.monitor))
            for key, switch in self.switches.items():
                switch.set_active(self.config.get(key) is True)
            for key, spin in self.thresholds.items():
                raw = self.config.get(key + "_threshold")
                spin.set_value(raw if type(raw) is int else ALARMS[key][3])
                if not self.config.get(key + "_enabled"):
                    self.alerted.discard(key)
            self.pause.set_subtitle(
                tr(
                    "仅监测模式下暂停应用方案，温度与电量提醒仍然有效。",
                    "In Monitor only, alerts stay active and profiles are paused.",
                )
                if self.monitor
                else tr("暂停期间保留现有规则和提醒设置。", "Rules and alerts stay saved while paused.")
            )
            self.pause.set_sensitive(not self.monitor)
            self.enabled.set_sensitive(not self.monitor and bool(self.saved))
            self.supply.set_sensitive(not self.monitor and bool(self.saved))
            self.add.set_sensitive(bool(self.saved) and len(self.items) < automation.MAX_RULES)
            self.new.set_sensitive(bool(profiles.selected(self.settings)))
            self.capture.set_sensitive(bool(profiles.snapshot(self.settings)))
            self.export.set_sensitive(bool(self.saved))
            for button in self.apply_buttons.values():
                button.set_sensitive(not self.monitor)
        finally:
            self._updating = False

    def _changed(self, message=""):
        self.config["profiles"] = self.saved
        self.refresh()
        self.on_change()
        if message:
            self.notify(message)

    def _profiles(self):
        expanded = {k for k, row in self.profile_rows.items() if k and row.get_expanded()}
        if self._selection[0] not in self.saved:
            self._selection = (None, False)
        for row in self.profile_rows.values():
            self.library.remove(row)
        self.profile_rows.clear()
        self.apply_buttons.clear()
        self.awake_switches = {}
        if not self.saved:
            row = Adw.ActionRow(
                title=tr("尚未保存方案", "No saved profiles"),
                subtitle=tr(
                    "新建方案，或从 JSON 文件导入已有方案。", "Create a profile or import a JSON file."
                ),
            )
            self.library.add(row)
            self.profile_rows[""] = row
        for name, values in self.saved.items():
            row = Adw.ExpanderRow(
                title=profile_name(name, self.saved),
                use_markup=False,
                title_lines=2,
                subtitle=self._profile_subtitle(name),
            )
            row.add_prefix(Gtk.Image(icon_name="preferences-system-symbolic", css_classes=["accent"]))
            apply = _button(tr("应用", "Apply"), lambda n=name: self._apply(n))
            self.apply_buttons[name] = apply
            row.add_suffix(apply)
            row.add_suffix(
                _button(
                    tr("编辑方案", "Edit profile"),
                    lambda n=name: self._edit_profile(n),
                    "document-edit-symbolic",
                )
            )
            row.add_suffix(self._menu(name))
            awake = Adw.SwitchRow(
                title=tr("阻止自动锁屏和熄屏", "Prevent automatic screen locking and blanking"),
                subtitle=tr(
                    "仅在此方案生效时保持屏幕常亮。",
                    "Keep the screen on only while this profile is active.",
                ),
                active=name in self.config.get("awake_profiles", ()),
            )
            awake.connect("notify::active", self._awake_changed, name)
            self.awake_switches[name] = awake
            row.add_row(awake)
            for key, value in profiles.visible_settings(values).items():
                detail = profiles.describe(key, value)
                if key == "offsets" and is_english():
                    detail = detail.replace("、", ", ")
                row.add_row(
                    reading(
                        Adw.ActionRow(
                            title=profiles.NAMES[key],
                            subtitle=detail,
                            use_markup=False,
                            subtitle_selectable=True,
                        )
                    )
                )
            row.set_expanded(name in expanded)
            self.library.add(row)
            self.profile_rows[name] = row

    def _awake_changed(self, switch, _, name):
        if self._updating or name not in self.saved:
            return
        selected = set(self.config.get("awake_profiles", ()))
        if switch.get_active():
            selected.add(name)
        else:
            selected.discard(name)
        self.config["awake_profiles"] = [key for key in self.saved if key in selected]
        self._changed()

    def _profile_subtitle(self, name):
        values = self.saved[name]
        selected, applied = self._selection
        parts = []
        if name == selected:
            parts.append(tr("已选中", "Selected"))
            if applied:
                parts.append(tr("已应用", "Active"))
        parts.extend(GROUP_LABELS[title] for title, keys in GROUPS.items() if keys & values.keys())
        if "lact_profile" in values:
            parts.append(tr("显卡", "Graphics"))
        if "gpu_temp_target" in values:
            target = profiles.describe("gpu_temp_target", values["gpu_temp_target"])
            parts.append(f"{profiles.NAMES['gpu_temp_target']} {target}")
        if values.get("gpu_dynamic_boost"):
            parts.append(profiles.NAMES["gpu_dynamic_boost"])
        count = len(profiles.visible_settings(values))
        return " · ".join(parts) + tr(
            "　共 {} 项参数", " · {} setting" if count == 1 else " · {} settings"
        ).format(count)

    def _menu(self, name):
        menu = Gtk.MenuButton(
            icon_name="view-more-symbolic",
            tooltip_text=tr("更多操作", "More options"),
            css_classes=["flat"],
            valign=Gtk.Align.CENTER,
        )
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        popover = choice_popover(child=box)
        menu.set_popover(popover)

        def run(action):
            popover.popdown()
            action()

        for title, icon, action in (
            (
                tr("复制方案", "Duplicate profile"),
                "edit-copy-symbolic",
                lambda: self._edit_profile(name, True),
            ),
            (tr("重命名", "Rename"), "document-edit-symbolic", lambda: self._name_dialog(name)),
            (tr("导出方案", "Export profile"), "document-save-as-symbolic", lambda: self._export(name)),
            (
                tr("删除方案", "Delete profile"),
                "user-trash-symbolic",
                lambda: self._delete_profile(name),
            ),
        ):
            button = _button(title, lambda fn=action: run(fn), style="flat")
            button.set_child(menu_item(title, icon=icon))
            if title == tr("删除方案", "Delete profile"):
                button.add_css_class("error")
            box.append(button)
        return menu

    def _apply(self, name):
        if not self.monitor and name in self.saved:
            self.on_apply(name)

    def _edit_profile(self, name="", copy=False):
        ProfileDialog(self, name, copy).present(self.profiles.get_root())

    def save_draft(self, changes):
        check_limits(changes, self.settings)
        values = profiles.snapshot(self.settings)
        if "epp" in changes:
            values.pop("epp_value", None)
        if "epp_value" in changes:
            values.pop("epp", None)
        for key, val in changes.items():
            if key == "offsets":
                values.setdefault(key, {}).update(val)
            else:
                values[key] = deepcopy(val)
        if self.settings.get("dell_linked") and "dell_profile" in values:
            values.pop("dell_thermal", None)
        check_limits(values, {})
        self._name_dialog(draft=values)

    def capture_settings(self, settings, *, temporary_fans=False):
        current = profiles.snapshot(settings)
        if settings.get("dell_linked") and "dell_profile" in current:
            current.pop("dell_thermal", None)
        if not current:
            self.notify(tr("没有可保存的参数。", "No settings to save."))
            return
        self._name_dialog(current=current, temporary_fans=temporary_fans)

    def _name_dialog(self, original="", *, draft=None, current=None, temporary_fans=False):
        dialog = Adw.AlertDialog(
            heading=tr("重命名方案", "Rename profile")
            if original
            else tr("保存当前配置为方案", "Save current settings as a profile")
        )
        if draft is not None:
            dialog.set_heading(tr("将编辑后的参数保存为方案", "Save edits to a profile"))
        original_label = profile_name(original, self.saved)
        entry = Gtk.Entry(
            text=original_label,
            placeholder_text=tr("方案名称（最多 24 个字符）", "Profile name (up to 24 characters)"),
            max_length=24,
            activates_default=True,
        )
        picker = None
        if not original and self.saved:
            picker = _SaveDestination(self.saved, self._selection[0], entry)
        dialog.set_extra_child(picker or entry)
        dialog.add_response("cancel", tr("取消", "Cancel"))
        dialog.add_response("save", tr("保存", "Save"))
        dialog.set_response_appearance("save", Adw.ResponseAppearance.SUGGESTED)
        dialog.set_default_response("save")
        dialog.set_close_response("cancel")

        hint = (
            tr(
                "风扇增强将保存临时调节前的数值。",
                "Fan settings use the values from before temporary adjustments.",
            )
            if temporary_fans
            else ""
        )

        def validate(*_):
            target = picker.destination() if picker else None
            dialog.set_response_label(
                "save", tr("继续", "Continue") if target is not None else tr("保存", "Save")
            )
            if target is not None:
                dialog.set_body(hint)
                dialog.set_response_enabled("save", target in self.saved)
                return target if target in self.saved else None
            text = entry.get_text()
            try:
                name = _name(text)
                if original and name == original_label:
                    raise ValueError(tr("请填写未使用的方案名称", "Enter a name that is not in use"))
                _check_new_name(name, self.saved, replace=not original)
            except ValueError as exc:
                dialog.set_response_enabled("save", False)
                dialog.set_body(str(exc) if text and text != original_label else hint)
            else:
                dialog.set_response_enabled("save", True)
                dialog.set_body(hint)
                return name

        def save(_, response):
            if response != "save":
                return
            name = validate()
            if name is None:
                return
            if original:
                self._rename(original, name)
                self._changed(tr("方案已重命名", "Profile renamed"))
                return
            values = draft if draft is not None else current
            try:
                check_limits(values, {})
            except (ValueError, TypeError) as exc:
                self.notify(str(exc))
                return

            self._save_snapshot(name, values, active=current is not None)

        entry.connect("changed", validate)
        if picker:
            picker.mode.connect("notify::active-name", validate)
            picker.target.connect("notify::selected", validate)
        validate()
        dialog.connect("response", save)
        dialog.present(self.profiles.get_root())
        entry.grab_focus()

    def _save_snapshot(self, name, values, *, active):
        previous = deepcopy(self.saved.get(name))

        def store():
            if self.saved.get(name) != previous:
                self.notify(tr("方案已变化，请重新选择。", "The profile changed. Select it again."))
                return
            before = self.config.copy()
            self.saved[name] = values
            self.config["profiles"] = self.saved
            if active:
                self.config["selected_profile"] = name
                self.config["selected_context"] = deepcopy(values)
            self.refresh()
            if self.on_save() is False:
                if previous is None:
                    del self.saved[name]
                else:
                    self.saved[name] = previous
                self.config.clear()
                self.config.update(before)
                self.refresh()
                return
            self.notify(tr("方案已保存", "Profile saved"))

        if previous is None:
            store()
            return
        title = profile_name(name, self.saved)
        body = (
            tr(
                "当前生效的参数将替换「{}」中的全部设置。",
                "Active settings will replace all settings in “{}”.",
            )
            if active
            else tr(
                "编辑后的参数将替换「{}」中的全部设置。",
                "Your edits will replace all settings in “{}”.",
            )
        ).format(title)
        policy = automation.compile_policy(self.config, self.saved)
        if previous != values and name in policy["profiles"] and policy["enabled"]:
            body += tr(
                "自动切换将使用更新后的方案。",
                " Automatic switching will use the updated profile.",
            )
        _confirm(
            self.profiles,
            tr("覆盖已有方案？", "Replace profile?"),
            body,
            tr("覆盖", "Replace"),
            store,
            True,
        )

    def _rename(self, original, name):
        if original == name:
            return
        renamed = {name if k == original else k: v for k, v in self.saved.items()}
        self.saved.clear()
        self.saved.update(renamed)
        for rule in self.items:
            if rule["profile"] == original:
                rule["profile"] = name
        for key in (*TARGETS, "selected_profile"):
            if self.config.get(key) == original:
                self.config[key] = name
        if original in self.config.get("awake_profiles", ()):
            self.config["awake_profiles"] = [
                name if key == original else key for key in self.config["awake_profiles"]
            ]
        if self._selection[0] == original:
            self._selection = (name, self._selection[1])
        row = self.profile_rows.pop(original, None)
        if row is not None:
            self.profile_rows[name] = row

    def _clear_missing_selection(self):
        selected = self.config.get("selected_profile")
        if not isinstance(selected, str) or selected not in self.saved:
            self.config.pop("selected_profile", None)
            self.config.pop("selected_context", None)

    def _pause_affected(self, names):
        if names & automation.compile_policy(self.config, self.saved)["profiles"].keys():
            self.config["auto_paused"] = True
            return True
        return False

    def _store(self, name, values, original=""):
        if original:
            self._rename(original, name)
        self.saved[name] = values
        self._changed(tr("方案已保存", "Profile saved"))

    def _delete_profile(self, name):
        def delete():
            paused = self._pause_affected({name})
            del self.saved[name]
            if name in self.config.get("awake_profiles", ()):
                self.config["awake_profiles"].remove(name)
            self._clear_missing_selection()
            self.items[:] = [r for r in self.items if r["profile"] != name]
            for key in TARGETS:
                if self.config.get(key) == name:
                    self.config.pop(key)
            if not any(r.get("enabled", True) for r in self.items):
                self.config["rules_enabled"] = False
            if not any(self.config.get(k) in self.saved for k in ("ac", "dc")):
                self.config["switch"] = False
            self._changed(
                tr("方案已删除，自动切换已暂停。", "Profile deleted. Automatic switching paused.")
                if paused
                else tr("方案已删除", "Profile deleted")
            )

        _confirm(
            self.profiles,
            tr("删除方案？", "Delete profile?"),
            (
                f"Delete “{profile_name(name, self.saved)}” and all rules that use it."
                if is_english()
                else f"将删除「{name}」及引用它的切换规则。"
            ),
            tr("删除", "Delete"),
            delete,
            True,
        )

    def _export(self, name=""):
        data = deepcopy(
            {"profiles": {name: self.saved[name]}} if name else _backup(self.config, self.saved)
        )

        def save(path):
            profiles.store(path, data)
            self.notify(tr("已导出至 ", "Exported to ") + path.name)

        _choose(
            self.profiles,
            tr("导出性能方案", "Export profiles"),
            save,
            self.notify,
            "CorePilot-profile.json" if name else "CorePilot-backup.json",
        )

    def _import(self):
        _choose(self.profiles, tr("导入性能方案", "Import profiles"), self._preview, self.notify)

    def _preview(self, path):
        data = _read_backup(path)
        incoming = data["profiles"]
        complete = "rules" in data
        count = len(incoming.keys() & self.saved.keys())
        total = len(incoming)
        profile_count = f"{total} profile" if total == 1 else f"{total} profiles"
        if complete:
            rules = len(data["rules"])
            rule_count = f"{rules} rule" if rules == 1 else f"{rules} rules"
            body = (
                f"This backup contains {profile_count} and {rule_count}. Importing it replaces all profiles, rules and alerts and pauses automatic switching."
                if is_english()
                else f"备份包含 {len(incoming)} 个方案和 {len(data['rules'])} 条规则。"
                "导入后会替换全部方案、规则和提醒设置，并暂停自动切换。"
            )
        elif is_english():
            body = f"Import {profile_count}?"
            if count:
                body += (
                    " This will replace one existing profile."
                    if count == 1
                    else f" This will replace {count} existing profiles."
                )
        else:
            body = f"将导入 {total} 个方案，覆盖 {count} 个同名方案。"

        def accept():
            paused = complete or self._pause_affected(incoming.keys())
            if complete:
                self.saved.clear()
                self._shown_profiles = None
                self.items[:] = data["rules"]
                self.config.update({k: v for k, v in data.items() if k not in ("profiles", "rules")})
                self.config["auto_paused"] = True
                self.alerted.clear()
            self.saved.update(incoming)
            self._clear_missing_selection()
            self._changed(
                tr(
                    "已导入方案，请检查后恢复自动切换。",
                    "Profiles imported. Check your rules before resuming automatic switching.",
                )
                if paused
                else tr("已导入方案", "Profiles imported")
            )

        _confirm(
            self.profiles,
            tr("导入性能方案？", "Import profiles?"),
            body,
            tr("导入", "Import"),
            accept,
            complete or bool(count),
        )

    def _rules(self):
        for row in self.rule_rows:
            self.conditions.remove(row)
        self.rule_rows.clear()
        if not self.items:
            self.rule_rows.append(
                Adw.ActionRow(
                    title=tr("尚未添加规则", "No rules yet"),
                    subtitle=tr(
                        "先保存方案，再根据供电方式、程序、时间段或监测指标设置条件。",
                        "Save a profile, then set conditions based on power source, program, time or sensor readings.",
                    ),
                )
            )
        for index, rule in enumerate(self.items):
            title = rule.get("name") or tr("规则 ", "Rule ") + str(index + 1)
            title += "  →  " + profile_name(rule["profile"], self.saved)
            if not rule.get("enabled", True):
                title = tr("已停用 · ", "Off · ") + title
            description = automation.describe_rule(rule)
            if "start" in rule and rule["end"] < rule["start"]:
                start, end = rule["start"], rule["end"]
                times = tr("{} 至 {}", "{} to {}").format(
                    automation.clock_text(start), automation.clock_text(end)
                )
                before, matched, after = description.rpartition(times)
                if matched:
                    description = before + _time_range(start, end) + after
            row = Adw.ActionRow(title=title, subtitle=description, use_markup=False, activatable=True)
            row.add_prefix(
                Gtk.Label(label=f"{index + 1:02d}", css_classes=["numeric", "accent", "heading"])
            )
            row.connect("activated", lambda _, i=index: self._edit_rule(i))
            for icon, tip, action, enabled in (
                ("go-up", tr("上移", "Move up"), lambda i=index: self._move(i, -1), index > 0),
                (
                    "go-down",
                    tr("下移", "Move down"),
                    lambda i=index: self._move(i, 1),
                    index + 1 < len(self.items),
                ),
                (
                    "document-edit",
                    tr("编辑规则", "Edit rule"),
                    lambda i=index: self._edit_rule(i),
                    True,
                ),
                (
                    "edit-copy",
                    tr("复制规则", "Duplicate rule"),
                    lambda i=index: self._edit_rule(i, True),
                    len(self.items) < automation.MAX_RULES,
                ),
                (
                    "edit-delete",
                    tr("删除规则", "Delete rule"),
                    lambda i=index: self._delete_rule(i),
                    True,
                ),
            ):
                button = _button(tip, action, icon + "-symbolic")
                button.set_sensitive(enabled)
                row.add_suffix(button)
            self.rule_rows.append(row)
        for row in self.rule_rows:
            self.conditions.add(row)

    def _edit_rule(self, index=None, copy=False):
        RuleDialog(self, index, copy).present(self.rules.get_root())

    def _save_rule(self, index, rule):
        automation.check_rule(rule)
        if rule["profile"] not in self.saved:
            raise ValueError(tr("请选择已保存的方案", "Select a saved profile"))
        if index is None:
            if len(self.items) >= automation.MAX_RULES:
                raise ValueError(tr("最多可保存 128 条规则", "You can save up to 128 rules"))
            self.items.append(rule)
        else:
            self.items[index] = rule
        self._rules_changed()

    def _move(self, index, step):
        if 0 <= index < len(self.items) and 0 <= index + step < len(self.items):
            self.items.insert(index + step, self.items.pop(index))
            self._rules_changed()

    def _delete_rule(self, index):
        def delete():
            self.items.pop(index)
            self._rules_changed()

        title = self.items[index].get("name") or (
            f"Rule {index + 1}" if is_english() else f"规则 {index + 1}"
        )
        _confirm(
            self.rules,
            tr("删除规则？", "Delete rule?"),
            (f"Delete “{title}”." if is_english() else f"将删除「{title}」。"),
            tr("删除", "Delete"),
            delete,
            True,
        )

    def _rules_changed(self):
        active = self.config.get("rules_enabled")
        self.config["rules_enabled"] = False
        self._changed(
            tr("规则已修改，请重新启用自定义规则。", "Rule changed. Turn rules back on when ready.")
            if active
            else ""
        )

    def _set(self, key, value):
        self.config[key] = value
        if key == "auto_paused":
            self.config["sync_policy"] = True
        self._changed()

    def _toggled(self, row, _, key):
        value = row.get_active()
        if self._updating or value == bool(self.config.get(key)):
            return
        if (key in ("rules_enabled", "switch") and value) or (key == "auto_paused" and not value):
            self.refresh()
            if self.monitor:
                return
            if key == "rules_enabled" and not any(r.get("enabled", True) for r in self.items):
                self.notify(tr("请先添加并启用至少一条规则", "Add and enable at least one rule first"))
                return
            if key == "switch" and not any(self.config.get(k) in self.saved for k in ("ac", "dc")):
                self.notify(
                    tr("请先选择供电方式对应的方案", "Choose a profile for this power source first")
                )
                return
            title = {
                "rules_enabled": tr("启用自定义规则？", "Enable rules?"),
                "switch": tr("按供电方式切换方案？", "Switch profiles by power source?"),
                "auto_paused": tr("恢复所有自动切换？", "Resume automatic switching?"),
            }[key]
            _confirm(
                self.rules,
                title,
                tr(
                    "系统服务会直接应用并保留符合条件的方案，在托盘运行时继续生效。请先确认方案稳定。",
                    "The service will apply matching profiles automatically, including while CorePilot is in the tray. Check the settings first.",
                ),
                tr("恢复", "Resume") if key == "auto_paused" else tr("启用", "Enable"),
                lambda: self._set(key, value),
            )
        else:
            self._set(key, value)

    def _selected(self, row, _, key):
        if self._updating or row.get_selected() == Gtk.INVALID_LIST_POSITION:
            return
        name = _value(row)
        previous = self.config.get(key, "")
        if key == "fallback" and not previous and self.config.get("restore_on_exit"):
            previous = None
        if name == previous:
            return
        if key == "alarm" and name:
            self.refresh()
            if not self.monitor:
                _confirm(
                    self.rules,
                    tr("启用提醒方案？", "Enable the alert profile?"),
                    (
                        f"Apply “{profile_name(name, self.saved)}” automatically when an alert is triggered."
                        if is_english()
                        else f"触发提醒时会自动应用「{name}」并保留参数。"
                    ),
                    tr("启用", "Enable"),
                    lambda: self._set(key, name),
                )
        elif key == "fallback":
            self.config["restore_on_exit"] = name is None
            self.config[key] = name or ""
            self._rules_changed()
        elif key in ("ac", "dc"):
            active = self.config.get("switch")
            self.config.update({key: name, "switch": False})
            self._changed(
                tr(
                    "供电方案已修改，请重新启用自动切换。",
                    "Power profile changed. Turn automatic switching back on when ready.",
                )
                if active
                else ""
            )
        else:
            self._set(key, name)

    def _threshold(self, spin, key):
        if not self._updating:
            self._set(key + "_threshold", spin.get_value_as_int())

    def check_alerts(self, values):
        """Report each threshold crossing once, using the service's three-unit hysteresis."""
        for key, (title, _, _, _, unit) in ALARMS.items():
            battery = key == "battery"
            if not self.switches[key + "_enabled"].get_active() or (
                battery and values.get("ac") is not False
            ):
                self.alerted.discard(key)
                continue
            value = values.get(key)
            if value is None or not math.isfinite(value):
                continue
            delta = (value - self.thresholds[key].get_value_as_int()) * (-1 if battery else 1)
            if delta <= -3:
                self.alerted.discard(key)
            elif delta >= 0 and key not in self.alerted:
                self.alerted.add(key)
                suffix = "%" if is_english() and unit == "%" else " " + unit
                self.notify(f"{title} {value:g}{suffix}")
