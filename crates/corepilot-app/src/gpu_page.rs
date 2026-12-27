// SPDX-License-Identifier: GPL-3.0-only
//! GPU monitoring, LACT settings and profile management.

use crate::style::{
    PAGE_MARGIN, SECTION_GAP, choice_factory, dropdown, fmt_opt, hbox, make_label, spacer, vbox,
};
use adw::prelude::*;
use corepilot_client::i18n::tr;
use corepilot_protocol::json_eq;
use gtk4::{self as gtk, cairo, gdk, glib, pango};
use libadwaita as adw;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

mod client;
mod curve;
mod fan;
mod monitor;
mod profiles;
mod tuning;
use profiles::SystemPolicy;

fn clamp(child: &impl IsA<gtk::Widget>) -> adw::Clamp {
    adw::Clamp::builder()
        .maximum_size(960)
        .tightening_threshold(780)
        .child(child)
        .build()
}
fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = make_label(text, classes);
    l.set_wrap(true);
    l.set_wrap_mode(pango::WrapMode::WordChar);
    l.set_hexpand(true);
    l.set_xalign(0.);
    l
}
fn button(title: &str, css: &str) -> gtk::Button {
    let b = gtk::Button::with_label(title);
    b.set_valign(gtk::Align::Center);
    if !css.is_empty() {
        b.add_css_class(css)
    }
    b
}
fn choice(labels: &[&str]) -> gtk::DropDown {
    let dd = dropdown(labels);
    let factory = choice_factory(true);
    factory.connect_setup(|_, o| {
        if let Some(label) = o
            .downcast_ref::<gtk::ListItem>()
            .and_then(|item| item.child())
            .and_downcast::<gtk::Label>()
        {
            label.set_max_width_chars(28)
        }
    });
    dd.set_factory(Some(&factory));
    dd.set_valign(gtk::Align::Center);
    dd
}
fn group(parent: &gtk::Box, title: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder().title(title).build();
    parent.append(&g);
    g
}
fn field(
    group: &adw::PreferencesGroup,
    title: &str,
    subtitle: &str,
    check: Option<&gtk::CheckButton>,
    widget: &impl IsA<gtk::Widget>,
) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .build();
    if let Some(check) = check {
        row.add_prefix(check);
        row.set_activatable_widget(Some(check));
    }
    widget.set_valign(gtk::Align::Center);
    row.add_suffix(widget);
    group.add(&row);
    row
}
fn spin(lo: f64, hi: f64, value: f64, digits: u32) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(lo, hi.max(lo), 10f64.powi(-(digits as i32)));
    s.set_numeric(true);
    s.set_digits(digits);
    s.set_valign(gtk::Align::Center);
    s.set_value(value);
    s
}
fn slider(s: &gtk::SpinButton, step: f64, page: f64) -> gtk::Box {
    let a = s.adjustment();
    a.set_step_increment(step);
    a.set_page_increment(page);
    let row = hbox(8);
    let scale = gtk::Scale::builder()
        .adjustment(&a)
        .digits(s.digits() as i32)
        .draw_value(false)
        .hexpand(true)
        .width_request(78)
        .build();
    row.append(&scale);
    row.append(s);
    row
}
fn as_pair(v: &Value) -> Option<(f64, f64)> {
    let (a, b) = (v[0].as_f64()?, v[1].as_f64()?);
    (a <= b).then_some((a, b))
}

fn device_pci(id: &Value) -> Option<&str> {
    id.as_str()?.rsplit('-').next().filter(|s| s.contains(':'))
}

fn shared_gpu_readings(gpus: &[Value], id: &Value) -> Option<monitor::SharedReadings> {
    let pci = device_pci(id)?;
    let gpu = gpus.iter().find(|gpu| {
        gpu["pci"]
            .as_str()
            .is_some_and(|address| address.eq_ignore_ascii_case(pci))
    })?;
    monitor::SharedReadings::from_gpu(gpu)
}

#[derive(Clone)]
pub struct GpuPage {
    pub root: gtk::Box,
    panel: Rc<Panel>,
}

struct Pages {
    snapshot: Value,
    monitor: monitor::Monitor,
    tuning: tuning::Tuning,
    fans: fan::Fans,
}

impl Pages {
    fn config(&self) -> Result<Value, String> {
        let mut config = self.tuning.config()?;
        self.fans.apply(&mut config)?;
        Ok(config)
    }
    fn dirty(&self) -> bool {
        !self.config().is_ok_and(|c| c == self.tuning.initial)
    }
}

type ProfilesCallback = Box<dyn Fn(&Map<String, Value>)>;
type DeviceCallback = Box<dyn Fn(&str)>;
struct Panel {
    root: gtk::Box,
    gpu: gtk::DropDown,
    status: gtk::Label,
    spinner: adw::Spinner,
    device: gtk::Button,
    reload: gtk::Button,
    menu: adw::ToggleGroup,
    scroll: gtk::ScrolledWindow,
    stack: gtk::Stack,
    footer: adw::Clamp,
    notice: gtk::Label,
    actions: gtk::Box,
    countdown: gtk::Label,
    trial: gtk::Button,
    discard: gtk::Button,
    revert: gtk::Button,
    keep: gtk::Button,
    pages: RefCell<Option<Pages>>,
    gpu_telemetry: RefCell<Vec<Value>>,
    policy: SystemPolicy,
    on_device: RefCell<Option<DeviceCallback>>,
    on_profiles: RefCell<Option<ProfilesCallback>>,
    blocked: Arc<AtomicBool>,
    pending: RefCell<Option<client::Trial>>,
    can_finish: Cell<bool>,
    busy: Cell<bool>,
    modifying: Cell<bool>,
    loaded: Cell<bool>,
    polling: Cell<bool>,
    generation: Cell<u64>,
    timer: Cell<bool>,
    next_poll: Cell<Instant>,
    dialog: RefCell<Option<adw::AlertDialog>>,
}

impl GpuPage {
    pub fn new(on_edited: impl Fn() + 'static) -> Self {
        let root = vbox(10);
        root.set_vexpand(true);
        let head = vbox(10);
        head.set_margin_top(PAGE_MARGIN);
        head.set_margin_start(PAGE_MARGIN);
        head.set_margin_end(PAGE_MARGIN);
        root.append(&clamp(&head));
        let line = hbox(8);
        let gpu = choice(&[]);
        gpu.set_hexpand(true);
        let spinner = adw::Spinner::new();
        let device = button(tr("设备信息", "Device info"), "");
        let reload = button(tr("重新读取", "Reload"), "");
        line.append(&gpu);
        line.append(&spinner);
        line.append(&device);
        line.append(&reload);
        head.append(&line);
        let status = label(
            tr("等待连接显卡服务", "Waiting for the GPU service"),
            &["dim-label"],
        );
        head.append(&status);
        let menu = adw::ToggleGroup::builder().homogeneous(true).build();
        for title in [
            tr("监测", "Monitor"),
            tr("频率与功率", "Clocks and power"),
            tr("风扇", "Fan"),
            tr("显卡方案", "GPU profiles"),
        ] {
            menu.add(adw::Toggle::builder().label(title).build());
        }
        head.append(&menu);
        let stack = gtk::Stack::builder()
            .vhomogeneous(false)
            .hhomogeneous(false)
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(180)
            .margin_top(10)
            .margin_bottom(24)
            .margin_start(PAGE_MARGIN)
            .margin_end(PAGE_MARGIN)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp(&stack))
            .build();
        root.append(&scroll);
        let notice = label("", &["warning"]);
        let countdown = label("", &["heading"]);
        let trial = button(tr("试用设置", "Try settings"), "suggested-action");
        let discard = button(tr("放弃编辑", "Discard edits"), "");
        let keep = button(tr("保留设置", "Keep settings"), "suggested-action");
        let revert = button(tr("立即撤销", "Revert now"), "destructive-action");
        let actions = hbox(8);
        actions.append(&countdown);
        for b in [&discard, &trial, &revert, &keep] {
            actions.append(b)
        }
        let foot = vbox(8);
        foot.set_margin_start(PAGE_MARGIN);
        foot.set_margin_end(PAGE_MARGIN);
        foot.set_margin_bottom(14);
        foot.append(&notice);
        foot.append(&actions);
        let footer = clamp(&foot);
        root.append(&footer);
        let panel = Rc::new(Panel {
            root: root.clone(),
            gpu,
            status,
            spinner,
            device,
            reload,
            menu,
            scroll,
            stack,
            footer,
            notice,
            actions,
            countdown,
            trial,
            discard,
            revert,
            keep,
            pages: RefCell::default(),
            gpu_telemetry: RefCell::default(),
            policy: SystemPolicy::new(on_edited),
            on_device: RefCell::default(),
            on_profiles: RefCell::default(),
            blocked: Arc::new(AtomicBool::new(true)),
            pending: RefCell::default(),
            can_finish: Cell::new(false),
            busy: Cell::new(false),
            modifying: Cell::new(false),
            loaded: Cell::new(false),
            polling: Cell::new(false),
            generation: Cell::new(0),
            timer: Cell::new(false),
            next_poll: Cell::new(Instant::now()),
            dialog: RefCell::default(),
        });
        panel.connect();
        Self { root, panel }
    }
    pub fn set_on_device(&self, callback: impl Fn(&str) + 'static) {
        *self.panel.on_device.borrow_mut() = Some(Box::new(callback));
        self.panel.enable();
    }
    pub fn set_on_profiles(&self, callback: impl Fn(&Map<String, Value>) + 'static) {
        *self.panel.on_profiles.borrow_mut() = Some(Box::new(callback));
    }
    pub fn set_monitor_only(&self, blocked: bool) {
        let p = &self.panel;
        if p.blocked.swap(blocked, Ordering::AcqRel) == blocked {
            return;
        }
        if blocked {
            let dialog = p.dialog.borrow().clone();
            if let Some(d) = dialog {
                d.force_close()
            }
            p.close_editor();
            p.menu.set_active(0);
        }
        p.enable();
    }
    pub fn load(&self, settings: &Map<String, Value>) {
        self.panel.policy.load(settings)
    }
    pub fn recover_profiles(&self, fields: &Map<String, Value>) {
        let p = &self.panel;
        p.policy.update_profiles(fields);
        if self.root.is_mapped() && !p.loaded.get() && !p.busy.get() {
            p.load(Value::Null);
        }
    }
    pub fn has_edits(&self) -> bool {
        self.panel.pages.borrow().as_ref().is_some_and(Pages::dirty)
    }
    pub fn busy(&self) -> bool {
        self.panel.modifying.get() || self.panel.pending.borrow().is_some()
    }
    pub fn changes(&self) -> Map<String, Value> {
        self.panel.policy.changes()
    }
    pub fn feed_devices(&self, devices: &Map<String, Value>) {
        let Some(gpus) = devices.get("gpus").and_then(Value::as_array) else {
            return;
        };
        self.panel.gpu_telemetry.borrow_mut().clone_from(gpus);
        if self.root.is_mapped() && !self.panel.loaded.get() && !self.panel.busy.get() {
            self.panel.fallback(gpus);
        }
    }
}

impl Panel {
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.root.connect_map(move |_| {
            if let Some(p) = weak.upgrade() {
                if !p.loaded.get() {
                    p.load(Value::Null)
                }
                p.next_poll.set(Instant::now());
                p.timer();
            }
        });
        let weak = Rc::downgrade(self);
        self.root.connect_unmap(move |_| {
            if let Some(p) = weak.upgrade() {
                p.close_editor()
            }
        });
        let weak = Rc::downgrade(self);
        self.gpu.connect_selected_notify(move |dd| {
            if let Some(p) = weak.upgrade() {
                p.switch(dd.selected() as usize)
            }
        });
        let weak = Rc::downgrade(self);
        self.menu.connect_active_notify(move |_| {
            if let Some(p) = weak.upgrade() {
                p.select()
            }
        });
        let weak = Rc::downgrade(self);
        self.device.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade()
                && let Some(f) = p.on_device.borrow().as_ref()
                && let Some(pci) = p.pci()
            {
                f(&pci)
            }
        });
        for b in [&self.reload, &self.discard] {
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.load(if p.loaded.get() { p.id() } else { Value::Null })
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.trial.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.try_settings()
            }
        });
        for (b, keep) in [(&self.keep, true), (&self.revert, false)] {
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.finish(keep)
                }
            });
        }
        self.enable();
    }
    fn id(&self) -> Value {
        self.pages
            .borrow()
            .as_ref()
            .map(|p| p.snapshot["id"].clone())
            .unwrap_or_default()
    }
    fn pci(&self) -> Option<String> {
        device_pci(&self.id()).map(str::to_owned)
    }
    fn close_editor(&self) {
        if let Some(p) = self.pages.borrow().as_ref()
            && let Some(c) = &p.tuning.curve
        {
            c.close()
        }
    }
    fn enable(&self) {
        let loaded = self.loaded.get();
        let busy = self.busy.get();
        let blocked = self.blocked.load(Ordering::Acquire);
        let pending = self.pending.borrow().is_some();
        let free = !busy && !pending;
        self.spinner.set_visible(busy);
        self.menu.set_sensitive(loaded && free);
        self.scroll
            .set_sensitive(!busy && (loaded || self.pages.borrow().is_none()));
        for i in 1..4 {
            if let Some(t) = self.menu.toggle(i) {
                t.set_enabled(!blocked);
            }
            if let Some(page) = self.stack.child_by_name(&i.to_string()) {
                page.set_sensitive(!blocked && !pending);
            }
        }
        if let Some(p) = self.pages.borrow().as_ref()
            && let Some(c) = &p.tuning.curve
        {
            c.access(free && !blocked && loaded)
        }
        self.gpu
            .set_sensitive(loaded && free && self.gpu.model().is_some_and(|m| m.n_items() > 0));
        self.reload.set_sensitive(free);
        self.policy.group.set_sensitive(free && !blocked);
        self.device.set_sensitive(
            free && loaded && self.pci().is_some() && self.on_device.borrow().is_some(),
        );
        let editing = !blocked
            && !pending
            && matches!(self.menu.active(), 1 | 2)
            && self.pages.borrow().is_some();
        for b in [&self.discard, &self.trial] {
            b.set_visible(editing);
            b.set_sensitive(free && loaded);
        }
        for b in [&self.keep, &self.revert] {
            b.set_visible(pending);
            b.set_sensitive(!busy && !blocked && self.can_finish.get());
        }
        if !pending {
            self.countdown.set_label("")
        }
        self.actions.set_visible(editing || pending);
        self.notice.set_visible(!self.notice.text().is_empty());
        self.footer
            .set_visible(editing || pending || !self.notice.text().is_empty());
    }
    fn select(&self) {
        if self.blocked.load(Ordering::Acquire) && self.menu.active() != 0 {
            self.menu.set_active(0);
            return;
        }
        let name = self.menu.active().to_string();
        if self.stack.child_by_name(&name).is_some() {
            self.stack.set_visible_child_name(&name);
        }
        self.scroll.vadjustment().set_value(0.);
        self.enable();
    }
    fn message(&self, text: &str) {
        self.notice.set_label(text);
        self.enable();
        if let Some(overlay) = self
            .root
            .ancestor(adw::ToastOverlay::static_type())
            .and_downcast::<adw::ToastOverlay>()
        {
            overlay.add_toast(
                adw::Toast::builder()
                    .title(text)
                    .use_markup(false)
                    .timeout(4)
                    .build(),
            );
        }
    }
    fn confirm(
        self: &Rc<Self>,
        title: &str,
        body: &str,
        danger: bool,
        entry: Option<gtk::Entry>,
        action: impl Fn(&Rc<Self>) + 'static,
    ) {
        if self.dialog.borrow().is_some() || self.root.root().is_none() {
            return;
        }
        let d = adw::AlertDialog::builder()
            .heading(title)
            .body(body)
            .build();
        d.add_response("cancel", tr("取消", "Cancel"));
        d.add_response(
            "accept",
            if danger {
                tr("删除", "Delete")
            } else {
                tr("继续", "Continue")
            },
        );
        d.set_close_response("cancel");
        d.set_default_response(Some(if entry.is_some() { "accept" } else { "cancel" }));
        d.set_response_appearance(
            "accept",
            if danger {
                adw::ResponseAppearance::Destructive
            } else {
                adw::ResponseAppearance::Suggested
            },
        );
        if let Some(e) = entry {
            d.set_extra_child(Some(&e));
            d.set_response_enabled("accept", false);
            let weak = d.downgrade();
            e.connect_changed(move |e| {
                if let Some(d) = weak.upgrade() {
                    d.set_response_enabled("accept", !e.text().trim().is_empty())
                }
            });
        }
        let weak = Rc::downgrade(self);
        d.connect_response(None, move |_, response| {
            if let Some(p) = weak.upgrade() {
                p.dialog.borrow_mut().take();
                if response == "accept" && p.root.root().is_some() {
                    action(&p)
                }
            }
        });
        *self.dialog.borrow_mut() = Some(d.clone());
        d.present(Some(&self.root));
    }
    fn switch(self: &Rc<Self>, i: usize) {
        if !self.loaded.get() || self.busy.get() {
            return;
        }
        let (target, before, dirty) = {
            let pages = self.pages.borrow();
            let Some(s) = pages.as_ref() else { return };
            let target = s.snapshot["devices"][i]["id"].clone();
            if target.is_null() || target == s.snapshot["id"] {
                return;
            }
            let old = s.snapshot["devices"]
                .as_array()
                .and_then(|a| a.iter().position(|d| d["id"] == s.snapshot["id"]))
                .unwrap_or(0);
            (target, old, s.dirty())
        };
        if dirty {
            self.gpu.set_selected(before as u32);
            self.confirm(
                tr("切换显卡", "Switch GPU"),
                tr(
                    "放弃未应用的调校设置并切换显卡？",
                    "Discard unapplied changes and switch GPUs?",
                ),
                false,
                None,
                move |p| p.load(target.clone()),
            );
        } else {
            self.load(target)
        }
    }
    fn run<T: Send + 'static>(
        self: &Rc<Self>,
        poll: bool,
        task: impl FnOnce() -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&Rc<Self>, T) + 'static,
    ) {
        if self.busy.get() {
            return;
        }
        if poll {
            if self.polling.replace(true) {
                return;
            }
        } else {
            self.generation.set(self.generation.get() + 1);
            self.busy.set(true);
            self.enable();
        }
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        let mut complete = Some(done);
        let id = {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        };
        let mut finish_job = move |result: Result<T, String>| {
            let Some(p) = weak.upgrade() else {
                return;
            };
            if poll {
                p.polling.set(false)
            } else {
                p.modifying.set(false);
                p.busy.set(false)
            }
            if generation == p.generation.get() {
                match result {
                    Ok(v) => {
                        if let Some(done) = complete.take() {
                            done(&p, v);
                        }
                    }
                    Err(err) => {
                        if !p.loaded.get() {
                            p.status.set_text(tr(
                                "无法读取显卡信息，请检查 corepilot-gpu.service 的运行状态及套接字权限。",
                                "Cannot read GPU information. Check corepilot-gpu.service and its socket permissions.",
                            ));
                        }
                        if poll {
                            p.status.set_text(tr(
                                "监测数据暂时不可用，请检查 corepilot-gpu.service 的运行状态。",
                                "Monitoring data is unavailable. Check whether corepilot-gpu.service is running.",
                            ));
                        } else {
                            p.message(&err);
                        }
                    }
                }
                p.enable();
            }
        };
        thread_local! {
            static PENDING: RefCell<std::collections::HashMap<u64, Box<dyn FnOnce(Box<dyn std::any::Any>)>>> =
                RefCell::default();
        }
        PENDING.with(|map| {
            map.borrow_mut().insert(
                id,
                Box::new(move |boxed| {
                    if let Ok(result) = boxed.downcast::<Result<T, String>>() {
                        finish_job(*result);
                    }
                }),
            );
        });
        let worker = {
            static TX: std::sync::OnceLock<std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>> =
                std::sync::OnceLock::new();
            TX.get_or_init(|| {
                let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
                let _ = std::thread::Builder::new()
                    .name("corepilot-gpu-worker".into())
                    .spawn(move || {
                        while let Ok(job) = rx.recv() {
                            job();
                        }
                    });
                tx
            })
        };
        if worker
            .send(Box::new(move || {
                let result = task();
                glib::MainContext::default().invoke(move || {
                    let cb = PENDING.with(|map| map.borrow_mut().remove(&id));
                    if let Some(cb) = cb {
                        cb(Box::new(result));
                    }
                });
            }))
            .is_err()
        {
            let cb = PENDING.with(|map| map.borrow_mut().remove(&id));
            if let Some(cb) = cb {
                cb(Box::new(Err::<T, String>(
                    tr("显卡服务请求失败", "GPU service request failed").to_owned(),
                )));
            }
        }
    }
    fn load(self: &Rc<Self>, id: Value) {
        if self.pending.borrow().is_some() || self.busy.get() {
            return;
        }
        self.close_editor();
        self.loaded.set(false);
        self.run(false, move || client::snapshot(id), |p, s| p.build(s, None));
    }
    fn profile_status(&self, state: &Value) {
        if let Some(change) = self.policy.sync_profiles(state)
            && let Some(f) = self.on_profiles.borrow().as_ref()
        {
            f(&change)
        }
        let mode = if state["auto_switch"] == true {
            tr("自动切换", "Automatic")
        } else {
            tr("手动选择", "Manual")
        };
        let current = state["current_profile"]
            .as_str()
            .unwrap_or(tr("默认方案", "Default profile"));
        self.status.set_text(&format!(
            "{}  {current}    ·    {mode}",
            tr("当前显卡方案", "Active GPU profile")
        ));
    }
    fn build(self: &Rc<Self>, s: Value, selection: Option<&str>) {
        self.loaded.set(false);
        self.close_editor();
        self.pages.borrow_mut().take();
        self.policy.detach();
        while let Some(child) = self.stack.first_child() {
            self.stack.remove(&child)
        }
        let devices = s["devices"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let names: Vec<_> = devices
            .iter()
            .map(|d| d["name"].as_str().or(d["id"].as_str()).unwrap_or("GPU"))
            .collect();
        self.gpu.set_model(Some(&gtk::StringList::new(&names)));
        if let Some(pos) = devices.iter().position(|d| d["id"] == s["id"]) {
            self.gpu.set_selected(pos as u32)
        }
        self.profile_status(&s["profiles"]);
        let warnings = s["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        self.notice.set_label(&warnings);
        let profiles = profiles::build(self, &s["profiles"], selection);
        if !s["id"].is_null() {
            let monitor = monitor::Monitor::new();
            let tuning = tuning::Tuning::new(self, &s);
            let fans = fan::Fans::new(&s);
            let shared = shared_gpu_readings(&self.gpu_telemetry.borrow(), &s["id"]);
            monitor.feed(&s["stats"], shared);
            if let Some(curve) = &tuning.curve {
                let b = button(tr("查看电压频率曲线", "View voltage–frequency curve"), "");
                let weak = Rc::downgrade(curve);
                b.connect_clicked(move |_| {
                    if let Some(curve) = weak.upgrade() {
                        curve.present()
                    }
                });
                monitor.root.append(&b);
            }
            self.stack.add_named(&monitor.root, Some("0"));
            self.stack.add_named(&tuning.root, Some("1"));
            self.stack.add_named(&fans.root, Some("2"));
            *self.pages.borrow_mut() = Some(Pages {
                snapshot: s,
                monitor,
                tuning,
                fans,
            });
        } else {
            for i in 0..3 {
                self.stack.add_named(
                    &adw::StatusPage::builder()
                        .title(tr("未发现可用显卡", "No GPUs available"))
                        .icon_name("video-display-symbolic")
                        .build(),
                    Some(&i.to_string()),
                );
            }
        }
        self.stack.add_named(&profiles, Some("3"));
        self.loaded.set(true);
        self.next_poll.set(Instant::now() + Duration::from_secs(1));
        self.select();
    }
    fn timer(self: &Rc<Self>) {
        if self.timer.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(250), move || {
            let Some(p) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let now = Instant::now();
            let deadline = p.pending.borrow().as_ref().map(|t| t.deadline);
            if let Some(end) = deadline {
                let left = end.saturating_duration_since(now).as_secs_f64().ceil() as i32;
                p.countdown.set_label(&format!(
                    "{}{left}{}",
                    tr("剩余 ", "Reverting in "),
                    tr(" 秒，超时自动撤销", " s")
                ));
                if left == 0 && !p.busy.get() {
                    p.pending.borrow_mut().take();
                    p.load(p.id());
                }
            } else if !p.root.is_mapped() {
                p.timer.set(false);
                return glib::ControlFlow::Break;
            }
            if p.root.is_mapped()
                && p.loaded.get()
                && !p.busy.get()
                && !p.polling.get()
                && now >= p.next_poll.get()
                && !p.id().is_null()
            {
                p.next_poll.set(now + Duration::from_secs(1));
                let id = p.id();
                p.run(
                    true,
                    move || Ok((client::read("device_stats", &id)?, client::profiles()?)),
                    |p, (stats, state)| {
                        p.profile_status(&state);
                        if let Some(page) = p.pages.borrow_mut().as_mut() {
                            let shared = shared_gpu_readings(
                                &p.gpu_telemetry.borrow(),
                                &page.snapshot["id"],
                            );
                            page.monitor.feed(&stats, shared);
                            page.fans.feed(&stats);
                            if let Some(c) = &page.tuning.curve {
                                c.feed(&stats)
                            }
                            if ["current_profile", "auto_switch", "profiles"]
                                .iter()
                                .any(|k| page.snapshot["profiles"][*k] != state[*k])
                            {
                                p.notice.set_label(tr(
                                    "显卡方案已变化，请重新读取后再编辑。",
                                    "The GPU profile has changed. Reload it before editing.",
                                ));
                            }
                        }
                    },
                );
            }
            glib::ControlFlow::Continue
        });
    }
    fn try_settings(self: &Rc<Self>) {
        if self.blocked.load(Ordering::Acquire)
            || !self.loaded.get()
            || self.busy.get()
            || self.pending.borrow().is_some()
        {
            return;
        }
        let pages = self.pages.borrow();
        let Some(page) = pages.as_ref() else { return };
        let config = match page.config() {
            Ok(c) => c,
            Err(e) => {
                self.message(&e);
                return;
            }
        };
        let initial = &page.tuning.initial;
        if &config == initial {
            self.message(tr("当前设置没有变化。", "No settings have changed."));
            return;
        }
        let fields = initial
            .as_object()
            .into_iter()
            .chain(config.as_object())
            .flat_map(|o| o.keys())
            .filter(|k| initial[*k] != config[*k])
            .map(|k| tuning::field_name(k))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(tr("、", ", "));
        let snapshot = page.snapshot.clone();
        let name = self
            .gpu
            .selected_item()
            .and_downcast::<gtk::StringObject>()
            .map(|s| s.string())
            .unwrap_or_default();
        let title = tr("试用显卡设置", "Try GPU settings");
        let body = format!(
            "{}{}{}{}{}",
            tr("将在 ", "Try these settings on "),
            name,
            tr(" 上试用", "?\n"),
            fields,
            tr(
                "。频率和电压调整可能使系统失去响应。未及时确认时，显卡服务将恢复原设置。",
                "\nChanging clocks or voltages may cause the system to stop responding. The GPU service will restore the previous settings if you do not confirm in time."
            )
        );
        self.confirm(title, &body, false, None, move |p| {
            let snapshot = snapshot.clone();
            let config = config.clone();
            let blocked = p.blocked.clone();
            p.modifying.set(true);
            p.run(
                false,
                move || client::trial(snapshot, config, &blocked),
                |p, t| {
                    p.can_finish.set(true);
                    *p.pending.borrow_mut() = Some(t);
                    p.menu.set_active(0);
                    p.timer();
                    p.next_poll.set(Instant::now());
                    p.notice.set_label(tr(
                    "已提交试用设置，确认运行稳定后再保留。",
                    "Trial started. Check that the system is stable before keeping these settings.",
                ));
                },
            )
        })
    }
    fn finish(self: &Rc<Self>, keep: bool) {
        if self.busy.get() || self.blocked.load(Ordering::Acquire) || !self.can_finish.get() {
            return;
        }
        let Some(t) = self.pending.borrow().clone() else {
            return;
        };
        if Instant::now() >= t.deadline {
            return;
        }
        self.can_finish.set(false);
        let blocked = self.blocked.clone();
        self.run(
            false,
            move || client::finish(t, keep, &blocked),
            |p, ()| {
                p.pending.borrow_mut().take();
                p.load(p.id())
            },
        );
    }
    fn fallback(&self, gpus: &[Value]) {
        if self.stack.first_child().is_some() || gpus.is_empty() {
            return;
        }
        let page = vbox(SECTION_GAP);
        for gpu in gpus {
            let g = group(&page, gpu["name"].as_str().unwrap_or("GPU"));
            let shared = monitor::SharedReadings::from_gpu(gpu);
            for (k, t, u) in [
                ("temp", tr("核心温度", "Temperature"), "°C"),
                ("watts", tr("实时功耗", "Power"), "W"),
                ("mhz", tr("核心频率", "Core clock"), "MHz"),
                ("memory_mhz", tr("显存频率", "VRAM clock"), "MHz"),
                ("load", tr("负载", "Load"), "%"),
            ] {
                if let Some(v) = gpu[k].as_f64()
                    && (shared.is_none() || !matches!(k, "mhz" | "memory_mhz"))
                {
                    crate::style::add_kv_row(&g, t, &format!("{v} {u}"));
                }
            }
            if let Some(readings) = shared {
                for (title, value) in monitor::SharedReadings::titles()
                    .into_iter()
                    .zip(readings.display())
                {
                    crate::style::add_kv_row(&g, title, &value);
                }
            }
        }
        page.append(&self.policy.group);
        self.stack.add_named(&page, Some("0"));
    }
}

#[cfg(test)]
mod tests;
