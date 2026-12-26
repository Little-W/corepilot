// SPDX-License-Identifier: GPL-3.0-only
//! Firmware preferences, local memory drafts and verified guide exports.

mod draft;
mod guide;
mod labels;
mod memory;

use crate::style::{choice_factory, hbox, make_label, scrolled_page};
use adw::prelude::*;
use corepilot_client::i18n::tr;
use gtk4::{self as gtk, pango};
use libadwaita as adw;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Settings = Map<String, Value>;
type Notify = Rc<dyn Fn(&str)>;

#[derive(Clone)]
pub struct FirmwarePage {
    pub root: gtk::ScrolledWindow,
    page: Rc<Page>,
}

struct Page {
    parent: gtk::glib::WeakRef<adw::ApplicationWindow>,
    board: gtk::Button,
    memory_details: gtk::Button,
    refresh: gtk::Button,
    memory: Rc<memory::Memory>,
    timing: adw::PreferencesGroup,
    readings: Vec<(&'static str, adw::ActionRow, gtk::Label)>,
    cooling: adw::PreferencesGroup,
    runtime: gtk::Label,
    battery: gtk::Label,
    fields: Vec<Field>,
    notice: gtk::Label,
    warning: gtk::Revealer,
    reset: gtk::Button,
    apply: gtk::Button,
    dialog: RefCell<Option<adw::AlertDialog>>,
    data: RefCell<Settings>,
    loading: Cell<bool>,
    monitor: Cell<bool>,
    write: Box<dyn Fn(Settings)>,
    notify: Notify,
}

struct Field {
    key: &'static str,
    row: adw::ComboRow,
    values: RefCell<Vec<Value>>,
}

fn label(text: &str, style: &str) -> gtk::Label {
    let w = make_label(text, &[style]);
    w.set_wrap(true);
    w.set_wrap_mode(pango::WrapMode::WordChar);
    w.set_xalign(0.);
    w.set_hexpand(true);
    w
}
fn button(text: &str) -> gtk::Button {
    gtk::Button::builder()
        .label(text)
        .valign(gtk::Align::Center)
        .build()
}
fn context_menu(button: &gtk::Button, title: &str, activate: impl Fn() + 'static) {
    use gtk::{gdk, gio, glib};
    let group = gio::SimpleActionGroup::new();
    let action = gio::SimpleAction::new("open", None);
    action.connect_activate(move |_, _| activate());
    group.add_action(&action);
    button.insert_action_group("firmware", Some(&group));
    let menu = gio::Menu::new();
    menu.append(Some(title), Some("firmware.open"));
    let popup = move |anchor: &gtk::Widget| {
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(anchor);
        popover.connect_closed(|p| p.unparent());
        popover.popup();
    };
    let show = popup.clone();
    let right = gtk::GestureClick::new();
    right.set_button(gdk::BUTTON_SECONDARY);
    right.connect_pressed(move |g, _, _, _| {
        if let Some(widget) = g.widget() {
            g.set_state(gtk::EventSequenceState::Claimed);
            show(&widget);
        }
    });
    button.add_controller(right);
    let show = popup.clone();
    let hold = gtk::GestureLongPress::new();
    hold.set_touch_only(true);
    hold.connect_pressed(move |g, _, _| {
        if let Some(widget) = g.widget() {
            g.set_state(gtk::EventSequenceState::Claimed);
            show(&widget);
        }
    });
    button.add_controller(hold);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |e, key, _, state| {
        if (key == gdk::Key::Menu
            || (key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK)))
            && let Some(widget) = e.widget()
        {
            popup(&widget);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    button.add_controller(keys);
}

fn group(body: &gtk::Box, title: &str, description: Option<&str>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    group.set_description(description);
    body.append(&group);
    group
}

impl FirmwarePage {
    pub fn new(
        win: adw::ApplicationWindow,
        on_write_fw: impl Fn(Settings) + 'static,
        on_notify: impl Fn(&str) + 'static,
        on_open_bios_regs: impl Fn() + 'static,
    ) -> Self {
        let notify: Notify = Rc::new(on_notify);
        let (root, body) = scrolled_page();
        let head = hbox(8);
        let board = button(tr("主板与 BIOS", "Motherboard and BIOS"));
        let memory_details = button(tr("内存详情", "Memory details"));
        let refresh = button(tr("重新读取", "Refresh"));
        refresh.set_halign(gtk::Align::End);
        refresh.set_hexpand(true);
        head.append(&board);
        head.append(&memory_details);
        head.append(&refresh);
        body.append(&head);

        let memory = memory::Memory::new(&win, notify.clone());
        body.append(&memory.group);
        let timing = group(
            &body,
            tr("Dell 内存设置（只读）", "Dell memory settings (read-only)"),
            None,
        );
        let readings = labels::MEMORY_FIELDS
            .iter()
            .map(|&key| {
                let row = adw::ActionRow::builder()
                    .title(labels::title(key))
                    .use_markup(false)
                    .build();
                let value = make_label("", &["numeric", "dim-label"]);
                row.add_suffix(&value);
                timing.add(&row);
                (key, row, value)
            })
            .collect();
        let mut fields = Vec::new();
        let mut add = |section: &adw::PreferencesGroup, key| {
            let row = adw::ComboRow::builder()
                .title(labels::title(key))
                .use_markup(false)
                .build();
            row.set_list_factory(Some(&choice_factory(false)));
            section.add(&row);
            fields.push(Field {
                row,
                key,
                values: RefCell::default(),
            });
        };
        let cooling = group(
            &body,
            tr("散热与游戏模式", "Cooling and G Mode"),
            Some(tr(
                "Alienware 平台驱动管理 G 模式。",
                "The Alienware platform driver controls G Mode.",
            )),
        );
        let runtime = label("", "accent");
        runtime.set_margin_top(10);
        cooling.add(&runtime);
        add(&cooling, "fw_thermal");

        let power = group(
            &body,
            tr("电池充电", "Battery charging"),
            Some(tr(
                "充电上下限至少相差 5 个百分点。",
                "Keep the charge thresholds at least 5 percentage points apart.",
            )),
        );
        let battery = label("", "accent");
        battery.set_margin_top(10);
        power.add(&battery);
        for k in ["fw_charge_mode", "fw_charge_start", "fw_charge_stop"] {
            add(&power, k);
        }
        let keyboard = group(&body, tr("键盘背光", "Keyboard backlight"), None);
        for k in ["fw_keyboard", "fw_timeout_ac", "fw_timeout_battery"] {
            add(&keyboard, k);
        }

        let notice = label("", "warning");
        let warning = gtk::Revealer::builder()
            .child(&notice)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .build();
        body.append(&warning);
        let foot = hbox(10);
        foot.append(&label(
            tr(
                "固件设置在重启后仍会保留。",
                "Firmware settings persist after restart.",
            ),
            "dim-label",
        ));
        let reset = button(tr("放弃更改", "Discard changes"));
        let apply = button(tr("确认固件更改", "Review changes"));
        apply.set_css_classes(&["suggested-action"]);
        foot.append(&reset);
        foot.append(&apply);
        body.append(&foot);

        board.set_tooltip_text(Some(tr(
            "右键或长按可打开 BIOS 寄存器（Ctrl+B）",
            "Right-click or hold for BIOS registers (Ctrl+B)",
        )));
        context_menu(
            &board,
            tr("BIOS 寄存器", "BIOS registers"),
            on_open_bios_regs,
        );

        let page = Rc::new(Page {
            parent: win.downgrade(),
            board,
            memory_details,
            refresh,
            memory,
            timing,
            readings,
            cooling,
            runtime,
            battery,
            fields,
            notice,
            warning,
            reset,
            apply,
            data: RefCell::default(),
            loading: Cell::new(false),
            monitor: Cell::new(false),
            dialog: RefCell::default(),
            write: Box::new(on_write_fw),
            notify,
        });
        for f in &page.fields {
            let weak = Rc::downgrade(&page);
            f.row.connect_selected_notify(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.update()
                }
            });
        }
        let weak = Rc::downgrade(&page);
        page.reset.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                let data = p.data.borrow().clone();
                p.load(&data);
            }
        });
        let weak = Rc::downgrade(&page);
        page.apply.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.confirm()
            }
        });
        page.load(&Settings::new());
        Self { root, page }
    }

    pub fn connect_navigation(
        &self,
        on_device: impl Fn(&str) + 'static,
        on_refresh: impl Fn() + 'static,
    ) {
        let open = Rc::new(on_device);
        for (b, key) in [
            (&self.page.board, "board"),
            (&self.page.memory_details, "memory"),
        ] {
            let open = open.clone();
            b.connect_clicked(move |_| open(key));
        }
        self.page.refresh.connect_clicked(move |_| on_refresh());
    }
    pub fn load(&self, data: &Settings) {
        self.page.load(data)
    }
    pub fn has_edits(&self) -> bool {
        !self.page.changes().is_ok_and(|v| v.is_empty())
    }
    pub fn set_monitor_only(&self, enabled: bool) {
        if self.page.monitor.replace(enabled) != enabled {
            self.page.memory.set_monitor_only(enabled);
            if enabled {
                self.page.dismiss();
            }
            self.page.update();
        }
    }
}

impl Page {
    fn dismiss(&self) {
        let dialog = self.dialog.take();
        if let Some(d) = dialog {
            d.force_close();
        }
    }

    fn load(&self, data: &Settings) {
        self.dismiss();
        self.data.replace(data.clone());
        self.memory.load(data);
        let info = data.get("fw_info").unwrap_or(&Value::Null);
        let unified = data.contains_key("dell_profile")
            && data
                .get("dell_profile_choices")
                .and_then(Value::as_array)
                .is_some_and(|v| v.iter().any(|s| s == "performance"));
        self.cooling.set_visible(!unified);
        self.runtime.set_text(&labels::cooling(info));
        self.battery.set_text(&labels::battery(info));
        self.loading.set(true);
        for field in &self.fields {
            let key = field.key;
            let current = data.get(key).unwrap_or(&Value::Null);
            let mut options = data
                .get("fw_options")
                .and_then(|v| v[key].as_array())
                .cloned()
                .unwrap_or_default();
            if current.is_null() || !options.contains(current) || (key == "fw_thermal" && unified) {
                options = vec![current.clone()];
            }
            let pos = options
                .iter()
                .position(|v| v == current)
                .unwrap_or_default();
            let model = gtk::StringList::new(&[]);
            for v in &options {
                model.append(&labels::describe(key, v));
            }
            field.values.replace(options);
            field.row.set_model(Some(&model));
            field.row.set_selected(pos as u32);
        }
        self.loading.set(false);
        for (key, row, value) in &self.readings {
            let v = data.get(*key).unwrap_or(&Value::Null);
            row.set_visible(!v.is_null());
            value.set_text(&labels::describe(key, v));
        }
        self.timing
            .set_visible(self.readings.iter().any(|(_, row, _)| row.get_visible()));
        self.update();
    }

    fn value(&self, key: &str) -> Option<Value> {
        let f = self.fields.iter().find(|f| f.key == key)?;
        f.values.borrow().get(f.row.selected() as usize).cloned()
    }
    fn changes(&self) -> Result<Settings, &'static str> {
        let mut patch = Settings::new();
        if self.monitor.get() {
            return Ok(patch);
        }
        let data = self.data.borrow();
        for f in &self.fields {
            if f.row.get_sensitive()
                && let Some(v) = self.value(f.key)
                && data.get(f.key) != Some(&v)
            {
                patch.insert(f.key.to_owned(), v);
            }
        }
        if patch.contains_key("fw_charge_start") || patch.contains_key("fw_charge_stop") {
            let start = self.value("fw_charge_start").and_then(|v| v.as_i64());
            let stop = self.value("fw_charge_stop").and_then(|v| v.as_i64());
            if !matches!((start,stop),(Some(a),Some(b)) if b.saturating_sub(a)>=5) {
                return Err(tr(
                    "停止充电的电量须比开始充电的电量至少高 5 个百分点。",
                    "The stop threshold must be at least 5 percentage points above the start threshold.",
                ));
            }
        }
        Ok(patch)
    }

    fn update(&self) {
        if self.loading.get() {
            return;
        }
        let custom = self
            .value("fw_charge_mode")
            .as_ref()
            .and_then(Value::as_str)
            == Some("Custom");
        for f in &self.fields {
            let threshold = matches!(f.key, "fw_charge_start" | "fw_charge_stop");
            f.row.set_sensitive(
                !self.monitor.get() && f.values.borrow().len() > 1 && (!threshold || custom),
            );
        }
        let data = self.data.borrow();
        let mut messages = data
            .get("fw_warnings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(labels::message)
            .collect::<Vec<_>>();
        if data.get("fw_pending_reboot").and_then(Value::as_bool) == Some(true) {
            messages.push(tr(
                "部分固件设置将在重新启动后生效。",
                "Some firmware changes take effect after restart.",
            ));
        }
        let changes = self.changes();
        if let Err(e) = &changes {
            messages.push(e);
        }
        self.warning.set_reveal_child(!messages.is_empty());
        self.notice.set_text(&messages.join("\n"));
        self.reset
            .set_sensitive(!changes.as_ref().is_ok_and(|p| p.is_empty()));
        self.apply
            .set_sensitive(changes.is_ok_and(|p| !p.is_empty()));
    }

    fn confirm(self: &Rc<Self>) {
        if self.dialog.borrow().is_some() || !self.apply.is_sensitive() {
            return;
        }
        let Some(win) = self.parent.upgrade() else {
            return;
        };
        let Ok(patch) = self.changes() else { return };
        if patch.is_empty() {
            return;
        }
        let data = self.data.borrow();
        let details = self
            .fields
            .iter()
            .filter_map(|f| {
                patch.get(f.key).map(|v| {
                    format!(
                        "{}    {}  →  {}",
                        labels::title(f.key),
                        labels::describe(f.key, &data[f.key]),
                        labels::describe(f.key, v)
                    )
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
        let dlg = adw::AlertDialog::builder()
            .heading(tr("确认更改 BIOS 设置", "Confirm BIOS changes"))
            .body(format!(
                "{}\n\n{details}",
                tr(
                    "以下设置将在重启后保留。",
                    "These settings will persist after restart."
                )
            ))
            .build();
        dlg.add_response("cancel", tr("取消", "Cancel"));
        dlg.add_response("apply", tr("确认写入", "Apply changes"));
        dlg.set_default_response(Some("cancel"));
        dlg.set_close_response("cancel");
        dlg.set_response_appearance("apply", adw::ResponseAppearance::Suggested);
        let weak = Rc::downgrade(self);
        dlg.connect_response(None, move |d, response| {
            let Some(p) = weak.upgrade() else { return };
            if p.dialog.borrow().as_ref() != Some(d) {
                return;
            }
            p.dialog.take();
            if response == "apply" && !p.monitor.get() && p.apply.root().is_some() {
                if p.apply.is_sensitive() && p.changes().as_ref() == Ok(&patch) {
                    (p.write)(patch.clone());
                } else {
                    (p.notify)(tr(
                        "固件设置已变化，请重新确认。",
                        "Firmware settings changed. Review them again.",
                    ));
                }
            }
        });
        self.dialog.replace(Some(dlg.clone()));
        dlg.present(Some(&win));
    }
}

#[cfg(test)]
mod tests;
