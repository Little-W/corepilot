// SPDX-License-Identifier: GPL-3.0-only
//! Dell WMI BIOS Attributes, BIOS Memory IFR Draft Editor, RU.EFI Guide, and BIOS Register Link.

use crate::style::{add_kv_row, hbox, scrolled_page, vbox};
use corepilot_client::i18n::tr;
use corepilot_client::ru_guide;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Clone)]
pub struct FirmwarePage {
    pub root: gtk::ScrolledWindow,
    settings: Rc<RefCell<Map<String, Value>>>,
    attrs_box: gtk::Box,
    memory_box: gtk::Box,
    on_write_fw: Rc<dyn Fn(Map<String, Value>)>,
}

impl FirmwarePage {
    pub fn new(
        win: adw::ApplicationWindow,
        on_write_fw: impl Fn(Map<String, Value>) + 'static,
        on_notify: impl Fn(&str) + 'static,
        on_open_bios_regs: impl Fn() + 'static,
    ) -> Self {
        let (root, body) = scrolled_page();
        let settings = Rc::new(RefCell::new(Map::new()));
        let on_write_fw = Rc::new(on_write_fw);
        let on_notify = Rc::new(on_notify);
        let on_open_bios_regs = Rc::new(on_open_bios_regs);

        // Quick action card for BIOS Registers + RU.EFI guide
        let quick_grp = adw::PreferencesGroup::builder()
            .title(tr("底层 BIOS 诊断与工具", "Low-Level BIOS Inspection & Tools"))
            .build();
        let bios_row = adw::ActionRow::builder()
            .title(tr("BIOS 寄存器只读解析", "BIOS Register Parser"))
            .subtitle(tr(
                "查看 CFG Lock、OC Lock、RAPL、PCI 主机桥、MCHBAR/IMC 时序寄存器及 SPI 写保护位",
                "Inspect CFG Lock, OC Lock, RAPL, PCI Host Bridge, MCHBAR/IMC timings & SPI BIOS_CNTL",
            ))
            .activatable(true)
            .build();
        bios_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        {
            let cb = on_open_bios_regs.clone();
            bios_row.connect_activated(move |_| cb());
        }
        quick_grp.add(&bios_row);

        let ru_row = adw::ActionRow::builder()
            .title(tr("核对本机 BIOS ROM 并生成 RU.EFI 指引", "Verify System BIOS ROM & Generate RU.EFI Guide"))
            .subtitle(tr(
                "通过系统服务只读校验 /dev/mtd1ro 闪存中的 SaSetup 变量偏移并生成操作说明",
                "Reads /dev/mtd1ro via system service to verify SaSetup offsets and render guide",
            ))
            .activatable(true)
            .build();
        ru_row.add_suffix(&gtk::Image::from_icon_name("document-properties-symbolic"));
        {
            let st_ru = settings.clone();
            let nt_ru = on_notify.clone();
            let win_ru = win.clone();
            ru_row.connect_activated(move |_| {
                let data = st_ru.borrow().clone();
                match ru_guide::request_guide(&data, &BTreeMap::new()) {
                    Ok(md) => show_guide_text(&win_ru, &md, nt_ru.clone()),
                    Err(e) => nt_ru(&e),
                }
            });
        }
        quick_grp.add(&ru_row);
        body.append(&quick_grp);

        let attrs_box = vbox(14);
        let memory_box = vbox(14);
        body.append(&attrs_box);
        body.append(&memory_box);

        Self {
            root,
            settings,
            attrs_box,
            memory_box,
            on_write_fw,
        }
    }

    pub fn load(&self, data: &Map<String, Value>) {
        *self.settings.borrow_mut() = data.clone();
        while let Some(c) = self.attrs_box.first_child() {
            self.attrs_box.remove(&c);
        }
        while let Some(c) = self.memory_box.first_child() {
            self.memory_box.remove(&c);
        }

        if let Some(opts) = data.get("fw_options").and_then(Value::as_object)
            && !opts.is_empty()
        {
            let grp = adw::PreferencesGroup::builder()
                .title(tr("Dell WMI 固件属性 (dell-wmi-sysman)", "Dell WMI Firmware Attributes"))
                .build();
            let mut keys: Vec<&String> = opts.keys().collect();
            keys.sort();
            for key in keys {
                let Some(val) = data.get(key) else { continue };
                let choices = opts.get(key).and_then(Value::as_array);
                if let Some(arr) = choices
                    && !arr.is_empty()
                {
                    let str_choices: Vec<String> = arr
                        .iter()
                        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                        .collect();
                    let cur_s = val.as_str().map(str::to_string).unwrap_or_else(|| val.to_string());
                    let refs: Vec<&str> = str_choices.iter().map(String::as_str).collect();
                    let row = adw::ComboRow::builder()
                        .title(key)
                        .model(&gtk::StringList::new(&refs))
                        .build();
                    if let Some(pos) = str_choices.iter().position(|c| c == &cur_s) {
                        row.set_selected(pos as u32);
                    }
                    let apply_btn = gtk::Button::with_label(tr("写入", "Write"));
                    apply_btn.set_valign(gtk::Align::Center);
                    let k_clone = key.clone();
                    let arr_clone = arr.clone();
                    let row_c = row.clone();
                    let wf = self.on_write_fw.clone();
                    apply_btn.connect_clicked(move |_| {
                        if let Some(chosen) = arr_clone.get(row_c.selected() as usize).cloned() {
                            let mut patch = Map::new();
                            patch.insert(k_clone.clone(), chosen);
                            wf(patch);
                        }
                    });
                    row.add_suffix(&apply_btn);
                    grp.add(&row);
                } else {
                    add_kv_row(&grp, key, &val.to_string());
                }
            }
            self.attrs_box.append(&grp);
        }

        if let Some(ifr) = data.get("fw_ifr").and_then(Value::as_object)
            && let Some(vals) = ifr.get("values").and_then(Value::as_object)
        {
            let mgrp = adw::PreferencesGroup::builder()
                .title(tr("UEFI SaSetup 内存固件变量", "UEFI SaSetup Memory Variables"))
                .build();
            let mut keys: Vec<&String> = vals.keys().collect();
            keys.sort();
            for k in keys {
                add_kv_row(&mgrp, k, &vals[k].to_string());
            }
            self.memory_box.append(&mgrp);
        }
    }
}

fn show_guide_text(win: &adw::ApplicationWindow, md: &str, on_notify: Rc<dyn Fn(&str)>) {
    let dlg = adw::Dialog::builder()
        .title(tr("RU.EFI 内存设置指引", "RU.EFI Memory Guide"))
        .content_width(740)
        .content_height(640)
        .build();
    let view = adw::ToolbarView::new();
    let hdr = adw::HeaderBar::new();
    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text(tr("复制指引文本", "Copy guide"))
        .build();
    let text_c = md.to_string();
    copy_btn.connect_clicked(move |b| {
        b.display().clipboard().set_text(&text_c);
        on_notify(tr("已复制 RU.EFI 操作指引。", "Copied RU.EFI guide."));
    });
    hdr.pack_end(&copy_btn);
    view.add_top_bar(&hdr);

    let tv = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(14)
        .bottom_margin(18)
        .left_margin(16)
        .right_margin(16)
        .build();
    tv.buffer().set_text(md);
    let sc = gtk::ScrolledWindow::builder().child(&tv).build();
    let _ = hbox(0);
    view.set_content(Some(&sc));
    dlg.set_child(Some(&view));
    dlg.present(Some(win));
}
