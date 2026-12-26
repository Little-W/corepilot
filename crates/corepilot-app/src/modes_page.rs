// SPDX-License-Identifier: GPL-3.0-only
//! Performance Profiles Manager and Automatic Switching Rules Editor pages.

use crate::style::{hbox, plan_icon, scrolled_page, vbox};
use corepilot_client::config::default_profiles;
use corepilot_client::i18n::{profile_name, tr};
use corepilot_protocol::snapshot;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

const BUILTINS: &[&str] = &["性能优先", "日常均衡", "安静节能", "电池续航"];

#[derive(Clone)]
pub struct ModesPages {
    pub profiles_root: gtk::ScrolledWindow,
    pub rules_root: gtk::ScrolledWindow,
    config: Rc<RefCell<Map<String, Value>>>,
    profiles_box: gtk::Box,
    rules_box: gtk::Box,
    auto_switch: adw::SwitchRow,
    restore_exit_switch: adw::SwitchRow,
    loading: Rc<RefCell<bool>>,
    on_apply_profile: Rc<dyn Fn(&str)>,
    on_changed: Rc<dyn Fn()>,
    on_notify: Rc<dyn Fn(&str)>,
}

impl ModesPages {
    pub fn new(
        config: Rc<RefCell<Map<String, Value>>>,
        on_apply_profile: impl Fn(&str) + 'static,
        on_changed: impl Fn() + 'static,
        on_notify: impl Fn(&str) + 'static,
        on_capture: impl Fn() + 'static,
    ) -> Self {
        let on_apply_profile = Rc::new(on_apply_profile);
        let on_changed = Rc::new(on_changed);
        let on_notify = Rc::new(on_notify);
        let loading = Rc::new(RefCell::new(false));

        // --- Profiles page ---
        let (profiles_root, p_body) = scrolled_page();
        let top_bar = hbox(10);
        let cap_btn = gtk::Button::with_label(tr("保存当前硬件设置为新方案", "Capture Current Settings as Profile"));
        cap_btn.add_css_class("suggested-action");
        cap_btn.add_css_class("pill");
        cap_btn.connect_clicked(move |_| on_capture());
        top_bar.append(&cap_btn);
        p_body.append(&top_bar);

        let profiles_box = vbox(14);
        p_body.append(&profiles_box);

        // --- Rules page ---
        let (rules_root, r_body) = scrolled_page();
        let r_ctrl = adw::PreferencesGroup::builder()
            .title(tr("自动切换总控", "Automatic Switching"))
            .description(tr(
                "由系统服务每秒按供电方式、程序进程、温度、负载或时段自动切换性能方案。",
                "Evaluated every second by the system service based on power, apps, temperature, load or time.",
            ))
            .build();
        let auto_switch = adw::SwitchRow::builder()
            .title(tr("启用自动切换规则", "Enable automatic switching"))
            .build();
        let restore_exit_switch = adw::SwitchRow::builder()
            .title(tr("匹配程序退出后恢复原设置", "Restore settings when matched app exits"))
            .build();
        r_ctrl.add(&auto_switch);
        r_ctrl.add(&restore_exit_switch);
        r_body.append(&r_ctrl);

        let rules_box = vbox(14);
        r_body.append(&rules_box);

        {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_changed.clone();
            auto_switch.connect_active_notify(move |r| {
                if !*ld.borrow() {
                    let mut c = cfg.borrow_mut();
                    c.insert("auto".into(), Value::Bool(r.is_active()));
                    if r.is_active() {
                        c.insert("auto_paused".into(), Value::Bool(false));
                    }
                    drop(c);
                    ch();
                }
            });
        }
        {
            let cfg = config.clone();
            let ld = loading.clone();
            let ch = on_changed.clone();
            restore_exit_switch.connect_active_notify(move |r| {
                if !*ld.borrow() {
                    cfg.borrow_mut().insert("restore_on_exit".into(), Value::Bool(r.is_active()));
                    ch();
                }
            });
        }

        let pages = Self {
            profiles_root,
            rules_root,
            config,
            profiles_box,
            rules_box,
            auto_switch,
            restore_exit_switch,
            loading,
            on_apply_profile,
            on_changed,
            on_notify,
        };
        pages.refresh("");
        pages
    }

    pub fn capture_dialog(&self, win: &adw::ApplicationWindow, current_settings: &Map<String, Value>) {
        let snap = snapshot(current_settings);
        if snap.is_empty() {
            (self.on_notify)(tr("当前没有可保存的硬件参数。", "No hardware settings available to save."));
            return;
        }
        let dlg = adw::AlertDialog::builder()
            .heading(tr("保存为性能方案", "Save as Performance Profile"))
            .body(tr("输入方案名称（最多 24 个字符）：", "Enter profile name (up to 24 characters):"))
            .build();
        let entry = gtk::Entry::builder()
            .placeholder_text(tr("例如：游戏静音 / 编译全速", "e.g. Gaming / Build"))
            .max_length(24)
            .build();
        dlg.set_extra_child(Some(&entry));
        dlg.add_response("cancel", tr("取消", "Cancel"));
        dlg.add_response("save", tr("保存", "Save"));
        dlg.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dlg.set_default_response(Some("save"));

        let me = self.clone();
        dlg.connect_response(None, move |_, resp| {
            if resp != "save" {
                return;
            }
            let name = entry.text().trim().to_string();
            if name.is_empty() {
                (me.on_notify)(tr("请输入有效的方案名称。", "Enter a valid profile name."));
                return;
            }
            {
                let mut cfg = me.config.borrow_mut();
                let profs = cfg
                    .entry("profiles".to_string())
                    .or_insert_with(|| Value::Object(default_profiles()));
                if let Some(obj) = profs.as_object_mut() {
                    obj.insert(name.clone(), Value::Object(snap.clone()));
                }
            }
            (me.on_changed)();
            me.refresh("");
            (me.on_notify)(tr("方案已保存。", "Profile saved."));
        });
        dlg.present(Some(win));
    }

    pub fn refresh(&self, active_name: &str) {
        *self.loading.borrow_mut() = true;
        let cfg = self.config.borrow();
        let auto_on = cfg.get("auto").and_then(Value::as_bool).unwrap_or(false)
            && !cfg.get("auto_paused").and_then(Value::as_bool).unwrap_or(false);
        self.auto_switch.set_active(auto_on);
        self.restore_exit_switch
            .set_active(cfg.get("restore_on_exit").and_then(Value::as_bool).unwrap_or(true));

        let saved = cfg
            .get("profiles")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(default_profiles);
        let rules = cfg
            .get("rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        drop(cfg);
        *self.loading.borrow_mut() = false;

        // Render profiles
        while let Some(c) = self.profiles_box.first_child() {
            self.profiles_box.remove(&c);
        }
        let saved_names: HashSet<String> = saved.keys().cloned().collect();
        let pgrp = adw::PreferencesGroup::builder()
            .title(tr("已保存的性能方案", "Saved Performance Profiles"))
            .build();
        for (name, val) in &saved {
            let vals = val.as_object().cloned().unwrap_or_default();
            let disp = profile_name(name, &saved_names);
            let mut summary_parts = Vec::new();
            if let Some(p) = vals.get("dell_profile").and_then(Value::as_str) {
                summary_parts.push(format!("AWCC: {p}"));
            }
            if let Some(e) = vals.get("epp").and_then(Value::as_str) {
                summary_parts.push(format!("EPP: {e}"));
            }
            if let Some(pl1) = vals.get("pl1").and_then(Value::as_f64) {
                summary_parts.push(format!("PL1: {pl1:.0} W"));
            }
            if let Some(t) = vals.get("turbo").and_then(Value::as_bool) {
                summary_parts.push(if t { "Turbo On".into() } else { "Turbo Off".into() });
            }
            let row = adw::ActionRow::builder()
                .title(gtk::glib::markup_escape_text(&disp))
                .subtitle(gtk::glib::markup_escape_text(&summary_parts.join(" · ")))
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(plan_icon(name, &vals)));

            let apply_btn = gtk::Button::with_label(if name == active_name {
                tr("当前生效", "Active")
            } else {
                tr("应用", "Apply")
            });
            apply_btn.set_valign(gtk::Align::Center);
            if name == active_name {
                apply_btn.add_css_class("flat");
            } else {
                apply_btn.add_css_class("suggested-action");
            }
            let nm = name.clone();
            let cb = self.on_apply_profile.clone();
            apply_btn.connect_clicked(move |_| cb(&nm));
            row.add_suffix(&apply_btn);

            if !BUILTINS.contains(&name.as_str()) {
                let del_btn = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .valign(gtk::Align::Center)
                    .tooltip_text(tr("删除方案", "Delete profile"))
                    .build();
                del_btn.add_css_class("flat");
                let nm_d = name.clone();
                let me_d = self.clone();
                del_btn.connect_clicked(move |_| {
                    if let Some(obj) = me_d.config.borrow_mut().get_mut("profiles").and_then(Value::as_object_mut) {
                        obj.remove(&nm_d);
                    }
                    (me_d.on_changed)();
                    me_d.refresh("");
                });
                row.add_suffix(&del_btn);
            }
            pgrp.add(&row);
        }
        self.profiles_box.append(&pgrp);

        // Render rules
        while let Some(c) = self.rules_box.first_child() {
            self.rules_box.remove(&c);
        }
        let rgrp = adw::PreferencesGroup::builder()
            .title(&format!("{} ({})", tr("切换规则列表", "Switching Rules"), rules.len()))
            .build();
        for (idx, r) in rules.iter().enumerate() {
            let rname = r
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} {}", tr("规则", "Rule"), idx + 1));
            let target = r.get("profile").and_then(Value::as_str).unwrap_or("");
            let mut conds = Vec::new();
            if let Some(prog) = r.get("program").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                conds.push(format!("{}: {prog}", tr("程序", "App")));
            }
            if let Some(pwr) = r.get("power").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                conds.push(format!("{}: {pwr}", tr("供电", "Power")));
            }
            if let Some(metric) = r.get("metric").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let thr = r.get("above").or_else(|| r.get("below")).map(|v| v.to_string()).unwrap_or_default();
                conds.push(format!("{metric} {thr}"));
            }
            let sub = format!("{} → {}", conds.join(" · "), profile_name(target, &saved_names));
            let enabled = r.get("enabled").and_then(Value::as_bool).unwrap_or(true);

            let row = adw::SwitchRow::builder()
                .title(gtk::glib::markup_escape_text(&rname))
                .subtitle(gtk::glib::markup_escape_text(&sub))
                .active(enabled)
                .build();
            let me_r = self.clone();
            row.connect_active_notify(move |sw| {
                if let Some(arr) = me_r.config.borrow_mut().get_mut("rules").and_then(Value::as_array_mut)
                    && let Some(item) = arr.get_mut(idx).and_then(Value::as_object_mut)
                {
                    item.insert("enabled".into(), json!(sw.is_active()));
                }
                (me_r.on_changed)();
            });
            rgrp.add(&row);
        }
        self.rules_box.append(&rgrp);
    }
}
