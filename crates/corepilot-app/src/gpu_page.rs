// SPDX-License-Identifier: GPL-3.0-only
//! GPU Tuning Page: LACT GPU profiles, NVIDIA Target Temp (85/87°C), Dynamic Boost & Live Telemetry.

use crate::style::{add_kv_row, fmt_opt, scrolled_page};
use corepilot_client::i18n::tr;
use corepilot_protocol::json_eq;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

const TEMP_TARGETS: &[(i64, &str)] = &[(85, "85 °C"), (87, "87 °C")];

#[derive(Clone)]
pub struct GpuPage {
    pub root: gtk::ScrolledWindow,
    baseline: Rc<RefCell<Map<String, Value>>>,
    loading: Rc<RefCell<bool>>,
    lact_choices: Rc<RefCell<Vec<String>>>,
    lact_row: adw::ComboRow,
    target_row: adw::ComboRow,
    boost_row: adw::SwitchRow,
    status_grp: adw::PreferencesGroup,
    live_box: gtk4::Box,
}

impl GpuPage {
    pub fn new(on_edited: impl Fn() + 'static) -> Self {
        let (root, body) = scrolled_page();
        let baseline = Rc::new(RefCell::new(Map::new()));
        let loading = Rc::new(RefCell::new(false));
        let lact_choices: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(vec!["auto".into(), "default".into()]));
        let on_edited = Rc::new(on_edited);

        let ctrl_grp = adw::PreferencesGroup::builder()
            .title(tr("显卡调校与功耗策略", "Graphics Tuning & Power Controls"))
            .description(tr(
                "通过 corepilot-gpu (LACT) 与系统服务协同管理独立显卡方案、目标温度与动态加速。",
                "Coordinates GPU profiles via corepilot-gpu (LACT), target temperature and NVIDIA Dynamic Boost.",
            ))
            .build();

        let lact_row = adw::ComboRow::builder()
            .title(tr("LACT 显卡方案", "LACT GPU profile"))
            .model(&gtk::StringList::new(&[tr("自动切换 (Auto)", "Auto"), tr("默认 (Default)", "Default")]))
            .build();

        let t_labels: Vec<&str> = TEMP_TARGETS.iter().map(|t| t.1).collect();
        let target_row = adw::ComboRow::builder()
            .title(tr("NVIDIA 显卡目标温度上限", "NVIDIA GPU target temperature"))
            .model(&gtk::StringList::new(&t_labels))
            .build();

        let boost_row = adw::SwitchRow::builder()
            .title(tr("NVIDIA 动态加速 (Dynamic Boost / nvidia-powerd)", "NVIDIA Dynamic Boost (nvidia-powerd)"))
            .subtitle(tr(
                "按方案动态分配 CPU 与 GPU 之间的共享功率预算。",
                "Dynamically shifts power budget between CPU and NVIDIA GPU.",
            ))
            .build();

        ctrl_grp.add(&lact_row);
        ctrl_grp.add(&target_row);
        ctrl_grp.add(&boost_row);
        body.append(&ctrl_grp);

        let status_grp = adw::PreferencesGroup::builder()
            .title(tr("显卡实时传感状态", "Live Graphics Telemetry"))
            .build();
        let live_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&status_grp);
        body.append(&live_box);

        {
            let ld = loading.clone();
            let cb = on_edited.clone();
            lact_row.connect_selected_notify(move |_| { if !*ld.borrow() { cb(); } });
        }
        {
            let ld = loading.clone();
            let cb = on_edited.clone();
            target_row.connect_selected_notify(move |_| { if !*ld.borrow() { cb(); } });
        }
        {
            let ld = loading.clone();
            let cb = on_edited.clone();
            boost_row.connect_active_notify(move |_| { if !*ld.borrow() { cb(); } });
        }

        Self {
            root,
            baseline,
            loading,
            lact_choices,
            lact_row,
            target_row,
            boost_row,
            status_grp,
            live_box,
        }
    }

    pub fn load(&self, settings: &Map<String, Value>) {
        *self.loading.borrow_mut() = true;
        *self.baseline.borrow_mut() = settings.clone();

        let mut keys = vec!["auto".to_string(), "default".to_string()];
        let mut labels = vec![
            tr("自动切换 (Auto)", "Auto").to_string(),
            tr("默认 (Default)", "Default").to_string(),
        ];
        if let Some(profs) = settings.get("lact_profiles").and_then(Value::as_array) {
            for p in profs.iter().filter_map(Value::as_str) {
                keys.push(format!("name:{p}"));
                labels.push(p.to_string());
            }
        }
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.lact_row.set_model(Some(&gtk::StringList::new(&refs)));
        *self.lact_choices.borrow_mut() = keys.clone();

        if let Some(cur) = settings.get("lact_profile").and_then(Value::as_str) {
            let idx = keys.iter().position(|k| k == cur).unwrap_or(0);
            self.lact_row.set_selected(idx as u32);
            self.lact_row.set_sensitive(true);
        } else {
            self.lact_row.set_sensitive(false);
        }

        if let Some(tgt) = settings.get("gpu_temp_target").and_then(Value::as_i64)
            && let Some(idx) = TEMP_TARGETS.iter().position(|t| t.0 == tgt)
        {
            self.target_row.set_selected(idx as u32);
            self.target_row.set_sensitive(true);
        } else {
            self.target_row.set_sensitive(false);
        }

        if let Some(boost) = settings.get("gpu_dynamic_boost").and_then(Value::as_bool) {
            self.boost_row.set_active(boost);
            self.boost_row.set_sensitive(true);
        } else {
            self.boost_row.set_sensitive(false);
        }

        *self.loading.borrow_mut() = false;
    }

    pub fn feed_devices(&self, devices: &Map<String, Value>) {
        while let Some(c) = self.live_box.first_child() {
            self.live_box.remove(&c);
        }
        let Some(gpus) = devices.get("gpus").and_then(Value::as_array) else { return };
        for g in gpus {
            let name = g.get("name").and_then(Value::as_str).unwrap_or("GPU");
            let pci = g.get("pci").and_then(Value::as_str).unwrap_or("");
            let grp = adw::PreferencesGroup::builder()
                .title(name)
                .description(pci)
                .build();
            let st = g.get("state").and_then(Value::as_str).unwrap_or("—");
            add_kv_row(&grp, tr("运行状态", "State"), st);
            if let Some(t) = g.get("temp").and_then(Value::as_f64) {
                add_kv_row(&grp, tr("核心温度", "Temperature"), &format!("{t:.0} °C"));
            }
            if let Some(w) = g.get("watts").and_then(Value::as_f64) {
                add_kv_row(&grp, tr("实时功耗", "Power"), &format!("{w:.1} W"));
            }
            if let Some(mhz) = g.get("mhz").and_then(Value::as_f64) {
                add_kv_row(&grp, tr("核心频率", "Core clock"), &format!("{mhz:.0} MHz"));
            }
            if let Some(mem_mhz) = g.get("memory_mhz").and_then(Value::as_f64) {
                add_kv_row(&grp, tr("显存频率", "Memory clock"), &format!("{mem_mhz:.0} MHz"));
            }
            if let (Some(used), Some(tot)) = (
                g.get("memory_used").and_then(Value::as_f64),
                g.get("memory_total").and_then(Value::as_f64),
            ) {
                add_kv_row(&grp, tr("显存使用", "VRAM"), &format!("{used:.0} / {tot:.0} MiB"));
            }
            let load = g.get("load").or_else(|| g.get("active_pct")).and_then(Value::as_f64);
            add_kv_row(&grp, tr("负载 / 活跃", "Load / Active"), &format!("{}%", fmt_opt(load, 0)));
            self.live_box.append(&grp);
        }
        let _ = &self.status_grp;
    }

    pub fn changes(&self) -> Map<String, Value> {
        let base = self.baseline.borrow();
        let mut patch = Map::new();
        if base.is_empty() {
            return patch;
        }
        if self.lact_row.is_sensitive()
            && let Some(val) = self.lact_choices.borrow().get(self.lact_row.selected() as usize).cloned()
            && let Some(old) = base.get("lact_profile")
            && !json_eq(old, &Value::String(val.clone()))
        {
            patch.insert("lact_profile".into(), Value::String(val));
        }
        if self.target_row.is_sensitive()
            && let Some(&(t, _)) = TEMP_TARGETS.get(self.target_row.selected() as usize)
            && let Some(old) = base.get("gpu_temp_target")
            && !json_eq(old, &Value::from(t))
        {
            patch.insert("gpu_temp_target".into(), Value::from(t));
        }
        if self.boost_row.is_sensitive()
            && let Some(old) = base.get("gpu_dynamic_boost")
            && !json_eq(old, &Value::Bool(self.boost_row.is_active()))
        {
            patch.insert("gpu_dynamic_boost".into(), Value::Bool(self.boost_row.is_active()));
        }
        patch
    }
}
