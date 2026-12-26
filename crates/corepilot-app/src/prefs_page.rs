// SPDX-License-Identifier: GPL-3.0-only
//! Appearance, monitoring interval, desktop integration, and tray preferences page.

use crate::style::scrolled_page;
use corepilot_client::config::{PERIODS, autostart_enabled, set_autostart};
use corepilot_client::i18n::{language, tr};
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

const THEMES: &[(&str, &str, &str)] = &[
    ("system", "跟随系统", "System"),
    ("dark", "深色", "Dark"),
    ("light", "浅色", "Light"),
];

const ICONS: &[(&str, &str, &str)] = &[
    ("app", "应用图标", "App icon"),
    ("temp", "CPU 温度", "Processor temperature"),
    ("load", "CPU 负载", "Processor load"),
    ("watts", "封装功耗", "Processor power"),
    ("gpu", "GPU 温度", "Graphics temperature"),
];

#[derive(Clone)]
pub struct PrefsPage {
    pub root: gtk::ScrolledWindow,
    config: Rc<RefCell<Map<String, Value>>>,
    pub sidebar_pinned: adw::SwitchRow,
    pub paused: Rc<RefCell<bool>>,
    pause_row: adw::SwitchRow,
    monitor_row: adw::SwitchRow,
    safe_row: adw::SwitchRow,
    notif_row: adw::SwitchRow,
    launch_row: adw::SwitchRow,
    power_tray_row: adw::SwitchRow,
    hide_row: adw::SwitchRow,
    tray_row: adw::SwitchRow,
    animations_row: adw::SwitchRow,
    language_row: adw::ComboRow,
    restart_row: adw::ActionRow,
    theme_row: adw::ComboRow,
    period_row: adw::ComboRow,
    icon_row: adw::ComboRow,
    loading: Rc<RefCell<bool>>,
}

impl PrefsPage {
    pub fn new(
        config: Rc<RefCell<Map<String, Value>>>,
        on_change: impl Fn() + 'static,
        on_notify: impl Fn(&str) + 'static,
        on_restart: impl Fn() + 'static,
    ) -> Self {
        let (root, body) = scrolled_page();
        let loading = Rc::new(RefCell::new(false));
        let paused = Rc::new(RefCell::new(false));
        let on_change = Rc::new(on_change);
        let on_notify = Rc::new(on_notify);

        // Appearance group
        let app_grp = adw::PreferencesGroup::builder()
            .title(tr("外观", "Appearance"))
            .build();
        let lang_model = gtk::StringList::new(&["简体中文", "English"]);
        let language_row = adw::ComboRow::builder()
            .title(tr("界面语言", "Language"))
            .model(&lang_model)
            .build();
        language_row.add_prefix(&gtk::Image::from_icon_name("preferences-desktop-locale-symbolic"));
        let restart_btn = gtk::Button::builder()
            .label(tr("重新启动", "Restart"))
            .valign(gtk::Align::Center)
            .build();
        restart_btn.add_css_class("suggested-action");
        restart_btn.connect_clicked(move |_| on_restart());
        let restart_row = adw::ActionRow::builder()
            .title(tr("重启 CorePilot 后切换语言", "Restart CorePilot to change the language"))
            .visible(false)
            .build();
        restart_row.add_suffix(&restart_btn);

        let theme_labels: Vec<&str> = THEMES.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let theme_row = adw::ComboRow::builder()
            .title(tr("颜色主题", "Color theme"))
            .model(&gtk::StringList::new(&theme_labels))
            .build();
        theme_row.add_prefix(&gtk::Image::from_icon_name("applications-graphics-symbolic"));

        let sidebar_pinned = adw::SwitchRow::builder()
            .title(tr("固定显示侧边栏", "Pin the sidebar"))
            .subtitle(tr(
                "缩小窗口时，侧边栏仍与页面并排显示。",
                "Keep the sidebar beside the page when you narrow the window.",
            ))
            .build();
        let animations_row = adw::SwitchRow::builder()
            .title(tr("平滑动画", "Smooth animations"))
            .subtitle(tr(
                "启用界面动画并遵循系统设置。",
                "Enable interface animations following system settings.",
            ))
            .build();

        app_grp.add(&language_row);
        app_grp.add(&restart_row);
        app_grp.add(&theme_row);
        app_grp.add(&sidebar_pinned);
        app_grp.add(&animations_row);
        body.append(&app_grp);

        // Monitoring group
        let mon_grp = adw::PreferencesGroup::builder()
            .title(tr("实时监测", "Monitoring"))
            .build();
        let period_labels: Vec<String> = PERIODS
            .iter()
            .map(|&ms| {
                if ms < 1000 {
                    format!("{:.2} {}", ms as f64 / 1000.0, tr("秒", "s"))
                } else {
                    format!("{} {}", ms / 1000, tr("秒", "s"))
                }
            })
            .collect();
        let period_refs: Vec<&str> = period_labels.iter().map(String::as_str).collect();
        let period_row = adw::ComboRow::builder()
            .title(tr("采样间隔", "Update interval"))
            .model(&gtk::StringList::new(&period_refs))
            .build();
        period_row.add_prefix(&gtk::Image::from_icon_name("preferences-system-time-symbolic"));
        let pause_row = adw::SwitchRow::builder()
            .title(tr("暂停显示", "Pause updates"))
            .subtitle(tr(
                "暂停期间仍会记录数据并更新托盘读数。",
                "Recording and tray readings stay active while updates are paused.",
            ))
            .build();
        let monitor_row = adw::SwitchRow::builder()
            .title(tr("仅监测", "Monitor only"))
            .subtitle(tr(
                "暂停手动调校及自动切换方案，继续监测硬件。",
                "Pause manual changes and automatic switching. Keep monitoring.",
            ))
            .build();
        let safe_row = adw::SwitchRow::builder()
            .title(tr("异常退出后暂停自动切换", "Pause automatic switching after a crash"))
            .build();
        mon_grp.add(&period_row);
        mon_grp.add(&pause_row);
        mon_grp.add(&monitor_row);
        mon_grp.add(&safe_row);
        body.append(&mon_grp);

        // Desktop & Tray group
        let desk_grp = adw::PreferencesGroup::builder()
            .title(tr("桌面与系统托盘", "Desktop & System Tray"))
            .build();
        let notif_row = adw::SwitchRow::builder()
            .title(tr("桌面通知", "Notifications"))
            .build();
        let launch_row = adw::SwitchRow::builder()
            .title(tr("登录时启动 CorePilot", "Start CorePilot at sign-in"))
            .build();
        let icon_labels: Vec<&str> = ICONS.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let icon_row = adw::ComboRow::builder()
            .title(tr("应用托盘图标", "Tray icon"))
            .model(&gtk::StringList::new(&icon_labels))
            .build();
        let power_tray_row = adw::SwitchRow::builder()
            .title(tr("显示电源管理图标", "Show power icon"))
            .build();
        let hide_row = adw::SwitchRow::builder()
            .title(tr("启动时隐藏主窗口", "Hide the main window at startup"))
            .build();
        let tray_row = adw::SwitchRow::builder()
            .title(tr("关闭窗口时最小化到托盘", "Minimize to the tray when closing"))
            .build();
        desk_grp.add(&notif_row);
        desk_grp.add(&launch_row);
        desk_grp.add(&icon_row);
        desk_grp.add(&power_tray_row);
        desk_grp.add(&hide_row);
        desk_grp.add(&tray_row);
        body.append(&desk_grp);

        let page = Self {
            root,
            config: config.clone(),
            sidebar_pinned: sidebar_pinned.clone(),
            paused: paused.clone(),
            pause_row: pause_row.clone(),
            monitor_row: monitor_row.clone(),
            safe_row: safe_row.clone(),
            notif_row: notif_row.clone(),
            launch_row: launch_row.clone(),
            power_tray_row: power_tray_row.clone(),
            hide_row: hide_row.clone(),
            tray_row: tray_row.clone(),
            animations_row: animations_row.clone(),
            language_row: language_row.clone(),
            restart_row: restart_row.clone(),
            theme_row: theme_row.clone(),
            period_row: period_row.clone(),
            icon_row: icon_row.clone(),
            loading: loading.clone(),
        };

        // Wire switch rows
        let bind_switch = |row: &adw::SwitchRow, key: &'static str| {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_change.clone();
            row.connect_active_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                cfg.borrow_mut().insert(key.into(), Value::Bool(r.is_active()));
                if key == "animations"
                    && let Some(st) = gtk::Settings::default()
                {
                    st.set_gtk_enable_animations(r.is_active());
                }
                ch();
            });
        };
        bind_switch(&sidebar_pinned, "sidebar_pinned");
        bind_switch(&animations_row, "animations");
        bind_switch(&monitor_row, "monitor");
        bind_switch(&safe_row, "safe");
        bind_switch(&notif_row, "notifications");
        bind_switch(&power_tray_row, "power_tray");
        bind_switch(&hide_row, "start_hidden");
        bind_switch(&tray_row, "tray");

        {
            let p_flag = paused.clone();
            let ld = loading.clone();
            let ch = on_change.clone();
            pause_row.connect_active_notify(move |r| {
                if !*ld.borrow() {
                    *p_flag.borrow_mut() = r.is_active();
                    ch();
                }
            });
        }
        {
            let ld = loading.clone();
            let ch = on_change.clone();
            let nt = on_notify.clone();
            launch_row.connect_active_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                if let Err(e) = set_autostart(r.is_active()) {
                    nt(&e);
                } else {
                    ch();
                }
            });
        }
        {
            let cfg = config.clone();
            let ld = loading.clone();
            let rr = restart_row.clone();
            let ch = on_change.clone();
            language_row.connect_selected_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                let val = if r.selected() == 1 { "en" } else { "zh" };
                cfg.borrow_mut().insert("language".into(), Value::String(val.into()));
                rr.set_visible(val != language());
                ch();
            });
        }
        {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_change.clone();
            theme_row.connect_selected_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                let key = THEMES.get(r.selected() as usize).map(|t| t.0).unwrap_or("system");
                cfg.borrow_mut().insert("theme".into(), Value::String(key.into()));
                apply_theme(key);
                ch();
            });
        }
        {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_change.clone();
            period_row.connect_selected_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                let ms = PERIODS.get(r.selected() as usize).copied().unwrap_or(1000);
                cfg.borrow_mut().insert("period".into(), Value::from(ms));
                ch();
            });
        }
        {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_change.clone();
            icon_row.connect_selected_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                let key = ICONS.get(r.selected() as usize).map(|t| t.0).unwrap_or("app");
                cfg.borrow_mut().insert("icon".into(), Value::String(key.into()));
                ch();
            });
        }

        page.refresh();
        page
    }

    pub fn refresh(&self) {
        *self.loading.borrow_mut() = true;
        let cfg = self.config.borrow();
        let get_b = |k: &str, d: bool| cfg.get(k).and_then(Value::as_bool).unwrap_or(d);
        self.sidebar_pinned.set_active(get_b("sidebar_pinned", false));
        self.animations_row.set_active(get_b("animations", true));
        self.monitor_row.set_active(get_b("monitor", false));
        self.safe_row.set_active(get_b("safe", true));
        self.notif_row.set_active(get_b("notifications", true));
        self.power_tray_row.set_active(get_b("power_tray", true));
        self.hide_row.set_active(get_b("start_hidden", false));
        self.tray_row.set_active(get_b("tray", false));
        self.launch_row.set_active(autostart_enabled());
        self.pause_row.set_active(*self.paused.borrow());

        let lang = cfg.get("language").and_then(Value::as_str).unwrap_or(language());
        self.language_row.set_selected(if lang == "en" { 1 } else { 0 });
        self.restart_row.set_visible(lang != language());

        let theme = cfg.get("theme").and_then(Value::as_str).unwrap_or("system");
        let t_idx = THEMES.iter().position(|t| t.0 == theme).unwrap_or(0);
        self.theme_row.set_selected(t_idx as u32);
        apply_theme(theme);

        let period = cfg.get("period").and_then(Value::as_u64).unwrap_or(1000);
        let p_idx = PERIODS.iter().position(|&p| p == period).unwrap_or(2);
        self.period_row.set_selected(p_idx as u32);

        let icon = cfg.get("icon").and_then(Value::as_str).unwrap_or("app");
        let i_idx = ICONS.iter().position(|t| t.0 == icon).unwrap_or(0);
        self.icon_row.set_selected(i_idx as u32);
        drop(cfg);
        *self.loading.borrow_mut() = false;
    }

    pub fn toggle_pause(&self) {
        self.pause_row.set_active(!self.pause_row.is_active());
    }
}

pub fn apply_theme(theme: &str) {
    let scheme = match theme {
        "dark" => adw::ColorScheme::ForceDark,
        "light" => adw::ColorScheme::ForceLight,
        _ => adw::ColorScheme::Default,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}
