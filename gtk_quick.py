# ruff: noqa: E402
"""Compact power controls that share the main window's hardware session."""

import time

import gi

from i18n import is_english, profile_name, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, GLib, Gtk, Pango

from gtk_session import DEFAULTS, DURATIONS
from gtk_shell import icon_button
from gtk_stats import action, box, fmt, label
from gtk_style import menu_item, plan_icon, popover

FANS = {"dell_fan_cpu": "CPU", "dell_fan_gpu": "GPU"}
THEME = """
window.power-popup {
  --accent-bg-color: #3584ff;
  --accent-color: oklab(from var(--accent-bg-color) var(--standalone-color-oklab));
  background: transparent; box-shadow: none;
}
.power-popup .sheet {
  background: alpha(var(--window-bg-color), .94); color: var(--window-fg-color);
  border: 1px solid var(--border-color); border-radius: 20px;
  box-shadow: 0 3px 10px rgba(0,0,0,.22);
}
.power-popup .source, .power-popup .glyph {
  background: alpha(currentColor,.12); color: var(--accent-color);
  border-radius: 10px; padding: 7px;
}
.power-popup .source {padding: 10px; border-radius: 13px;}
.power-popup .performance {color: color-mix(in srgb, #ed7200 78%, var(--window-fg-color));}
.power-popup .quiet {color: color-mix(in srgb, #24a353 78%, var(--window-fg-color));}
.power-popup .battery {color: color-mix(in srgb, #009baf 78%, var(--window-fg-color));}
.power-popup .custom-icon {color: color-mix(in srgb, #9754de 78%, var(--window-fg-color));}
.power-popup .digit {font-feature-settings: "tnum";}
.power-popup button.plan, .power-popup .custom > button {
  min-height: 32px; border-radius: 13px; padding: 7px 10px;
  background: alpha(var(--card-bg-color), .74); color: var(--card-fg-color);
  box-shadow: inset 0 0 0 1px alpha(var(--border-color),.42);
}
.power-popup button.plan:hover, .power-popup .custom > button:hover {
  background: color-mix(in srgb,var(--card-bg-color),var(--accent-bg-color) 10%);
}
.power-popup button.plan.current, .power-popup .custom.current > button {
  background: alpha(var(--accent-bg-color),.14);
  color: var(--accent-color); box-shadow: inset 0 0 0 1px alpha(var(--accent-bg-color),.42);
}
.power-popup button.plan:not(.current) .check {opacity: 0;}
.power-popup .slider-value {color: var(--accent-color); font-weight: 600;}
.power-popup .fans {
  background: alpha(var(--card-bg-color), .74);
  border-radius: 13px; padding: 12px 14px 5px 14px;
}
.power-popup scale {padding-top: 7px; padding-bottom: 9px;}
.power-popup scale trough, .power-popup scale highlight {min-height: 4px; border-radius: 2px;}
.power-popup scale highlight {background: var(--accent-bg-color);}
.power-popup scale slider {background-color: rgba(250,252,255,.96);}
.power-popup .duration button:checked {background: alpha(var(--card-bg-color), .74);}
.power-popup .duration button {min-width: 0; min-height: 28px; padding: 2px 7px;}
.power-popup .countdown {color: var(--accent-color);}
"""


def power_summary(client):
    sample = client.last or {}
    ac = sample.get("ac")
    source = (
        tr("已接通电源", "Plugged in")
        if ac
        else tr("电池供电", "On battery")
        if ac is False
        else "CorePilot"
    )
    battery = sample.get("battery")
    if battery is not None:
        source += f"  ·  Battery {battery:.0f}%" if is_english() else f"  ·  电量 {battery:.0f}%"
    return source


def _row_title(text):
    return label(text, "heading", xalign=0, hexpand=True)


class QuickPanel(Gtk.Window):
    def __init__(self, client):
        super().__init__(
            title=tr("CorePilot 电源管理", "CorePilot Power"),
            decorated=False,
            resizable=False,
            hide_on_close=True,
        )
        import gtk_anchor
        from gtk_scroll import WheelScroll

        self.client = client
        self.scroll = WheelScroll(self)
        self.set_icon_name("io.corepilot.CorePilot")
        self.add_css_class("power-popup")
        self.provider = Gtk.CssProvider()
        self.provider.load_from_string(THEME)
        Gtk.StyleContext.add_provider_for_display(
            self.get_display(), self.provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )
        gtk_anchor.prepare(self)
        self.set_default_size(408, -1)
        self.plan_signature = None
        self.dragging = self.submitted = False
        self.initial = {}
        self.setting_values = False
        self.fan_timer = None
        self.seconds = DURATIONS[0]
        self.last_blur = 0
        self.connect("notify::is-active", self._focus)
        self.connect("hide", self._hidden)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key)
        self.add_controller(keys)

        self.sheet = box(True, 14, 10, css_classes=["sheet"])
        self.overlay = Adw.ToastOverlay(child=self.sheet)
        self.set_child(self.overlay)
        body = box(True, 12, 16)
        self.sheet.append(body)
        head = box(gap=10)
        self.source = Gtk.Image(pixel_size=20, css_classes=["source"], valign=Gtk.Align.CENTER)
        head.append(self.source)
        title = box(True, 2, hexpand=True, valign=Gtk.Align.CENTER)
        title.append(label(tr("电源管理", "Power"), "title-3", xalign=0))
        self.summary = label("", "caption", "dim-label", xalign=0)
        title.append(self.summary)
        head.append(title)
        head.append(
            icon_button(
                "preferences-system-symbolic",
                tr("打开性能方案", "Manage profiles"),
                lambda: self._open("profiles"),
            )
        )
        head.append(
            icon_button("window-close-symbolic", tr("关闭", "Close"), lambda: self.set_visible(False))
        )
        body.append(head)

        self.home = box(True, 11)
        body.append(self.home)
        self._build_plans()
        self._build_fans()
        self._build_actions()

    def _build_plans(self):
        row = box()
        row.append(_row_title(tr("性能方案", "Profiles")))
        self.plan_state = label(
            "", "caption", "dim-label", ellipsize=Pango.EllipsizeMode.END, max_width_chars=26
        )
        row.append(self.plan_state)
        self.home.append(row)
        self.plans = Gtk.Grid(column_spacing=8, row_spacing=8, column_homogeneous=True)
        self.home.append(self.plans)
        self.plan_buttons = {}
        self.custom = Gtk.MenuButton(css_classes=["custom"])
        row = box(gap=10)
        row.append(Gtk.Image(icon_name="view-grid-symbolic", css_classes=["glyph", "custom-icon"]))
        row.append(_row_title(tr("自定义方案", "Custom profiles")))
        self.custom_name = label("", "dim-label", ellipsize=Pango.EllipsizeMode.END, max_width_chars=14)
        row.append(self.custom_name)
        row.append(Gtk.Image(icon_name="pan-down-symbolic"))
        self.custom.set_child(row)
        self.custom_list = box(True, 2)
        scroll = Gtk.ScrolledWindow(
            child=self.custom_list,
            hscrollbar_policy=Gtk.PolicyType.NEVER,
            width_request=310,
            propagate_natural_height=True,
            max_content_height=230,
        )
        self.custom.set_popover(popover(child=scroll))
        self.custom_buttons = {}
        self.home.append(self.custom)

    def _build_fans(self):
        row = box()
        row.append(_row_title(tr("临时调节风扇", "Temporary fan settings")))
        self.fan_state = label(tr("增量 0–255", "Boost 0–255"), "caption", "dim-label", "digit")
        row.append(self.fan_state)
        self.home.append(row)
        self.fan_card = box(True, 4, css_classes=["card", "fans"])
        self.home.append(self.fan_card)
        self.scales, self.readouts, self.amounts = {}, {}, {}
        for key, device in FANS.items():
            row = box()
            row.append(label(device, "heading"))
            self.readouts[key] = label("", "caption", "dim-label", "digit", xalign=0, hexpand=True)
            row.append(self.readouts[key])
            self.amounts[key] = label("", "digit", "slider-value")
            row.append(self.amounts[key])
            self.fan_card.append(row)
            scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 255, 1)
            scale.set_draw_value(False)
            scale.set_round_digits(0)
            scale.set_tooltip_text(
                (
                    f"{device} fan boost, 0 for automatic, up to 255"
                    if is_english()
                    else f"{device} 风扇增量，0 由固件自动控制，最大 255"
                )
            )
            scale.update_property(
                [Gtk.AccessibleProperty.LABEL], [device + tr(" 风扇增量", " fan boost")]
            )
            scale.connect("state-flags-changed", self._scale_state)
            scale.connect("value-changed", self._change)
            self.scales[key] = scale
            self.fan_card.append(scale)
        self.timer_row = box()
        self.timer_row.append(label(tr("持续时间", "Duration"), "dim-label", xalign=0, hexpand=True))
        self.duration = box(gap=2, css_classes=["segments", "duration"])
        self.timer_row.append(self.duration)
        self.duration_buttons = {}
        first = None
        for seconds in DURATIONS:
            b = Gtk.ToggleButton(
                label=(f"{seconds // 60} min" if is_english() else f"{seconds // 60} 分钟")
                if seconds
                else tr("不限时", "No limit")
            )
            self.duration_buttons[seconds] = b
            if first is None:
                first = b
                b.set_active(True)
            else:
                b.set_group(first)
            b.connect("toggled", self._duration, seconds)
            self.duration.append(b)
        self.home.append(self.timer_row)

    def _build_actions(self):
        self.hint = label("", "caption", "dim-label", wrap=True, xalign=0, max_width_chars=38)
        self.home.append(self.hint)
        row = box(gap=8, homogeneous=True)
        self.auto = action(tr("双风扇自动", "Auto fan control"), self._automatic)
        self.restore = action(tr("恢复原值", "Restore"), self._restore)
        row.append(self.auto)
        row.append(self.restore)
        self.home.append(row)

    def _restore(self):
        c = self.client
        if self.get_visible() and c.pending and (c.temporary_fans or c.recovery_only):
            c.finish(False)

    def _open(self, page):
        self.set_visible(False)
        self.client.open(page)

    def _key(self, _controller, key, *_):
        if key != Gdk.KEY_Escape:
            return False
        self.set_visible(False)
        return True

    def _focus(self, *_):
        # On X11 the popover can take focus while its menu is open.
        if self.get_visible() and not self.is_active() and not self.custom.get_popover().get_visible():
            self.last_blur = time.monotonic()
            self.set_visible(False)

    def _hidden(self, *_):
        self.dragging = self.submitted = False
        self.client.quick_editing = False
        self.initial = {}
        self.fan_timer = None
        self.custom.popdown()
        self.set_focus(None)

    def toggle(self, x=-1, y=-1):
        if self.get_visible():
            self.set_visible(False)
            return
        if time.monotonic() - self.last_blur < 0.18:
            return
        import gtk_anchor

        self.refresh()
        gtk_anchor.position(self, x, y)
        self.present()

    def shutdown(self):
        self.set_visible(False)
        Gtk.StyleContext.remove_provider_for_display(self.get_display(), self.provider)
        self.destroy()

    def toast(self, text):
        self.overlay.add_toast(Adw.Toast(title=GLib.markup_escape_text(str(text)), timeout=3))

    def _duration(self, button, seconds):
        if button.get_active():
            self.seconds = seconds
            self._change()

    def _choose(self, _button, name):
        c = self.client
        self.custom.popdown()
        if self.get_visible() and name in c.saved and not c.pending and not c.quick_block():
            c.profile(name)

    def _scale_state(self, scale, previous):
        active = Gtk.StateFlags.ACTIVE
        if scale.get_state_flags() & active:
            self.dragging = True
        elif previous & active and self.dragging:
            self.dragging = False
            if scale.is_sensitive():
                self._change()
            else:
                self.initial = {}
                self.refresh()

    def _automatic(self):
        self.setting_values = True
        for scale in self.scales.values():
            if scale.get_sensitive():
                scale.set_value(0)
        self.setting_values = False
        self._change()

    def _change(self, *_):
        if self.setting_values or not self.get_visible():
            return
        if not self.dragging and not self.submitted and not self.client.quick_block():
            patch = self._patch()
            if patch:
                self.submitted = True
                try:
                    self.client.adjust_fans(patch, self.seconds)
                except (KeyError, ValueError) as exc:
                    self.toast(exc)
        self.refresh()

    def _patch(self):
        changes = {
            k: round(s.get_value())
            for k, s in self.scales.items()
            if k in self.initial and round(s.get_value()) != self.initial[k]
        }
        if not changes and self.client.temporary_fans and self.seconds != self.client.fan_duration:
            return self.initial.copy()
        return changes

    def _profiles(self):
        c = self.client
        active = c.selected_profile
        defaults = [name for name in DEFAULTS if name in c.saved]
        custom = [name for name in c.saved if name not in DEFAULTS]
        selected = active if active in custom else None
        icons = [(n, plan_icon(n, c.saved[n])) for n in defaults + custom]
        signature = (icons, selected)
        if self.plan_signature != signature:
            self.plan_signature = signature
            self.plan_buttons.clear()
            self.custom_buttons.clear()
            while child := self.plans.get_first_child():
                self.plans.remove(child)
            while child := self.custom_list.get_first_child():
                self.custom_list.remove(child)
            colors = {"性能优先": "performance", "安静节能": "quiet", "电池续航": "battery"}
            for i, (name, icon) in enumerate(icons):
                title = profile_name(name, c.saved)
                b = Gtk.Button(hexpand=True, tooltip_text=title)
                b.connect("clicked", self._choose, name)
                if name not in DEFAULTS:
                    b.add_css_class("flat")
                    if name == selected:
                        b.add_css_class("selected")
                    b.set_child(menu_item(name, selected=name == selected, icon=icon))
                    self.custom_buttons[name] = b
                    self.custom_list.append(b)
                    continue
                b.add_css_class("plan")
                row = box(gap=9)
                row.append(
                    Gtk.Image(
                        icon_name=icon,
                        pixel_size=18,
                        css_classes=["glyph", colors.get(name, "balanced")],
                    )
                )
                row.append(_row_title(title.replace(" (built-in)", "\n(built-in)")))
                row.append(Gtk.Image(icon_name="object-select-symbolic", css_classes=["check"]))
                b.set_child(row)
                self.plan_buttons[name] = b
                self.plans.attach(b, i % 2, i // 2, 1, 1)
            self.plans.set_visible(bool(defaults))
            self.custom_name.set_label(
                selected or (tr("请选择", "Select") if custom else tr("暂无方案", "None saved"))
            )
            self.custom.set_tooltip_text(selected)
            (self.custom_name.remove_css_class if selected else self.custom_name.add_css_class)(
                "dim-label"
            )
            (self.custom.add_css_class if selected else self.custom.remove_css_class)("current")
        for name, b in self.plan_buttons.items():
            (b.add_css_class if name == active else b.remove_css_class)("current")
        self.plan_state.set_label(c.selection_title(active))

    def _fan_rows(self, blocked):
        c = self.client
        fan_values = {
            k: c.settings[k] for k in FANS if k in c.settings and k not in c.settings.get("locked", [])
        }
        timer = (c.temporary_fans, c.fan_duration if c.temporary_fans else 0)
        self.setting_values = True
        if (self.submitted and not c.working) or (self.dragging and blocked):
            self.dragging = self.submitted = False
            self.initial = {}
            self.fan_timer = None
        if self.fan_timer != timer:
            self.fan_timer = timer
            self.duration_buttons[timer[1]].set_active(True)
        if self.initial != fan_values:
            self.initial = fan_values
            if len(fan_values) == 1:
                device = FANS[next(iter(fan_values))]
                self.auto.set_label(tr("{} 风扇自动", "Auto {} fan").format(device))
            else:
                self.auto.set_label(tr("双风扇自动", "Auto fan control"))
            for key, scale in self.scales.items():
                scale.set_value(fan_values.get(key, 0))
        self.setting_values = False
        for key, device in FANS.items():
            role = device.lower()
            scale = self.scales[key]
            scale.set_sensitive(not blocked and key in self.initial)
            amount = round(scale.get_value())
            self.amounts[key].set_label(
                (tr("自动", "Auto") if amount == 0 else f"+{amount}")
                if key in self.initial
                else tr("不可调", "Unavailable")
            )
            rpm = next(
                (
                    f["rpm"]
                    for f in c.hardware.get("fans", [])
                    if role in f.get("name", "").lower() and f.get("rpm") is not None
                ),
                None,
            )
            if not c.hardware:
                rpm = c.settings.get(key + "_rpm")
            temp = (c.last or {}).get(role + "_temp")
            self.readouts[key].set_label(f"{fmt(temp)} °C    ·    {fmt(rpm)} RPM")

    def refresh(self):
        c = self.client
        self.summary.set_label(power_summary(c))
        self.source.set_from_icon_name(
            "ac-adapter-symbolic" if (c.last or {}).get("ac") else "battery-good-symbolic"
        )
        self._profiles()
        blocked = c.quick_block()
        self._fan_rows(blocked)
        c.quick_editing = self.dragging and bool(self._patch())
        self.plans.set_sensitive(not c.pending and not blocked)
        self.custom.set_sensitive(bool(self.custom_buttons) and not c.pending and not blocked)
        self.duration.set_sensitive(not blocked and bool(self.initial))
        can_restore = c.pending and (c.temporary_fans or c.recovery_only)
        self.restore.set_visible(can_restore)
        self.restore.set_sensitive(not c.working)
        self.auto.set_visible(not c.pending or (c.temporary_fans and not c.recovery_only))
        self.auto.set_sensitive(not blocked and any(s.get_value() for s in self.scales.values()))
        self.fan_state.set_label(
            tr("临时调节中", "Temporary") if c.temporary_fans else tr("增量 0–255", "Boost 0–255")
        )
        (self.hint.add_css_class if can_restore else self.hint.remove_css_class)("countdown")
        hint = c.status_text() if can_restore else blocked
        if not hint:
            if not self.initial:
                hint = tr("设备未提供可调节的风扇。", "No adjustable fans found.")
            elif self.seconds:
                hint = tr(
                    "松开滑块后立即生效，到期后恢复原值。",
                    "Release the slider to adjust the fan. The timer restores the previous settings.",
                )
            else:
                hint = tr(
                    "松开滑块即生效。可手动恢复，自动切换方案或退出时也会恢复。",
                    "Release to apply. Fans reset when you select Restore, switch profiles or quit.",
                )
        self.hint.set_label(hint)
