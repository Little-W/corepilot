// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::canvas::CachedCanvas;
use monitor::{color, dot, line};

const DEFAULT: [(i32, f64); 5] = [(40, 30.), (50, 35.), (60, 50.), (70, 75.), (80, 100.)];
type Bounds = (i32, i32, f64, f64);
type Points = Vec<(i32, f64)>;

fn fit(mut points: Points, (lo, hi, min, max): Bounds, hardware: bool) -> Points {
    if points.is_empty() {
        points = DEFAULT.to_vec()
    }
    points.sort_by_key(|p| p.0);
    if hardware && points.len() != 5 && hi - lo >= 4 {
        points = (0..5)
            .map(|i| {
                let x = lo + ((hi - lo) as f64 * i as f64 / 4.).round() as i32;
                let j = points.partition_point(|(t, _)| *t < x);
                let y = if j == 0 {
                    points[0].1
                } else if j == points.len() {
                    points[j - 1].1
                } else {
                    let (t, v) = points[j - 1];
                    let (tt, vv) = points[j];
                    v + (vv - v) * (x - t) as f64 / (tt - t) as f64
                };
                (x, y)
            })
            .collect();
    }
    points.truncate((hi - lo + 1) as usize);
    let n = points.len();
    let mut prev = lo - 1;
    for (i, (t, y)) in points.iter_mut().enumerate() {
        *t = (*t).clamp(prev + 1, hi - (n - i - 1) as i32);
        prev = *t;
        if hardware {
            *y = y.round()
        }
        *y = y.clamp(min, max);
    }
    points
}
fn curve(points: &[(i32, f64)], hardware: bool) -> Result<Value, String> {
    if hardware && points.len() != 5 {
        return Err(tr(
            "此显卡的固件要求曲线包含 5 个控制点。",
            "The GPU firmware requires exactly 5 control points.",
        )
        .into());
    }
    if points.is_empty() || points.windows(2).any(|p| p[0].0 >= p[1].0) {
        return Err(tr(
            "风扇曲线中每个控制点的温度必须依次升高。",
            "Temperatures must increase from one point to the next.",
        )
        .into());
    }
    if points.windows(2).any(|p| p[0].1 > p[1].1) {
        return Err(tr(
            "温度升高时风扇占空比应保持不变或提高。",
            "Fan duty cycle must stay the same or increase as temperature rises.",
        )
        .into());
    }
    let mut out = json!({});
    for &(t, p) in points {
        let duty = p / 100.;
        out[t.to_string()] = json!(if hardware && (duty as f32 * 100.) as i32 != p as i32 {
            duty + 1e-7
        } else {
            duty
        });
    }
    Ok(out)
}

fn rpm(stats: &Value) -> Option<String> {
    stats["fan"]["speed_current"].as_u64().map(|r| {
        if r >= 1000 {
            format!("{},{:03} RPM", r / 1000, r % 1000)
        } else {
            format!("{r} RPM")
        }
    })
}

fn sensor(key: &str) -> &str {
    match key.to_lowercase().as_str() {
        "edge" | "gpu" => tr("核心温度", "Core temperature"),
        "hotspot" | "junction" => tr("热点温度", "Hotspot temperature"),
        "mem" => tr("显存温度", "VRAM temperature"),
        "" => tr("温度", "Temperature"),
        _ => key,
    }
}

pub(super) struct Fans {
    pub root: gtk::Box,
    controls: Option<Rc<Controls>>,
    initial: Value,
}
struct Controls {
    hardware: bool,
    bounds: Bounds,
    mode: gtk::DropDown,
    fixed: gtk::SpinButton,
    sensor: gtk::DropDown,
    keys: Vec<String>,
    interval: gtk::SpinButton,
    delay: gtk::SpinButton,
    threshold: gtk::SpinButton,
    auto: Option<gtk::SpinButton>,
    zero: Option<gtk::Switch>,
    stop: Option<gtk::SpinButton>,
    readings: gtk::Label,
    plot: CachedCanvas,
    points: RefCell<Points>,
    pick: gtk::DropDown,
    x: gtk::SpinButton,
    y: gtk::SpinButton,
    add: gtk::Button,
    remove: gtk::Button,
    sync: Cell<bool>,
    hover: Cell<Option<usize>>,
    drag: Cell<Option<(f64, f64)>>,
    stats: RefCell<Value>,
}
impl Fans {
    pub fn new(s: &Value) -> Self {
        let root = vbox(SECTION_GAP);
        let stats = &s["stats"];
        let fan = &stats["fan"];
        let cfg = &s["config"];
        let flags = |key: &str| {
            s["info"]["flags"]
                .as_array()
                .is_some_and(|v| v.iter().any(|k| k == key))
        };
        if !flags("ConfigurableFanControl")
            || (fan["pwm_current"].is_null() && fan["speed_current"].is_null())
        {
            root.append(
                &adw::StatusPage::builder()
                    .title(tr(
                        "此显卡未提供可调节的风扇通道",
                        "This GPU has no adjustable fans",
                    ))
                    .description(tr(
                        "笔记本的机身风扇可在侧边栏的“风扇与散热”中查看。",
                        "To view laptop fans, open Cooling in the sidebar.",
                    ))
                    .icon_name("dialog-information-symbolic")
                    .build(),
            );
            return Self {
                root,
                controls: None,
                initial: Value::Null,
            };
        }
        let hardware = flags("HasPmfw");
        let settings = &cfg["fan_control_settings"];
        let value =
            |k: &str, default: f64| settings[k].as_f64().or(fan[k].as_f64()).unwrap_or(default);
        let (lo, hi) = as_pair(&fan["temperature_range"])
            .filter(|(l, h)| *l >= -273. && *h < 1000.)
            .unwrap_or((20., 115.));
        let pwm = |k: &str, v: f64| {
            let f = fan[k].as_f64().unwrap_or(v) / 2.55;
            if hardware { f.round() } else { f }.clamp(0., 100.)
        };
        let min = pwm("pwm_min", 0.);
        let max = pwm("pwm_max", 255.).max(min);
        let bounds = (lo as i32, hi as i32, min, max);
        let modes = group(&root, tr("风扇控制", "Fan control"));
        let mode = choice(&[
            tr("固件自动控制", "Firmware control"),
            tr("固定转速", "Fixed speed"),
            tr("温度曲线", "Temperature curve"),
        ]);
        if cfg["fan_control_enabled"]
            .as_bool()
            .or(fan["control_enabled"].as_bool())
            == Some(true)
        {
            mode.set_selected(
                if settings["mode"].as_str().or(fan["control_mode"].as_str()) == Some("static") {
                    1
                } else {
                    2
                },
            )
        }
        field(&modes, tr("控制方式", "Control mode"), "", None, &mode);
        let fixed = spin(min, max, 100. * value("static_speed", 0.5), 1);
        let fixed_row = field(
            &modes,
            tr("风扇占空比（%）", "Fan duty cycle (%)"),
            "",
            None,
            &slider(&fixed, 1., 5.),
        );
        let readings = label("", &["dim-label"]);
        root.append(&readings);
        let custom = vbox(SECTION_GAP);
        let reveal = gtk::Revealer::builder()
            .child(&custom)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .build();
        root.append(&reveal);
        let update = move |m: &gtk::DropDown| {
            fixed_row.set_visible(m.selected() == 1);
            reveal.set_reveal_child(m.selected() == 2)
        };
        update(&mode);
        mode.connect_selected_notify(update);
        let mut keys: Vec<_> = stats["temps"]
            .as_object()
            .into_iter()
            .flat_map(|t| t.iter())
            .filter(|(_, v)| v["display_only"] != true)
            .map(|(k, _)| k.clone())
            .collect();
        keys.sort();
        let key = if hardware {
            keys.iter()
                .find(|k| matches!(k.to_lowercase().as_str(), "junction" | "hotspot"))
                .map(String::as_str)
        } else {
            settings["temperature_key"]
                .as_str()
                .or(fan["temperature_key"].as_str())
        }
        .unwrap_or("edge");
        let source = choice(&keys.iter().map(|k| sensor(k)).collect::<Vec<_>>());
        if let Some(i) = keys
            .iter()
            .position(|k| k == key)
            .or_else(|| keys.iter().position(|k| k == "edge"))
        {
            source.set_selected(i as u32)
        }
        let raw = settings["curve"]
            .as_object()
            .filter(|m| !m.is_empty())
            .or(fan["curve"].as_object());
        let points = fit(
            raw.into_iter()
                .flat_map(|m| m.iter())
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_f64()? * 100.)))
                .collect(),
            bounds,
            hardware,
        );
        let g = group(&custom, tr("风扇曲线", "Fan curve"));
        g.set_description(Some(tr(
            "拖动控制点可同时调整温度与占空比。",
            "Drag a point to adjust its temperature and duty cycle.",
        )));
        let body = vbox(8);
        g.add(&body);
        let plot = CachedCanvas::new();
        plot.set_hexpand(true);
        plot.set_content_height(262);
        body.append(&plot);
        let add = button(tr("添加点", "Add point"), "");
        let remove = button(tr("移除末点", "Remove last point"), "");
        let reset = button(tr("恢复默认", "Restore defaults"), "");
        add.set_tooltip_text(Some(tr(
            "在曲线的高温端添加一个控制点",
            "Add a point at the high-temperature end of the curve",
        )));
        remove.set_tooltip_text(Some(tr(
            "移除温度最高的控制点",
            "Remove the point with the highest temperature",
        )));
        add.set_visible(!hardware);
        remove.set_visible(!hardware);
        let tools = hbox(8);
        tools.set_halign(gtk::Align::End);
        tools.append(&add);
        tools.append(&remove);
        tools.append(&reset);
        body.append(&tools);
        let pick = choice(&[]);
        let x = spin(lo, hi, lo, 0);
        let y = spin(min, max, min, if hardware { 0 } else { 1 });
        let inputs = hbox(8);
        inputs.set_homogeneous(true);
        for (title, w) in [
            (
                tr("控制点", "Control point"),
                pick.upcast_ref::<gtk::Widget>(),
            ),
            (tr("温度（°C）", "Temperature (°C)"), x.upcast_ref()),
            (tr("占空比（%）", "Duty cycle (%)"), y.upcast_ref()),
        ] {
            let col = vbox(4);
            w.set_hexpand(true);
            let l = label(title, &[]);
            l.set_mnemonic_widget(Some(w));
            col.append(&l);
            col.append(w);
            inputs.append(&col);
        }
        body.append(&inputs);
        let interval = spin(50., 60000., value("interval_ms", 500.), 0);
        let delay = spin(0., 120000., value("spindown_delay_ms", 5000.), 0);
        let threshold = spin(0., 100., value("change_threshold", 2.), 0);
        let auto = flags("AutoFanThreshold").then(|| spin(0., hi, value("auto_threshold", 0.), 0));
        if !hardware || auto.is_some() {
            let opts = group(
                &custom,
                tr("温度采样与响应", "Temperature sampling and response"),
            );
            if !hardware {
                field(
                    &opts,
                    tr("温度来源", "Temperature source"),
                    "",
                    None,
                    &source,
                );
                field(
                    &opts,
                    tr("采样周期（ms）", "Sample interval (ms)"),
                    "",
                    None,
                    &interval,
                );
                field(
                    &opts,
                    tr("降速延迟（ms）", "Slowdown delay (ms)"),
                    "",
                    None,
                    &slider(&delay, 10., 1000.),
                );
                field(
                    &opts,
                    tr("温差阈值（°C）", "Temperature threshold (°C)"),
                    "",
                    None,
                    &slider(&threshold, 1., 5.),
                );
            }
            if let Some(a) = &auto {
                field(
                    &opts,
                    tr("固件接管温度（°C）", "Firmware control below (°C)"),
                    tr(
                        "低于此温度时由固件控制，设为 0 可关闭此功能。",
                        "Below this temperature, the firmware controls the fan. Set to 0 to disable.",
                    ),
                    None,
                    &slider(a, 1., 5.),
                );
            }
        }
        let info = &fan["pmfw_info"];
        let options = &cfg["pmfw_options"];
        let zero = info["zero_rpm_enable"].as_bool().map(|b| {
            gtk::Switch::builder()
                .active(options["zero_rpm"].as_bool().unwrap_or(b))
                .build()
        });
        let temp = &info["zero_rpm_temperature"];
        let stop = temp["current"].as_f64().map(|v| {
            let (a, b) = as_pair(&temp["allowed_range"]).unwrap_or((0., v));
            spin(a, b, options["zero_rpm_threshold"].as_f64().unwrap_or(v), 0)
        });
        if zero.is_some() || stop.is_some() {
            let g = group(&custom, tr("零转速模式", "Zero RPM mode"));
            if let Some(z) = &zero {
                field(
                    &g,
                    tr(
                        "低温时允许风扇停转",
                        "Allow fans to stop at low temperatures",
                    ),
                    "",
                    None,
                    z,
                );
            }
            if let Some(t) = &stop {
                let s = slider(t, 1., 5.);
                field(
                    &g,
                    tr("停转温度（°C）", "Fan stop temperature (°C)"),
                    "",
                    None,
                    &s,
                );
                if let Some(z) = &zero {
                    z.bind_property("active", &s, "sensitive")
                        .sync_create()
                        .build();
                }
            }
        }
        let c = Rc::new(Controls {
            hardware,
            bounds,
            mode,
            fixed,
            sensor: source,
            keys,
            interval,
            delay,
            threshold,
            auto,
            zero,
            stop,
            readings,
            plot,
            points: RefCell::new(points),
            pick,
            x,
            y,
            add,
            remove,
            sync: Cell::new(false),
            hover: Cell::new(None),
            drag: Cell::new(None),
            stats: RefCell::new(stats.clone()),
        });
        c.connect(&reset);
        c.refresh(0);
        c.update();
        Self {
            root,
            initial: c.values(),
            controls: Some(c),
        }
    }
    pub fn feed(&self, stats: &Value) {
        if let Some(c) = &self.controls {
            *c.stats.borrow_mut() = stats.clone();
            c.update();
        }
    }
    pub fn apply(&self, config: &mut Value) -> Result<(), String> {
        let Some(c) = &self.controls else {
            return Ok(());
        };
        let values = c.values();
        if values == self.initial {
            return Ok(());
        }
        let mode = c.mode.selected();
        config["fan_control_enabled"] = json!(mode != 0);
        if mode == 0 {
            return Ok(());
        }
        if mode == 2 && !c.hardware && c.selected().is_none() {
            return Err(tr(
                "请选择可用的温度传感器。",
                "Select an available temperature sensor.",
            )
            .into());
        }
        let s = &mut config["fan_control_settings"];
        s["mode"] = json!(if mode == 1 { "static" } else { "curve" });
        s["static_speed"] = json!(c.fixed.value() / 100.);
        if mode == 2 {
            s["curve"] = curve(&c.points.borrow(), c.hardware)?;
        } else if values[7] != self.initial[7]
            && let Ok(points) = curve(&c.points.borrow(), c.hardware)
        {
            s["curve"] = points;
        }
        if s["curve"].is_null() {
            let mut original = json!({});
            for point in self.initial[7].as_array().into_iter().flatten() {
                if let (Some(temp), Some(duty)) = (point[0].as_i64(), point[1].as_f64()) {
                    original[temp.to_string()] = json!(duty / 100.);
                }
            }
            s["curve"] = original;
        }
        if !c.hardware || s["temperature_key"].is_null() {
            s["temperature_key"] = json!(c.selected().unwrap_or("edge"));
        }
        if !c.hardware || s["interval_ms"].is_null() {
            s["interval_ms"] = json!(c.interval.value_as_int());
        }
        if !c.hardware {
            s["spindown_delay_ms"] = json!(c.delay.value_as_int());
            s["change_threshold"] = json!(c.threshold.value_as_int());
        }
        if let Some(a) = &c.auto {
            if a.value_as_int() > 0 {
                s["auto_threshold"] = json!(a.value_as_int())
            } else if let Some(m) = s.as_object_mut() {
                m.remove("auto_threshold");
            }
        }
        if mode == 2 {
            for (i, k) in [(8, "zero_rpm"), (9, "zero_rpm_threshold")] {
                if values[i] != self.initial[i] {
                    config["pmfw_options"][k] = values[i].clone()
                }
            }
        }
        Ok(())
    }
}

impl Controls {
    fn selected(&self) -> Option<&str> {
        self.keys
            .get(self.sensor.selected() as usize)
            .map(String::as_str)
    }
    fn values(&self) -> Value {
        json!([
            self.mode.selected(),
            self.fixed.value(),
            self.selected(),
            self.interval.value_as_int(),
            self.delay.value_as_int(),
            self.threshold.value_as_int(),
            self.auto.as_ref().map(|a| a.value_as_int()),
            *self.points.borrow(),
            self.zero.as_ref().map(|z| z.is_active()),
            self.stop.as_ref().map(|s| s.value_as_int())
        ])
    }
    fn update(&self) {
        let stats = self.stats.borrow();
        let key = self.selected().unwrap_or("");
        let missing = || tr("暂无读数", "No reading").to_owned();
        self.readings.set_label(&format!(
            "{} {}    {} {}    {} {}",
            sensor(key),
            stats["temps"][key]["current"]
                .as_f64()
                .map(|t| format!("{t} °C"))
                .unwrap_or_else(missing),
            tr("转速", "Speed"),
            rpm(&stats).unwrap_or_else(missing),
            tr("占空比", "Duty cycle"),
            stats["fan"]["pwm_current"]
                .as_f64()
                .map(|v| format!("{:.1}%", v / 2.55))
                .unwrap_or_else(missing)
        ));
        self.plot.invalidate();
    }
    fn refresh(&self, i: usize) {
        self.sync.set(true);
        let points = self.points.borrow();
        let names: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(i, (t, _))| format!("{} · {t} °C", i + 1))
            .collect();
        self.pick.set_model(Some(&gtk::StringList::new(
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        )));
        self.pick.set_selected(i as u32);
        self.set_inputs(i)
    }
    fn set_inputs(&self, i: usize) {
        self.sync.set(true);
        let points = self.points.borrow();
        let (lo, hi, _, _) = self.bounds;
        let min = if i == 0 { lo } else { points[i - 1].0 + 1 };
        let max = points.get(i + 1).map(|p| p.0 - 1).unwrap_or(hi);
        self.x.set_range(min as f64, max as f64);
        self.x.set_value(points[i].0 as f64);
        self.y.set_value(points[i].1);
        self.add
            .set_sensitive(points.len() < (hi - lo + 1) as usize);
        self.remove.set_sensitive(points.len() > 1);
        self.sync.set(false);
        self.plot.invalidate();
    }
    fn xy(&self, t: f64, d: f64) -> (f64, f64) {
        let (lo, hi, min, max) = self.bounds;
        (
            60. + (self.plot.width() - 90).max(1) as f64
                * if hi > lo {
                    (t - lo as f64) / (hi - lo) as f64
                } else {
                    0.5
                },
            30. + (self.plot.height() - 72).max(1) as f64
                * if max > min {
                    (max - d) / (max - min)
                } else {
                    0.5
                },
        )
    }
    fn hit(&self, x: f64, y: f64) -> Option<usize> {
        self.points
            .borrow()
            .iter()
            .enumerate()
            .filter_map(|(i, (t, d))| {
                let (px, py) = self.xy(*t as f64, *d);
                let (a, b) = ((px - x).abs(), (py - y).abs());
                (a <= 15. && b <= 13.).then_some((a * a + b * b, i))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|p| p.1)
    }
    fn set_hover(&self, hit: Option<usize>) {
        if self.hover.replace(hit) != hit {
            self.plot.set_cursor_from_name(hit.map(|_| "move"));
            self.plot.invalidate();
        }
    }
    fn connect(self: &Rc<Self>, reset: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.sensor.connect_selected_notify(move |_| {
            if let Some(c) = weak.upgrade() {
                c.update()
            }
        });
        let weak = Rc::downgrade(self);
        self.pick.connect_selected_notify(move |dd| {
            if let Some(c) = weak.upgrade()
                && !c.sync.get()
                && (dd.selected() as usize) < c.points.borrow().len()
            {
                c.set_inputs(dd.selected() as usize)
            }
        });
        for s in [&self.x, &self.y] {
            let weak = Rc::downgrade(self);
            s.connect_value_changed(move |_| {
                if let Some(c) = weak.upgrade()
                    && !c.sync.get()
                {
                    let i = c.pick.selected() as usize;
                    c.points.borrow_mut()[i] = (c.x.value_as_int(), c.y.value());
                    c.refresh(i);
                }
            });
        }
        for (b, op) in [
            (&self.add, "add"),
            (&self.remove, "remove"),
            (reset, "reset"),
        ] {
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(c) = weak.upgrade() {
                    let mut points = c.points.borrow_mut();
                    let mut i = 0;
                    if op == "add" && !c.hardware && c.add.get_sensitive() {
                        let (_, hi, _, max) = c.bounds;
                        for (index, p) in points.iter_mut().rev().enumerate() {
                            if p.0 < hi - index as i32 {
                                break;
                            }
                            p.0 -= 1
                        }
                        i = points.len();
                        points.push((hi, max));
                    } else if op == "remove" && !c.hardware && points.len() > 1 {
                        points.pop();
                    } else if op == "reset" {
                        *points = fit(DEFAULT.to_vec(), c.bounds, c.hardware);
                        c.delay.set_value(5000.);
                        c.threshold.set_value(2.);
                    }
                    drop(points);
                    c.set_hover(None);
                    c.refresh(i)
                }
            });
        }
        let drag = gtk::GestureDrag::builder().button(1).build();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |g, x, y| {
            if let Some(c) = weak.upgrade()
                && let Some(i) = c.hit(x, y)
            {
                c.pick.set_selected(i as u32);
                c.hover.set(Some(i));
                c.plot.set_cursor_from_name(Some("move"));
                c.drag.set(Some((c.x.value(), c.y.value())));
                g.set_state(gtk::EventSequenceState::Claimed);
            } else {
                g.set_state(gtk::EventSequenceState::Denied);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, x, y| {
            if let Some(c) = weak.upgrade()
                && let Some((a, b)) = c.drag.get()
            {
                let (lo, hi, min, max) = c.bounds;
                c.x.set_value(
                    (a + x * (hi - lo) as f64 / (c.plot.width() - 90).max(1) as f64).round(),
                );
                let d = b - y * (max - min) / (c.plot.height() - 72).max(1) as f64;
                c.y.set_value(if y == 0. { b } else { d.round_ties_even() });
                c.hover.set(Some(c.pick.selected() as usize));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |gesture, dx, dy| {
            if let Some(c) = weak.upgrade()
                && c.drag.take().is_some()
            {
                let hit = gesture.start_point().and_then(|(x, y)| c.hit(x + dx, y + dy));
                c.set_hover(hit);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_cancel(move |_, _| {
            if let Some(c) = weak.upgrade() {
                c.drag.set(None);
                c.set_hover(None);
            }
        });
        self.plot.add_controller(drag);
        let m = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        m.connect_motion(move |_, x, y| {
            if let Some(c) = weak.upgrade()
                && c.drag.get().is_none()
            {
                c.set_hover(c.hit(x, y));
            }
        });
        let weak = Rc::downgrade(self);
        m.connect_leave(move |_| {
            if let Some(c) = weak.upgrade()
                && c.drag.get().is_none()
            {
                c.set_hover(None);
            }
        });
        self.plot.add_controller(m);
        let weak = Rc::downgrade(self);
        self.plot.set_draw_func(move |_, ctx, w, h| {
            if let Some(c) = weak.upgrade() {
                c.draw(ctx, w as f64, h as f64)
            }
        });
    }
    fn draw(&self, c: &cairo::Context, w: f64, h: f64) {
        let (lo, hi, min, max) = self.bounds;
        let ink = self.plot.color();
        let style = adw::StyleManager::default();
        let accent = style.accent_color_rgba();
        let bg = if style.is_dark() { 0.15 } else { 1. };
        c.set_source_rgb(bg, bg, bg);
        let _ = c.paint();
        c.set_line_width(1.);
        let layout = self.plot.create_pango_layout(None);
        layout.set_font_description(Some(&pango::FontDescription::from_string("Sans 10")));
        let measure = |s: &str| {
            layout.set_text(s);
            let (w, h) = layout.pixel_size();
            (w as f64, h as f64)
        };
        let text = |x: f64, y: f64, s: &str, align: f64, ink: gdk::RGBA| {
            let (w, _) = measure(s);
            let snapshot = gtk::Snapshot::new();
            snapshot.append_layout(&layout, &ink);
            if let Some(node) = snapshot.to_node() {
                let _ = c.save();
                c.translate(x - align * w, y);
                node.draw(c);
                let _ = c.restore();
            }
        };
        for i in 0..if lo == hi { 1 } else { 6 } {
            let v = (lo as f64 + (hi - lo) as f64 * i as f64 / 5.).round();
            let x = self.xy(v, min).0;
            color(c, ink, 0.18);
            line(c, x, 30., x, h - 42.);
            color(c, ink, 1.);
            text(x, h - 35., &v.to_string(), 0.5, ink)
        }
        for i in 0..if min == max { 1 } else { 5 } {
            let v = min + (max - min) * i as f64 / 4.;
            let y = self.xy(lo as f64, v).1;
            color(c, ink, 0.18);
            line(c, 60., y, w - 30., y);
            color(c, ink, 1.);
            text(52., y - 8., &format!("{v:.0}%"), 1., ink)
        }
        let duty_label = tr("占空比", "Duty cycle");
        text(10., 6., duty_label, 0., ink);
        text(
            w / 2. + 15.,
            h - 19.,
            tr("温度（°C）", "Temperature (°C)"),
            0.5,
            ink,
        );
        let points = self.points.borrow();
        color(c, accent, 1.);
        c.set_line_width(2.5);
        c.move_to(60., self.xy(lo as f64, points[0].1).1);
        for &(t, d) in points.iter() {
            let (x, y) = self.xy(t as f64, d);
            c.line_to(x, y)
        }
        c.line_to(w - 30., self.xy(hi as f64, points.last().unwrap().1).1);
        let _ = c.stroke();
        let stats = self.stats.borrow();
        let temp = stats["temps"][self.selected().unwrap_or("")]["current"].as_f64();
        let duty = stats["fan"]["pwm_current"].as_f64().map(|v| v / 2.55);
        let live = if style.is_dark() {
            gdk::RGBA::new(1., 0.73, 0.34, 1.)
        } else {
            gdk::RGBA::new(0.59, 0.30, 0.04, 1.)
        };
        color(c, live, 1.);
        let x = temp
            .filter(|v| *v >= lo as f64 && *v <= hi as f64)
            .map(|v| self.xy(v, min).0);
        let y = duty
            .filter(|v| *v >= min && *v <= max)
            .map(|v| self.xy(lo as f64, v).1);
        c.set_line_width(1.5);
        c.set_dash(&[4., 4.], 0.);
        if let Some(x) = x {
            line(c, x, 30., x, h - 42.)
        }
        if let Some(y) = y {
            line(c, 60., y, w - 30., y)
        }
        c.set_dash(&[], 0.);
        if let (Some(x), Some(y)) = (x, y) {
            c.set_source_rgb(bg, bg, bg);
            dot(c, x, y, 5.);
            color(c, live, 1.);
            dot(c, x, y, 3.5);
        }
        let rpm = rpm(&stats);
        if let Some(t) = temp {
            let mut title = format!("{t} °C");
            if let Some(r) = rpm {
                title.push_str(" · ");
                title.push_str(&r);
            }
            let (tw, _) = measure(&title);
            let pos = (x.unwrap_or(w - 30.) - tw / 2.)
                .max(60.)
                .max(18. + measure(duty_label).0)
                .min(w - tw - 6.);
            text(pos, 6., &title, 0., live);
        } else if let Some(r) = rpm {
            text(w - 30., 6., &r, 1., live);
        }
        let selected = self.pick.selected() as usize;
        for (i, &(t, d)) in points.iter().enumerate() {
            let (x, y) = self.xy(t as f64, d);
            let active = i == selected || self.hover.get() == Some(i);
            c.set_source_rgb(bg, bg, bg);
            dot(c, x, y, if active { 7. } else { 5.5 });
            color(c, accent, 1.);
            dot(c, x, y, if active { 5.5 } else { 4. });
            if active {
                c.set_source_rgb(bg, bg, bg);
                dot(c, x, y, 2.)
            }
        }
        let mut placed = Vec::new();
        let mut drawn = std::collections::HashSet::new();
        for i in self
            .hover
            .get()
            .into_iter()
            .chain([selected])
            .chain(0..points.len())
        {
            if !drawn.insert(i) {
                continue;
            }
            let Some(&(t, d)) = points.get(i) else {
                continue;
            };
            let (x, y) = self.xy(t as f64, d);
            let precision = usize::from(i == selected || self.hover.get() == Some(i));
            let title = format!("{t} °C · {d:.precision$}%");
            let (tw, th) = measure(&title);
            let left = (x - tw / 2.).min(w - tw - 2.).max(2.);
            for top in [y - th - 11., y + 10.] {
                if top < 30. || top + th > h - 42. {
                    continue;
                }
                if placed
                    .iter()
                    .any(|&(l, t, r, b)| left < r && left + tw + 4. > l && top < b && top + th > t)
                {
                    continue;
                }
                c.set_source_rgb(bg, bg, bg);
                c.rectangle(left - 2., top, tw + 4., th);
                let _ = c.fill();
                text(left, top, &title, 0., ink);
                placed.push((left - 4., top, left + tw + 4., top + th));
                break;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn curve_safety() {
        assert!(curve(&[(42, 63.), (50, 34.)], false).is_err());
        assert!(curve(&[(42, 63.), (42, 64.)], false).is_err());
        assert!(curve(&[(42, 63.), (52, 64.)], true).is_err());
        let p = fit(vec![(25, 30.), (80, 96.)], (20, 95, 45., 90.), true);
        assert_eq!(p.len(), 5);
        assert_eq!(p[0], (20, 45.));
        assert_eq!(p[4], (95, 90.));
        assert!(curve(&p, true).is_ok());
    }
}
