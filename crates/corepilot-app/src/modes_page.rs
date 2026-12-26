// SPDX-License-Identifier: GPL-3.0-only
//! Performance profile library and automatic switching rules.

mod editors;
mod persistence;

pub use persistence::{compile_switching_policy, normalize_sleep_profiles};

use crate::style::{choice_factory, menu_item, scrolled_page, vbox};
use corepilot_automation::{MAX_RULES, check_rule};
use corepilot_client::config::default_profiles;
use corepilot_client::i18n::{is_english, profile_name, tr};
use corepilot_protocol::snapshot;
use gtk4::{self as gtk, prelude::*};
use libadwaita::{self as adw, prelude::*};
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const SLEEP_INHIBIT_PROFILES: &str = "sleep_inhibit_profiles";

const TARGETS: [&str; 4] = ["ac", "dc", "fallback", "alarm"];
const ALERTS: [(&str, i32, i32, i32, &str); 3] = [
    ("temp", 50, 100, 90, "°C"),
    ("gpu", 50, 100, 85, "°C"),
    ("battery", 1, 95, 15, "%"),
];

type Callback = Box<dyn Fn()>;
type TextCallback = Box<dyn Fn(&str)>;

#[derive(Clone)]
pub struct ModesPages {
    pub profiles_root: gtk::ScrolledWindow,
    pub rules_root: gtk::ScrolledWindow,
    inner: Rc<Modes>,
}

struct Modes {
    config: Rc<RefCell<Map<String, Value>>>,
    settings: RefCell<Map<String, Value>>,
    fresh_profiles: Cell<bool>,
    profiles_root: gtk::ScrolledWindow,
    rules_root: gtk::ScrolledWindow,
    library: adw::PreferencesGroup,
    conditions: adw::PreferencesGroup,
    new_profile: gtk::Button,
    capture: adw::ActionRow,
    export: adw::ActionRow,
    add_rule: gtk::Button,
    profile_rows: RefCell<HashMap<String, ProfileRow>>,
    empty_profile: RefCell<Option<adw::ActionRow>>,
    rule_rows: RefCell<Vec<adw::ActionRow>>,
    shown_profiles: RefCell<Option<Map<String, Value>>>,
    shown_rules: RefCell<Option<Vec<Value>>>,
    target_names: RefCell<Vec<String>>,
    targets: [adw::ComboRow; 4],
    switches: [adw::SwitchRow; 3],
    alerts: [(gtk::Switch, gtk::SpinButton); 3],
    alerted: RefCell<HashSet<&'static str>>,
    status: adw::ActionRow,
    selection: RefCell<(String, bool)>,
    monitor_override: Cell<Option<bool>>,
    updating: Cell<bool>,
    on_apply: TextCallback,
    on_change: Callback,
    notify: TextCallback,
}

struct ProfileRow {
    row: adw::ExpanderRow,
    apply: gtk::Button,
    sleep_inhibit: adw::SwitchRow,
}

impl ModesPages {
    pub fn new(
        config: Rc<RefCell<Map<String, Value>>>,
        on_apply_profile: impl Fn(&str) + 'static,
        on_changed: impl Fn() + 'static,
        on_notify: impl Fn(&str) + 'static,
        on_capture: impl Fn() + 'static,
    ) -> Self {
        let (profiles_root, profiles) = scrolled_page();
        let (rules_root, rules) = scrolled_page();

        let new_profile = suggested(tr("新建方案", "New profile"));
        let library = group(
            &profiles,
            tr("已保存的方案", "Saved profiles"),
            tr(
                "展开方案可查看全部参数。应用前可以检查即将更改的设置。",
                "Expand a profile to see its settings. Review changes before applying them.",
            ),
        );
        library.set_header_suffix(Some(&new_profile));
        let manage = group(&profiles, tr("管理", "Manage"), "");
        let capture = action(
            &manage,
            tr("保存当前配置为方案", "Save current settings as a profile"),
            tr(
                "用当前生效的参数新建方案或覆盖已有方案。",
                "Save active settings to a new or existing profile.",
            ),
            "document-save-as-symbolic",
        );
        let import = action(
            &manage,
            tr("导入方案", "Import profiles"),
            tr(
                "选择单个方案文件或包含自动切换设置的备份。",
                "Choose a profile file or a backup that includes switching rules.",
            ),
            "document-open-symbolic",
        );
        let export = action(
            &manage,
            tr(
                "导出全部方案和自动切换设置",
                "Export all profiles and switching rules",
            ),
            "",
            "document-save-symbolic",
        );

        let overview = group(
            &rules,
            "",
            tr(
                "系统服务会依次检查提醒方案、自定义规则和供电方案。在托盘运行期间，规则继续生效。退出客户端后暂停。",
                "The service checks alerts, rules and power sources in that order. Switching continues in the tray and stops when you quit.",
            ),
        );
        let pause = switch(
            &overview,
            tr("暂停所有自动切换", "Pause automatic switching"),
            "",
        );
        let status = adw::ActionRow::builder()
            .title(tr("系统服务", "System service"))
            .use_markup(false)
            .visible(false)
            .build();
        status.add_prefix(&gtk::Image::from_icon_name("network-server-symbolic"));
        overview.add(&status);
        let conditions = group(
            &rules,
            tr("自定义规则", "Rules"),
            tr(
                "执行首条符合条件的规则。修改规则或默认方案后，请重新启用。",
                "The first matching rule wins. Turn rules back on after changing a rule or the default profile.",
            ),
        );
        let add_rule = suggested(tr("添加规则", "Add rule"));
        conditions.set_header_suffix(Some(&add_rule));
        let enabled = switch(&conditions, tr("启用自定义规则", "Enable rules"), "");
        let supply = group(
            &rules,
            tr("供电方式", "Power source"),
            tr(
                "接通或断开外接电源时切换方案。更改对应方案后需要重新启用。",
                "Switch when you plug in or unplug. Turn switching back on after changing a profile.",
            ),
        );
        let supply_enabled = switch(&supply, tr("按供电方式切换", "Switch by power source"), "");
        let fallback = group(
            &rules,
            tr("默认方案", "Default profile"),
            tr(
                "选择恢复原方案时，最后一个匹配的程序退出后会恢复启动前的设置。其他生效的规则优先。",
                "Restore the previous profile when the last matching app exits. Other matching rules take priority.",
            ),
        );
        let alarm = group(
            &rules,
            tr("温度与电量提醒", "Temperature and battery alerts"),
            tr(
                "每次达到阈值时提醒一次。温度下降 3 °C 或电量回升 3 个百分点后可再次提醒。",
                "Alerts reset after a temperature drop of 3 °C or a battery increase of 3 percentage points.",
            ),
        );
        let alerts = ALERTS.map(|(key, low, high, default, unit)| {
            let title = alert_title(key);
            let row = adw::ActionRow::builder().title(title).build();
            let enabled = gtk::Switch::builder()
                .valign(gtk::Align::Center)
                .tooltip_text(title)
                .build();
            let value = gtk::SpinButton::with_range(low.into(), high.into(), 1.0);
            value.set_numeric(true);
            value.set_valign(gtk::Align::Center);
            value.update_property(&[gtk::accessible::Property::Label(title)]);
            value.set_value(default.into());
            row.add_suffix(&value);
            row.add_suffix(&gtk::Label::builder().label(unit).width_chars(3).build());
            row.add_suffix(&enabled);
            row.set_activatable_widget(Some(&enabled));
            alarm.add(&row);
            (enabled, value)
        });
        let targets = [
            (&supply, tr("接通电源", "Plugged in")),
            (&supply, tr("使用电池", "On battery")),
            (&fallback, tr("没有匹配条件时", "If no conditions match")),
            (&alarm, tr("触发提醒时", "On alert")),
        ]
        .map(|(group, title)| {
            let row = combo(title, &[], 0);
            group.add(&row);
            row
        });
        let fresh_profiles = !config.borrow().contains_key("profiles");
        let inner = Rc::new(Modes {
            config,
            settings: RefCell::default(),
            fresh_profiles: Cell::new(fresh_profiles),
            profiles_root: profiles_root.clone(),
            rules_root: rules_root.clone(),
            library,
            conditions,
            new_profile,
            capture,
            export,
            add_rule,
            profile_rows: RefCell::default(),
            rule_rows: RefCell::default(),
            empty_profile: RefCell::default(),
            shown_profiles: RefCell::default(),
            shown_rules: RefCell::default(),
            target_names: RefCell::default(),
            targets,
            switches: [pause, enabled, supply_enabled],
            alerts,
            alerted: RefCell::default(),
            status,
            selection: RefCell::default(),
            monitor_override: Cell::new(None),
            updating: Cell::new(false),
            on_apply: Box::new(on_apply_profile),
            on_change: Box::new(on_changed),
            notify: Box::new(on_notify),
        });
        inner.capture.connect_activated(move |_| on_capture());
        inner.connect(&import);
        inner.refresh();
        Self {
            profiles_root,
            rules_root,
            inner,
        }
    }

    pub fn refresh(&self, active_name: &str) {
        let selected = self
            .inner
            .config
            .borrow()
            .get("selected_profile")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let name = if active_name.is_empty() {
            &selected
        } else {
            active_name
        };
        self.set_selection(name, !active_name.is_empty());
        self.inner.refresh();
    }

    pub fn load(&self, settings: &Map<String, Value>) {
        self.inner.settings.replace(settings.clone());
        if self.inner.fresh_profiles.replace(false)
            && self.inner.complete_default_profiles(settings)
        {
            self.inner.changed("");
        } else {
            self.inner.refresh();
        }
    }

    /// Set this when the host populated factory profiles during session startup.
    pub fn set_fresh_profiles(&self, fresh: bool) {
        self.inner.fresh_profiles.set(fresh);
    }

    pub fn set_selection(&self, name: &str, applied: bool) {
        let selection = self.inner.selection.borrow();
        if selection.0 == name && selection.1 == applied {
            return;
        }
        drop(selection);
        self.inner.selection.replace((name.into(), applied));
        self.inner.refresh_selection();
    }

    pub fn set_status(&self, text: &str) {
        if self.inner.status.subtitle().as_deref() != Some(text) {
            self.inner.status.set_subtitle(text);
        }
        let visible = !text.is_empty();
        if self.inner.status.get_visible() != visible {
            self.inner.status.set_visible(visible);
        }
    }

    pub fn set_monitor_only(&self, enabled: bool) {
        self.inner.monitor_override.set(Some(enabled));
        self.inner.refresh();
    }

    pub fn capture_dialog(
        &self,
        win: &adw::ApplicationWindow,
        current_settings: &Map<String, Value>,
    ) {
        self.capture_settings(win, current_settings, false);
    }

    /// Pass the committed settings when a temporary fan adjustment is active.
    pub fn capture_settings(
        &self,
        win: &adw::ApplicationWindow,
        settings: &Map<String, Value>,
        temporary_fans: bool,
    ) {
        self.load(settings);
        let mut values = snapshot(settings);
        persistence::remove_linked_thermal(&mut values, settings);
        if values.is_empty() {
            (self.inner.notify)(tr("没有可保存的参数。", "No settings to save."));
        } else {
            self.inner.save_dialog(win, values, true, temporary_fans);
        }
    }

    pub fn save_draft(
        &self,
        win: &adw::ApplicationWindow,
        settings: &Map<String, Value>,
        changes: &Map<String, Value>,
    ) {
        let mut values = corepilot_protocol::overlay_map(&snapshot(settings), changes);
        persistence::remove_linked_thermal(&mut values, settings);
        if let Err(error) = persistence::validate_profile(&values) {
            (self.inner.notify)(&error);
        } else {
            self.inner.save_dialog(win, values, false, false);
        }
    }

    pub fn alerting(&self) -> bool {
        !self.inner.alerted.borrow().is_empty()
    }

    pub fn check_alerts(&self, readings: &Map<String, Value>) {
        let config = self.inner.config.borrow();
        let mut alerted = self.inner.alerted.borrow_mut();
        let mut messages = Vec::new();
        for (key, _, _, default, unit) in ALERTS {
            let battery = key == "battery";
            if !flag(&config, &format!("{key}_enabled"))
                || (battery && readings.get("ac") != Some(&Value::Bool(false)))
            {
                alerted.remove(key);
                continue;
            }
            let Some(value) = readings
                .get(key)
                .and_then(corepilot_protocol::as_f64_finite)
            else {
                continue;
            };
            let threshold = config
                .get(&format!("{key}_threshold"))
                .and_then(Value::as_f64)
                .unwrap_or(default.into());
            let delta = (value - threshold) * if battery { -1.0 } else { 1.0 };
            if delta <= -3.0 {
                alerted.remove(key);
            } else if delta >= 0.0 && alerted.insert(key) {
                let sep = if is_english() && battery { "" } else { " " };
                messages.push(format!("{} {value:.1}{sep}{unit}", alert_title(key)));
            }
        }
        drop(alerted);
        drop(config);
        for message in messages {
            (self.inner.notify)(&message);
        }
    }
}

impl Modes {
    fn connect(self: &Rc<Self>, import: &adw::ActionRow) {
        let weak = Rc::downgrade(self);
        self.new_profile.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.edit_profile("", false);
            }
        });
        let weak = Rc::downgrade(self);
        self.export.connect_activated(move |_| {
            if let Some(page) = weak.upgrade() {
                page.export_profiles(None);
            }
        });
        let weak = Rc::downgrade(self);
        import.connect_activated(move |_| {
            if let Some(page) = weak.upgrade() {
                page.import_profiles();
            }
        });
        let weak = Rc::downgrade(self);
        self.add_rule.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.edit_rule(None, false);
            }
        });
        for (key, row) in ["auto_paused", "rules_enabled", "switch"]
            .into_iter()
            .zip(&self.switches)
        {
            let weak = Rc::downgrade(self);
            row.connect_active_notify(move |r| {
                if let Some(page) = weak.upgrade()
                    && !page.updating.get()
                {
                    page.toggle_policy(key, r.is_active());
                }
            });
        }
        for (idx, row) in self.targets.iter().enumerate() {
            let weak = Rc::downgrade(self);
            row.connect_selected_notify(move |r| {
                if let Some(page) = weak.upgrade()
                    && !page.updating.get()
                    && r.is_sensitive()
                {
                    page.select_target(idx, r.selected());
                }
            });
        }
        for ((key, ..), (enabled, number)) in ALERTS.into_iter().zip(&self.alerts) {
            let weak = Rc::downgrade(self);
            enabled.connect_active_notify(move |row| {
                if let Some(page) = weak.upgrade()
                    && !page.updating.get()
                {
                    page.set_flag(&format!("{key}_enabled"), row.is_active());
                }
            });
            let weak = Rc::downgrade(self);
            number.connect_value_changed(move |row| {
                if let Some(page) = weak.upgrade()
                    && !page.updating.get()
                {
                    page.config
                        .borrow_mut()
                        .insert(format!("{key}_threshold"), json!(row.value_as_int()));
                    page.changed("");
                }
            });
        }
    }

    fn refresh(self: &Rc<Self>) {
        if self.updating.replace(true) {
            return;
        }
        let cfg = self.config.borrow().clone();
        let profiles = saved_profiles(&cfg);
        let rules = rules(&cfg);
        let profiles_changed = self.shown_profiles.borrow().as_ref() != Some(&profiles);
        if profiles_changed {
            self.build_profiles(&profiles);
            self.shown_profiles.replace(Some(profiles.clone()));
        }
        if profiles_changed || self.shown_rules.borrow().as_ref() != Some(&rules) {
            self.build_rules(&profiles, &rules);
            self.shown_rules.replace(Some(rules.clone()));
        }
        self.refresh_selection();
        let monitor = self.monitor();
        for (name, row) in self.profile_rows.borrow().iter() {
            row.sleep_inhibit
                .set_active(sleep_inhibit_enabled(&cfg, name));
            row.apply.set_sensitive(!monitor);
        }
        let names: Vec<_> = profiles.keys().cloned().collect();
        let rebuild = profiles_changed || *self.target_names.borrow() != names;
        for (key, row) in TARGETS.into_iter().zip(&self.targets) {
            if rebuild {
                let mut labels = vec![
                    if key == "alarm" {
                        tr("仅提醒", "Notify only")
                    } else {
                        tr("保持当前参数", "Keep current settings")
                    }
                    .into(),
                ];
                labels.extend(names.iter().map(|name| {
                    let label = display_name(name, &profiles);
                    if key == "alarm" {
                        format!("{}{label}", tr("应用 ", "Apply "))
                    } else {
                        label
                    }
                }));
                if key == "fallback" {
                    labels.push(tr("恢复程序启动前的方案", "Restore the previous profile").into());
                }
                let refs: Vec<_> = labels.iter().map(String::as_str).collect();
                row.set_model(Some(&gtk::StringList::new(&refs)));
                row.set_enable_search(labels.len() > 8);
            }
            let selected = cfg
                .get(key)
                .or_else(|| {
                    if key == "fallback" {
                        cfg.get("default")
                    } else {
                        None
                    }
                })
                .and_then(Value::as_str)
                .and_then(|v| names.iter().position(|name| name == v));
            let index = selected.map_or(0, |i| i + 1);
            row.set_selected(
                if index == 0 && key == "fallback" && flag(&cfg, "restore_on_exit") {
                    (names.len() + 1) as u32
                } else {
                    index as u32
                },
            );
            row.set_sensitive(!profiles.is_empty() && (key != "alarm" || !monitor));
        }
        self.target_names.replace(names);
        self.switches[0].set_active(flag(&cfg, "auto_paused"));
        self.switches[0].set_sensitive(!monitor);
        self.switches[0].set_subtitle(if monitor {
            tr(
                "仅监测模式下暂停应用方案，温度与电量提醒仍然有效。",
                "In Monitor only, alerts stay active and profiles are paused.",
            )
        } else {
            tr(
                "暂停期间保留现有规则和提醒设置。",
                "Rules and alerts stay saved while paused.",
            )
        });
        self.switches[1].set_active(custom_enabled(&cfg));
        self.switches[2].set_active(flag(&cfg, "switch"));
        for row in &self.switches[1..] {
            row.set_sensitive(!monitor && !profiles.is_empty());
        }
        for ((key, _, _, default, _), (enabled, number)) in ALERTS.into_iter().zip(&self.alerts) {
            enabled.set_active(flag(&cfg, &format!("{key}_enabled")));
            if !enabled.is_active() {
                self.alerted.borrow_mut().remove(key);
            }
            let value = cfg
                .get(&format!("{key}_threshold"))
                .and_then(Value::as_i64)
                .unwrap_or(default.into());
            number.set_value(value as f64);
        }
        self.add_rule
            .set_sensitive(!profiles.is_empty() && rules.len() < MAX_RULES);
        let has_settings = !snapshot(&self.settings.borrow()).is_empty();
        self.new_profile.set_sensitive(has_settings);
        self.capture.set_sensitive(has_settings);
        self.export.set_sensitive(!profiles.is_empty());
        self.updating.set(false);
    }

    fn monitor(&self) -> bool {
        self.monitor_override
            .get()
            .unwrap_or_else(|| flag(&self.config.borrow(), "monitor"))
    }

    fn refresh_selection(&self) {
        let (name, applied) = &*self.selection.borrow();
        let profiles = self.shown_profiles.borrow();
        let Some(profiles) = profiles.as_ref() else {
            return;
        };
        for (key, widgets) in self.profile_rows.borrow().iter() {
            if let Some(values) = profiles.get(key).and_then(Value::as_object) {
                widgets
                    .row
                    .set_subtitle(&editors::profile_summary(values, key == name, *applied));
            }
        }
    }

    fn build_profiles(self: &Rc<Self>, profiles: &Map<String, Value>) {
        let mut rows = self.profile_rows.borrow_mut();
        let expanded: HashSet<_> = rows
            .iter()
            .filter(|(_, row)| row.row.is_expanded())
            .map(|(k, _)| k.clone())
            .collect();
        for (_, row) in rows.drain() {
            self.library.remove(&row.row);
        }
        if let Some(row) = self.empty_profile.borrow_mut().take() {
            self.library.remove(&row);
        }
        if profiles.is_empty() {
            let row = adw::ActionRow::builder()
                .title(tr("尚未保存方案", "No saved profiles"))
                .subtitle(tr(
                    "新建方案，或从 JSON 文件导入已有方案。",
                    "Create a profile or import a JSON file.",
                ))
                .build();
            self.library.add(&row);
            self.empty_profile.replace(Some(row));
        }
        for (name, values) in profiles {
            let row = adw::ExpanderRow::builder()
                .title(display_name(name, profiles))
                .title_lines(2)
                .use_markup(false)
                .expanded(expanded.contains(name))
                .build();
            let icon = gtk::Image::from_icon_name("preferences-system-symbolic");
            icon.add_css_class("accent");
            row.add_prefix(&icon);
            let apply = gtk::Button::builder()
                .label(tr("应用", "Apply"))
                .valign(gtk::Align::Center)
                .build();
            let weak = Rc::downgrade(self);
            let key = name.clone();
            apply.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade()
                    && !page.monitor()
                    && saved_profiles(&page.config.borrow()).contains_key(&key)
                {
                    (page.on_apply)(&key);
                }
            });
            row.add_suffix(&apply);
            row.add_suffix(&self.profile_button(
                name,
                tr("编辑方案", "Edit profile"),
                "document-edit-symbolic",
                |page, name| page.edit_profile(name, false),
            ));
            row.add_suffix(&self.profile_menu(name));
            let sleep_inhibit = sleep_inhibit_switch();
            let weak = Rc::downgrade(self);
            let key = name.clone();
            sleep_inhibit.connect_active_notify(move |widget| {
                if let Some(page) = weak.upgrade()
                    && !page.updating.get()
                {
                    let mut cfg = page.config.borrow_mut();
                    if saved_profiles(&cfg).contains_key(&key) {
                        set_sleep_inhibit(&mut cfg, &key, widget.is_active());
                        drop(cfg);
                        page.changed("");
                    }
                }
            });
            row.add_row(&sleep_inhibit);
            if let Some(values) = values.as_object() {
                for (key, value) in editors::visible_settings(values) {
                    let detail = adw::ActionRow::builder()
                        .title(editors::field_label(key))
                        .subtitle(editors::describe(key, value))
                        .use_markup(false)
                        .subtitle_selectable(true)
                        .build();
                    apply_reading_labels(detail.upcast_ref());
                    row.add_row(&detail);
                }
            }
            self.library.add(&row);
            rows.insert(
                name.clone(),
                ProfileRow {
                    row,
                    apply,
                    sleep_inhibit,
                },
            );
        }
    }

    fn profile_button(
        self: &Rc<Self>,
        name: &str,
        label: &str,
        icon: &str,
        action: impl Fn(&Rc<Self>, &str) + 'static,
    ) -> gtk::Button {
        let button = icon_button(label, icon);
        let name = name.to_owned();
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                action(&page, &name);
            }
        });
        button
    }

    fn profile_menu(self: &Rc<Self>, name: &str) -> gtk::MenuButton {
        let menu = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(tr("更多操作", "More options"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let body = vbox(2);
        let popover = gtk::Popover::builder()
            .child(&body)
            .has_arrow(false)
            .css_classes(["choice-menu"])
            .build();
        menu.set_popover(Some(&popover));
        type Action = fn(&Rc<Modes>, &str);
        let actions: [(&str, &str, Action); 4] = [
            (
                tr("复制方案", "Duplicate profile"),
                "edit-copy-symbolic",
                |p, n| p.edit_profile(n, true),
            ),
            (
                tr("重命名", "Rename"),
                "document-edit-symbolic",
                Modes::rename_dialog,
            ),
            (
                tr("导出方案", "Export profile"),
                "document-save-as-symbolic",
                |p, n| p.export_profiles(Some(n)),
            ),
            (
                tr("删除方案", "Delete profile"),
                "user-trash-symbolic",
                Modes::delete_profile,
            ),
        ];
        for (index, (title, icon, action)) in actions.into_iter().enumerate() {
            let button = gtk::Button::builder()
                .child(&menu_item(title, Some(icon), None))
                .css_classes(["flat"])
                .build();
            if index == 3 {
                button.add_css_class("error");
            }
            let weak = Rc::downgrade(self);
            let pop = popover.downgrade();
            let name = name.to_string();
            button.connect_clicked(move |_| {
                if let Some(pop) = pop.upgrade() {
                    pop.popdown();
                }
                if let Some(page) = weak.upgrade() {
                    action(&page, &name);
                }
            });
            body.append(&button);
        }
        menu
    }

    fn build_rules(self: &Rc<Self>, profiles: &Map<String, Value>, rules: &[Value]) {
        let mut rows = self.rule_rows.borrow_mut();
        for row in rows.drain(..) {
            self.conditions.remove(&row);
        }
        if rules.is_empty() {
            let row = adw::ActionRow::builder().title(tr("尚未添加规则", "No rules yet")).subtitle(tr(
                "先保存方案，再根据供电方式、程序、时间段或监测指标设置条件。",
                "Save a profile, then set conditions based on power source, program, time or sensor readings.",
            )).build();
            self.conditions.add(&row);
            rows.push(row);
        }
        for (index, rule) in rules.iter().enumerate() {
            let name = rule_title(rule, index);
            let target = display_name(rule["profile"].as_str().unwrap_or(""), profiles);
            let prefix = if rule["enabled"] == false {
                tr("已停用 · ", "Off · ")
            } else {
                ""
            };
            let row = adw::ActionRow::builder()
                .title(format!("{prefix}{name}  →  {target}"))
                .subtitle(editors::describe_rule(rule))
                .use_markup(false)
                .activatable(true)
                .build();
            row.add_prefix(
                &gtk::Label::builder()
                    .label(format!("{:02}", index + 1))
                    .css_classes(["numeric", "accent", "heading"])
                    .build(),
            );
            let weak = Rc::downgrade(self);
            row.connect_activated(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.edit_rule(Some(index), false);
                }
            });
            type Action = fn(&Rc<Modes>, usize);
            let actions: [(&str, &str, bool, Action); 5] = [
                (
                    "go-up-symbolic",
                    tr("上移", "Move up"),
                    index > 0,
                    |p, i| p.move_rule(i, i.saturating_sub(1)),
                ),
                (
                    "go-down-symbolic",
                    tr("下移", "Move down"),
                    index + 1 < rules.len(),
                    |p, i| p.move_rule(i, i + 1),
                ),
                (
                    "document-edit-symbolic",
                    tr("编辑规则", "Edit rule"),
                    true,
                    |p, i| p.edit_rule(Some(i), false),
                ),
                (
                    "edit-copy-symbolic",
                    tr("复制规则", "Duplicate rule"),
                    rules.len() < MAX_RULES,
                    |p, i| p.edit_rule(Some(i), true),
                ),
                (
                    "edit-delete-symbolic",
                    tr("删除规则", "Delete rule"),
                    true,
                    Modes::delete_rule,
                ),
            ];
            for (icon, title, enabled, action) in actions {
                let button = icon_button(title, icon);
                button.set_sensitive(enabled);
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(page) = weak.upgrade() {
                        action(&page, index);
                    }
                });
                row.add_suffix(&button);
            }
            self.conditions.add(&row);
            rows.push(row);
        }
    }

    fn save_rule(
        self: &Rc<Self>,
        source: Option<(usize, Value)>,
        rule: Value,
    ) -> Result<(), String> {
        check_rule(&rule)?;
        let mut list = rules(&self.config.borrow());
        if !saved_profiles(&self.config.borrow())
            .contains_key(rule["profile"].as_str().unwrap_or_default())
        {
            return Err(tr("请选择已保存的方案。", "Select a saved profile.").into());
        }
        if let Some((index, previous)) = source {
            let Some(current) = list.get_mut(index).filter(|current| **current == previous) else {
                return Err(tr(
                    "规则已变化，请重新打开。",
                    "The rule changed. Open it again.",
                )
                .into());
            };
            *current = rule;
        } else {
            if list.len() >= MAX_RULES {
                return Err(tr("最多可保存 128 条规则。", "You can save up to 128 rules.").into());
            }
            list.push(rule);
        }
        self.store_rules(list);
        Ok(())
    }

    fn move_rule(self: &Rc<Self>, index: usize, target: usize) {
        let mut list = rules(&self.config.borrow());
        if index != target && index < list.len() && target < list.len() {
            let item = list.remove(index);
            list.insert(target, item);
            self.store_rules(list);
        }
    }

    fn delete_rule(self: &Rc<Self>, index: usize) {
        let list = rules(&self.config.borrow());
        let Some(rule) = list.get(index).cloned() else {
            return;
        };
        let title = rule_title(&rule, index);
        let detail = if is_english() {
            format!("Delete “{title}”.")
        } else {
            format!("将删除「{title}」。")
        };
        let weak = Rc::downgrade(self);
        confirm(
            &self.rules_root,
            tr("删除规则？", "Delete rule?"),
            &detail,
            tr("删除", "Delete"),
            true,
            move || {
                if let Some(page) = weak.upgrade() {
                    let mut list = rules(&page.config.borrow());
                    if list.get(index) == Some(&rule) {
                        list.remove(index);
                        page.store_rules(list);
                    }
                }
            },
        );
    }

    fn store_rules(self: &Rc<Self>, list: Vec<Value>) {
        let mut cfg = self.config.borrow_mut();
        let enabled = custom_enabled(&cfg);
        cfg.insert("rules".into(), json!(list));
        cfg.insert("rules_enabled".into(), json!(false));
        drop(cfg);
        self.changed(if enabled {
            tr(
                "规则已修改，请重新启用自定义规则。",
                "Rule changed. Turn rules back on when ready.",
            )
        } else {
            ""
        });
    }

    fn toggle_policy(self: &Rc<Self>, key: &'static str, value: bool) {
        if self.monitor() {
            self.refresh();
            return;
        }
        if (key == "auto_paused" && value) || (key != "auto_paused" && !value) {
            self.set_flag(key, value);
            return;
        }
        self.refresh();
        let cfg = self.config.borrow();
        let title = match key {
            "rules_enabled" => {
                if !rules(&cfg).iter().any(|r| r["enabled"] != false) {
                    (self.notify)(tr(
                        "请先添加并启用至少一条规则。",
                        "Add and enable at least one rule first.",
                    ));
                    return;
                }
                tr("启用自定义规则？", "Enable rules?")
            }
            "switch" => {
                let profiles = saved_profiles(&cfg);
                if !["ac", "dc"].into_iter().any(|k| {
                    cfg.get(k)
                        .and_then(Value::as_str)
                        .is_some_and(|name| profiles.contains_key(name))
                }) {
                    (self.notify)(tr(
                        "请先选择供电方式对应的方案。",
                        "Choose a profile for this power source first.",
                    ));
                    return;
                }
                tr("按供电方式切换方案？", "Switch profiles by power source?")
            }
            _ => tr("恢复所有自动切换？", "Resume automatic switching?"),
        };
        drop(cfg);
        let weak = Rc::downgrade(self);
        confirm(
            &self.rules_root,
            title,
            tr(
                "系统服务会直接应用并保留符合条件的方案，在托盘运行时继续生效。请先确认方案稳定。",
                "The service will apply matching profiles automatically, including while CorePilot is in the tray. Check the settings first.",
            ),
            if key == "auto_paused" {
                tr("恢复", "Resume")
            } else {
                tr("启用", "Enable")
            },
            false,
            move || {
                if let Some(page) = weak.upgrade()
                    && !page.monitor()
                {
                    page.set_flag(key, value);
                }
            },
        );
    }

    fn set_flag(self: &Rc<Self>, key: &str, enabled: bool) {
        let mut cfg = self.config.borrow_mut();
        cfg.insert(key.into(), json!(enabled));
        if key == "auto_paused" {
            cfg.insert("sync_policy".into(), json!(true));
        }
        drop(cfg);
        self.changed("");
    }

    fn select_target(self: &Rc<Self>, index: usize, selected: u32) {
        if selected == gtk::INVALID_LIST_POSITION {
            return;
        }
        let key = TARGETS[index];
        let names = self.target_names.borrow();
        let restore = key == "fallback" && selected as usize == names.len() + 1;
        let name = selected
            .checked_sub(1)
            .and_then(|i| names.get(i as usize))
            .cloned()
            .unwrap_or_default();
        drop(names);
        if key == "alarm" && !name.is_empty() {
            self.refresh();
            let weak = Rc::downgrade(self);
            confirm(
                &self.rules_root,
                tr("启用提醒方案？", "Enable the alert profile?"),
                tr(
                    "触发提醒时将自动应用所选方案。",
                    "Apply the selected profile automatically when an alert is triggered.",
                ),
                tr("启用", "Enable"),
                false,
                move || {
                    if let Some(page) = weak.upgrade()
                        && !page.monitor()
                        && saved_profiles(&page.config.borrow()).contains_key(&name)
                    {
                        page.config.borrow_mut().insert(key.into(), json!(name));
                        page.changed("");
                    }
                },
            );
            return;
        }
        let mut cfg = self.config.borrow_mut();
        let mut message = "";
        cfg.insert(key.into(), json!(name));
        if key == "fallback" {
            cfg.insert("restore_on_exit".into(), json!(restore));
            if custom_enabled(&cfg) {
                message = tr(
                    "默认方案已修改，请重新启用自定义规则。",
                    "Default profile changed. Turn rules back on when ready.",
                );
            }
            cfg.insert("rules_enabled".into(), json!(false));
        } else if key != "alarm" {
            if flag(&cfg, "switch") {
                message = tr(
                    "供电方案已修改，请重新启用自动切换。",
                    "Power profile changed. Turn automatic switching back on when ready.",
                );
            }
            cfg.insert("switch".into(), json!(false));
        }
        drop(cfg);
        self.changed(message);
    }

    fn changed(self: &Rc<Self>, message: &str) {
        self.refresh();
        (self.on_change)();
        if !message.is_empty() {
            (self.notify)(message);
        }
    }
}

fn sleep_inhibit_title() -> &'static str {
    tr(
        "阻止自动睡眠和锁屏",
        "Prevent automatic sleep and screen locking",
    )
}

fn sleep_inhibit_switch() -> adw::SwitchRow {
    adw::SwitchRow::builder()
        .title(sleep_inhibit_title())
        .subtitle(tr(
            "仅在此方案生效时保持屏幕常亮，仍可手动锁屏或睡眠。",
            "Keep the screen on only while this profile is active. You can still lock the screen or put the system to sleep manually.",
        ))
        .build()
}

fn sleep_profile_names(cfg: &Map<String, Value>) -> impl Iterator<Item = &str> {
    cfg.get(SLEEP_INHIBIT_PROFILES)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn sleep_inhibit_enabled(cfg: &Map<String, Value>, name: &str) -> bool {
    sleep_profile_names(cfg).any(|entry| entry == name)
}

fn set_sleep_inhibit(cfg: &mut Map<String, Value>, name: &str, enabled: bool) {
    let mut names: Vec<_> = sleep_profile_names(cfg)
        .filter(|&entry| entry != name)
        .map(|entry| Value::String(entry.to_owned()))
        .collect();
    if enabled {
        names.push(json!(name));
    }
    cfg.insert(SLEEP_INHIBIT_PROFILES.into(), Value::Array(names));
}

fn group(body: &gtk::Box, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(title)
        .description(description)
        .build();
    body.append(&group);
    group
}

fn switch(group: &adw::PreferencesGroup, title: &str, subtitle: &str) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    group.add(&row);
    row
}

fn combo(title: &str, choices: &[&str], selected: u32) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(title)
        .use_markup(false)
        .use_subtitle(true)
        .subtitle_lines(1)
        .model(&gtk::StringList::new(choices))
        .selected(selected)
        .enable_search(choices.len() > 8)
        .build();
    row.set_list_factory(Some(&choice_factory(false)));
    row
}

fn action(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    icon: &str,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable(true)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    let arrow = gtk::Image::from_icon_name("go-next-symbolic");
    arrow.add_css_class("dim-label");
    row.add_suffix(&arrow);
    group.add(&row);
    row
}

fn icon_button(title: &str, icon: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .tooltip_text(title)
        .valign(gtk::Align::Center)
        .build();
    button.set_icon_name(icon);
    button.add_css_class("flat");
    button
}

fn suggested(title: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(title)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("suggested-action");
    button
}

fn confirm(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    label: &str,
    destructive: bool,
    accept: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .default_response("cancel")
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", tr("取消", "Cancel"));
    dialog.add_response("accept", label);
    dialog.set_response_appearance(
        "accept",
        if destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    dialog.connect_response(Some("accept"), move |_, _| accept());
    dialog.present(Some(parent));
}

fn saved_profiles(cfg: &Map<String, Value>) -> Map<String, Value> {
    cfg.get("profiles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(default_profiles)
}

fn rules(cfg: &Map<String, Value>) -> Vec<Value> {
    cfg.get("rules")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn flag(cfg: &Map<String, Value>, key: &str) -> bool {
    cfg.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn custom_enabled(cfg: &Map<String, Value>) -> bool {
    cfg.get("rules_enabled")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| flag(cfg, "auto"))
}

fn display_name(name: &str, profiles: &Map<String, Value>) -> String {
    profile_name(name, &profiles.keys().cloned().collect())
}

fn rule_title(rule: &Value, index: usize) -> String {
    rule["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || format!("{} {}", tr("规则", "Rule"), index + 1),
            str::to_owned,
        )
}

fn alert_title(key: &str) -> &'static str {
    match key {
        "temp" => tr("CPU 温度达到", "Processor temperature reaches"),
        "gpu" => tr("GPU 温度达到", "Graphics temperature reaches"),
        _ => tr("使用电池时电量降至", "Battery level falls to"),
    }
}

fn apply_reading_labels(widget: &gtk::Widget) {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        if label.is_selectable() {
            crate::style::reading(label);
        }
    } else {
        let mut child = widget.first_child();
        while let Some(current) = child {
            apply_reading_labels(&current);
            child = current.next_sibling();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut result = vec![widget.clone()];
        let mut child = widget.first_child();
        while let Some(current) = child {
            result.extend(descendants(&current));
            child = current.next_sibling();
        }
        result
    }

    #[test]
    fn sleep_inhibit_profile_controls() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            use corepilot_client::config::{load_config, save_config};

            adw::init().unwrap();
            let directory =
                gtk::glib::mkdtemp(std::env::temp_dir().join("corepilot-modes-XXXXXX")).unwrap();
            let settings_file = directory.join("settings.json");
            let mut cfg = Map::from_iter([
                ("profiles".into(), json!({"Game": {"turbo": true}})),
                ("awake_profiles".into(), json!(["Game"])),
            ]);
            assert!(normalize_sleep_profiles(&mut cfg));
            let config = Rc::new(RefCell::new(cfg));
            let changes = Rc::new(Cell::new(0));
            let changed = changes.clone();
            let persist_config = config.clone();
            let persist_path = settings_file.clone();
            let page = ModesPages::new(
                config.clone(),
                |_| {},
                move || {
                    save_config(&persist_path, &persist_config.borrow()).unwrap();
                    changed.set(changed.get() + 1);
                },
                |_| {},
                || {},
            );
            page.load(json!({"turbo": true}).as_object().unwrap());
            let window = adw::Window::builder()
                .default_width(1000)
                .default_height(860)
                .content(&page.profiles_root)
                .build();
            window.present();
            let find_sleep = |dialog: &adw::Dialog| {
                let mut fields = descendants(dialog.upcast_ref())
                    .into_iter()
                    .filter_map(|widget| widget.downcast::<adw::SwitchRow>().ok())
                    .filter(|row| row.title() == sleep_inhibit_title());
                let field = fields.next().unwrap();
                assert!(fields.next().is_none());
                field
            };
            let click = |dialog: &adw::Dialog, label: &str| {
                descendants(dialog.upcast_ref())
                    .into_iter()
                    .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
                    .find(|button| button.label().as_deref() == Some(label))
                    .unwrap()
                    .emit_clicked();
            };
            let save_editor = |dialog: &adw::Dialog| {
                dialog
                    .default_widget()
                    .unwrap()
                    .downcast::<gtk::Button>()
                    .unwrap()
                    .emit_clicked();
            };
            let library = page.inner.profile_rows.borrow()["Game"].row.clone();
            library.set_expanded(true);
            let switches: Vec<_> = descendants(library.upcast_ref())
                .into_iter()
                .filter_map(|widget| widget.downcast::<adw::SwitchRow>().ok())
                .collect();
            assert_eq!(switches.len(), 1);
            let row = &switches[0];
            assert_eq!(row.title(), sleep_inhibit_title());
            assert!(row.is_active());
            row.set_active(false);
            assert_eq!(config.borrow()[SLEEP_INHIBIT_PROFILES], json!([]));
            row.set_active(true);
            assert_eq!(config.borrow()[SLEEP_INHIBIT_PROFILES], json!(["Game"]));
            assert!(!config.borrow().contains_key("awake_profiles"));

            page.inner.edit_profile("Game", false);
            let dialog = window.visible_dialog().unwrap();
            let field = find_sleep(&dialog);
            assert!(field.is_active());
            let before = changes.get();
            field.set_active(false);
            click(&dialog, tr("取消", "Cancel"));
            assert_eq!(changes.get(), before);
            assert_eq!(config.borrow()[SLEEP_INHIBIT_PROFILES], json!(["Game"]));

            page.inner.edit_profile("Game", true);
            let dialog = window.visible_dialog().unwrap();
            assert!(find_sleep(&dialog).is_active());
            let copy = descendants(dialog.upcast_ref())
                .into_iter()
                .find_map(|widget| widget.downcast::<adw::EntryRow>().ok())
                .unwrap()
                .text()
                .to_string();
            save_editor(&dialog);
            assert!(sleep_inhibit_enabled(&config.borrow(), &copy));
            assert_eq!(config.borrow()["profiles"][&copy], json!({"turbo": true}));

            page.inner.edit_profile(&copy, false);
            let dialog = window.visible_dialog().unwrap();
            find_sleep(&dialog).set_active(false);
            save_editor(&dialog);
            assert!(!sleep_inhibit_enabled(&config.borrow(), &copy));
            assert!(sleep_inhibit_enabled(&config.borrow(), "Game"));

            page.inner.rename_dialog("Game");
            let dialog = window.visible_dialog().unwrap();
            descendants(dialog.upcast_ref())
                .into_iter()
                .find_map(|widget| widget.downcast::<gtk::Entry>().ok())
                .unwrap()
                .set_text("Renamed");
            click(&dialog, tr("保存", "Save"));
            assert_eq!(config.borrow()[SLEEP_INHIBIT_PROFILES], json!(["Renamed"]));
            assert!(!config.borrow().contains_key("awake_profiles"));

            page.inner.save_dialog(
                &window,
                Map::from_iter([("turbo".into(), json!(true))]),
                true,
                false,
            );
            let dialog = window.visible_dialog().unwrap();
            let field = find_sleep(&dialog);
            assert!(!field.is_active());
            field.set_active(true);
            descendants(dialog.upcast_ref())
                .into_iter()
                .find_map(|widget| widget.downcast::<gtk::Entry>().ok())
                .unwrap()
                .set_text("Captured");
            click(&dialog, tr("保存", "Save"));
            assert!(sleep_inhibit_enabled(&config.borrow(), "Captured"));
            assert_eq!(config.borrow()["selected_context"], json!({"turbo": true}));

            page.inner.delete_profile("Renamed");
            let dialog = window.visible_dialog().unwrap();
            click(&dialog, tr("删除", "Delete"));
            assert_eq!(config.borrow()[SLEEP_INHIBIT_PROFILES], json!(["Captured"]));
            assert!(!config.borrow().contains_key("awake_profiles"));
            let captured = page.inner.profile_rows.borrow()["Captured"]
                .sleep_inhibit
                .clone();
            captured.set_active(false);
            window.close();
            drop(page);

            let mut reloaded = load_config(&settings_file).unwrap();
            assert!(!normalize_sleep_profiles(&mut reloaded));
            assert_eq!(reloaded[SLEEP_INHIBIT_PROFILES], json!([]));
            assert!(!reloaded.contains_key("awake_profiles"));
            let reopened = ModesPages::new(
                Rc::new(RefCell::new(reloaded)),
                |_| {},
                || {},
                |_| {},
                || {},
            );
            assert!(
                !reopened.inner.profile_rows.borrow()["Captured"]
                    .sleep_inhibit
                    .is_active()
            );
            std::fs::remove_dir_all(directory).unwrap();
        });
    }

    #[test]
    fn modes_dialogs_and_switching() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            let config = Rc::new(RefCell::new(Map::new()));
            let notices = Rc::new(RefCell::new(Vec::new()));
            let log = notices.clone();
            let page = ModesPages::new(
                config.clone(),
                |_| {},
                || {},
                move |s| log.borrow_mut().push(s.to_owned()),
                || {},
            );
            page.set_fresh_profiles(true);
            page.load(
                json!({"turbo": true, "epp": "balance_performance", "pl1": 45, "pl2": 75,
                    "dell_profile": "balanced", "dell_profile_choices": ["balanced", "performance"],
                    "dell_fan_cpu": 0, "dell_fan_gpu": 0})
                .as_object()
                .unwrap(),
            );

            let window = adw::Window::builder()
                .default_width(1000)
                .default_height(860)
                .content(&page.profiles_root)
                .build();
            window.present();
            assert_eq!(page.inner.profile_rows.borrow().len(), 4);
            let factory = saved_profiles(&config.borrow());
            assert_eq!(factory["性能优先"]["dell_fan_cpu"], 100);
            assert_eq!(factory["日常均衡"]["dell_profile"], "balanced");
            assert_eq!(factory["安静节能"]["dell_fan_gpu"], 0);
            page.inner.new_profile.emit_clicked();
            let dialog = window.visible_dialog().unwrap();
            let widgets = descendants(dialog.upcast_ref());
            let name = widgets
                .iter()
                .find_map(|w| w.downcast_ref::<adw::EntryRow>())
                .unwrap();
            name.set_text("GTK test profile");
            let tabs = widgets
                .iter()
                .find_map(|w| w.downcast_ref::<adw::ToggleGroup>())
                .unwrap();
            tabs.set_active_name(Some("power"));
            assert!(
                widgets
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Stack>())
                    .any(|s| s.visible_child_name().as_deref() == Some("power"))
            );
            dialog
                .default_widget()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert!(saved_profiles(&config.borrow()).contains_key("GTK test profile"));

            window.set_content(Some(&page.rules_root));
            page.inner.add_rule.emit_clicked();
            let dialog = window.visible_dialog().unwrap();
            let widgets = descendants(dialog.upcast_ref());
            let program = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::EntryRow>())
                .find(|w| {
                    w.title()
                        == tr(
                            "程序或游戏的文件名（可选）",
                            "Program or game file name (optional)",
                        )
                })
                .unwrap();
            program.set_text("game.exe");
            let timed = widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<adw::ExpanderRow>())
                .find(|w| w.title() == tr("限定时间段", "Limit to a time range"))
                .unwrap();
            timed.set_enable_expansion(true);
            dialog
                .default_widget()
                .unwrap()
                .downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert_eq!(rules(&config.borrow())[0]["program"], "game.exe");
            assert_eq!(rules(&config.borrow())[0]["start"], 540);
            page.inner.switches[1].set_active(true);
            assert!(!custom_enabled(&config.borrow()));
            let dialog = window.visible_dialog().unwrap();
            let widgets = descendants(dialog.upcast_ref());
            widgets
                .iter()
                .filter_map(|w| w.downcast_ref::<gtk::Button>())
                .find(|button| button.label().as_deref() == Some(tr("启用", "Enable")))
                .unwrap()
                .emit_clicked();
            assert!(custom_enabled(&config.borrow()));
            assert_eq!(
                compile_switching_policy(&config.borrow(), &saved_profiles(&config.borrow()))["enabled"],
                true
            );

            config
                .borrow_mut()
                .insert("temp_enabled".into(), json!(true));
            let sample = |temperature| json!({"temp": temperature});
            let initial = notices.borrow().len();
            assert!(!page.alerting());
            for (temp, alerting) in [
                (91, true),
                (92, true),
                (88, true),
                (90, true),
                (87, false),
                (90, true),
            ] {
                page.check_alerts(sample(temp).as_object().unwrap());
                assert_eq!(page.alerting(), alerting);
            }
            assert_eq!(notices.borrow().len(), initial + 2);
            window.close();
        });
    }
}
