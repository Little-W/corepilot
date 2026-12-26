// SPDX-License-Identifier: GPL-3.0-only
//! BIOS Register Parser & Viewer Page (MSR, PCI Config, MCHBAR/IMC MMIO, SPI, UEFI Setup Vars).

mod tuning;

use crate::style::{hbox, make_label, scrolled_page, vbox};
use corepilot_client::i18n::{is_english, tr};
use gtk4::prelude::*;
use gtk4::{self as gtk, pango};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn hex_number(text: &str) -> Option<u64> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    u64::from_str_radix(digits, 16).ok()
}

fn address_matches(address: &str, query: &str) -> bool {
    let Some(number) = hex_number(query) else {
        return address.to_ascii_lowercase().contains(query);
    };
    address
        .split(['/', '+'])
        .any(|part| hex_number(part.trim()) == Some(number))
}

#[derive(Clone)]
pub struct BiosRegsPage {
    pub root: gtk::ScrolledWindow,
    overview: gtk::Box,
    summary_flow: gtk::FlowBox,
    tuning: tuning::TuningGuide,
    groups_box: gtk::Box,
    status_lbl: gtk::Label,
    search_entry: gtk::SearchEntry,
    last_data: Rc<RefCell<Option<Map<String, Value>>>>,
}

impl BiosRegsPage {
    pub fn new(on_refresh: impl Fn() + 'static, on_toast: impl Fn(&str) + 'static) -> Self {
        let (root, body) = scrolled_page();

        // Top toolbar row: Search + Refresh + Copy JSON
        let bar = hbox(8);
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(tr(
                "搜索寄存器名、地址（如 0xE2 / 0x610）或字段…",
                "Search register name, address (e.g. 0xE2 / 0x610), or bitfield…",
            ))
            .hexpand(true)
            .build();
        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(tr("重新读取 BIOS 寄存器", "Refresh BIOS registers"))
            .build();
        let copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text(tr("复制完整 JSON 解析结果", "Copy full JSON dump"))
            .build();
        bar.append(&search_entry);
        let ifr = gtk::Button::with_label(tr("UEFI 表单 · IFR", "UEFI forms · IFR"));
        ifr.connect_clicked(crate::ifr_view::open);
        bar.append(&ifr);
        bar.append(&refresh_btn);
        bar.append(&copy_btn);
        body.append(&bar);

        let status_lbl = make_label(
            tr("正在读取 BIOS 寄存器…", "Reading BIOS registers…"),
            &["caption", "dim-label"],
        );
        status_lbl.set_xalign(0.0);
        body.append(&status_lbl);

        let overview = vbox(18);
        body.append(&overview);
        let summary_group = adw::PreferencesGroup::builder()
            .title(tr(
                "关键 BIOS 锁定位与固件状态总览",
                "Key BIOS Locks and Firmware Status",
            ))
            .build();
        let summary_flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(8)
            .row_spacing(8)
            .homogeneous(false)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        summary_group.add(&summary_flow);
        overview.append(&summary_group);
        let tuning = tuning::TuningGuide::new(&overview);

        let groups_box = vbox(18);
        body.append(&groups_box);

        let last_data: Rc<RefCell<Option<Map<String, Value>>>> = Rc::new(RefCell::new(None));
        let page = Self {
            root,
            overview,
            summary_flow,
            tuning,
            groups_box,
            status_lbl,
            search_entry: search_entry.clone(),
            last_data: last_data.clone(),
        };

        refresh_btn.connect_clicked(move |_| on_refresh());

        let copy_data = last_data.clone();
        let on_toast = Rc::new(on_toast);
        let copy_toast = on_toast.clone();
        copy_btn.connect_clicked(move |btn| {
            if let Some(ref data) = *copy_data.borrow()
                && let Ok(pretty) = serde_json::to_string_pretty(data)
            {
                let clipboard = btn.display().clipboard();
                clipboard.set_text(&pretty);
                copy_toast(tr(
                    "已复制 BIOS 寄存器解析 JSON。",
                    "Copied BIOS register JSON.",
                ));
            }
        });

        let page_search = page.clone();
        search_entry.connect_search_changed(move |_| {
            page_search.rerender_groups();
        });

        page
    }

    pub fn update(&self, data: &Map<String, Value>) {
        *self.last_data.borrow_mut() = Some(data.clone());
        let summary = data.get("summary").and_then(Value::as_object);
        self.render_summary(summary);
        self.tuning.update_registers(summary);
        self.rerender_groups();
    }

    /// Update detected tuning availability from the service's settings snapshot.
    pub fn update_settings(&self, settings: &Map<String, Value>) {
        self.tuning.update_settings(settings);
    }

    fn render_summary(&self, summary: Option<&Map<String, Value>>) {
        while let Some(child) = self.summary_flow.first_child() {
            self.summary_flow.remove(&child);
        }
        let Some(sum) = summary else { return };

        let mut add_pill = |title: &str, state: &str, css: &str| {
            let pill = hbox(6);
            pill.add_css_class("card");
            pill.set_margin_top(2);
            pill.set_margin_bottom(2);
            let inner = hbox(8);
            inner.set_margin_start(10);
            inner.set_margin_end(10);
            inner.set_margin_top(6);
            inner.set_margin_bottom(6);
            let t = make_label(title, &["caption", "dim-label"]);
            let v = make_label(state, &[css]);
            inner.append(&t);
            inner.append(&v);
            pill.append(&inner);
            self.summary_flow.insert(&pill, -1);
        };

        let lock_pill = |key: &str,
                         name: &str,
                         good_if_unlocked: bool,
                         add: &mut dyn FnMut(&str, &str, &str)| {
            if let Some(locked) = sum.get(key).and_then(Value::as_bool) {
                let text = if locked {
                    tr("已锁定", "Locked")
                } else {
                    tr("未锁定", "Unlocked")
                };
                let css = match (locked, good_if_unlocked) {
                    (false, true) => "badge-ok",
                    (true, true) => "badge-lock",
                    (true, false) => "badge-info",
                    (false, false) => "badge-warn",
                };
                add(name, text, css);
            }
        };

        if let Some(locked) = sum.get("cfg_lock").and_then(Value::as_bool) {
            add_pill(
                "CFG Lock (0xE2)",
                if locked {
                    tr("已锁定", "Locked")
                } else {
                    tr("未锁定", "Unlocked")
                },
                "badge-info",
            );
        }
        lock_pill("oc_lock", "OC Lock (0x194)", true, &mut add_pill);
        lock_pill("rapl_msr_lock", "RAPL MSR (0x610)", true, &mut add_pill);
        lock_pill("rapl_mmio_lock", "RAPL MMIO (0x59A0)", true, &mut add_pill);
        lock_pill("tcc_lock", "TCC Lock (0x1A2)", true, &mut add_pill);
        lock_pill("prochot_lock", "PROCHOT (0x1FC)", true, &mut add_pill);
        lock_pill(
            "bios_lock_enable",
            "SPI BIOS Lock (0xDC)",
            false,
            &mut add_pill,
        );
        lock_pill(
            "smm_bios_write_protect",
            "SMM_BWP (0xDC)",
            false,
            &mut add_pill,
        );

        if let Some(vmx) = sum.get("vmx_enabled").and_then(Value::as_bool) {
            add_pill(
                "VT-x (0x3A)",
                if vmx {
                    tr("已启用", "Enabled")
                } else {
                    tr("已关闭", "Disabled")
                },
                if vmx { "badge-ok" } else { "badge-warn" },
            );
        }
        if let Some(hwp) = sum.get("hwp_enabled").and_then(Value::as_bool) {
            add_pill(
                "Speed Shift HWP",
                if hwp {
                    tr("已启用", "Enabled")
                } else {
                    tr("已关闭", "Disabled")
                },
                if hwp { "badge-ok" } else { "badge-warn" },
            );
        }
        if let Some(ucode) = sum.get("microcode").and_then(Value::as_str) {
            add_pill(tr("微码版本", "Microcode"), ucode, "badge-info");
        }
    }

    fn rerender_groups(&self) {
        while let Some(child) = self.groups_box.first_child() {
            self.groups_box.remove(&child);
        }
        let guard = self.last_data.borrow();
        let Some(ref data) = *guard else { return };
        let Some(groups) = data.get("groups").and_then(Value::as_array) else {
            return;
        };
        let query = self
            .search_entry
            .text()
            .to_string()
            .trim()
            .to_ascii_lowercase();
        self.overview.set_visible(query.is_empty());
        let en = is_english();
        let mut total_regs = 0usize;
        let mut matched_regs = 0usize;

        for g in groups {
            let title = g
                .get(if en { "title_en" } else { "title_zh" })
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(regs) = g.get("registers").and_then(Value::as_array) else {
                continue;
            };
            total_regs += regs.len();
            let filtered: Vec<&Value> = regs
                .iter()
                .filter(|r| {
                    if query.is_empty()
                        || address_matches(
                            r.get("address").and_then(Value::as_str).unwrap_or(""),
                            &query,
                        )
                    {
                        return true;
                    }
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        r.get("name").and_then(Value::as_str).unwrap_or(""),
                        r.get("source").and_then(Value::as_str).unwrap_or(""),
                        r.get("raw").and_then(Value::as_str).unwrap_or(""),
                        r.get("summary_zh").and_then(Value::as_str).unwrap_or(""),
                        r.get("summary_en").and_then(Value::as_str).unwrap_or(""),
                        r.get("fields").map(|f| f.to_string()).unwrap_or_default(),
                    )
                    .to_ascii_lowercase();
                    hay.contains(&query)
                })
                .collect();
            if filtered.is_empty() {
                continue;
            }
            matched_regs += filtered.len();

            let group_widget = adw::PreferencesGroup::builder()
                .title(glib_escape(title))
                .build();
            for r in filtered {
                let name = r.get("name").and_then(Value::as_str).unwrap_or("");
                let source = r.get("source").and_then(Value::as_str).unwrap_or("");
                let addr = r.get("address").and_then(Value::as_str).unwrap_or("");
                let raw = r.get("raw").and_then(Value::as_str).unwrap_or("");
                let summary = r
                    .get(if en { "summary_en" } else { "summary_zh" })
                    .and_then(Value::as_str)
                    .unwrap_or("");

                let exp = adw::ExpanderRow::builder()
                    .title(glib_escape(name))
                    .subtitle(glib_escape(&format!("{source} {addr} · {summary}")))
                    .build();

                if let Some(locked) = r.get("locked").and_then(Value::as_bool) {
                    let badge = make_label(
                        if locked {
                            tr("锁定", "Locked")
                        } else {
                            tr("解锁", "Unlocked")
                        },
                        &[if locked { "badge-lock" } else { "badge-ok" }],
                    );
                    badge.set_valign(gtk::Align::Center);
                    exp.add_suffix(&badge);
                }

                let hex_lbl = make_label(raw, &["reg-hex"]);
                hex_lbl.set_valign(gtk::Align::Center);
                hex_lbl.set_selectable(true);
                exp.add_suffix(&hex_lbl);

                if let Some(fields) = r.get("fields").and_then(Value::as_array) {
                    for f in fields {
                        let bits = f.get("bits").and_then(Value::as_str).unwrap_or("");
                        let fname = f.get("name").and_then(Value::as_str).unwrap_or("");
                        let val = f.get("value").and_then(Value::as_str).unwrap_or("");
                        let meaning = f
                            .get(if en { "meaning_en" } else { "meaning_zh" })
                            .and_then(Value::as_str)
                            .unwrap_or("");

                        let frow = adw::PreferencesRow::builder().activatable(false).build();
                        let line = hbox(12);
                        line.set_margin_start(16);
                        line.set_margin_end(16);
                        line.set_margin_top(7);
                        line.set_margin_bottom(7);

                        let bits_lbl = make_label(&format!("[{bits}]"), &["reg-addr"]);
                        bits_lbl.set_width_request(76);
                        bits_lbl.set_xalign(0.0);

                        let col_mid = vbox(2);
                        col_mid.set_hexpand(true);
                        let n_lbl = make_label(fname, &[]);
                        n_lbl.set_xalign(0.0);
                        n_lbl.set_wrap(true);
                        n_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                        let m_lbl = make_label(meaning, &["caption", "dim-label"]);
                        m_lbl.set_xalign(0.0);
                        m_lbl.set_wrap(true);
                        m_lbl.set_wrap_mode(pango::WrapMode::WordChar);
                        col_mid.append(&n_lbl);
                        col_mid.append(&m_lbl);

                        let val_lbl = make_label(val, &["mono"]);
                        val_lbl.set_selectable(true);
                        val_lbl.set_xalign(1.0);
                        val_lbl.set_valign(gtk::Align::Center);

                        line.append(&bits_lbl);
                        line.append(&col_mid);
                        line.append(&val_lbl);
                        frow.set_child(Some(&line));
                        exp.add_row(&frow);
                    }
                }
                group_widget.add(&exp);
            }
            self.groups_box.append(&group_widget);
        }

        self.status_lbl.set_text(&if query.is_empty() {
            if en {
                format!(
                    "Parsed {total_regs} hardware BIOS registers (MSR / PCI / MCHBAR / IMC / UEFI)."
                )
            } else {
                format!("已解析 {total_regs} 项 BIOS 寄存器（MSR / PCI / MCHBAR / IMC / UEFI）。")
            }
        } else if en {
            format!("Showing {matched_regs} of {total_regs} registers matching “{query}”.")
        } else {
            format!("筛选结果：显示 {matched_regs} / {total_regs} 项寄存器。")
        });
    }
}

fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_search_recognizes_offsets_and_variable_hex_padding() {
        assert!(address_matches("0x0E2", "0xe2"));
        assert!(address_matches("0x0E2", "0X000E2"));
        assert!(address_matches("0x770 / 0x771 / 0x774", "0x0771"));
        assert!(address_matches("MCHBAR+0x59A0", "0x059a0"));
        assert!(address_matches("MCHBAR+0x59A0", "mchbar"));
        assert!(address_matches("0x610", "610"));
        assert!(!address_matches("0xE20", "0xe2"));
        assert!(!address_matches("0x610", "0x0"));
    }
}
