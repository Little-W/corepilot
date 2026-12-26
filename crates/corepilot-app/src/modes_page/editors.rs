// SPDX-License-Identifier: GPL-3.0-only

use super::persistence::{new_name, remove_linked_thermal, validate_profile, window};
use super::*;
use crate::controls_page::ControlsPages;
use crate::style::hbox;
use corepilot_automation::metric_max;
use corepilot_protocol::{
    CPU_FIELDS, DELL_FIELDS, GRAPHICS_FIELDS, is_cpu_field, is_printable_str, overlay_map,
};
use gtk::{gio, glib};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;

const POWER: [&str; 13] = [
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
];
const VOLTAGE: [&str; 3] = ["offsets", "ring_min", "ring_max"];
const COOLING: [&str; 4] = [
    "dell_profile",
    "dell_thermal",
    "dell_fan_cpu",
    "dell_fan_gpu",
];
const METRICS: [&str; 7] = ["", "load", "temp", "gpu", "gpu_load", "battery", "watts"];
const POWER_SOURCES: [&str; 3] = ["any", "ac", "dc"];

struct Editor {
    dialog: adw::Dialog,
    toolbar: adw::ToolbarView,
    save: gtk::Button,
    error: gtk::Label,
}

impl Editor {
    fn new(title: &str, width: i32, height: i32) -> Self {
        let toolbar = adw::ToolbarView::new();
        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(width)
            .content_height(height)
            .child(&toolbar)
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        let cancel = gtk::Button::with_label(tr("取消", "Cancel"));
        let weak = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        header.pack_start(&cancel);
        let save = suggested(tr("保存", "Save"));
        header.pack_end(&save);
        toolbar.add_top_bar(&header);
        let error = gtk::Label::builder()
            .wrap(true)
            .visible(false)
            .margin_top(8)
            .margin_bottom(10)
            .margin_start(16)
            .margin_end(16)
            .css_classes(["error"])
            .build();
        toolbar.add_bottom_bar(&error);
        dialog.set_default_widget(Some(&save));
        Self {
            dialog,
            toolbar,
            save,
            error,
        }
    }

    fn present(
        self,
        parent: &impl IsA<gtk::Widget>,
        focus: &impl IsA<gtk::Widget>,
        commit: impl Fn() -> Result<(), String> + 'static,
    ) {
        let weak = self.dialog.downgrade();
        let error = self.error;
        self.save.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                match commit() {
                    Ok(()) => {
                        dialog.close();
                    }
                    Err(message) => {
                        error.set_text(&message);
                        error.set_visible(true);
                    }
                }
            }
        });
        self.dialog.set_focus(Some(focus));
        self.dialog.present(Some(parent));
    }
}

impl Modes {
    pub(super) fn edit_profile(self: &Rc<Self>, source: &str, copy: bool) {
        let saved = saved_profiles(&self.config.borrow());
        let original = saved.get(source).cloned();
        let values = original
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let settings = self.settings.borrow().clone();
        let available = snapshot(&settings);
        let mut base = settings.clone();
        for (key, value) in &values {
            if base.contains_key(key) {
                if key == "offsets" {
                    if let (Some(current), Some(saved)) = (
                        base.get_mut(key).and_then(Value::as_object_mut),
                        value.as_object(),
                    ) {
                        for (domain, value) in saved {
                            if current.contains_key(domain) {
                                current.insert(domain.clone(), value.clone());
                            }
                        }
                    }
                } else {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
        if values.contains_key("epp_value") && base.contains_key("epp") {
            base.insert("epp".into(), Value::Null);
        }
        let editor = Editor::new(
            if copy {
                tr("复制性能方案", "Duplicate profile")
            } else if source.is_empty() {
                tr("新建性能方案", "New profile")
            } else {
                tr("编辑性能方案", "Edit profile")
            },
            880,
            750,
        );
        let (overview, body) = scrolled_page();
        let general = group(&body, "", "");
        let label = if source.is_empty() {
            String::new()
        } else {
            display_name(source, &saved)
        };
        let name = adw::EntryRow::builder()
            .title(tr("方案名称", "Profile name"))
            .max_length(24)
            .activates_default(true)
            .build();
        let initial = if copy {
            let suffix = tr(" 副本", " copy");
            let base = label.strip_suffix(" (built-in)").unwrap_or(&label);
            format!(
                "{}{suffix}",
                base.chars()
                    .take(24 - suffix.chars().count())
                    .collect::<String>()
            )
        } else {
            label.clone()
        };
        name.set_text(&initial);
        general.add(&name);

        let mut lact_options = vec![String::new(), "auto".into(), "default".into()];
        if let Some(profiles) = settings.get("lact_profiles").and_then(Value::as_array) {
            lact_options.extend(
                profiles
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| format!("name:{name}")),
            );
        }
        let chosen = values
            .get("lact_profile")
            .and_then(Value::as_str)
            .unwrap_or("");
        let has_lact = settings.contains_key("lact_profile");
        if !lact_options.iter().any(|s| s == chosen) {
            lact_options.push(chosen.into());
        }
        let labels: Vec<_> = lact_options
            .iter()
            .map(|key| {
                if key.is_empty() {
                    tr("保持当前状态", "Keep current settings").into()
                } else {
                    let mut label = describe("lact_profile", &json!(key));
                    if !has_lact
                        || (key.starts_with("name:")
                            && !settings
                                .get("lact_profiles")
                                .and_then(Value::as_array)
                                .is_some_and(|names| {
                                    names
                                        .iter()
                                        .any(|n| n.as_str() == key.strip_prefix("name:"))
                                }))
                    {
                        label.push_str(tr("（不可用）", " (unavailable)"));
                    }
                    label
                }
            })
            .collect();
        let lact = combo(
            field_label("lact_profile"),
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
            lact_options
                .iter()
                .position(|key| key == chosen)
                .unwrap_or(0) as u32,
        );
        lact.set_sensitive(has_lact || !chosen.is_empty());
        general.add(&lact);
        let chosen_target = values.get("gpu_temp_target").and_then(Value::as_i64);
        let has_target = settings
            .get("gpu_temp_target")
            .and_then(Value::as_i64)
            .is_some();
        let mut targets = vec![None];
        if has_target {
            targets.extend([Some(0), Some(87)]);
        }
        if !targets.contains(&chosen_target) {
            targets.push(chosen_target);
        }
        let labels: Vec<_> = targets
            .iter()
            .map(|value| {
                value.map_or_else(
                    || tr("保持当前状态", "Keep current settings").into(),
                    |value| {
                        let label = describe("gpu_temp_target", &json!(value));
                        if has_target {
                            label
                        } else {
                            format!(
                                "{label}{}",
                                tr(
                                    " · 当前不可用，保留原值",
                                    " · Currently unavailable, keep saved value"
                                )
                            )
                        }
                    },
                )
            })
            .collect();
        let gpu_target = combo(
            field_label("gpu_temp_target"),
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
            targets
                .iter()
                .position(|v| *v == chosen_target)
                .unwrap_or(0) as u32,
        );
        gpu_target.set_visible(has_target || chosen_target.is_some());
        general.add(&gpu_target);
        let has_boost = settings
            .get("gpu_dynamic_boost")
            .is_some_and(Value::is_boolean);
        let boost = switch(
            &general,
            field_label("gpu_dynamic_boost"),
            if has_boost {
                tr(
                    "使用此方案时，NVIDIA 会按负载在处理器和显卡之间分配功率。可在设备信息中查看生效的功率上限。",
                    "NVIDIA shares power between the processor and graphics card based on load. Check the current limit in Device information.",
                )
            } else {
                tr(
                    "当前设备不可用，保留原设置。",
                    "Unavailable on this device. Your saved setting is kept.",
                )
            },
        );
        boost.set_visible(has_boost || values.contains_key("gpu_dynamic_boost"));
        boost.set_sensitive(has_boost);
        boost.set_active(flag(&values, "gpu_dynamic_boost"));

        let options = group(
            &body,
            tr("保存项目", "Settings to save"),
            tr(
                "修改参数后会自动选中所属项目。保存方案不会立即改变硬件参数。",
                "Editing a setting selects its group. Saving a profile does not apply it.",
            ),
        );
        let groups = group_labels().map(|text| switch(&options, text, ""));
        for (index, widget) in groups.iter().enumerate() {
            widget.set_sensitive(
                available
                    .keys()
                    .chain(values.keys())
                    .any(|key| group_index(key) == Some(index)),
            );
            widget.set_active(if original.is_some() {
                values.keys().any(|key| group_index(key) == Some(index))
            } else {
                available
                    .keys()
                    .any(|key| is_cpu_field(key) && group_index(key) == Some(index))
            });
        }
        let sleep_inhibit = sleep_inhibit_switch();
        sleep_inhibit.set_active(sleep_inhibit_enabled(&self.config.borrow(), source));
        options.add(&sleep_inhibit);
        let partial_group = group(&body, "", "");
        partial_group.set_visible(original.is_some());
        let partial = switch(
            &partial_group,
            tr(
                "仅保留原参数及本次修改的参数",
                "Save only existing and edited settings",
            ),
            tr(
                "关闭后会保存所选项目中的全部可调参数。",
                "Turn this off to save every available setting in the selected groups.",
            ),
        );
        partial.set_active(original.is_some());

        let edited: Rc<RefCell<Option<std::rc::Weak<dyn Fn()>>>> = Rc::default();
        let hook = edited.clone();
        let controls = ControlsPages::new(move || {
            if let Some(callback) = hook.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                callback();
            }
        });
        controls.load(&base);
        let (dell, dell_body) = scrolled_page();
        let dell_changes = dell_editor(&dell_body, &base, &groups);
        let edited_callback: Rc<dyn Fn()> = {
            let controls = controls.clone();
            let groups = groups.clone();
            Rc::new(move || {
                for key in controls.changes().keys() {
                    select_group(&groups, key);
                }
            })
        };
        edited.replace(Some(Rc::downgrade(&edited_callback)));

        let tabs = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::SlideLeftRight)
            .vexpand(true)
            .build();
        let switcher = adw::ToggleGroup::builder()
            .halign(gtk::Align::Center)
            .margin_top(4)
            .margin_bottom(8)
            .build();
        for (key, title, child) in [
            ("general", tr("方案", "Profile"), &overview),
            (
                "frequency",
                tr("频率", "Frequency"),
                &controls.frequency_root,
            ),
            ("power", tr("功耗", "Power"), &controls.power_root),
            ("voltage", tr("电压", "Voltage"), &controls.voltage_root),
            ("dell", tr("散热与灯效", "Cooling and lighting"), &dell),
        ] {
            tabs.add_titled(child, Some(key), title);
            switcher.add(adw::Toggle::builder().name(key).label(title).build());
        }
        switcher.set_active_name(Some("general"));
        let stack = tabs.downgrade();
        switcher.connect_active_name_notify(move |widget| {
            if let (Some(stack), Some(name)) = (stack.upgrade(), widget.active_name()) {
                stack.set_visible_child_name(&name);
            }
        });
        editor.toolbar.add_top_bar(&switcher);
        editor.toolbar.set_content(Some(&tabs));
        let weak = Rc::downgrade(self);
        let source = source.to_owned();
        let input = name.clone();
        editor.present(&self.profiles_root, &name, move || {
            let _callback = &edited_callback;
            let Some(page) = weak.upgrade() else {
                return Ok(());
            };
            let old = if copy {
                None
            } else {
                original.as_ref().map(|value| (source.as_str(), value))
            };
            let name = if old.is_some() && input.text() == label {
                source.clone()
            } else {
                new_name(&input.text(), &saved_profiles(&page.config.borrow()))?
            };
            let mut edits = controls.changes();
            edits.extend(dell_changes());
            let mut data = overlay_map(&snapshot(&base), &values);
            if !partial.is_active()
                && let Some(source_offsets) = values.get("offsets")
            {
                let restored = overlay_map(
                    &snapshot(&base),
                    &Map::from_iter([("offsets".into(), source_offsets.clone())]),
                );
                if let Some(offsets) = restored.get("offsets") {
                    data.insert("offsets".into(), offsets.clone());
                }
            }
            data = overlay_map(&data, &edits);
            let preserve = group_labels().map(|_| false);
            let mut preserve_source = preserve;
            if partial.is_active() {
                for key in values.keys() {
                    if let Some(index) = group_index(key) {
                        preserve_source[index] = true;
                    }
                }
            }
            data.retain(|key, _| {
                group_index(key).is_some_and(|index| {
                    groups[index].is_active()
                        && (!preserve_source[index]
                            || values.contains_key(key)
                            || edits.contains_key(key))
                })
            });
            if edits.contains_key("dell_profile") || !values.contains_key("dell_thermal") {
                remove_linked_thermal(&mut data, &settings);
            }
            if let Some(value) = lact_options
                .get(lact.selected() as usize)
                .filter(|s| !s.is_empty())
            {
                data.insert("lact_profile".into(), json!(value));
            }
            if let Some(Some(value)) = targets.get(gpu_target.selected() as usize) {
                data.insert("gpu_temp_target".into(), json!(value));
            }
            if boost.is_active() || values.contains_key("gpu_dynamic_boost") {
                data.insert("gpu_dynamic_boost".into(), json!(boost.is_active()));
            }
            validate_profile(&data)?;
            validate_paired_limits(&data, &settings)?;
            if page.store_profile(&name, data, old, false, sleep_inhibit.is_active()) {
                Ok(())
            } else {
                Err(tr(
                    "无法保存方案，请重新打开编辑器。",
                    "Could not save the profile. Open the editor again.",
                )
                .into())
            }
        });
    }

    pub(super) fn edit_rule(self: &Rc<Self>, index: Option<usize>, copy: bool) {
        let cfg = self.config.borrow();
        let saved = saved_profiles(&cfg);
        let existing = index.and_then(|i| rules(&cfg).get(i).cloned().map(|r| (i, r)));
        drop(cfg);
        let rule = existing.as_ref().map_or(&Value::Null, |(_, rule)| rule);
        let editor = Editor::new(
            if copy {
                tr("复制切换规则", "Duplicate rule")
            } else if index.is_some() {
                tr("编辑切换规则", "Edit rule")
            } else {
                tr("添加切换规则", "Add rule")
            },
            640,
            720,
        );
        let (scroll, body) = scrolled_page();
        editor.toolbar.set_content(Some(&scroll));

        let general = group(&body, "", "");
        let name = adw::EntryRow::builder()
            .title(tr("规则名称（可选）", "Rule name (optional)"))
            .max_length(48)
            .build();
        name.set_text(rule["name"].as_str().unwrap_or(""));
        general.add(&name);
        let names: Vec<_> = saved.keys().cloned().collect();
        let labels: Vec<_> = names.iter().map(|n| display_name(n, &saved)).collect();
        let target = combo(
            tr("应用方案", "Apply profile"),
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
            names
                .iter()
                .position(|n| rule["profile"] == n.as_str())
                .unwrap_or(0) as u32,
        );
        general.add(&target);
        let enabled = switch(&general, tr("启用此规则", "Enable this rule"), "");
        enabled.set_active(rule["enabled"] != false);

        let conditions = group(
            &body,
            tr("触发条件", "Conditions"),
            tr(
                "仅检查当前用户的程序。所有条件都满足时才会切换。Windows 游戏请填写游戏本体的 .exe 文件名。",
                "All conditions must match. Only your processes count. For Windows games, enter the game's .exe file name.",
            ),
        );
        let power = combo(
            tr("供电方式", "Power source"),
            &POWER_SOURCES.map(power_label),
            POWER_SOURCES
                .iter()
                .position(|&key| rule["power"] == key)
                .unwrap_or(0) as u32,
        );
        conditions.add(&power);
        let program = adw::EntryRow::builder()
            .title(tr(
                "程序或游戏的文件名（可选）",
                "Program or game file name (optional)",
            ))
            .max_length(128)
            .build();
        program.set_text(rule["program"].as_str().unwrap_or(""));
        add_program_picker(&program, self);
        conditions.add(&program);
        let timed = adw::ExpanderRow::builder()
            .title(tr("限定时间段", "Limit to a time range"))
            .show_enable_switch(true)
            .enable_expansion(rule["start"].is_i64())
            .expanded(rule["start"].is_i64())
            .build();
        let start = time_row(
            &timed,
            tr("开始时间", "Start time"),
            rule["start"].as_i64().unwrap_or(540),
        );
        let end = time_row(
            &timed,
            tr("结束时间", "End time"),
            rule["end"].as_i64().unwrap_or(1080),
        );
        let time_summary = {
            let timed = timed.downgrade();
            let start = start.each_ref().map(|spin| spin.downgrade());
            let end = end.each_ref().map(|spin| spin.downgrade());
            Rc::new(move || {
                if let Some(timed) = timed.upgrade() {
                    let label = if timed.enables_expansion()
                        && let [Some(sh), Some(sm)] = start.each_ref().map(|spin| spin.upgrade())
                        && let [Some(eh), Some(em)] = end.each_ref().map(|spin| spin.upgrade())
                    {
                        time_range(minutes(&[sh, sm]), minutes(&[eh, em]))
                    } else {
                        tr("可跨越午夜", "Can span midnight").into()
                    };
                    timed.set_subtitle(&label);
                }
            })
        };
        for spin in start.iter().chain(&end) {
            let refresh = time_summary.clone();
            spin.connect_value_changed(move |_| refresh());
        }
        let refresh = time_summary.clone();
        timed.connect_enable_expansion_notify(move |_| refresh());
        time_summary();
        conditions.add(&timed);

        let sensors = group(
            &body,
            tr("监测指标", "Sensor"),
            tr(
                "例如温度达到 85 °C 时触发，回差为 3 °C 时，温度降至 82 °C 才解除。",
                "With a limit of 85 °C and a reset gap of 3 °C, the rule turns on at 85 °C and turns off at 82 °C.",
            ),
        );
        let metric = combo(
            tr("指标", "Reading"),
            &METRICS.map(|key| metric_label(key).0),
            METRICS
                .iter()
                .position(|&key| rule["metric"] == key)
                .unwrap_or(0) as u32,
        );
        let direction = combo(
            tr("触发条件", "Conditions"),
            &[
                tr("达到或高于", "At or above"),
                tr("达到或低于", "At or below"),
            ],
            u32::from(rule["high"] == false),
        );
        let threshold = spin(
            tr("阈值", "Threshold"),
            0.0,
            250.0,
            rule["threshold"].as_f64().unwrap_or(80.0),
        );
        let margin = spin(
            tr("回差", "Reset gap"),
            0.0,
            50.0,
            rule["margin"].as_f64().unwrap_or(3.0),
        );
        let delay = spin(
            tr(
                "条件连续满足的时间（秒）",
                "Time the conditions must hold (seconds)",
            ),
            0.0,
            600.0,
            rule["delay"].as_f64().unwrap_or(3.0),
        );
        sensors.add(&metric);
        sensors.add(&direction);
        sensors.add(&threshold);
        sensors.add(&margin);
        sensors.add(&delay);
        let update = {
            let direction = direction.clone();
            let threshold = threshold.clone();
            let margin = margin.clone();
            move |metric: &adw::ComboRow| {
                let key = METRICS
                    .get(metric.selected() as usize)
                    .copied()
                    .unwrap_or_default();
                let (_, unit) = metric_label(key);
                let upper = metric_max(key).unwrap_or(250) as f64;
                threshold.adjustment().set_upper(upper);
                threshold.set_title(&format!("{} ({unit})", tr("阈值", "Threshold")));
                margin.set_title(&format!("{} ({unit})", tr("回差", "Reset gap")));
                direction.set_visible(!key.is_empty());
                threshold.set_visible(!key.is_empty());
                margin.set_visible(!key.is_empty());
            }
        };
        update(&metric);
        metric.connect_selected_notify(update);
        let weak = Rc::downgrade(self);
        let entry = name.clone();
        editor.present(&self.rules_root, &name, move || {
            let Some(page) = weak.upgrade() else {
                return Ok(());
            };
            let Some(name) = names.get(target.selected() as usize) else {
                return Err(tr("请选择已保存的方案。", "Select a saved profile.").into());
            };
            let mut rule = json!({
                "name": entry.text().trim(), "profile": name, "enabled": enabled.is_active(),
                "power": POWER_SOURCES.get(power.selected() as usize).unwrap_or(&"any"),
                "program": program.text().trim(), "delay": delay.value().round() as i64
            });
            if timed.enables_expansion() {
                for field in start.iter().chain(&end) {
                    field.update();
                }
                rule["start"] = json!(minutes(&start));
                rule["end"] = json!(minutes(&end));
            }
            if let Some(&key) = METRICS
                .get(metric.selected() as usize)
                .filter(|&&s| !s.is_empty())
            {
                rule["metric"] = json!(key);
                rule["high"] = json!(direction.selected() == 0);
                rule["threshold"] = json!(threshold.value().round() as i64);
                rule["margin"] = json!(margin.value().round() as i64);
            }
            page.save_rule(if copy { None } else { existing.clone() }, rule)
                .map_err(rule_error)
        });
    }
}

fn add_program_picker(row: &adw::EntryRow, page: &Rc<Modes>) {
    let browse = icon_button(tr("浏览文件", "Browse files"), "document-open-symbolic");
    let entry = row.downgrade();
    let weak = Rc::downgrade(page);
    browse.connect_clicked(move |button| {
        let dialog = gtk::FileDialog::builder()
            .title(tr("选择程序或游戏", "Choose a program or game"))
            .build();
        let entry = entry.clone();
        let page = weak.clone();
        dialog.open(
            window(button).as_ref(),
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(file) => {
                    if let (Some(entry), Some(name)) = (entry.upgrade(), file.basename()) {
                        entry.set_text(&name.to_string_lossy());
                    }
                }
                Err(error)
                    if !error.matches(gtk::DialogError::Dismissed)
                        && !error.matches(gtk::DialogError::Cancelled) =>
                {
                    if let Some(page) = page.upgrade() {
                        (page.notify)(&error.to_string());
                    }
                }
                _ => {}
            },
        );
    });
    let picker = gtk::MenuButton::builder()
        .icon_name("view-list-symbolic")
        .css_classes(["flat"])
        .tooltip_text(tr("选择正在运行的程序", "Choose a running program"))
        .valign(gtk::Align::Center)
        .build();
    let entry = row.downgrade();
    picker.set_create_popup_func(move |picker| {
        let popover = gtk::Popover::builder()
            .has_arrow(false)
            .css_classes(["choice-menu"])
            .build();
        let body = vbox(6);
        let search = gtk::SearchEntry::builder()
            .placeholder_text(tr("搜索进程", "Search processes"))
            .build();
        body.append(&search);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["choice-options"])
            .build();
        list.set_placeholder(Some(&gtk::Label::new(Some(tr(
            "未找到程序",
            "No programs found",
        )))));
        for name in running_programs() {
            list.append(
                &gtk::Label::builder()
                    .label(name)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .margin_top(5)
                    .margin_bottom(5)
                    .build(),
            );
        }
        let term = search.downgrade();
        list.set_filter_func(move |row| {
            let needle = term
                .upgrade()
                .map_or(String::new(), |search| search.text().to_lowercase());
            row.child()
                .and_downcast::<gtk::Label>()
                .is_some_and(|l| l.text().to_lowercase().contains(&needle))
        });
        let list_weak = list.downgrade();
        search.connect_search_changed(move |_| {
            if let Some(list) = list_weak.upgrade() {
                list.invalidate_filter();
            }
        });
        let pop = popover.downgrade();
        let entry = entry.clone();
        list.connect_row_activated(move |_, row| {
            if let (Some(entry), Some(label)) =
                (entry.upgrade(), row.child().and_downcast::<gtk::Label>())
            {
                entry.set_text(&label.text());
            }
            if let Some(popover) = pop.upgrade() {
                popover.popdown();
            }
        });
        body.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(220)
                .min_content_width(280)
                .build(),
        );
        popover.set_child(Some(&body));
        picker.set_popover(Some(&popover));
    });
    row.add_suffix(&picker);
    row.add_suffix(&browse);
}

fn running_programs() -> Vec<String> {
    let mut names = BTreeSet::new();
    let uid = unsafe { libc::getuid() };
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut add = |name: &str| {
        if !name.is_empty()
            && name.chars().count() <= 128
            && !name.contains('/')
            && is_printable_str(name)
        {
            names.insert(name.to_owned());
        }
    };
    for entry in entries.flatten().filter(|entry| {
        entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
    }) {
        if !entry.metadata().is_ok_and(|meta| meta.uid() == uid) {
            continue;
        }
        let path = entry.path();
        if let Ok(comm) = fs::read_to_string(path.join("comm")) {
            add(comm.trim_end_matches('\n'));
        }
        let Ok(exe) = fs::read_link(path.join("exe")) else {
            continue;
        };
        let Some(name) = exe.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let name = name.strip_suffix(" (deleted)").unwrap_or(name);
        add(name);
        if matches!(
            name,
            "wine" | "wine64" | "wine-preloader" | "wine64-preloader"
        ) {
            let mut data = Vec::new();
            if fs::File::open(path.join("cmdline"))
                .and_then(|file| file.take(8192).read_to_end(&mut data))
                .is_ok()
            {
                let args: Vec<_> = data.split_inclusive(|&byte| byte == 0).take(2).collect();
                let first = args
                    .first()
                    .and_then(|s| s.strip_suffix(&[0]))
                    .and_then(|s| std::str::from_utf8(s).ok());
                let image = if first.and_then(|s| s.rsplit('/').next()).is_some_and(|s| {
                    matches!(s, "wine" | "wine64" | "wine-preloader" | "wine64-preloader")
                }) {
                    args.get(1)
                        .and_then(|s| s.strip_suffix(&[0]))
                        .and_then(|s| std::str::from_utf8(s).ok())
                } else {
                    first
                };
                if let Some(image) =
                    image.and_then(|s| s.trim_matches('"').rsplit(['/', '\\']).next())
                    && image.to_ascii_lowercase().ends_with(".exe")
                {
                    add(image);
                }
            }
        }
    }
    let mut result: Vec<_> = names.into_iter().collect();
    result.sort_by_cached_key(|s| s.to_lowercase());
    result
}

fn spin(title: &str, low: f64, high: f64, value: f64) -> adw::SpinRow {
    let widget = adw::SpinRow::with_range(low, high, 1.0);
    widget.set_title(title);
    widget.set_value(value);
    widget.set_numeric(true);
    widget
}

fn time_row(parent: &adw::ExpanderRow, title: &str, minutes: i64) -> [gtk::SpinButton; 2] {
    let row = adw::ActionRow::builder().title(title).build();
    let fields = hbox(6);
    fields.set_valign(gtk::Align::Center);
    let result = [
        (minutes / 60, 23, tr("小时", " hours")),
        (minutes % 60, 59, tr("分钟", " minutes")),
    ]
    .map(|(value, limit, unit)| {
        let spin = gtk::SpinButton::with_range(0.0, limit.into(), 1.0);
        spin.set_width_chars(2);
        spin.set_numeric(true);
        spin.set_wrap(true);
        spin.set_tooltip_text(Some(&format!("{title}{unit}")));
        spin.connect_output(|spin| {
            spin.set_text(&format!("{:02}", spin.value_as_int()));
            glib::Propagation::Stop
        });
        spin.set_value(value as f64);
        spin.set_text(&format!("{:02}", spin.value_as_int()));
        if fields.first_child().is_some() {
            fields.append(&gtk::Label::new(Some(":")));
        }
        fields.append(&spin);
        spin
    });
    row.add_suffix(&fields);
    parent.add_row(&row);
    result
}

fn minutes(spins: &[gtk::SpinButton; 2]) -> i64 {
    i64::from(spins[0].value_as_int() * 60 + spins[1].value_as_int())
}

fn time_range(start: i64, end: i64) -> String {
    let separator = if end < start {
        tr(" 至次日 ", " to ")
    } else {
        tr(" 至 ", " to ")
    };
    let suffix = if end < start && is_english() {
        " the next day"
    } else {
        ""
    };
    format!(
        "{:02}:{:02}{separator}{:02}:{:02}{suffix}",
        start / 60,
        start % 60,
        end / 60,
        end % 60
    )
}

fn power_label(key: &str) -> &'static str {
    match key {
        "ac" => tr("接通电源", "Plugged in"),
        "dc" => tr("使用电池", "On battery"),
        _ => tr("所有供电方式", "Any power source"),
    }
}

fn metric_label(key: &str) -> (&'static str, &'static str) {
    match key {
        "load" => (tr("CPU 负载", "Processor load"), "%"),
        "temp" => (tr("CPU 温度", "Processor temperature"), "°C"),
        "gpu" => (tr("GPU 温度", "Graphics temperature"), "°C"),
        "gpu_load" => (tr("GPU 负载", "Graphics load"), "%"),
        "battery" => (tr("剩余电量", "Battery level"), "%"),
        "watts" => (tr("CPU 功耗", "Processor power"), "W"),
        _ => (tr("不限制指标", "Any reading"), ""),
    }
}

pub(super) fn describe_rule(rule: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(power @ ("ac" | "dc")) = rule["power"].as_str() {
        parts.push(power_label(power).into());
    }
    if let Some(program) = rule["program"].as_str().filter(|p| !p.is_empty()) {
        parts.push(format!("{}{program}", tr("运行 ", "Running ")));
    }
    if let Some(metric) = rule["metric"].as_str().filter(|s| !s.is_empty()) {
        let (label, unit) = metric_label(metric);
        let sign = if rule["high"] == false { "≤" } else { "≥" };
        let threshold = rule["threshold"].as_i64().unwrap_or_default();
        parts.push(format!("{label} {sign} {threshold} {unit}"));
    }
    if let (Some(start), Some(end)) = (rule["start"].as_i64(), rule["end"].as_i64()) {
        parts.push(time_range(start, end));
    }
    if let Some(delay) = rule["delay"].as_i64().filter(|&n| n > 0) {
        parts.push(if is_english() {
            format!("For {delay} seconds")
        } else {
            format!("持续 {delay} 秒")
        });
    }
    parts.join(" · ")
}

fn rule_error(error: String) -> String {
    if !is_english() {
        return error;
    }
    match error.as_str() {
        "请为规则指定至少一个触发条件" => "Choose at least one condition.",
        "起止时间应不同" => "Start time and end time must differ.",
        "请使用程序文件名" => "Enter the program file name.",
        "请检查规则或方案名称" => "Check the rule or profile name.",
        "供电方式不可用" => "Invalid power source.",
        "监测指标不可用" => "Invalid sensor reading.",
        "规则开关无效" => "Invalid rule switch.",
        "规则格式不正确" => "Invalid rule format.",
        _ => return error,
    }
    .into()
}

fn group_labels() -> [&'static str; 5] {
    [
        tr("频率", "Frequency"),
        tr("功耗", "Power"),
        tr("电压与缓存", "Voltage and cache"),
        tr("散热", "Cooling"),
        tr("键盘", "Keyboard"),
    ]
}

fn group_index(key: &str) -> Option<usize> {
    if POWER.contains(&key) {
        Some(1)
    } else if VOLTAGE.contains(&key) {
        Some(2)
    } else if COOLING.contains(&key) {
        Some(3)
    } else if DELL_FIELDS.contains(&key) {
        Some(4)
    } else if CPU_FIELDS.contains(&key) {
        Some(0)
    } else {
        None
    }
}

fn select_group(groups: &[adw::SwitchRow; 5], key: &str) {
    if let Some(index) = group_index(key)
        && groups[index].is_sensitive()
    {
        groups[index].set_active(true);
    }
}

pub(super) fn visible_settings(
    values: &Map<String, Value>,
) -> impl Iterator<Item = (&'static str, &Value)> {
    GRAPHICS_FIELDS
        .iter()
        .rev()
        .chain(DELL_FIELDS.iter())
        .chain(CPU_FIELDS.iter())
        .filter(|&&key| key != "dell_thermal" || !values.contains_key("dell_profile"))
        .filter_map(|&key| values.get(key).map(|value| (key, value)))
}

pub(super) fn profile_summary(
    values: &Map<String, Value>,
    selected: bool,
    applied: bool,
) -> String {
    let mut parts = Vec::new();
    if selected {
        parts.push(tr("已选中", "Selected").into());
        if applied {
            parts.push(tr("已应用", "Active").into());
        }
    }
    for (index, label) in group_labels().into_iter().enumerate() {
        if values.keys().any(|key| group_index(key) == Some(index)) {
            parts.push(label.into());
        }
    }
    if values.contains_key("lact_profile") {
        parts.push(tr("显卡", "Graphics").into());
    }
    if let Some(value) = values.get("gpu_temp_target") {
        parts.push(format!(
            "{} {}",
            field_label("gpu_temp_target"),
            describe("gpu_temp_target", value)
        ));
    }
    if flag(values, "gpu_dynamic_boost") {
        parts.push(field_label("gpu_dynamic_boost").into());
    }
    let count = visible_settings(values).count();
    let summary = parts.join(" · ");
    if is_english() {
        let suffix = if count == 1 { "setting" } else { "settings" };
        if summary.is_empty() {
            format!("{count} {suffix}")
        } else {
            format!("{summary} · {count} {suffix}")
        }
    } else if summary.is_empty() {
        format!("共 {count} 项参数")
    } else {
        format!("{summary}　共 {count} 项参数")
    }
}

pub(super) fn field_label(key: &str) -> &'static str {
    let en = match key {
        "gpu_dynamic_boost" => "NVIDIA Dynamic Boost",
        "gpu_temp_target" => "GPU temperature target",
        "lact_profile" => "Graphics profile",
        "dell_profile" => "G mode",
        "dell_thermal" => "Cooling mode",
        "dell_fan_cpu" => "Processor fan boost",
        "dell_fan_gpu" => "Graphics fan boost",
        "dell_brightness" => "Keyboard backlight",
        "dell_timeout" => "Backlight timeout",
        "dell_rgb" => "Four-zone lighting",
        "dell_trigger_keyboard" => "Wake on key press",
        "dell_trigger_touchpad" => "Wake on touchpad use",
        "min_perf_pct" => "Minimum performance",
        "max_perf_pct" => "Maximum performance",
        "hwp_dynamic_boost" => "Dynamic boost",
        "turbo" => "Turbo boost",
        "epp" => "Energy preference",
        "ratios" => "Turbo ratios",
        "offsets" => "Voltage offset",
        "pl1" => "Long-term power (PL1)",
        "pl2" => "Short-term power (PL2)",
        "tau" => "Power time window",
        "temp_limit" => "Temperature limit",
        "pl1_clamp" => "Enforce PL1",
        "pl2_clamp" => "Enforce PL2",
        "tau2" => "PL2 time window",
        "ring_min" => "Minimum cache ratio",
        "ring_max" => "Maximum cache ratio",
        "epp_value" => "Speed Shift EPP",
        "energy_perf_bias" => "Energy bias",
        "c1e" => "Enhanced idle (C1E)",
        "clock_modulation" => "Clock modulation duty cycle",
        "mmio_pl1" => "Second long-term limit",
        "mmio_pl2" => "Second short-term limit",
        "mmio_tau" => "Second PL1 window",
        "mmio_tau2" => "Second PL2 window",
        "idle_limit" => "Deepest idle state",
        "power_balance_core" => "Processor power priority",
        "power_balance_gpu" => "Graphics power priority",
        _ => "Setting",
    };
    tr(corepilot_protocol::field_name_zh(key), en)
}

pub(super) fn describe(key: &str, value: &Value) -> String {
    let raw = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    match key {
        "gpu_dynamic_boost" => if value == true {
            tr("请求动态加速", "Request boost")
        } else {
            tr("由系统管理", "System managed")
        }
        .into(),
        "gpu_temp_target" if value == 0 => tr("跟随 BIOS（85 °C）", "BIOS default (85 °C)").into(),
        "lact_profile" => match raw.as_str() {
            "auto" => tr("显卡自动切换", "Automatic graphics switching").into(),
            "default" => tr("默认显卡方案", "Default graphics profile").into(),
            _ => raw.strip_prefix("name:").unwrap_or(&raw).into(),
        },
        "dell_profile" | "dell_thermal" => cooling_name(&raw).into(),
        "ratios" => value
            .as_array()
            .map(|v| {
                v.iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("  ")
            })
            .unwrap_or(raw),
        "offsets" => value
            .as_object()
            .map(|v| {
                v.iter()
                    .filter_map(|(domain, v)| {
                        let n = v.as_f64()?;
                        let name = match domain.as_str() {
                            "core" => tr("核心", "Core"),
                            "cache" => tr("缓存", "Cache"),
                            "gpu" => tr("核显", "GPU"),
                            "uncore" => tr("系统代理", "System agent"),
                            _ => domain,
                        };
                        Some(format!("{name} {n:+.1} mV"))
                    })
                    .collect::<Vec<_>>()
                    .join(tr("、", ", "))
            })
            .unwrap_or(raw),
        "dell_rgb" => {
            let brightness = value["brightness"].as_i64().unwrap_or_default();
            format!("{} {brightness}%", tr("亮度", "Brightness"))
        }
        "dell_brightness" => match value.as_i64() {
            Some(0) => tr("关闭", "Off").into(),
            Some(1) => tr("低", "Low").into(),
            Some(2) => tr("高", "High").into(),
            _ => raw,
        },
        "epp" => match raw.as_str() {
            "performance" => tr("性能", "Performance").into(),
            "power" => tr("节能", "Power saving").into(),
            "balance_performance" => tr("均衡偏性能", "Balanced performance").into(),
            "balance_power" => tr("均衡偏节能", "Balanced power").into(),
            _ => raw,
        },
        "idle_limit" => format!("state{raw}"),
        "min_perf_pct" | "max_perf_pct" | "clock_modulation" => format!("{raw}%"),
        "ring_min" | "ring_max" => format!("{raw} ×"),
        "pl1" | "pl2" | "mmio_pl1" | "mmio_pl2" => format!("{raw} W"),
        "temp_limit" | "gpu_temp_target" => format!("{raw} °C"),
        "tau" | "tau2" | "mmio_tau" | "mmio_tau2" | "dell_timeout" => {
            format!("{raw} {}", tr("秒", "s"))
        }
        _ if value.is_boolean() => if value == true {
            tr("开启", "On")
        } else {
            tr("关闭", "Off")
        }
        .into(),
        _ => raw,
    }
}

fn cooling_name(raw: &str) -> &str {
    match raw {
        "cool" => tr("冷却", "Cool"),
        "quiet" => tr("安静", "Quiet"),
        "balanced" => tr("均衡", "Balanced"),
        "balanced-performance" => tr("均衡性能", "Balanced performance"),
        "performance" => tr("性能", "Performance"),
        "custom" => tr("自定义", "Custom"),
        _ => raw,
    }
}

fn validate_paired_limits(
    data: &Map<String, Value>,
    settings: &Map<String, Value>,
) -> Result<(), String> {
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
        if (data.contains_key(low) || data.contains_key(high))
            && let (Some(lo), Some(hi)) = (
                data.get(low)
                    .or_else(|| settings.get(low))
                    .and_then(Value::as_f64),
                data.get(high)
                    .or_else(|| settings.get(high))
                    .and_then(Value::as_f64),
            )
            && lo > hi
        {
            return Err(message.into());
        }
    }
    Ok(())
}

fn dell_editor(
    body: &gtk::Box,
    base: &Map<String, Value>,
    groups: &[adw::SwitchRow; 5],
) -> impl Fn() -> Map<String, Value> + use<> {
    let cooling = group(body, tr("散热", "Cooling"), "");
    let lighting = group(body, tr("键盘背光", "Keyboard backlight"), "");
    let available = snapshot(base);
    type Field = (&'static str, Box<dyn Fn() -> Value>);
    let mut fields: Vec<Field> = Vec::new();
    for (key, choices) in [
        (
            "dell_profile",
            &[
                "cool",
                "quiet",
                "balanced",
                "balanced-performance",
                "performance",
                "custom",
            ][..],
        ),
        (
            "dell_thermal",
            &["cool", "quiet", "balanced", "performance"][..],
        ),
    ] {
        if let Some(current) = available.get(key).and_then(Value::as_str) {
            let options = choices.iter().map(|s| cooling_name(s)).collect::<Vec<_>>();
            let row = combo(
                field_label(key),
                &options,
                choices.iter().position(|x| *x == current).unwrap_or(0) as u32,
            );
            cooling.add(&row);
            let selection = groups.clone();
            row.connect_selected_notify(move |_| select_group(&selection, key));
            fields.push((
                key,
                Box::new(move || json!(choices.get(row.selected() as usize))),
            ));
        }
    }
    for (key, max, group) in [
        ("dell_fan_cpu", 255.0, &cooling),
        ("dell_fan_gpu", 255.0, &cooling),
        ("dell_brightness", 2.0, &lighting),
    ] {
        if let Some(current) = available.get(key).and_then(Value::as_f64) {
            let row = spin(field_label(key), 0.0, max, current);
            group.add(&row);
            let selection = groups.clone();
            row.connect_value_notify(move |_| select_group(&selection, key));
            fields.push((key, Box::new(move || json!(row.value().round() as i64))));
        }
    }
    let times = [5, 10, 15, 30, 60, 300, 900];
    if let Some(current) = available.get("dell_timeout").and_then(Value::as_i64) {
        let labels = times.map(|n| format!("{n} {}", tr("秒", "s")));
        let row = combo(
            field_label("dell_timeout"),
            &labels.each_ref().map(String::as_str),
            times.iter().position(|&n| n == current).unwrap_or(0) as u32,
        );
        lighting.add(&row);
        let selection = groups.clone();
        row.connect_selected_notify(move |_| select_group(&selection, "dell_timeout"));
        fields.push((
            "dell_timeout",
            Box::new(move || json!(times.get(row.selected() as usize))),
        ));
    }
    for key in ["dell_trigger_keyboard", "dell_trigger_touchpad"] {
        if let Some(active) = available.get(key).and_then(Value::as_bool) {
            let row = switch(&lighting, field_label(key), "");
            row.set_active(active);
            let selection = groups.clone();
            row.connect_active_notify(move |_| select_group(&selection, key));
            fields.push((key, Box::new(move || json!(row.is_active()))));
        }
    }
    if let Some(rgb) = available
        .get("dell_rgb")
        .filter(|r| corepilot_hw::dell::validate_rgb(r).is_ok())
    {
        let rgb_group = group(body, field_label("dell_rgb"), "");
        let brightness = spin(
            tr("灯效亮度 (%)", "Lighting brightness (%)"),
            0.0,
            100.0,
            rgb["brightness"].as_f64().unwrap_or_default(),
        );
        let selection = groups.clone();
        brightness.connect_value_notify(move |_| select_group(&selection, "dell_rgb"));
        rgb_group.add(&brightness);
        let zones = rgb["zones"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, zone)| rgb_zone(&rgb_group, groups, index, zone))
            .collect::<Vec<_>>();
        fields.push((
            "dell_rgb",
            Box::new(move || {
                json!({
                    "brightness": brightness.value().round() as i64,
                    "zones": zones.iter().map(|read| read()).collect::<Vec<_>>(),
                })
            }),
        ));
    }
    move || {
        fields
            .iter()
            .filter_map(|(key, read)| {
                let value = read();
                available
                    .get(*key)
                    .filter(|old| !corepilot_protocol::json_eq(old, &value))
                    .map(|_| ((*key).into(), value))
            })
            .collect()
    }
}

fn rgb_zone(
    parent: &adw::PreferencesGroup,
    groups: &[adw::SwitchRow; 5],
    index: usize,
    value: &Value,
) -> impl Fn() -> Value + use<> {
    let zone = adw::ExpanderRow::builder()
        .title(format!("{} {}", tr("灯区", "Zone"), index + 1))
        .build();
    let keys = [
        "static", "pulse", "morph", "spectrum", "wave", "flash", "off",
    ];
    let effect = combo(
        tr("效果", "Effect"),
        &[
            tr("常亮", "Static"),
            tr("呼吸", "Pulse"),
            tr("渐变", "Morph"),
            tr("光谱", "Spectrum"),
            tr("波浪", "Wave"),
            tr("闪烁", "Flash"),
            tr("关闭", "Off"),
        ],
        keys.iter()
            .position(|&key| value["effect"] == key)
            .unwrap_or(0) as u32,
    );
    zone.add_row(&effect);
    let selection = groups.clone();
    effect.connect_selected_notify(move |_| select_group(&selection, "dell_rgb"));
    let colors = ["color", "color2"].map(|key| {
        let title = if key == "color" {
            tr("颜色", "Color")
        } else {
            tr("第二颜色", "Second color")
        };
        let row = adw::ActionRow::builder().title(title).build();
        let dialog = gtk::ColorDialog::builder()
            .title(title)
            .with_alpha(false)
            .build();
        let button = gtk::ColorDialogButton::new(Some(dialog));
        button.set_valign(gtk::Align::Center);
        if let Ok(color) = gtk::gdk::RGBA::parse(value[key].as_str().unwrap_or("#000000")) {
            button.set_rgba(&color);
        }
        let selection = groups.clone();
        button.connect_rgba_notify(move |_| select_group(&selection, "dell_rgb"));
        row.add_suffix(&button);
        zone.add_row(&row);
        button
    });
    let duration = spin(
        tr("时长（毫秒）", "Duration (ms)"),
        150.0,
        10000.0,
        value["duration"].as_f64().unwrap_or(2000.0),
    );
    let selection = groups.clone();
    duration.connect_value_notify(move |_| select_group(&selection, "dell_rgb"));
    zone.add_row(&duration);
    parent.add(&zone);
    move || {
        let [color, color2] = colors.each_ref().map(|button| {
            let rgba = button.rgba();
            let [r, g, b] =
                [rgba.red(), rgba.green(), rgba.blue()].map(|x| (x * 255.0).round() as u8);
            format!("#{r:02x}{g:02x}{b:02x}")
        });
        json!({"effect": keys.get(effect.selected() as usize).unwrap_or(&"static"),
            "color": color, "color2": color2, "duration": duration.value().round() as i64})
    }
}
