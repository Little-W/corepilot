// SPDX-License-Identifier: GPL-3.0-only
//! Capacity and activity readings for the graphics and system tabs.

use super::*;

struct Meter {
    label: gtk::Label,
    bar: gtk::ProgressBar,
    percent: gtk::Label,
    detail: gtk::Label,
}

impl Meter {
    fn new(grid: &gtk::Grid, index: i32) -> Self {
        let label = make_label("", &["caption"]);
        label.set_xalign(0.);
        let bar = gtk::ProgressBar::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        bar.add_css_class(
            ["meter-blue", "meter-orange", "meter-purple", "meter-teal"][index as usize],
        );
        let percent = make_label("", &["caption", "numeric"]);
        percent.set_width_chars(6);
        percent.set_xalign(0.);
        let detail = make_label("", &["caption", "numeric"]);
        detail.set_xalign(1.);
        detail.set_width_chars(22);
        for (col, item) in [
            label.upcast_ref::<gtk::Widget>(),
            bar.upcast_ref(),
            percent.upcast_ref(),
            detail.upcast_ref(),
        ]
        .into_iter()
        .enumerate()
        {
            grid.attach(item, col as i32, index, 1, 1);
        }
        Self {
            label,
            bar,
            percent,
            detail,
        }
    }

    fn set(&self, title: &str, value: Option<f64>, detail: &str) {
        if self.label.text() != title {
            self.label.set_label(title);
            self.bar
                .update_property(&[gtk::accessible::Property::Label(title)]);
        }
        let sensitive = value.is_some();
        if self.bar.is_sensitive() != sensitive {
            self.bar.set_sensitive(sensitive);
        }
        let frac = (value.unwrap_or_default() / 100.).clamp(0., 1.);
        if (self.bar.fraction() - frac).abs() > f64::EPSILON {
            self.bar.set_fraction(frac);
        }
        let pct_txt = value.map_or_else(|| "—".into(), |v| format!("{v:.1}%"));
        if self.percent.text() != pct_txt {
            self.percent.set_label(&pct_txt);
        }
        if self.detail.text() != detail {
            self.detail.set_label(detail);
        }
    }
}

pub(super) struct Meters {
    pub root: adw::PreferencesGroup,
    context: gtk::Label,
    rows: [Meter; 4],
    note: gtk::Label,
}

fn capacity(used: Option<f64>, total: Option<f64>) -> String {
    let Some((used, total)) = used.zip(total).filter(|(u, t)| *t > 0. && *u <= *t) else {
        return "—".into();
    };
    let (div, unit) = if total >= 1024_f64.powi(4) {
        (1024_f64.powi(4), "TiB")
    } else if total >= 1024_f64.powi(3) {
        (1024_f64.powi(3), "GiB")
    } else {
        (1024_f64.powi(2), "MiB")
    };
    format!("{:.2} / {:.2} {unit}", used / div, total / div)
}

fn clock(mhz: Option<f64>) -> String {
    mhz.map_or_else(|| "—".to_string(), |v| format!("{v:.0} MHz"))
}

impl Meters {
    pub(super) fn new() -> Self {
        let context = make_label("", &["caption", "dim-label", "numeric"]);
        context.set_ellipsize(pango::EllipsizeMode::End);
        let root = adw::PreferencesGroup::builder()
            .header_suffix(&context)
            .build();
        let grid = gtk::Grid::builder()
            .column_spacing(10)
            .row_spacing(10)
            .css_classes(["card", "inset"])
            .build();
        let rows = std::array::from_fn(|i| Meter::new(&grid, i as i32));
        let note = make_label("", &["caption", "dim-label", "numeric"]);
        note.set_margin_top(12);
        note.set_xalign(0.);
        note.set_wrap(true);
        root.add(&grid);
        root.add(&note);
        Self {
            root,
            context,
            rows,
            note,
        }
    }

    pub(super) fn update(&self, group: usize, data: &History) {
        let values = data.records.back().map(|r| r.values).unwrap_or_default();
        if group == GRAPHICS {
            self.graphics(data, &values);
        } else {
            self.system(data, &values);
        }
        self.note.set_visible(!self.note.text().is_empty());
    }

    fn system(&self, data: &History, values: &[Option<f64>; N_METRICS]) {
        let usage = &data.sources.usage;
        let get = |name: &str| reading(usage.get(name), f64::MAX);
        self.root.set_title(tr("系统资源", "System resources"));
        self.context
            .set_label(&usage["uptime"].as_u64().map_or_else(String::new, |secs| {
                format!(
                    "{}  {} h {:02} min",
                    tr("运行时间", "Uptime"),
                    secs / 3600,
                    secs / 60 % 60
                )
            }));
        self.rows[0].set(
            tr("物理内存", "Memory"),
            values[12],
            &capacity(get("used"), get("total")),
        );
        let swap = if get("swap") == Some(0.) {
            tr("未启用", "Disabled").to_owned()
        } else {
            capacity(get("swap_used"), get("swap"))
        };
        self.rows[1].set(tr("交换空间", "Swap"), values[13], &swap);
        self.rows[2].set(
            tr("根文件系统 /", "Root filesystem /"),
            values[14],
            &capacity(get("root_used"), get("root_total")),
        );
        let power = match data.latest.get("ac").and_then(Value::as_bool) {
            Some(true) => tr("已接通电源", "Plugged in"),
            Some(false) => tr("使用电池", "On battery"),
            None => "—",
        };
        let battery = &data.sources.battery;
        let energy = reading(battery.get("wh"), f64::MAX)
            .zip(reading(battery.get("full_wh"), f64::MAX))
            .filter(|(_, max)| *max > 0.)
            .map_or_else(
                || power.to_string(),
                |(v, max)| format!("{v:.1} / {max:.1} Wh"),
            );
        self.rows[3].set(tr("电池电量", "Battery"), values[15], &energy);
        let mut note = Vec::new();
        for (key, label) in [
            ("available", tr("可用内存", "Available memory")),
            ("cache", tr("缓存", "Cache")),
            ("root_available", tr("根文件系统可用", "Available on /")),
        ] {
            if let Some(v) = get(key) {
                note.push(format!("{label}  {:.2} GiB", v / 1024_f64.powi(3)));
            }
        }
        if energy != power && power != "—" {
            note.push(power.to_owned());
        }
        self.note.set_label(&note.join("   ·   "));
    }

    fn graphics(&self, data: &History, values: &[Option<f64>; N_METRICS]) {
        self.root.set_title(tr("显卡资源", "Graphics resources"));
        let selected = data.sources.gpu();
        let gpu = if asleep(selected) {
            &Value::Null
        } else {
            selected
        };
        let get = |name: &str| reading(gpu.get(name), f64::MAX);
        self.context
            .set_label(&values[6].map_or_else(String::new, |v| {
                format!("{}  {v:.0} °C", tr("核心温度", "GPU temperature"))
            }));
        let active = data.records.back().is_some_and(|r| r.active_time);
        let title = if active {
            tr("GPU 活跃时间", "GPU active time")
        } else {
            tr("核心负载", "GPU load")
        };
        if selected["shared_memory"] == true {
            let max = get("max_mhz").filter(|v| *v > 0.);
            let actual = values[11];
            let request = get("requested_mhz");
            let used = values[10];
            let ram = reading(data.sources.usage.get("total"), f64::MAX).map(|b| b / 1048576.);
            let of_ram = used
                .zip(ram)
                .filter(|(mib, total)| mib <= total)
                .and_then(|(mib, total)| percent(Some(mib), Some(total)));
            self.rows[0].set(title, values[8], "");
            self.rows[1].set(
                tr("实际频率", "Actual clock"),
                percent(actual, max),
                &clock(actual),
            );
            self.rows[2].set(
                tr("共享显存占系统内存", "Share of system RAM"),
                of_ram,
                &used.map_or_else(|| "—".to_owned(), |v| format!("{v:.1} MiB")),
            );
            self.rows[3].set(
                tr("请求频率", "Requested clock"),
                percent(request, max),
                &clock(request),
            );
            self.context.set_label(&max.map_or_else(String::new, |mhz| {
                format!("{}  {mhz:.0} MHz", tr("频率上限", "Clock limit"))
            }));
            self.note.set_label(if asleep(selected) {
                tr("显卡已休眠，唤醒后恢复采样。", "Sampling resumes when the GPU wakes up.")
            } else {
                tr(
                    "共享显存按可见 DRM 客户端的驻留内存估算。不同客户端共用的缓冲区可能重复计入。",
                    "Estimated from resident memory of visible DRM clients. Buffers shared across clients may be counted more than once.",
                )
            });
            return;
        }
        self.rows[0].set(title, values[8], &clock(values[11]));
        let limit = get("power_limit_enforced").filter(|w| *w > 0.);
        let watts = match (values[9], limit) {
            (Some(w), Some(max)) => format!("{w:.1} / {max:.1} W"),
            (Some(w), _) => format!("{w:.1} W"),
            _ => "—".to_owned(),
        };
        self.rows[1].set(
            tr("功耗占比", "Power / limit"),
            percent(values[9], limit),
            &watts,
        );
        let bytes = |key| get(key).map(|mib| mib * 1048576.);
        self.rows[2].set(
            tr("显存用量", "VRAM"),
            values[10],
            &capacity(bytes("memory_used"), bytes("memory_total")),
        );
        self.rows[3].set(
            tr("显存控制器负载", "Memory activity"),
            reading(gpu.get("memory_load"), 100.),
            &clock(get("memory_mhz")),
        );
        let note = if selected.is_null() {
            tr("未检测到显卡。", "No graphics device detected.")
        } else if asleep(selected) {
            tr(
                "显卡处于省电状态，唤醒后恢复采样。",
                "Sampling resumes when the GPU wakes up.",
            )
        } else if active {
            tr(
                "GPU 活跃时间为显卡处于 RC6 休眠状态以外的时间占比。",
                "GPU active time is the fraction of time spent outside RC6 sleep.",
            )
        } else if values[9].is_some() && limit.is_none() {
            tr(
                "驱动未提供当前功耗上限。",
                "The driver did not report the current power limit.",
            )
        } else {
            ""
        };
        self.note.set_label(note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "requires a GTK display"]
    fn meters_use_the_reported_limit_and_clear_missing_samples() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let meters = Meters::new();
            let mut data = History::default();
            let devices = json!({"gpus":[{"pci":"a","load":27,"watts":25,
                "power_limit_enforced":100,"memory_used":512,"memory_total":4096,"memory_load":55}]});
            data.sources
                .update(devices.as_object().unwrap(), &Object::new());
            data.sources.usage = json!({"used":2147483648_u64,"total":4294967296_u64,"swap":0});
            data.push(json!({"monotonic":1}).as_object().unwrap());
            meters.update(GRAPHICS, &data);
            assert_eq!(
                meters.rows.each_ref().map(|r| r.bar.fraction()),
                [0.27, 0.25, 0.125, 0.55]
            );
            assert_eq!(meters.rows[2].detail.text(), "0.50 / 4.00 GiB");
            data.sources.gpus[0]["state"] = json!("suspended");
            data.push(json!({"monotonic":2}).as_object().unwrap());
            meters.update(GRAPHICS, &data);
            assert!(meters.rows.iter().all(|r| !r.bar.is_sensitive()
                && r.percent.text() == "—"
                && r.detail.text() == "—"));
            meters.update(SYSTEM, &data);
            assert_eq!(meters.rows[0].bar.fraction(), 0.50);
            assert_eq!(meters.rows[0].detail.text(), "2.00 / 4.00 GiB");
            assert_eq!(meters.rows[1].detail.text(), tr("未启用", "Disabled"));
            assert!(meters.rows[1..].iter().all(|r| !r.bar.is_sensitive()));
            data.sources.gpus[0] = json!({"pci":"a","vendor":"Intel","shared_memory":true,
                "memory_used":512, "max_mhz":1450,"mhz":0,"requested_mhz":725});
            data.push(json!({"monotonic":3}).as_object().unwrap());
            meters.update(GRAPHICS, &data);
            assert_eq!(meters.rows[1].detail.text(), "0 MHz");
            assert_eq!(meters.rows[2].detail.text(), "512.0 MiB");
            assert_eq!(meters.rows[2].bar.fraction(), 0.125);
            assert_eq!(meters.rows[3].detail.text(), "725 MHz");
            assert_eq!(meters.rows[3].bar.fraction(), 0.5);
        });
    }
}
