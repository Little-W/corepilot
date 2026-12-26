// SPDX-License-Identifier: GPL-3.0-only

use super::{ICON_APP, MenuEntry, Tray};
use corepilot_client::i18n::{profile_name, tr};
use gtk4::{gio, prelude::*};
use serde_json::Value;
use std::rc::Rc;

const BUILT_IN_PROFILES: [&str; 4] = ["性能优先", "日常均衡", "安静节能", "电池续航"];

#[derive(Default)]
pub struct TrayProfiles<'a> {
    /// Profile names in display order, using the original configuration keys.
    pub names: &'a [&'a str],
    pub selected: Option<&'a str>,
    pub title: &'a str,
    pub available: bool,
}

#[derive(Default)]
pub struct MainTrayMenu<'a> {
    pub profiles: TrayProfiles<'a>,
    pub can_capture: bool,
    pub monitor: bool,
    pub pending: bool,
    pub auto_paused: bool,
    pub updates_paused: bool,
    pub recording: bool,
    pub compact: bool,
}

#[derive(Default)]
pub struct PowerTrayMenu<'a> {
    pub profiles: TrayProfiles<'a>,
    /// Supply the current status text when a temporary fan adjustment or recovery is pending.
    pub restore_status: Option<&'a str>,
    pub working: bool,
    pub ac: Option<bool>,
    pub battery: Option<f64>,
}

pub struct TrayNotification<'a> {
    pub text: &'a str,
    pub enabled: bool,
    pub automatic: bool,
    pub alerting: bool,
    pub window_visible: bool,
    pub closing: bool,
}

type Dispatch = Rc<dyn Fn(&str)>;

struct MenuBuilder {
    dispatch: Dispatch,
}

impl MenuBuilder {
    fn action(
        &self,
        label: impl Into<String>,
        command: impl Into<String>,
        enabled: bool,
    ) -> MenuEntry {
        let dispatch = self.dispatch.clone();
        let command = command.into();
        let mut entry = MenuEntry::label(label, enabled);
        entry.action = Some(Rc::new(move || dispatch(&command)));
        entry
    }

    fn profiles(&self, profiles: &TrayProfiles<'_>, custom_only: bool) -> Vec<MenuEntry> {
        let names = profiles
            .names
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        profiles
            .names
            .iter()
            .copied()
            .filter(|name| !custom_only || !BUILT_IN_PROFILES.contains(name))
            .map(|name| {
                self.action(
                    profile_name(name, &names),
                    format!("profile:{name}"),
                    profiles.available,
                )
                .checked(profiles.selected == Some(name))
            })
            .collect()
    }
}

impl Tray {
    /// Publish the main tray menu. The callback receives the command of an enabled item.
    pub fn set_main_menu(&self, state: &MainTrayMenu<'_>, dispatch: impl Fn(&str) + 'static) {
        let menu = MenuBuilder {
            dispatch: Rc::new(dispatch),
        };
        let mut profiles = menu.profiles(&state.profiles, false);
        if state.profiles.selected.is_none_or(str::is_empty) {
            profiles.insert(
                0,
                MenuEntry::label(state.profiles.title, false).checked(true),
            );
        }
        profiles.extend([
            MenuEntry::separator(),
            menu.action(
                tr("保存当前配置为方案", "Save current settings as a profile"),
                "capture-profile",
                state.can_capture,
            ),
        ]);
        self.publish_menu(vec![
            menu.action(tr("打开 CorePilot", "Open CorePilot"), "show", true),
            menu.action(tr("电源快捷面板", "Quick settings"), "quick", true),
            MenuEntry::submenu(tr("性能方案", "Profiles"), true, profiles),
            menu.action(
                tr("暂停自动切换", "Pause automatic switching"),
                "pause-auto",
                !state.monitor && !state.pending,
            )
            .checked(state.auto_paused),
            menu.action(tr("风扇与散热", "Cooling"), "page:cooling", true),
            menu.action(tr("键盘灯效", "Keyboard lighting"), "page:dell", true),
            MenuEntry::separator(),
            menu.action(tr("暂停显示", "Pause updates"), "pause", true)
                .checked(state.updates_paused),
            menu.action(
                if state.recording {
                    tr("停止记录", "Stop recording")
                } else {
                    tr("记录 CSV", "Record readings")
                },
                "record",
                true,
            ),
            menu.action(tr("精简视图", "Compact view"), "compact", true)
                .checked(state.compact),
            menu.action(tr("重置峰值", "Clear peaks"), "reset", true),
            menu.action(tr("偏好设置", "Preferences"), "page:preferences", true),
            MenuEntry::separator(),
            menu.action(tr("退出", "Quit"), "quit", true),
        ]);
    }

    /// Publish the power tray menu and refresh the power source and status tooltip.
    pub fn set_power_menu(&self, state: &PowerTrayMenu<'_>, dispatch: impl Fn(&str) + 'static) {
        let menu = MenuBuilder {
            dispatch: Rc::new(dispatch),
        };
        let status = state.restore_status.unwrap_or(state.profiles.title);
        let mut entries = vec![
            menu.action(tr("电源管理", "Power management"), "quick", true),
            MenuEntry::label(status, false),
        ];
        if state.restore_status.is_some() {
            entries.push(menu.action(tr("恢复原值", "Restore"), "restore", !state.working));
        }
        let custom = menu.profiles(&state.profiles, true);
        if !custom.is_empty() {
            entries.push(MenuEntry::submenu(
                tr("其他方案", "Other profiles"),
                state.profiles.available,
                custom,
            ));
        }
        entries.extend([
            MenuEntry::separator(),
            menu.action(tr("管理性能方案", "Manage profiles"), "page:profiles", true),
            menu.action(tr("风扇与散热", "Cooling"), "page:cooling", true),
            menu.action(tr("打开 CorePilot", "Open CorePilot"), "show", true),
        ]);
        let source = match state.ac {
            Some(true) => tr("已接通电源", "Plugged in"),
            Some(false) => tr("电池供电", "On battery"),
            None => "CorePilot",
        };
        let battery = state.battery.map_or_else(String::new, |battery| {
            format!("  ·  {} {battery:.0}%", tr("电量", "Battery"))
        });
        self.update(&format!("{source}{battery}\n{status}"), None, false);
        self.publish_menu(entries);
    }

    /// Refresh the main tray from a service sample and the application's alert state.
    pub fn update_sample(&self, sample: &Value, icon: &str, alert: bool) {
        let reading = |key| sample.get(key).and_then(Value::as_f64);
        let badge = if icon == "app" { None } else { reading(icon) };
        self.update_badge_readings(
            reading("temp"),
            reading("load"),
            reading("watts"),
            badge,
            alert,
        );
    }

    fn update_badge_readings(
        &self,
        temp: Option<f64>,
        load: Option<f64>,
        watts: Option<f64>,
        badge: Option<f64>,
        alert: bool,
    ) {
        let badge = badge
            .filter(|value| value.is_finite())
            .map(|value| value.round_ties_even() as i32);
        let fmt = |value: Option<f64>, digits: usize| {
            value
                .filter(|value| value.is_finite())
                .map_or_else(|| "—".to_owned(), |value| format!("{value:.digits$}"))
        };
        let tooltip = format!(
            "CorePilot   CPU  {} °C   ·   {}%   ·   {} W",
            fmt(temp, 0),
            fmt(load, 0),
            fmt(watts, 1)
        );
        self.update(&tooltip, badge, alert);
    }

    /// Show the notification using the same routing as the tray and quick settings.
    /// Supply a quick-panel toast callback only while that panel is visible.
    pub fn notify(
        app: &impl IsA<gio::Application>,
        state: &TrayNotification<'_>,
        main_toast: impl FnOnce(&str),
        quick_toast: Option<&dyn Fn(&str)>,
    ) {
        if state.closing {
            return;
        }
        if !state.automatic {
            if !state.alerting
                && let Some(toast) = quick_toast
            {
                toast(state.text);
                return;
            }
            main_toast(state.text);
        }
        if state.enabled && (state.automatic || state.alerting || !state.window_visible) {
            let note = gio::Notification::new("CorePilot");
            note.set_body(Some(state.text));
            if state.automatic {
                note.set_default_action("app.modes");
                app.send_notification(Some("profile-switch"), &note);
            } else {
                note.set_default_action("app.show");
                app.send_notification(None, &note);
            }
        }
    }
}

pub(super) fn icon_for_label(label: &str) -> Option<&'static str> {
    let label = label.to_lowercase();
    [
        (tr("退出", "Quit"), "application-exit"),
        (tr("设置", "settings"), "preferences-system"),
        (tr("暂停", "Pause"), "media-playback-pause"),
        (tr("恢复", "Restore"), "media-playback-start"),
        (tr("方案", "profile"), "preferences-system-performance"),
        (tr("散热", "Cooling"), "fan"),
        (tr("键盘", "Keyboard"), "input-keyboard"),
        (tr("记录", "record"), "document-save"),
        (tr("显示", "updates"), "window-restore"),
        (tr("打开", "Open"), ICON_APP),
        (tr("硬件", "hardware"), "computer"),
    ]
    .into_iter()
    .find_map(|(word, icon)| label.contains(&word.to_lowercase()).then_some(icon))
}
