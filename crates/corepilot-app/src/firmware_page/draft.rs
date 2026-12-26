// SPDX-License-Identifier: GPL-3.0-only
//! A local draft belongs to a specific BIOS and set of memory modules.

use super::{Settings, button, choice_factory, group, labels, scrolled_page};
use adw::prelude::*;
use corepilot_client::i18n::{config_dir, tr};
use corepilot_hw::memory_ifr as mem;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(super) type Patch = BTreeMap<String, u32>;
type Choices = BTreeMap<&'static str, Vec<u16>>;
pub(super) const CLOCK: &[&str] = &["profile", "ref", "rate", "gear", "ratio"];

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    pub data: Settings,
}

pub(super) fn number(v: &Value) -> Option<u16> {
    v.as_u64().and_then(|n| u16::try_from(n).ok())
}
pub(super) fn get(values: &Settings, k: &str) -> u16 {
    values.get(k).and_then(number).unwrap_or(0)
}
pub(super) fn path() -> PathBuf {
    config_dir().join("memory-draft.json")
}

impl Snapshot {
    pub fn from_data(data: &Settings) -> Option<Self> {
        let ifr = data.get("fw_ifr")?;
        let saved = ifr["values"].as_object()?;
        if ifr["status"] != "matched"
            || !["profile", "ref", "rate", "ratio", "sagv"]
                .iter()
                .all(|k| saved.contains_key(*k))
            || !saved.iter().all(|(key, val)| {
                mem::field_by_key(key)
                    .is_some_and(|f| number(val).is_some_and(|n| mem::field_allows(f, n)))
            })
        {
            return None;
        }
        let data = ["fw_info", "fw_ifr", "fw_memory", "fw_pending_reboot"]
            .into_iter()
            .filter_map(|k| data.get(k).map(|v| (k.to_owned(), v.clone())))
            .collect();
        Some(Self { data })
    }
    pub fn ifr(&self) -> &Settings {
        self.data["fw_ifr"].as_object().unwrap()
    }
    pub fn saved(&self) -> &Settings {
        self.ifr()["values"].as_object().unwrap()
    }
    pub fn modules(&self) -> &[Value] {
        self.data
            .get("fw_memory")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    pub fn points(&self) -> &[Value] {
        self.ifr()
            .get("points")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    pub fn info(&self) -> &Value {
        self.data.get("fw_info").unwrap_or(&Value::Null)
    }
    fn identity(&self) -> Value {
        let modules = self
            .modules()
            .iter()
            .map(|m| ["slot", "type", "mib", "rated_mt", "rank", "width"].map(|k| &m[k]))
            .collect::<Vec<_>>();
        json!([
            self.info()["product"],
            self.info()["bios"],
            modules,
            self.saved(),
            self.points(),
            self.ifr().get("xmp")
        ])
    }
    pub fn target(&self, patch: &Patch) -> Settings {
        let mut values = self.saved().clone();
        for (k, v) in patch {
            values.insert(k.clone(), Value::from(*v));
        }
        values
    }
    pub fn choices(&self, values: &Settings) -> Choices {
        mem::choices(self.ifr(), self.modules(), values)
    }
    pub fn validate(&self, patch: &Patch) -> Result<Patch, String> {
        for (k, &n) in patch {
            if !self.saved().contains_key(k) || n > u16::MAX as u32 || (k == "ref" && n > 1) {
                return Err(tr(
                    "草稿与当前内存设置不匹配。",
                    "The draft does not match the current memory settings.",
                )
                .into());
            }
        }
        let values = self.target(patch);
        self.checked(patch, &values, &self.choices(&values))
    }
    fn checked(
        &self,
        patch: &Patch,
        values: &Settings,
        choices: &Choices,
    ) -> Result<Patch, String> {
        let mut changes = Patch::new();
        for (key, &n) in patch {
            if !choices
                .get(key.as_str())
                .is_some_and(|seq| u16::try_from(n).is_ok_and(|n| seq.contains(&n)))
            {
                let name = mem::field_by_key(key)
                    .map(|f| labels::field(f.key))
                    .unwrap_or(key);
                return Err(tr(
                    &format!("当前配置不支持此选项（{name}）。"),
                    &format!("This option is unavailable for {name}."),
                )
                .into());
            }
            if u32::from(get(self.saved(), key)) != n {
                changes.insert(key.clone(), n);
            }
        }
        let (clock, rate, ratio) = (
            get(values, "ref"),
            get(values, "rate"),
            get(values, "ratio"),
        );
        if !mem::rates_for_ref(clock).is_some_and(|r| r.contains(&rate)) {
            return Err(tr(
                "请根据参考时钟选择速率上限。",
                "Choose a data rate limit that matches the reference clock.",
            )
            .into());
        }
        if get(values, "profile") == 1
            && ["profile", "rate", "ref", "ratio"]
                .iter()
                .any(|k| changes.contains_key(*k))
        {
            if !choices.get("ratio").is_some_and(|v| v.contains(&ratio)) {
                return Err(tr(
                    "请根据参考时钟和内存条额定速率选择倍率。",
                    "Choose a multiplier that fits the reference clock and rated speed.",
                )
                .into());
            }
            if rate > 0 && mem::multiplier_rate(clock, ratio) > rate {
                return Err(tr(
                    "目标速率超过速率上限。请降低倍率或调整速率上限。",
                    "The target speed exceeds the limit. Lower the multiplier or change the limit.",
                )
                .into());
            }
        }
        Ok(changes)
    }
    pub fn read(&self, path: &Path) -> Result<Patch, String> {
        let file = match fs::File::options().read(true).open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Patch::new()),
            Err(e) => return Err(e.to_string()),
        };
        let mut text = Vec::new();
        file.take(16385)
            .read_to_end(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() > 16384 {
            return Err(tr("内存草稿过大。", "The memory draft is too large.").into());
        }
        let mut saved: Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        if saved["source"] != self.identity() {
            return Err(tr(
                "设备或 BIOS 设置已变化。",
                "The device or BIOS settings have changed.",
            )
            .into());
        }
        let patch: Patch = serde_json::from_value(saved["changes"].take())
            .map_err(|_| tr("草稿中的设置必须是整数。", "Draft values must be integers."))?;
        self.validate(&patch)
    }
    pub fn save(&self, path: &Path, patch: &Patch) -> Result<(), String> {
        let changes = self.validate(patch)?;
        if changes.is_empty() {
            return match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            };
        }
        corepilot_protocol::store_json_atomic(
            path,
            &json!({"source":self.identity(),"changes":changes}),
        )
        .map_err(|e| e.to_string())
    }

    pub fn rate_difference(&self) -> Option<String> {
        let m = self.modules();
        let values = self.saved();
        let ratio = get(values, "ratio");
        if m.len() < 2 || ratio == 0 || get(values, "profile") != 1 {
            return None;
        }
        let reported = m[0]["mt"].as_u64()?;
        let target = mem::multiplier_rate(get(values, "ref"), ratio);
        if reported == 0
            || reported == target as u64
            || m.iter().any(|m| m["mt"].as_u64() != Some(reported))
        {
            return None;
        }
        let mut msg = tr(
            &format!("按 BIOS 保存的倍率推算，目标速率为 {target} MT/s，本次启动报告的配置速率为 {reported} MT/s。"),
            &format!("The saved BIOS multiplier gives a target of {target} MT/s. The system reported {reported} MT/s on this boot.")).to_owned();
        if target == 3200
            && reported == 2933
            && get(values, "sagv") == 0
            && get(values, "gear") == 1
            && matches!(get(values, "rate"), 0 | 3200)
            && m.iter()
                .all(|v| v["type"] == "DDR4" && v["rated_mt"].as_u64().is_some_and(|r| r >= 3200))
        {
            msg.push_str(tr("Intel 的动态调频表列出 DDR4-2933 配 Gear 1、DDR4-3200 配 Gear 2。手动选择 DDR4-3200 和 Gear 1 后，请在重启时核对配置速率。",
                " Intel’s dynamic frequency table lists DDR4-2933 with Gear 1 and DDR4-3200 with Gear 2. If you set DDR4-3200 with Gear 1 manually, check the configured speed after restarting."));
        }
        Some(msg)
    }
}

pub(super) fn rate_summary(values: &Settings) -> String {
    if get(values, "profile") != 1 {
        return tr(
            "速率由所选内存配置决定。",
            "The selected memory profile sets the speed.",
        )
        .into();
    }
    let ratio = get(values, "ratio");
    if ratio == 0 {
        return tr(
            "倍率为自动时，速率上限只限制最高速率。",
            "With an automatic multiplier, the limit sets only the maximum speed.",
        )
        .into();
    }
    let clock = get(values, "ref");
    let rate = mem::multiplier_rate(clock, ratio);
    let label = if clock == 0 { "133⅓" } else { "100" };
    tr(
        &format!("目标速率 {rate} MT/s（{label} MHz × {ratio}）。"),
        &format!("Target speed {rate} MT/s ({label} MHz × {ratio})."),
    )
    .into()
}

pub(super) enum Entry {
    Combo(adw::ComboRow),
    Spin(adw::SpinRow),
}
impl Entry {
    fn row(&self) -> &adw::ActionRow {
        match self {
            Entry::Combo(c) => c.upcast_ref(),
            Entry::Spin(s) => s.upcast_ref(),
        }
    }
}
pub(super) struct Editor {
    pub dialog: adw::Dialog,
    pub save: gtk::Button,
    note: gtk::Label,
    pub fields: BTreeMap<&'static str, Entry>,
    manual: Vec<adw::PreferencesGroup>,
    snapshot: Snapshot,
    initial: Patch,
    values: RefCell<Settings>,
    choices: RefCell<Choices>,
    busy: Cell<bool>,
}
impl Editor {
    pub fn new(
        snapshot: Snapshot,
        initial: Patch,
        commit: impl Fn(&Patch) -> Result<(), String> + 'static,
    ) -> Rc<Self> {
        let dialog = adw::Dialog::builder()
            .title(tr("内存草稿", "Memory draft"))
            .content_width(570)
            .content_height(710)
            .build();
        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        let cancel = gtk::Button::with_label(tr("取消", "Cancel"));
        let weak = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(d) = weak.upgrade() {
                d.close();
            }
        });
        header.pack_start(&cancel);
        let save = gtk::Button::with_label(tr("保存草稿", "Save draft"));
        save.set_css_classes(&["suggested-action"]);
        header.pack_end(&save);
        view.add_top_bar(&header);
        let (scroll, body) = scrolled_page();
        view.set_content(Some(&scroll));
        dialog.set_child(Some(&view));
        let note = gtk::Label::builder()
            .wrap(true)
            .xalign(0.)
            .css_classes(["dim-label"])
            .build();
        body.append(&note);
        let mut manual = Vec::new();
        let mut fields = BTreeMap::new();
        for (title, keys) in [
            (tr("频率与控制器", "Frequency and controller"), CLOCK),
            (tr("主时序", "Primary timings"), mem::PRIMARY),
            (tr("其他时序", "Other timings"), mem::SECONDARY),
        ] {
            let description = (keys == mem::PRIMARY).then_some(tr(
                "单位为时钟周期，0 表示自动。tRCD 和 tRP 共用一个值。",
                "Timings are in clock cycles. 0 means Auto. tRCD and tRP share one value.",
            ));
            let section = group(&body, title, description);
            for &key in keys {
                let Some(value) = snapshot.saved().get(key).and_then(number) else {
                    continue;
                };
                let entry = if CLOCK.contains(&key) || matches!(key, "nmode" | "trtp" | "twr") {
                    let row = adw::ComboRow::new();
                    row.set_list_factory(Some(&choice_factory(false)));
                    Entry::Combo(row)
                } else {
                    let row = adw::SpinRow::with_range(0., 65535., 1.);
                    row.set_numeric(true);
                    Entry::Spin(row)
                };
                let row = entry.row();
                row.set_title(labels::field(key));
                row.set_subtitle(&format!("BIOS    {}", labels::memory(key, value)));
                section.add(row);
                fields.insert(key, entry);
            }
            if keys != CLOCK {
                manual.push(section);
            }
        }
        let reset = button(tr("将草稿重置为 BIOS 当前值", "Reset draft to BIOS values"));
        reset.set_halign(gtk::Align::Center);
        body.append(&reset);
        let values = RefCell::new(snapshot.target(&initial));
        let e = Rc::new(Self {
            dialog,
            save,
            note,
            fields,
            manual,
            snapshot,
            initial,
            values,
            choices: RefCell::default(),
            busy: Cell::new(false),
        });
        for (&key, entry) in &e.fields {
            let weak = Rc::downgrade(&e);
            match entry {
                Entry::Combo(c) => {
                    c.connect_selected_notify(move |row| {
                        if let Some(e) = weak.upgrade()
                            && !e.busy.get()
                        {
                            let value = e
                                .choices
                                .borrow()
                                .get(key)
                                .and_then(|v| v.get(row.selected() as usize))
                                .copied();
                            if let Some(v) = value {
                                e.change(key, v);
                            }
                        }
                    });
                }
                Entry::Spin(s) => {
                    s.connect_value_notify(move |row| {
                        if let Some(e) = weak.upgrade()
                            && !e.busy.get()
                        {
                            e.change(key, row.value() as u16);
                        }
                    });
                }
            }
        }
        let weak = Rc::downgrade(&e);
        reset.connect_clicked(move |_| {
            if let Some(e) = weak.upgrade() {
                e.values.replace(e.snapshot.saved().clone());
                e.show();
            }
        });
        let weak = Rc::downgrade(&e);
        e.save.connect_clicked(move |_| {
            if let Some(e) = weak.upgrade() {
                e.dialog.set_focus(None::<&gtk::Widget>);
                if let Some(patch) = e.update()
                    && e.save.is_sensitive()
                {
                    match commit(&patch) {
                        Ok(()) => {
                            e.dialog.close();
                        }
                        Err(msg) => e.note.set_text(&format!(
                            "{}{msg}",
                            tr("无法保存草稿。", "Could not save the draft. ")
                        )),
                    }
                }
            }
        });
        e.show();
        e
    }

    fn change(&self, key: &str, v: u16) {
        let mut values = self.values.borrow_mut();
        values.insert(key.into(), v.into());
        if key == "ref"
            && !mem::rates_for_ref(v).is_some_and(|rates| rates.contains(&get(&values, "rate")))
        {
            values.insert("rate".into(), 0.into());
        }
        drop(values);
        if matches!(key, "ref" | "profile") {
            self.show()
        } else {
            self.update();
        }
    }

    fn show(&self) {
        self.busy.set(true);
        let mut values = self.values.borrow_mut();
        let mut enabled = self.snapshot.choices(&values);
        let clock = get(&values, "ref");
        for (&key, entry) in &self.fields {
            entry.row().set_visible(enabled.contains_key(key));
            let Some(options) = enabled.get_mut(key) else {
                continue;
            };
            let mut v = get(&values, key);
            if !options.contains(&v) {
                if v == get(self.snapshot.saved(), key) {
                    options.push(v);
                } else {
                    v = 0;
                    values.insert(key.into(), v.into());
                }
            }
            match entry {
                Entry::Combo(c) => {
                    if key == "ratio" || self.choices.borrow().get(key) != Some(options) {
                        let model = gtk::StringList::new(&[]);
                        for &n in options.iter() {
                            let label = if key == "ratio" && n != 0 {
                                format!("×{n} · {} MT/s", mem::multiplier_rate(clock, n))
                            } else {
                                labels::memory(key, n)
                            };
                            model.append(&label);
                        }
                        c.set_model(Some(&model));
                    }
                    c.set_selected(options.iter().position(|&n| n == v).unwrap_or_default() as u32);
                }
                Entry::Spin(s) => {
                    s.adjustment()
                        .set_upper(f64::from(options.iter().copied().max().unwrap_or(0)));
                    s.set_value(f64::from(v));
                }
            }
        }
        for group in &self.manual {
            group.set_visible(get(&values, "profile") == 1);
        }
        drop(values);
        self.choices.replace(enabled);
        self.busy.set(false);
        self.update();
    }

    fn update(&self) -> Option<Patch> {
        let values = self.values.borrow();
        let patch = self
            .choices
            .borrow()
            .keys()
            .filter(|&&k| {
                self.fields.contains_key(k) && values.get(k) != self.snapshot.saved().get(k)
            })
            .map(|&key| (key.to_owned(), u32::from(get(&values, key))))
            .collect();
        let patch = match self.snapshot.validate(&patch) {
            Ok(v) => v,
            Err(msg) => {
                self.note.set_text(&msg);
                self.save.set_sensitive(false);
                return None;
            }
        };
        self.save
            .set_sensitive(!self.initial.is_empty() || !patch.is_empty());
        self.save
            .set_label(if !self.initial.is_empty() && patch.is_empty() {
                tr("清除草稿", "Clear draft")
            } else {
                tr("保存草稿", "Save draft")
            });
        let mut note = tr(
            "草稿仅用于导出 RU 指引。",
            "The draft is only used to generate the RU guide.",
        )
        .to_owned();
        if get(&values, "profile") == 1 {
            note.push(' ');
            note.push_str(&rate_summary(&values));
        } else {
            note.push_str(tr(
                "选择自定义配置可调整倍率和时序。",
                " Select Custom to edit the multiplier and timings.",
            ));
        }
        self.note.set_text(&note);
        Some(patch)
    }
}
