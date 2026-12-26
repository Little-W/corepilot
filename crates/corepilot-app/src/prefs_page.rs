// SPDX-License-Identifier: GPL-3.0-only
//! Appearance, monitoring interval, desktop integration, and tray preferences page.

use crate::style::{choice_factory, scrolled_page};
use corepilot_client::config::{PERIODS, autostart_enabled, set_autostart};
use corepilot_client::i18n::{language, tr};
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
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
    animations_disabled: Rc<Cell<bool>>,
    restart_btn: gtk::Button,
    tray_group: adw::PreferencesGroup,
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
        let animations_disabled = Rc::new(Cell::new(false));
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
        language_row.add_prefix(&gtk::Image::from_icon_name(
            "preferences-desktop-locale-symbolic",
        ));
        let restart_btn = gtk::Button::builder()
            .label(tr("重新启动", "Restart"))
            .valign(gtk::Align::Center)
            .build();
        restart_btn.add_css_class("suggested-action");
        restart_btn.connect_clicked(move |_| on_restart());
        let restart_row = adw::ActionRow::builder()
            .title(tr(
                "重启 CorePilot 后切换语言",
                "Restart CorePilot to change the language",
            ))
            .visible(false)
            .build();
        restart_row.add_suffix(&restart_btn);

        let theme_labels: Vec<&str> = THEMES.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let theme_row = adw::ComboRow::builder()
            .title(tr("颜色主题", "Color theme"))
            .model(&gtk::StringList::new(&theme_labels))
            .build();
        theme_row.add_prefix(&gtk::Image::from_icon_name(
            "applications-graphics-symbolic",
        ));

        let sidebar_pinned = adw::SwitchRow::builder()
            .title(tr("固定显示侧边栏", "Pin the sidebar"))
            .subtitle(tr(
                "缩小窗口时，侧边栏仍与页面并排显示。",
                "Keep the sidebar beside the page when you narrow the window.",
            ))
            .build();
        let animations_row = adw::SwitchRow::builder()
            .title(tr("平滑动画", "Smooth scrolling"))
            .subtitle(tr(
                "让鼠标滚轮平滑滚动，界面动画遵循系统设置。",
                "Smooth mouse wheel scrolling. Animations follow your system settings.",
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
        let period_labels = [
            tr("0.25 秒", "0.25 seconds"),
            tr("0.5 秒", "0.5 seconds"),
            tr("1 秒", "1 second"),
            tr("2 秒", "2 seconds"),
            tr("5 秒", "5 seconds"),
        ];
        let period_row = adw::ComboRow::builder()
            .title(tr("采样间隔", "Update interval"))
            .model(&gtk::StringList::new(&period_labels))
            .build();
        period_row.add_prefix(&gtk::Image::from_icon_name(
            "preferences-system-time-symbolic",
        ));
        let pause_row = adw::SwitchRow::builder()
            .title(tr("暂停显示", "Pause updates"))
            .subtitle(tr(
                "暂停期间仍会记录数据、检查提醒条件并更新托盘读数。",
                "Recording, alerts and tray readings stay active while updates are paused.",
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
            .title(tr(
                "异常退出后暂停自动切换",
                "Pause automatic switching after a crash",
            ))
            .subtitle(tr(
                "再次启动时保留自动切换设置，待手动恢复后生效。",
                "Your rules stay saved. Resume them when you are ready.",
            ))
            .build();
        mon_grp.add(&period_row);
        mon_grp.add(&pause_row);
        mon_grp.add(&monitor_row);
        mon_grp.add(&safe_row);
        body.append(&mon_grp);

        // Desktop & Tray group
        let desk_grp = adw::PreferencesGroup::builder()
            .title(tr("桌面集成", "Desktop"))
            .build();
        let notif_row = adw::SwitchRow::builder()
            .title(tr("桌面通知", "Notifications"))
            .subtitle(tr(
                "方案自动切换、温度或电量达到提醒条件时显示通知。",
                "Show notifications for automatic profile changes, temperature and battery alerts.",
            ))
            .build();
        let launch_row = adw::SwitchRow::builder()
            .title(tr("登录时启动 CorePilot", "Start CorePilot at sign-in"))
            .subtitle(tr(
                "登录桌面后在后台启动，托盘不可用时显示主窗口。",
                "Run in the background. Show the window if the system tray is unavailable.",
            ))
            .build();
        let on_top = adw::SwitchRow::builder()
            .title(tr("窗口置顶", "Keep on top"))
            .subtitle(tr(
                "请使用桌面环境的窗口菜单设置置顶。",
                "Use your desktop's window menu to keep CorePilot on top.",
            ))
            .sensitive(false)
            .build();
        desk_grp.add(&notif_row);
        desk_grp.add(&launch_row);
        desk_grp.add(&on_top);
        body.append(&desk_grp);

        let tray_group = adw::PreferencesGroup::builder()
            .title(tr("系统托盘", "System tray"))
            .build();
        let icon_labels: Vec<&str> = ICONS.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let icon_row = adw::ComboRow::builder()
            .title(tr("应用托盘图标", "Tray icon"))
            .model(&gtk::StringList::new(&icon_labels))
            .build();
        let power_tray_row = adw::SwitchRow::builder()
            .title(tr("显示电源管理图标", "Show power icon"))
            .subtitle(tr(
                "点击电源管理图标切换性能方案或临时调节风扇。",
                "Click the power icon to switch profiles or adjust the fans.",
            ))
            .build();
        let hide_row = adw::SwitchRow::builder()
            .title(tr("启动时隐藏主窗口", "Hide the main window at startup"))
            .build();
        let tray_row = adw::SwitchRow::builder()
            .title(tr(
                "关闭窗口时最小化到托盘",
                "Minimize to the tray when closing",
            ))
            .build();
        icon_row.add_prefix(&gtk::Image::from_icon_name("computer-symbolic"));
        for row in [&language_row, &theme_row, &period_row, &icon_row] {
            row.set_list_factory(Some(&choice_factory(false)));
        }
        tray_group.add(&icon_row);
        tray_group.add(&power_tray_row);
        tray_group.add(&hide_row);
        tray_group.add(&tray_row);
        body.append(&tray_group);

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
            animations_disabled: animations_disabled.clone(),
            restart_btn,
            tray_group,
        };

        // Wire switch rows
        let bind_switch = |row: &adw::SwitchRow, key: &'static str| {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_change.clone();
            let disabled = animations_disabled.clone();
            row.connect_active_notify(move |r| {
                if *ld.borrow() {
                    return;
                }
                let active = r.is_active();
                if !r.is_sensitive() {
                    let current =
                        cfg.borrow()
                            .get(key)
                            .and_then(Value::as_bool)
                            .unwrap_or(matches!(
                                key,
                                "animations" | "safe" | "notifications" | "power_tray"
                            ));
                    *ld.borrow_mut() = true;
                    r.set_active(current);
                    *ld.borrow_mut() = false;
                    return;
                }
                cfg.borrow_mut().insert(key.into(), Value::Bool(active));
                if key == "animations" {
                    apply_animations(active, &disabled);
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
                if r.is_active() == autostart_enabled() {
                    return;
                }
                if let Err(e) = set_autostart(r.is_active()) {
                    *ld.borrow_mut() = true;
                    r.set_active(autostart_enabled());
                    *ld.borrow_mut() = false;
                    nt(&format!(
                        "{} {e}",
                        tr(
                            "无法更改登录启动设置。",
                            "Could not change startup settings."
                        )
                    ));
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
                cfg.borrow_mut()
                    .insert("language".into(), Value::String(val.into()));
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
                let key = THEMES
                    .get(r.selected() as usize)
                    .map(|t| t.0)
                    .unwrap_or("system");
                cfg.borrow_mut()
                    .insert("theme".into(), Value::String(key.into()));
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
                let key = ICONS
                    .get(r.selected() as usize)
                    .map(|t| t.0)
                    .unwrap_or("app");
                cfg.borrow_mut()
                    .insert("icon".into(), Value::String(key.into()));
                ch();
            });
        }

        page.set_tray_available(true);
        page.refresh();
        page
    }

    pub fn refresh(&self) {
        *self.loading.borrow_mut() = true;
        let cfg = self.config.borrow();
        let get_b = |k: &str, d: bool| cfg.get(k).and_then(Value::as_bool).unwrap_or(d);
        self.sidebar_pinned
            .set_active(get_b("sidebar_pinned", false));
        self.animations_row.set_active(get_b("animations", true));
        self.monitor_row.set_active(get_b("monitor", false));
        self.safe_row.set_active(get_b("safe", true));
        self.notif_row.set_active(get_b("notifications", true));
        self.power_tray_row.set_active(get_b("power_tray", true));
        self.hide_row.set_active(get_b("start_hidden", false));
        self.tray_row.set_active(get_b("tray", false));
        self.launch_row.set_active(autostart_enabled());
        self.pause_row.set_active(*self.paused.borrow());

        let lang = cfg
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or(language());
        self.language_row
            .set_selected(if lang == "en" { 1 } else { 0 });
        self.restart_row.set_visible(lang != language());

        let theme = cfg.get("theme").and_then(Value::as_str).unwrap_or("system");
        let t_idx = THEMES.iter().position(|t| t.0 == theme).unwrap_or(0);
        self.theme_row.set_selected(t_idx as u32);
        apply_theme(theme);
        apply_animations(self.animations_row.is_active(), &self.animations_disabled);

        let period = cfg.get("period").and_then(Value::as_u64).unwrap_or(1000);
        let p_idx = PERIODS.iter().position(|&p| p == period).unwrap_or(2);
        self.period_row.set_selected(p_idx as u32);

        let icon = cfg.get("icon").and_then(Value::as_str).unwrap_or("app");
        let i_idx = ICONS.iter().position(|t| t.0 == icon).unwrap_or(0);
        self.icon_row.set_selected(i_idx as u32);
        drop(cfg);
        *self.loading.borrow_mut() = false;
    }

    pub fn set_busy(&self, busy: bool) {
        self.monitor_row.set_sensitive(!busy);
        self.restart_btn.set_sensitive(!busy);
        self.monitor_row.set_subtitle(if busy {
            tr(
                "请等待参数调整完成后再切换。",
                "Wait for the current change to finish.",
            )
        } else {
            tr(
                "暂停手动调校及自动切换方案，继续监测硬件。",
                "Pause manual changes and automatic switching. Keep monitoring.",
            )
        });
    }

    pub fn set_tray_available(&self, available: bool) {
        self.icon_row.set_sensitive(available);
        self.power_tray_row.set_sensitive(available);
        self.hide_row.set_sensitive(available);
        self.tray_row.set_sensitive(available);
        self.tray_group.set_description(Some(if available {
            tr(
                "托盘不可用时，主窗口会保持可见。",
                "The main window stays visible if the tray is unavailable.",
            )
        } else {
            tr(
                "当前桌面未提供系统托盘，已保留原有设置。",
                "This desktop has no system tray. Your settings are saved.",
            )
        }));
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

fn apply_animations(enabled: bool, disabled: &Cell<bool>) {
    if let Some(settings) = gtk::Settings::default() {
        if enabled {
            if disabled.replace(false) {
                settings.reset_property("gtk-enable-animations");
            }
        } else if !disabled.replace(true) {
            settings.set_gtk_enable_animations(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn children(widget: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> {
        std::iter::successors(widget.first_child(), |child| child.next_sibling())
    }

    fn groups(widget: &gtk::Widget) -> Vec<adw::PreferencesGroup> {
        if let Some(group) = widget.downcast_ref::<adw::PreferencesGroup>() {
            return vec![group.clone()];
        }
        children(widget).flat_map(|child| groups(&child)).collect()
    }

    fn titles(widget: &gtk::Widget) -> Vec<gtk::glib::GString> {
        if let Some(row) = widget.downcast_ref::<adw::PreferencesRow>() {
            return vec![row.title()];
        }
        children(widget).flat_map(|child| titles(&child)).collect()
    }

    #[test]
    fn preferences_group_order_and_states() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            let cfg = Rc::new(RefCell::new(Map::new()));
            let page = PrefsPage::new(cfg.clone(), || {}, |_| {}, || {});
            let sections = groups(page.root.upcast_ref());
            assert_eq!(
                sections
                    .iter()
                    .map(|group| group.title())
                    .collect::<Vec<_>>(),
                [
                    tr("外观", "Appearance"),
                    tr("实时监测", "Monitoring"),
                    tr("桌面集成", "Desktop"),
                    tr("系统托盘", "System tray"),
                ]
            );
            let desktop = titles(sections[2].upcast_ref());
            assert_eq!(
                desktop,
                [
                    tr("桌面通知", "Notifications"),
                    tr("登录时启动 CorePilot", "Start CorePilot at sign-in"),
                    tr("窗口置顶", "Keep on top"),
                ]
            );
            assert_eq!(titles(sections[0].upcast_ref()).len(), 5);
            assert_eq!(titles(sections[1].upcast_ref()).len(), 4);
            assert_eq!(titles(sections[3].upcast_ref()).len(), 4);
            assert_eq!(sections[1].margin_top(), 0);
            assert_eq!(page.period_row.selected(), 2);
            page.period_row.set_selected(1);
            assert_eq!(cfg.borrow()["period"], Value::from(500));
            page.toggle_pause();
            assert!(*page.paused.borrow());
            assert!(!cfg.borrow().contains_key("paused"));
            page.set_busy(true);
            assert!(!page.monitor_row.is_sensitive());
            assert!(!page.restart_btn.is_sensitive());
            page.set_tray_available(false);
            assert!(!page.icon_row.is_sensitive());
            page.set_busy(false);
            page.set_tray_available(true);
            assert!(page.monitor_row.is_sensitive());
            assert!(page.icon_row.is_sensitive());
        });
    }
}
