// SPDX-License-Identifier: GPL-3.0-only
//! CPU benchmark controls, live results, and recent runs.

use crate::style::{choice_factory, hbox, scrolled_page, vbox};
use corepilot_client::benchmark::{Benchmark, Snapshot, max_threads};
use corepilot_client::i18n::{is_english, tr};
use gtk4::{self as gtk, glib, prelude::*};
use libadwaita::{self as adw, prelude::*};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const WORKLOADS: [(Option<u64>, &str, f64); 4] = [
    (None, "按时长", 30.0),
    (Some(120), "120 M", 60.0),
    (Some(960), "960 M", 300.0),
    (Some(7680), "7680 M", 1800.0),
];

type Notify = Box<dyn Fn(&str)>;
type HistoryChanged = Rc<dyn Fn(&[Value])>;

#[derive(Clone)]
pub struct BenchPage {
    pub root: gtk::ScrolledWindow,
    pub action_btn: gtk::Button,
    inner: Rc<Bench>,
}

struct Bench {
    action_btn: gtk::Button,
    bench: RefCell<Benchmark>,
    thread_row: adw::ActionRow,
    duration_row: adw::ActionRow,
    threads: gtk::SpinButton,
    workload: adw::ComboRow,
    seconds: gtk::SpinButton,
    variable: adw::SwitchRow,
    progress: gtk::ProgressBar,
    animation: adw::TimedAnimation,
    percent: gtk::Label,
    message: gtk::Label,
    metrics: [gtk::Label; 4],
    rows: [adw::ActionRow; 4],
    active: Cell<Option<RunOptions>>,
    monitor_only: Cell<bool>,
    history: RefCell<Vec<Value>>,
    on_history_changed: RefCell<Option<HistoryChanged>>,
    notify: Notify,
}

#[derive(Clone, Copy)]
struct RunOptions {
    threads: usize,
    workload: usize,
    variable: bool,
}

impl BenchPage {
    pub fn new(on_notify: impl Fn(&str) + 'static) -> Self {
        let (root, body) = scrolled_page();
        let action_btn = gtk::Button::builder()
            .label(tr("开始测试", "Start test"))
            .valign(gtk::Align::Center)
            .build();
        action_btn.add_css_class("suggested-action");
        let options = adw::PreferencesGroup::builder()
            .title(tr("整数计算与校验", "Integer benchmark"))
            .header_suffix(&action_btn)
            .build();
        let max_threads = max_threads() as f64;
        let (thread_row, threads) = number_row(
            &options,
            tr("并行线程", "Threads"),
            1.0,
            max_threads,
            max_threads,
        );
        let workload = adw::ComboRow::builder()
            .title(tr("计算规模", "Workload"))
            .model(&gtk::StringList::new(&[
                tr("按时长", "Timed"),
                "120 M",
                "960 M",
                "7680 M",
            ]))
            .build();
        workload.set_list_factory(Some(&choice_factory(false)));
        options.add(&workload);
        let (duration_row, seconds) = number_row(
            &options,
            tr("时间上限 (秒)", "Time limit (s)"),
            1.0,
            3600.0,
            30.0,
        );
        let duration = seconds.clone();
        workload.connect_selected_notify(move |row| {
            if let Some(&(_, _, value)) = WORKLOADS.get(row.selected() as usize) {
                duration.set_value(value);
            }
        });
        let variable = adw::SwitchRow::builder()
            .title(tr("随机改变负载", "Vary the load"))
            .subtitle(tr(
                "每 200 毫秒改变计算与休息的时间比例",
                "Randomly adjust the ratio of work to rest every 200 ms",
            ))
            .build();
        options.add(&variable);
        let note = label(
            tr(
                "反复计算并核对 1 至 50,000 的整数平方和。1 M 表示一百万个整数。达到时间上限时测试会停止。",
                "Each run checks the sum of squares from 1 to 50,000. 1 M means one million integers. The test stops at the time limit.",
            ),
            &["caption", "dim-label"],
        );
        note.set_margin_top(8);
        note.set_margin_start(4);
        options.add(&note);
        body.append(&options);

        let live = vbox(12);
        let status = hbox(10);
        let message = label(tr("等待开始测试。", "Ready to start."), &[]);
        message.set_hexpand(true);
        let percent = label("0%", &["numeric", "accent", "heading"]);
        status.append(&message);
        status.append(&percent);
        live.append(&status);
        let progress = gtk::ProgressBar::new();
        progress.update_property(&[gtk::accessible::Property::Label(tr(
            "测试进度",
            "Test progress",
        ))]);
        live.append(&progress);
        let progress_weak = progress.downgrade();
        let animation = adw::TimedAnimation::new(
            &progress,
            0.0,
            1.0,
            260,
            adw::CallbackAnimationTarget::new(move |value| {
                if let Some(bar) = progress_weak.upgrade() {
                    bar.set_fraction(value);
                }
            }),
        );

        let cards = hbox(8);
        cards.set_homogeneous(true);
        let metrics = [
            (tr("计算速度", "Speed"), tr("次/秒", "runs/s")),
            (tr("用时", "Elapsed"), tr("秒", "s")),
            (tr("峰值温度", "Peak temperature"), "°C"),
            (tr("校验错误", "Errors"), tr("次", "count")),
        ]
        .map(|(title, unit)| {
            let card = vbox(6);
            card.add_css_class("card");
            let title = gtk::Label::builder()
                .label(title)
                .wrap(true)
                .margin_top(12)
                .css_classes(["caption", "dim-label"])
                .build();
            let value = gtk::Label::builder()
                .label("—")
                .css_classes(["title-2", "numeric"])
                .build();
            let unit = gtk::Label::builder()
                .label(unit)
                .margin_bottom(12)
                .css_classes(["caption", "dim-label"])
                .build();
            card.append(&title);
            card.append(&value);
            card.append(&unit);
            cards.append(&card);
            value
        });
        live.append(&cards);
        live.append(&label(
            tr(
                "处理器温度达到 93 °C 时自动停止测试。请在相同的软件环境中比较成绩。",
                "The test stops at 93 °C. Compare scores using the same software setup.",
            ),
            &["caption", "warning"],
        ));
        body.append(&live);

        let history = adw::PreferencesGroup::builder()
            .title(tr("最近的测试", "Recent tests"))
            .build();
        let rows = std::array::from_fn(|_| {
            let row = adw::ActionRow::builder().use_markup(false).build();
            history.add(&row);
            row
        });
        body.append(&history);

        let inner = Rc::new(Bench {
            action_btn: action_btn.clone(),
            bench: RefCell::new(Benchmark::new()),
            thread_row,
            duration_row,
            threads,
            workload,
            seconds,
            variable,
            progress,
            animation,
            percent,
            message,
            metrics,
            rows,
            active: Cell::new(None),
            monitor_only: Cell::new(false),
            history: RefCell::default(),
            on_history_changed: RefCell::default(),
            notify: Box::new(on_notify),
        });
        inner.render_history();
        let weak = Rc::downgrade(&inner);
        action_btn.connect_clicked(move |_| {
            if let Some(bench) = weak.upgrade() {
                bench.toggle();
            }
        });
        let weak = Rc::downgrade(&inner);
        root.connect_unrealize(move |_| {
            if let Some(bench) = weak.upgrade() {
                bench.stop();
            }
        });
        Self {
            root,
            action_btn,
            inner,
        }
    }

    /// Load persisted records and deliver the updated, newest-first list after each run.
    pub fn bind_history(&self, mut records: Vec<Value>, on_change: impl Fn(&[Value]) + 'static) {
        records.retain(Value::is_object);
        records.truncate(self.inner.rows.len());
        *self.inner.history.borrow_mut() = records;
        *self.inner.on_history_changed.borrow_mut() = Some(Rc::new(on_change));
        self.inner.render_history();
    }

    pub fn set_monitor_only(&self, disabled: bool) {
        self.inner.monitor_only.set(disabled);
        self.action_btn
            .set_sensitive(self.is_running() || !disabled);
    }

    pub fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    pub fn stop(&self) {
        self.inner.stop();
    }

    pub fn poll(&self) {
        self.inner.poll();
    }
}

impl Bench {
    fn is_running(&self) -> bool {
        self.active.get().is_some()
    }

    fn stop(&self) {
        if self.is_running() {
            self.bench.borrow_mut().stop();
            self.poll();
        }
    }

    fn toggle(&self) {
        if self.is_running() {
            self.stop();
            return;
        }
        if self.monitor_only.get() {
            return;
        }
        self.threads.update();
        self.seconds.update();
        let options = RunOptions {
            threads: self.threads.value_as_int() as usize,
            workload: (self.workload.selected() as usize).min(WORKLOADS.len() - 1),
            variable: self.variable.is_active(),
        };
        let result = self.bench.borrow_mut().start(
            options.threads,
            self.seconds.value(),
            WORKLOADS[options.workload].0,
            options.variable,
        );
        match result {
            Ok(()) => {
                self.active.set(Some(options));
                self.set_running(true);
                self.poll();
            }
            Err(error) => {
                let message = translated_message(&error);
                self.message.set_text(&message);
                (self.notify)(&message);
            }
        }
    }

    fn set_running(&self, running: bool) {
        for field in [
            self.thread_row.upcast_ref::<gtk::Widget>(),
            self.duration_row.upcast_ref(),
            self.workload.upcast_ref(),
            self.variable.upcast_ref(),
        ] {
            field.set_sensitive(!running);
        }
        self.action_btn.set_label(if running {
            tr("停止测试", "Stop test")
        } else {
            tr("开始测试", "Start test")
        });
        if running {
            self.action_btn.remove_css_class("suggested-action");
            self.action_btn.add_css_class("destructive-action");
        } else {
            self.action_btn.remove_css_class("destructive-action");
            self.action_btn.add_css_class("suggested-action");
        }
        self.action_btn
            .set_sensitive(running || !self.monitor_only.get());
    }

    fn poll(&self) {
        let Some(options) = self.active.get() else {
            return;
        };
        let snap = self.bench.borrow().poll();
        self.show_result(snap, options);
    }

    fn show_result(&self, snap: Snapshot, options: RunOptions) {
        let message = translated_message(&snap.message);
        self.message.set_text(&message);
        self.percent
            .set_text(&format!("{:.0}%", snap.progress * 100.0));
        if snap.progress <= self.progress.fraction() || !self.progress.is_mapped() {
            self.animation.reset();
            self.progress.set_fraction(snap.progress);
        } else {
            let from = self.progress.fraction();
            self.animation.reset();
            self.animation.set_value_from(from);
            self.animation.set_value_to(snap.progress);
            self.animation.play();
        }

        for (label, text) in self.metrics.iter().zip([
            format!("{:.0}", snap.score),
            format!("{:.1}", snap.elapsed),
            number(snap.peak_temp, 0),
            snap.errors.to_string(),
        ]) {
            label.set_text(&text);
        }
        if snap.state == "running" {
            return;
        }
        self.active.set(None);
        self.set_running(false);
        let records = {
            let mut history = self.history.borrow_mut();
            history.insert(0, record(&snap, options));
            history.truncate(self.rows.len());
            history.clone()
        };
        self.render_history();
        let callback = self.on_history_changed.borrow().clone();
        if let Some(callback) = callback {
            callback(&records);
        }
        (self.notify)(&message);
    }

    fn render_history(&self) {
        let records = self.history.borrow();
        for (index, row) in self.rows.iter().enumerate() {
            row.set_visible(index == 0 || index < records.len());
            let Some(value) = records.get(index) else {
                row.set_title(tr("暂无测试记录", "No tests yet"));
                row.set_subtitle("");
                row.set_tooltip_text(None);
                continue;
            };
            let state = match value["state"].as_str() {
                Some("finished") => tr("完成", "Finished"),
                Some("stopped") => tr("已停止", "Stopped"),
                Some("error") => tr("异常", "Error"),
                _ => "—",
            };
            let mode = if value["variable"] == true {
                tr("随机负载", "Variable load")
            } else {
                tr("持续负载", "Steady load")
            };
            let threads = value["threads"].as_u64();
            let count = format!(
                "{} {}",
                threads.map_or("—".into(), |n| n.to_string()),
                tr(
                    "线程",
                    if threads == Some(1) {
                        "thread"
                    } else {
                        "threads"
                    }
                )
            );
            let size = match value["size"].as_str() {
                None | Some("按时长" | "Timed") => tr("按时长", "Timed"),
                Some(value) => value,
            };
            let time = value["time"].as_str().unwrap_or("—");
            row.set_title(&format!("{time}    {mode}    {count}    {size}    {state}"));
            let elapsed = number(value["elapsed"].as_f64(), 2);
            let score = number(value["score"].as_f64(), 0);
            let peak = number(value["peak_temp"].as_f64(), 0);
            let errors = value["errors"].as_u64().unwrap_or(0);
            row.set_subtitle(&if is_english() {
                format!("{elapsed} s    {score} runs/s    Peak {peak} °C    Errors {errors}")
            } else {
                format!(
                    "{elapsed} 秒    {score} 次/秒    峰值温度 {peak} °C    校验错误 {errors} 次"
                )
            });
            row.set_tooltip_text(value["message"].as_str().map(translated_message).as_deref());
        }
    }
}

fn number(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.digits$}"))
}

fn record(snap: &Snapshot, options: RunOptions) -> Value {
    let time = glib::DateTime::now_local().and_then(|now| now.format("%m-%d  %H:%M"));
    json!({
        "state": snap.state, "message": snap.message, "elapsed": snap.elapsed,
        "score": snap.score, "errors": snap.errors, "peak_temp": snap.peak_temp,
        "progress": snap.progress, "threads": options.threads, "variable": options.variable,
        "size": WORKLOADS[options.workload].1, "time": time.as_deref().unwrap_or("—"),
    })
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .css_classes(classes)
        .build()
}

fn number_row(
    group: &adw::PreferencesGroup,
    title: &str,
    min: f64,
    max: f64,
    value: f64,
) -> (adw::ActionRow, gtk::SpinButton) {
    let row = adw::ActionRow::builder().title(title).build();
    let adjustment = gtk::Adjustment::new(value, min, max, 1.0, 10.0, 0.0);
    let spin = gtk::SpinButton::builder()
        .adjustment(&adjustment)
        .numeric(true)
        .width_chars(max.to_string().len() as i32)
        .valign(gtk::Align::Center)
        .build();
    let scale = gtk::Scale::builder()
        .adjustment(&adjustment)
        .orientation(gtk::Orientation::Horizontal)
        .hexpand(true)
        .width_request(100)
        .round_digits(0)
        .draw_value(false)
        .visible(max > min)
        .valign(gtk::Align::Center)
        .build();
    for field in [spin.upcast_ref::<gtk::Widget>(), scale.upcast_ref()] {
        field.update_property(&[gtk::accessible::Property::Label(title)]);
        let controllers = field.observe_controllers();
        for index in 0..controllers.n_items() {
            if let Some(scroll) = controllers
                .item(index)
                .and_downcast::<gtk::EventControllerScroll>()
            {
                scroll.set_propagation_phase(gtk::PropagationPhase::None);
            }
        }
    }
    row.add_suffix(&scale);
    row.add_suffix(&spin);
    group.add(&row);
    (row, spin)
}

fn translated_message(text: &str) -> String {
    if !is_english() {
        return text.into();
    }
    let label = match text {
        "未找到 coretemp 温度传感器。" => "No coretemp sensor found.",
        "无法读取 coretemp 温度。" => "Could not read the coretemp sensor.",
        "等待开始测试。" => "Ready to start.",
        "测试正在运行。" => "A test is already running.",
        "测试时长应为有限的正数，单位为秒。" => {
            "Enter a positive, finite duration in seconds."
        }
        "定量测试仅支持 120、960 或 7680 百万个整数。" => {
            "Choose 120 M, 960 M or 7680 M integers."
        }
        "正在检查温度并准备工作线程。" | "正在检查温度并准备工作进程。" => {
            "Checking temperature and starting workers."
        }
        "测试已停止。" => "Test stopped.",
        "测试完成，计算校验通过。" => "Test complete. All results verified.",
        "正在测试，分数单位为次/秒。" => {
            "Testing. The score is measured in runs per second."
        }
        "未完成一次计算，请延长测试时间。" => {
            "No runs completed. Increase the time limit."
        }
        _ => {
            for (prefix, suffix, before, after) in [
                (
                    "线程数应为 1 至 ",
                    " 的整数。",
                    "Enter a thread count from 1 to ",
                    ".",
                ),
                (
                    "处理器温度达到 ",
                    " °C，已停止测试。",
                    "Test stopped when the CPU reached ",
                    " °C.",
                ),
                (
                    "平方和计算校验失败 ",
                    " 次。",
                    "Sum of squares verification failures: ",
                    ".",
                ),
                (
                    "测试超时，已校验 ",
                    " 个整数，未完成指定计算量。",
                    "Time limit reached after checking ",
                    " integers.",
                ),
            ] {
                if let Some(value) = text
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                {
                    return format!("{before}{value}{after}");
                }
            }
            text
        }
    };
    label.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benchmark_workload_controls_and_recent_results() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            let page = BenchPage::new(|_| {});
            let history = Rc::new(RefCell::new(Vec::new()));
            let stored = history.clone();
            page.bind_history(
                (0..4)
                    .map(|i| json!({"time": i.to_string(), "size": "按时长"}))
                    .collect(),
                move |records| {
                    *stored.borrow_mut() = records.to_vec();
                },
            );
            let bench = &page.inner;
            bench.workload.set_selected(2);
            assert_eq!(bench.seconds.value(), 300.0);
            page.set_monitor_only(true);
            assert!(!page.action_btn.is_sensitive());
            let options = RunOptions {
                threads: 1,
                workload: 2,
                variable: true,
            };
            bench.active.set(Some(options));
            bench.set_running(true);
            assert!(page.action_btn.is_sensitive());
            assert!(!bench.thread_row.is_sensitive());
            bench.show_result(
                Snapshot {
                    state: "finished".into(),
                    message: "测试完成，计算校验通过。".into(),
                    elapsed: 12.0,
                    score: 27.0,
                    errors: 0,
                    peak_temp: Some(65.0),
                    progress: 1.0,
                },
                options,
            );
            assert_eq!(bench.progress.fraction(), 1.0);
            assert_eq!(bench.percent.text(), "100%");
            assert_eq!(history.borrow().len(), 4);
            assert_eq!(history.borrow()[0]["size"], "960 M");
            assert_eq!(history.borrow()[0]["peak_temp"], 65.0);
            assert_eq!(history.borrow()[3]["time"], "2");
            assert!(!page.action_btn.is_sensitive());
            assert!(bench.thread_row.is_sensitive());
        });
    }
}
