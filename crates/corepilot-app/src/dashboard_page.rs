// SPDX-License-Identifier: GPL-3.0-only
//! Live performance, cooling, graphics and system readings.

mod meters;

use crate::canvas::CachedCanvas;
use crate::style::*;
use adw::prelude::*;
use corepilot_client::i18n::tr;
use gtk4::{self as gtk, cairo, pango};
use libadwaita as adw;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::f64::consts::{PI, TAU};
use std::rc::Rc;

type Object = Map<String, Value>;
type Color = (f64, f64, f64);
const COLORS: [Color; 4] = [
    (0.20, 0.54, 0.94),
    (0.93, 0.49, 0.22),
    (0.57, 0.45, 0.89),
    (0.08, 0.66, 0.67),
];
const PERFORMANCE: usize = 0;
const COOLING: usize = 1;
const GRAPHICS: usize = 2;
const SYSTEM: usize = 3;
const GROUPS: usize = 4;
const PER_TAB: usize = 4;
const N_METRICS: usize = GROUPS * PER_TAB;
const GPU_FIELDS: [usize; 6] = [6, 7, 8, 9, 10, 11];
const HISTORY_LEN: usize = 1210;

struct Metric {
    title: &'static str,
    unit: &'static str,
    max: f64,
    scale: f64,
    digits: usize,
}

impl Metric {
    fn format(&self, reading: Option<f64>) -> String {
        fmt_opt(reading.map(|v| v / self.scale), self.digits)
    }
}

fn metrics(active: bool) -> [Metric; N_METRICS] {
    let m = |title, unit, max, scale, digits| Metric {
        title,
        unit,
        max,
        scale,
        digits,
    };
    [
        m(tr("忙碌频率", "Active clock"), "GHz", 5000., 1000., 2),
        m(tr("封装温度", "Package temp."), "°C", 100., 1., 0),
        m(tr("封装功耗", "Package power"), "W", 150., 1., 1),
        m(tr("处理器负载", "CPU load"), "%", 100., 1., 0),
        m(tr("CPU 温度", "CPU temp."), "°C", 100., 1., 0),
        m(tr("CPU 风扇", "CPU fan"), "%", 100., 1., 0),
        m(tr("GPU 温度", "GPU temp."), "°C", 100., 1., 0),
        m(tr("GPU 风扇", "GPU fan"), "%", 100., 1., 0),
        m(
            if active {
                tr("GPU 活跃时间", "GPU active time")
            } else {
                tr("显卡负载", "GPU load")
            },
            "%",
            100.,
            1.,
            0,
        ),
        m(tr("显卡功耗", "GPU power"), "W", 150., 1., 1),
        m(tr("显存使用率", "VRAM usage"), "%", 100., 1., 0),
        m(tr("核心频率", "GPU clock"), "MHz", 3000., 1., 0),
        m(tr("内存使用率", "Memory usage"), "%", 100., 1., 0),
        m(tr("交换空间", "Swap usage"), "%", 100., 1., 0),
        m(tr("根文件系统", "Root usage"), "%", 100., 1., 0),
        m(tr("电池电量", "Battery"), "%", 100., 1., 0),
    ]
}

fn reading(v: Option<&Value>, max: f64) -> Option<f64> {
    v?.as_f64()
        .filter(|x| x.is_finite() && *x >= 0. && *x <= max)
}
fn percent(val: Option<f64>, max: Option<f64>) -> Option<f64> {
    let max = max.filter(|m| *m > 0.)?;
    Some((10000. * val? / max).round().min(10000.) / 100.)
}
fn gpu_key(g: &Value, i: usize) -> String {
    g["pci"]
        .as_str()
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}:{i}", g["vendor"].as_str().unwrap_or("GPU")))
}
fn asleep(g: &Value) -> bool {
    matches!(
        g["state"].as_str(),
        Some("suspended" | "suspending" | "resuming")
    )
}

#[derive(Default)]
struct Sources {
    gpus: Vec<Value>,
    fans: Vec<Value>,
    usage: Value,
    battery: Value,
    max_rpm: [Option<f64>; 2],
    selected: Option<String>,
}
impl Sources {
    fn update(&mut self, dev: &Object, settings: &Object) -> bool {
        self.battery = dev.get("battery").cloned().unwrap_or_default();
        self.gpus = dev
            .get("gpus")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.fans = dev
            .get("fans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        self.max_rpm =
            ["dell_fan_cpu_max", "dell_fan_gpu_max"].map(|k| reading(settings.get(k), f64::MAX));
        if let Some(key) = self.selected.as_ref()
            && self
                .gpus
                .iter()
                .enumerate()
                .any(|(i, g)| gpu_key(g, i) == *key)
        {
            return false;
        }
        let prior = self.selected.take();
        if !self.gpus.is_empty() {
            let i = self
                .gpus
                .iter()
                .position(|g| g["vendor"] != "Intel")
                .unwrap_or(0);
            self.selected = Some(gpu_key(&self.gpus[i], i));
        }
        prior.is_some()
    }

    fn gpu(&self) -> &Value {
        self.gpus
            .iter()
            .enumerate()
            .find(|(i, g)| self.selected.as_deref() == Some(gpu_key(g, *i).as_str()))
            .map(|(_, g)| g)
            .unwrap_or(&Value::Null)
    }

    fn status(&self) -> String {
        let gpu = self.gpu();
        let mut status = Vec::new();
        if !asleep(gpu) {
            if let Some(v) = reading(gpu.get("active_pct"), 100.) {
                status.push(format!("{} {v:.1}%", tr("活跃时间", "Active time")));
            }
            if let Some(v) = reading(gpu.get("mhz"), f64::MAX) {
                status.push(format!("{} {v:.0} MHz", tr("频率", "Clock")));
            }
        } else if gpu["state"] != "resuming" {
            status.push(tr("显卡已休眠", "GPU suspended").to_owned());
        }
        status.join("   ·   ")
    }

    fn fan_speed(&self, role: usize, fallback: Option<f64>) -> (Option<f64>, Option<f64>) {
        let name = ["cpu", "gpu"][role];
        let fan = self
            .fans
            .iter()
            .filter(|f| {
                f["name"]
                    .as_str()
                    .unwrap_or("")
                    .split(|c: char| c.is_whitespace() || c == '_')
                    .any(|s| s.eq_ignore_ascii_case(name))
            })
            .min_by_key(|f| f["source"] != "alienware_wmi");
        let rpm = reading(fan.and_then(|f| f.get("rpm")), f64::MAX).or(fallback);
        let max = reading(fan.and_then(|f| f.get("max_rpm")), f64::MAX)
            .filter(|v| *v > 0.)
            .or(self.max_rpm[role]);
        (rpm, max)
    }

    fn fan(&self, role: usize, fallback: Option<f64>) -> Option<f64> {
        let (rpm, max) = self.fan_speed(role, fallback);
        percent(rpm, max)
    }

    fn record(&self, s: &Object) -> Record {
        let selected = self.gpu();
        let gpu = if asleep(selected) {
            &Value::Null
        } else {
            selected
        };
        let intel = selected["vendor"] == "Intel";
        let load = reading(gpu.get("load"), 100.);
        let active = reading(gpu.get("active_pct"), 100.).filter(|_| intel && load.is_none());
        let gpu_fan = reading(gpu.get("fan_pct"), 100.);
        let temp = reading(s.get("temp"), 150.);
        let used = |key, total| {
            let amount = reading(self.usage.get(key), f64::MAX)?;
            let capacity = reading(self.usage.get(total), f64::MAX)?;
            percent(Some(amount).filter(|v| *v <= capacity), Some(capacity))
        };
        let values = [
            reading(s.get("mhz"), f64::MAX),
            temp,
            reading(s.get("watts"), f64::MAX),
            reading(s.get("load"), 100.),
            temp,
            self.fan(0, reading(s.get("fan"), f64::MAX)),
            reading(gpu.get("temp"), 150.),
            if intel {
                gpu_fan
            } else {
                self.fan(1, None).or(gpu_fan)
            },
            load.or(active),
            if selected["shared_memory"] == true {
                reading(gpu.get("requested_mhz"), f64::MAX)
            } else {
                reading(gpu.get("watts"), f64::MAX)
            },
            if selected["shared_memory"] == true {
                reading(gpu.get("memory_used"), f64::MAX)
            } else {
                percent(
                    reading(gpu.get("memory_used"), f64::MAX),
                    reading(gpu.get("memory_total"), f64::MAX),
                )
            },
            reading(gpu.get("mhz"), f64::MAX),
            used("used", "total"),
            used("swap_used", "swap"),
            used("root_used", "root_total"),
            reading(self.battery.get("percent"), 100.).or_else(|| reading(s.get("battery"), 100.)),
        ];
        Record {
            values,
            active_time: active.is_some(),
            time: s.get("time").and_then(Value::as_str).unwrap_or("").into(),
            at: s
                .get("monotonic")
                .and_then(Value::as_f64)
                .unwrap_or_else(|| gtk::glib::monotonic_time() as f64 / 1e6),
        }
    }
}

#[derive(Default)]
struct Record {
    values: [Option<f64>; N_METRICS],
    active_time: bool,
    time: String,
    at: f64,
}

#[derive(Default)]
struct History {
    records: VecDeque<Record>,
    peaks: [Option<f64>; N_METRICS],
    limits: Vec<(String, String)>,
    latest: Object,
    sources: Sources,
}

impl History {
    fn metrics(&self, active: bool) -> [Metric; N_METRICS] {
        let mut result = metrics(active);
        let gpu = self.sources.gpu();
        if gpu["shared_memory"] == true {
            // The graph scale follows the observed peak. Shared system pages
            // have no dedicated VRAM capacity to use as a denominator.
            let peak = self.peaks[10].unwrap_or_default().max(1024.);
            result[10] = Metric {
                title: tr("共享显存估算", "Shared memory est."),
                unit: "MiB",
                max: 2f64.powf(peak.log2().ceil()),
                scale: 1.,
                digits: 0,
            };
            result[11].title = tr("实际频率", "Actual clock");
            if let Some(max) = reading(gpu.get("max_mhz"), 10000.).filter(|v| *v > 0.) {
                result[11].max = max.max(self.peaks[11].unwrap_or_default());
            }
            result[9] = Metric {
                title: tr("请求频率", "Requested clock"),
                max: result[11].max.max(self.peaks[9].unwrap_or_default()),
                ..result[11]
            };
        }
        result
    }

    fn push(&mut self, sample: &Object) {
        let r = self.sources.record(sample);
        for (peak, v) in self.peaks.iter_mut().zip(r.values) {
            if let Some(v) = v {
                *peak = Some(peak.unwrap_or(0.).max(v));
            }
        }
        for why in sample
            .get("limits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(p) = self.limits.iter_mut().find(|(k, _)| k == why) {
                p.1 = r.time.clone();
            } else {
                self.limits.push((why.into(), r.time.clone()));
            }
        }
        if self.records.len() >= HISTORY_LEN {
            self.records.pop_front();
        }
        self.records.push_back(r);
        self.latest = sample.clone();
    }
    fn reset(&mut self) {
        self.peaks = self.records.back().map(|r| r.values).unwrap_or_default();
        self.limits.clear();
    }
    fn change_gpu(&mut self) {
        for k in GPU_FIELDS {
            self.peaks[k] = None;
        }
        for r in &mut self.records {
            for k in GPU_FIELDS {
                r.values[k] = None;
            }
        }
        if let Some(r) = self.records.back_mut() {
            let current = self.sources.record(&self.latest);
            for k in GPU_FIELDS {
                r.values[k] = current.values[k];
                self.peaks[k] = current.values[k];
            }
            r.active_time = current.active_time;
        }
    }
    fn nearest(&self, seconds_ago: f64) -> Option<&Record> {
        let t = self.records.back()?.at - seconds_ago;
        if t < self.records.front()?.at - 1.0 {
            return None;
        }
        let i = self.records.partition_point(|r| r.at < t);
        let prior = &self.records[i.saturating_sub(1)];
        Some(
            self.records
                .get(i)
                .filter(|r| (r.at - t).abs() < (prior.at - t).abs())
                .unwrap_or(prior),
        )
    }
}

struct Dial {
    btn: gtk::Button,
    title: gtk::Label,
    value: gtk::Label,
    unit: gtk::Label,
    peak: gtk::Label,
    fraction: Rc<Cell<f64>>,
    animation: adw::TimedAnimation,
}
impl Dial {
    fn new((r, g, b): Color) -> Self {
        let btn = gtk::Button::builder()
            .hexpand(true)
            .css_classes(["dial"])
            .build();
        let area = CachedCanvas::new();
        area.set_content_height(90);
        let fraction = Rc::new(Cell::new(0.0));
        let value_draw = fraction.clone();
        area.set_draw_func(move |_, c, w, h| {
            let (w, h) = (w as f64, h as f64);
            c.set_line_cap(cairo::LineCap::Round);
            c.set_line_width(6.);
            for (f, a) in [(1., 0.17), (value_draw.get(), 1.)] {
                if f > 0. {
                    c.set_source_rgba(r, g, b, a);
                    c.arc(
                        w / 2.,
                        h * 0.59,
                        (w * 0.43).min(h * 0.51),
                        PI * 0.8,
                        PI * (0.8 + 1.4 * f),
                    );
                    let _ = c.stroke();
                }
            }
        });
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&area));
        let value = make_label("—", &["title-2", "numeric"]);
        value.set_valign(gtk::Align::Center);
        value.set_margin_top(6);
        overlay.add_overlay(&value);
        let unit = make_label("", &["caption", "dim-label"]);
        unit.set_valign(gtk::Align::End);
        unit.set_margin_bottom(5);
        overlay.add_overlay(&unit);
        let col = vbox(3);
        let title = make_label("", &["heading"]);
        let peak = make_label("", &["caption", "dim-label", "numeric"]);
        col.append(&title);
        col.append(&overlay);
        col.append(&peak);
        btn.set_child(Some(&col));
        let f = fraction.clone();
        let target = adw::CallbackAnimationTarget::new(move |v| {
            if f.replace(v) != v {
                area.invalidate();
            }
        });
        let animation = adw::TimedAnimation::new(&btn, 0., 0., 325, target);
        animation.set_easing(adw::Easing::EaseOutCubic);
        Self {
            btn,
            title,
            value,
            unit,
            peak,
            fraction,
            animation,
        }
    }
    fn show(&self, m: &Metric, v: Option<f64>, peak: Option<f64>, active: bool) {
        let text = m.format(v);
        if self.title.text() != m.title {
            self.title.set_label(m.title);
        }
        if self.unit.text() != m.unit {
            self.unit.set_label(m.unit);
        }
        let changed = self.value.text() != text;
        if changed {
            self.value.set_label(&text);
            self.btn
                .update_property(&[gtk::accessible::Property::Label(&format!(
                    "{} {text} {}",
                    m.title, m.unit
                ))]);
        }
        let peak_text = format!("{}  {}", tr("峰值", "Peak"), m.format(peak));
        if self.peak.text() != peak_text {
            self.peak.set_label(&peak_text);
        }
        if self.btn.has_css_class("chosen") != active {
            if active {
                self.btn.add_css_class("chosen");
            } else {
                self.btn.remove_css_class("chosen");
            }
        }
        let target = (v.unwrap_or_default() / m.max).clamp(0., 1.);
        let a = &self.animation;
        if target != a.value_to() {
            a.set_value_from(self.fraction.get());
            a.set_value_to(target);
            a.reset();
            if self.btn.is_mapped() {
                a.play()
            } else {
                a.skip()
            }
        }
    }
}

#[derive(Clone)]
pub struct DashboardPage {
    pub root: gtk::ScrolledWindow,
    view: Rc<View>,
}

struct CoreRow {
    row: gtk::Box,
    name: gtk::Label,
    bar: gtk::ProgressBar,
    load: gtk::Label,
    frequency: gtk::Label,
    temperature: gtk::Label,
}

impl CoreRow {
    fn new() -> Self {
        let row = hbox(8);
        let name = make_label("", &["caption", "numeric"]);
        name.set_width_chars(6);
        name.set_xalign(0.);
        let bar = gtk::ProgressBar::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let column = |width, align, description: &str| {
            let label = make_label("", &["caption", "numeric"]);
            label.set_width_chars(width);
            label.set_xalign(align);
            label.set_tooltip_text(Some(description));
            label
        };
        let load = column(5, 0., tr("核心负载", "Core load"));
        load.add_css_class("accent");
        let frequency = column(8, 1., tr("核心频率", "Core frequency"));
        let temperature = column(6, 1., tr("核心温度", "Core temperature"));
        row.append(&name);
        row.append(&bar);
        row.append(&load);
        row.append(&frequency);
        row.append(&temperature);
        Self {
            row,
            name,
            bar,
            load,
            frequency,
            temperature,
        }
    }

    fn update(&self, core: &Value, cooling: bool, package_tjmax: Option<f64>) {
        let id = core["id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| core["id"].to_string());
        let name = format!("{} {id}", tr("核心", "Core"));
        if self.name.text() != name || self.row.has_css_class("core-heat") != cooling {
            self.name.set_label(&name);
            let metric = if cooling {
                self.row.add_css_class("core-heat");
                tr("温度与最高结温之比", "Temperature relative to TjMax")
            } else {
                self.row.remove_css_class("core-heat");
                tr("负载", "Load")
            };
            let description = format!("{name} · {metric}");
            self.bar
                .update_property(&[gtk::accessible::Property::Label(&description)]);
            self.bar.set_tooltip_text(Some(&description));
            self.load.set_tooltip_text(Some(metric));
            self.load.set_width_chars(if cooling { 6 } else { 5 });
            self.frequency.set_width_chars(if cooling { 14 } else { 8 });
            self.frequency.set_tooltip_text(Some(if cooling {
                tr("距最高结温的温差", "Thermal headroom to TjMax")
            } else {
                tr("核心频率", "Core frequency")
            }));
            self.temperature.set_visible(!cooling);
        }
        if cooling {
            let temperature = reading(core.get("temp"), 150.);
            let max = reading(core.get("tjmax"), 150.)
                .filter(|m| *m > 0.)
                .or(package_tjmax.filter(|m| *m > 0.));
            let fraction = percent(temperature, max);
            let sensitive = fraction.is_some();
            if self.bar.is_sensitive() != sensitive {
                self.bar.set_sensitive(sensitive);
            }
            let frac = fraction.unwrap_or_default() / 100.;
            if (self.bar.fraction() - frac).abs() > f64::EPSILON {
                self.bar.set_fraction(frac);
            }
            let temp_txt = temperature.map_or_else(|| "—".to_owned(), |t| format!("{t:.0} °C"));
            if self.load.text() != temp_txt {
                self.load.set_label(&temp_txt);
            }
            let headroom = max
                .zip(temperature)
                .map(|(m, t)| (m - t).max(0.))
                .or_else(|| reading(core.get("dts"), 150.));
            let freq_txt = headroom.map_or_else(
                || "—".into(),
                |v| format!("{} {v:.0} °C", tr("余量", "Headroom")),
            );
            if self.frequency.text() != freq_txt {
                self.frequency.set_label(&freq_txt);
            }
            return;
        }
        let load = core["load"].as_f64().map(|n| n.clamp(0., 100.));
        let sensitive = load.is_some();
        if self.bar.is_sensitive() != sensitive {
            self.bar.set_sensitive(sensitive);
        }
        let frac = load.unwrap_or_default() / 100.;
        if (self.bar.fraction() - frac).abs() > f64::EPSILON {
            self.bar.set_fraction(frac);
        }
        let load_txt = load.map_or_else(|| "—".into(), |n| format!("{n:.0}%"));
        if self.load.text() != load_txt {
            self.load.set_label(&load_txt);
        }
        let freq_txt = core["mhz"]
            .as_f64()
            .filter(|n| *n > 0.)
            .map_or_else(|| "—".into(), |n| format!("{:.2} GHz", n / 1000.));
        if self.frequency.text() != freq_txt {
            self.frequency.set_label(&freq_txt);
        }
        let temp_txt = core["temp"]
            .as_f64()
            .map_or_else(|| "—".into(), |n| format!("{n:.0} °C"));
        if self.temperature.text() != temp_txt {
            self.temperature.set_label(&temp_txt);
        }
    }
}

struct GridCache {
    width: i32,
    height: i32,
    scale: i32,
    fg_bits: [u32; 3],
    seconds_bits: u64,
    surface: cairo::ImageSurface,
}

impl GridCache {
    fn matches(&self, w: i32, h: i32, scale: i32, fg: [u32; 3], seconds_bits: u64) -> bool {
        self.width == w
            && self.height == h
            && self.scale == scale
            && self.fg_bits == fg
            && self.seconds_bits == seconds_bits
    }

    fn build(w: i32, h: i32, scale: i32, fg: gtk::gdk::RGBA, seconds: f64) -> Option<Self> {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w * scale, h * scale).ok()?;
        surface.set_device_scale(f64::from(scale), f64::from(scale));
        let c = cairo::Context::new(&surface).ok()?;
        let (wf, hf) = (f64::from(w), f64::from(h));
        let (fr, fg_g, fb) = (f64::from(fg.red()), f64::from(fg.green()), f64::from(fg.blue()));
        c.set_line_width(1.);
        c.set_font_size(11.);
        c.set_source_rgba(fr, fg_g, fb, 0.10);
        for i in 0..5 {
            let y = (hf - 20.) * f64::from(i) / 4. + 0.5;
            c.move_to(0., y);
            c.line_to(wf, y);
        }
        for i in 0..7 {
            let x = (wf - 1.) * f64::from(i) / 6. + 0.5;
            c.move_to(x, 0.);
            c.line_to(x, hf - 20.);
        }
        let _ = c.stroke();
        c.set_source_rgba(fr, fg_g, fb, 0.65);
        for i in 0..7 {
            let x = (wf - 1.) * f64::from(i) / 6. + 0.5;
            let t = format!("{:.0}s", seconds * f64::from(6 - i) / 6.);
            if let Ok(ext) = c.text_extents(&t) {
                c.move_to((wf - ext.width() - 1.).min(x - 11.).max(0.), hf - 3.);
                let _ = c.show_text(&t);
            }
        }
        drop(c);
        surface.flush();
        Some(Self {
            width: w,
            height: h,
            scale,
            fg_bits: [fg.red().to_bits(), fg.green().to_bits(), fg.blue().to_bits()],
            seconds_bits: seconds.to_bits(),
            surface,
        })
    }
}

struct View {
    data: RefCell<History>,
    group: Cell<usize>,
    selected: [Cell<usize>; GROUPS],
    groups: Vec<gtk::ToggleButton>,
    dials: [Dial; 4],
    period: gtk::DropDown,
    metric: gtk::DropDown,
    syncing: Cell<bool>,
    gpu_bar: gtk::Box,
    gpu_selector: gtk::Box,
    gpu_choice: gtk::DropDown,
    gpu_status: gtk::Label,
    legend: gtk::Label,
    span: gtk::Label,
    chart: CachedCanvas,
    grid_cache: RefCell<Option<GridCache>>,
    cursor: CachedCanvas,
    pointer: Cell<Option<f64>>,
    fan: gtk::Label,
    core_group: adw::PreferencesGroup,
    limit_row: gtk::Box,
    meters: meters::Meters,
    grid: gtk::Grid,
    cores: RefCell<Vec<CoreRow>>,
    reason: gtk::Label,
}

impl DashboardPage {
    pub fn new(on_reset: impl Fn() + 'static, on_limits: impl Fn() + 'static) -> Self {
        let main = padded_box(16, PAGE_MARGIN);
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&main)
            .build();
        let toolbar = hbox(8);
        let (bar, groups) = segments(&[
            tr("性能", "Performance"),
            tr("散热", "Cooling"),
            tr("显卡", "Graphics"),
            tr("系统", "System"),
        ]);
        if corepilot_client::i18n::is_english() {
            bar.add_css_class("overview-tabs");
        }
        toolbar.append(&bar);
        toolbar.append(&spacer());
        let period = dropdown(&[
            tr("最近 60 秒", "Last 60 s"),
            tr("最近 5 分钟", "Last 5 min"),
        ]);
        toolbar.append(&period);
        let reset = flat_button(tr("重置峰值", "Reset peaks"));
        reset.set_css_classes(&["flat"]);
        reset.connect_clicked(move |_| on_reset());
        toolbar.append(&reset);
        main.append(&toolbar);

        let section = vbox(6);
        let gpu_bar = hbox(10);
        let gpu_selector = hbox(4);
        gpu_selector.set_valign(gtk::Align::Center);
        gpu_selector.append(
            &gtk::Image::builder()
                .icon_name("video-display-symbolic")
                .pixel_size(15)
                .css_classes(["dim-label"])
                .build(),
        );
        let gpu_choice = dropdown(&[]);
        gpu_choice.set_valign(gtk::Align::Center);
        gpu_choice.add_css_class("flat");
        gpu_choice.set_factory(Some(&choice_factory(true)));
        gpu_choice.set_tooltip_text(Some(tr("选择监测的显卡", "Select a GPU to monitor")));
        gpu_selector.append(&gpu_choice);
        gpu_bar.append(&gpu_selector);
        let gpu_status = make_label("", &["caption", "dim-label", "numeric"]);
        gpu_status.set_hexpand(true);
        gpu_status.set_ellipsize(pango::EllipsizeMode::End);
        gpu_status.set_valign(gtk::Align::Center);
        gpu_bar.append(&gpu_status);
        section.append(&gpu_bar);
        let row = hbox(10);
        row.set_homogeneous(true);
        let dials = COLORS.map(Dial::new);
        for dial in &dials {
            row.append(&dial.btn);
        }
        section.append(&row);
        main.append(&section);

        let trend = vbox(6);
        trend.set_css_classes(&["card", "inset"]);
        let head = hbox(8);
        let metric = dropdown(&metrics(false).map(|m| m.title)[..PER_TAB]);
        metric.add_css_class("flat");
        head.append(&metric);
        let legend = make_label("", &["caption", "numeric"]);
        legend.set_xalign(0.);
        legend.set_hexpand(true);
        let span = make_label("", &["dim-label", "caption"]);
        head.append(&legend);
        head.append(&span);
        trend.append(&head);
        let chart = CachedCanvas::new();
        chart.set_content_height(146);
        let cursor = CachedCanvas::new();
        cursor.set_can_target(false);
        cursor.set_visible(false);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&chart));
        overlay.add_overlay(&cursor);
        overlay.set_clip_overlay(&cursor, true);
        trend.append(&overlay);
        main.append(&trend);

        let fan = make_label("", &["caption", "dim-label"]);
        let group = adw::PreferencesGroup::builder()
            .title(tr("物理核心", "Physical cores"))
            .header_suffix(&fan)
            .build();
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .column_spacing(24)
            .row_spacing(10)
            .css_classes(["card", "inset"])
            .build();
        group.add(&grid);
        main.append(&group);
        let row = hbox(8);
        let reason = make_label("", &["caption"]);
        reason.set_xalign(0.);
        reason.set_hexpand(true);
        reason.set_wrap(true);
        row.append(&reason);
        let details = flat_button(tr("限制记录", "Limit history"));
        details.set_css_classes(&["flat"]);
        details.connect_clicked(move |_| on_limits());
        row.append(&details);
        main.append(&row);
        let meters = meters::Meters::new();
        main.append(&meters.root);

        let view = Rc::new(View {
            data: RefCell::default(),
            group: Cell::new(PERFORMANCE),
            selected: std::array::from_fn(|_| Cell::new(0)),
            groups,
            dials,
            period,
            metric,
            syncing: Cell::new(false),
            gpu_bar,
            gpu_selector,
            gpu_choice,
            gpu_status,
            legend,
            span,
            chart,
            grid_cache: RefCell::new(None),
            cursor,
            pointer: Cell::new(None),
            fan,
            core_group: group,
            limit_row: row,
            meters,
            grid,
            cores: RefCell::default(),
            reason,
        });
        let weak = Rc::downgrade(&view);
        overlay.connect_get_child_position(move |overlay, _| {
            // A one-pixel stroke can cover two columns at fractional coordinates.
            let left = weak.upgrade()?.pointer.get()?.round() as i32 - 1;
            Some(gtk::gdk::Rectangle::new(left, 0, 2, overlay.height()))
        });
        view.connect();
        view.refresh();
        let weak = Rc::downgrade(&view);
        root.connect_map(move |_| {
            if let Some(v) = weak.upgrade() {
                v.refresh()
            }
        });
        Self { root, view }
    }
    pub fn reset(&self) {
        self.view.data.borrow_mut().reset();
        self.view.refresh();
    }
    pub fn feed(&self, sample: &Object, dev: &Object, settings: &Object, usage: Option<&Value>) {
        let v = &self.view;
        let mut data = v.data.borrow_mut();
        data.sources.usage = usage.cloned().unwrap_or_default();
        if data.sources.update(dev, settings) {
            data.change_gpu();
        }
        data.push(sample);
        drop(data);
        if self.root.is_mapped() {
            v.refresh();
        }
    }
}
impl View {
    fn key(&self) -> usize {
        let group = self.group.get();
        group * PER_TAB + self.selected[group].get()
    }
    fn duration(&self) -> f64 {
        if self.period.selected() == 1 {
            300.
        } else {
            60.
        }
    }
    fn choose(&self, index: usize) {
        if index < PER_TAB && self.selected[self.group.get()].replace(index) != index {
            self.refresh();
        }
    }
    fn connect(self: &Rc<Self>) {
        for (i, b) in self.groups.iter().enumerate() {
            let weak = Rc::downgrade(self);
            b.connect_toggled(move |b| {
                if b.is_active()
                    && let Some(v) = weak.upgrade()
                    && v.group.replace(i) != i
                {
                    v.refresh()
                }
            });
        }
        for (i, d) in self.dials.iter().enumerate() {
            let weak = Rc::downgrade(self);
            d.btn.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.choose(i)
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.metric.connect_selected_notify(move |dd| {
            if let Some(v) = weak.upgrade()
                && !v.syncing.get()
            {
                v.choose(dd.selected() as usize)
            }
        });
        let weak = Rc::downgrade(self);
        self.gpu_choice.connect_selected_notify(move |dd| {
            let Some(v) = weak.upgrade() else { return };
            if v.syncing.get() {
                return;
            }
            let mut data = v.data.borrow_mut();
            let i = dd.selected() as usize;
            let Some(g) = data.sources.gpus.get(i) else {
                return;
            };
            let key = gpu_key(g, i);
            if data.sources.selected.as_ref() != Some(&key) {
                data.sources.selected = Some(key);
                data.change_gpu();
                drop(data);
                v.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.period.connect_selected_notify(move |_| {
            if let Some(v) = weak.upgrade() {
                v.refresh()
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, _| {
            if let Some(v) = weak.upgrade() {
                v.hover(Some(x))
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(v) = weak.upgrade() {
                v.hover(None)
            }
        });
        self.chart.add_controller(motion);
        let weak = Rc::downgrade(self);
        self.chart.set_draw_func(move |a, c, w, h| {
            if let Some(v) = weak.upgrade() {
                v.draw(c, w, h, a.scale_factor().clamp(1, 2), a.color())
            }
        });
        let weak = Rc::downgrade(self);
        self.cursor.set_draw_func(move |_, c, _, h| {
            if let Some(v) = weak.upgrade()
                && let Some(x) = v.pointer.get()
            {
                let x = x - x.round() + 1.;
                let (r, g, b) = COLORS[v.key() % 4];
                c.set_line_width(1.);
                c.set_source_rgba(r, g, b, 0.6);
                c.move_to(x, 0.);
                c.line_to(x, h as f64 - 20.);
                let _ = c.stroke();
            }
        });
    }

    fn gpu_row(&self, src: &Sources) {
        let names: Vec<_> = src
            .gpus
            .iter()
            .enumerate()
            .map(|(i, g)| {
                g["name"]
                    .as_str()
                    .filter(|x| !x.is_empty())
                    .or(g["vendor"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("GPU {i}"))
            })
            .collect();
        let model = self
            .gpu_choice
            .model()
            .and_downcast::<gtk::StringList>()
            .unwrap();
        if model.n_items() as usize != names.len()
            || names
                .iter()
                .enumerate()
                .any(|(i, s)| model.string(i as u32).as_deref() != Some(s))
        {
            model.splice(
                0,
                model.n_items(),
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
            );
        }
        if let Some(i) = src
            .gpus
            .iter()
            .enumerate()
            .position(|(i, g)| src.selected.as_deref() == Some(&gpu_key(g, i)))
        {
            self.gpu_choice.set_selected(i as u32);
        }
        let multi = names.len() > 1;
        let text = match self.group.get() {
            GRAPHICS => {
                let gpu = src.gpu();
                if asleep(gpu) {
                    tr("显卡已休眠", "GPU suspended").to_owned()
                } else {
                    gpu["pstate"].as_str().unwrap_or("").to_owned()
                }
            }
            COOLING => src.status(),
            _ => String::new(),
        };
        self.gpu_status.set_label(&text);
        self.gpu_status.set_visible(!text.is_empty());
        self.gpu_status.set_xalign(1.);
        self.gpu_choice.set_sensitive(multi);
        self.gpu_selector.set_visible(!names.is_empty());
        self.gpu_bar.set_visible(match self.group.get() {
            GRAPHICS => !names.is_empty(),
            COOLING => multi,
            _ => false,
        });
    }

    fn refresh(&self) {
        let data = self.data.borrow();
        let s = &data.latest;
        let rec = data.records.back();
        let key = self.key();
        let active = rec.is_some_and(|r| r.active_time);
        let m = data.metrics(active);
        self.syncing.set(true);
        self.gpu_row(&data.sources);
        for (i, d) in self.dials.iter().enumerate() {
            let k = self.group.get() * PER_TAB + i;
            d.show(
                &m[k],
                rec.and_then(|r| r.values[k]),
                data.peaks[k],
                key == k,
            );
        }
        let shared = self.group.get() == GRAPHICS && data.sources.gpu()["shared_memory"] == true;
        self.dials[1].btn.set_tooltip_text(shared.then(|| {
            tr(
                "驱动请求的核显频率，休眠时仍可能有非零读数。",
                "The driver's requested graphics frequency can remain nonzero while idle.",
            )
        }));
        self.dials[2].btn.set_tooltip_text(shared.then(|| {
            tr(
                "按 DRM 客户端统计驻留在系统内存中的缓冲区。图表量程随峰值调整。",
                "Resident system buffers by DRM client. The chart scale follows the peak.",
            )
        }));
        self.dials[3].btn.set_tooltip_text(shared.then(|| {
            tr(
                "驱动报告的实际频率。核显休眠时可为 0 MHz。",
                "Actual frequency reported by the driver. It can be 0 MHz while idle.",
            )
        }));
        self.dials[0].btn.set_tooltip_text(match self.group.get() {
            0 if s.get("precise") == Some(&Value::Bool(true)) => {
                Some(tr("忙碌时的平均频率", "Average frequency while active"))
            }
            0 => Some(tr("系统频率估算值", "Estimated CPU frequency")),
            GRAPHICS if active => Some(tr(
                "根据显卡未进入 RC6 休眠的时间计算",
                "Time the GPU spent outside RC6 sleep",
            )),
            SYSTEM => Some(tr(
                "内存用量按总量减去可用内存计算",
                "Used memory is total minus available memory",
            )),
            _ => None,
        });
        let list = self
            .metric
            .model()
            .and_downcast::<gtk::StringList>()
            .unwrap();
        let group = self.group.get();
        let titles: [_; PER_TAB] = std::array::from_fn(|i| m[group * PER_TAB + i].title);
        if titles
            .iter()
            .enumerate()
            .any(|(i, &title)| list.string(i as u32).as_deref() != Some(title))
        {
            list.splice(0, list.n_items(), &titles);
        }
        self.metric.set_selected(self.selected[group].get() as u32);
        self.syncing.set(false);
        let metric = &m[key];
        let span_txt = format!(
            "{} {:.0} {}",
            tr("量程", "Scale"),
            metric.max / metric.scale,
            metric.unit
        );
        if self.span.text() != span_txt {
            self.span.set_label(&span_txt);
        }
        if self.pointer.get().is_some() || !self.legend.text().is_empty() {
            self.hover(self.pointer.get());
            self.cursor.invalidate();
        }
        self.chart.invalidate();
        let show_cores = matches!(group, PERFORMANCE | COOLING);
        self.core_group.set_visible(show_cores);
        self.limit_row.set_visible(show_cores);
        self.meters.root.set_visible(!show_cores);
        if !show_cores {
            self.meters.update(group, &data);
            return;
        }
        let cooling = group == COOLING;
        if cooling {
            let title = tr("核心温度", "Core temperatures");
            if self.core_group.title() != title {
                self.core_group.set_title(title);
            }
            let cpu = data.sources.fan_speed(0, reading(s.get("fan"), f64::MAX)).0;
            let gpu = data.sources.fan_speed(1, None).0;
            let fan_txt = format!(
                "CPU  {} RPM   ·   GPU  {} RPM",
                fmt_opt(cpu, 0),
                fmt_opt(gpu, 0)
            );
            if self.fan.text() != fan_txt {
                self.fan.set_label(&fan_txt);
            }
        } else {
            let title = tr("物理核心", "Physical cores");
            if self.core_group.title() != title {
                self.core_group.set_title(title);
            }
            let fan_txt = format!(
                "{}  {} RPM",
                tr("风扇", "Fan"),
                fmt_opt(s.get("fan").and_then(Value::as_f64), 0)
            );
            if self.fan.text() != fan_txt {
                self.fan.set_label(&fan_txt);
            }
        }
        let cores = s
            .get("cores")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut rows = self.cores.borrow_mut();
        while rows.len() > cores.len() {
            self.grid.remove(&rows.pop().unwrap().row);
        }
        for (i, core) in cores.iter().enumerate() {
            if i == rows.len() {
                let item = CoreRow::new();
                self.grid
                    .attach(&item.row, (i % 2) as i32, (i / 2) as i32, 1, 1);
                rows.push(item);
            }
            rows[i].update(core, cooling, reading(s.get("tjmax"), 150.));
        }
        let mut limits = s
            .get("limits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(limit_name)
            .collect::<Vec<_>>()
            .join(tr("、", ", "));
        if limits.is_empty() {
            limits = if s.get("limits_available").and_then(Value::as_bool) == Some(true) {
                tr("无", "None")
            } else {
                tr("暂无数据", "No data")
            }
            .into();
        }
        let reason_txt = format!("{}    {limits}", tr("当前限制", "Active limits"));
        if self.reason.text() != reason_txt {
            self.reason.set_label(&reason_txt);
        }
        let tip = data
            .limits
            .iter()
            .map(|(k, t)| format!("{}   {t}", limit_name(k)))
            .collect::<Vec<_>>()
            .join("\n");
        let new_tip = (!tip.is_empty()).then_some(tip.as_str());
        if self.reason.tooltip_text().as_deref() != new_tip {
            self.reason.set_tooltip_text(new_tip);
        }
    }
    fn hover(&self, x: Option<f64>) {
        let data = self.data.borrow();
        let previous = self.pointer.replace(x);
        let show = x.is_some() && !data.records.is_empty();
        if self.cursor.get_visible() != show {
            self.cursor.set_visible(show);
        } else if show && let (Some(old), Some(new)) = (previous, x) {
            if old.round() != new.round()
                && let Some(overlay) = self.cursor.parent()
            {
                overlay.queue_allocate();
            }
            if old - old.round() != new - new.round() {
                self.cursor.invalidate();
            }
        }
        let text = x
            .and_then(|x| {
                data.nearest(self.duration() * (1. - x / (self.chart.width() - 4).max(1) as f64))
            })
            .map(|r| {
                let key = self.key();
                let m = &data.metrics(r.active_time)[key];
                format!("{}   {} {}", r.time, m.format(r.values[key]), m.unit)
            })
            .unwrap_or_default();
        if self.legend.text() != text {
            self.legend.set_label(&text);
        }
    }
    fn draw(&self, c: &cairo::Context, width: i32, height: i32, scale: i32, fg: gtk::gdk::RGBA) {
        if width <= 0 || height <= 0 {
            return;
        }
        let (w, h) = (f64::from(width), f64::from(height));
        let key = self.key();
        let seconds = self.duration();
        let fg_bits = [fg.red().to_bits(), fg.green().to_bits(), fg.blue().to_bits()];
        let seconds_bits = seconds.to_bits();
        {
            let mut cache = self.grid_cache.borrow_mut();
            if cache
                .as_ref()
                .is_none_or(|g| !g.matches(width, height, scale, fg_bits, seconds_bits))
            {
                *cache = GridCache::build(width, height, scale, fg, seconds);
            }
            if let Some(grid) = cache.as_ref() {
                let _ = c.set_source_surface(&grid.surface, 0., 0.);
                let _ = c.paint();
            }
        }
        let data = self.data.borrow();
        let Some(now) = data.records.back().map(|rec| rec.at) else {
            return;
        };
        let max = data.metrics(false)[key].max;
        let (r, g, b) = COLORS[key % 4];
        let fill = cairo::LinearGradient::new(0., 0., 0., h);
        fill.add_color_stop_rgba(0., r, g, b, 0.42);
        fill.add_color_stop_rgba(1., r, g, b, 0.05);
        let finish = |start: f64, (x, y): (f64, f64)| {
            c.set_source_rgb(r, g, b);
            c.set_line_width(2.);
            let _ = c.stroke_preserve();
            c.line_to(x, h - 20.);
            c.line_to(start, h - 20.);
            c.close_path();
            let _ = c.set_source(&fill);
            let _ = c.fill();
            c.arc(x, y, 3., 0., TAU);
            c.set_source_rgb(r, g, b);
            let _ = c.fill();
        };
        let mut start = None;
        let mut last = (0., 0.);
        let mut bucket_px: Option<i32> = None;
        let mut bucket_min: (f64, f64) = (0., 0.);
        let mut bucket_max: (f64, f64) = (0., 0.);
        let mut bucket_last: (f64, f64) = (0., 0.);
        let flush_bucket = |c: &cairo::Context,
                            start: &mut Option<f64>,
                            last: &mut (f64, f64),
                            bmin: (f64, f64),
                            bmax: (f64, f64),
                            blast: (f64, f64)| {
            let emit = |c: &cairo::Context, start: &mut Option<f64>, last: &mut (f64, f64), pt: (f64, f64)| {
                if start.is_none() {
                    *start = Some(pt.0);
                    c.new_path();
                    c.move_to(pt.0, pt.1);
                } else {
                    c.line_to(pt.0, pt.1);
                }
                *last = pt;
            };
            if bmin.0 <= bmax.0 {
                emit(c, start, last, bmin);
                if bmax != bmin {
                    emit(c, start, last, bmax);
                }
            } else {
                emit(c, start, last, bmax);
                emit(c, start, last, bmin);
            }
            if blast != bmin && blast != bmax {
                emit(c, start, last, blast);
            }
        };
        let first = data.records.partition_point(|r| r.at < now - seconds);
        let plot_w = w - 4.;
        let plot_h = h - 26.;
        for rec in data.records.range(first..) {
            if let Some(value) = rec.values[key] {
                let x = 1. + (1. - (now - rec.at) / seconds) * plot_w;
                let y = 3. + plot_h * (1. - (value / max).min(1.));
                let px = x.floor() as i32;
                match bucket_px {
                    Some(cur) if cur == px => {
                        if y < bucket_min.1 {
                            bucket_min = (x, y);
                        }
                        if y > bucket_max.1 {
                            bucket_max = (x, y);
                        }
                        bucket_last = (x, y);
                    }
                    Some(_) => {
                        flush_bucket(c, &mut start, &mut last, bucket_min, bucket_max, bucket_last);
                        bucket_px = Some(px);
                        bucket_min = (x, y);
                        bucket_max = (x, y);
                        bucket_last = (x, y);
                    }
                    None => {
                        bucket_px = Some(px);
                        bucket_min = (x, y);
                        bucket_max = (x, y);
                        bucket_last = (x, y);
                    }
                }
            } else {
                if bucket_px.take().is_some() {
                    flush_bucket(c, &mut start, &mut last, bucket_min, bucket_max, bucket_last);
                }
                if let Some(x) = start.take() {
                    finish(x, last);
                }
            }
        }
        if bucket_px.take().is_some() {
            flush_bucket(c, &mut start, &mut last, bucket_min, bucket_max, bucket_last);
        }
        if let Some(x) = start {
            finish(x, last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    #[ignore = "requires a GTK display"]
    fn cursor_follows_pointer_and_first_sample() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let page = DashboardPage::new(|| {}, || {});
            let view = &page.view;
            let window = adw::ApplicationWindow::builder()
                .content(&page.root)
                .default_width(760)
                .default_height(640)
                .build();
            window.present();
            gtk::test_widget_wait_for_draw(&window);
            view.hover(Some(25.));
            assert!(!view.cursor.get_visible());
            let sample = json!({"monotonic":1,"mhz":2500,"time":"10:00:00"});
            page.feed(
                sample.as_object().unwrap(),
                &Object::new(),
                &Object::new(),
                None,
            );
            gtk::test_widget_wait_for_draw(&window);
            assert!(view.cursor.is_mapped());
            assert!(!view.cursor.can_target());
            assert_eq!(view.cursor.width(), 2);
            assert_eq!(view.cursor.height(), view.chart.height());
            let overlay = view.cursor.parent().unwrap();
            let scale = view.chart.scale_factor();
            let height = view.chart.height();
            let surface = || {
                let image =
                    cairo::ImageSurface::create(cairo::Format::ARgb32, 32 * scale, height * scale)
                        .unwrap();
                image.set_device_scale(scale.into(), scale.into());
                image
            };
            for x in [25., 25.25, 25.5, 25.75, 0., 0.25] {
                view.hover(Some(x));
                gtk::test_widget_wait_for_draw(&window);
                let snapshot = gtk::Snapshot::new();
                overlay.snapshot_child(&view.cursor, &snapshot);
                let actual = surface();
                snapshot
                    .to_node()
                    .unwrap()
                    .draw(&cairo::Context::new(&actual).unwrap());
                let expected = surface();
                let cr = cairo::Context::new(&expected).unwrap();
                let (r, g, b) = COLORS[0];
                cr.set_source_rgba(r, g, b, 0.6);
                cr.set_line_width(1.);
                cr.move_to(x, 0.);
                cr.line_to(x, f64::from(height) - 20.);
                cr.stroke().unwrap();
                drop(cr);
                assert!(
                    actual.take_data().unwrap().as_ref() == expected.take_data().unwrap().as_ref(),
                    "x = {x}"
                );
            }
            let x = view.chart.width() - 4;
            view.hover(Some(f64::from(x)));
            gtk::test_widget_wait_for_draw(&window);
            let bounds = view.cursor.compute_bounds(&view.chart).unwrap();
            assert_eq!(bounds.x() + 1., x as f32);
            assert!(view.legend.text().contains("10:00:00"));
            view.hover(None);
            assert!(!view.cursor.get_visible());
            assert!(view.legend.text().is_empty());

            let settings = window.settings();
            let animations = settings.is_gtk_enable_animations();
            settings.set_gtk_enable_animations(true);
            let dialog = adw::Dialog::new();
            dialog.present(Some(&window));
            assert!(window.visible_dialog().is_some());
            let next = json!({"monotonic":2,"mhz":1600});
            page.feed(
                next.as_object().unwrap(),
                &Object::new(),
                &Object::new(),
                None,
            );
            assert_eq!(
                view.dials[0].animation.state(),
                adw::AnimationState::Playing
            );
            dialog.force_close();
            settings.set_gtk_enable_animations(animations);
            window.destroy();
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn core_readings_place_load_next_to_the_bar() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let row = CoreRow::new();
            row.update(
                &json!({"id":0,"load":7.0,"mhz":3780,"temp":39}),
                false,
                None,
            );
            assert_eq!(row.bar.next_sibling().unwrap(), row.load);
            assert_eq!(row.load.next_sibling().unwrap(), row.frequency);
            assert_eq!(row.frequency.next_sibling().unwrap(), row.temperature);
            assert_eq!(row.load.text(), "7%");
            assert_eq!(row.bar.fraction(), 0.07);
            assert_eq!(row.frequency.text(), "3.78 GHz");
            assert_eq!(row.temperature.text(), "39 °C");
            row.update(
                &json!({"id":0,"load":100.0,"mhz":4100,"temp":100}),
                false,
                None,
            );
            assert_eq!(row.load.text(), "100%");
            assert_eq!(row.bar.fraction(), 1.0);
            row.update(&json!({"id":0,"temp":72,"tjmax":90}), true, Some(100.));
            assert_eq!(row.load.text(), "72 °C");
            assert_eq!(row.bar.fraction(), 0.8);
            assert!(row.frequency.text().ends_with("18 °C"));
            assert!(!row.temperature.is_visible());
            row.update(&json!({"id":0,"temp":60}), true, None);
            assert_eq!(row.load.text(), "60 °C");
            assert!(!row.bar.is_sensitive());
            assert_eq!(row.frequency.text(), "—");
            row.update(
                &json!({"id":0,"load":null,"mhz":0,"temp":null}),
                false,
                None,
            );
            assert_eq!(row.bar.fraction(), 0.);
            assert_eq!(row.load.text(), "—");
            assert_eq!(row.frequency.text(), "—");
            assert_eq!(row.temperature.text(), "—");
            assert!(row.temperature.is_visible());
        });
    }

    #[test]
    fn switching_graphics_keeps_mib_separate_from_vram_percent() {
        let devices = json!({"gpus":[
            {"pci":"a","vendor":"Intel","shared_memory":true,"memory_used":1240.5,
             "requested_mhz":600,"mhz":0,"max_mhz":1450},
            {"pci":"b","vendor":"NVIDIA","memory_used":1024,"memory_total":4096}
        ]});
        let mut data = History::default();
        data.sources
            .update(devices.as_object().unwrap(), &Object::new());
        data.push(json!({"monotonic":1}).as_object().unwrap());
        assert_eq!(data.peaks[10], Some(25.));
        data.sources.selected = Some("a".into());
        data.change_gpu();
        assert_eq!(data.peaks[9], Some(600.));
        assert_eq!(data.metrics(false)[9].unit, "MHz");
        assert_eq!(data.peaks[10], Some(1240.5));
        assert_eq!(data.peaks[11], Some(0.));
        assert_eq!(data.metrics(false)[10].unit, "MiB");
        assert_eq!(data.metrics(false)[10].max, 2048.);
        assert_eq!(data.metrics(false)[11].max, 1450.);
        data.sources.selected = Some("b".into());
        data.change_gpu();
        assert_eq!(data.peaks[10], Some(25.));
        assert_eq!(data.metrics(false)[10].unit, "%");
        assert_eq!(data.metrics(false)[9].unit, "W");
        assert_eq!(data.peaks[9], None);
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn tab_switches_keep_the_selected_metric_and_show_matching_bars() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let page = DashboardPage::new(|| {}, || {});
            let sample = json!({"monotonic":1,"tjmax":100,
                "cores":[{"id":0,"temp":60,"load":12}],"battery":100});
            let dev = json!({"battery":{"percent":82},
                "gpus":[{"pci":"a","vendor":"Intel","active_pct":37,"shared_memory":true},
                        {"pci":"b","vendor":"NVIDIA","load":23,"watts":40,"power_limit_enforced":80}]});
            let usage =
                json!({"used":3,"total":4,"swap":0,"swap_used":0,"root_used":6,"root_total":5});
            page.feed(
                sample.as_object().unwrap(),
                dev.as_object().unwrap(),
                &Object::new(),
                Some(&usage),
            );
            let view = &page.view;
            let check_menu = |group: usize, index: u32| {
                let menu = view
                    .metric
                    .model()
                    .and_downcast::<gtk::StringList>()
                    .unwrap();
                assert_eq!(menu.n_items(), PER_TAB as u32);
                assert_eq!(view.metric.selected(), index);
                assert_eq!(view.group.get(), group);
                assert_eq!(view.key(), group * PER_TAB + index as usize);
                for (i, dial) in view.dials.iter().enumerate() {
                    assert_eq!(menu.string(i as u32).unwrap(), dial.title.text());
                }
            };
            check_menu(PERFORMANCE, 0);
            view.metric.set_selected(3);
            check_menu(PERFORMANCE, 3);
            assert_eq!(view.cores.borrow()[0].bar.fraction(), 0.12);
            view.groups[COOLING].set_active(true);
            check_menu(COOLING, 0);
            view.dials[1].btn.emit_clicked();
            check_menu(COOLING, 1);
            assert_eq!(view.cores.borrow()[0].bar.fraction(), 0.60);
            assert!(!view.meters.root.is_visible());
            view.groups[GRAPHICS].set_active(true);
            assert_eq!(view.key(), 8);
            assert!(view.gpu_bar.is_visible());
            assert!(!view.core_group.is_visible());
            assert!(view.meters.root.is_visible());
            view.metric.set_selected(2);
            check_menu(GRAPHICS, 2);
            view.gpu_choice.set_selected(0);
            check_menu(GRAPHICS, 2);
            assert_eq!(
                view.dials[2].title.text(),
                tr("共享显存估算", "Shared memory est.")
            );
            assert_eq!(
                view.data.borrow().records.back().unwrap().values[8],
                Some(37.)
            );
            view.groups[SYSTEM].set_active(true);
            check_menu(SYSTEM, 0);
            view.metric.set_selected(3);
            check_menu(SYSTEM, 3);
            assert!(!view.gpu_bar.is_visible());
            let values = view.data.borrow().records.back().unwrap().values;
            assert_eq!(values[12..], [Some(75.), None, None, Some(82.)]);
            for (group, index) in [(COOLING, 1), (GRAPHICS, 2), (SYSTEM, 3), (PERFORMANCE, 3)] {
                view.groups[group].set_active(true);
                check_menu(group, index);
            }
            assert!(view.core_group.is_visible());
            assert_eq!(view.cores.borrow()[0].bar.fraction(), 0.12);
        });
    }

    #[test]
    fn devices_and_history() {
        let mut data = History::default();
        let dev = json!({"fans":[{"name":"cpu fan","rpm":300},{"name":"CPU_FAN","source":"alienware_wmi","rpm":2200,"max_rpm":4400},{"name":"GPU fan","rpm":3525}],
            "gpus":[{"vendor":"Intel","pci":"a","active_pct":32},{"vendor":"NVIDIA","pci":"b","load":24,"mhz":1650,"watts":19.7,"temp":52,"memory_used":768,"memory_total":6144}]});
        data.sources.update(
            dev.as_object().unwrap(),
            json!({"dell_fan_gpu_max":4700}).as_object().unwrap(),
        );
        data.sources.usage =
            json!({"used":3,"total":4, "swap_used":1,"swap":5, "root_used":2,"root_total":4});
        for t in [0, 2, 9] {
            data.push(json!({"monotonic":t,"temp":64,"mhz":3300-t,"load":20,"watts":25,"battery":78,"limits":["PL1"]}).as_object().unwrap());
        }
        let values = data.records[0].values;
        assert_eq!(
            values,
            [
                3300., 64., 25., 20., 64., 50., 52., 75., 24., 19.7, 12.5, 1650., 75., 20., 50.,
                78.
            ]
            .map(Some)
        );
        assert_eq!(data.nearest(6.9).unwrap().at, 2.);
        assert!(data.nearest(20.).is_none());
        data.sources.selected = Some("a".into());
        data.change_gpu();
        assert_eq!(data.records[0].values[8], None);
        assert_eq!(data.records[0].values[11], None);
        assert_eq!(data.records[0].values[12], Some(75.));
        assert_eq!(data.peaks[12], Some(75.));
        assert_eq!(data.records[0].values[0], Some(3300.));
        assert!(data.records[2].active_time);
        assert_eq!(data.peaks[8], Some(32.));
        assert_eq!(data.peaks[7], None);
        data.sources.gpus[0]["state"] = json!("suspended");
        data.push(json!({"monotonic":10,"mhz":2222}).as_object().unwrap());
        assert_eq!(data.records[3].values[8], None);
        assert_eq!(data.peaks[8], Some(32.));
        data.reset();
        assert_eq!(data.peaks[8], None);
        assert!(data.limits.is_empty());
        assert_eq!(data.peaks[0], Some(2222.));
        assert_eq!(data.records.len(), 4);
        assert_eq!(percent(Some(0.), Some(0.)), None);
        assert_eq!(percent(Some(900.), Some(50.)), Some(100.));
    }
}
