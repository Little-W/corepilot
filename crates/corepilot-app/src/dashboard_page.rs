// SPDX-License-Identifier: GPL-3.0-only
//! Overview Dashboard: System/CPU/Power/Cooling tabs, System-only compact GPU selector,
//! native Cairo dials and live history chart.

use crate::style::{fmt_opt, hbox, make_label, scrolled_page, vbox};
use corepilot_client::i18n::tr;
use gtk4::prelude::*;
use gtk4::{self as gtk, cairo};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::rc::Rc;

const HISTORY_LEN: usize = 90;

#[derive(Clone)]
struct DialState {
    fraction: f64,
    value_text: String,
    peak_text: String,
    accent: (f64, f64, f64),
}

#[derive(Clone)]
struct DialCard {
    btn: gtk::Button,
    area: gtk::DrawingArea,
    title_lbl: gtk::Label,
    peak_lbl: gtk::Label,
    state: Rc<RefCell<DialState>>,
}

impl DialCard {
    fn new(title: &str, accent: (f64, f64, f64)) -> Self {
        let state = Rc::new(RefCell::new(DialState {
            fraction: 0.0,
            value_text: "—".into(),
            peak_text: String::new(),
            accent,
        }));
        let area = gtk::DrawingArea::builder()
            .content_width(116)
            .content_height(92)
            .build();
        let st_draw = state.clone();
        area.set_draw_func(move |_area, cr, w, h| {
            let st = st_draw.borrow();
            draw_dial(cr, w as f64, h as f64, &st);
        });
        let title_lbl = make_label(title, &["caption", "dim-label"]);
        let peak_lbl = make_label("", &["caption", "dim-label", "numeric"]);
        let col = vbox(2);
        col.set_halign(gtk::Align::Center);
        col.append(&title_lbl);
        col.append(&area);
        col.append(&peak_lbl);
        let btn = gtk::Button::builder().child(&col).hexpand(true).build();
        btn.add_css_class("dial");
        Self { btn, area, title_lbl, peak_lbl, state }
    }

    fn set(&self, title: Option<&str>, fraction: f64, value: String, peak: String) {
        if let Some(t) = title {
            self.title_lbl.set_text(t);
        }
        {
            let mut st = self.state.borrow_mut();
            st.fraction = fraction.clamp(0.0, 1.0);
            st.value_text = value;
            st.peak_text = peak.clone();
        }
        self.peak_lbl.set_text(&peak);
        self.area.queue_draw();
    }
}

fn draw_dial(cr: &cairo::Context, w: f64, h: f64, st: &DialState) {
    let cx = w / 2.0;
    let cy = h * 0.62;
    let r = (w.min(h * 1.15) * 0.40).max(20.0);
    let start = PI * 0.78;
    let sweep = PI * 1.44;

    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_width(8.0);
    cr.set_source_rgba(0.5, 0.5, 0.55, 0.22);
    cr.arc(cx, cy, r, start, start + sweep);
    let _ = cr.stroke();

    if st.fraction > 0.005 {
        let (cr_r, cr_g, cr_b) = st.accent;
        cr.set_source_rgba(cr_r, cr_g, cr_b, 0.92);
        cr.arc(cx, cy, r, start, start + sweep * st.fraction);
        let _ = cr.stroke();
    }

    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(16.0);
    if let Ok(ext) = cr.text_extents(&st.value_text) {
        cr.set_source_rgba(0.55, 0.57, 0.62, 1.0);
        // Use high-contrast foreground neutral tint (works well on both light & dark)
        let (cr_r, cr_g, cr_b) = st.accent;
        cr.set_source_rgba(cr_r * 0.45 + 0.35, cr_g * 0.45 + 0.35, cr_b * 0.45 + 0.35, 1.0);
        cr.move_to(cx - ext.width() / 2.0 - ext.x_bearing(), cy + ext.height() / 2.0 - 2.0);
        let _ = cr.show_text(&st.value_text);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    System,
    Cpu,
    Power,
    Cooling,
}

#[derive(Default)]
struct DashboardData {
    tab: usize,
    selected_gpu_pci: String,
    gpus: Vec<Map<String, Value>>,
    cpu_load: VecDeque<f64>,
    cpu_temp: VecDeque<f64>,
    cpu_mhz: VecDeque<f64>,
    pkg_watts: VecDeque<f64>,
    gpu_load: VecDeque<f64>,
    gpu_temp: VecDeque<f64>,
    peak_cpu_temp: f64,
    peak_cpu_watts: f64,
    peak_cpu_mhz: f64,
    peak_gpu_temp: f64,
    peak_gpu_watts: f64,
    peak_fan_rpm: f64,
}

#[derive(Clone)]
pub struct DashboardPage {
    pub root: gtk::ScrolledWindow,
    state: Rc<RefCell<DashboardData>>,
    gpu_row: gtk::Box,
    gpu_dropdown: gtk::DropDown,
    gpu_note: gtk::Label,
    gpu_pcis: Rc<RefCell<Vec<String>>>,
    dials: Vec<DialCard>,
    chart: gtk::DrawingArea,
    chart_title: gtk::Label,
    limits_lbl: gtk::Label,
    status_lbl: gtk::Label,
}

impl DashboardPage {
    pub fn new(on_reset: impl Fn() + 'static, on_limits: impl Fn() + 'static) -> Self {
        let (root, body) = scrolled_page();
        let state = Rc::new(RefCell::new(DashboardData::default()));
        let gpu_pcis: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

        // Top controls: Segmented tabs + Reset + Limits
        let top = hbox(10);
        let segs = hbox(2);
        segs.add_css_class("segments");
        let t_sys = gtk::ToggleButton::with_label(tr("系统", "System"));
        let t_cpu = gtk::ToggleButton::with_label(tr("处理器", "Processor"));
        let t_pwr = gtk::ToggleButton::with_label(tr("功耗", "Power"));
        let t_cool = gtk::ToggleButton::with_label(tr("散热", "Cooling"));
        t_cpu.set_group(Some(&t_sys));
        t_pwr.set_group(Some(&t_sys));
        t_cool.set_group(Some(&t_sys));
        t_sys.set_active(true);
        for b in [&t_sys, &t_cpu, &t_pwr, &t_cool] {
            segs.append(b);
        }
        let spacer = hbox(0);
        spacer.set_hexpand(true);
        let limits_btn = gtk::Button::builder()
            .label(tr("限制原因", "Limit reasons"))
            .build();
        limits_btn.add_css_class("flat");
        let reset_btn = gtk::Button::builder()
            .icon_name("edit-clear-all-symbolic")
            .tooltip_text(tr("重置峰值和限制记录", "Reset peak readings and limits"))
            .build();
        reset_btn.add_css_class("flat");
        top.append(&segs);
        top.append(&spacer);
        top.append(&limits_btn);
        top.append(&reset_btn);
        body.append(&top);

        // Compact flat GPU selector row — shown ONLY on the "System" tab!
        let gpu_row = hbox(8);
        gpu_row.set_visible(false);
        let gpu_lbl = make_label(tr("监控显卡", "Monitored GPU"), &["caption", "dim-label"]);
        gpu_lbl.set_valign(gtk::Align::Center);
        let gpu_dropdown = gtk::DropDown::from_strings(&[]);
        gpu_dropdown.set_valign(gtk::Align::Center);
        let gpu_note = make_label("", &["caption", "dim-label"]);
        gpu_note.set_valign(gtk::Align::Center);
        gpu_note.set_hexpand(true);
        gpu_note.set_xalign(1.0);
        gpu_row.append(&gpu_lbl);
        gpu_row.append(&gpu_dropdown);
        gpu_row.append(&gpu_note);
        body.append(&gpu_row);

        // 4 Dials row
        let dials_row = hbox(12);
        dials_row.set_homogeneous(true);
        let d0 = DialCard::new(tr("CPU 负载", "CPU load"), (0.21, 0.52, 0.89));
        let d1 = DialCard::new(tr("CPU 温度", "CPU temp"), (0.90, 0.38, 0.16));
        let d2 = DialCard::new(tr("封装功耗", "Package power"), (0.18, 0.72, 0.48));
        let d3 = DialCard::new(tr("GPU 状态", "GPU status"), (0.58, 0.36, 0.85));
        for d in [&d0, &d1, &d2, &d3] {
            dials_row.append(&d.btn);
        }
        body.append(&dials_row);

        // Live history chart card
        let chart_card = vbox(8);
        chart_card.add_css_class("card");
        chart_card.add_css_class("inset");
        let chart_hdr = hbox(8);
        let chart_title = make_label(
            tr("实时曲线（CPU 负载 / 温度 / 功耗）", "Live trends (CPU load / temp / power)"),
            &["heading"],
        );
        chart_title.set_hexpand(true);
        chart_title.set_xalign(0.0);
        let limits_lbl = make_label("", &["caption", "dim-label"]);
        chart_hdr.append(&chart_title);
        chart_hdr.append(&limits_lbl);
        chart_card.append(&chart_hdr);

        let chart = gtk::DrawingArea::builder()
            .content_height(190)
            .hexpand(true)
            .build();
        let st_chart = state.clone();
        chart.set_draw_func(move |_area, cr, w, h| {
            let st = st_chart.borrow();
            draw_history_chart(cr, w as f64, h as f64, &st);
        });
        chart_card.append(&chart);
        body.append(&chart_card);

        let status_lbl = make_label("", &["caption", "dim-label", "numeric"]);
        status_lbl.set_xalign(0.0);
        body.append(&status_lbl);

        let page = Self {
            root,
            state: state.clone(),
            gpu_row: gpu_row.clone(),
            gpu_dropdown: gpu_dropdown.clone(),
            gpu_note,
            gpu_pcis: gpu_pcis.clone(),
            dials: vec![d0, d1, d2, d3],
            chart: chart.clone(),
            chart_title,
            limits_lbl,
            status_lbl,
        };

        reset_btn.connect_clicked(move |_| on_reset());
        limits_btn.connect_clicked(move |_| on_limits());

        for (idx, btn) in [t_sys, t_cpu, t_pwr, t_cool].into_iter().enumerate() {
            let p = page.clone();
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    p.state.borrow_mut().tab = idx;
                    p.update_gpu_row_visibility();
                    p.refresh_visuals(None, None);
                }
            });
        }

        let p_dd = page.clone();
        gpu_dropdown.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            let pci = p_dd.gpu_pcis.borrow().get(idx).cloned();
            if let Some(pci) = pci {
                p_dd.state.borrow_mut().selected_gpu_pci = pci;
                p_dd.refresh_visuals(None, None);
            }
        });

        page
    }

    fn current_tab(&self) -> Tab {
        match self.state.borrow().tab {
            1 => Tab::Cpu,
            2 => Tab::Power,
            3 => Tab::Cooling,
            _ => Tab::System,
        }
    }

    fn update_gpu_row_visibility(&self) {
        let count = self.gpu_pcis.borrow().len();
        self.gpu_row.set_visible(self.current_tab() == Tab::System && count > 1);
    }

    pub fn reset(&self) {
        let mut st = self.state.borrow_mut();
        st.cpu_load.clear();
        st.cpu_temp.clear();
        st.cpu_mhz.clear();
        st.pkg_watts.clear();
        st.gpu_load.clear();
        st.gpu_temp.clear();
        st.peak_cpu_temp = 0.0;
        st.peak_cpu_watts = 0.0;
        st.peak_cpu_mhz = 0.0;
        st.peak_gpu_temp = 0.0;
        st.peak_gpu_watts = 0.0;
        st.peak_fan_rpm = 0.0;
        drop(st);
        self.chart.queue_draw();
    }

    pub fn feed(&self, sample: &Map<String, Value>, devices: &Map<String, Value>) {
        let load = sample.get("load").and_then(Value::as_f64);
        let temp = sample.get("temp").and_then(Value::as_f64);
        let mhz = sample.get("mhz").and_then(Value::as_f64);
        let watts = sample.get("watts").and_then(Value::as_f64);

        let gpus: Vec<Map<String, Value>> = devices
            .get("gpus")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
            .unwrap_or_default();

        // Sync GPU dropdown items if PCI list changed
        let new_pcis: Vec<String> = gpus
            .iter()
            .filter_map(|g| g.get("pci").and_then(Value::as_str).map(str::to_string))
            .collect();
        if *self.gpu_pcis.borrow() != new_pcis && !new_pcis.is_empty() {
            let names: Vec<String> = gpus
                .iter()
                .map(|g| {
                    let name = g.get("name").and_then(Value::as_str).unwrap_or("GPU");
                    let state = g.get("state").and_then(Value::as_str).unwrap_or("");
                    if state == "suspended" {
                        format!("{name} ({})", tr("休眠", "Asleep"))
                    } else {
                        name.to_string()
                    }
                })
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            self.gpu_dropdown.set_model(Some(&gtk::StringList::new(&refs)));
            *self.gpu_pcis.borrow_mut() = new_pcis.clone();
            let cur = self.state.borrow().selected_gpu_pci.clone();
            if let Some(pos) = new_pcis.iter().position(|p| p == &cur) {
                self.gpu_dropdown.set_selected(pos as u32);
            } else {
                self.state.borrow_mut().selected_gpu_pci = new_pcis[0].clone();
                self.gpu_dropdown.set_selected(0);
            }
            self.update_gpu_row_visibility();
        }

        {
            let mut st = self.state.borrow_mut();
            st.gpus = gpus;
            if let Some(v) = load {
                push_bounded(&mut st.cpu_load, v);
            }
            if let Some(v) = temp {
                push_bounded(&mut st.cpu_temp, v);
                if v > st.peak_cpu_temp { st.peak_cpu_temp = v; }
            }
            if let Some(v) = mhz {
                push_bounded(&mut st.cpu_mhz, v);
                if v > st.peak_cpu_mhz { st.peak_cpu_mhz = v; }
            }
            if let Some(v) = watts {
                push_bounded(&mut st.pkg_watts, v);
                if v > st.peak_cpu_watts { st.peak_cpu_watts = v; }
            }
            let sel_pci = st.selected_gpu_pci.clone();
            if let Some(g) = st.gpus.iter().find(|g| g.get("pci").and_then(Value::as_str) == Some(sel_pci.as_str())).or_else(|| st.gpus.first()).cloned() {
                let gl = g.get("load").or_else(|| g.get("active_pct")).and_then(Value::as_f64);
                let gt = g.get("temp").and_then(Value::as_f64);
                let gw = g.get("watts").and_then(Value::as_f64);
                if let Some(v) = gl { push_bounded(&mut st.gpu_load, v); }
                if let Some(v) = gt {
                    push_bounded(&mut st.gpu_temp, v);
                    if v > st.peak_gpu_temp { st.peak_gpu_temp = v; }
                }
                if let Some(v) = gw && v > st.peak_gpu_watts {
                    st.peak_gpu_watts = v;
                }
            }
            if let Some(fans) = devices.get("fans").and_then(Value::as_array) {
                for f in fans {
                    if let Some(rpm) = f.get("rpm").and_then(Value::as_f64)
                        && rpm > st.peak_fan_rpm
                    {
                        st.peak_fan_rpm = rpm;
                    }
                }
            }
        }

        self.refresh_visuals(Some(sample), Some(devices));
    }

    fn refresh_visuals(&self, sample: Option<&Map<String, Value>>, devices: Option<&Map<String, Value>>) {
        let st = self.state.borrow();
        let cpu_load = st.cpu_load.back().copied();
        let cpu_temp = st.cpu_temp.back().copied();
        let cpu_mhz = st.cpu_mhz.back().copied();
        let pkg_w = st.pkg_watts.back().copied();
        let sel_gpu = st
            .gpus
            .iter()
            .find(|g| g.get("pci").and_then(Value::as_str) == Some(st.selected_gpu_pci.as_str()))
            .or_else(|| st.gpus.first());

        if let Some(g) = sel_gpu {
            if g.get("load").is_none() && g.get("active_pct").is_some() {
                self.gpu_note.set_text(tr(
                    "核显活跃比例按 RC6 休眠时间推算",
                    "iGPU active ratio derived from RC6 residency",
                ));
            } else if g.get("state").and_then(Value::as_str) == Some("suspended") {
                self.gpu_note.set_text(tr("独显当前处于运行时休眠（D3）", "dGPU is suspended (D3)"));
            } else {
                self.gpu_note.set_text("");
            }
        }

        match self.current_tab() {
            Tab::System => {
                self.chart_title.set_text(tr(
                    "实时曲线（蓝：CPU 负载 % · 橙：CPU 温度 °C · 紫：GPU 负载 %）",
                    "Live trends (Blue: CPU load % · Orange: CPU temp °C · Purple: GPU load %)",
                ));
                self.dials[0].set(
                    Some(tr("CPU 负载", "CPU load")),
                    cpu_load.unwrap_or(0.0) / 100.0,
                    format!("{}%", fmt_opt(cpu_load, 0)),
                    format!("{} MHz", fmt_opt(cpu_mhz, 0)),
                );
                self.dials[1].set(
                    Some(tr("CPU 温度", "CPU temp")),
                    cpu_temp.unwrap_or(0.0) / 100.0,
                    format!("{} °C", fmt_opt(cpu_temp, 0)),
                    format!("{} {:.0} °C", tr("峰值", "Peak"), st.peak_cpu_temp),
                );
                self.dials[2].set(
                    Some(tr("封装功耗", "Package power")),
                    pkg_w.unwrap_or(0.0) / 110.0,
                    format!("{} W", fmt_opt(pkg_w, 1)),
                    format!("{} {:.1} W", tr("峰值", "Peak"), st.peak_cpu_watts),
                );
                let g_val = sel_gpu.and_then(|g| g.get("load").or_else(|| g.get("active_pct")).and_then(Value::as_f64));
                let g_temp = sel_gpu.and_then(|g| g.get("temp").and_then(Value::as_f64));
                let g_title = if sel_gpu.is_some_and(|g| g.get("load").is_none() && g.get("active_pct").is_some()) {
                    tr("核显活跃", "iGPU active")
                } else {
                    tr("显卡负载", "GPU load")
                };
                self.dials[3].set(
                    Some(g_title),
                    g_val.unwrap_or(0.0) / 100.0,
                    if sel_gpu.and_then(|g| g.get("state").and_then(Value::as_str)) == Some("suspended") {
                        tr("休眠", "Asleep").into()
                    } else {
                        format!("{}%", fmt_opt(g_val, 0))
                    },
                    g_temp.map(|t| format!("{t:.0} °C")).unwrap_or_else(|| "—".into()),
                );
            }
            Tab::Cpu => {
                self.chart_title.set_text(tr("处理器频率与负载曲线", "Processor frequency and load"));
                self.dials[0].set(
                    Some(tr("平均频率", "Avg clock")),
                    cpu_mhz.unwrap_or(0.0) / 4800.0,
                    format!("{} MHz", fmt_opt(cpu_mhz, 0)),
                    format!("{} {:.0} MHz", tr("峰值", "Peak"), st.peak_cpu_mhz),
                );
                self.dials[1].set(
                    Some(tr("核心负载", "CPU load")),
                    cpu_load.unwrap_or(0.0) / 100.0,
                    format!("{}%", fmt_opt(cpu_load, 1)),
                    String::new(),
                );
                let vid = sample.and_then(|s| s.get("vid").and_then(Value::as_f64));
                let mult = sample.and_then(|s| s.get("multiplier").and_then(Value::as_f64));
                self.dials[2].set(
                    Some(tr("核心 VID", "Core VID")),
                    vid.unwrap_or(0.0) / 1.5,
                    format!("{} V", fmt_opt(vid, 3)),
                    String::new(),
                );
                self.dials[3].set(
                    Some(tr("当前倍频", "Multiplier")),
                    mult.unwrap_or(0.0) / 50.0,
                    format!("{}×", fmt_opt(mult, 1)),
                    String::new(),
                );
            }
            Tab::Power => {
                self.chart_title.set_text(tr("处理器与平台功耗曲线", "Processor and platform power"));
                let pwr = sample.and_then(|s| s.get("power").and_then(Value::as_object));
                let core_w = pwr.and_then(|p| p.get("core").and_then(Value::as_f64));
                let uncore_w = pwr.and_then(|p| p.get("uncore").and_then(Value::as_f64));
                let psys_w = pwr.and_then(|p| p.get("psys").and_then(Value::as_f64));
                self.dials[0].set(Some("Package"), pkg_w.unwrap_or(0.0) / 110.0, format!("{} W", fmt_opt(pkg_w, 1)), format!("{} {:.1} W", tr("峰值", "Peak"), st.peak_cpu_watts));
                self.dials[1].set(Some("IA Cores"), core_w.unwrap_or(0.0) / 100.0, format!("{} W", fmt_opt(core_w, 1)), String::new());
                self.dials[2].set(Some("Uncore / GT"), uncore_w.unwrap_or(0.0) / 40.0, format!("{} W", fmt_opt(uncore_w, 1)), String::new());
                self.dials[3].set(Some("Platform (PSys)"), psys_w.unwrap_or(0.0) / 200.0, format!("{} W", fmt_opt(psys_w, 1)), String::new());
            }
            Tab::Cooling => {
                self.chart_title.set_text(tr("温度与散热曲线", "Temperature and cooling trends"));
                let fans = devices.and_then(|d| d.get("fans").and_then(Value::as_array));
                let f0 = fans.and_then(|a| a.first()).and_then(|f| f.get("rpm").and_then(Value::as_f64));
                let f1 = fans.and_then(|a| a.get(1)).and_then(|f| f.get("rpm").and_then(Value::as_f64));
                let gt = sel_gpu.and_then(|g| g.get("temp").and_then(Value::as_f64));
                self.dials[0].set(Some(tr("CPU 温度", "CPU temp")), cpu_temp.unwrap_or(0.0) / 100.0, format!("{} °C", fmt_opt(cpu_temp, 0)), format!("{} {:.0} °C", tr("峰值", "Peak"), st.peak_cpu_temp));
                self.dials[1].set(Some(tr("GPU 温度", "GPU temp")), gt.unwrap_or(0.0) / 95.0, format!("{} °C", fmt_opt(gt, 0)), format!("{} {:.0} °C", tr("峰值", "Peak"), st.peak_gpu_temp));
                self.dials[2].set(Some(tr("CPU 风扇", "CPU fan")), f0.unwrap_or(0.0) / 5500.0, format!("{} RPM", fmt_opt(f0, 0)), String::new());
                self.dials[3].set(Some(tr("GPU 风扇", "GPU fan")), f1.unwrap_or(0.0) / 5500.0, format!("{} RPM", fmt_opt(f1, 0)), String::new());
            }
        }

        if let Some(s) = sample {
            if let Some(lims) = s.get("limits").and_then(Value::as_array) {
                let active: Vec<&str> = lims.iter().filter_map(Value::as_str).collect();
                if active.is_empty() {
                    self.limits_lbl.set_text(tr("无活动限制", "No active limits"));
                } else {
                    self.limits_lbl.set_text(&format!("{} {}", tr("限制：", "Limits: "), active.join(" · ")));
                }
            }
            let model = s.get("model").and_then(Value::as_str).unwrap_or("");
            let ac = s.get("ac").and_then(Value::as_bool);
            let bat = s.get("battery").and_then(Value::as_f64);
            let ac_txt = match ac {
                Some(true) => tr("交流电源", "AC Power"),
                Some(false) => tr("电池供电", "Battery"),
                None => "—",
            };
            self.status_lbl.set_text(&format!(
                "{model}  ·  {ac_txt}  ·  {} {}%",
                tr("电量", "Battery"),
                fmt_opt(bat, 0)
            ));
        }

        drop(st);
        self.chart.queue_draw();
    }
}

fn push_bounded(q: &mut VecDeque<f64>, val: f64) {
    if q.len() >= HISTORY_LEN {
        q.pop_front();
    }
    q.push_back(val);
}

fn draw_history_chart(cr: &cairo::Context, w: f64, h: f64, st: &DashboardData) {
    let pad = 10.0;
    let cw = (w - pad * 2.0).max(10.0);
    let ch = (h - pad * 2.0).max(10.0);

    // Subtle horizontal grid lines
    cr.set_line_width(1.0);
    cr.set_source_rgba(0.5, 0.5, 0.55, 0.16);
    for i in 0..=4 {
        let y = pad + ch * (i as f64) / 4.0;
        cr.move_to(pad, y);
        cr.line_to(pad + cw, y);
        let _ = cr.stroke();
    }

    let draw_series = |data: &VecDeque<f64>, max_val: f64, rgb: (f64, f64, f64)| {
        if data.len() < 2 {
            return;
        }
        cr.set_line_width(2.0);
        cr.set_source_rgba(rgb.0, rgb.1, rgb.2, 0.90);
        let step = cw / ((HISTORY_LEN - 1) as f64);
        let offset = (HISTORY_LEN - data.len()) as f64;
        for (i, &v) in data.iter().enumerate() {
            let x = pad + (offset + i as f64) * step;
            let frac = (v / max_val).clamp(0.0, 1.0);
            let y = pad + ch * (1.0 - frac);
            if i == 0 {
                cr.move_to(x, y);
            } else {
                cr.line_to(x, y);
            }
        }
        let _ = cr.stroke();
    };

    match st.tab {
        1 => {
            draw_series(&st.cpu_mhz, 4800.0, (0.21, 0.52, 0.89));
            draw_series(&st.cpu_load, 100.0, (0.18, 0.72, 0.48));
        }
        2 => {
            draw_series(&st.pkg_watts, 115.0, (0.18, 0.72, 0.48));
            draw_series(&st.cpu_temp, 100.0, (0.90, 0.38, 0.16));
        }
        3 => {
            draw_series(&st.cpu_temp, 100.0, (0.90, 0.38, 0.16));
            draw_series(&st.gpu_temp, 100.0, (0.58, 0.36, 0.85));
        }
        _ => {
            draw_series(&st.cpu_load, 100.0, (0.21, 0.52, 0.89));
            draw_series(&st.cpu_temp, 100.0, (0.90, 0.38, 0.16));
            draw_series(&st.gpu_load, 100.0, (0.58, 0.36, 0.85));
        }
    }
}
