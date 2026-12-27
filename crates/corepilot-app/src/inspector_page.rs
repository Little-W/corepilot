// SPDX-License-Identifier: GPL-3.0-only

use crate::style::{fmt_opt, hbox, make_label, reading, scrolled_page, vbox};
use corepilot_client::i18n::tr;
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

type History = BTreeMap<String, String>;

#[derive(Clone)]
pub struct InspectorPage {
    pub root: gtk::ScrolledWindow,
    view: Rc<View>,
}

struct View {
    stack: gtk::Stack,
    summary: gtk::Label,
    threads: Grid,
    cores: Grid,
    packages: Grid,
    power: gtk::Label,
    thermal: gtk::Label,
    limits: Vec<(&'static str, LimitGroup)>,
    nvidia_box: gtk::Box,
    nvidia: RefCell<BTreeMap<String, LimitGroup>>,
    data: RefCell<Samples>,
}

#[derive(Default)]
struct Samples {
    latest: Value,
    gpus: Vec<Value>,
    peaks: BTreeMap<u64, f64>,
    cpu_history: BTreeMap<String, History>,
    gpu_history: BTreeMap<String, History>,
}

impl Samples {
    fn record(&mut self) {
        let time = self.latest["time"].as_str().unwrap_or("—");
        for thread in array(&self.latest["threads"]) {
            if let (Some(id), Some(temp)) = (thread["id"].as_u64(), thread["temp"].as_f64()) {
                let peak = self.peaks.entry(id).or_insert(temp);
                *peak = peak.max(temp);
            }
        }
        if let Some(domains) = self.latest["limit_reasons"].as_object() {
            for (domain, reason) in domains {
                record_reasons(
                    self.cpu_history.entry(domain.clone()).or_default(),
                    array(&reason["active"]).iter().filter_map(Value::as_str),
                    time,
                );
            }
        }
        for gpu in &self.gpus {
            let reasons = gpu_reasons(gpu);
            record_reasons(
                self.gpu_history.entry(gpu_key(gpu).into()).or_default(),
                reasons.iter().map(String::as_str),
                time,
            );
        }
    }
}

fn record_reasons<'a>(history: &mut History, reasons: impl Iterator<Item = &'a str>, time: &str) {
    for reason in reasons {
        history.insert(reason.into(), time.into());
    }
}

impl InspectorPage {
    pub fn new() -> Self {
        let (root, body) = scrolled_page();
        body.set_spacing(16);
        let stack = gtk::Stack::builder()
            .vhomogeneous(false)
            .transition_type(gtk::StackTransitionType::SlideLeftRight)
            .transition_duration(200)
            .interpolate_size(true)
            .build();
        let bar = hbox(8);
        let switcher = gtk::StackSwitcher::builder()
            .stack(&stack)
            .hexpand(true)
            .halign(gtk::Align::Start)
            .build();
        let reset = gtk::Button::with_label(tr("清除本次记录", "Clear history"));
        bar.append(&switcher);
        bar.append(&reset);
        body.append(&bar);
        body.append(&stack);

        let thread_page = vbox(16);
        stack.add_titled(&thread_page, Some("threads"), tr("逻辑处理器", "Threads"));
        let summary = label("", &["caption", "accent", "numeric"]);
        thread_page.append(&summary);
        let threads = Grid::new([
            tr("线程", "Thread"),
            tr("核心", "Core"),
            tr("频率\nMHz", "Clock\nMHz"),
            tr("倍率", "Ratio"),
            tr("负载\n%", "Load\n%"),
            "C0\n%",
            "VID\nV",
            tr("调制\n%", "Mod.\n%"),
            tr("温度\n°C", "Temp.\n°C"),
            "DTS\n°C",
            tr("最高\n°C", "Peak\n°C"),
        ]);
        thread_page.append(&threads.root);
        thread_page.append(&label(tr(
            "频率为处理器工作时的平均值，倍率为当前值。DTS 表示距离 TjMax 还有多少度。",
            "Clock speed is averaged over active time. The ratio is the current value. DTS shows how many degrees remain before TjMax.",
        ), &["caption", "dim-label"]));

        let states = vbox(16);
        stack.add_titled(&states, Some("states"), tr("C 状态", "C-states"));
        let cores = residency_group(
            &states,
            tr("物理核心驻留时间占比", "Core residency"),
            tr("核心", "Core"),
            CORE_STATES,
        );
        let packages = residency_group(
            &states,
            tr("封装驻留时间占比", "Package residency"),
            tr("封装", "Package"),
            PACKAGE_STATES,
        );
        let group = adw::PreferencesGroup::builder()
            .title(tr(
                "封装功耗与温度限制",
                "Package power and thermal throttling",
            ))
            .build();
        let power = label("", &["accent", "numeric"]);
        let thermal = label("", &["caption", "dim-label"]);
        group.add(&power);
        group.add(&thermal);
        group.add(&label(tr(
            "C0 表示处理器正在工作。空闲状态的编号越大，通常越省电，唤醒也越慢。",
            "C0 means the CPU is active. Higher idle states usually save more power and take longer to wake from.",
        ), &["caption", "dim-label"]));
        states.append(&group);

        let limit_page = vbox(16);
        stack.add_titled(&limit_page, Some("limits"), tr("限制原因", "Limits"));
        let limits = [
            ("CORE", tr("处理器核心", "CPU cores")),
            ("GPU", tr("集成显卡", "Integrated GPU")),
            ("RING", tr("环形总线", "Ring bus")),
        ]
        .into_iter()
        .map(|(domain, name)| {
            let group = LimitGroup::new(&format!("{name} · {domain}"), true);
            limit_page.append(&group.root);
            (domain, group)
        })
        .collect();
        let nvidia_box = vbox(16);
        nvidia_box.set_visible(false);
        limit_page.append(&nvidia_box);
        limit_page.append(&label(tr(
            "本次记录显示各项限制最近出现的时间。硬件记录由处理器保存。",
            "This session shows when each limit last occurred. The CPU stores the hardware log.",
        ), &["caption", "dim-label"]));

        let view = Rc::new(View {
            stack,
            summary,
            threads,
            cores,
            packages,
            power,
            thermal,
            limits,
            nvidia_box,
            nvidia: RefCell::default(),
            data: RefCell::default(),
        });
        let weak = Rc::downgrade(&view);
        view.stack.connect_visible_child_notify(move |_| {
            if let Some(view) = weak.upgrade()
                && view.stack.is_mapped()
            {
                view.render();
            }
        });
        let weak = Rc::downgrade(&view);
        root.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                view.render();
            }
        });
        let weak = Rc::downgrade(&view);
        reset.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.reset();
            }
        });
        view.render();
        Self { root, view }
    }

    pub fn select(&self, idx: usize) {
        if let Some(name) = ["states", "threads", "limits"].get(idx) {
            self.view.stack.set_visible_child_name(name);
            self.root.vadjustment().set_value(0.0);
        }
    }

    pub fn reset(&self) {
        self.view.reset();
    }

    pub fn feed(&self, sample: &Map<String, Value>, devices: &Map<String, Value>) {
        {
            let mut data = self.view.data.borrow_mut();
            data.latest = Value::Object(sample.clone());
            data.gpus = devices
                .get("gpus")
                .into_iter()
                .flat_map(array)
                .filter(|gpu| {
                    gpu["vendor"]
                        .as_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case("NVIDIA"))
                })
                .cloned()
                .collect();
            data.record();
        }
        if self.root.is_mapped() {
            self.view.render();
        }
    }
}

const CORE_STATES: &[&str] = &["C1", "C3", "C6", "C7"];
const PACKAGE_STATES: &[&str] = &["C2", "C3", "C6", "C7", "C8", "C9", "C10"];

impl View {
    fn reset(&self) {
        {
            let mut data = self.data.borrow_mut();
            data.peaks.clear();
            data.cpu_history.clear();
            data.gpu_history.clear();
            data.record();
        }
        if self.stack.is_mapped() {
            self.render();
        }
    }

    fn render(&self) {
        let data = self.data.borrow();
        match self.stack.visible_child_name().as_deref() {
            Some("threads") => self.render_threads(&data),
            Some("states") => self.render_states(&data.latest),
            Some("limits") => self.render_limits(&data),
            _ => {}
        }
    }

    fn render_threads(&self, data: &Samples) {
        let sample = &data.latest;
        set(
            &self.summary,
            &stats(
                sample,
                &[
                    ("bclk", "BCLK", 2, " MHz"),
                    ("multiplier", tr("平均倍率", "Average ratio"), 2, " ×"),
                    ("vid", tr("最高 VID", "Peak VID"), 3, " V"),
                    ("tjmax", "TjMax", 0, " °C"),
                ],
            ),
        );
        let columns = [
            ("mhz", 0),
            ("multiplier", 0),
            ("load", 1),
            ("c0", 1),
            ("vid", 3),
            ("mod", 1),
            ("temp", 0),
            ("dts", 0),
        ];
        self.threads
            .populate(array(&sample["threads"]).iter().map(|thread| {
                let id = &thread["id"];
                let peak = id.as_u64().and_then(|id| data.peaks.get(&id)).copied();
                let mut row = vec![id_text(id), id_text(&thread["core"])];
                row.extend(
                    columns
                        .iter()
                        .map(|&(key, digits)| fmt_opt(thread[key].as_f64(), digits)),
                );
                row.push(fmt_opt(peak, 0));
                row
            }));
    }

    fn render_states(&self, sample: &Value) {
        for (grid, kind, states) in [
            (&self.cores, "cores", CORE_STATES),
            (&self.packages, "packages", PACKAGE_STATES),
        ] {
            grid.populate(array(&sample[kind]).iter().map(|item| {
                let mut row = vec![id_text(&item["id"])];
                row.extend(
                    states
                        .iter()
                        .map(|&state| fmt_opt(item["cstates"][state].as_f64(), 2)),
                );
                row
            }));
        }
        set(
            &self.power,
            &stats(
                &sample["power"],
                &[
                    ("package", tr("封装", "Package"), 2, " W"),
                    ("core", tr("核心", "Core"), 2, " W"),
                    ("uncore", tr("非核心", "Uncore"), 2, " W"),
                    ("dram", tr("内存", "DRAM"), 2, " W"),
                    ("psys", tr("平台", "Platform"), 2, " W"),
                ],
            ),
        );
        let packages = array(&sample["packages"]);
        let fallback = Value::Null;
        let packages = if packages.is_empty() {
            std::slice::from_ref(&fallback)
        } else {
            packages
        };
        let lines = packages
            .iter()
            .map(|package| {
                let mut title = tr("封装", "Package").to_string();
                if packages.len() > 1 {
                    title = format!("{title} {}", id_text(&package["id"]));
                }
                let readings = stats(
                    &package["throttle"],
                    &[
                        ("count", tr("次数", "Count"), 0, ""),
                        ("total_time_ms", tr("累计", "Total"), 0, " ms"),
                        ("max_time_ms", tr("最长", "Longest"), 0, " ms"),
                    ],
                );
                if corepilot_client::i18n::is_english() {
                    format!("{title} thermal throttling    {readings}")
                } else {
                    format!("{title}温度限制    {readings}")
                }
            })
            .collect::<Vec<_>>();
        set(&self.thermal, &lines.join("\n"));
    }

    fn render_limits(&self, data: &Samples) {
        for (domain, group) in &self.limits {
            let reason = &data.latest["limit_reasons"][*domain];
            let raw = reason["raw"].as_u64();
            let empty = if raw.is_some() {
                tr("无", "None")
            } else {
                "—"
            };
            let active = translated_cpu_reasons(&reason["active"], empty);
            let logged = translated_cpu_reasons(&reason["logged"], empty);
            group.update(
                raw.map(|raw| format!("0x{raw:08X}")),
                &active,
                !array(&reason["active"]).is_empty(),
                data.cpu_history.get(*domain),
                cpu_reason,
            );
            if let Some(hardware) = &group.hardware {
                set(hardware, &logged);
            }
        }
        let mut groups = self.nvidia.borrow_mut();
        groups.retain(|key, group| {
            let present = data.gpus.iter().any(|gpu| gpu_key(gpu) == key);
            if !present {
                self.nvidia_box.remove(&group.root);
            }
            present
        });
        for gpu in &data.gpus {
            let key = gpu_key(gpu);
            let name = gpu["name"].as_str().unwrap_or("NVIDIA GPU");
            let group = groups.entry(key.to_owned()).or_insert_with(|| {
                let group = LimitGroup::new(name, false);
                self.nvidia_box.append(&group.root);
                group
            });
            if group.root.title() != name {
                group.root.set_title(name);
            }
            let raw = gpu_raw(gpu);
            let reasons = gpu_reasons(gpu);
            let current = if reasons.is_empty() {
                if raw.is_some() || gpu["state"] == "active" && gpu["clock_reasons"].is_array() {
                    tr("无", "None").into()
                } else {
                    tr("暂无数据", "No data").into()
                }
            } else {
                reasons
                    .iter()
                    .map(|reason| gpu_reason(reason))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            group.update(
                raw.map(|raw| format!("0x{raw:X}")),
                &current,
                reasons
                    .iter()
                    .any(|reason| !matches!(reason.as_str(), "idle" | "Idle")),
                data.gpu_history.get(key),
                gpu_reason,
            );
        }
        self.nvidia_box.set_visible(!groups.is_empty());
    }
}

struct LimitGroup {
    root: adw::PreferencesGroup,
    raw: gtk::Label,
    current: gtk::Label,
    history: gtk::Label,
    hardware: Option<gtk::Label>,
}

impl LimitGroup {
    fn new(title: &str, cpu: bool) -> Self {
        let raw = make_label("", &["caption", "monospace", "dim-label"]);
        let root = adw::PreferencesGroup::builder()
            .title(title)
            .header_suffix(&raw)
            .build();
        let add = |title| {
            let row = adw::ActionRow::builder()
                .title(title)
                .use_markup(false)
                .build();
            let value = label("", &["caption"]);
            value.set_justify(gtk::Justification::Right);
            value.set_xalign(1.0);
            value.set_hexpand(true);
            value.set_selectable(true);
            reading(&value);
            row.add_suffix(&value);
            root.add(&row);
            value
        };
        let current = add(tr("当前", "Current"));
        let history = add(tr("本次记录", "This session"));
        let hardware = cpu.then(|| add(tr("硬件记录", "Hardware log")));
        Self {
            root,
            raw,
            current,
            history,
            hardware,
        }
    }

    fn update(
        &self,
        raw: Option<String>,
        current: &str,
        warning: bool,
        history: Option<&History>,
        translate: fn(&str) -> &str,
    ) {
        set(
            &self.raw,
            raw.as_deref().unwrap_or(tr("无法读取", "Unavailable")),
        );
        set(&self.current, current);
        let style_class = if warning { "warning" } else { "dim-label" };
        let other_class = if warning { "dim-label" } else { "warning" };
        if !self.current.has_css_class(style_class) {
            self.current.remove_css_class(other_class);
            self.current.add_css_class(style_class);
        }
        let history = history
            .into_iter()
            .flatten()
            .map(|(reason, time)| format!("{}    {time}", translate(reason)))
            .collect::<Vec<_>>()
            .join("\n");
        set(
            &self.history,
            if history.is_empty() {
                tr("无", "None")
            } else {
                &history
            },
        );
    }
}

struct Grid {
    root: gtk::Box,
    listing: gtk::ListBox,
    columns: Vec<String>,
    rows: RefCell<Vec<(gtk::ListBoxRow, Vec<gtk::Label>)>>,
}

impl Grid {
    fn new<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
        let root = vbox(0);
        root.add_css_class("card");
        root.set_overflow(gtk::Overflow::Hidden);
        let listing = gtk::ListBox::builder()
            .show_separators(true)
            .css_classes(["background"])
            .build();
        let placeholder = make_label(tr("暂无采样数据", "No samples yet"), &["dim-label"]);
        placeholder.set_margin_top(16);
        placeholder.set_margin_bottom(16);
        listing.set_placeholder(Some(&placeholder));
        let columns = names
            .into_iter()
            .map(|name| name.as_ref().to_owned())
            .collect::<Vec<_>>();
        let (header, cells) = Self::line(&columns);
        for (cell, title) in cells.iter().zip(&columns) {
            cell.add_css_class("heading");
            cell.set_text(title);
        }
        root.append(&header);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&listing);
        Self {
            root,
            listing,
            columns,
            rows: RefCell::default(),
        }
    }

    fn line(names: &[String]) -> (gtk::Box, Vec<gtk::Label>) {
        let line = gtk::Box::builder()
            .homogeneous(true)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        let cells = names
            .iter()
            .map(|name| {
                let cell = gtk::Label::builder()
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .hexpand(true)
                    .css_classes(["caption", "numeric"])
                    .build();
                cell.update_property(&[gtk::accessible::Property::Label(&name.replace('\n', " "))]);
                line.append(&cell);
                cell
            })
            .collect();
        (line, cells)
    }

    fn populate(&self, values: impl ExactSizeIterator<Item = Vec<String>>) {
        let mut rows = self.rows.borrow_mut();
        while rows.len() > values.len() {
            if let Some((row, _)) = rows.pop() {
                self.listing.remove(&row);
            }
        }
        for (index, values) in values.enumerate() {
            if index == rows.len() {
                let (line, cells) = Self::line(&self.columns);
                let row = gtk::ListBoxRow::builder()
                    .child(&line)
                    .activatable(false)
                    .build();
                self.listing.append(&row);
                rows.push((row, cells));
            }
            for (cell, value) in rows[index].1.iter().zip(values) {
                if cell.text() != value {
                    cell.set_text(&value);
                    cell.set_tooltip_text(Some(&value));
                }
            }
        }
    }
}

fn residency_group(parent: &gtk::Box, title: &str, first: &str, states: &[&str]) -> Grid {
    let group = adw::PreferencesGroup::builder().title(title).build();
    let grid =
        Grid::new(std::iter::once(first.to_owned()).chain(states.iter().map(|s| format!("{s} %"))));
    group.add(&grid.root);
    parent.append(&group);
    grid
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = make_label(text, classes);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label
}

fn set(label: &gtk::Label, text: &str) {
    if label.text() != text {
        label.set_text(text);
    }
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn id_text(value: &Value) -> String {
    match value {
        Value::Null => "—".into(),
        Value::String(value) => value.clone(),
        value => value.to_string(),
    }
}

fn stats(data: &Value, columns: &[(&str, &str, usize, &str)]) -> String {
    columns
        .iter()
        .map(|&(key, name, digits, unit)| {
            format!("{name}  {}{unit}", fmt_opt(data[key].as_f64(), digits))
        })
        .collect::<Vec<_>>()
        .join("    ")
}

fn translated_cpu_reasons(value: &Value, empty: &str) -> String {
    let reasons = array(value)
        .iter()
        .filter_map(Value::as_str)
        .map(cpu_reason)
        .collect::<Vec<_>>()
        .join(tr("、", ", "));
    if reasons.is_empty() {
        empty.into()
    } else {
        reasons
    }
}

fn cpu_reason(reason: &str) -> &str {
    let english = match reason {
        "外部 PROCHOT 信号" => "External PROCHOT signal",
        "处理器温度限制" => "CPU thermal limit",
        "平均温度限制" => "Average temperature limit",
        "稳压器温度限制" => "Voltage regulator thermal limit",
        "稳压器电流限制" => "Voltage regulator current limit",
        "电气或其他限制" => "Electrical or other limit",
        "封装或平台功耗限制（PL1）" => "Package or platform power limit (PL1)",
        "封装或平台功耗限制（PL2/PL3）" => "Package or platform power limit (PL2/PL3)",
        "处理器驻留状态限制" => "CPU residency limit",
        "多核睿频上限" => "Multi-core turbo limit",
        "睿频切换限制" => "Turbo transition limit",
        "核显温度限制" => "Integrated GPU thermal limit",
        "核显频率低于目标频率" => "Integrated GPU below target frequency",
        "环形总线温度限制" => "Ring bus thermal limit",
        "功耗限制" => "Power limit",
        "电流限制" => "Current limit",
        _ => reason,
    };
    tr(reason, english)
}

const NVIDIA_REASONS: &[(&str, &str, &str)] = &[
    ("idle", "显卡空闲", "GPU idle"),
    (
        "application_clock",
        "应用设置的频率",
        "Application clock setting",
    ),
    ("power", "功率上限", "Power limit"),
    ("hardware", "硬件降频", "Hardware slowdown"),
    ("sync_boost", "同步加速", "Sync boost"),
    ("temperature", "温度限制", "Thermal limit"),
    (
        "hardware_temperature",
        "硬件温度限制",
        "Hardware thermal limit",
    ),
    ("power_brake", "外部供电限制", "External power brake"),
    ("display_clock", "显示频率设置", "Display clock setting"),
    ("board", "显卡板卡限制", "GPU board limit"),
    ("reliability", "可靠性限制", "Reliability limit"),
];

fn gpu_key(gpu: &Value) -> &str {
    gpu["pci"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| gpu["name"].as_str())
        .unwrap_or("GPU")
}

fn gpu_raw(gpu: &Value) -> Option<u64> {
    if gpu["state"] == "active" {
        gpu["clock_reasons"].as_u64()
    } else {
        None
    }
}

fn gpu_reasons(gpu: &Value) -> Vec<String> {
    if gpu["state"] != "active" {
        return Vec::new();
    }
    let Some(mask) = gpu_raw(gpu) else {
        return array(&gpu["clock_reasons"])
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    };
    let mut reasons = NVIDIA_REASONS
        .iter()
        .enumerate()
        .filter(|(bit, _)| mask & (1 << bit) != 0)
        .map(|(_, &(key, _, _))| key.to_owned())
        .collect::<Vec<_>>();
    let unknown = mask & !((1 << NVIDIA_REASONS.len()) - 1);
    if unknown != 0 {
        reasons.push(format!("0x{unknown:X}"));
    }
    reasons
}

fn gpu_reason(reason: &str) -> &str {
    let reason = match reason {
        "Idle" => "idle",
        "Applications Clocks Setting" => "application_clock",
        other => other,
    };
    NVIDIA_REASONS
        .iter()
        .find(|&&(key, _, _)| key == reason)
        .map_or(reason, |&(_, zh, en)| tr(zh, en))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inspector_records_peaks_and_independent_last_seen_reasons() {
        let mut samples = Samples {
            latest: json!({"time":"12:00:01", "threads":[{"id":0,"temp":68}],
                "limit_reasons":{"CORE":{"active":["功耗限制"]}}}),
            gpus: vec![
                json!({"pci":"0000:01:00.0","state":"active","clock_reasons":5}),
                json!({"pci":"0000:02:00.0","state":"active","clock_reasons":32}),
            ],
            ..Default::default()
        };
        samples.record();
        samples.latest = json!({"time":"12:00:02","threads":[{"id":0,"temp":60}],
            "limit_reasons":{"CORE":{"active":[]},"RING":{"active":["电流限制"]}}});
        samples.gpus[0]["clock_reasons"] = json!(4);
        samples.gpus[1]["state"] = json!("suspended");
        samples.record();
        assert_eq!(samples.peaks[&0], 68.0);
        assert_eq!(samples.cpu_history["CORE"]["功耗限制"], "12:00:01");
        assert_eq!(samples.cpu_history["RING"]["电流限制"], "12:00:02");
        assert_eq!(samples.gpu_history["0000:01:00.0"]["power"], "12:00:02");
        assert_eq!(
            samples.gpu_history["0000:02:00.0"]["temperature"],
            "12:00:01"
        );
    }

    #[test]
    fn inspector_retains_unknown_nvidia_bits() {
        let gpu = json!({"state":"active", "clock_reasons":0x804});
        assert_eq!(gpu_reasons(&gpu), ["power", "0x800"]);
        assert!(gpu_reasons(&json!({"state":"suspended", "clock_reasons":4})).is_empty());
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn inspector_gtk_tabs_refresh_rows_and_clear_history() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let page = InspectorPage::new();
            let window = gtk::Window::builder().child(&page.root).build();
            window.present();
            assert_eq!(
                page.view.stack.visible_child_name().as_deref(),
                Some("threads")
            );
            assert_eq!(page.view.stack.transition_duration(), 200);
            let devices = json!({"gpus":[{"name":"Test GPU", "pci":"0000:01:00.0", "vendor":"NVIDIA", "state":"active", "clock_reasons":4}]});
            let first = json!({"time":"13:00:00", "threads":[{"id":3,"core":"0:2","mhz":3000,"temp":70}],
                "limit_reasons":{"CORE":{"raw":1024,"active":["功耗限制"],"logged":[]}}});
            page.feed(first.as_object().unwrap(), devices.as_object().unwrap());
            let clock = page.view.threads.rows.borrow()[0].1[2].clone();
            assert_eq!(clock.text(), "3000");
            let later = json!({"time":"13:00:01", "threads":[{"id":3,"core":"0:2","mhz":2100,"temp":60}],
                "cores":[{"id":"0:2","cstates":{"C7":62.5}}],
                "limit_reasons":{"CORE":{"raw":0,"active":[],"logged":[]}}});
            page.feed(later.as_object().unwrap(), &Map::new());
            assert_eq!(clock.text(), "2100");
            assert_eq!(page.view.threads.rows.borrow()[0].1[10].text(), "70");

            page.select(0);
            assert_eq!(
                page.view.stack.visible_child_name().as_deref(),
                Some("states")
            );
            assert_eq!(page.view.cores.rows.borrow()[0].1[4].text(), "62.50");
            page.select(2);
            assert_eq!(page.view.limits[0].1.raw.text(), "0x00000000");
            assert!(page.view.limits[0].1.history.text().contains("13:00:00"));
            page.reset();
            assert_eq!(page.view.limits[0].1.history.text(), tr("无", "None"));
            page.select(1);
            assert_eq!(page.view.threads.rows.borrow()[0].1[10].text(), "60");
            window.close();
        });
    }
}
