// SPDX-License-Identifier: GPL-3.0-only
//! Standalone GTK power controls for the tray on non-KDE desktops.

use crate::style::{hbox, make_label, padded_box, vbox};
use gtk4::{self as gtk, gdk, glib, pango, prelude::*};
use libadwaita as adw;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const WIDTH: i32 = 408;
const DURATIONS: [u64; 4] = [0, 300, 900, 1800];
const FANS: [(&str, &str, &str); 2] = [("cpu", "cpuText", "CPU"), ("gpu", "gpuText", "GPU")];
const PROFILES: [(&str, &str, &str); 4] = [
    (
        "性能优先",
        "power-profile-performance-symbolic",
        "performance",
    ),
    ("日常均衡", "power-profile-balanced-symbolic", "balanced"),
    ("安静节能", "power-profile-power-saver-symbolic", "quiet"),
    ("电池续航", "battery-good-symbolic", "battery"),
];

const THEME: &str = r#"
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
.power-popup .source { padding: 10px; border-radius: 13px; }
.power-popup .performance { color: color-mix(in srgb, #ed7200 78%, var(--window-fg-color)); }
.power-popup .quiet { color: color-mix(in srgb, #24a353 78%, var(--window-fg-color)); }
.power-popup .battery { color: color-mix(in srgb, #009baf 78%, var(--window-fg-color)); }
.power-popup .custom-icon { color: color-mix(in srgb, #9754de 78%, var(--window-fg-color)); }
.power-popup .digit { font-feature-settings: "tnum"; }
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
.power-popup button.plan:not(.current) .check { opacity: 0; }
.power-popup .slider-value { color: var(--accent-color); font-weight: 600; }
.power-popup .fans {
  background: alpha(var(--card-bg-color), .74);
  border-radius: 13px; padding: 12px 14px 5px 14px;
}
.power-popup scale { padding-top: 7px; padding-bottom: 9px; }
.power-popup scale trough, .power-popup scale highlight { min-height: 4px; border-radius: 2px; }
.power-popup scale highlight { background: var(--accent-bg-color); }
.power-popup scale slider { background-color: rgba(250,252,255,.96); }
.power-popup .duration button:checked { background: alpha(var(--card-bg-color), .74); }
.power-popup .duration button { min-width: 0; min-height: 28px; padding: 2px 7px; }
.power-popup .countdown { color: var(--accent-color); }
"#;

pub struct QuickPanel {
    panel: Rc<Panel>,
}

impl QuickPanel {
    /// Dispatches Plasma-compatible commands through the application's power session.
    pub fn new(win: &adw::ApplicationWindow, dispatch: impl Fn(&str, &str) + 'static) -> Self {
        let window = gtk::Window::builder()
            .decorated(false)
            .resizable(false)
            .hide_on_close(true)
            .default_width(WIDTH)
            .icon_name("io.corepilot.CorePilot")
            .css_classes(["power-popup"])
            .build();
        window.set_display(&gtk::prelude::WidgetExt::display(win));
        window.set_application(win.application().as_ref());
        let anchor = anchor::Anchor::prepare(&window);
        if matches!(anchor, anchor::Anchor::Compositor) {
            window.set_transient_for(Some(win));
            window.set_destroy_with_parent(true);
        }
        crate::scroll::install_panel(&window);

        let provider = gtk::CssProvider::new();
        provider.load_from_string(THEME);
        gtk::style_context_add_provider_for_display(
            &gtk::prelude::WidgetExt::display(&window),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let sheet = padded_box(14, 10);
        sheet.add_css_class("sheet");
        let overlay = adw::ToastOverlay::new();
        overlay.set_child(Some(&sheet));
        window.set_child(Some(&overlay));
        let body = padded_box(12, 16);
        sheet.append(&body);

        let header = hbox(10);
        let source = icon("battery-good-symbolic", 20, &["source"]);
        source.set_valign(gtk::Align::Center);
        header.append(&source);
        let title_box = vbox(2);
        title_box.set_hexpand(true);
        title_box.set_valign(gtk::Align::Center);
        let title = left_label("", &["title-3"]);
        let summary = left_label("", &["caption", "dim-label"]);
        title_box.append(&title);
        title_box.append(&summary);
        header.append(&title_box);
        let settings = header_button("preferences-system-symbolic");
        let close = header_button("window-close-symbolic");
        header.append(&settings);
        header.append(&close);
        body.append(&header);

        let home = vbox(11);
        body.append(&home);
        let profile_state = ellipsized("", &["caption", "dim-label"], 26);
        let profiles_title = section(&home, &profile_state);
        let plans = gtk::Grid::builder()
            .column_spacing(8)
            .row_spacing(8)
            .column_homogeneous(true)
            .build();
        home.append(&plans);

        let custom = gtk::MenuButton::builder().css_classes(["custom"]).build();
        let row = hbox(10);
        row.append(&icon("view-grid-symbolic", -1, &["glyph", "custom-icon"]));
        let custom_title = heading("");
        row.append(&custom_title);
        let custom_name = ellipsized("", &["dim-label"], 14);
        row.append(&custom_name);
        row.append(&icon("pan-down-symbolic", -1, &[]));
        custom.set_child(Some(&row));
        let custom_list = vbox(2);
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&custom_list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .width_request(310)
            .propagate_natural_height(true)
            .max_content_height(230)
            .build();
        let popover = gtk::Popover::builder()
            .has_arrow(false)
            .css_classes(["choice-menu"])
            .child(&list_scroll)
            .build();
        custom.set_popover(Some(&popover));
        home.append(&custom);

        let fan_state = make_label("", &["caption", "dim-label", "digit"]);
        let fans_title = section(&home, &fan_state);
        let fan_card = vbox(4);
        fan_card.set_css_classes(&["card", "fans"]);
        let fans = FANS.map(|(_, _, device)| FanRow::new(&fan_card, device));
        home.append(&fan_card);

        let timer_row = hbox(8);
        let duration_title = left_label("", &["dim-label"]);
        duration_title.set_hexpand(true);
        timer_row.append(&duration_title);
        let (duration, duration_buttons) = crate::style::segments(&[""; DURATIONS.len()]);
        duration.add_css_class("duration");
        timer_row.append(&duration);
        home.append(&timer_row);

        let hint = left_label("", &["caption", "dim-label"]);
        hint.set_wrap(true);
        hint.set_max_width_chars(38);
        home.append(&hint);
        let actions = hbox(8);
        actions.set_homogeneous(true);
        let auto = gtk::Button::builder().valign(gtk::Align::Center).build();
        let restore = gtk::Button::builder().valign(gtk::Align::Center).build();
        actions.append(&auto);
        actions.append(&restore);
        home.append(&actions);

        let panel = Rc::new(Panel {
            window,
            anchor,
            provider,
            overlay,
            dispatch: Box::new(dispatch),
            source,
            title,
            summary,
            settings,
            close,
            profiles_title,
            profile_state,
            plans,
            custom,
            custom_title,
            custom_name,
            custom_list,
            popover,
            fans_title,
            fan_state,
            fans,
            duration_title,
            duration,
            duration_buttons,
            hint,
            auto,
            restore,
            profiles: RefCell::default(),
            state: RefCell::new(Value::Null),
            initial: Cell::new([None; FANS.len()]),
            seconds: Cell::new(0),
            active_timer: Cell::new(None),
            dragging: Cell::new(None),
            submitted: Cell::new(false),
            setting: Cell::new(false),
            editing: Cell::new(false),
            last_blur: Cell::new(None),
        });
        Panel::connect(&panel);
        Self { panel }
    }

    pub fn toggle(&self, x: i32, y: i32, state: &Value) {
        let panel = &self.panel;
        if self.is_visible() {
            panel.dismiss("close");
        } else if !panel
            .last_blur
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(180))
        {
            panel.update(state);
            panel.anchor.present(&panel.window, x, y);
        }
    }

    /// Accepts the shared Plasma state. An optional `profileIcons` object can supply
    /// the GTK icon name for each profile.
    pub fn update(&self, state: &Value) {
        self.panel.update(state);
    }

    pub fn is_visible(&self) -> bool {
        self.panel.window.is_visible()
    }
}

type Dispatch = Box<dyn Fn(&str, &str)>;

struct Panel {
    window: gtk::Window,
    anchor: anchor::Anchor,
    provider: gtk::CssProvider,
    overlay: adw::ToastOverlay,
    dispatch: Dispatch,
    source: gtk::Image,
    title: gtk::Label,
    summary: gtk::Label,
    settings: gtk::Button,
    close: gtk::Button,
    profiles_title: gtk::Label,
    profile_state: gtk::Label,
    plans: gtk::Grid,
    custom: gtk::MenuButton,
    custom_title: gtk::Label,
    custom_name: gtk::Label,
    custom_list: gtk::Box,
    popover: gtk::Popover,
    fans_title: gtk::Label,
    fan_state: gtk::Label,
    fans: [FanRow; FANS.len()],
    duration_title: gtk::Label,
    duration: gtk::Box,
    duration_buttons: Vec<gtk::ToggleButton>,
    hint: gtk::Label,
    auto: gtk::Button,
    restore: gtk::Button,
    profiles: RefCell<ProfileButtons>,
    state: RefCell<Value>,
    initial: Cell<[Option<i64>; FANS.len()]>,
    seconds: Cell<u64>,
    active_timer: Cell<Option<(bool, u64)>>,
    dragging: Cell<Option<usize>>,
    submitted: Cell<bool>,
    setting: Cell<bool>,
    editing: Cell<bool>,
    last_blur: Cell<Option<Instant>>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if self.editing.get() {
            (self.dispatch)("edit", "0");
        }
        self.window.destroy();
        gtk::style_context_remove_provider_for_display(
            &gtk::prelude::WidgetExt::display(&self.window),
            &self.provider,
        );
    }
}

impl Panel {
    fn connect(panel: &Rc<Self>) {
        panel.close.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |_| panel.dismiss("close")
        ));
        panel.settings.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |_| panel.dismiss("settings")
        ));
        panel.auto.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |_| {
                if !panel.window.is_visible() || !panel.auto.is_sensitive() {
                    return;
                }
                panel.setting.set(true);
                for fan in &panel.fans {
                    if fan.scale.is_sensitive() {
                        fan.scale.set_value(0.0);
                    }
                }
                panel.setting.set(false);
                panel.change();
            }
        ));
        panel.restore.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |_| {
                if panel.window.is_visible()
                    && panel.restore.is_visible()
                    && panel.restore.is_sensitive()
                {
                    (panel.dispatch)("revert", "");
                }
            }
        ));
        panel.window.connect_close_request(glib::clone!(
            #[weak]
            panel,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                panel.dismiss("close");
                glib::Propagation::Stop
            }
        ));
        panel.window.connect_hide(glib::clone!(
            #[weak]
            panel,
            move |window| {
                panel.dragging.set(None);
                panel.submitted.set(false);
                panel.initial.set([None; FANS.len()]);
                panel.active_timer.set(None);
                panel.custom.popdown();
                gtk::prelude::GtkWindowExt::set_focus(window, None::<&gtk::Widget>);
                panel.set_editing(false);
            }
        ));
        panel.window.connect_is_active_notify(glib::clone!(
            #[weak]
            panel,
            move |window| {
                if window.is_visible() && !window.is_active() && !panel.popover.is_visible() {
                    panel.last_blur.set(Some(Instant::now()));
                    panel.dismiss("close");
                }
            }
        ));

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            panel,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    panel.dismiss("close");
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        panel.window.add_controller(keys);

        for (i, button) in panel.duration_buttons.iter().enumerate() {
            button.connect_toggled(glib::clone!(
                #[weak]
                panel,
                move |button| {
                    if button.is_active() && !panel.setting.get() {
                        panel.seconds.set(DURATIONS[i]);
                        panel.change();
                    }
                }
            ));
        }
        for (i, fan) in panel.fans.iter().enumerate() {
            fan.scale.connect_state_flags_changed(glib::clone!(
                #[weak]
                panel,
                move |scale, previous| {
                    let active = gtk::StateFlags::ACTIVE;
                    if panel.setting.get() || !panel.window.is_visible() {
                        return;
                    }
                    if scale.state_flags().contains(active) && scale.is_sensitive() {
                        panel.dragging.set(Some(i));
                    } else if previous.contains(active) && panel.dragging.get() == Some(i) {
                        // Finish after GTK has released the scale's internal gesture.
                        glib::idle_add_local_once(glib::clone!(
                            #[weak]
                            panel,
                            move || {
                                if panel.dragging.get() == Some(i)
                                    && !panel.fans[i].scale.state_flags().contains(active)
                                {
                                    panel.dragging.set(None);
                                    panel.change();
                                }
                            }
                        ));
                    }
                }
            ));
            fan.scale.connect_value_changed(glib::clone!(
                #[weak]
                panel,
                move |_| panel.change()
            ));
        }
    }

    fn dismiss(&self, op: &str) {
        if self.window.is_visible() {
            self.window.set_visible(false);
            (self.dispatch)(op, "");
        }
    }

    fn set_editing(&self, editing: bool) {
        if self.editing.replace(editing) != editing {
            (self.dispatch)("edit", if editing { "1" } else { "0" });
        }
    }

    fn change(&self) {
        if self.setting.get() || !self.window.is_visible() {
            return;
        }
        let state = self.state.borrow();
        let can_adjust = fan_block(&state, english(&state)).is_empty();
        let patch = self.fan_patch(&state);
        let dragging = self.dragging.get().is_some();
        let submit = can_adjust && !patch.is_empty() && !dragging && !self.submitted.get();
        if submit {
            self.submitted.set(true);
        }
        self.render_fans(&state);
        drop(state);
        self.set_editing(can_adjust && dragging && !patch.is_empty());
        if submit {
            (self.dispatch)("fans", &Value::Object(patch).to_string());
        }
    }

    fn fan_patch(&self, state: &Value) -> Map<String, Value> {
        let initial = self.initial.get();
        let mut patch = Map::new();
        for (i, (key, _, _)) in FANS.iter().enumerate() {
            let value = self.fans[i].value();
            if initial[i].is_some_and(|original| original != value) {
                patch.insert((*key).into(), value.into());
            }
        }
        let seconds = self.seconds.get();
        if patch.is_empty()
            && flag(state, "temporary")
            && seconds != timer(state).1
            && let Some((i, value)) = initial
                .iter()
                .enumerate()
                .find_map(|(i, value)| value.map(|v| (i, v)))
        {
            patch.insert(FANS[i].0.into(), value.into());
        }
        if !patch.is_empty() {
            patch.insert("seconds".into(), seconds.into());
        }
        patch
    }

    fn update(self: &Rc<Self>, state: &Value) {
        let en = english(state);
        let message = string(state, "message");
        if self.window.is_visible()
            && !message.is_empty()
            && message != string(&self.state.borrow(), "message")
        {
            let toast = adw::Toast::new(&glib::markup_escape_text(message));
            toast.set_timeout(3);
            self.overlay.add_toast(toast);
        }

        self.state.replace(state.clone());
        self.window
            .set_title(Some(tr(en, "CorePilot 电源管理", "CorePilot Power")));
        self.title.set_label(tr(en, "电源管理", "Power"));
        self.profiles_title
            .set_label(tr(en, "性能方案", "Profiles"));
        self.custom_title
            .set_label(tr(en, "自定义方案", "Custom profiles"));
        self.fans_title
            .set_label(tr(en, "临时调节风扇", "Temporary fan settings"));
        self.duration_title
            .set_label(tr(en, "持续时间", "Duration"));
        self.restore.set_label(tr(en, "恢复原值", "Restore"));
        self.settings
            .set_tooltip_text(Some(tr(en, "打开性能方案", "Manage profiles")));
        self.close.set_tooltip_text(Some(tr(en, "关闭", "Close")));
        let (summary, plugged_in) = power_summary(state, en);
        self.summary.set_label(&summary);
        self.source.set_icon_name(Some(if plugged_in {
            "ac-adapter-symbolic"
        } else {
            "battery-good-symbolic"
        }));
        self.update_profiles(state, en);

        let initial = FANS.map(|(key, _, _)| {
            state[key]
                .as_i64()
                .filter(|value| (0..=255).contains(value))
        });
        let active_timer = Some(timer(state));
        let blocked = !fan_block(state, en).is_empty();
        let completed = self.submitted.get() && !flag(state, "working");
        let cancelled = self.dragging.get().is_some() && (blocked || initial != self.initial.get());
        if completed || cancelled {
            self.submitted.set(false);
            self.dragging.set(None);
        }
        self.setting.set(true);
        if self.active_timer.replace(active_timer) != active_timer || completed || cancelled {
            let seconds = timer(state).1;
            self.seconds.set(seconds);
            self.duration_buttons[DURATIONS.iter().position(|&s| s == seconds).unwrap_or(0)]
                .set_active(true);
        }
        if self.initial.replace(initial) != initial || completed || cancelled {
            for (fan, value) in self.fans.iter().zip(initial) {
                fan.scale.set_value(value.unwrap_or(0) as f64);
            }
        }
        for (i, button) in self.duration_buttons.iter().enumerate() {
            if i == 0 {
                button.set_label(tr(en, "不限时", "No limit"));
            } else {
                let label = format!("{}{}", DURATIONS[i] / 60, tr(en, " 分钟", " min"));
                button.set_label(&label);
            }
        }
        for (i, fan) in self.fans.iter().enumerate() {
            let device = FANS[i].2;
            let label = format!("{device}{}", tr(en, " 风扇增量", " fan boost"));
            fan.scale
                .update_property(&[gtk::accessible::Property::Label(&label)]);
            let tooltip = format!(
                "{label}{}",
                tr(
                    en,
                    "，0 由固件自动控制，最大 255",
                    ", 0 for automatic, up to 255"
                )
            );
            fan.scale.set_tooltip_text(Some(&tooltip));
        }
        self.render_fans(state);
        self.setting.set(false);
        self.set_editing(
            !blocked && self.dragging.get().is_some() && !self.fan_patch(state).is_empty(),
        );
    }

    fn render_fans(&self, state: &Value) {
        let en = english(state);
        let pending = flag(state, "pending");
        let temporary = flag(state, "temporary");
        let recovery = flag(state, "recovery");
        let working = flag(state, "working");
        let blocked = fan_block(state, en);
        let initial = self.initial.get();
        let sensitive = blocked.is_empty() && !self.submitted.get();
        let can_restore = pending && (temporary || recovery);

        for (i, fan) in self.fans.iter().enumerate() {
            let (_, reading, _) = FANS[i];
            let reading = string(state, reading);
            if let Some((temp, rpm)) = reading.split_once('·') {
                fan.readout
                    .set_label(&format!("{}    ·    {}", temp.trim_end(), rpm.trim_start()));
            } else {
                fan.readout.set_label(if reading.is_empty() {
                    "— °C    ·    — RPM"
                } else {
                    reading
                });
            }
            fan.scale.set_sensitive(sensitive && initial[i].is_some());
            let value = fan.value();
            let amount = match initial[i] {
                None => tr(en, "不可调", "Unavailable").into(),
                Some(_) if value == 0 => tr(en, "自动", "Auto").into(),
                Some(_) => format!("+{value}"),
            };
            fan.amount.set_label(&amount);
        }
        let auto = match initial {
            [Some(_), None] => tr(en, "CPU 风扇自动", "Auto CPU fan"),
            [None, Some(_)] => tr(en, "GPU 风扇自动", "Auto GPU fan"),
            _ => tr(en, "双风扇自动", "Auto fan control"),
        };
        self.auto.set_label(auto);
        self.auto.set_visible(!pending || (temporary && !recovery));
        self.auto
            .set_sensitive(sensitive && self.fans.iter().any(|fan| fan.value() != 0));
        self.restore.set_visible(can_restore);
        self.restore
            .set_sensitive(!working && !self.submitted.get());
        self.duration
            .set_sensitive(sensitive && initial.iter().any(Option::is_some));
        self.plans.set_sensitive(sensitive && !pending);
        self.custom
            .set_sensitive(sensitive && !pending && self.custom_list.first_child().is_some());
        self.fan_state.set_label(if temporary {
            tr(en, "临时调节中", "Temporary")
        } else {
            tr(en, "增量 0–255", "Boost 0–255")
        });
        css_class(&self.hint, "countdown", can_restore);
        let hint = if can_restore {
            restore_status(state, en)
        } else if !blocked.is_empty() {
            blocked.into()
        } else if initial.iter().all(Option::is_none) {
            tr(en, "设备未提供可调节的风扇。", "No adjustable fans found.").into()
        } else if self.seconds.get() != 0 {
            tr(
                en,
                "松开滑块后立即生效，到期后恢复原值。",
                "Release the slider to adjust the fan. The timer restores the previous settings.",
            )
            .into()
        } else {
            tr(
                en,
                "松开滑块即生效。可手动恢复，自动切换方案或退出时也会恢复。",
                "Release to apply. Fans reset when you select Restore, switch profiles or quit.",
            )
            .into()
        };
        self.hint.set_label(&hint);
    }

    fn update_profiles(self: &Rc<Self>, state: &Value, en: bool) {
        let selected = string(state, "selected");
        let mut profiles = self.profiles.borrow_mut();
        let plans: Vec<_> = PROFILES
            .iter()
            .filter_map(|&(name, icon, tint)| {
                contains_name(&state["profiles"], name).then(|| Plan {
                    name: name.into(),
                    title: state["profileLabels"][name].as_str().unwrap_or(name).into(),
                    icon: state["profileIcons"][name].as_str().unwrap_or(icon).into(),
                    tint: Some(tint),
                })
            })
            .collect();
        let custom: Vec<_> = state["customProfiles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|name| Plan {
                name: name.into(),
                title: name.into(),
                icon: state["profileIcons"][name]
                    .as_str()
                    .unwrap_or("preferences-system-symbolic")
                    .into(),
                tint: None,
            })
            .collect();

        if profiles.plans != plans || profiles.custom != custom {
            while let Some(child) = self.plans.first_child() {
                self.plans.remove(&child);
            }
            while let Some(child) = self.custom_list.first_child() {
                self.custom_list.remove(&child);
            }
            profiles.buttons.clear();
            for (i, plan) in plans.iter().enumerate() {
                let row = hbox(9);
                row.append(&icon(
                    &plan.icon,
                    18,
                    &["glyph", plan.tint.unwrap_or("balanced")],
                ));
                row.append(&heading(&plan.title.replace(" (built-in)", "\n(built-in)")));
                let check = icon("object-select-symbolic", -1, &["check"]);
                row.append(&check);
                let button = self.profile_button(plan, &row, "plan");
                self.plans
                    .attach(&button, (i % 2) as i32, (i / 2) as i32, 1, 1);
                profiles.buttons.push((button, check));
            }
            for plan in &custom {
                let row = hbox(10);
                row.append(&icon(&plan.icon, 16, &[]));
                let title = ellipsized(&plan.title, &[], 20);
                title.set_hexpand(true);
                row.append(&title);
                let check = icon("object-select-symbolic", 16, &[]);
                row.append(&check);
                let button = self.profile_button(plan, &row, "flat");
                self.custom_list.append(&button);
                profiles.buttons.push((button, check));
            }
            profiles.plans = plans;
            profiles.custom = custom;
        }
        for (plan, (button, check)) in profiles
            .plans
            .iter()
            .chain(&profiles.custom)
            .zip(&profiles.buttons)
        {
            let current = plan.name == selected;
            if plan.tint.is_some() {
                css_class(button, "current", current);
            } else {
                css_class(button, "selected", current);
                check.set_opacity(if current { 1.0 } else { 0.0 });
            }
        }
        let selected_custom = profiles.custom.iter().any(|plan| plan.name == selected);
        let has_custom = !profiles.custom.is_empty();
        self.plans.set_visible(!profiles.plans.is_empty());
        self.profile_state.set_label(string(state, "title"));
        self.custom_name.set_label(if selected_custom {
            selected
        } else if has_custom {
            tr(en, "请选择", "Select")
        } else {
            tr(en, "暂无方案", "None saved")
        });
        self.custom
            .set_tooltip_text(selected_custom.then_some(selected));
        css_class(&self.custom_name, "dim-label", !selected_custom);
        css_class(&self.custom, "current", selected_custom);
        drop(profiles);
    }

    fn profile_button(self: &Rc<Self>, plan: &Plan, row: &gtk::Box, class: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .hexpand(true)
            .tooltip_text(&plan.title)
            .css_classes([class])
            .child(row)
            .build();
        let panel = self;
        let name = plan.name.clone();
        button.connect_clicked(glib::clone!(
            #[weak]
            panel,
            move |button| {
                if panel.window.is_visible() && button.is_sensitive() && !panel.submitted.get() {
                    panel.custom.popdown();
                    (panel.dispatch)("profile", &name);
                }
            }
        ));
        button
    }
}

#[derive(Default)]
struct ProfileButtons {
    plans: Vec<Plan>,
    custom: Vec<Plan>,
    buttons: Vec<(gtk::Button, gtk::Image)>,
}

#[derive(PartialEq)]
struct Plan {
    name: String,
    title: String,
    icon: String,
    tint: Option<&'static str>,
}

struct FanRow {
    scale: gtk::Scale,
    readout: gtk::Label,
    amount: gtk::Label,
}

impl FanRow {
    fn new(card: &gtk::Box, device: &str) -> Self {
        let row = hbox(8);
        row.append(&make_label(device, &["heading"]));
        let readout = left_label("", &["caption", "dim-label", "digit"]);
        readout.set_hexpand(true);
        row.append(&readout);
        let amount = make_label("", &["digit", "slider-value"]);
        row.append(&amount);
        card.append(&row);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 255.0, 1.0);
        scale.set_draw_value(false);
        scale.set_round_digits(0);
        card.append(&scale);
        Self {
            scale,
            readout,
            amount,
        }
    }

    fn value(&self) -> i64 {
        self.scale.value().round() as i64
    }
}

fn icon(name: &str, size: i32, classes: &[&str]) -> gtk::Image {
    let image = gtk::Image::from_icon_name(name);
    image.set_pixel_size(size);
    image.set_css_classes(classes);
    image
}

fn header_button(name: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(name)
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .build()
}

fn left_label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = make_label(text, classes);
    label.set_xalign(0.0);
    label
}

fn heading(text: &str) -> gtk::Label {
    let label = left_label(text, &["heading"]);
    label.set_hexpand(true);
    label
}

fn section(parent: &gtk::Box, caption: &gtk::Label) -> gtk::Label {
    let row = hbox(8);
    let title = heading("");
    row.append(&title);
    row.append(caption);
    parent.append(&row);
    title
}

fn ellipsized(text: &str, classes: &[&str], width: i32) -> gtk::Label {
    let label = left_label(text, classes);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label.set_max_width_chars(width);
    label
}

fn css_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

fn tr<'a>(english: bool, zh: &'a str, en: &'a str) -> &'a str {
    if english { en } else { zh }
}

fn english(state: &Value) -> bool {
    state["language"]
        .as_str()
        .map_or_else(corepilot_client::i18n::is_english, |lang| lang == "en")
}

fn string<'a>(state: &'a Value, key: &str) -> &'a str {
    state[key].as_str().unwrap_or_default()
}

fn flag(state: &Value, key: &str) -> bool {
    state[key].as_bool().unwrap_or_default()
}

fn contains_name(names: &Value, name: &str) -> bool {
    names
        .as_array()
        .is_some_and(|names| names.iter().any(|value| value.as_str() == Some(name)))
}

fn power_summary(state: &Value, en: bool) -> (String, bool) {
    let summary = string(state, "summary");
    let ac = state["ac"].as_bool().or_else(|| {
        if summary.starts_with("Plugged in") || summary.starts_with("已接通电源") {
            Some(true)
        } else if summary.starts_with("On battery") || summary.starts_with("电池供电") {
            Some(false)
        } else {
            None
        }
    });
    if !summary.is_empty() {
        return (summary.into(), ac == Some(true));
    }
    let mut summary = match ac {
        Some(true) => tr(en, "已接通电源", "Plugged in"),
        Some(false) => tr(en, "电池供电", "On battery"),
        None => "CorePilot",
    }
    .to_owned();
    if let Some(battery) = state["battery"].as_f64() {
        summary.push_str(&format!("  ·  {} {battery:.0}%", tr(en, "电量", "Battery")));
    }
    (summary, ac == Some(true))
}

fn timer(state: &Value) -> (bool, u64) {
    let temporary = flag(state, "temporary");
    let seconds = if temporary && !flag(state, "unlimited") {
        state["fanDuration"]
            .as_u64()
            .filter(|s| DURATIONS.contains(s))
            .unwrap_or(0)
    } else {
        0
    };
    (temporary, seconds)
}

fn fan_block(state: &Value, en: bool) -> &str {
    let blocked = string(state, "blocked");
    if !blocked.is_empty() {
        blocked
    } else if flag(state, "working") {
        tr(en, "正在核对设置…", "Checking settings…")
    } else if flag(state, "recovery") || (flag(state, "pending") && !flag(state, "temporary")) {
        tr(
            en,
            "请先处理当前设置。",
            "Finish reviewing your current settings first.",
        )
    } else {
        ""
    }
}

fn restore_status(state: &Value, en: bool) -> String {
    if flag(state, "recovery") {
        tr(
            en,
            "待恢复的参数仍有部分未写入，请重试恢复。",
            "Some settings still need to be restored. Try again.",
        )
        .into()
    } else if timer(state).1 == 0 {
        tr(
            en,
            "风扇调节不限时，切换方案或退出时恢复",
            "Fan settings stay active until you restore them, switch profiles or quit",
        )
        .into()
    } else {
        let seconds = state["seconds"].as_u64().unwrap_or(0);
        let remaining = format!("{}:{:02}", seconds / 60, seconds % 60);
        if en {
            format!("Fan settings revert in {remaining}")
        } else {
            format!("风扇临时调节中，{remaining} 后恢复")
        }
    }
}

mod anchor {
    use gtk4::{self as gtk, gdk, glib, prelude::*};
    use libloading::Library;
    use std::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_void};
    use std::ptr;

    const GAP: i32 = 8;
    const CLEARANCE: i32 = 24;
    const XA_CARDINAL: c_ulong = 6;
    const XA_WINDOW: c_ulong = 33;

    pub(super) enum Anchor {
        X11(X11),
        Layer(LayerShell),
        Compositor,
    }

    impl Anchor {
        pub(super) fn prepare(window: &gtk::Window) -> Self {
            let display = gtk::prelude::WidgetExt::display(window);
            match display.type_().name() {
                "GdkX11Display" => X11::load().map_or(Self::Compositor, Self::X11),
                "GdkWaylandDisplay" => {
                    LayerShell::prepare(window).map_or(Self::Compositor, Self::Layer)
                }
                _ => Self::Compositor,
            }
        }

        pub(super) fn present(&self, window: &gtk::Window, x: i32, y: i32) {
            let display = gtk::prelude::WidgetExt::display(window);
            let monitor = if matches!((x, y), (0, 0) | (-1, -1)) {
                None
            } else {
                display
                    .monitors()
                    .iter::<gdk::Monitor>()
                    .filter_map(Result::ok)
                    .find(|monitor| monitor.is_valid() && monitor.geometry().contains_point(x, y))
            };
            let point = monitor.as_ref().map(|_| (x, y));
            let (_, natural) = window.preferred_size();
            let (width, height) = window.default_size();
            let size = (
                width.max(natural.width()).max(1),
                height.max(natural.height()).max(1),
            );

            match self {
                Self::X11(x11) => x11.present(window, &display, monitor, point, size),
                Self::Layer(layer) => {
                    layer.position(window, monitor.as_ref(), point, size);
                    window.present();
                }
                Self::Compositor => window.present(),
            }
        }
    }

    fn origin(
        bounds: &gdk::Rectangle,
        area: &gdk::Rectangle,
        point: Option<(i32, i32)>,
        (width, height): (i32, i32),
    ) -> (i32, i32) {
        let right = area.x() + area.width();
        let bottom = area.y() + area.height();
        let (mut left, mut top) = (right - width - GAP, bottom - height - GAP);
        if let Some((x, y)) = point {
            let edges = [
                bounds.y() + bounds.height() - 1 - y,
                y - bounds.y(),
                bounds.x() + bounds.width() - 1 - x,
                x - bounds.x(),
            ];
            left = x - width / 2;
            top = y - height / 2;
            match edges
                .iter()
                .enumerate()
                .min_by_key(|(_, distance)| *distance)
                .map(|(i, _)| i)
            {
                Some(0) => top = top.min(y - CLEARANCE - height),
                Some(1) => top = top.max(y + CLEARANCE),
                Some(2) => left = left.min(x - CLEARANCE - width),
                _ => left = left.max(x + CLEARANCE),
            }
        }
        (
            fit(left, width, area.x(), right),
            fit(top, height, area.y(), bottom),
        )
    }

    fn fit(start: i32, size: i32, low: i32, high: i32) -> i32 {
        let gap = GAP.min(((high - low - size) / 2).max(0));
        start.min(high - gap - size).max(low + gap)
    }

    #[repr(C)]
    #[derive(Default)]
    struct SizeHints {
        flags: c_long,
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        min_width: c_int,
        min_height: c_int,
        max_width: c_int,
        max_height: c_int,
        width_inc: c_int,
        height_inc: c_int,
        min_aspect: [c_int; 2],
        max_aspect: [c_int; 2],
        base_width: c_int,
        base_height: c_int,
        win_gravity: c_int,
    }

    type DisplayPtr = *mut gdk::ffi::GdkDisplay;
    type WindowPtr = *mut gtk::ffi::GtkWindow;
    type MonitorPtr = *mut gdk::ffi::GdkMonitor;
    type XDisplay = *mut c_void;
    type GetProperty = unsafe extern "C" fn(
        XDisplay,
        c_ulong,
        c_ulong,
        c_long,
        c_long,
        c_int,
        c_ulong,
        *mut c_ulong,
        *mut c_int,
        *mut c_ulong,
        *mut c_ulong,
        *mut *mut c_ulong,
    ) -> c_int;

    pub(super) struct X11 {
        _gtk: Library,
        _xlib: Library,
        display: unsafe extern "C" fn(DisplayPtr) -> XDisplay,
        xid: unsafe extern "C" fn(*mut gdk::ffi::GdkSurface) -> c_ulong,
        primary: unsafe extern "C" fn(DisplayPtr) -> MonitorPtr,
        workarea: unsafe extern "C" fn(MonitorPtr, *mut gdk::ffi::GdkRectangle),
        trap_push: unsafe extern "C" fn(DisplayPtr),
        trap_pop: unsafe extern "C" fn(DisplayPtr),
        root_window: unsafe extern "C" fn(XDisplay) -> c_ulong,
        screen_of: unsafe extern "C" fn(XDisplay) -> *mut c_void,
        screen_width: unsafe extern "C" fn(*mut c_void) -> c_int,
        screen_height: unsafe extern "C" fn(*mut c_void) -> c_int,
        atom: unsafe extern "C" fn(XDisplay, *const c_char, c_int) -> c_ulong,
        get_property: GetProperty,
        free: unsafe extern "C" fn(*mut c_void) -> c_int,
        get_hints: unsafe extern "C" fn(XDisplay, c_ulong, *mut SizeHints, *mut c_long) -> c_int,
        set_hints: unsafe extern "C" fn(XDisplay, c_ulong, *mut SizeHints),
        move_window: unsafe extern "C" fn(XDisplay, c_ulong, c_int, c_int) -> c_int,
    }

    impl X11 {
        fn load() -> Option<Self> {
            // GTK provides these functions only for its X11 backend.
            unsafe {
                let gtk = Library::new("libgtk-4.so.1").ok()?;
                let xlib = Library::new("libX11.so.6").ok()?;
                Some(Self {
                    display: *gtk.get(b"gdk_x11_display_get_xdisplay\0").ok()?,
                    xid: *gtk.get(b"gdk_x11_surface_get_xid\0").ok()?,
                    primary: *gtk.get(b"gdk_x11_display_get_primary_monitor\0").ok()?,
                    workarea: *gtk.get(b"gdk_x11_monitor_get_workarea\0").ok()?,
                    trap_push: *gtk.get(b"gdk_x11_display_error_trap_push\0").ok()?,
                    trap_pop: *gtk.get(b"gdk_x11_display_error_trap_pop_ignored\0").ok()?,
                    root_window: *xlib.get(b"XDefaultRootWindow\0").ok()?,
                    screen_of: *xlib.get(b"XDefaultScreenOfDisplay\0").ok()?,
                    screen_width: *xlib.get(b"XWidthOfScreen\0").ok()?,
                    screen_height: *xlib.get(b"XHeightOfScreen\0").ok()?,
                    atom: *xlib.get(b"XInternAtom\0").ok()?,
                    get_property: *xlib.get(b"XGetWindowProperty\0").ok()?,
                    free: *xlib.get(b"XFree\0").ok()?,
                    get_hints: *xlib.get(b"XGetWMNormalHints\0").ok()?,
                    set_hints: *xlib.get(b"XSetWMNormalHints\0").ok()?,
                    move_window: *xlib.get(b"XMoveWindow\0").ok()?,
                    _gtk: gtk,
                    _xlib: xlib,
                })
            }
        }

        fn present(
            &self,
            window: &gtk::Window,
            display: &gdk::Display,
            monitor: Option<gdk::Monitor>,
            point: Option<(i32, i32)>,
            size: (i32, i32),
        ) {
            let monitor = monitor
                .or_else(|| unsafe {
                    // The primary monitor is owned by the display and may be absent.
                    glib::translate::from_glib_none((self.primary)(display.as_ptr()))
                })
                .or_else(|| display.monitors().item(0).and_downcast::<gdk::Monitor>());
            gtk::prelude::WidgetExt::realize(window);
            let (Some(monitor), Some(surface)) = (monitor, window.surface()) else {
                window.present();
                return;
            };
            let bounds = monitor.geometry();
            let mut workarea = bounds;
            // GTK, the surface, and the monitor share the same X11 connection.
            unsafe {
                (self.workarea)(monitor.as_ptr(), workarea.to_glib_none_mut().0);
                let area = bounds.intersect(&workarea).unwrap_or(bounds);
                let scale = monitor.scale_factor();
                let connection = (self.display)(display.as_ptr());
                let xid = (self.xid)(surface.as_ptr());
                (self.trap_push)(display.as_ptr());
                let area = self.reserve_panels(connection, &bounds, area, scale);
                let (left, top) = origin(&bounds, &area, point, size);
                let (left, top) = (left * scale, top * scale);
                let mut hints = SizeHints::default();
                let mut supplied = 0;
                (self.get_hints)(connection, xid, &mut hints, &mut supplied);
                hints.flags |= 1; // USPosition
                (hints.x, hints.y) = (left, top);
                (self.set_hints)(connection, xid, &mut hints);
                (self.move_window)(connection, xid, left, top);
                window.present();
                (self.move_window)(connection, xid, left, top);
                (self.trap_pop)(display.as_ptr());
                display.flush();
            }
        }

        fn property(
            &self,
            connection: XDisplay,
            window: c_ulong,
            name: &CStr,
            kind: c_ulong,
            limit: c_long,
        ) -> Vec<c_ulong> {
            // Xlib stores each format-32 item in an unsigned long.
            unsafe {
                let atom = (self.atom)(connection, name.as_ptr(), 1);
                if atom == 0 {
                    return Vec::new();
                }
                let (mut actual, mut format, mut count, mut remaining) = (0, 0, 0, 0);
                let mut data = ptr::null_mut();
                let status = (self.get_property)(
                    connection,
                    window,
                    atom,
                    0,
                    limit,
                    0,
                    kind,
                    &mut actual,
                    &mut format,
                    &mut count,
                    &mut remaining,
                    &mut data,
                );
                if data.is_null() {
                    return Vec::new();
                }
                let values = if status == 0 && actual == kind && format == 32 {
                    std::slice::from_raw_parts(data, count as usize)
                        .iter()
                        .map(|value| value & 0xffff_ffff)
                        .collect()
                } else {
                    Vec::new()
                };
                (self.free)(data.cast());
                values
            }
        }

        fn reserve_panels(
            &self,
            connection: XDisplay,
            bounds: &gdk::Rectangle,
            area: gdk::Rectangle,
            scale: i32,
        ) -> gdk::Rectangle {
            // EWMH work areas can be desktop-wide. Partial struts identify the
            // panels that intersect this monitor, including on secondary outputs.
            let (root, width, height) = unsafe {
                let screen = (self.screen_of)(connection);
                (
                    (self.root_window)(connection),
                    (self.screen_width)(screen),
                    (self.screen_height)(screen),
                )
            };
            let desktop = self.property(connection, root, c"_NET_CURRENT_DESKTOP", XA_CARDINAL, 1);
            let clients = self.property(connection, root, c"_NET_CLIENT_LIST", XA_WINDOW, 4096);
            let mut edges = [
                area.x(),
                area.x() + area.width(),
                area.y(),
                area.y() + area.height(),
            ];
            for client in clients {
                let strut = self.property(
                    connection,
                    client,
                    c"_NET_WM_STRUT_PARTIAL",
                    XA_CARDINAL,
                    12,
                );
                let Ok(strut) = <[c_ulong; 12]>::try_from(strut) else {
                    continue;
                };
                let owner = self.property(connection, client, c"_NET_WM_DESKTOP", XA_CARDINAL, 1);
                if !desktop.is_empty()
                    && !owner.is_empty()
                    && owner != desktop
                    && owner != [0xffff_ffff]
                {
                    continue;
                }
                let spans = [
                    (bounds.y(), bounds.y() + bounds.height()),
                    (bounds.y(), bounds.y() + bounds.height()),
                    (bounds.x(), bounds.x() + bounds.width()),
                    (bounds.x(), bounds.x() + bounds.width()),
                ];
                for (edge, (low, high)) in spans.into_iter().enumerate() {
                    let Ok(size) = i32::try_from(strut[edge]) else {
                        continue;
                    };
                    let start = strut[4 + edge * 2] as i64;
                    let end = strut[5 + edge * 2] as i64;
                    if size == 0
                        || end < i64::from(low) * i64::from(scale)
                        || start >= i64::from(high) * i64::from(scale)
                    {
                        continue;
                    }
                    let inward = (size as u32).div_ceil(scale as u32) as i32;
                    edges[edge] = match edge {
                        0 => edges[edge].max(inward),
                        1 => edges[edge].min((width - size).div_euclid(scale)),
                        2 => edges[edge].max(inward),
                        _ => edges[edge].min((height - size).div_euclid(scale)),
                    };
                }
            }
            let [left, right, top, bottom] = edges;
            if left < right && top < bottom {
                gdk::Rectangle::new(left, top, right - left, bottom - top)
            } else {
                *bounds
            }
        }
    }

    use glib::translate::ToGlibPtrMut;

    pub(super) struct LayerShell {
        _library: libloading::os::unix::Library,
        set_monitor: unsafe extern "C" fn(WindowPtr, MonitorPtr),
        set_margin: unsafe extern "C" fn(WindowPtr, c_int, c_int),
        set_anchor: unsafe extern "C" fn(WindowPtr, c_int, glib::ffi::gboolean),
    }

    impl LayerShell {
        fn prepare(window: &gtk::Window) -> Option<Self> {
            use libloading::os::unix::{Library, RTLD_NOW};
            // The shim must already intercept Wayland calls when GTK is loaded.
            unsafe {
                type Symbol = unsafe extern "C" fn();
                let library = Library::open(
                    Some("libgtk4-layer-shell.so.0"),
                    libc::RTLD_NOLOAD | RTLD_NOW,
                )
                .ok()?;
                let marshal = b"wl_proxy_marshal_array_flags\0";
                if *library.get::<Symbol>(marshal).ok()? as usize
                    != *Library::this().get::<Symbol>(marshal).ok()? as usize
                {
                    return None;
                }
                let supported = library
                    .get::<unsafe extern "C" fn() -> glib::ffi::gboolean>(
                        b"gtk_layer_is_supported\0",
                    )
                    .ok()?;
                let version = library
                    .get::<unsafe extern "C" fn() -> u32>(b"gtk_layer_get_protocol_version\0")
                    .ok()?;
                if supported() == 0 || version() < 4 {
                    return None;
                }
                let init = library
                    .get::<unsafe extern "C" fn(WindowPtr)>(b"gtk_layer_init_for_window\0")
                    .ok()?;
                let is_layer = library
                    .get::<unsafe extern "C" fn(WindowPtr) -> glib::ffi::gboolean>(
                        b"gtk_layer_is_layer_window\0",
                    )
                    .ok()?;
                let set_namespace = library
                    .get::<unsafe extern "C" fn(WindowPtr, *const std::ffi::c_char)>(
                        b"gtk_layer_set_namespace\0",
                    )
                    .ok()?;
                let set_layer = library
                    .get::<unsafe extern "C" fn(WindowPtr, c_int)>(b"gtk_layer_set_layer\0")
                    .ok()?;
                let set_exclusive = library
                    .get::<unsafe extern "C" fn(WindowPtr, c_int)>(
                        b"gtk_layer_set_exclusive_zone\0",
                    )
                    .ok()?;
                let set_keyboard = library
                    .get::<unsafe extern "C" fn(WindowPtr, c_int)>(b"gtk_layer_set_keyboard_mode\0")
                    .ok()?;
                let set_monitor = *library.get(b"gtk_layer_set_monitor\0").ok()?;
                let set_margin = *library.get(b"gtk_layer_set_margin\0").ok()?;
                let set_anchor = *library.get(b"gtk_layer_set_anchor\0").ok()?;
                init(window.as_ptr());
                if is_layer(window.as_ptr()) == 0 {
                    return None;
                }
                set_namespace(window.as_ptr(), c"corepilot-power-tray".as_ptr());
                set_layer(window.as_ptr(), 2); // GTK_LAYER_SHELL_LAYER_TOP
                set_exclusive(window.as_ptr(), 0);
                set_keyboard(window.as_ptr(), 2); // GTK_LAYER_SHELL_KEYBOARD_MODE_ON_DEMAND
                Some(Self {
                    _library: library,
                    set_monitor,
                    set_margin,
                    set_anchor,
                })
            }
        }

        fn position(
            &self,
            window: &gtk::Window,
            monitor: Option<&gdk::Monitor>,
            point: Option<(i32, i32)>,
            size: (i32, i32),
        ) {
            // The array follows GtkLayerShellEdge order: left, right, top, bottom.
            let mut margins = [None, Some(GAP), None, Some(GAP)];
            if let (Some(monitor), Some((x, y))) = (monitor, point) {
                let bounds = monitor.geometry();
                let (left, top) = origin(&bounds, &bounds, point, size);
                let (right, bottom) = (bounds.x() + bounds.width(), bounds.y() + bounds.height());
                margins = [None; 4];
                if x - bounds.x() <= right - 1 - x {
                    margins[0] = Some(left - bounds.x());
                } else {
                    margins[1] = Some((right - left - size.0).max(GAP));
                }
                if y - bounds.y() <= bottom - 1 - y {
                    margins[2] = Some(top - bounds.y());
                } else {
                    margins[3] = Some((bottom - top - size.1).max(GAP));
                }
            }
            // The layer role was assigned while the window was unrealized.
            unsafe {
                (self.set_monitor)(
                    window.as_ptr(),
                    monitor.map_or(ptr::null_mut(), |monitor| monitor.as_ptr()),
                );
                for (edge, margin) in margins.into_iter().enumerate() {
                    (self.set_margin)(window.as_ptr(), edge as c_int, margin.unwrap_or(0));
                    (self.set_anchor)(window.as_ptr(), edge as c_int, margin.is_some().into());
                }
            }
        }
    }
}
