// SPDX-License-Identifier: GPL-3.0-only
//! Driver-reported limits and optional overrides for a single LACT profile.
// AMD voltage levels and NVIDIA curve controls follow LACT (© 2023 Ilya Zlobintsev, MIT).
use super::*;

struct Input {
    keys: Vec<String>,
    enabled: gtk::CheckButton,
    value: gtk::SpinButton,
    initial: (bool, f64),
}
struct Pair {
    key: String,
    enabled: gtk::CheckButton,
    lo: gtk::SpinButton,
    hi: gtk::SpinButton,
    initial: (bool, i32, i32),
}

fn write_at(v: &mut Value, path: &[String], value: Option<Value>) {
    if let Some((head, tail)) = path.split_first() {
        if tail.is_empty() {
            if let Some(value) = value {
                v[head] = value;
            } else if let Some(map) = v.as_object_mut() {
                map.remove(head);
            }
        } else {
            write_at(&mut v[head], tail, value);
            if v[head].is_null() || v[head].as_object().is_some_and(Map::is_empty) {
                if let Some(map) = v.as_object_mut() {
                    map.remove(head);
                }
            }
        }
    }
}

pub(super) struct Tuning {
    pub root: gtk::Box,
    pub initial: Value,
    inputs: Vec<Input>,
    pairs: Vec<Pair>,
    mizer: Option<(gtk::DropDown, Vec<String>, u32)>,
    pub curve: Option<Rc<curve::Editor>>,
}

impl Tuning {
    pub fn new(panel: &Rc<Panel>, s: &Value) -> Self {
        let initial = if s["config"].is_object() {
            s["config"].clone()
        } else {
            json!({"fan_control_enabled":false})
        };
        let mut t = Self {
            root: vbox(SECTION_GAP),
            initial,
            inputs: vec![],
            pairs: vec![],
            mizer: None,
            curve: None,
        };
        let stats = &s["stats"];
        let table = &s["clocks"]["table"];
        let clocks = &table["value"];
        let power = &stats["power"];
        let g = group(&t.root, tr("功率与性能", "Power and performance"));
        let cap = power["cap_current"].as_f64();
        let default = power["cap_default"].as_f64();
        g.set_description(Some(&format!(
            "{}{} W    ·    {}{} W\n{}",
            tr("当前上限 ", "Current limit  "),
            fmt_opt(cap, 1),
            tr("默认上限 ", "Default limit  "),
            fmt_opt(default, 1),
            tr(
                "勾选后可指定数值，取消勾选将移除方案中的对应设置。",
                "Check a box to set a value. Uncheck it to remove the setting from this profile."
            )
        )));
        if let (Some(lo), Some(hi)) = (power["cap_min"].as_f64(), power["cap_max"].as_f64()) {
            t.option(
                &g,
                &["power_cap"],
                tr("功率上限", "Power limit"),
                (lo, hi),
                cap.or(default).unwrap_or(lo),
                " W",
                2,
            );
            if cap.is_none() {
                g.add(&label(tr("驱动未返回当前功率上限，显卡服务可能拒绝修改。","The driver did not report the current power limit. The GPU service may reject changes."),&["warning"]))
            }
        }
        if let Some(modes) = stats["supported_power_mizer_modes"]
            .as_array()
            .filter(|a| !a.is_empty())
        {
            let keys: Vec<_> = modes
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let mut labels = vec![tr("由驱动管理", "Driver default")];
            labels.extend(keys.iter().map(|k| mode(k)));
            let dd = choice(&labels);
            let i = keys
                .iter()
                .position(|k| t.initial["power_mizer_mode"] == *k)
                .map(|i| i as u32 + 1)
                .unwrap_or(0);
            dd.set_selected(i);
            field(
                &g,
                "PowerMizer",
                &format!(
                    "{}  {}",
                    tr("当前模式", "Current mode"),
                    mode(stats["active_power_mizer_mode"].as_str().unwrap_or("—"))
                ),
                None,
                &dd,
            );
            t.mizer = Some((dd, keys, i));
        }
        let target = &stats["nvidia_thermal_info"]["target_temp"];
        if let Some(bounds) = as_pair(&target["allowed_range"]) {
            t.option(
                &g,
                &["nvidia_thermal_options", "target_temperature"],
                tr("目标温度", "Target temperature"),
                bounds,
                target["current"].as_f64().unwrap_or(bounds.0),
                " °C",
                0,
            );
        }
        let boost = &clocks["voltage_boost"];
        if let (Some(lo), Some(hi), Some(v)) = (
            boost["min"].as_f64(),
            boost["max"].as_f64(),
            boost["current"].as_f64(),
        ) {
            t.option(
                &g,
                &["voltage_boost"],
                tr("核心电压增强", "Core voltage boost"),
                (lo, hi),
                v,
                " %",
                0,
            );
        }
        let freq = group(&t.root, tr("频率范围", "Clock ranges"));
        if table["type"] == "intel" {
            if let (Some(lo), Some(hi), Some(values)) = (
                clocks["rpn_freq"].as_f64(),
                clocks["rp0_freq"].as_f64(),
                as_pair(&clocks["gt_freq"]),
            ) {
                if lo <= hi {
                    t.pair(
                        &freq,
                        "core",
                        tr("核显", "Integrated GPU"),
                        (lo, hi),
                        values,
                    )
                }
            }
            if let Some(v) = clocks["rpe_freq"].as_u64() {
                freq.set_description(Some(&format!(
                    "{}  {v} MHz",
                    tr("高能效频率", "Efficient clock speed")
                )))
            }
        } else if table["type"] == "nvidia" {
            for (key, name, kind) in [
                ("gpu", tr("核心", "Core"), "core"),
                ("vram", tr("显存", "VRAM"), "memory"),
            ] {
                if let Some(bounds) = as_pair(&clocks[format!("{key}_clock_range")]) {
                    t.pair(
                        &freq,
                        kind,
                        name,
                        bounds,
                        as_pair(&clocks[format!("{key}_locked_clocks")]).unwrap_or(bounds),
                    );
                }
            }
        }
        if table["type"] == "amd" && t.amd(clocks) {
            freq.set_visible(false)
        } else if t.pairs.is_empty() {
            freq.add(&label(
                tr(
                    "驱动没有提供可调频率范围。",
                    "The driver does not provide an adjustable clock range.",
                ),
                &["dim-label"],
            ))
        }
        if table["type"] == "nvidia"
            && let Some(editor) = curve::Editor::new(panel, clocks)
        {
            let section = group(&t.root, tr("电压频率曲线", "Voltage–frequency curve"));
            let b = button(tr("打开编辑器", "Open editor"), "");
            section.set_header_suffix(Some(&b));
            let weak = Rc::downgrade(&editor);
            b.connect_clicked(move |_| {
                if let Some(e) = weak.upgrade() {
                    e.present()
                }
            });
            let reveal = gtk::Revealer::builder()
                .transition_type(gtk::RevealerTransitionType::SlideDown)
                .child(&editor.root)
                .build();
            if editor.supported() {
                section.add(&editor.toggle);
                editor
                    .toggle
                    .bind_property("active", &reveal, "reveal-child")
                    .sync_create()
                    .build();
                editor.toggle.set_active(
                    t.initial["nvidia_gpu_vf_curve"]
                        .as_object()
                        .is_some_and(|m| !m.is_empty()),
                );
            } else {
                section.set_description(Some(tr("驱动未提供可调整的频率偏移范围，可打开编辑器查看曲线。","The driver does not provide an offset range. Open the editor to view the curve.")));
            }
            t.root.append(&reveal);
            editor.feed(stats);
            t.curve = Some(editor);
        }
        for (kind, title) in [("gpu", tr("核心", "Core")), ("mem", tr("显存", "VRAM"))] {
            let Some(data) = clocks[format!("{kind}_offsets")]
                .as_object()
                .filter(|m| !m.is_empty())
            else {
                continue;
            };
            let section = group(
                &t.root,
                &format!("{title}{}", tr("频率偏移", " clock offset")),
            );
            if kind == "gpu"
                && let Some(editor) = &t.curve
            {
                editor
                    .toggle
                    .bind_property("active", &section, "visible")
                    .invert_boolean()
                    .sync_create()
                    .build();
            }
            for (index, v) in data {
                if let (Some(lo), Some(hi), Some(current)) =
                    (v["min"].as_f64(), v["max"].as_f64(), v["current"].as_f64())
                {
                    t.option(
                        &section,
                        &[&format!("{kind}_clock_offsets"), index],
                        &format!("P{index}  {title}"),
                        (lo, hi),
                        current,
                        " MHz",
                        0,
                    );
                }
            }
        }
        t
    }
    fn option(
        &mut self,
        g: &adw::PreferencesGroup,
        path: &[&str],
        title: &str,
        (lo, hi): (f64, f64),
        current: f64,
        unit: &str,
        digits: u32,
    ) {
        if lo > hi {
            return;
        }
        let old = path.iter().fold(&self.initial, |v, k| &v[*k]).as_f64();
        let enabled = gtk::CheckButton::builder().active(old.is_some()).build();
        let value = spin(lo, hi, old.unwrap_or(current), digits);
        enabled
            .bind_property("active", &value, "sensitive")
            .sync_create()
            .build();
        field(
            g,
            title,
            &format!("{lo} {} {hi}{unit}", tr("至", "to")),
            Some(&enabled),
            &value,
        );
        self.inputs.push(Input {
            keys: path.iter().map(|s| s.to_string()).collect(),
            initial: (enabled.is_active(), value.value()),
            enabled,
            value,
        });
    }
    fn pair(
        &mut self,
        g: &adw::PreferencesGroup,
        key: &str,
        title: &str,
        (min, max): (f64, f64),
        values: (f64, f64),
    ) {
        let a = self.initial[format!("min_{key}_clock")].as_f64();
        let b = self.initial[format!("max_{key}_clock")].as_f64();
        let enabled = gtk::CheckButton::builder()
            .active(a.is_some() || b.is_some())
            .build();
        let lo = spin(min, max, a.unwrap_or(values.0), 0);
        let hi = spin(min, max, b.unwrap_or(values.1), 0);
        for value in [&lo, &hi] {
            enabled
                .bind_property("active", value, "sensitive")
                .sync_create()
                .build();
        }
        let line = hbox(6);
        line.append(&lo);
        line.append(&make_label(tr("至", "to"), &[]));
        line.append(&hi);
        field(
            g,
            title,
            tr("最低与最高频率（MHz）", "Minimum and maximum (MHz)"),
            Some(&enabled),
            &line,
        );
        self.pairs.push(Pair {
            key: key.into(),
            initial: (enabled.is_active(), lo.value_as_int(), hi.value_as_int()),
            enabled,
            lo,
            hi,
        });
    }
    fn amd(&mut self, clocks: &Value) -> bool {
        let data = &clocks["data"];
        let limits = &data["od_range"];
        let compact = clocks["kind"] == "gcn";
        let expand =
            gtk::CheckButton::with_label(tr("显示全部性能状态", "Show all performance states"));
        let count = self.inputs.len();
        for (domain, clock, title) in [
            ("gpu", "sclk", tr("核心", "Core")),
            ("mem", "mclk", tr("显存", "VRAM")),
        ] {
            if !compact && (domain == "mem" || clocks["kind"] != "rdna") {
                continue;
            }
            let key = format!("{domain}_vf_curve");
            let Some(points) = (if compact {
                &data[format!("{clock}_levels")]
            } else {
                &data["vddc_curve"]
            })
            .as_array() else {
                continue;
            };
            for (attr, caption, unit, lo_key, point_key) in [
                (
                    "clockspeed",
                    tr("频率", "Frequency"),
                    "MHz",
                    clock,
                    "curve_sclk_points",
                ),
                (
                    "voltage",
                    tr("电压", "Voltage"),
                    "mV",
                    "vddc",
                    "curve_voltage_points",
                ),
            ] {
                let mut section = None;
                for (i, p) in points.iter().enumerate().rev() {
                    let bounds = if compact {
                        &limits[lo_key]
                    } else {
                        &limits[point_key][i]
                    };
                    let old = self.initial[&key][i.to_string()][attr].as_i64();
                    let (Some(lo), Some(hi), Some(v)) = (
                        bounds["min"].as_i64(),
                        bounds["max"].as_i64(),
                        old.or(p[attr].as_i64()),
                    ) else {
                        continue;
                    };
                    if lo >= hi || !(lo..=hi).contains(&v) {
                        continue;
                    }
                    let g = section.get_or_insert_with(|| {
                        group(
                            &self.root,
                            &format!("{title}{} · {caption}", tr("曲线", " curve")),
                        )
                    });
                    let enabled = gtk::CheckButton::builder().active(old.is_some()).build();
                    let value = spin(lo as f64, hi as f64, v as f64, 0);
                    let row = slider(&value, 1., 10.);
                    row.append(&make_label(unit, &[]));
                    let title = if compact {
                        format!("P{i}")
                    } else {
                        format!("{}{}{}", tr("第 ", "Point "), i + 1, tr(" 点", ""))
                    };
                    let r = field(
                        g,
                        &title,
                        &format!("{lo} {} {hi}", tr("至", "to")),
                        Some(&enabled),
                        &row,
                    );
                    if compact && i > 0 && i + 1 < points.len() {
                        if expand.parent().is_none() {
                            g.set_header_suffix(Some(&expand))
                        }
                        expand
                            .bind_property("active", &r, "visible")
                            .sync_create()
                            .build();
                    }
                    let check = enabled.clone();
                    value.connect_value_changed(move |s| {
                        check.set_active(old.is_some() || s.value_as_int() as i64 != v)
                    });
                    self.inputs.push(Input {
                        keys: vec![key.clone(), i.to_string(), attr.into()],
                        initial: (old.is_some(), v as f64),
                        enabled,
                        value,
                    });
                }
            }
        }
        self.inputs.len() > count
    }
    pub fn config(&self) -> Result<Value, String> {
        let mut cfg = self.initial.clone();
        for p in &self.pairs {
            let (active, lo, hi) = (
                p.enabled.is_active(),
                p.lo.value_as_int(),
                p.hi.value_as_int(),
            );
            if (active, lo, hi) == p.initial {
                continue;
            }
            if active && lo > hi {
                return Err(tr(
                    "最低频率不能高于最高频率。",
                    "The minimum clock speed cannot exceed the maximum.",
                )
                .into());
            }
            for (prefix, v) in [("min", lo), ("max", hi)] {
                write_at(
                    &mut cfg,
                    &[format!("{prefix}_{}_clock", p.key)],
                    active.then(|| json!(v)),
                );
            }
        }
        if let Some((dd, keys, initial)) = &self.mizer
            && *initial != dd.selected()
        {
            write_at(
                &mut cfg,
                &["power_mizer_mode".into()],
                dd.selected()
                    .checked_sub(1)
                    .and_then(|i| keys.get(i as usize))
                    .map(|k| json!(k)),
            );
        }
        for f in &self.inputs {
            if f.initial == (f.enabled.is_active(), f.value.value()) {
                continue;
            }
            let v = if f.value.digits() > 0 {
                json!(f.value.value())
            } else {
                json!(f.value.value_as_int())
            };
            write_at(&mut cfg, &f.keys, f.enabled.is_active().then_some(v));
        }
        if let Some(c) = &self.curve
            && c.supported()
        {
            if c.toggle.is_active() {
                if self.initial["nvidia_gpu_vf_curve"]
                    .as_object()
                    .is_none_or(Map::is_empty)
                    || c.changed()
                {
                    cfg.as_object_mut().unwrap().remove("gpu_clock_offsets");
                    cfg["nvidia_gpu_vf_curve"] = c.config(&self.initial["nvidia_gpu_vf_curve"]);
                } else if self.initial.get("gpu_clock_offsets").is_none() {
                    cfg.as_object_mut().unwrap().remove("gpu_clock_offsets");
                }
            } else {
                cfg.as_object_mut().unwrap().remove("nvidia_gpu_vf_curve");
            }
        }
        Ok(cfg)
    }
}
fn mode(s: &str) -> &str {
    match s {
        "Auto" => tr("自动", "Automatic"),
        "Adaptive" => tr("自适应", "Adaptive"),
        "PreferMaximumPerformance" => tr("优先最高性能", "Prefer maximum performance"),
        "PreferConsistentPerformance" => tr("优先稳定性能", "Prefer consistent performance"),
        _ => s,
    }
}
pub(super) fn field_name(key: &str) -> &str {
    match key {
        "gpu_clock_offsets" => tr("核心频率偏移", "Core clock offset"),
        "mem_clock_offsets" => tr("显存频率偏移", "VRAM clock offset"),
        "nvidia_gpu_vf_curve" => tr("电压频率曲线", "Voltage–frequency curve"),
        "gpu_vf_curve" => tr("核心电压频率曲线", "Core voltage–frequency curve"),
        "mem_vf_curve" => tr("显存电压频率曲线", "VRAM voltage–frequency curve"),
        "power_cap" => tr("功率上限", "Power limit"),
        "power_mizer_mode" => "PowerMizer",
        "voltage_boost" => tr("电压增强", "Voltage boost"),
        "fan_control_enabled" => tr("风扇控制", "Fan control"),
        "fan_control_settings" => tr("风扇参数", "Fan settings"),
        "pmfw_options" => tr("风扇固件参数", "Fan firmware settings"),
        "min_memory_clock" => tr("最低显存频率", "Minimum VRAM clock"),
        "max_memory_clock" => tr("最高显存频率", "Maximum VRAM clock"),
        "min_core_clock" => tr("最低核心频率", "Minimum core clock"),
        "max_core_clock" => tr("最高核心频率", "Maximum core clock"),
        "nvidia_thermal_options" => tr("目标温度", "Target temperature"),
        _ => key,
    }
}
