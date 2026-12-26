// SPDX-License-Identifier: GPL-3.0-only
//! Threads, Per-Core C-states/Temperatures, and CPU + NVIDIA Limit Reasons Inspector.

use crate::style::{add_kv_row, fmt_opt, hbox, make_label, scrolled_page, vbox};
use corepilot_client::i18n::tr;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

#[derive(Clone)]
pub struct InspectorPage {
    pub root: gtk::ScrolledWindow,
    stack: gtk::Stack,
    cores_box: gtk::Box,
    threads_box: gtk::Box,
    limits_box: gtk::Box,
    tab_buttons: Vec<gtk::ToggleButton>,
    nvidia_logged: Rc<RefCell<BTreeSet<String>>>,
}

impl InspectorPage {
    pub fn new() -> Self {
        let (root, body) = scrolled_page();

        let segs = hbox(2);
        segs.add_css_class("segments");
        segs.set_halign(gtk::Align::Start);
        let b_cores = gtk::ToggleButton::with_label(tr("物理核心", "Physical cores"));
        let b_threads = gtk::ToggleButton::with_label(tr("逻辑线程", "Logical threads"));
        let b_limits = gtk::ToggleButton::with_label(tr("限制原因", "Limit reasons"));
        b_threads.set_group(Some(&b_cores));
        b_limits.set_group(Some(&b_cores));
        b_cores.set_active(true);
        for b in [&b_cores, &b_threads, &b_limits] {
            segs.append(b);
        }
        body.append(&segs);

        let stack = gtk::Stack::new();
        let cores_box = vbox(12);
        let threads_box = vbox(12);
        let limits_box = vbox(16);
        stack.add_named(&cores_box, Some("cores"));
        stack.add_named(&threads_box, Some("threads"));
        stack.add_named(&limits_box, Some("limits"));
        body.append(&stack);

        for (name, btn) in [("cores", &b_cores), ("threads", &b_threads), ("limits", &b_limits)] {
            let st = stack.clone();
            let nm = name.to_string();
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    st.set_visible_child_name(&nm);
                }
            });
        }

        Self {
            root,
            stack,
            cores_box,
            threads_box,
            limits_box,
            tab_buttons: vec![b_cores, b_threads, b_limits],
            nvidia_logged: Rc::new(RefCell::new(BTreeSet::new())),
        }
    }

    pub fn select(&self, idx: usize) {
        if let Some(btn) = self.tab_buttons.get(idx) {
            btn.set_active(true);
        }
    }

    pub fn reset(&self) {
        self.nvidia_logged.borrow_mut().clear();
    }

    pub fn feed(&self, sample: &Map<String, Value>, devices: &Map<String, Value>) {
        // Track NVIDIA clock reasons across session
        if let Some(gpus) = devices.get("gpus").and_then(Value::as_array) {
            let mut logged = self.nvidia_logged.borrow_mut();
            for g in gpus {
                if let Some(reasons) = g.get("clock_reasons").and_then(Value::as_array) {
                    for r in reasons.iter().filter_map(Value::as_str) {
                        if r != "Idle" && r != "Applications Clocks Setting" {
                            logged.insert(r.to_string());
                        }
                    }
                }
            }
        }

        let visible = self.stack.visible_child_name().map(|s| s.to_string()).unwrap_or_default();
        match visible.as_str() {
            "cores" => self.render_cores(sample),
            "threads" => self.render_threads(sample),
            "limits" => self.render_limits(sample, devices),
            _ => {}
        }
    }

    fn render_cores(&self, sample: &Map<String, Value>) {
        clear_box(&self.cores_box);
        let group = adw::PreferencesGroup::builder()
            .title(tr("物理核心实时状态", "Physical Core Status"))
            .build();
        if let Some(cores) = sample.get("cores").and_then(Value::as_array) {
            for c in cores {
                let id = c.get("id").map(|v| v.to_string()).unwrap_or_default();
                let load = fmt_opt(c.get("load").and_then(Value::as_f64), 1);
                let mhz = fmt_opt(c.get("mhz").and_then(Value::as_f64), 0);
                let temp = fmt_opt(c.get("temp").and_then(Value::as_f64), 0);
                let c7 = c.get("cstates").and_then(|cs| cs.get("C7")).and_then(Value::as_f64);
                let val = format!("{load}%  ·  {mhz} MHz  ·  {temp} °C  ·  C7 {}%", fmt_opt(c7, 1));
                add_kv_row(&group, &format!("{} #{id}", tr("核心", "Core")), &val);
            }
        }
        self.cores_box.append(&group);
    }

    fn render_threads(&self, sample: &Map<String, Value>) {
        clear_box(&self.threads_box);
        let group = adw::PreferencesGroup::builder()
            .title(tr("逻辑线程实时状态", "Logical Thread Status"))
            .build();
        if let Some(threads) = sample.get("threads").and_then(Value::as_array) {
            for t in threads {
                let id = t.get("id").and_then(Value::as_u64).unwrap_or(0);
                let load = fmt_opt(t.get("load").and_then(Value::as_f64), 1);
                let mhz = fmt_opt(t.get("mhz").and_then(Value::as_f64), 0);
                let c0 = fmt_opt(t.get("c0").and_then(Value::as_f64), 1);
                let vid = fmt_opt(t.get("vid").and_then(Value::as_f64), 3);
                let val = format!("{load}%  ·  {mhz} MHz  ·  C0 {c0}%  ·  VID {vid} V");
                add_kv_row(&group, &format!("CPU {id}"), &val);
            }
        }
        self.threads_box.append(&group);
    }

    fn render_limits(&self, sample: &Map<String, Value>, devices: &Map<String, Value>) {
        clear_box(&self.limits_box);
        let cpu_grp = adw::PreferencesGroup::builder()
            .title(tr("处理器限制原因 (MSR 0x64F / 0x6B0 / 0x6B1)", "Processor Limit Reasons (MSR)"))
            .build();
        if let Some(reasons) = sample.get("limit_reasons").and_then(Value::as_object) {
            for dom in ["CORE", "GPU", "RING"] {
                if let Some(entry) = reasons.get(dom).and_then(Value::as_object) {
                    let act: Vec<&str> = entry
                        .get("active")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let log: Vec<&str> = entry
                        .get("logged")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    let raw = entry.get("raw").and_then(Value::as_u64).map(|r| format!("0x{r:08X}")).unwrap_or_else(|| "—".into());
                    let text = format!(
                        "{} {}  ·  {} {}  ({raw})",
                        tr("当前:", "Active:"),
                        if act.is_empty() { tr("无", "None").to_string() } else { act.join(", ") },
                        tr("本次记录:", "Logged:"),
                        if log.is_empty() { tr("无", "None").to_string() } else { log.join(", ") },
                    );
                    add_kv_row(&cpu_grp, dom, &text);
                }
            }
        }
        self.limits_box.append(&cpu_grp);

        // NVIDIA GPU clock event reasons
        let gpu_grp = adw::PreferencesGroup::builder()
            .title(tr("NVIDIA 显卡频率限制原因", "NVIDIA GPU Clock Event Reasons"))
            .build();
        let mut found_nv = false;
        if let Some(gpus) = devices.get("gpus").and_then(Value::as_array) {
            for g in gpus {
                let vendor = g.get("vendor").and_then(Value::as_str).unwrap_or("");
                if !vendor.eq_ignore_ascii_case("NVIDIA") {
                    continue;
                }
                found_nv = true;
                let name = g.get("name").and_then(Value::as_str).unwrap_or("NVIDIA GPU");
                let st = g.get("state").and_then(Value::as_str).unwrap_or("");
                let cur = if st == "suspended" {
                    tr("显卡处于运行时休眠", "GPU suspended").to_string()
                } else {
                    let list: Vec<&str> = g
                        .get("clock_reasons")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    if list.is_empty() { tr("无限制", "None").to_string() } else { list.join(", ") }
                };
                add_kv_row(&gpu_grp, &format!("{name} ({})", tr("当前", "Current")), &cur);
            }
        }
        if found_nv {
            let hist: Vec<String> = self.nvidia_logged.borrow().iter().cloned().collect();
            add_kv_row(
                &gpu_grp,
                tr("本次监测已触发限制", "Session recorded limits"),
                &if hist.is_empty() { tr("无", "None").to_string() } else { hist.join(", ") },
            );
            self.limits_box.append(&gpu_grp);
        } else {
            let note = make_label(tr("未检测到 NVIDIA 显卡。", "No NVIDIA GPU detected."), &["caption", "dim-label"]);
            note.set_xalign(0.0);
            self.limits_box.append(&note);
        }
    }
}

fn clear_box(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}
