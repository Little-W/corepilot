// SPDX-License-Identifier: GPL-3.0-only
//! Processor Speed, Power & Heat, and Voltage Offset tuning pages.

use crate::style::scrolled_page;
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

const EPP_CHOICES: &[(&str, &str, &str)] = &[
    ("performance", "性能优先 (performance)", "Performance"),
    ("balance_performance", "均衡偏性能 (balance_performance)", "Balance performance"),
    ("balance_power", "均衡偏节能 (balance_power)", "Balance power"),
    ("power", "极致节能 (power)", "Power saver"),
];

const CLOCK_MODS: &[f64] = &[50.0, 62.5, 75.0, 87.5, 100.0];

const VOLTAGE_DOMAINS: &[(&str, &str, &str)] = &[
    ("core", "处理器核心 (Core)", "CPU Core"),
    ("cache", "环形总线与缓存 (Cache / Ring)", "CPU Cache / Ring"),
    ("gpu", "集成显卡 (Intel GPU)", "Integrated GPU"),
    ("uncore", "系统代理 (System Agent / Uncore)", "System Agent / Uncore"),
    ("analogio", "模拟 I/O (Analog I/O)", "Analog I/O"),
];

#[derive(Clone)]
pub struct ControlsPages {
    pub frequency_root: gtk::ScrolledWindow,
    pub power_root: gtk::ScrolledWindow,
    pub voltage_root: gtk::ScrolledWindow,
    baseline: Rc<RefCell<Map<String, Value>>>,
    loading: Rc<RefCell<bool>>,
    // Frequency controls
    turbo_row: adw::SwitchRow,
    min_perf_row: adw::SpinRow,
    max_perf_row: adw::SpinRow,
    epp_row: adw::ComboRow,
    epb_row: adw::SpinRow,
    ring_min_row: adw::SpinRow,
    ring_max_row: adw::SpinRow,
    c1e_row: adw::SwitchRow,
    clock_mod_row: adw::ComboRow,
    ratio_rows: Vec<adw::SpinRow>,
    // Power controls
    pl1_row: adw::SpinRow,
    pl2_row: adw::SpinRow,
    mmio_pl1_row: adw::SpinRow,
    mmio_pl2_row: adw::SpinRow,
    temp_limit_row: adw::SpinRow,
    // Voltage controls
    voltage_rows: Vec<(&'static str, adw::SpinRow)>,
}

impl ControlsPages {
    pub fn new(on_edited: impl Fn() + 'static) -> Self {
        let on_edited = Rc::new(on_edited);
        let loading = Rc::new(RefCell::new(false));
        let baseline = Rc::new(RefCell::new(Map::new()));

        // --- Frequency page ---
        let (frequency_root, f_body) = scrolled_page();
        let f_grp = adw::PreferencesGroup::builder()
            .title(tr("睿频与能效调度", "Turbo & Energy Scaling"))
            .build();
        let turbo_row = adw::SwitchRow::builder()
            .title(tr("启用睿频加速 (Turbo Boost)", "Enable Turbo Boost"))
            .build();
        let min_perf_row = adw::SpinRow::builder()
            .title(tr("最低性能百分比 (%)", "Minimum performance (%)"))
            .adjustment(&gtk::Adjustment::new(8.0, 1.0, 100.0, 1.0, 5.0, 0.0))
            .build();
        let max_perf_row = adw::SpinRow::builder()
            .title(tr("最高性能百分比 (%)", "Maximum performance (%)"))
            .adjustment(&gtk::Adjustment::new(100.0, 1.0, 100.0, 1.0, 5.0, 0.0))
            .build();
        let epp_labels: Vec<&str> = EPP_CHOICES.iter().map(|&(_, zh, en)| tr(zh, en)).collect();
        let epp_row = adw::ComboRow::builder()
            .title(tr("能效偏好 (EPP)", "Energy performance preference (EPP)"))
            .model(&gtk::StringList::new(&epp_labels))
            .build();
        let epb_row = adw::SpinRow::builder()
            .title(tr("能效偏置 (EPB 0–15)", "Energy perf bias (EPB 0–15)"))
            .adjustment(&gtk::Adjustment::new(6.0, 0.0, 15.0, 1.0, 2.0, 0.0))
            .build();
        let ring_min_row = adw::SpinRow::builder()
            .title(tr("Ring 最低倍频 (×100 MHz)", "Min Ring multiplier (×100 MHz)"))
            .adjustment(&gtk::Adjustment::new(8.0, 8.0, 46.0, 1.0, 2.0, 0.0))
            .build();
        let ring_max_row = adw::SpinRow::builder()
            .title(tr("Ring 最高倍频 (×100 MHz)", "Max Ring multiplier (×100 MHz)"))
            .adjustment(&gtk::Adjustment::new(38.0, 8.0, 46.0, 1.0, 2.0, 0.0))
            .build();
        let c1e_row = adw::SwitchRow::builder()
            .title(tr("启用 C1E 增强空闲状态", "Enable C1E enhanced halt"))
            .build();
        let cm_labels: Vec<String> = CLOCK_MODS.iter().map(|v| format!("{v}%")).collect();
        let cm_refs: Vec<&str> = cm_labels.iter().map(String::as_str).collect();
        let clock_mod_row = adw::ComboRow::builder()
            .title(tr("时钟调制占空比", "Clock modulation duty"))
            .model(&gtk::StringList::new(&cm_refs))
            .build();
        for w in [
            turbo_row.clone().upcast::<gtk::Widget>(),
            min_perf_row.clone().upcast(),
            max_perf_row.clone().upcast(),
            epp_row.clone().upcast(),
            epb_row.clone().upcast(),
            ring_min_row.clone().upcast(),
            ring_max_row.clone().upcast(),
            c1e_row.clone().upcast(),
            clock_mod_row.clone().upcast(),
        ] {
            f_grp.add(&w);
        }
        f_body.append(&f_grp);

        let r_grp = adw::PreferencesGroup::builder()
            .title(tr("各活跃核心数睿频倍频上限", "Per-Core Active Turbo Ratio Limits"))
            .description(tr(
                "需满足 1 核 ≥ 2 核 ≥ … ≥ 8 核的非递增顺序（单位 ×100 MHz）。",
                "Must be non-increasing from 1-core to 8-core (in ×100 MHz steps).",
            ))
            .build();
        let mut ratio_rows = Vec::new();
        for i in 1..=8 {
            let row = adw::SpinRow::builder()
                .title(&format!("{} {i} {}", tr("活跃", "Active"), tr("核倍频", "core ratio")))
                .adjustment(&gtk::Adjustment::new(45.0, 8.0, 50.0, 1.0, 2.0, 0.0))
                .build();
            r_grp.add(&row);
            ratio_rows.push(row);
        }
        f_body.append(&r_grp);

        // --- Power & Heat page ---
        let (power_root, p_body) = scrolled_page();
        let p_grp = adw::PreferencesGroup::builder()
            .title(tr("封装功耗上限 (MSR RAPL)", "Package Power Limits (MSR RAPL)"))
            .build();
        let pl1_row = adw::SpinRow::builder()
            .title(tr("持续功耗上限 PL1 (W)", "Long-term power limit PL1 (W)"))
            .adjustment(&gtk::Adjustment::new(45.0, 5.0, 150.0, 1.0, 5.0, 0.0))
            .digits(1)
            .build();
        let pl2_row = adw::SpinRow::builder()
            .title(tr("短时功耗上限 PL2 (W)", "Short-term power limit PL2 (W)"))
            .adjustment(&gtk::Adjustment::new(90.0, 5.0, 160.0, 1.0, 5.0, 0.0))
            .digits(1)
            .build();
        p_grp.add(&pl1_row);
        p_grp.add(&pl2_row);
        p_body.append(&p_grp);

        let m_grp = adw::PreferencesGroup::builder()
            .title(tr("MCHBAR MMIO 功耗与温控上限", "MCHBAR MMIO Power & Thermal Limits"))
            .build();
        let mmio_pl1_row = adw::SpinRow::builder()
            .title(tr("MMIO 持续功耗 PL1 (W)", "MMIO long-term power PL1 (W)"))
            .adjustment(&gtk::Adjustment::new(45.0, 5.0, 150.0, 1.0, 5.0, 0.0))
            .digits(1)
            .build();
        let mmio_pl2_row = adw::SpinRow::builder()
            .title(tr("MMIO 短时功耗 PL2 (W)", "MMIO short-term power PL2 (W)"))
            .adjustment(&gtk::Adjustment::new(90.0, 5.0, 160.0, 1.0, 5.0, 0.0))
            .digits(1)
            .build();
        let temp_limit_row = adw::SpinRow::builder()
            .title(tr("TCC 温控上限 (°C)", "TCC temperature limit (°C)"))
            .adjustment(&gtk::Adjustment::new(100.0, 50.0, 100.0, 1.0, 5.0, 0.0))
            .build();
        m_grp.add(&mmio_pl1_row);
        m_grp.add(&mmio_pl2_row);
        m_grp.add(&temp_limit_row);
        p_body.append(&m_grp);

        // --- Voltage page ---
        let (voltage_root, v_body) = scrolled_page();
        let v_grp = adw::PreferencesGroup::builder()
            .title(tr("处理器电压偏移 (OC Mailbox)", "CPU Voltage Offsets (OC Mailbox)"))
            .description(tr(
                "负值表示降压（单位 mV）。过高降压可能导致系统不稳定，应用后需在 25 秒内确认。",
                "Negative values undervolt (in mV). Excessive undervolting can cause instability; confirm within 25s.",
            ))
            .build();
        let mut voltage_rows = Vec::new();
        for &(key, zh, en) in VOLTAGE_DOMAINS {
            let row = adw::SpinRow::builder()
                .title(tr(zh, en))
                .adjustment(&gtk::Adjustment::new(0.0, -250.0, 50.0, 5.0, 10.0, 0.0))
                .digits(1)
                .build();
            v_grp.add(&row);
            voltage_rows.push((key, row));
        }
        v_body.append(&v_grp);

        // Connect change notifications
        let connect_spin = |row: &adw::SpinRow| {
            let ld = loading.clone();
            let cb = on_edited.clone();
            row.connect_value_notify(move |_| {
                if !*ld.borrow() {
                    cb();
                }
            });
        };
        let connect_switch = |row: &adw::SwitchRow| {
            let ld = loading.clone();
            let cb = on_edited.clone();
            row.connect_active_notify(move |_| {
                if !*ld.borrow() {
                    cb();
                }
            });
        };
        let connect_combo = |row: &adw::ComboRow| {
            let ld = loading.clone();
            let cb = on_edited.clone();
            row.connect_selected_notify(move |_| {
                if !*ld.borrow() {
                    cb();
                }
            });
        };

        connect_switch(&turbo_row);
        connect_spin(&min_perf_row);
        connect_spin(&max_perf_row);
        connect_combo(&epp_row);
        connect_spin(&epb_row);
        connect_spin(&ring_min_row);
        connect_spin(&ring_max_row);
        connect_switch(&c1e_row);
        connect_combo(&clock_mod_row);
        for r in &ratio_rows {
            connect_spin(r);
        }
        connect_spin(&pl1_row);
        connect_spin(&pl2_row);
        connect_spin(&mmio_pl1_row);
        connect_spin(&mmio_pl2_row);
        connect_spin(&temp_limit_row);
        for (_, r) in &voltage_rows {
            connect_spin(r);
        }

        Self {
            frequency_root,
            power_root,
            voltage_root,
            baseline,
            loading,
            turbo_row,
            min_perf_row,
            max_perf_row,
            epp_row,
            epb_row,
            ring_min_row,
            ring_max_row,
            c1e_row,
            clock_mod_row,
            ratio_rows,
            pl1_row,
            pl2_row,
            mmio_pl1_row,
            mmio_pl2_row,
            temp_limit_row,
            voltage_rows,
        }
    }

    pub fn load(&self, settings: &Map<String, Value>) {
        *self.loading.borrow_mut() = true;
        *self.baseline.borrow_mut() = settings.clone();
        let locked: HashSet<String> = settings
            .get("locked")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let can_edit = |k: &str| settings.contains_key(k) && !locked.contains(k);

        if let Some(v) = settings.get("turbo").and_then(Value::as_bool) {
            self.turbo_row.set_active(v);
        }
        self.turbo_row.set_sensitive(can_edit("turbo"));

        for (k, row) in [
            ("min_perf_pct", &self.min_perf_row),
            ("max_perf_pct", &self.max_perf_row),
            ("epb", &self.epb_row),
            ("ring_min", &self.ring_min_row),
            ("ring_max", &self.ring_max_row),
            ("pl1", &self.pl1_row),
            ("pl2", &self.pl2_row),
            ("mmio_pl1", &self.mmio_pl1_row),
            ("mmio_pl2", &self.mmio_pl2_row),
            ("temp_limit", &self.temp_limit_row),
        ] {
            if let Some(v) = settings.get(k).and_then(Value::as_f64) {
                row.set_value(v);
            }
            row.set_sensitive(can_edit(k));
        }

        if let Some(epp) = settings.get("epp").and_then(Value::as_str)
            && let Some(idx) = EPP_CHOICES.iter().position(|c| c.0 == epp)
        {
            self.epp_row.set_selected(idx as u32);
        }
        self.epp_row.set_sensitive(can_edit("epp"));

        if let Some(v) = settings.get("c1e").and_then(Value::as_bool) {
            self.c1e_row.set_active(v);
        }
        self.c1e_row.set_sensitive(can_edit("c1e"));

        if let Some(cm) = settings.get("clock_modulation").and_then(Value::as_f64)
            && let Some(idx) = CLOCK_MODS.iter().position(|&c| (c - cm).abs() < 0.1)
        {
            self.clock_mod_row.set_selected(idx as u32);
        }
        self.clock_mod_row.set_sensitive(can_edit("clock_modulation"));

        if let Some(ratios) = settings.get("ratios").and_then(Value::as_array) {
            for (i, row) in self.ratio_rows.iter().enumerate() {
                if let Some(v) = ratios.get(i).and_then(Value::as_f64) {
                    row.set_value(v);
                }
                row.set_sensitive(can_edit("ratios"));
            }
        } else {
            for row in &self.ratio_rows {
                row.set_sensitive(false);
            }
        }

        let offsets = settings.get("offsets").and_then(Value::as_object);
        let oc_locked = locked.contains("offsets");
        for &(dom, ref row) in &self.voltage_rows {
            if let Some(v) = offsets.and_then(|o| o.get(dom)).and_then(Value::as_f64) {
                row.set_value(v);
                row.set_sensitive(!oc_locked);
            } else {
                row.set_sensitive(false);
            }
        }

        *self.loading.borrow_mut() = false;
    }

    pub fn changes(&self) -> Map<String, Value> {
        let base = self.baseline.borrow();
        let mut patch = Map::new();
        if base.is_empty() {
            return patch;
        }
        let check_val = |patch: &mut Map<String, Value>, key: &str, new_v: Value, row_sens: bool| {
            if row_sens
                && let Some(old_v) = base.get(key)
                && !json_eq(old_v, &new_v)
            {
                patch.insert(key.into(), new_v);
            }
        };

        check_val(&mut patch, "turbo", Value::Bool(self.turbo_row.is_active()), self.turbo_row.is_sensitive());
        check_val(&mut patch, "min_perf_pct", Value::from(self.min_perf_row.value().round() as i64), self.min_perf_row.is_sensitive());
        check_val(&mut patch, "max_perf_pct", Value::from(self.max_perf_row.value().round() as i64), self.max_perf_row.is_sensitive());
        if self.epp_row.is_sensitive()
            && let Some(&(epp, _, _)) = EPP_CHOICES.get(self.epp_row.selected() as usize)
        {
            check_val(&mut patch, "epp", Value::String(epp.into()), true);
        }
        check_val(&mut patch, "epb", Value::from(self.epb_row.value().round() as i64), self.epb_row.is_sensitive());
        check_val(&mut patch, "ring_min", Value::from(self.ring_min_row.value().round() as i64), self.ring_min_row.is_sensitive());
        check_val(&mut patch, "ring_max", Value::from(self.ring_max_row.value().round() as i64), self.ring_max_row.is_sensitive());
        check_val(&mut patch, "c1e", Value::Bool(self.c1e_row.is_active()), self.c1e_row.is_sensitive());
        if self.clock_mod_row.is_sensitive()
            && let Some(&cm) = CLOCK_MODS.get(self.clock_mod_row.selected() as usize)
        {
            check_val(&mut patch, "clock_modulation", Value::from(cm), true);
        }
        if self.ratio_rows.first().is_some_and(|r| r.is_sensitive()) {
            let ratios: Vec<Value> = self
                .ratio_rows
                .iter()
                .map(|r| Value::from(r.value().round() as i64))
                .collect();
            check_val(&mut patch, "ratios", Value::Array(ratios), true);
        }

        for (key, row, is_int) in [
            ("pl1", &self.pl1_row, false),
            ("pl2", &self.pl2_row, false),
            ("mmio_pl1", &self.mmio_pl1_row, false),
            ("mmio_pl2", &self.mmio_pl2_row, false),
            ("temp_limit", &self.temp_limit_row, true),
        ] {
            let v = if is_int {
                Value::from(row.value().round() as i64)
            } else {
                Value::from((row.value() * 10.0).round() / 10.0)
            };
            check_val(&mut patch, key, v, row.is_sensitive());
        }

        if let Some(old_offs) = base.get("offsets").and_then(Value::as_object) {
            let mut off_patch = Map::new();
            for &(dom, ref row) in &self.voltage_rows {
                if row.is_sensitive()
                    && let Some(old_v) = old_offs.get(dom).and_then(Value::as_f64)
                {
                    let cur = (row.value() * 10.0).round() / 10.0;
                    if (cur - old_v).abs() > 0.2 {
                        off_patch.insert(dom.into(), json!(cur));
                    }
                }
            }
            if !off_patch.is_empty() {
                patch.insert("offsets".into(), Value::Object(off_patch));
            }
        }
        patch
    }
}
