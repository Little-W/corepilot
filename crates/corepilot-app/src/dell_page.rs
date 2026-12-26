// SPDX-License-Identifier: GPL-3.0-only
//! Dell AWCC Cooling / Fan Override and 4-Zone AlienFX RGB Keyboard Lighting pages.

use crate::style::{hbox, scrolled_page};
use corepilot_client::i18n::tr;
use corepilot_protocol::json_eq;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

const PROFILE_OPTIONS: &[(&str, &str, &str)] = &[
    ("quiet", "安静 (quiet)", "Quiet"),
    ("balanced", "均衡 (balanced)", "Balanced"),
    ("balanced-performance", "均衡性能 (balanced-performance)", "Balanced performance"),
    ("performance", "性能 / G 模式 (performance)", "Performance / G mode"),
];

const FAN_DURATIONS: &[(u64, &str, &str)] = &[
    (300, "5 分钟", "5 minutes"),
    (900, "15 分钟", "15 minutes"),
    (1800, "30 分钟", "30 minutes"),
    (0, "不限时（直到切换方案）", "Unlimited (until profile switch)"),
];

const RGB_EFFECTS: &[(&str, &str, &str)] = &[
    ("color", "常亮 (Static)", "Static"),
    ("pulse", "呼吸 (Pulse)", "Pulse"),
    ("morph", "渐变 (Morph)", "Morph"),
];

#[derive(Clone)]
pub struct DellPages {
    pub cooling_root: gtk::ScrolledWindow,
    pub lighting_root: gtk::ScrolledWindow,
    baseline: Rc<RefCell<Map<String, Value>>>,
    loading: Rc<RefCell<bool>>,
    // Cooling
    profile_row: adw::ComboRow,
    cpu_fan_row: adw::SpinRow,
    gpu_fan_row: adw::SpinRow,
    override_dur_row: adw::ComboRow,
    // Lighting
    kbd_level_row: adw::SpinRow,
    kbd_trig_row: adw::SwitchRow,
    tp_trig_row: adw::SwitchRow,
    rgb_bright_row: adw::SpinRow,
    rgb_effect_row: adw::ComboRow,
    rgb_color_rows: Vec<adw::EntryRow>,
    init_rgb_btn: gtk::Button,
}

impl DellPages {
    pub fn new(
        on_edited: impl Fn() + 'static,
        on_fan_override: impl Fn(Map<String, Value>, u64) + 'static,
        on_init_rgb: impl Fn(Value) + 'static,
    ) -> Self {
        let on_edited = Rc::new(on_edited);
        let loading = Rc::new(RefCell::new(false));
        let baseline = Rc::new(RefCell::new(Map::new()));

        // --- Cooling page ---
        let (cooling_root, c_body) = scrolled_page();
        let c_grp = adw::PreferencesGroup::builder()
            .title(tr("Dell AWCC 散热策略与风扇控制", "Dell AWCC Cooling & Fan Control"))
            .build();
        let p_labels: Vec<&str> = PROFILE_OPTIONS.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let profile_row = adw::ComboRow::builder()
            .title(tr("散热模式 (Platform Profile)", "Cooling mode (Platform Profile)"))
            .model(&gtk::StringList::new(&p_labels))
            .build();
        let cpu_fan_row = adw::SpinRow::builder()
            .title(tr("CPU 风扇增强 (0–255)", "CPU fan boost (0–255)"))
            .adjustment(&gtk::Adjustment::new(0.0, 0.0, 255.0, 5.0, 20.0, 0.0))
            .build();
        let gpu_fan_row = adw::SpinRow::builder()
            .title(tr("GPU 风扇增强 (0–255)", "GPU fan boost (0–255)"))
            .adjustment(&gtk::Adjustment::new(0.0, 0.0, 255.0, 5.0, 20.0, 0.0))
            .build();
        c_grp.add(&profile_row);
        c_grp.add(&cpu_fan_row);
        c_grp.add(&gpu_fan_row);
        c_body.append(&c_grp);

        let ov_grp = adw::PreferencesGroup::builder()
            .title(tr("临时风扇加速（免确认直接生效）", "Temporary Fan Override"))
            .description(tr(
                "按上方 CPU/GPU 风扇滑块数值临时提高转速，到期或切换方案时自动恢复。",
                "Temporarily boosts fans to the values above and restores automatically.",
            ))
            .build();
        let dur_labels: Vec<&str> = FAN_DURATIONS.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let override_dur_row = adw::ComboRow::builder()
            .title(tr("持续时长", "Duration"))
            .model(&gtk::StringList::new(&dur_labels))
            .build();
        let ov_btn = gtk::Button::with_label(tr("启动临时风扇调节", "Apply temporary fan boost"));
        ov_btn.add_css_class("suggested-action");
        ov_btn.set_valign(gtk::Align::Center);
        let ov_act_row = adw::ActionRow::builder()
            .title(tr("立即应用临时风扇转速", "Apply temporary fan speeds now"))
            .build();
        ov_act_row.add_suffix(&ov_btn);
        ov_grp.add(&override_dur_row);
        ov_grp.add(&ov_act_row);
        c_body.append(&ov_grp);

        // --- Lighting page ---
        let (lighting_root, l_body) = scrolled_page();
        let k_grp = adw::PreferencesGroup::builder()
            .title(tr("键盘背光与唤醒", "Keyboard Backlight & Wake Triggers"))
            .build();
        let kbd_level_row = adw::SpinRow::builder()
            .title(tr("键盘背光亮度档位 (0–2)", "Keyboard backlight level (0–2)"))
            .adjustment(&gtk::Adjustment::new(1.0, 0.0, 2.0, 1.0, 1.0, 0.0))
            .build();
        let kbd_trig_row = adw::SwitchRow::builder()
            .title(tr("按键唤醒背光", "Wake on key press"))
            .build();
        let tp_trig_row = adw::SwitchRow::builder()
            .title(tr("触控板唤醒背光", "Wake on touchpad use"))
            .build();
        k_grp.add(&kbd_level_row);
        k_grp.add(&kbd_trig_row);
        k_grp.add(&tp_trig_row);
        l_body.append(&k_grp);

        let rgb_grp = adw::PreferencesGroup::builder()
            .title(tr("AlienFX 四区 RGB 键盘灯效", "AlienFX 4-Zone RGB Keyboard Lighting"))
            .build();
        let rgb_bright_row = adw::SpinRow::builder()
            .title(tr("灯效亮度 (0–100%)", "Lighting brightness (0–100%)"))
            .adjustment(&gtk::Adjustment::new(100.0, 0.0, 100.0, 5.0, 10.0, 0.0))
            .build();
        let eff_labels: Vec<&str> = RGB_EFFECTS.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let rgb_effect_row = adw::ComboRow::builder()
            .title(tr("灯效模式", "Effect mode"))
            .model(&gtk::StringList::new(&eff_labels))
            .build();
        rgb_grp.add(&rgb_bright_row);
        rgb_grp.add(&rgb_effect_row);

        let mut rgb_color_rows = Vec::new();
        for z in 1..=4 {
            let entry = adw::EntryRow::builder()
                .title(&format!("{} {z} (#RRGGBB)", tr("灯区", "Zone")))
                .text("#00A8FF")
                .build();
            rgb_grp.add(&entry);
            rgb_color_rows.push(entry);
        }

        let init_bar = hbox(10);
        let init_rgb_btn = gtk::Button::with_label(tr("首次发送四区灯效到控制器", "Initialize 4-Zone RGB Controller"));
        init_rgb_btn.add_css_class("suggested-action");
        init_rgb_btn.add_css_class("pill");
        init_bar.append(&init_rgb_btn);
        l_body.append(&rgb_grp);
        l_body.append(&init_bar);

        // Wire edit signals
        let bind_spin = |row: &adw::SpinRow| {
            let ld = loading.clone();
            let cb = on_edited.clone();
            row.connect_value_notify(move |_| {
                if !*ld.borrow() { cb(); }
            });
        };
        let bind_switch = |row: &adw::SwitchRow| {
            let ld = loading.clone();
            let cb = on_edited.clone();
            row.connect_active_notify(move |_| {
                if !*ld.borrow() { cb(); }
            });
        };
        let bind_combo = |row: &adw::ComboRow| {
            let ld = loading.clone();
            let cb = on_edited.clone();
            row.connect_selected_notify(move |_| {
                if !*ld.borrow() { cb(); }
            });
        };
        bind_combo(&profile_row);
        bind_spin(&cpu_fan_row);
        bind_spin(&gpu_fan_row);
        bind_spin(&kbd_level_row);
        bind_switch(&kbd_trig_row);
        bind_switch(&tp_trig_row);
        bind_spin(&rgb_bright_row);
        bind_combo(&rgb_effect_row);

        let page = Self {
            cooling_root,
            lighting_root,
            baseline,
            loading,
            profile_row,
            cpu_fan_row: cpu_fan_row.clone(),
            gpu_fan_row: gpu_fan_row.clone(),
            override_dur_row: override_dur_row.clone(),
            kbd_level_row,
            kbd_trig_row,
            tp_trig_row,
            rgb_bright_row: rgb_bright_row.clone(),
            rgb_effect_row: rgb_effect_row.clone(),
            rgb_color_rows: rgb_color_rows.clone(),
            init_rgb_btn: init_rgb_btn.clone(),
        };

        {
            let p = page.clone();
            ov_btn.connect_clicked(move |_| {
                let dur = FAN_DURATIONS
                    .get(p.override_dur_row.selected() as usize)
                    .map(|d| d.0)
                    .unwrap_or(300);
                let mut patch = Map::new();
                if p.cpu_fan_row.is_sensitive() {
                    patch.insert("dell_fan_cpu".into(), Value::from(p.cpu_fan_row.value().round() as i64));
                }
                if p.gpu_fan_row.is_sensitive() {
                    patch.insert("dell_fan_gpu".into(), Value::from(p.gpu_fan_row.value().round() as i64));
                }
                if !patch.is_empty() {
                    on_fan_override(patch, dur);
                }
            });
        }
        {
            let p = page.clone();
            init_rgb_btn.connect_clicked(move |_| {
                on_init_rgb(p.build_rgb_payload());
            });
        }

        page
    }

    fn build_rgb_payload(&self) -> Value {
        let eff = RGB_EFFECTS
            .get(self.rgb_effect_row.selected() as usize)
            .map(|e| e.0)
            .unwrap_or("color");
        let zones: Vec<Value> = self
            .rgb_color_rows
            .iter()
            .map(|e| {
                let hex = e.text().to_string().trim().to_string();
                let color = if hex.len() == 7 && hex.starts_with('#') { hex } else { "#00A8FF".into() };
                json!({"effect": eff, "color": color, "color2": "#000000", "duration": 2000})
            })
            .collect();
        json!({
            "brightness": self.rgb_bright_row.value().round() as i64,
            "zones": zones,
        })
    }

    pub fn load(&self, settings: &Map<String, Value>) {
        *self.loading.borrow_mut() = true;
        *self.baseline.borrow_mut() = settings.clone();
        let locked: HashSet<String> = settings
            .get("locked")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let can = |k: &str| settings.contains_key(k) && !locked.contains(k);

        if let Some(prof) = settings.get("dell_profile").and_then(Value::as_str)
            && let Some(idx) = PROFILE_OPTIONS.iter().position(|o| o.0 == prof)
        {
            self.profile_row.set_selected(idx as u32);
        }
        self.profile_row.set_sensitive(can("dell_profile"));

        if let Some(v) = settings.get("dell_fan_cpu").and_then(Value::as_f64) {
            self.cpu_fan_row.set_value(v);
        }
        self.cpu_fan_row.set_sensitive(can("dell_fan_cpu"));
        if let Some(rpm) = settings.get("dell_fan_cpu_rpm").and_then(Value::as_i64) {
            self.cpu_fan_row.set_subtitle(&format!("{} {rpm} RPM", tr("当前转速:", "Current:")));
        }

        if let Some(v) = settings.get("dell_fan_gpu").and_then(Value::as_f64) {
            self.gpu_fan_row.set_value(v);
        }
        self.gpu_fan_row.set_sensitive(can("dell_fan_gpu"));
        if let Some(rpm) = settings.get("dell_fan_gpu_rpm").and_then(Value::as_i64) {
            self.gpu_fan_row.set_subtitle(&format!("{} {rpm} RPM", tr("当前转速:", "Current:")));
        }

        if let Some(lvl) = settings.get("dell_kbd_level").and_then(Value::as_f64) {
            self.kbd_level_row.set_value(lvl);
        }
        self.kbd_level_row.set_sensitive(can("dell_kbd_level"));

        if let Some(v) = settings.get("dell_kbd_trigger_kbd").and_then(Value::as_bool) {
            self.kbd_trig_row.set_active(v);
        }
        self.kbd_trig_row.set_sensitive(can("dell_kbd_trigger_kbd"));

        if let Some(v) = settings.get("dell_kbd_trigger_touchpad").and_then(Value::as_bool) {
            self.tp_trig_row.set_active(v);
        }
        self.tp_trig_row.set_sensitive(can("dell_kbd_trigger_touchpad"));

        if let Some(rgb) = settings.get("dell_rgb").and_then(Value::as_object) {
            if let Some(b) = rgb.get("brightness").and_then(Value::as_f64) {
                self.rgb_bright_row.set_value(b);
            }
            if let Some(zones) = rgb.get("zones").and_then(Value::as_array) {
                for (i, entry) in self.rgb_color_rows.iter().enumerate() {
                    if let Some(c) = zones.get(i).and_then(|z| z.get("color")).and_then(Value::as_str) {
                        entry.set_text(c);
                    }
                }
                if let Some(eff) = zones.first().and_then(|z| z.get("effect")).and_then(Value::as_str)
                    && let Some(idx) = RGB_EFFECTS.iter().position(|e| e.0 == eff)
                {
                    self.rgb_effect_row.set_selected(idx as u32);
                }
            }
        }
        let has_rgb = settings.get("dell_rgb_available").and_then(Value::as_bool).unwrap_or(false);
        let init_done = settings.get("dell_rgb").is_some_and(|v| !v.is_null());
        self.init_rgb_btn.set_visible(has_rgb && !init_done);

        *self.loading.borrow_mut() = false;
    }

    pub fn changes(&self) -> Map<String, Value> {
        let base = self.baseline.borrow();
        let mut patch = Map::new();
        if base.is_empty() {
            return patch;
        }
        let check = |patch: &mut Map<String, Value>, key: &str, val: Value, sens: bool| {
            if sens
                && let Some(old) = base.get(key)
                && !json_eq(old, &val)
            {
                patch.insert(key.into(), val);
            }
        };
        if self.profile_row.is_sensitive()
            && let Some(&(p, _, _)) = PROFILE_OPTIONS.get(self.profile_row.selected() as usize)
        {
            check(&mut patch, "dell_profile", Value::String(p.into()), true);
        }
        check(&mut patch, "dell_fan_cpu", Value::from(self.cpu_fan_row.value().round() as i64), self.cpu_fan_row.is_sensitive());
        check(&mut patch, "dell_fan_gpu", Value::from(self.gpu_fan_row.value().round() as i64), self.gpu_fan_row.is_sensitive());
        check(&mut patch, "dell_kbd_level", Value::from(self.kbd_level_row.value().round() as i64), self.kbd_level_row.is_sensitive());
        check(&mut patch, "dell_kbd_trigger_kbd", Value::Bool(self.kbd_trig_row.is_active()), self.kbd_trig_row.is_sensitive());
        check(&mut patch, "dell_kbd_trigger_touchpad", Value::Bool(self.tp_trig_row.is_active()), self.tp_trig_row.is_sensitive());
        patch
    }
}
