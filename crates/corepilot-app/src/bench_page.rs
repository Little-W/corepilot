// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust multithreaded CPU stress test & benchmark page.

use crate::style::{add_kv_row, hbox, make_label, scrolled_page};
use corepilot_client::benchmark::{Benchmark, max_threads};
use corepilot_client::i18n::tr;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct BenchPage {
    pub root: gtk::ScrolledWindow,
    bench: Rc<RefCell<Benchmark>>,
    pub action_btn: gtk::Button,
    threads_row: adw::SpinRow,
    mode_row: adw::ComboRow,
    duration_row: adw::SpinRow,
    variable_row: adw::SwitchRow,
    progress: gtk::ProgressBar,
    status_lbl: gtk::Label,
    score_val: gtk::Label,
    peak_val: gtk::Label,
    errors_val: gtk::Label,
    elapsed_val: gtk::Label,
    was_running: Rc<RefCell<bool>>,
}

impl BenchPage {
    pub fn new(on_notify: impl Fn(&str) + 'static) -> Self {
        let (root, body) = scrolled_page();
        let bench = Rc::new(RefCell::new(Benchmark::new()));
        let max_t = max_threads() as f64;

        let cfg_grp = adw::PreferencesGroup::builder()
            .title(tr("原生 Rust 处理器压力测试", "Native Rust CPU Stress Test"))
            .description(tr(
                "多线程执行 1 至 50,000 整数平方和并逐次校验结果，达到 93 °C 时自动停止保护。",
                "Runs verified sum-of-squares workloads across threads with a 93 °C thermal cutoff.",
            ))
            .build();

        let threads_row = adw::SpinRow::builder()
            .title(tr("并发线程数", "Worker threads"))
            .adjustment(&gtk::Adjustment::new(max_t, 1.0, max_t, 1.0, 2.0, 0.0))
            .build();
        let modes = gtk::StringList::new(&[
            tr("定时压测（按秒数）", "Timed run (seconds)"),
            tr("定量校验 120M 整数", "Fixed 120M integers"),
            tr("定量校验 960M 整数", "Fixed 960M integers"),
            tr("定量校验 7680M 整数", "Fixed 7680M integers"),
        ]);
        let mode_row = adw::ComboRow::builder()
            .title(tr("测试模式", "Test mode"))
            .model(&modes)
            .build();
        let duration_row = adw::SpinRow::builder()
            .title(tr("最长运行时间（秒）", "Max duration (seconds)"))
            .adjustment(&gtk::Adjustment::new(30.0, 5.0, 3600.0, 5.0, 30.0, 0.0))
            .build();
        let variable_row = adw::SwitchRow::builder()
            .title(tr("波动负载（10%–90% 占空比）", "Variable load (10%–90% duty)"))
            .subtitle(tr(
                "每 200 ms 切换随机占空比，检验降压后轻重负载切换稳定性。",
                "Varies duty cycle every 200 ms to test undervolt stability across load transitions.",
            ))
            .build();

        cfg_grp.add(&threads_row);
        cfg_grp.add(&mode_row);
        cfg_grp.add(&duration_row);
        cfg_grp.add(&variable_row);
        body.append(&cfg_grp);

        let bar = hbox(12);
        let action_btn = gtk::Button::builder()
            .label(tr("开始测试", "Start test"))
            .build();
        action_btn.add_css_class("suggested-action");
        action_btn.add_css_class("pill");
        let progress = gtk::ProgressBar::builder().hexpand(true).valign(gtk::Align::Center).build();
        bar.append(&action_btn);
        bar.append(&progress);
        body.append(&bar);

        let status_lbl = make_label(tr("等待开始测试。", "Ready to start."), &["caption", "dim-label"]);
        status_lbl.set_xalign(0.0);
        body.append(&status_lbl);

        let res_grp = adw::PreferencesGroup::builder()
            .title(tr("实时测试结果", "Live Results"))
            .build();
        let (_, score_val) = add_kv_row(&res_grp, tr("计算分数", "Score"), "0.0 /s");
        let (_, elapsed_val) = add_kv_row(&res_grp, tr("已用时间", "Elapsed"), "0.0 s");
        let (_, peak_val) = add_kv_row(&res_grp, tr("最高温度", "Peak temp"), "—");
        let (_, errors_val) = add_kv_row(&res_grp, tr("校验错误", "Verification errors"), "0");
        body.append(&res_grp);

        let page = Self {
            root,
            bench: bench.clone(),
            action_btn: action_btn.clone(),
            threads_row,
            mode_row,
            duration_row,
            variable_row,
            progress,
            status_lbl,
            score_val,
            peak_val,
            errors_val,
            elapsed_val,
            was_running: Rc::new(RefCell::new(false)),
        };

        let p = page.clone();
        let notify = Rc::new(on_notify);
        action_btn.connect_clicked(move |_| {
            if p.is_running() {
                p.bench.borrow_mut().stop();
                p.poll();
            } else {
                let threads = p.threads_row.value() as usize;
                let secs = p.duration_row.value();
                let millions = match p.mode_row.selected() {
                    1 => Some(120),
                    2 => Some(960),
                    3 => Some(7680),
                    _ => None,
                };
                let var = p.variable_row.is_active();
                if let Err(e) = p.bench.borrow_mut().start(threads, secs, millions, var) {
                    notify(&e);
                } else {
                    p.poll();
                }
            }
        });

        page
    }

    pub fn is_running(&self) -> bool {
        self.bench.borrow().is_running()
    }

    pub fn stop(&self) {
        self.bench.borrow_mut().stop();
    }

    pub fn poll(&self) {
        let snap = self.bench.borrow().poll();
        let running = snap.state == "running";
        *self.was_running.borrow_mut() = running;

        self.action_btn.set_label(if running {
            tr("停止测试", "Stop test")
        } else {
            tr("开始测试", "Start test")
        });
        self.threads_row.set_sensitive(!running);
        self.mode_row.set_sensitive(!running);
        self.duration_row.set_sensitive(!running);
        self.variable_row.set_sensitive(!running);

        self.progress.set_fraction(snap.progress);
        self.status_lbl.set_text(&snap.message);
        self.score_val.set_text(&format!("{:.1} /s", snap.score));
        self.elapsed_val.set_text(&format!("{:.1} s", snap.elapsed));
        self.peak_val.set_text(
            &snap
                .peak_temp
                .map(|t| format!("{t:.1} °C"))
                .unwrap_or_else(|| "—".into()),
        );
        self.errors_val.set_text(&snap.errors.to_string());
    }
}
