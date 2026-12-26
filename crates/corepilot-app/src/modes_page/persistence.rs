// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::style::hbox;
use corepilot_automation::{check_integer, check_policy, check_string};
use corepilot_protocol::store_json_atomic;
use gtk::gio;
use std::fs::File;
use std::io::Read;
use std::path::Path;

const LEGACY_AWAKE_PROFILES: &str = "awake_profiles";
const MAX_BACKUP_BYTES: u64 = 8 * 1024 * 1024;

/// Migrate previous screen settings to the profile sleep setting and discard duplicate names.
pub fn normalize_sleep_profiles(cfg: &mut Map<String, Value>) -> bool {
    let legacy = cfg.remove(LEGACY_AWAKE_PROFILES);
    if legacy.is_none() && !cfg.contains_key(SLEEP_INHIBIT_PROFILES) {
        return false;
    }
    let legacy_names = legacy
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let mut seen = HashSet::new();
    let names = sleep_profile_names(cfg)
        .chain(legacy_names)
        .filter(|name| seen.insert(*name))
        .map(|name| Value::String(name.to_owned()))
        .collect();
    let names = Value::Array(names);
    if cfg.get(SLEEP_INHIBIT_PROFILES) != Some(&names) {
        cfg.insert(SLEEP_INHIBIT_PROFILES.into(), names);
        true
    } else {
        legacy.is_some()
    }
}

pub fn compile_switching_policy(
    config: &Map<String, Value>,
    saved: &Map<String, Value>,
) -> Map<String, Value> {
    let target = |key| {
        config
            .get(key)
            .and_then(Value::as_str)
            .filter(|name| saved.contains_key(*name))
    };
    let mut compiled = Vec::new();
    if let Some(profile) = target("alarm") {
        for (metric, min, max, default, _) in ALERTS {
            if flag(config, &format!("{metric}_enabled")) {
                let value = config.get(&format!("{metric}_threshold"));
                let threshold =
                    check_integer(value, min.into(), max.into()).unwrap_or(default.into());
                compiled.push(json!({
                    "name": alert_title(metric), "profile": profile, "metric": metric,
                    "threshold": threshold, "high": metric != "battery",
                    "power": if metric == "battery" { "dc" } else { "any" }, "margin": 3
                }));
            }
        }
    }
    let custom: Vec<_> = if custom_enabled(config) {
        rules(config)
            .into_iter()
            .filter(|rule| {
                rule["enabled"] != false
                    && check_rule(rule).is_ok()
                    && rule["profile"]
                        .as_str()
                        .is_some_and(|name| saved.contains_key(name))
            })
            .collect()
    } else {
        Vec::new()
    };
    let restore = flag(config, "restore_on_exit")
        && custom
            .iter()
            .any(|r| r["program"].as_str().is_some_and(|p| !p.is_empty()));
    let fallback = if custom.is_empty() {
        ""
    } else {
        target("fallback")
            .or_else(|| {
                (!config.contains_key("fallback"))
                    .then(|| target("default"))
                    .flatten()
            })
            .unwrap_or("")
    };
    compiled.extend(custom);
    if flag(config, "switch") {
        for (power, name) in [
            ("ac", tr("接通电源", "Plugged in")),
            ("dc", tr("使用电池", "On battery")),
        ] {
            if let Some(profile) = target(power) {
                compiled.push(json!({"name": name, "power": power, "profile": profile}));
            }
        }
    }
    let profiles: Map<_, _> = compiled
        .iter()
        .filter_map(|rule| rule["profile"].as_str())
        .chain(std::iter::once(fallback))
        .filter_map(|name| saved.get(name).map(|v| (name.to_owned(), v.clone())))
        .collect();
    let enabled = !profiles.is_empty() && !flag(config, "monitor") && !flag(config, "auto_paused");
    let mut policy = Map::new();
    policy.insert("enabled".into(), json!(enabled));
    policy.insert("rules".into(), json!(compiled));
    policy.insert("profiles".into(), json!(profiles));
    policy.insert("fallback".into(), json!(fallback));
    if restore && fallback.is_empty() {
        policy.insert("restore_on_exit".into(), json!(true));
    }
    policy
}

fn valid_name(text: &str) -> Result<String, String> {
    let name = text.trim();
    check_string(Some(&json!(name)), 24, false).map_err(|_| {
        tr(
            "请输入有效的方案名称（最多 24 个字符）。",
            "Enter a valid profile name of up to 24 characters.",
        )
        .to_string()
    })?;
    if matches!(
        name,
        "保持当前参数" | "选择性能方案" | "Keep current settings" | "Select a profile"
    ) {
        return Err(tr("请使用其他方案名称。", "Choose another profile name.").into());
    }
    Ok(name.into())
}

pub(super) fn new_name(text: &str, saved: &Map<String, Value>) -> Result<String, String> {
    let name = valid_name(text)?;
    if saved.contains_key(&name)
        || saved.keys().any(|key| display_name(key, saved) == name)
        || saved.contains_key(&display_name(&name, saved))
    {
        return Err(tr(
            "该名称已被使用，请填写其他方案名称。",
            "That name is taken. Enter a different name.",
        )
        .into());
    }
    Ok(name)
}

pub(super) fn validate_profile(profile: &Map<String, Value>) -> Result<(), String> {
    if profile.is_empty() {
        return Err(tr("请选择要保存的项目。", "Select settings to save.").into());
    }
    corepilot_hw::controller::validate(profile)?;
    for (low, high, message) in [
        (
            "pl1",
            "pl2",
            tr(
                "持续功耗 PL1 不得高于短时功耗 PL2。",
                "PL1 cannot exceed PL2.",
            ),
        ),
        (
            "mmio_pl1",
            "mmio_pl2",
            tr(
                "MMIO 持续功耗不得高于短时功耗。",
                "MMIO PL1 cannot exceed MMIO PL2.",
            ),
        ),
        (
            "ring_min",
            "ring_max",
            tr(
                "缓存最低倍率不得高于最高倍率。",
                "The minimum cache ratio cannot exceed the maximum ratio.",
            ),
        ),
        (
            "min_perf_pct",
            "max_perf_pct",
            tr(
                "最低性能不得超过最高性能。",
                "Minimum performance cannot exceed maximum performance.",
            ),
        ),
    ] {
        if let (Some(lo), Some(hi)) = (
            profile.get(low).and_then(Value::as_f64),
            profile.get(high).and_then(Value::as_f64),
        ) && lo > hi
        {
            return Err(message.into());
        }
    }
    Ok(())
}

pub(super) fn remove_linked_thermal(
    values: &mut Map<String, Value>,
    settings: &Map<String, Value>,
) {
    if flag(settings, "dell_linked") && values.contains_key("dell_profile") {
        values.remove("dell_thermal");
    }
}

impl Modes {
    pub(super) fn complete_default_profiles(&self, settings: &Map<String, Value>) -> bool {
        let writable = snapshot(settings);
        if !["dell_profile", "dell_fan_cpu", "dell_fan_gpu"]
            .into_iter()
            .all(|key| writable.contains_key(key))
        {
            return false;
        }
        let Some(choices) = settings
            .get("dell_profile_choices")
            .and_then(Value::as_array)
        else {
            return false;
        };
        let defaults = default_profiles();
        let mut cfg = self.config.borrow_mut();
        let mut profiles = saved_profiles(&cfg);
        let mut changed = false;
        for (name, mode) in [
            ("性能优先", "performance"),
            ("日常均衡", "balanced"),
            ("安静节能", "balanced"),
            ("电池续航", "balanced"),
        ] {
            if profiles.get(name) == defaults.get(name)
                && choices.iter().any(|choice| choice.as_str() == Some(mode))
                && let Some(profile) = profiles.get_mut(name).and_then(Value::as_object_mut)
            {
                let boost = if mode == "performance" { 100 } else { 0 };
                profile.insert("dell_profile".into(), json!(mode));
                profile.insert("dell_fan_cpu".into(), json!(boost));
                profile.insert("dell_fan_gpu".into(), json!(boost));
                changed = true;
            }
        }
        if changed {
            cfg.insert("profiles".into(), Value::Object(profiles));
        }
        changed
    }

    pub(super) fn save_dialog(
        self: &Rc<Self>,
        parent: &impl IsA<gtk::Widget>,
        values: Map<String, Value>,
        active: bool,
        temporary_fans: bool,
    ) {
        let saved = saved_profiles(&self.config.borrow());
        let dialog = adw::AlertDialog::builder()
            .heading(if active {
                tr("保存当前配置为方案", "Save current settings as a profile")
            } else {
                tr("将编辑后的参数保存为方案", "Save edits to a profile")
            })
            .default_response("save")
            .close_response("cancel")
            .build();
        let hint = if temporary_fans {
            tr(
                "风扇增强将保存临时调节前的数值。",
                "Fan settings use the values from before temporary adjustments.",
            )
        } else {
            ""
        };
        let body = vbox(8);
        let selector = hbox(0);
        selector.add_css_class("linked");
        selector.set_halign(gtk::Align::Center);
        let new = gtk::ToggleButton::with_label(tr("新建方案", "New profile"));
        let replace = gtk::ToggleButton::with_label(tr("覆盖已有方案", "Replace existing"));
        replace.set_group(Some(&new));
        new.set_active(true);
        selector.append(&new);
        selector.append(&replace);
        selector.set_visible(!saved.is_empty());
        body.append(&selector);
        let entry = gtk::Entry::builder()
            .max_length(24)
            .activates_default(true)
            .placeholder_text(tr(
                "方案名称（最多 24 个字符）",
                "Profile name (up to 24 characters)",
            ))
            .build();
        body.append(&entry);
        let names: Vec<_> = saved.keys().cloned().collect();
        let labels: Vec<_> = names
            .iter()
            .map(|name| display_name(name, &saved))
            .collect();
        let refs: Vec<_> = labels.iter().map(String::as_str).collect();
        let picked = names
            .iter()
            .position(|s| s == &self.selection.borrow().0)
            .unwrap_or(0);
        let target = combo(
            tr("要覆盖的方案", "Profile to replace"),
            &refs,
            picked as u32,
        );
        let target_group = adw::PreferencesGroup::new();
        target_group.add(&target);
        target_group.set_visible(false);
        body.append(&target_group);
        let sleep_group = adw::PreferencesGroup::new();
        let sleep_inhibit = sleep_inhibit_switch();
        sleep_group.add(&sleep_inhibit);
        body.append(&sleep_group);
        let refresh_sleep = {
            let weak = Rc::downgrade(self);
            let sleep_inhibit = sleep_inhibit.downgrade();
            let replace = replace.downgrade();
            let target = target.downgrade();
            let names = names.clone();
            Rc::new(move || {
                let (Some(page), Some(setting), Some(replace), Some(target)) = (
                    weak.upgrade(),
                    sleep_inhibit.upgrade(),
                    replace.upgrade(),
                    target.upgrade(),
                ) else {
                    return;
                };
                let active = replace.is_active()
                    && names
                        .get(target.selected() as usize)
                        .is_some_and(|name| sleep_inhibit_enabled(&page.config.borrow(), name));
                setting.set_active(active);
            })
        };
        let update = refresh_sleep.clone();
        replace.connect_toggled(move |_| update());
        target.connect_selected_notify(move |_| refresh_sleep());
        dialog.set_extra_child(Some(&body));
        dialog.add_response("cancel", tr("取消", "Cancel"));
        dialog.add_response("save", tr("保存", "Save"));
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        let validator = {
            let dialog = dialog.downgrade();
            let entry = entry.downgrade();
            let replace = replace.downgrade();
            let group = target_group.downgrade();
            let saved = saved.clone();
            Rc::new(move || {
                let (Some(dialog), Some(entry), Some(replace), Some(group)) = (
                    dialog.upgrade(),
                    entry.upgrade(),
                    replace.upgrade(),
                    group.upgrade(),
                ) else {
                    return;
                };
                let overwrite = replace.is_active();
                entry.set_visible(!overwrite);
                group.set_visible(overwrite);
                dialog.set_response_label(
                    "save",
                    if overwrite {
                        tr("继续", "Continue")
                    } else {
                        tr("保存", "Save")
                    },
                );
                let result = new_name(&entry.text(), &saved);
                dialog.set_response_enabled("save", overwrite || result.is_ok());
                let error = result.err();
                dialog.set_body(if overwrite || entry.text().trim().is_empty() {
                    hint
                } else {
                    error.as_deref().unwrap_or(hint)
                });
            })
        };
        let validate = validator.clone();
        entry.connect_changed(move |_| validate());
        let validate = validator.clone();
        replace.connect_toggled(move |_| validate());
        validator();
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("save"), move |_, _| {
            let Some(page) = weak.upgrade() else { return };
            let current = saved_profiles(&page.config.borrow());
            let inhibit_sleep = sleep_inhibit.is_active();
            if replace.is_active() {
                let Some(name) = names.get(target.selected() as usize).cloned() else {
                    return;
                };
                let Some(previous) = current.get(&name).cloned() else {
                    return;
                };
                let label = display_name(&name, &current);
                let detail = if is_english() {
                    format!("Replace all settings in “{label}”?")
                } else {
                    format!("将替换「{label}」中的全部设置。")
                };
                let values = values.clone();
                let weak = Rc::downgrade(&page);
                confirm(
                    &page.profiles_root,
                    tr("覆盖已有方案？", "Replace profile?"),
                    &detail,
                    tr("覆盖", "Replace"),
                    true,
                    move || {
                        if let Some(page) = weak.upgrade() {
                            page.store_profile(
                                &name,
                                values.clone(),
                                Some((&name, &previous)),
                                active,
                                inhibit_sleep,
                            );
                        }
                    },
                );
            } else {
                match new_name(&entry.text(), &current) {
                    Ok(name) => {
                        page.store_profile(&name, values.clone(), None, active, inhibit_sleep);
                    }
                    Err(error) => (page.notify)(&error),
                }
            }
        });
        dialog.present(Some(parent));
    }

    pub(super) fn store_profile(
        self: &Rc<Self>,
        name: &str,
        values: Map<String, Value>,
        original: Option<(&str, &Value)>,
        active: bool,
        inhibit_sleep: bool,
    ) -> bool {
        if let Err(error) = validate_profile(&values) {
            (self.notify)(&error);
            return false;
        }
        let mut cfg = self.config.borrow_mut();
        let mut saved = saved_profiles(&cfg);
        if let Some((old, expected)) = original
            && saved.get(old) != Some(expected)
        {
            drop(cfg);
            (self.notify)(tr(
                "方案已变化，请重新选择。",
                "The profile changed. Select it again.",
            ));
            return false;
        }
        if original.is_none_or(|(old, _)| old != name)
            && let Err(error) = new_name(name, &saved)
        {
            drop(cfg);
            (self.notify)(&error);
            return false;
        }
        if let Some((old, _)) = original
            && old != name
        {
            saved.remove(old);
            update_references(&mut cfg, old, Some(name));
            if self.selection.borrow().0 == old {
                self.selection.borrow_mut().0 = name.into();
            }
        }
        if active {
            cfg.insert("selected_profile".into(), json!(name));
            cfg.insert("selected_context".into(), json!(values));
            self.selection.replace((name.into(), true));
        }
        set_sleep_inhibit(&mut cfg, name, inhibit_sleep);
        saved.insert(name.into(), Value::Object(values));
        cfg.insert("profiles".into(), Value::Object(saved));
        drop(cfg);
        self.changed(tr("方案已保存", "Profile saved"));
        true
    }

    pub(super) fn rename_dialog(self: &Rc<Self>, original: &str) {
        let saved = saved_profiles(&self.config.borrow());
        let label = display_name(original, &saved);
        let dialog = adw::AlertDialog::builder()
            .heading(tr("重命名方案", "Rename profile"))
            .default_response("save")
            .close_response("cancel")
            .build();
        let entry = gtk::Entry::builder()
            .max_length(24)
            .text(&label)
            .activates_default(true)
            .build();
        dialog.set_extra_child(Some(&entry));
        dialog.add_response("cancel", tr("取消", "Cancel"));
        dialog.add_response("save", tr("保存", "Save"));
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("save", false);
        let dlg = dialog.downgrade();
        entry.connect_changed(move |entry| {
            if let Some(dialog) = dlg.upgrade() {
                let result = new_name(&entry.text(), &saved);
                dialog.set_response_enabled("save", result.is_ok());
                dialog.set_body(&result.err().unwrap_or_default());
            }
        });
        let weak = Rc::downgrade(self);
        let original = original.to_owned();
        dialog.connect_response(Some("save"), move |_, _| {
            let Some(page) = weak.upgrade() else { return };
            let mut cfg = page.config.borrow_mut();
            let mut saved = saved_profiles(&cfg);
            let Ok(name) = new_name(&entry.text(), &saved) else {
                return;
            };
            let Some(values) = saved.remove(&original) else {
                return;
            };
            saved.insert(name.clone(), values);
            update_references(&mut cfg, &original, Some(&name));
            cfg.insert("profiles".into(), json!(saved));
            drop(cfg);
            if page.selection.borrow().0 == original {
                page.selection.borrow_mut().0 = name;
            }
            page.changed(tr("方案已重命名", "Profile renamed"));
        });
        dialog.present(Some(&self.profiles_root));
    }

    pub(super) fn delete_profile(self: &Rc<Self>, name: &str) {
        let label = display_name(name, &saved_profiles(&self.config.borrow()));
        let detail = if is_english() {
            format!("Delete “{label}” and all rules that use it.")
        } else {
            format!("将删除「{label}」及引用它的切换规则。")
        };
        let weak = Rc::downgrade(self);
        let name = name.to_owned();
        confirm(
            &self.profiles_root,
            tr("删除方案？", "Delete profile?"),
            &detail,
            tr("删除", "Delete"),
            true,
            move || {
                let Some(page) = weak.upgrade() else { return };
                let mut cfg = page.config.borrow_mut();
                let mut saved = saved_profiles(&cfg);
                let paused = active_references(&cfg, &saved, [name.as_str()]);
                if saved.remove(&name).is_none() {
                    return;
                }
                update_references(&mut cfg, &name, None);
                if !rules(&cfg).iter().any(|r| r["enabled"] != false) {
                    cfg.insert("rules_enabled".into(), json!(false));
                }
                if !["ac", "dc"].iter().any(|k| {
                    cfg.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|p| saved.contains_key(p))
                }) {
                    cfg.insert("switch".into(), json!(false));
                }
                if paused {
                    cfg.insert("auto_paused".into(), json!(true));
                }
                cfg.insert("profiles".into(), json!(saved));
                drop(cfg);
                if page.selection.borrow().0 == name {
                    page.selection.replace((String::new(), false));
                }
                page.changed(if paused {
                    tr(
                        "方案已删除，自动切换已暂停。",
                        "Profile deleted. Automatic switching paused.",
                    )
                } else {
                    tr("方案已删除", "Profile deleted")
                });
            },
        );
    }

    pub(super) fn export_profiles(self: &Rc<Self>, name: Option<&str>) {
        let cfg = self.config.borrow();
        let saved = saved_profiles(&cfg);
        let (data, filename) = if let Some(name) = name {
            let Some(data) = single_profile_backup(&cfg, &saved, name) else {
                return;
            };
            (data, "CorePilot-profile.json")
        } else {
            (Value::Object(backup(&cfg, &saved)), "CorePilot-backup.json")
        };
        let dialog = file_dialog(tr("导出性能方案", "Export profiles"));
        dialog.set_initial_name(Some(filename));
        let parent = window(&self.profiles_root);
        let weak = Rc::downgrade(self);
        dialog.save(parent.as_ref(), gio::Cancellable::NONE, move |result| {
            let Some(page) = weak.upgrade() else { return };
            page.file_result(result, |path| {
                store_json_atomic(path, &data).map_err(|e| e.to_string())?;
                let filename = path.file_name().unwrap_or_default().to_string_lossy();
                (page.notify)(&format!("{}{filename}", tr("已导出至 ", "Exported to ")));
                Ok(())
            });
        });
    }

    pub(super) fn import_profiles(self: &Rc<Self>) {
        let dialog = file_dialog(tr("导入性能方案", "Import profiles"));
        let parent = window(&self.profiles_root);
        let weak = Rc::downgrade(self);
        dialog.open(parent.as_ref(), gio::Cancellable::NONE, move |result| {
            if let Some(page) = weak.upgrade() {
                page.file_result(result, |path| page.preview_import(read_backup(path)?));
            }
        });
    }

    fn file_result(
        &self,
        result: Result<gio::File, gtk::glib::Error>,
        selected: impl FnOnce(&Path) -> Result<(), String>,
    ) {
        match result {
            Ok(file) => {
                let result = file
                    .path()
                    .ok_or_else(|| tr("请选择本地文件。", "Select a local file.").into())
                    .and_then(|path| selected(&path));
                if let Err(e) = result {
                    (self.notify)(&e);
                }
            }
            Err(e)
                if e.matches(gtk::DialogError::Dismissed)
                    || e.matches(gtk::DialogError::Cancelled) => {}
            Err(e) => (self.notify)(&e.to_string()),
        }
    }

    fn preview_import(self: &Rc<Self>, data: Map<String, Value>) -> Result<(), String> {
        let incoming = saved_profiles(&data);
        let complete = data.contains_key("rules");
        let old = saved_profiles(&self.config.borrow());
        let count = incoming
            .keys()
            .filter(|name| old.contains_key(*name))
            .count();
        let total = incoming.len();
        let rule_count = rules(&data).len();
        let detail = match (complete, is_english()) {
            (true, true) => format!(
                "Import {total} profiles and {rule_count} rules? This replaces all profiles, rules and alerts and pauses automatic switching."
            ),
            (true, false) => format!(
                "备份包含 {total} 个方案和 {rule_count} 条规则。导入后会替换全部方案、规则和提醒设置，并暂停自动切换。"
            ),
            (false, true) => format!(
                "Import {total} profiles? This will replace {count} existing profiles with matching names."
            ),
            (false, false) => format!("将导入 {total} 个方案，覆盖 {count} 个同名方案。"),
        };
        let weak = Rc::downgrade(self);
        confirm(
            &self.profiles_root,
            tr("导入性能方案？", "Import profiles?"),
            &detail,
            tr("导入", "Import"),
            complete || count > 0,
            move || {
                let Some(page) = weak.upgrade() else { return };
                let mut cfg = page.config.borrow_mut();
                let mut saved = saved_profiles(&cfg);
                let paused = complete
                    || active_references(&cfg, &saved, incoming.keys().map(String::as_str));
                if complete {
                    saved.clear();
                    cfg.extend(data.clone());
                    cfg.remove("default");
                    cfg.remove("auto");
                    page.alerted.borrow_mut().clear();
                } else {
                    merge_sleep_inhibit_profiles(&mut cfg, &data, &incoming);
                }
                saved.extend(incoming.clone());
                if cfg
                    .get("selected_profile")
                    .and_then(Value::as_str)
                    .is_some_and(|name| !saved.contains_key(name))
                {
                    cfg.remove("selected_profile");
                    cfg.remove("selected_context");
                }
                if !saved.contains_key(&page.selection.borrow().0) {
                    page.selection.replace((String::new(), false));
                }
                cfg.insert("profiles".into(), json!(saved));
                if paused {
                    cfg.insert("auto_paused".into(), json!(true));
                }
                drop(cfg);
                page.changed(if paused {
                    tr(
                        "已导入方案，请检查后恢复自动切换。",
                        "Profiles imported. Check your rules before resuming automatic switching.",
                    )
                } else {
                    tr("已导入方案", "Profiles imported")
                });
            },
        );
        Ok(())
    }
}

fn update_references(cfg: &mut Map<String, Value>, old: &str, name: Option<&str>) {
    for key in TARGETS.into_iter().chain(["default", "selected_profile"]) {
        if cfg.get(key).and_then(Value::as_str) == Some(old) {
            if let Some(name) = name {
                cfg.insert(key.into(), json!(name));
            } else {
                cfg.remove(key);
                if key == "selected_profile" {
                    cfg.remove("selected_context");
                }
            }
        }
    }
    if let Some(rules) = cfg.get_mut("rules").and_then(Value::as_array_mut) {
        if let Some(name) = name {
            for rule in rules.iter_mut().filter(|r| r["profile"] == old) {
                rule["profile"] = json!(name);
            }
        } else {
            rules.retain(|r| r["profile"] != old);
        }
    }
    if let Some(list) = cfg
        .get_mut(SLEEP_INHIBIT_PROFILES)
        .and_then(Value::as_array_mut)
    {
        if let Some(name) = name {
            for value in list.iter_mut().filter(|v| **v == old) {
                *value = json!(name);
            }
        } else {
            list.retain(|v| *v != old);
        }
    }
}

fn active_references<'a>(
    cfg: &Map<String, Value>,
    profiles: &Map<String, Value>,
    names: impl IntoIterator<Item = &'a str>,
) -> bool {
    let policy = compile_switching_policy(cfg, profiles);
    flag(&policy, "enabled")
        && names
            .into_iter()
            .any(|name| policy["profiles"].get(name).is_some())
}

fn single_profile_backup(
    cfg: &Map<String, Value>,
    saved: &Map<String, Value>,
    name: &str,
) -> Option<Value> {
    let profile = saved.get(name)?;
    let mut data = Map::from_iter([("profiles".into(), json!({name: profile}))]);
    let sleep_inhibit = if sleep_inhibit_enabled(cfg, name) {
        json!([name])
    } else {
        json!([])
    };
    data.insert(SLEEP_INHIBIT_PROFILES.into(), sleep_inhibit);
    Some(Value::Object(data))
}

fn merge_sleep_inhibit_profiles(
    cfg: &mut Map<String, Value>,
    data: &Map<String, Value>,
    incoming: &Map<String, Value>,
) {
    let names: Vec<_> = sleep_profile_names(cfg)
        .filter(|name| !incoming.contains_key(*name))
        .chain(sleep_profile_names(data))
        .map(str::to_owned)
        .collect();
    cfg.insert(SLEEP_INHIBIT_PROFILES.into(), json!(names));
}

fn backup(cfg: &Map<String, Value>, profiles: &Map<String, Value>) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert("profiles".into(), json!(profiles));
    result.insert("rules".into(), json!(rules(cfg)));
    for key in TARGETS {
        let value = cfg
            .get(key)
            .or_else(|| {
                if key == "fallback" {
                    cfg.get("default")
                } else {
                    None
                }
            })
            .and_then(Value::as_str)
            .filter(|name| profiles.contains_key(*name))
            .unwrap_or("");
        result.insert(key.into(), json!(value));
    }
    for key in ["switch", "restore_on_exit"] {
        result.insert(key.into(), json!(flag(cfg, key)));
    }
    result.insert("rules_enabled".into(), json!(custom_enabled(cfg)));
    let names: Vec<_> = sleep_profile_names(cfg)
        .filter(|name| profiles.contains_key(*name))
        .collect();
    result.insert(SLEEP_INHIBIT_PROFILES.into(), json!(names));
    for (key, min, max, default, _) in ALERTS {
        let enabled = format!("{key}_enabled");
        let threshold = format!("{key}_threshold");
        let value =
            check_integer(cfg.get(&threshold), min.into(), max.into()).unwrap_or(default.into());
        result.insert(enabled.clone(), json!(flag(cfg, &enabled)));
        result.insert(threshold, json!(value));
    }
    result
}

fn read_backup(path: &Path) -> Result<Map<String, Value>, String> {
    let mut buf = Vec::new();
    File::open(path)
        .and_then(|f| f.take(MAX_BACKUP_BYTES + 1).read_to_end(&mut buf))
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > MAX_BACKUP_BYTES {
        return Err(tr("文件大小超过 8 MiB。", "File exceeds 8 MiB.").into());
    }
    validate_backup(serde_json::from_slice(&buf).map_err(|e| e.to_string())?)
}

fn validate_backup(data: Value) -> Result<Map<String, Value>, String> {
    let mut data = data.as_object().cloned().ok_or_else(invalid_backup)?;
    let saved = data
        .get("profiles")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(invalid_backup)?;
    for (name, values) in &saved {
        if valid_name(name)? != *name {
            return Err(invalid_backup());
        }
        validate_profile(values.as_object().ok_or_else(invalid_backup)?)?;
    }
    for key in [SLEEP_INHIBIT_PROFILES, LEGACY_AWAKE_PROFILES] {
        if let Some(list) = data.get(key) {
            validate_profile_names(list, &saved)?;
        }
    }
    if data.keys().all(|key| {
        matches!(
            key.as_str(),
            "profiles" | SLEEP_INHIBIT_PROFILES | LEGACY_AWAKE_PROFILES
        )
    }) {
        if saved.is_empty() {
            return Err(invalid_backup());
        }
        normalize_sleep_profiles(&mut data);
        return Ok(data);
    }
    data.entry("restore_on_exit").or_insert(json!(false));
    data.entry(SLEEP_INHIBIT_PROFILES).or_insert(json!([]));
    let template = backup(&Map::new(), &Map::new());
    let legacy_len = usize::from(data.contains_key(LEGACY_AWAKE_PROFILES));
    if data.len() != template.len() + legacy_len
        || template.iter().any(|(key, value)| {
            data.get(key)
                .is_none_or(|v| std::mem::discriminant(v) != std::mem::discriminant(value))
        })
    {
        return Err(invalid_backup());
    }
    for key in TARGETS {
        let value = data[key].as_str().unwrap_or_default();
        if !value.is_empty() && !saved.contains_key(value) {
            return Err(invalid_backup());
        }
    }
    for (key, min, max, _, _) in ALERTS {
        check_integer(
            data.get(&format!("{key}_threshold")),
            min.into(),
            max.into(),
        )?;
    }
    let rules = rules(&data);
    if rules.len() > MAX_RULES {
        return Err(invalid_backup());
    }
    for rule in rules {
        check_rule(&rule)?;
        if !saved.contains_key(rule["profile"].as_str().unwrap_or_default()) {
            return Err(invalid_backup());
        }
    }
    check_policy(
        &Value::Object(compile_switching_policy(&data, &saved)),
        validate_profile,
    )?;
    normalize_sleep_profiles(&mut data);
    Ok(data)
}

fn validate_profile_names(list: &Value, profiles: &Map<String, Value>) -> Result<(), String> {
    let list = list.as_array().ok_or_else(invalid_backup)?;
    if list.iter().any(|value| {
        value
            .as_str()
            .is_none_or(|name| !profiles.contains_key(name))
    }) {
        return Err(invalid_backup());
    }
    Ok(())
}

fn invalid_backup() -> String {
    tr(
        "请选择包含有效性能方案的 JSON 文件。",
        "Select a JSON file containing valid performance profiles.",
    )
    .into()
}

fn file_dialog(title: &str) -> gtk::FileDialog {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("JSON"));
    filter.add_pattern("*.json");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    gtk::FileDialog::builder()
        .title(title)
        .filters(&filters)
        .default_filter(&filter)
        .build()
}

pub(super) fn window(widget: &impl IsA<gtk::Widget>) -> Option<gtk::Window> {
    widget.root().and_downcast::<gtk::Window>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_respects_priority_and_service_schema() {
        let saved = default_profiles();
        let cfg = json!({
            "alarm": "安静节能", "temp_enabled": true, "rules_enabled": true,
            "switch": true, "ac": "日常均衡", "restore_on_exit": true,
            "rules": [{"profile": "性能优先", "program": "game.exe"}, {"profile": "日常均衡", "power": "dc", "enabled": false}]
        });
        let mut cfg = cfg.as_object().unwrap().clone();
        let policy = Value::Object(compile_switching_policy(&cfg, &saved));
        check_policy(&policy, validate_profile).unwrap();
        assert_eq!(policy["rules"].as_array().unwrap().len(), 3);
        assert_eq!(policy["rules"][0]["metric"], "temp");
        assert_eq!(policy["rules"][1]["program"], "game.exe");
        assert_eq!(policy["rules"][2]["power"], "ac");
        assert_eq!(policy["restore_on_exit"], true);
        cfg.insert("monitor".into(), json!(true));
        assert_eq!(compile_switching_policy(&cfg, &saved)["enabled"], false);
    }

    #[test]
    fn normalizes_sleep_profiles_only_when_needed() {
        let mut cfg = Map::new();
        assert!(!normalize_sleep_profiles(&mut cfg));
        assert!(cfg.is_empty());
        cfg.insert(
            SLEEP_INHIBIT_PROFILES.into(),
            json!(["Game", "Game", false]),
        );
        cfg.insert(
            LEGACY_AWAKE_PROFILES.into(),
            json!(["Game", "Work", "Work"]),
        );
        cfg.insert("theme".into(), json!("dark"));
        assert!(normalize_sleep_profiles(&mut cfg));
        assert_eq!(cfg[SLEEP_INHIBIT_PROFILES], json!(["Game", "Work"]));
        assert_eq!(cfg["theme"], "dark");
        assert!(!cfg.contains_key(LEGACY_AWAKE_PROFILES));
        assert!(!normalize_sleep_profiles(&mut cfg));
        cfg.insert(LEGACY_AWAKE_PROFILES.into(), json!(["Work"]));
        assert!(normalize_sleep_profiles(&mut cfg));
        assert_eq!(cfg[SLEEP_INHIBIT_PROFILES], json!(["Game", "Work"]));
        assert!(!normalize_sleep_profiles(&mut cfg));
    }

    #[test]
    fn sleep_inhibit_backup_compatibility() {
        let cfg = json!({
            "profiles": {"Game": {"turbo": true}, "Work": {"turbo": false}},
            "sleep_inhibit_profiles": ["Game", "Work"],
            "awake_profiles": ["Work"],
            "rules_enabled": true,
            "rules": [{"profile": "Game", "power": "ac"}]
        });
        let cfg = cfg.as_object().unwrap();
        let saved = saved_profiles(cfg);
        let policy = compile_switching_policy(cfg, &saved);
        assert_eq!(policy["profiles"]["Game"], json!({"turbo": true}));
        assert!(!policy.contains_key(SLEEP_INHIBIT_PROFILES));

        let full = backup(cfg, &saved);
        assert_eq!(validate_backup(json!(full)).unwrap(), full);
        assert_eq!(full[SLEEP_INHIBIT_PROFILES], json!(["Game", "Work"]));
        assert!(!full.contains_key(LEGACY_AWAKE_PROFILES));
        let mut legacy_full = full.clone();
        legacy_full.remove(SLEEP_INHIBIT_PROFILES);
        legacy_full.insert(LEGACY_AWAKE_PROFILES.into(), json!(["Work", "Work"]));
        let migrated = validate_backup(json!(legacy_full)).unwrap();
        assert_eq!(migrated[SLEEP_INHIBIT_PROFILES], json!(["Work"]));
        assert!(!migrated.contains_key(LEGACY_AWAKE_PROFILES));

        legacy_full.insert(
            SLEEP_INHIBIT_PROFILES.into(),
            json!(["Game", "Work", "Game"]),
        );
        let migrated = validate_backup(json!(legacy_full)).unwrap();
        assert_eq!(migrated[SLEEP_INHIBIT_PROFILES], json!(["Game", "Work"]));
        assert!(!migrated.contains_key(LEGACY_AWAKE_PROFILES));

        let single = single_profile_backup(cfg, &saved, "Game").unwrap();
        assert_eq!(
            single,
            json!({
                "profiles": {"Game": {"turbo": true}},
                "sleep_inhibit_profiles": ["Game"]
            })
        );
        let single = validate_backup(single).unwrap();
        let mut destination =
            Map::from_iter([(SLEEP_INHIBIT_PROFILES.into(), json!(["Other", "Game"]))]);
        merge_sleep_inhibit_profiles(&mut destination, &single, &saved_profiles(&single));
        assert_eq!(
            destination[SLEEP_INHIBIT_PROFILES],
            json!(["Other", "Game"])
        );
        let legacy_single =
            validate_backup(json!({"profiles": {"Game": {"turbo": false}}})).unwrap();
        merge_sleep_inhibit_profiles(
            &mut destination,
            &legacy_single,
            &saved_profiles(&legacy_single),
        );
        assert_eq!(destination[SLEEP_INHIBIT_PROFILES], json!(["Other"]));

        let legacy_single = validate_backup(json!({
            "profiles": {"Game": {"turbo": true}},
            "awake_profiles": ["Game", "Game"]
        }))
        .unwrap();
        assert_eq!(legacy_single[SLEEP_INHIBIT_PROFILES], json!(["Game"]));
        assert!(!legacy_single.contains_key(LEGACY_AWAKE_PROFILES));
        for key in [SLEEP_INHIBIT_PROFILES, LEGACY_AWAKE_PROFILES] {
            for invalid in [json!(["Missing"]), json!([true]), json!("Game")] {
                let mut bad = single.clone();
                bad.insert(key.into(), invalid.clone());
                assert!(validate_backup(json!(bad)).is_err());
                let mut bad = full.clone();
                bad.insert(key.into(), invalid);
                assert!(validate_backup(json!(bad)).is_err());
            }
        }
    }

    #[test]
    fn backup_round_trip_and_missing_rule_target() {
        let saved = default_profiles();
        let mut data = backup(&Map::new(), &saved);
        assert_eq!(validate_backup(json!(data)).unwrap(), data);
        data.insert(
            "rules".into(),
            json!([{"profile": "Missing", "power": "ac"}]),
        );
        assert!(validate_backup(json!(data)).is_err());
        data.insert(
            "rules".into(),
            json!([{"profile": "日常均衡", "start": 1380, "end": 360}]),
        );
        assert!(validate_backup(json!(data)).is_ok());
    }
}
