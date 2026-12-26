// SPDX-License-Identifier: GPL-3.0-only
//! CPU frequency, package power and voltage controls.

use crate::style::{choice_factory, scrolled_page};
use corepilot_client::i18n::{is_english, tr};
use corepilot_hw::hardware;
use corepilot_protocol::json_eq;
use gtk4::{self as gtk, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

const STOCK: [i32; 8] = [46, 46, 45, 45, 45, 44, 43, 42];
const ALL45: [i32; 8] = [46, 46, 45, 45, 45, 45, 45, 45];
const MMIO_TAU_MIN: f64 = 0.999424;
const MMIO_TAU2_MIN: f64 = 0.000976;
const DOMAINS: &[(&str, &str, &str)] = &[
    ("core", "处理器核心", "Processor cores"),
    ("cache", "高速缓存", "Cache"),
    ("gpu", "集成显卡", "Integrated graphics"),
    ("uncore", "系统代理", "System agent"),
    ("analogio", "模拟 I/O", "Analog input and output"),
];

pub(crate) fn group(body: &gtk::Box, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(title)
        .description(description)
        .build();
    body.append(&group);
    group
}

pub(crate) fn note(group: &adw::PreferencesGroup, text: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .margin_top(8)
        .margin_start(4)
        .css_classes(["caption", "dim-label"])
        .build();
    group.add(&label);
    label
}

pub(crate) fn button(title: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(title)
        .valign(gtk::Align::Center)
        .build()
}

fn disable_wheel(widget: &impl IsA<gtk::Widget>) {
    for controller in widget
        .observe_controllers()
        .iter::<gtk::glib::Object>()
        .flatten()
        .filter_map(|controller| controller.downcast::<gtk::EventControllerScroll>().ok())
    {
        controller.set_propagation_phase(gtk::PropagationPhase::None);
    }
}

pub(crate) fn spin(title: &str, low: f64, high: f64, digits: u32, step: f64) -> gtk::SpinButton {
    let spin = gtk::SpinButton::with_range(low, high, step);
    spin.set_digits(digits);
    spin.set_numeric(true);
    spin.set_valign(gtk::Align::Center);
    let digits = digits as usize;
    spin.set_width_chars(
        format!("{low:.digits$}")
            .len()
            .max(format!("{high:.digits$}").len()) as i32,
    );
    spin.update_property(&[gtk::accessible::Property::Label(title)]);
    disable_wheel(&spin);
    spin
}

fn scale(title: &str, field: &gtk::SpinButton) -> gtk::Scale {
    let scale = gtk::Scale::builder()
        .orientation(gtk::Orientation::Horizontal)
        .adjustment(&field.adjustment())
        .round_digits(0)
        .valign(gtk::Align::Center)
        .build();
    scale.update_property(&[gtk::accessible::Property::Label(title)]);
    disable_wheel(&scale);
    scale
}

#[derive(Clone)]
pub(crate) struct NumberRow {
    pub row: adw::ActionRow,
    pub scale: gtk::Scale,
    pub field: gtk::SpinButton,
}

impl NumberRow {
    pub(crate) fn new(
        group: &adw::PreferencesGroup,
        title: &str,
        low: f64,
        high: f64,
        digits: u32,
    ) -> Self {
        let row = adw::ActionRow::builder()
            .title(title)
            .use_markup(false)
            .build();
        let field = spin(title, low, high, digits, 1.0);
        let scale = scale(title, &field);
        scale.set_hexpand(true);
        scale.set_width_request(100);
        row.add_suffix(&scale);
        row.add_suffix(&field);
        group.add(&row);
        Self { row, scale, field }
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.field.set_sensitive(enabled);
        self.scale.set_sensitive(enabled);
    }

    fn value(&self) -> Value {
        let digits = self.field.digits();
        if digits == 0 {
            return json!(self.field.value_as_int());
        }
        let factor = 10_f64.powi(digits as i32);
        json!((self.field.value() * factor).round() / factor)
    }
}

#[derive(Clone)]
pub(crate) struct Choice {
    pub row: adw::ComboRow,
    values: Rc<RefCell<Vec<Value>>>,
}

impl Choice {
    pub(crate) fn new(group: &adw::PreferencesGroup, title: &str) -> Self {
        let row = adw::ComboRow::builder()
            .title(title)
            .use_markup(false)
            .build();
        row.set_list_factory(Some(&choice_factory(false)));
        group.add(&row);
        Self {
            row,
            values: Rc::default(),
        }
    }

    pub(crate) fn populate(&self, options: Vec<(Value, String)>, current: Option<&Value>) -> bool {
        let Some(index) =
            current.and_then(|value| options.iter().position(|(v, _)| json_eq(v, value)))
        else {
            self.values.borrow_mut().clear();
            self.row
                .set_model(Some(&gtk::StringList::new(&[tr("不可用", "Unavailable")])));
            return false;
        };
        let (values, labels): (Vec<_>, Vec<_>) = options.into_iter().unzip();
        *self.values.borrow_mut() = values;
        self.row.set_model(Some(&gtk::StringList::new(
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
        )));
        self.row.set_selected(index as u32);
        true
    }

    pub(crate) fn select(&self, value: &Value) {
        let index = self.values.borrow().iter().position(|v| json_eq(v, value));
        if let Some(index) = index {
            self.row.set_selected(index as u32);
        }
    }

    pub(crate) fn value(&self) -> Option<Value> {
        self.values
            .borrow()
            .get(self.row.selected() as usize)
            .cloned()
    }

    pub(crate) fn options(&self) -> Vec<Value> {
        self.values.borrow().clone()
    }
}

pub(crate) fn contains(settings: &Map<String, Value>, key: &str, value: &str) -> bool {
    settings
        .get(key)
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().any(|v| v.as_str() == Some(value)))
}

fn switch(group: &adw::PreferencesGroup, title: &str, subtitle: &str) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    group.add(&row);
    row
}

struct RatioTile {
    field: gtk::SpinButton,
    scale: gtk::Scale,
    estimate: gtk::Label,
    cap: gtk::Label,
}

#[derive(Clone)]
pub struct ControlsPages {
    pub frequency_root: gtk::ScrolledWindow,
    pub power_root: gtk::ScrolledWindow,
    pub voltage_root: gtk::ScrolledWindow,
    controls: Rc<Controls>,
}

struct Controls {
    settings: RefCell<Map<String, Value>>,
    loading: Cell<bool>,
    epp_mode: Cell<Option<&'static str>>,
    on_edited: Box<dyn Fn()>,
    numbers: BTreeMap<&'static str, NumberRow>,
    switches: BTreeMap<&'static str, adw::SwitchRow>,
    choices: BTreeMap<&'static str, Choice>,
    ratios: Vec<RatioTile>,
    ratio_origin: Cell<Option<(usize, [i32; 8])>>,
    offsets: BTreeMap<&'static str, NumberRow>,
    stock: gtk::Button,
    all45: gtk::Button,
    copy: gtk::Button,
    zero: gtk::Button,
    ratio_access: gtk::Label,
    ratio_hint: gtk::Label,
    clock_info: gtk::Label,
    power_info: gtk::Label,
    plane_info: gtk::Label,
    temperature_info: gtk::Label,
    voltage_info: gtk::Label,
}

impl ControlsPages {
    pub fn new(on_edited: impl Fn() + 'static) -> Self {
        let (frequency_root, frequency) = scrolled_page();
        let (power_root, power) = scrolled_page();
        let (voltage_root, voltage) = scrolled_page();
        let mut numbers = BTreeMap::new();
        let mut switches = BTreeMap::new();
        let mut choices = BTreeMap::new();
        let mut add_number =
            |key, group: &adw::PreferencesGroup, title: &str, low, high, digits| {
                numbers.insert(key, NumberRow::new(group, title, low, high, digits));
            };
        let mut add_switch = |key, group: &adw::PreferencesGroup, title: &str, subtitle: &str| {
            switches.insert(key, switch(group, title, subtitle));
        };
        let mut add_choice = |key, group: &adw::PreferencesGroup, title: &str| {
            choices.insert(key, Choice::new(group, title));
        };

        let policy = group(&frequency, tr("性能策略", "Performance policy"), "");
        add_switch(
            "turbo",
            &policy,
            tr("启用 Intel 睿频", "Intel Turbo Boost"),
            "",
        );
        add_choice(
            "epp",
            &policy,
            tr("能效偏好 EPP", "Energy preference (EPP)"),
        );
        add_number(
            "epp_value",
            &policy,
            tr("EPP 数值", "EPP value"),
            0.0,
            255.0,
            0,
        );
        add_number(
            "energy_perf_bias",
            &policy,
            tr("能效偏置 EPB", "Energy bias (EPB)"),
            0.0,
            15.0,
            0,
        );
        note(
            &policy,
            tr(
                "EPP 越低，处理器越倾向于提高频率。预设和数值以最后一次编辑为准。系统电源管理服务也可能调整此项。",
                "Lower EPP values favor higher speeds. The last preset or number you enter takes effect. System power settings can also change EPP.",
            ),
        );

        let limits = group(
            &frequency,
            tr("睿频倍率", "Turbo ratios"),
            tr(
                "每格对应同时活跃的物理核心数量。倍率上限由处理器和固件决定。",
                "Each tile corresponds to the number of active physical cores. The CPU and firmware set the ratio limits.",
            ),
        );
        let presets = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let stock = button(tr("默认倍率", "Default ratios"));
        let all45 = button(tr("八核心 4.5 GHz", "4.5 GHz with 8 cores"));
        presets.append(&stock);
        presets.append(&all45);
        limits.set_header_suffix(Some(&presets));
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .column_spacing(8)
            .row_spacing(8)
            .build();
        let mut ratios = Vec::with_capacity(8);
        for index in 0..8 {
            let count = index + 1;
            let cell = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(5)
                .css_classes(["card"])
                .build();
            let title = if is_english() {
                if count == 1 {
                    "1 core".into()
                } else {
                    format!("{count} cores")
                }
            } else {
                format!("{count} 个核心")
            };
            cell.append(
                &gtk::Label::builder()
                    .label(&title)
                    .margin_top(10)
                    .css_classes(["caption"])
                    .build(),
            );
            let estimate = gtk::Label::builder()
                .css_classes(["heading", "accent", "numeric"])
                .build();
            let cap = gtk::Label::builder()
                .css_classes(["caption", "dim-label"])
                .build();
            let title = if is_english() {
                if count == 1 {
                    "Ratio with one active core".into()
                } else {
                    format!("Ratio with {count} active cores")
                }
            } else {
                format!("{count} 个活跃核心时的倍率")
            };
            let field = spin(&title, 8.0, 46.0, 0, 1.0);
            let slider = scale(&title, &field);
            slider.set_margin_start(8);
            slider.set_margin_end(8);
            field.set_halign(gtk::Align::Center);
            field.set_margin_bottom(8);
            cell.append(&estimate);
            cell.append(&cap);
            cell.append(&slider);
            cell.append(&field);
            grid.attach(&cell, index % 4, index / 4, 1, 1);
            ratios.push(RatioTile {
                field,
                scale: slider,
                estimate,
                cap,
            });
        }
        limits.add(&grid);
        let ratio_access = note(&limits, "");
        let ratio_hint = note(&limits, "");
        let hwp = group(
            &frequency,
            tr("Speed Shift 性能范围", "Speed Shift range"),
            "",
        );
        add_number(
            "min_perf_pct",
            &hwp,
            tr("最低性能 (%)", "Minimum performance (%)"),
            0.0,
            100.0,
            0,
        );
        add_number(
            "max_perf_pct",
            &hwp,
            tr("最高性能 (%)", "Maximum performance (%)"),
            0.0,
            100.0,
            0,
        );
        add_switch(
            "hwp_dynamic_boost",
            &hwp,
            tr("动态性能提升", "Dynamic boost"),
            tr(
                "I/O 等待结束时短暂提高最低性能",
                "Briefly raise minimum performance after an I/O wait",
            ),
        );
        let clock = group(
            &frequency,
            tr("时钟与空闲状态", "Clock and idle states"),
            "",
        );
        add_switch(
            "c1e",
            &clock,
            tr("增强型空闲状态 C1E", "Enhanced idle (C1E)"),
            "",
        );
        add_choice(
            "clock_modulation",
            &clock,
            tr("软件时钟调制占空比", "Clock modulation duty cycle"),
        );
        add_choice(
            "idle_limit",
            &clock,
            tr("Linux 最深空闲状态", "Deepest idle state"),
        );
        let clock_info = note(&clock, "");
        note(
            &clock,
            tr(
                "Speed Shift、SpeedStep 和外部过热保护状态仅供查看。此处理器使用软件时钟调制，未提供芯片组调制读数。",
                "Speed Shift, SpeedStep and BD PROCHOT are read-only. This processor reports software clock modulation.",
            ),
        );

        let package = group(
            &power,
            tr("处理器封装功耗", "CPU package power"),
            tr(
                "PL1 限制持续功耗，PL2 限制短时功耗。处理器会采用最接近的可用时间窗口。",
                "PL1 controls sustained power and PL2 controls short bursts. The processor uses the closest available time window.",
            ),
        );
        let mmio = group(&power, tr("独立功耗限制 · MMIO", "MMIO power limits"), "");
        let copy = button(tr("复制封装功耗上限", "Copy PL1 and PL2"));
        mmio.set_header_suffix(Some(&copy));
        for (section, [pl1, tau, pl2, tau2], [pl1_title, pl2_title], low, short_low, digits) in [
            (
                &package,
                ["pl1", "tau", "pl2", "tau2"],
                [
                    tr("持续功耗 PL1 (W)", "PL1 (W)"),
                    tr("短时功耗 PL2 (W)", "PL2 (W)"),
                ],
                1.0,
                1.0 / 1024.0,
                2,
            ),
            (
                &mmio,
                ["mmio_pl1", "mmio_tau", "mmio_pl2", "mmio_tau2"],
                [
                    tr("MMIO 持续功耗 (W)", "PL1 (W)"),
                    tr("MMIO 短时功耗 (W)", "PL2 (W)"),
                ],
                MMIO_TAU_MIN,
                MMIO_TAU2_MIN,
                6,
            ),
        ] {
            add_number(pl1, section, pl1_title, 1.0, 150.0, 2);
            add_number(
                tau,
                section,
                tr("PL1 时间窗口 (秒)", "PL1 time window (s)"),
                low,
                128.0,
                digits,
            );
            add_number(pl2, section, pl2_title, 1.0, 150.0, 2);
            add_number(
                tau2,
                section,
                tr("PL2 时间窗口 (秒)", "PL2 time window (s)"),
                short_low,
                128.0,
                6,
            );
        }
        add_switch("pl1_clamp", &package, tr("PL1 强制限制", "Enforce PL1"), "");
        add_switch("pl2_clamp", &package, tr("PL2 强制限制", "Enforce PL2"), "");
        note(
            &package,
            tr(
                "启用强制限制后，处理器可将频率降至请求值以下以满足功耗要求。",
                "Enforcing a limit can reduce clock speeds below the requested speed.",
            ),
        );
        let power_info = note(&package, "");
        note(
            &mmio,
            tr(
                "两组限制可同时生效。无法精确恢复的时间窗口仅显示当前值。",
                "Both sets of limits can apply at once. A time window is read-only if it cannot be restored exactly.",
            ),
        );
        let balance = group(
            &power,
            tr(
                "核心与核显功耗分配",
                "Sharing power between the processor and graphics",
            ),
            tr(
                "权重越大，分配优先级越高。各域的功耗限制和锁定状态仅供查看。",
                "Higher numbers give higher priority. Limits and lock status are read-only.",
            ),
        );
        add_number(
            "power_balance_core",
            &balance,
            tr("核心功耗权重", "Processor power priority"),
            0.0,
            31.0,
            0,
        );
        add_number(
            "power_balance_gpu",
            &balance,
            tr("核显功耗权重", "Graphics power priority"),
            0.0,
            31.0,
            0,
        );
        let plane_info = note(&balance, "");
        let temperature = group(&power, tr("温度控制", "Temperature"), "");
        add_number(
            "temp_limit",
            &temperature,
            tr("开始降频的温度 (°C)", "Start reducing speed at (°C)"),
            70.0,
            100.0,
            0,
        );
        let temperature_info = note(&temperature, "");
        note(
            &temperature,
            tr(
                "处理器达到设定温度后会主动降频。压力测试的停止温度为 93 °C。",
                "The processor slows down at this temperature. Stress tests stop at 93 °C.",
            ),
        );

        let offset_group = group(
            &voltage,
            tr("电压偏移", "Voltage offsets"),
            tr(
                "负值降低电压，正值提高电压。提高电压通常会增加功耗和发热。固定电压域仅供查看。",
                "Negative offsets lower voltage. Positive offsets raise it and typically increase power use and heat. Fixed-voltage domains are read-only.",
            ),
        );
        let zero = button(tr("偏移归零", "Reset offsets"));
        offset_group.set_header_suffix(Some(&zero));
        let offsets = DOMAINS[..4]
            .iter()
            .map(|&(key, zh, en)| {
                let title = format!("{} (mV)", tr(zh, en));
                (key, NumberRow::new(&offset_group, &title, -200.0, 50.0, 2))
            })
            .collect();
        let voltage_info = note(&offset_group, "");
        note(
            &offset_group,
            tr(
                "处理器以约 0.98 mV 为步长调整电压，应用后显示实际读数。IccMax 缺少可靠的供电控制器地址，V/F 曲线和固定电压写入未启用。",
                "Voltage changes in steps of about 0.98 mV. The current value appears after you apply the change.",
            ),
        );
        let ring = group(&voltage, tr("环形总线与高速缓存", "Ring and cache"), "");
        add_number(
            "ring_min",
            &ring,
            tr("缓存最低倍率 (×)", "Minimum cache ratio (×)"),
            8.0,
            38.0,
            0,
        );
        add_number(
            "ring_max",
            &ring,
            tr("缓存最高倍率 (×)", "Maximum cache ratio (×)"),
            8.0,
            38.0,
            0,
        );
        let advice = group(&voltage, tr("调节建议", "Adjusting voltage"), "");
        let warning = adw::ActionRow::builder().title(tr("调节前请保存工作", "Save your work first"))
            .subtitle(tr("建议每次调整 5 mV，保留设置后运行压力测试。电压过低可能造成计算错误或系统无响应。",
                "Try 5 mV at a time and run a stress test after each change. Too little voltage can cause calculation errors or freeze the computer.")).build();
        let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        icon.add_css_class("warning");
        warning.add_prefix(&icon);
        advice.add(&warning);

        let controls = Rc::new(Controls {
            settings: RefCell::default(),
            loading: Cell::new(false),
            epp_mode: Cell::new(None),
            on_edited: Box::new(on_edited),
            numbers,
            switches,
            choices,
            ratios,
            ratio_origin: Cell::new(None),
            offsets,
            stock,
            all45,
            copy,
            zero,
            ratio_access,
            ratio_hint,
            clock_info,
            power_info,
            plane_info,
            temperature_info,
            voltage_info,
        });
        controls.connect();
        let page = Self {
            frequency_root,
            power_root,
            voltage_root,
            controls,
        };
        page.load(&Map::new());
        page
    }

    pub fn load(&self, settings: &Map<String, Value>) {
        self.controls.load(settings);
    }

    pub fn load_after_profile_change(&self, settings: &Map<String, Value>) {
        let draft = self.controls.ratio_draft();
        self.controls.load(settings);
        if let Some(draft) = draft {
            self.controls.set_ratios(draft);
        }
    }

    pub fn sync_ratios(&self, value: &Value) -> bool {
        let c = &self.controls;
        let Some(live) = ratio_values(Some(value), [8; 8], [50; 8]) else {
            return false;
        };
        if !c.ratios[0].field.get_visible() || c.settings.borrow().get("ratios") == Some(value) {
            return false;
        }
        let draft = c.ratio_draft();
        c.settings
            .borrow_mut()
            .insert("ratios".into(), value.clone());
        c.loading.set(true);
        if draft.is_none() {
            c.ratio_origin.set(None);
            for (tile, value) in c.ratios.iter().zip(live) {
                tile.field.set_value(f64::from(value));
            }
        }
        c.show_live_ratios(live);
        c.loading.set(false);
        c.update_estimates();
        true
    }

    pub fn changes(&self) -> Map<String, Value> {
        self.controls.changes()
    }
}

fn ratio_values(value: Option<&Value>, lower: [i32; 8], upper: [i32; 8]) -> Option<[i32; 8]> {
    let fields = value?.as_array()?;
    let fields: &[Value; 8] = fields.as_slice().try_into().ok()?;
    let mut ratios = [0; 8];
    for (index, field) in fields.iter().enumerate() {
        let ratio = i32::try_from(field.as_i64()?).ok()?;
        if !(lower[index]..=upper[index]).contains(&ratio)
            || (index > 0 && ratios[index - 1] < ratio)
        {
            return None;
        }
        ratios[index] = ratio;
    }
    Some(ratios)
}

impl Controls {
    fn connect(self: &Rc<Self>) {
        for (&key, row) in &self.numbers {
            let weak = Rc::downgrade(self);
            row.field.connect_value_changed(move |field| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && field.is_sensitive())
                {
                    if key == "mmio_tau" && (MMIO_TAU_MIN + 1e-9..1.0).contains(&field.value()) {
                        field.set_value(1.0);
                    } else {
                        page.edited(key);
                    }
                }
            });
        }
        for (&key, row) in &self.switches {
            let weak = Rc::downgrade(self);
            row.connect_active_notify(move |row| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && row.is_sensitive())
                {
                    page.edited(key);
                }
            });
        }
        for (&key, choice) in &self.choices {
            let weak = Rc::downgrade(self);
            choice.row.connect_selected_notify(move |row| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && row.is_sensitive())
                {
                    page.edited(key);
                }
            });
        }
        for row in self.offsets.values() {
            let weak = Rc::downgrade(self);
            row.field.connect_value_changed(move |field| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && field.is_sensitive())
                {
                    (page.on_edited)();
                }
            });
        }
        for (index, ratio) in self.ratios.iter().enumerate() {
            let weak = Rc::downgrade(self);
            ratio.field.connect_value_changed(move |field| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && field.is_sensitive())
                {
                    page.adjust_ratio(index, field.value_as_int());
                }
            });
        }
        for (button, values) in [(&self.stock, STOCK), (&self.all45, ALL45)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.set_ratios(values);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.copy.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            page.loading.set(true);
            for (source, target) in [("pl1", "mmio_pl1"), ("pl2", "mmio_pl2")] {
                let source = &page.numbers[source].field;
                let target = &page.numbers[target].field;
                if source.is_visible() && target.is_sensitive() {
                    target.set_value(source.value());
                }
            }
            page.loading.set(false);
            (page.on_edited)();
        });
        let weak = Rc::downgrade(self);
        self.zero.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            page.loading.set(true);
            for row in page.offsets.values().filter(|r| r.field.is_sensitive()) {
                row.field.set_value(0.0);
            }
            page.loading.set(false);
            (page.on_edited)();
        });
    }

    fn edited(&self, key: &'static str) {
        if matches!(key, "epp" | "epp_value") {
            let epp = &self.choices["epp"];
            self.loading.set(true);
            if key == "epp_value" || epp.value() == Some(Value::Null) {
                epp.select(&Value::Null);
                self.epp_mode.set(Some("epp_value"));
            } else {
                if let Some(value) = self
                    .settings
                    .borrow()
                    .get("epp_value")
                    .and_then(Value::as_f64)
                {
                    self.numbers["epp_value"].field.set_value(value);
                }
                self.epp_mode.set(Some("epp"));
            }
            self.loading.set(false);
        }
        (self.on_edited)();
    }

    fn ratio_draft(&self) -> Option<[i32; 8]> {
        let current = self.settings.borrow();
        let live = ratio_values(current.get("ratios"), [8; 8], [50; 8])?;
        let values = std::array::from_fn(|i| self.ratios[i].field.value_as_int());
        (self.ratios[0].field.get_sensitive() && values != live).then_some(values)
    }

    fn show_live_ratios(&self, live: [i32; 8]) {
        for (tile, value) in self.ratios.iter().zip(live) {
            let max = tile.field.adjustment().upper() as i32;
            let text = if is_english() {
                format!("Live {value}× · Max {max}×")
            } else {
                format!("当前 {value}× · 上限 {max}×")
            };
            tile.cap.set_label(&text);
        }
        let eight = live[7];
        let text = if is_english() {
            format!(
                "MSR 0x1AD · Eight active cores at {eight}× ({:.1} GHz)",
                eight as f64 / 10.
            )
        } else {
            format!(
                "MSR 0x1AD · 八核同时活跃时的当前倍率为 {eight}×，频率上限约为 {:.1} GHz",
                eight as f64 / 10.
            )
        };
        if self.ratios[0].field.get_sensitive() {
            self.ratio_access.set_label(&text);
        }
    }

    fn adjust_ratio(&self, index: usize, value: i32) {
        // Reversing a slider drag also reverses any linked changes.
        let (_, origin) = self
            .ratio_origin
            .get()
            .filter(|(i, _)| *i == index)
            .unwrap_or_else(|| {
                (
                    index,
                    std::array::from_fn(|i| self.ratios[i].field.value_as_int()),
                )
            });
        let mut values = origin;
        for ratio in &mut values[..index] {
            *ratio = (*ratio).max(value);
        }
        values[index] = value;
        for ratio in &mut values[index + 1..] {
            *ratio = (*ratio).min(value);
        }
        self.set_ratios(values);
        self.ratio_origin.set(Some((index, origin)));
    }

    fn set_ratios(&self, values: [i32; 8]) {
        if !self.ratios.iter().zip(values).all(|(tile, value)| {
            tile.field.get_sensitive() && f64::from(value) <= tile.field.adjustment().upper()
        }) {
            return;
        }
        self.ratio_origin.set(None);
        self.loading.set(true);
        for (tile, value) in self.ratios.iter().zip(values) {
            tile.field.set_value(f64::from(value));
        }
        self.loading.set(false);
        self.update_estimates();
        (self.on_edited)();
    }

    fn update_estimates(&self) {
        let available = self.ratios[0].field.get_visible();
        let invalid = available
            && self
                .ratios
                .windows(2)
                .any(|pair| pair[0].field.value() < pair[1].field.value());
        for tile in &self.ratios {
            let text = if available {
                format!("{:.1} GHz", tile.field.value_as_int() as f64 / 10.0)
            } else {
                "—".into()
            };
            tile.estimate.set_label(&text);
        }
        self.ratio_hint
            .set_css_classes(&["caption", if invalid { "warning" } else { "dim-label" }]);
        self.ratio_hint.set_label(if invalid {
            tr("活跃核心数量增加时，倍率必须保持不变或降低。",
                "As more cores become active, ratios must stay the same or decrease.")
        } else if available {
            tr("每档约为 100 MHz。编辑时会联动调整相邻倍率，确保活跃核心数增加时倍率不会升高。应用前可核对每一项变化。",
                "Each step is about 100 MHz. Adjacent ratios adjust as needed so that ratios never rise with the active core count. Review each change before applying.")
        } else {
            tr("连接硬件后可读取和调整倍率。", "Connect to the hardware service to adjust ratios.")
        });
    }

    fn load(&self, data: &Map<String, Value>) {
        self.loading.set(true);
        *self.settings.borrow_mut() = data.clone();
        self.epp_mode.set(None);
        let locked = |key| contains(data, "locked", key);
        let tooltip = |fixed, enabled| {
            if fixed {
                Some(tr(
                    "此项已锁定或无法精确恢复原值",
                    "Locked or cannot be restored exactly",
                ))
            } else if enabled {
                None
            } else {
                Some(tr(
                    "当前权限或硬件接口未提供此设置",
                    "Unavailable with the current device or permissions",
                ))
            }
        };
        let custom = data
            .get("epp_value")
            .and_then(Value::as_i64)
            .is_some_and(|value| (0..=255).contains(&value))
            && !locked("epp_value");
        let mut epp_options = [
            ("performance", tr("最高性能", "Maximum performance")),
            (
                "balance_performance",
                tr("均衡优先性能", "Balanced (speed)"),
            ),
            ("balance_power", tr("均衡优先节能", "Balanced (efficiency)")),
            ("power", tr("最低功耗", "Lowest power")),
            ("default", tr("系统默认", "System default")),
        ]
        .map(|(value, title)| (json!(value), title.to_owned()))
        .to_vec();
        let current_epp = data
            .get("epp")
            .filter(|value| epp_options.iter().any(|(v, _)| v == *value));
        if custom {
            epp_options.push((Value::Null, tr("自定义数值", "Custom value").into()));
        }
        let duty_options = [50.0, 62.5, 75.0, 87.5, 100.0]
            .into_iter()
            .map(|value| {
                let title = if value == 100.0 {
                    tr("100% · 关闭调制", "100% · Off").into()
                } else {
                    format!("{value}%")
                };
                (json!(value), title)
            })
            .collect();
        let idle_options = data
            .get("idle_states")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .skip(1)
            .filter_map(|(index, value)| {
                Some((json!(index), format!("state{index} · {}", value.as_str()?)))
            })
            .collect();
        for (key, options, current) in [
            (
                "epp",
                epp_options,
                current_epp.or(custom.then_some(&Value::Null)),
            ),
            (
                "clock_modulation",
                duty_options,
                data.get("clock_modulation"),
            ),
            ("idle_limit", idle_options, data.get("idle_limit")),
        ] {
            let choice = &self.choices[key];
            let available = choice.populate(options, current);
            let enabled = available && !locked(key);
            choice.row.set_sensitive(enabled);
            choice.row.set_tooltip_text(tooltip(locked(key), enabled));
        }
        for (&key, row) in &self.switches {
            let value = data.get(key).and_then(Value::as_bool);
            let enabled = value.is_some() && !locked(key);
            row.set_active(value.unwrap_or(false));
            row.set_sensitive(enabled);
            row.set_tooltip_text(tooltip(locked(key), enabled));
        }
        let offset_data = data.get("offsets").and_then(Value::as_object);
        for (offset, rows) in [(false, &self.numbers), (true, &self.offsets)] {
            for (&key, row) in rows {
                let raw = if offset {
                    offset_data.and_then(|values| values.get(key))
                } else {
                    data.get(key)
                };
                let value = raw.and_then(Value::as_f64);
                let adjustment = row.field.adjustment();
                let in_range =
                    value.is_some_and(|v| (adjustment.lower()..=adjustment.upper()).contains(&v));
                let available = in_range
                    && (offset
                        || raw.is_some_and(|v| {
                            hardware::validate(&Map::from_iter([(key.to_owned(), v.clone())]))
                                .is_ok()
                        }));
                let fixed_voltage = offset
                    && data
                        .get("voltage_modes")
                        .and_then(|m| m.get(key))
                        .and_then(Value::as_str)
                        == Some("override");
                let domain_locked = offset && contains(data, "voltage_locked", key);
                let fixed =
                    locked(if offset { "offsets" } else { key }) || fixed_voltage || domain_locked;
                row.field
                    .set_value(value.filter(|_| available).unwrap_or(adjustment.lower()));
                row.field.set_visible(available);
                row.scale.set_visible(available);
                row.set_enabled(available && !fixed);
                let subtitle = match (available, value) {
                    (true, _) if fixed_voltage => {
                        tr("固定电压，仅供查看", "Fixed voltage, read-only").into()
                    }
                    (true, _) if domain_locked => {
                        tr("电压域已锁定", "Voltage domain locked").into()
                    }
                    (true, _) => String::new(),
                    (false, Some(value)) => {
                        if is_english() {
                            format!("Current value {value} is outside the range")
                        } else {
                            format!("当前读数 {value} 超出可调范围")
                        }
                    }
                    (false, None) => tr("不可用", "Unavailable").into(),
                };
                row.row.set_subtitle(&subtitle);
                row.row
                    .set_tooltip_text(tooltip(fixed || (!available && value.is_some()), available));
            }
        }

        self.ratio_origin.set(None);
        let caps = ratio_values(data.get("ratio_limits"), STOCK, [50; 8]).unwrap_or([46; 8]);
        let ratios = ratio_values(data.get("ratios"), [8; 8], caps);
        let enabled = ratios.is_some() && !locked("ratios");
        self.stock.set_sensitive(enabled);
        self.all45
            .set_sensitive(enabled && ALL45.iter().zip(caps).all(|(&want, cap)| want <= cap));
        for (index, tile) in self.ratios.iter().enumerate() {
            let cap = caps[index];
            tile.field.set_range(8.0, f64::from(cap));
            let title = if is_english() {
                format!("Max {cap}×")
            } else {
                format!("上限 {cap}×")
            };
            tile.cap.set_label(&title);
            tile.field
                .set_value(f64::from(ratios.unwrap_or(STOCK)[index]));
            tile.field.set_visible(ratios.is_some());
            tile.scale.set_visible(ratios.is_some());
            tile.field.set_sensitive(enabled);
            tile.scale.set_sensitive(enabled);
        }
        self.ratio_access
            .set_visible(ratios.is_some() || locked("ratios"));
        self.ratio_access.set_label(if locked("ratios") {
            tr(
                "处理器睿频倍率已锁定，仅供查看。",
                "CPU turbo ratios are locked and read-only.",
            )
        } else {
            tr(
                "处理器睿频倍率可编程。",
                "CPU turbo ratios are programmable.",
            )
        });
        if let Some(live) = ratios {
            self.show_live_ratios(live);
        }
        self.update_estimates();
        if let Some(raw) = data.get("ratios").filter(|_| ratios.is_none()) {
            let readings = raw
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .map(Value::to_string)
                        .collect::<Vec<_>>()
                        .join(tr("、", ", "))
                })
                .unwrap_or_else(|| raw.to_string());
            self.ratio_hint.set_label(&format!(
                "{}{readings}",
                tr(
                    "当前倍率无法恢复，仅供查看。当前读数为 ",
                    "Read-only. Current ratios: "
                )
            ));
        }
        self.zero
            .set_sensitive(self.offsets.values().any(|r| r.field.get_sensitive()));
        self.copy.set_sensitive(
            [("pl1", "mmio_pl1"), ("pl2", "mmio_pl2")]
                .iter()
                .any(|(a, b)| {
                    self.numbers[a].field.is_visible() && self.numbers[b].field.get_sensitive()
                }),
        );
        self.update_readings(data);
        self.loading.set(false);
    }

    fn update_readings(&self, data: &Map<String, Value>) {
        let state = |key: &str| match data.get(key).and_then(Value::as_bool) {
            Some(true) => tr("开启", "On"),
            Some(false) => tr("关闭", "Off"),
            None => "—",
        };
        let fmt = |key: &str, digits: usize| {
            data.get(key)
                .and_then(Value::as_f64)
                .map(|value| format!("{value:.digits$}"))
                .unwrap_or_else(|| "—".into())
        };
        self.clock_info.set_label(&format!(
            "Speed Shift  {}    SpeedStep  {}    BD PROCHOT  {}\n{}  {} {} {}",
            state("speed_shift"),
            state("speedstep"),
            state("bd_prochot"),
            tr("HWP 请求范围", "HWP request range"),
            fmt("speed_shift_min", 0),
            tr("至", "to"),
            fmt("speed_shift_max", 0),
        ));
        self.temperature_info.set_label(&format!(
            "{}  {}    {}  {}",
            tr("温度锁定", "Temperature lock"),
            state("temp_locked"),
            tr("外部过热保护 BD PROCHOT", "BD PROCHOT"),
            state("bd_prochot")
        ));
        let independent = [
            ("PL1", "mmio_pl1", "W"),
            (tr("窗口", "Window"), "mmio_tau", tr("秒", "s")),
            ("PL2", "mmio_pl2", "W"),
            (tr("窗口", "Window"), "mmio_tau2", tr("秒", "s")),
        ]
        .iter()
        .filter_map(|(name, key, unit)| {
            Some(format!(
                "{name}  {} {unit}",
                reading(data.get(*key)?.as_f64()?)
            ))
        })
        .collect::<Vec<_>>()
        .join("    ");
        self.power_info.set_label(&format!(
            "PL1  {}    PL2  {}    {}  {}    PL4  {} W\n{}  {}    {independent}",
            state("pl1_enabled"),
            state("pl2_enabled"),
            tr("功耗锁定", "Locked"),
            state("pl_locked"),
            fmt("pl4", 1),
            tr("独立 MMIO", "MMIO"),
            state("mmio_enabled"),
        ));
        let planes = [
            ("pp0", tr("PP0 处理器核心", "PP0 CPU cores")),
            ("pp1", tr("PP1 集成显卡", "PP1 integrated graphics")),
        ]
        .map(|(key, title)| {
            format!(
                "{title}    {} W    {} {}    {} J\n{}  {}    {}  {}    {}  {}",
                fmt(&format!("{key}_limit"), 2),
                fmt(&format!("{key}_tau"), 6),
                tr("秒", "s"),
                fmt(&format!("{key}_energy_j"), 1),
                tr("限制", "Limit"),
                state(&format!("{key}_enabled")),
                tr("强制", "Enforce"),
                state(&format!("{key}_clamp")),
                tr("锁定", "Locked"),
                state(&format!("{key}_locked")),
            )
        });
        self.plane_info.set_label(&format!(
            "{}\n{}\n{}  {}    {}  {}",
            planes[0],
            planes[1],
            tr("TDP 等级", "TDP level"),
            fmt("tdp_level", 0),
            tr("锁定", "Locked"),
            state("tdp_locked")
        ));
        let details = data
            .get("voltage_modes")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, mode)| {
                let &(_, zh, en) = DOMAINS.iter().find(|(domain, _, _)| *domain == key)?;
                let mode = mode.as_str()?;
                let mode = match mode {
                    "adaptive" => tr("自适应", "Adaptive"),
                    "override" => tr("固定电压", "Fixed voltage"),
                    _ => mode,
                };
                let target = data
                    .get("voltage_targets")
                    .and_then(|v| v.get(key))
                    .and_then(Value::as_f64)
                    .filter(|&v| v != 0.0)
                    .map(|v| format!("{} mV", reading(v)));
                let ratio = data
                    .get("voltage_ratios")
                    .and_then(|v| v.get(key))
                    .and_then(Value::as_i64)
                    .filter(|&v| v != 0)
                    .map(|v| v.to_string());
                Some(format!(
                    "{}    {mode}    {}  {}    {}  {}",
                    tr(zh, en),
                    tr("目标电压", "Target voltage"),
                    target.as_deref().unwrap_or(tr("自动", "Auto")),
                    tr("OC 倍率", "OC ratio"),
                    ratio.as_deref().unwrap_or(tr("自动", "Auto"))
                ))
            })
            .collect::<Vec<_>>();
        self.voltage_info.set_label(&details.join("\n"));
        self.voltage_info.set_visible(!details.is_empty());
    }

    fn changes(&self) -> Map<String, Value> {
        let data = self.settings.borrow();
        let mut changes = Map::new();
        for (&key, widget) in &self.switches {
            let value = json!(widget.is_active());
            if widget.get_sensitive() && data.get(key).is_some_and(|old| !json_eq(old, &value)) {
                changes.insert(key.into(), value);
            }
        }
        for (&key, widget) in &self.choices {
            if !widget.row.get_sensitive() {
                continue;
            }
            if let Some(value) = widget.value().filter(|v| !v.is_null()) {
                let changed = if key == "epp" {
                    self.epp_mode.get() == Some("epp")
                        && (data.get(key) != Some(&value)
                            || self.numbers["epp_value"].field.get_sensitive())
                } else {
                    data.get(key).is_some_and(|old| !json_eq(old, &value))
                };
                if changed {
                    changes.insert(key.into(), value);
                }
            }
        }
        for (&key, row) in &self.numbers {
            if !row.field.get_sensitive() {
                continue;
            }
            let value = row.value();
            let changed = if key == "epp_value" {
                self.epp_mode.get() == Some(key)
            } else {
                numeric_changed(data.get(key), &value, row.field.digits())
            };
            if changed {
                changes.insert(key.into(), value);
            }
        }
        if self.ratios[0].field.get_sensitive() {
            let ratios = json!(
                self.ratios
                    .iter()
                    .map(|tile| tile.field.value_as_int())
                    .collect::<Vec<_>>()
            );
            if data.get("ratios").is_some_and(|old| !json_eq(old, &ratios)) {
                changes.insert("ratios".into(), ratios);
            }
        }
        let offsets: Map<String, Value> = self
            .offsets
            .iter()
            .filter(|(_, r)| r.field.get_sensitive())
            .filter_map(|(&key, row)| {
                let value = row.value();
                let old = data.get("offsets").and_then(|v| v.get(key));
                numeric_changed(old, &value, row.field.digits()).then_some((key.into(), value))
            })
            .collect();
        if !offsets.is_empty() {
            changes.insert("offsets".into(), Value::Object(offsets));
        }
        changes
    }
}

fn reading(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let exponent = value.abs().log10().floor() as i32;
    if !(-4..6).contains(&exponent) {
        let scientific = format!("{value:.5e}");
        let (mantissa, exponent) = scientific.split_once('e').unwrap();
        let exponent = exponent.parse::<i32>().unwrap();
        return format!(
            "{}e{exponent:+03}",
            mantissa.trim_end_matches('0').trim_end_matches('.')
        );
    }
    let digits = (5 - exponent) as usize;
    let decimal = format!("{value:.digits$}");
    if digits == 0 {
        decimal
    } else {
        decimal
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn numeric_changed(old: Option<&Value>, new: &Value, digits: u32) -> bool {
    let tolerance = if digits == 6 { 0.00000051 } else { 0.0051 };
    old.and_then(Value::as_f64)
        .zip(new.as_f64())
        .is_some_and(|(a, b)| (a - b).abs() > tolerance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoration_cpu_controls() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            let notifications = Rc::new(Cell::new(0));
            let edited = notifications.clone();
            let page = ControlsPages::new(move || edited.set(edited.get() + 1));
            let data = json!({
                "ratios": ALL45, "ratio_limits": [50,50,49,49,49,48,47,46],
                "epp": "balance_performance", "epp_value": 128, "energy_perf_bias": 6,
                "pl1": 45.0, "pl2": 75.0, "mmio_pl1": 40.0, "mmio_pl2": 65.0,
                "mmio_tau": 55.967744, "mmio_tau2": MMIO_TAU2_MIN, "tau2": 0.00244140625,
                "offsets": {"core": -49.8046875, "cache": -5.0, "gpu": 10.0, "uncore": -5.0},
                "voltage_locked": ["cache"], "voltage_modes": {"cache": "adaptive", "core": "adaptive", "gpu": "override"},
                "locked": ["mmio_tau2"],
            });
            let data = data.as_object().unwrap();
            page.power_root.set_sensitive(false);
            page.voltage_root.set_sensitive(false);
            page.load(data);
            let c = &page.controls;
            assert_eq!(
                c.switches["hwp_dynamic_boost"].title(),
                tr("动态性能提升", "Dynamic boost")
            );
            assert_eq!(
                c.switches["c1e"].title(),
                tr("增强型空闲状态 C1E", "Enhanced idle (C1E)")
            );
            assert!(c.copy.get_sensitive());
            assert!(c.zero.get_sensitive());
            assert!(!c.copy.is_sensitive());
            assert!(c.power_info.text().contains("55.9677"));
            assert!(!c.power_info.text().contains("55.967744"));
            assert!(c.voltage_info.text().starts_with(tr("高速缓存", "Cache")));
            page.power_root.set_sensitive(true);
            page.voltage_root.set_sensitive(true);
            assert!(c.copy.is_sensitive());
            assert!(c.zero.is_sensitive());
            assert!(page.changes().is_empty());
            assert_eq!(notifications.get(), 0);
            assert_eq!(c.ratios[0].field.adjustment().upper(), 50.0);
            c.stock.emit_clicked();
            assert_eq!(page.changes()["ratios"], json!(STOCK));
            c.ratios[7].field.set_value(43.);
            let target = json!([46, 46, 45, 45, 45, 44, 43, 43]);
            assert_eq!(page.changes()["ratios"], target);
            c.ratios[7].field.set_value(44.);
            assert_eq!(
                page.changes()["ratios"],
                json!([46, 46, 45, 45, 45, 44, 44, 44])
            );
            c.ratios[7].field.set_value(48.);
            assert_eq!(
                page.changes()["ratios"],
                json!([46, 46, 46, 46, 46, 46, 46, 46])
            );
            assert!(hardware::validate(&page.changes()).is_ok());
            c.ratios[7].field.set_value(43.);
            assert_eq!(page.changes()["ratios"], target);
            let mut changed = data.clone();
            changed.insert("ratios".into(), json!(STOCK));
            page.frequency_root.set_sensitive(false);
            page.frequency_root.set_visible(false);
            page.load_after_profile_change(&changed);
            assert_eq!(page.changes()["ratios"], target);
            assert!(c.ratio_access.text().contains("42×"));
            assert!(page.sync_ratios(&target));
            assert!(page.changes().is_empty());
            assert!(c.ratio_access.text().contains("43×"));
            assert!(!page.sync_ratios(&target));
            assert!(page.sync_ratios(&json!(STOCK)));
            assert!(page.changes().is_empty());
            assert_eq!(c.ratios[7].field.value_as_int(), 42);
            assert!(!page.sync_ratios(&json!([1, 2, 3])));
            page.frequency_root.set_sensitive(true);
            page.frequency_root.set_visible(true);
            c.ratios[4].field.set_value(40.);
            assert_eq!(
                page.changes()["ratios"],
                json!([46, 46, 45, 45, 40, 40, 40, 40])
            );
            page.load(data);
            c.numbers["epp_value"].field.set_value(101.);
            assert_eq!(json!(page.changes()), json!({"epp_value": 101}));
            c.choices["epp"].select(&json!("balance_performance"));
            assert_eq!(json!(page.changes()), json!({"epp": "balance_performance"}));
            page.load(data);
            c.copy.emit_clicked();
            c.zero.emit_clicked();
            c.numbers["mmio_tau"].field.set_value(0.9995);
            c.numbers["tau2"].field.set_value(1.0 / 1024.0);
            let changes = page.changes();
            assert_eq!(
                json!(changes),
                json!({
                    "mmio_pl1": 45.0, "mmio_pl2": 75.0, "mmio_tau": 1.0, "tau2": 0.000977,
                    "offsets": {"core": 0.0, "uncore": 0.0},
                })
            );
            assert!(hardware::validate(&changes).is_ok());
            page.load(&Map::new());
            assert!(page.changes().is_empty());
            assert!(!c.ratios[0].field.get_sensitive());
        });
    }
}
