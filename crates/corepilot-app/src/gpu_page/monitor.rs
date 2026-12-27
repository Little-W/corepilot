// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::canvas::CachedCanvas;
use std::collections::VecDeque;
use std::f64::consts::TAU;

pub(super) fn color(c: &cairo::Context, rgb: gdk::RGBA, a: f64) {
    c.set_source_rgba(rgb.red().into(), rgb.green().into(), rgb.blue().into(), a);
}
pub(super) fn text(c: &cairo::Context, x: f64, y: f64, s: &str, align: f64) {
    let w = c.text_extents(s).map(|e| e.width()).unwrap_or_default();
    c.move_to(x - align * w, y);
    let _ = c.show_text(s);
}
pub(super) fn line(c: &cairo::Context, x: f64, y: f64, end_x: f64, end_y: f64) {
    c.move_to(x, y);
    c.line_to(end_x, end_y);
    let _ = c.stroke();
}
pub(super) fn dot(c: &cairo::Context, x: f64, y: f64, r: f64) {
    c.arc(x, y, r, 0., TAU);
    let _ = c.fill();
}

struct Reading {
    at: f64,
    time: String,
    values: [Option<f64>; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SharedReadings {
    actual_mhz: Option<f64>,
    requested_mhz: Option<f64>,
    used_mib: Option<f64>,
}

impl SharedReadings {
    pub(super) fn from_gpu(gpu: &Value) -> Option<Self> {
        (gpu["shared_memory"].as_bool() == Some(true)).then(|| Self {
            actual_mhz: gpu["mhz"].as_f64(),
            requested_mhz: gpu["requested_mhz"].as_f64(),
            used_mib: gpu["memory_used"].as_f64(),
        })
    }

    pub(super) fn titles() -> [&'static str; 3] {
        [
            tr("实际核心频率", "Actual core clock"),
            tr("请求核心频率", "Requested core clock"),
            tr("共享显存用量（估算）", "Shared memory usage (estimated)"),
        ]
    }

    pub(super) fn display(self) -> [String; 3] {
        [
            (self.actual_mhz, 0, "MHz"),
            (self.requested_mhz, 0, "MHz"),
            (self.used_mib, 1, "MiB"),
        ]
        .map(|(value, decimals, unit)| match value {
            Some(v) => format!("{v:.decimals$} {unit}"),
            None => "—".into(),
        })
    }
}

fn discrete_titles() -> [&'static str; 3] {
    [
        tr("核心频率", "Core clock"),
        tr("显存频率", "VRAM clock"),
        tr("显存用量", "VRAM usage"),
    ]
}

fn clock_readings(s: &Value, shared: Option<SharedReadings>) -> (Option<f64>, [String; 3]) {
    if let Some(readings) = shared {
        return (readings.actual_mhz, readings.display());
    }
    let clocks = &s["clockspeed"];
    let mhz = clocks["gpu_clockspeed"].as_f64();
    let mib = |key: &str| fmt_opt(s["vram"][key].as_f64().map(|bytes| bytes / 1048576.), 0);
    (
        mhz,
        [
            format!("{} MHz", fmt_opt(mhz, 0)),
            format!("{} MHz", fmt_opt(clocks["vram_clockspeed"].as_f64(), 0)),
            format!("{} / {} MiB", mib("used"), mib("total")),
        ],
    )
}

struct PlotGridCache {
    width: i32,
    height: i32,
    scale: i32,
    ink_bits: [u32; 3],
    max_bits: u64,
    span_bits: u64,
    surface: cairo::ImageSurface,
}

impl PlotGridCache {
    fn matches(
        &self,
        w: i32,
        h: i32,
        scale: i32,
        ink: [u32; 3],
        max_bits: u64,
        span_bits: u64,
    ) -> bool {
        self.width == w
            && self.height == h
            && self.scale == scale
            && self.ink_bits == ink
            && self.max_bits == max_bits
            && self.span_bits == span_bits
    }

    fn build(w: i32, h: i32, scale: i32, ink: gdk::RGBA, max: f64, span: f64) -> Option<Self> {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w * scale, h * scale).ok()?;
        surface.set_device_scale(f64::from(scale), f64::from(scale));
        let c = cairo::Context::new(&surface).ok()?;
        let (wf, hf) = (f64::from(w), f64::from(h));
        let width = wf - 72.;
        let height = hf - 46.;
        c.set_font_size(11.);
        c.set_line_width(1.);
        for i in 0..5 {
            let f = f64::from(i) / 4.;
            let (x, y) = (48. + width * f, 14. + height * (1. - f));
            color(&c, ink, 0.12);
            line(&c, 48., y, wf - 24., y);
            line(&c, x, 14., x, hf - 32.);
            color(&c, ink, 0.76);
            text(
                &c,
                41.,
                y + 4.,
                &((max * f * 100.).round() / 100.).to_string(),
                1.,
            );
            text(
                &c,
                x,
                hf - 11.,
                &format!("{} s", ((f - 1.) * span).round() as i32),
                0.5,
            );
        }
        drop(c);
        surface.flush();
        Some(Self {
            width: w,
            height: h,
            scale,
            ink_bits: [ink.red().to_bits(), ink.green().to_bits(), ink.blue().to_bits()],
            max_bits: max.to_bits(),
            span_bits: span.to_bits(),
            surface,
        })
    }
}

#[derive(Default)]
struct Plot {
    history: VecDeque<Reading>,
    hover: Option<f64>,
    fraction: f64,
    metric: usize,
    grid_cache: Option<PlotGridCache>,
    last_tooltip: Option<String>,
}

impl Plot {
    fn draw(&mut self, area: &gtk::Widget, c: &cairo::Context, wi: i32, hi: i32) {
        if wi <= 0 || hi <= 0 {
            return;
        }
        let Some(last) = self.history.back() else {
            return;
        };
        let (w, h) = (f64::from(wi), f64::from(hi));
        let (unit, base_max) = [("%", 100.), ("°C", 100.), ("GHz", 3.), ("W", 150.)][self.metric];
        let span = self
            .history
            .front()
            .map(|s| (last.at - s.at).max(4.))
            .unwrap_or(4.);
        let n = self.history.len();
        let last_interp = if n > 1
            && let (Some(a), Some(b)) = (
                self.history[n - 2].values[self.metric],
                self.history[n - 1].values[self.metric],
            ) {
            Some(a + (b - a) * self.fraction)
        } else {
            last.values[self.metric]
        };
        let max = self
            .history
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                if idx + 1 == n {
                    last_interp
                } else {
                    s.values[self.metric]
                }
            })
            .fold(base_max, f64::max);
        let ink = area.color();
        let scale = area.scale_factor().clamp(1, 2);
        let ink_bits = [ink.red().to_bits(), ink.green().to_bits(), ink.blue().to_bits()];
        if self
            .grid_cache
            .as_ref()
            .is_none_or(|g| !g.matches(wi, hi, scale, ink_bits, max.to_bits(), span.to_bits()))
        {
            self.grid_cache = PlotGridCache::build(wi, hi, scale, ink, max, span);
        }
        if let Some(grid) = self.grid_cache.as_ref() {
            let _ = c.set_source_surface(&grid.surface, 0., 0.);
            let _ = c.paint();
        }
        let accent = adw::StyleManager::default().accent_color_rgba();
        let width = w - 72.;
        let height = h - 46.;
        let gradient = cairo::LinearGradient::new(0., 14., 0., h - 32.);
        for (t, a) in [(0., 0.29), (1., 0.02)] {
            gradient.add_color_stop_rgba(
                t,
                accent.red().into(),
                accent.green().into(),
                accent.blue().into(),
                a,
            );
        }
        let segment = |start: f64, end: f64| {
            color(c, accent, 1.);
            c.set_line_width(2.4);
            c.set_line_join(cairo::LineJoin::Round);
            let _ = c.stroke_preserve();
            c.line_to(end, h - 32.);
            c.line_to(start, h - 32.);
            let _ = c.set_source(&gradient);
            let _ = c.fill();
        };
        let mut nearest = None;
        let mut distance = f64::MAX;
        let mut selected = None;
        let mut start = None;
        for (idx, s) in self.history.iter().enumerate() {
            let v = if idx + 1 == n {
                last_interp
            } else {
                s.values[self.metric]
            };
            if let Some(y) = v {
                let (x, py) = (
                    48. + width * (1. + (s.at - last.at) / span),
                    14. + height * (1. - y / max),
                );
                if start.is_none() {
                    start = Some(x);
                    c.move_to(x, py)
                } else {
                    c.line_to(x, py)
                }
                selected = Some((x, py));
                if let Some(hover) = self.hover
                    && (x - hover).abs() < distance
                {
                    distance = (x - hover).abs();
                    nearest = Some((x, py, s.time.as_str(), y));
                }
            } else if let (Some(x), Some((end, _))) = (start.take(), selected) {
                segment(x, end);
            }
        }
        if let (Some(x), Some((end, _))) = (start, selected) {
            segment(x, end);
        }
        if let Some((x, y, time, v)) = nearest {
            color(c, ink, 0.4);
            c.set_line_width(1.);
            line(c, x, 14., x, h - 32.);
            dot(c, x, y, 4.);
            let tip = format!("{time}    {} {unit}", (v * 1000.).round() / 1000.);
            if self.last_tooltip.as_deref() != Some(tip.as_str()) {
                area.set_tooltip_text(Some(&tip));
                self.last_tooltip = Some(tip);
            }
        } else if self.last_tooltip.take().is_some() {
            area.set_tooltip_text(None);
        }
        if let Some((x, y)) = selected {
            for (r, a) in [(10., 0.2), (5., 1.)] {
                color(c, accent, a);
                dot(c, x, y, r)
            }
        }
    }
}

pub(super) struct Monitor {
    pub root: gtk::Box,
    area: CachedCanvas,
    values: Vec<gtk::Label>,
    clock_memory_titles: [gtk::Label; 3],
    more: gtk::Label,
    plot: Rc<RefCell<Plot>>,
    animation: adw::TimedAnimation,
}

impl Monitor {
    pub fn new() -> Self {
        let root = vbox(16);
        let line = hbox(8);
        line.append(&label(tr("最近 60 秒", "Last 60 seconds"), &["heading"]));
        let select = choice(&[
            tr("显卡负载（%）", "GPU load (%)"),
            tr("温度（°C）", "Temperature (°C)"),
            tr("核心频率（GHz）", "Core clock (GHz)"),
            tr("功耗（W）", "Power (W)"),
        ]);
        line.append(&select);
        root.append(&line);
        let area = CachedCanvas::new();
        area.set_content_height(202);
        area.set_hexpand(true);
        root.append(&area);
        let plot = Rc::new(RefCell::new(Plot::default()));
        let data = plot.clone();
        area.set_draw_func(move |a, c, w, h| data.borrow_mut().draw(a, c, w, h));
        let data = plot.clone();
        let a = area.clone();
        select.connect_selected_notify(move |dd| {
            let mut p = data.borrow_mut();
            p.metric = (dd.selected() as usize).min(3);
            p.grid_cache = None;
            drop(p);
            a.invalidate();
        });
        let motion = gtk::EventControllerMotion::new();
        let data = plot.clone();
        let a = area.downgrade();
        motion.connect_motion(move |_, x, _| {
            let mut p = data.borrow_mut();
            if p.hover != Some(x) {
                p.hover = Some(x);
                drop(p);
                if let Some(a) = a.upgrade() {
                    a.invalidate()
                }
            }
        });
        let data = plot.clone();
        let a = area.downgrade();
        motion.connect_leave(move |_| {
            let mut p = data.borrow_mut();
            p.hover = None;
            p.last_tooltip = None;
            drop(p);
            if let Some(a) = a.upgrade() {
                a.set_tooltip_text(None);
                a.invalidate()
            }
        });
        area.add_controller(motion);
        let data = plot.clone();
        let a = area.downgrade();
        let target = adw::CallbackAnimationTarget::new(move |f| {
            data.borrow_mut().fraction = f;
            if let Some(a) = a.upgrade() {
                a.invalidate()
            }
        });
        let animation = adw::TimedAnimation::new(&area, 0., 1., 260, target);
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_spacing(15)
            .css_classes(["card"])
            .build();
        let mut values = vec![];
        let [clock, memory_clock, memory_usage] = discrete_titles();
        let titles = [
            tr("显卡负载", "GPU load"),
            clock,
            memory_clock,
            memory_usage,
            tr("核心电压", "Core voltage"),
            tr("温度", "Temperature"),
            tr("功耗", "Power"),
            tr("风扇转速", "Fan speed"),
            tr("风扇占空比", "Fan duty cycle"),
        ]
        .map(|title| label(title, &["caption", "dim-label"]));
        for (i, title) in titles.iter().enumerate() {
            let item = vbox(4);
            item.set_margin_start(16);
            if i < 3 {
                item.set_margin_top(14)
            } else if i >= 6 {
                item.set_margin_bottom(14)
            }
            item.append(title);
            let value = label("", &["numeric", "heading", "accent"]);
            item.append(&value);
            values.push(value);
            grid.attach(&item, (i % 3) as i32, (i / 3) as i32, 1, 1);
        }
        root.append(&grid);
        let more = label("", &[]);
        root.append(&more);
        Self {
            root,
            area,
            values,
            clock_memory_titles: [titles[1].clone(), titles[2].clone(), titles[3].clone()],
            more,
            plot,
            animation,
        }
    }

    pub fn feed(&self, s: &Value, shared: Option<SharedReadings>) {
        let fan = &s["fan"];
        let load = s["busy_percent"].as_f64();
        let (mhz, [core_clock, memory_clock_or_request, memory_usage]) = clock_readings(s, shared);
        let titles = if shared.is_some() {
            SharedReadings::titles()
        } else {
            discrete_titles()
        };
        for (label, title) in self.clock_memory_titles.iter().zip(titles) {
            if label.text() != title {
                label.set_text(title);
            }
        }
        let tip = shared.map(|_| {
            tr(
                "DRM 客户端在系统内存中的驻留用量估算",
                "Estimated resident system memory used by DRM clients",
            )
        });
        if self.clock_memory_titles[2].tooltip_text().as_deref() != tip {
            self.clock_memory_titles[2].set_tooltip_text(tip);
        }
        let watts = s["power"]["current"]
            .as_f64()
            .or(s["power"]["average"].as_f64());
        let temp = s["temps"]
            .as_object()
            .into_iter()
            .flat_map(|t| t.values())
            .filter(|s| s["primary"] != false)
            .find_map(|t| t["current"].as_f64());
        let at = glib::monotonic_time() as f64 / 1e6;
        let time = glib::DateTime::now_local()
            .and_then(|t| t.format("%H:%M:%S"))
            .map(|s| s.to_string())
            .unwrap_or_default();
        let animate = {
            let mut data = self.plot.borrow_mut();
            while data.history.len() >= 120 || data.history.front().is_some_and(|s| at - s.at > 60.)
            {
                data.history.pop_front();
            }
            let values = [load, temp, mhz.map(|v| v / 1000.), watts];
            let animate = self.area.is_mapped()
                && data.history.back().is_some_and(|last| {
                    last.values[data.metric]
                        .zip(values[data.metric])
                        .is_some_and(|(a, b)| a != b)
                });
            data.history.push_back(Reading { at, time, values });
            data.fraction = if animate { 0. } else { 1. };
            animate
        };
        let readings = [
            format!("{} %", fmt_opt(load, 0)),
            core_clock,
            memory_clock_or_request,
            memory_usage,
            format!("{} mV", fmt_opt(s["voltage"]["gpu"].as_f64(), 0)),
            format!("{} °C", fmt_opt(temp, 1)),
            format!("{} W", fmt_opt(watts, 2)),
            format!("{} RPM", fmt_opt(fan["speed_current"].as_f64(), 0)),
            format!(
                "{} %",
                fmt_opt(fan["pwm_current"].as_f64().map(|f| f / 2.55), 1)
            ),
        ];
        for (l, t) in self.values.iter().zip(readings) {
            let display = if t.starts_with('—') { "—" } else { &t };
            if l.text() != display {
                l.set_text(display);
            }
        }
        let mut extra = vec![];
        if let Some(temps) = s["temps"].as_object() {
            for (name, t) in temps {
                if let Some(v) = t["current"].as_f64() {
                    extra.push(format!("{}  {v:.1} °C", sensor(&name.to_lowercase())));
                }
            }
        }
        if let Some(limits) = s["throttle_info"].as_object() {
            let list = limits
                .keys()
                .map(|k| throttle(k))
                .collect::<Vec<_>>()
                .join(tr("、", ", "));
            extra.push(format!(
                "{}  {}",
                tr("当前限制", "Active limits"),
                if list.is_empty() {
                    tr("无", "None")
                } else {
                    &list
                }
            ));
        }
        if let Some(states) = s["active_power_states"].as_object() {
            for (key, state) in states {
                if let Some(v) = state["Index"].as_u64() {
                    let title = match key.as_str() {
                        "core" => tr("核心", "Core"),
                        "memory" => tr("显存", "VRAM"),
                        _ => key.as_str(),
                    };
                    extra.push(format!("{title}  P{v}"))
                }
            }
        }
        let more_txt = extra.join("     ");
        if self.more.text() != more_txt {
            self.more.set_text(&more_txt);
        }
        self.more.set_visible(!extra.is_empty());
        if animate {
            self.animation.reset();
            self.animation.play();
        } else {
            if self.animation.state() == adw::AnimationState::Playing {
                self.animation.skip();
            }
            self.area.invalidate();
        }
    }

    #[cfg(test)]
    pub(super) fn clock_memory_labels(&self) -> [(String, String); 3] {
        std::array::from_fn(|index| {
            (
                self.clock_memory_titles[index].text().to_string(),
                self.values[index + 1].text().to_string(),
            )
        })
    }
}
fn sensor(key: &str) -> &str {
    match key {
        "edge" => tr("核心边缘", "GPU edge"),
        "junction" => tr("核心热点", "GPU hotspot"),
        "gpu" => tr("GPU 核心", "GPU core"),
        "gpu hotspot" => tr("GPU 热点", "GPU hotspot"),
        "hotspot" => tr("GPU 热点", "GPU hotspot"),
        "mem" => tr("显存", "VRAM"),
        "vram" => tr("显存", "VRAM"),
        "mctrl" => tr("显存控制器", "VRAM controller"),
        "pcie" => "PCIe",
        "pkg" => tr("封装", "Package"),
        "skin" => tr("外壳", "Case"),
        "soc" => "SoC",
        "northbridge" => tr("北桥", "Northbridge"),
        "vrgfx" => tr("核心供电", "GPU voltage regulator"),
        "vrmem" => tr("显存供电", "VRAM voltage regulator"),
        "vrsoc" => tr("SoC 供电", "SoC voltage regulator"),
        "display" => tr("显示引擎", "Display engine"),
        "video" => tr("视频引擎", "Video engine"),
        "host" => tr("主机接口", "Host interface"),
        "sm" => tr("流式多处理器（SM）", "Streaming multiprocessor (SM)"),
        _ => key,
    }
}
fn throttle(key: &str) -> &str {
    match key {
        "SW_POWER_CAP" => tr("软件功率限制", "Software power limit"),
        "SW_THERMAL_SLOWDOWN" => tr("软件温度限制", "Software thermal limit"),
        "HW_SLOWDOWN" => tr("硬件降频", "Hardware slowdown"),
        "HW_THERMAL_SLOWDOWN" => tr("硬件温度限制", "Hardware thermal limit"),
        "HW_POWER_BRAKE_SLOWDOWN" => tr("外部供电限制", "External power limit"),
        "APPLICATIONS_CLOCKS_SETTING" => tr("应用频率设置", "Application clock settings"),
        "SYNC_BOOST" => tr("同步加速", "Sync Boost"),
        "DISPLAY_CLOCK_SETTING" => tr("显示频率设置", "Display clock settings"),
        "pl1" => tr("持续功率限制（PL1）", "Sustained power limit (PL1)"),
        "pl2" => tr("短时功率限制（PL2）", "Short-term power limit (PL2)"),
        "pl4" => tr("瞬时功率限制（PL4）", "Peak power limit (PL4)"),
        "thermal" => tr("温度限制", "Thermal limit"),
        "prochot" => tr("处理器高温", "Processor overheating"),
        "vr_thermalert" => tr("供电模块温度限制", "Voltage regulator thermal limit"),
        _ => key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_clock_and_memory_use_client_units_and_preserve_zero() {
        let stats = json!({
            "clockspeed":{"gpu_clockspeed":1350,"vram_clockspeed":0},
            "vram":{"used":0,"total":0}
        });
        let gpu = json!({
            "shared_memory":true,"mhz":0,"requested_mhz":350,
            "memory_used":28.5,"memory_total":null
        });
        let (actual, displays) = clock_readings(&stats, SharedReadings::from_gpu(&gpu));
        assert_eq!(actual, Some(0.));
        assert_eq!(displays, ["0 MHz", "350 MHz", "28.5 MiB"]);

        let gpu = json!({"shared_memory":true,"mhz":null,"requested_mhz":350});
        let (actual, displays) = clock_readings(&stats, SharedReadings::from_gpu(&gpu));
        assert_eq!(actual, None);
        assert_eq!(displays, ["—", "350 MHz", "—"]);
        let idle = json!({"shared_memory":true,"memory_used":0});
        let (_, displays) = clock_readings(&stats, SharedReadings::from_gpu(&idle));
        assert_eq!(displays, ["—", "—", "0.0 MiB"]);
    }

    #[test]
    fn discrete_clock_and_vram_keep_lact_units() {
        let stats = json!({
            "clockspeed":{"gpu_clockspeed":1500,"vram_clockspeed":7000},
            "vram":{"used":536870912,"total":4294967296_u64}
        });
        let (actual, displays) = clock_readings(&stats, None);
        assert_eq!(actual, Some(1500.));
        assert_eq!(displays, ["1500 MHz", "7000 MHz", "512 / 4096 MiB"]);
    }
}
