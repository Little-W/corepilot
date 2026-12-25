# SPDX-License-Identifier: GPL-3.0-only
"""Editable CPU settings for the main window and profile editor."""

import gi

from i18n import is_english, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GObject, Gtk, Pango  # noqa: E402

import hardware  # noqa: E402
from gtk_style import choice_factory, page_body  # noqa: E402
from profiles import DOMAINS, EPP, NAMES, STOCK, selected, validate_saved  # noqa: E402

_MMIO_MIN = {
    key: hardware._mmio_target(key, minimum) / 1_000_000
    for key, minimum in (("mmio_tau", 1), ("mmio_tau2", 1 / 1024))
}
_FALLBACK_RATIO_LIMITS = (46,) * 8
_ALL45 = (46, 46, 45, 45, 45, 45, 45, 45)


def _restorable(key, value):
    if key in DOMAINS:
        return type(value) in (int, float) and hardware.OFFSET_MIN_MV <= value <= hardware.OFFSET_MAX_MV
    try:
        validate_saved({key: value})
    except ValueError:
        return False
    return True


def _valid_ratios(values, lower, upper):
    return (
        isinstance(values, (list, tuple))
        and len(values) == 8
        and all(
            type(value) is int and low <= value <= high
            for value, low, high in zip(values, lower, upper)
        )
        and all(a >= b for a, b in zip(values, values[1:]))
    )


def group(body, title, description="", suffix=None):
    section = Adw.PreferencesGroup(title=title, description=description)
    if suffix:
        section.set_header_suffix(suffix)
    body.append(section)
    return section


def note(section, text=""):
    label = Gtk.Label(
        label=text,
        xalign=0,
        wrap=True,
        wrap_mode=Pango.WrapMode.WORD_CHAR,
        css_classes=["caption", "dim-label"],
        margin_top=8,
        margin_start=4,
    )
    section.add(label)
    return label


def button(title, action):
    widget = Gtk.Button(label=title, valign=Gtk.Align.CENTER)
    widget.connect("clicked", lambda _: action())
    return widget


def _disable_wheel(widget):
    for controller in widget.observe_controllers():
        if isinstance(controller, Gtk.EventControllerScroll):
            controller.set_propagation_phase(Gtk.PropagationPhase.NONE)


def spin(title, low, high, digits=0, step=1):
    widget = Gtk.SpinButton.new_with_range(low, high, step)
    widget.set_digits(digits)
    widget.set_numeric(True)
    widget.set_valign(Gtk.Align.CENTER)
    widget.set_width_chars(max(len(f"{v:.{digits}f}") for v in (low, high)))
    widget.update_property([Gtk.AccessibleProperty.LABEL], [title])
    _disable_wheel(widget)
    return widget


def number_row(section, title, low, high, unit="", digits=0, step=1):
    label = f"{title} ({unit})" if unit else title
    row = Adw.ActionRow(title=label)
    field = spin(label, low, high, digits, step)
    scale = Gtk.Scale(
        orientation=Gtk.Orientation.HORIZONTAL,
        adjustment=field.get_adjustment(),
        hexpand=True,
        width_request=100,
        round_digits=0,
        valign=Gtk.Align.CENTER,
    )
    scale.update_property([Gtk.AccessibleProperty.LABEL], [label])
    _disable_wheel(scale)
    row.add_suffix(scale)
    row.add_suffix(field)
    section.add(row)
    return row, scale, field


class Choice(Adw.ComboRow):
    """Keep the service values separate from the translated labels."""

    def __init__(self, title):
        super().__init__(title=title, use_markup=False)
        self.set_list_factory(choice_factory())
        self.values = ()

    def populate(self, labels, current):
        self.values = tuple(labels)
        if current in labels:
            self.set_model(Gtk.StringList.new(list(labels.values())))
            self.select(current)
        else:
            self.values = ()
            self.set_model(Gtk.StringList.new([tr("不可用", "Unavailable")]))
        self.set_sensitive(bool(self.values))

    def select(self, value):
        if value in self.values:
            self.set_selected(self.values.index(value))

    @property
    def value(self):
        index = self.get_selected()
        return self.values[index] if index < len(self.values) else None


def field_value(widget):
    if isinstance(widget, Choice):
        return widget.value
    if isinstance(widget, Adw.SwitchRow):
        return widget.get_active()
    if widget.get_digits():
        return round(widget.get_value(), widget.get_digits())
    return widget.get_value_as_int()


def watch(widget, callback):
    if isinstance(widget, Gtk.SpinButton):
        widget.connect("value-changed", callback)
    else:
        signal = "notify::selected" if isinstance(widget, Choice) else "notify::active"
        widget.connect(signal, lambda w, _: callback(w))


class Controls(GObject.Object):
    __gsignals__ = {"field-edited": (GObject.SignalFlags.RUN_LAST, None, (str,))}

    def __init__(self):
        super().__init__()
        self.fields = {}
        self.slider = {}
        self.rows = {}
        self.ratios = []
        self.ratio_sliders = []
        self.ratio_caps = []
        self.est = []
        self.offsets = {}
        self.frequency = Gtk.ScrolledWindow()
        self.power = Gtk.ScrolledWindow()
        self.voltage = Gtk.ScrolledWindow()
        self._frequency(page_body(self.frequency))
        self._power(page_body(self.power))
        self._voltage(page_body(self.voltage))
        for key, widget in self.fields.items():
            watch(widget, lambda _, k=key: self._edited(k))
        for widget in self.offsets.values():
            watch(widget, lambda field: self._edited("offsets") if field.get_sensitive() else None)
        self.load({})

    def _switch(self, section, key, title=None, subtitle=""):
        row = Adw.SwitchRow(title=title or NAMES[key], subtitle=subtitle)
        self.fields[key] = row
        section.add(row)
        return row

    def _choice(self, section, key, title):
        row = Choice(title)
        self.fields[key] = row
        section.add(row)
        return row

    def _number(self, section, key, low, high, unit="", digits=0, title=None):
        offset = key in DOMAINS
        name = title or (DOMAINS[key] if offset else NAMES[key])
        row, scale, field = number_row(section, name, _MMIO_MIN.get(key, low), high, unit, digits)
        self.rows[key] = row
        self.slider[key] = scale
        target = self.offsets if offset else self.fields
        target[key] = field

    def _frequency(self, body):
        policy = group(body, tr("性能策略", "Performance policy"))
        self.turbo = self._switch(policy, "turbo", tr("启用 Intel 睿频", "Intel Turbo Boost"))
        self.epp = self._choice(policy, "epp", tr("能效偏好 EPP", "Energy preference (EPP)"))
        self._number(policy, "epp_value", 0, 255, title=tr("EPP 数值", "EPP value"))
        self._number(policy, "energy_perf_bias", 0, 15, title=tr("能效偏置 EPB", "Energy bias (EPB)"))
        note(
            policy,
            tr(
                "EPP 越低，处理器越倾向于提高频率。预设和数值以最后一次编辑为准。系统电源管理服务也可能调整此项。",
                "Lower EPP values favor higher speeds. The last preset or number you enter takes effect. System power settings can also change EPP.",
            ),
        )

        shortcuts = Gtk.Box(spacing=6)
        self.stock = button(tr("默认倍率", "Default ratios"), lambda: self.set_ratios(STOCK))
        self.all45 = button(
            tr("八核心 4.5 GHz", "4.5 GHz with 8 cores"), lambda: self.set_ratios(_ALL45)
        )
        shortcuts.append(self.stock)
        shortcuts.append(self.all45)
        limits = group(
            body,
            tr("睿频倍率", "Turbo ratios"),
            tr(
                "每格对应同时活跃的物理核心数量。倍率上限由处理器和固件决定。",
                "Each tile corresponds to the number of active physical cores. The CPU and firmware set the ratio limits.",
            ),
            suffix=shortcuts,
        )
        grid = Gtk.Grid(column_homogeneous=True, column_spacing=8, row_spacing=8)
        for i in range(8):
            cell = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, css_classes=["card"])
            cell.append(
                Gtk.Label(
                    label=(
                        ("1 core" if i == 0 else f"{i + 1} cores")
                        if is_english()
                        else f"{i + 1} 个核心"
                    ),
                    margin_top=10,
                    css_classes=["caption"],
                )
            )
            estimate = Gtk.Label(css_classes=["heading", "accent", "numeric"])
            title = tr(
                f"{i + 1} 个活跃核心时的倍率",
                "Ratio with one active core" if i == 0 else f"Ratio with {i + 1} active cores",
            )
            field = spin(title, 8, _FALLBACK_RATIO_LIMITS[i])
            scale = Gtk.Scale(
                orientation=Gtk.Orientation.HORIZONTAL,
                adjustment=field.get_adjustment(),
                round_digits=0,
                margin_start=8,
                margin_end=8,
            )
            scale.update_property([Gtk.AccessibleProperty.LABEL], [title])
            _disable_wheel(scale)
            cap = Gtk.Label(css_classes=["caption", "dim-label"])
            field.set_halign(Gtk.Align.CENTER)
            field.set_margin_bottom(8)
            cell.append(estimate)
            cell.append(cap)
            cell.append(scale)
            cell.append(field)
            self.est.append(estimate)
            self.ratios.append(field)
            self.ratio_sliders.append(scale)
            self.ratio_caps.append(cap)
            grid.attach(cell, i % 4, i // 4, 1, 1)
            field.connect("value-changed", self._ratio_changed)
        limits.add(grid)
        self.ratio_access = note(limits)
        self.hint = note(limits)
        hwp = group(body, tr("Speed Shift 性能范围", "Speed Shift range"))
        for key in ("min_perf_pct", "max_perf_pct"):
            self._number(hwp, key, 0, 100, "%")
        self.boost = self._switch(
            hwp,
            "hwp_dynamic_boost",
            subtitle=tr(
                "I/O 等待结束时短暂提高最低性能", "Briefly raise minimum performance after an I/O wait"
            ),
        )
        clock = group(body, tr("时钟与空闲状态", "Clock and idle states"))
        self._switch(clock, "c1e")
        self._choice(clock, "clock_modulation", tr("软件时钟调制占空比", "Clock modulation duty cycle"))
        self._choice(clock, "idle_limit", tr("Linux 最深空闲状态", "Deepest idle state"))
        self.status = note(clock)
        note(
            clock,
            tr(
                "Speed Shift、SpeedStep 和外部过热保护状态仅供查看。此处理器使用软件时钟调制，未提供芯片组调制读数。",
                "Speed Shift, SpeedStep and BD PROCHOT are read-only. This processor reports software clock modulation.",
            ),
        )

    def _power(self, body):
        package = group(
            body,
            tr("处理器封装功耗", "CPU package power"),
            tr(
                "PL1 限制持续功耗，PL2 限制短时功耗。处理器会采用最接近的可用时间窗口。",
                "PL1 controls sustained power and PL2 controls short bursts. The processor uses the closest available time window.",
            ),
        )
        self.match = button(tr("复制封装功耗上限", "Copy PL1 and PL2"), self.match_power)
        mmio = group(body, tr("独立功耗限制 · MMIO", "MMIO power limits"), suffix=self.match)
        for section, prefix in ((package, ""), (mmio, "mmio_")):
            self._number(section, prefix + "pl1", 1, 150, "W", 2, "PL1" if is_english() else None)
            self._number(
                section,
                prefix + "tau",
                1,
                128,
                tr("秒", "s"),
                6 if prefix else 2,
                tr("PL1 时间窗口", "PL1 time window"),
            )
            self._number(section, prefix + "pl2", 1, 150, "W", 2, "PL2" if is_english() else None)
            self._number(
                section,
                prefix + "tau2",
                1 / 1024,
                128,
                tr("秒", "s"),
                6,
                tr("PL2 时间窗口", "PL2 time window"),
            )
        for key in ("pl1_clamp", "pl2_clamp"):
            self._switch(package, key)
        note(
            package,
            tr(
                "启用强制限制后，处理器可将频率降至请求值以下以满足功耗要求。",
                "Enforcing a limit can reduce clock speeds below the requested speed.",
            ),
        )
        self.mmio = note(package)
        note(
            mmio,
            tr(
                "两组限制可同时生效。无法精确恢复的时间窗口仅显示当前值。",
                "Both sets of limits can apply at once. A time window is read-only if it cannot be restored exactly.",
            ),
        )
        balance = group(
            body,
            tr("核心与核显功耗分配", "Sharing power between the processor and graphics"),
            tr(
                "权重越大，分配优先级越高。各域的功耗限制和锁定状态仅供查看。",
                "Higher numbers give higher priority. Limits and lock status are read-only.",
            ),
        )
        for key in ("power_balance_core", "power_balance_gpu"):
            self._number(balance, key, 0, 31)
        self.planes = note(balance)
        temp = group(body, tr("温度控制", "Temperature"))
        self._number(
            temp, "temp_limit", 70, 100, "°C", title=tr("开始降频的温度", "Start reducing speed at")
        )
        self.thermal = note(temp)
        note(
            temp,
            tr(
                "处理器达到设定温度后会主动降频。压力测试的停止温度为 93 °C。",
                "The processor slows down at this temperature. Stress tests stop at 93 °C.",
            ),
        )

    def _voltage(self, body):
        self.zero = button(tr("偏移归零", "Reset offsets"), self._zero)
        offsets = group(
            body,
            tr("电压偏移", "Voltage offsets"),
            tr(
                "负值降低电压，正值提高电压。提高电压通常会增加功耗和发热。固定电压域仅供查看。",
                "Negative offsets lower voltage. Positive offsets raise it and typically increase power use and heat. Fixed-voltage domains are read-only.",
            ),
            suffix=self.zero,
        )
        for key in ("core", "cache", "gpu", "uncore"):
            self._number(offsets, key, hardware.OFFSET_MIN_MV, hardware.OFFSET_MAX_MV, "mV", 2)
        self.vdetail = note(offsets)
        note(
            offsets,
            tr(
                "处理器以约 0.98 mV 为步长调整电压，应用后显示实际读数。IccMax 缺少可靠的供电控制器地址，V/F 曲线和固定电压写入未启用。",
                "Voltage changes in steps of about 0.98 mV. The current value appears after you apply the change.",
            ),
        )
        ring = group(body, tr("环形总线与高速缓存", "Ring and cache"))
        for key in ("ring_min", "ring_max"):
            self._number(ring, key, 8, 38, "×")
        advice = group(body, tr("调节建议", "Adjusting voltage"))
        row = Adw.ActionRow(
            title=tr("调节前请保存工作", "Save your work first"),
            subtitle=tr(
                "建议每次调整 5 mV，保留设置后运行压力测试。电压过低可能造成计算错误或系统无响应。",
                "Try 5 mV at a time and run a stress test after each change. Too little voltage can cause calculation errors or freeze the computer.",
            ),
        )
        row.add_prefix(Gtk.Image(icon_name="dialog-warning-symbolic", css_classes=["warning"]))
        advice.add(row)

    def _zero(self):
        for field in self.offsets.values():
            if field.get_sensitive():
                field.set_value(0)

    def match_power(self):
        for key in ("pl1", "pl2"):
            target = self.fields["mmio_" + key]
            if target.get_sensitive() and self.fields[key].get_visible():
                target.set_value(self.fields[key].get_value())

    def _edited(self, key):
        if self.loading or (key in self.fields and not self.fields[key].get_sensitive()):
            return
        if key == "mmio_tau" and _MMIO_MIN[key] < self.fields[key].get_value() < 1:
            self.fields[key].set_value(1)
            return
        if key in ("epp", "epp_value"):
            self.loading = True
            if key == "epp_value" or self.epp.value is None:
                key = "epp_value"
                self.epp.select(None)
            elif "epp_value" in self.before:
                self.fields["epp_value"].set_value(self.before["epp_value"])
            self.epp_mode = key
            self.loading = False
        self.emit("field-edited", key)

    def _ratio_changed(self, field):
        if not self.loading and field.get_sensitive():
            self._estimate()
            self._edited("ratios")

    def _estimate(self):
        values = [field.get_value_as_int() for field in self.ratios]
        available = self.ratios[0].get_visible()
        invalid = available and values != sorted(values, reverse=True)
        for value, label in zip(values, self.est):
            label.set_label(f"{value / 10:.1f} GHz" if available else "—")
        self.hint.set_css_classes(["caption", "warning" if invalid else "dim-label"])
        self.hint.set_label(
            tr(
                "活跃核心数量增加时，倍率必须保持不变或降低。",
                "As more cores become active, ratios must stay the same or decrease.",
            )
            if invalid
            else tr(
                "倍率每增加 1，频率上限约提高 100 MHz。实际频率还受负载、温度和功耗限制。",
                "Each step raises the frequency limit by about 100 MHz. Actual speeds depend on load, temperature and power.",
            )
            if available
            else tr("连接硬件后可读取和调整倍率。", "Connect to the hardware service to adjust ratios.")
        )

    def set_ratios(self, values):
        if not self.loading and not all(
            field.get_sensitive() and value <= field.get_adjustment().get_upper()
            for field, value in zip(self.ratios, values)
        ):
            return
        for field, value in zip(self.ratios, values):
            field.set_value(value)
        self._estimate()

    def load(self, settings):
        self.loading = True
        try:
            self._load(settings)
        finally:
            self.loading = False

    def _load(self, data):
        self.before = selected(data)
        self.ready = bool(self.before)
        self.epp_mode = None
        locked = set(data.get("locked", ()))
        voltage_locked = set(data.get("voltage_locked", ()))
        voltage_modes = data.get("voltage_modes", {})
        options = dict(EPP)
        if (
            "epp_value" in data
            and "epp_value" not in locked
            and _restorable("epp_value", data["epp_value"])
        ):
            options[None] = tr("自定义数值", "Custom value")
        preset = data.get("epp")
        self.epp.populate(options, preset if preset in EPP else None)
        self.fields["clock_modulation"].populate(
            {
                v: f"{v:g}%" if v < 100 else tr("100% · 关闭调制", "100% · Off")
                for v in (50, 62.5, 75, 87.5, 100)
            },
            data.get("clock_modulation"),
        )
        self.fields["idle_limit"].populate(
            {i: f"state{i} · {name}" for i, name in enumerate(data.get("idle_states", ())) if i},
            data.get("idle_limit"),
        )
        for key, field in (self.fields | self.offsets).items():
            offset = key in self.offsets
            values = data.get("offsets", {}) if offset else data
            override = offset and voltage_modes.get(key) == "override"
            domain_locked = offset and key in voltage_locked
            fixed = ("offsets" if offset else key) in locked or domain_locked or override
            enabled = key in values and not fixed
            if isinstance(field, Choice):
                enabled = enabled and bool(field.values)
            elif isinstance(field, Adw.SwitchRow):
                field.set_active(values.get(key, False))
            else:
                value = values.get(key)
                available = value is not None and _restorable(key, value)
                enabled = enabled and available
                field.set_value(value if available else field.get_adjustment().get_lower())
                subtitle = "" if available else tr("不可用", "Unavailable")
                if available and override:
                    subtitle = tr("固定电压，仅供查看", "Fixed voltage, read-only")
                elif available and domain_locked:
                    subtitle = tr("电压域已锁定", "Voltage domain locked")
                if value is not None and not available:
                    subtitle = (
                        f"Current value {value} is outside the range"
                        if is_english()
                        else f"当前读数 {value} 超出可调范围"
                    )
                    fixed = True
                self.rows[key].set_subtitle(subtitle)
                self.slider[key].set_sensitive(enabled)
                self.slider[key].set_visible(available)
                field.set_visible(available)
            field.set_sensitive(enabled)
            self.rows.get(key, field).set_tooltip_text(
                tr("此项已锁定或无法精确恢复原值", "Locked or cannot be restored exactly")
                if fixed
                else None
                if enabled
                else tr(
                    "当前权限或硬件接口未提供此设置",
                    "Unavailable with the current device or permissions",
                )
            )
        ratios = data.get("ratios")
        limits = data.get("ratio_limits")
        if not _valid_ratios(limits, STOCK, (50,) * 8):
            limits = _FALLBACK_RATIO_LIMITS
        valid = _valid_ratios(ratios, (8,) * 8, limits)
        ratio_locked = "ratios" in locked
        enabled = valid and not ratio_locked
        self.stock.set_sensitive(enabled)
        self.all45.set_sensitive(
            enabled and all(preset <= limit for preset, limit in zip(_ALL45, limits))
        )
        for field, slider, cap, limit in zip(self.ratios, self.ratio_sliders, self.ratio_caps, limits):
            field.set_range(8, limit)
            cap.set_label(tr("上限 {}×", "Max {}×").format(limit))
            for widget in (field, slider):
                widget.set_sensitive(enabled)
                widget.set_visible(valid)
        self.ratio_access.set_visible(valid or ratio_locked)
        self.ratio_access.set_label(
            tr("处理器睿频倍率已锁定，仅供查看。", "CPU turbo ratios are locked and read-only.")
            if ratio_locked
            else tr("处理器睿频倍率可编程。", "CPU turbo ratios are programmable.")
        )
        self.set_ratios(ratios if valid else STOCK)
        if ratios is not None and not valid:
            readings = (
                tr("、", ", ").join(map(str, ratios))
                if isinstance(ratios, (list, tuple))
                else str(ratios)
            )
            self.hint.set_label(
                tr("当前倍率无法恢复，仅供查看。当前读数为 ", "Read-only. Current ratios: ") + readings
            )
        self.zero.set_sensitive(any(field.get_sensitive() for field in self.offsets.values()))
        self.match.set_sensitive(
            any(
                self.fields[k].get_visible() and self.fields["mmio_" + k].get_sensitive()
                for k in ("pl1", "pl2")
            )
        )
        self._readings(data)

    def _readings(self, data):
        def state(key):
            return {True: tr("开启", "On"), False: tr("关闭", "Off"), None: "—"}[data.get(key)]

        def fmt(key, digits=0):
            value = data.get(key)
            return f"{value:.{digits}f}" if value is not None else "—"

        self.status.set_label(
            (
                f"Speed Shift  {state('speed_shift')}    SpeedStep  {state('speedstep')}    BD PROCHOT  {state('bd_prochot')}\nHWP request range  {fmt('speed_shift_min')} to {fmt('speed_shift_max')}"
                if is_english()
                else f"Speed Shift  {state('speed_shift')}    SpeedStep  {state('speedstep')}    BD PROCHOT  {state('bd_prochot')}\n"
                f"HWP 请求范围  {fmt('speed_shift_min')} 至 {fmt('speed_shift_max')}"
            )
        )
        self.thermal.set_label(
            (
                f"Temperature lock  {state('temp_locked')}    BD PROCHOT  {state('bd_prochot')}"
                if is_english()
                else f"温度锁定  {state('temp_locked')}    外部过热保护 BD PROCHOT  {state('bd_prochot')}"
            )
        )
        independent = "    ".join(
            f"{name}  {data[key]:g} {unit}"
            for name, key, unit in (
                ("PL1", "mmio_pl1", "W"),
                (tr("窗口", "Window"), "mmio_tau", tr("秒", "s")),
                ("PL2", "mmio_pl2", "W"),
                (tr("窗口", "Window"), "mmio_tau2", tr("秒", "s")),
            )
            if data.get(key) is not None
        )
        self.mmio.set_label(
            (
                f"PL1  {state('pl1_enabled')}    PL2  {state('pl2_enabled')}    Locked  {state('pl_locked')}    PL4  {fmt('pl4', 1)} W\nMMIO  {state('mmio_enabled')}    {independent}"
                if is_english()
                else f"PL1  {state('pl1_enabled')}    PL2  {state('pl2_enabled')}    功耗锁定  {state('pl_locked')}    PL4  {fmt('pl4', 1)} W\n"
                f"独立 MMIO  {state('mmio_enabled')}    {independent}"
            )
        )
        planes = []
        for prefix, title in (
            ("pp0", tr("PP0 处理器核心", "PP0 CPU cores")),
            ("pp1", tr("PP1 集成显卡", "PP1 integrated graphics")),
        ):
            planes.append(
                (
                    f"{title}    {fmt(prefix + '_limit', 2)} W    {fmt(prefix + '_tau', 6)} s    {fmt(prefix + '_energy_j', 1)} J\nLimit  {state(prefix + '_enabled')}    Enforce  {state(prefix + '_clamp')}    Locked  {state(prefix + '_locked')}"
                    if is_english()
                    else f"{title}    {fmt(prefix + '_limit', 2)} W    {fmt(prefix + '_tau', 6)} 秒    {fmt(prefix + '_energy_j', 1)} J\n"
                    f"限制  {state(prefix + '_enabled')}    强制  {state(prefix + '_clamp')}    锁定  {state(prefix + '_locked')}"
                )
            )
        planes.append(
            (
                f"TDP level  {fmt('tdp_level')}    Locked  {state('tdp_locked')}"
                if is_english()
                else f"TDP 等级  {fmt('tdp_level')}    锁定  {state('tdp_locked')}"
            )
        )
        self.planes.set_label("\n".join(planes))
        details = []
        for key, mode in data.get("voltage_modes", {}).items():
            if key in DOMAINS:
                name = {
                    "adaptive": tr("自适应", "Adaptive"),
                    "override": tr("固定电压", "Fixed voltage"),
                }.get(mode, mode)
                target = data.get("voltage_targets", {}).get(key)
                voltage = f"{target:g} mV" if target else tr("自动", "Auto")
                ratio = data.get("voltage_ratios", {}).get(key) or tr("自动", "Auto")
                details.append(
                    (
                        f"{DOMAINS[key]}    {name}    Target voltage  {voltage}    OC ratio  {ratio}"
                        if is_english()
                        else f"{DOMAINS[key]}    {name}    目标电压  {voltage}    OC 倍率  {ratio}"
                    )
                )
        self.vdetail.set_label("\n".join(details))
        self.vdetail.set_visible(bool(details))

    def changes(self):
        patch = {}
        for key, field in self.fields.items():
            if not field.get_sensitive() or key not in self.before:
                continue
            value = field_value(field)
            if key in ("epp", "epp_value"):
                if self.epp_mode == key:
                    patch[key] = value
            elif isinstance(field, Gtk.SpinButton):
                tolerance = 0.00000051 if field.get_digits() == 6 else 0.0051
                if abs(value - self.before[key]) > tolerance:
                    patch[key] = value
            elif value != self.before[key]:
                patch[key] = value
        ratios = [field.get_value_as_int() for field in self.ratios]
        if self.ratios[0].get_sensitive() and ratios != list(self.before["ratios"]):
            patch["ratios"] = ratios
        offsets = {
            key: field_value(field)
            for key, field in self.offsets.items()
            if field.get_sensitive() and abs(field_value(field) - self.before["offsets"][key]) > 0.0051
        }
        if offsets:
            patch["offsets"] = offsets
        return patch
