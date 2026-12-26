// SPDX-License-Identifier: GPL-3.0-only
//! Read-only UEFI setup browser. The service only supplies local HII packages.
//! Imported files are parsed by the unprivileged desktop process.

use crate::style::*;
use corepilot_client::{i18n::tr, ru_guide::read_setup_forms};
use corepilot_hw::ifr::{self, Document};
use gtk4::{self as gtk, gio, glib, pango};
use libadwaita::{self as adw, prelude::*};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;

const PAGE: usize = 32;

struct Browser {
    source: gtk::Label,
    status: gtk::Label,
    content: gtk::Box,
    scroll: gtk::ScrolledWindow,
    find: gtk::SearchEntry,
    instructions: gtk::ToggleButton,
    prev: gtk::Button,
    next: gtk::Button,
    export: gtk::Button,
    load: gtk::Button,
    import: gtk::Button,
    page: Cell<usize>,
    doc: RefCell<Option<Document>>,
    matches: RefCell<Vec<usize>>,
}

fn details(text: &str) -> gtk::Label {
    let w = gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .selectable(true)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["caption", "monospace"])
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(14)
        .margin_end(14)
        .build();
    reading(&w);
    w
}

impl Browser {
    fn filter(&self) {
        let query = self.find.text().to_lowercase();
        let mut matches = self.matches.borrow_mut();
        matches.clear();
        if let Some(doc) = self.doc.borrow().as_ref() {
            if self.instructions.is_active() {
                matches.extend(
                    doc.instructions
                        .iter()
                        .enumerate()
                        .filter(|(_, op)| query.is_empty() || op.to_lowercase().contains(&query))
                        .map(|(i, _)| i),
                );
            } else {
                matches.extend(
                    doc.questions
                        .iter()
                        .enumerate()
                        .filter(|(_, q)| {
                            query.is_empty()
                                || q.compact().to_lowercase().contains(&query)
                                || q.detail.to_lowercase().contains(&query)
                        })
                        .map(|(i, _)| i),
                );
            }
        }
        drop(matches);
        self.display(0);
    }
    fn display(&self, page: usize) {
        let entries = self.matches.borrow();
        let pages = entries.len().div_ceil(PAGE);
        let page = page.min(pages.saturating_sub(1));
        self.page.set(page);
        self.prev.set_sensitive(page > 0);
        self.next.set_sensitive(page + 1 < pages);
        while let Some(w) = self.content.first_child() {
            self.content.remove(&w);
        }
        let doc = self.doc.borrow();
        let Some(doc) = doc.as_ref() else { return };
        let start = page * PAGE;
        let end = entries.len().min(start + PAGE);
        self.status.set_label(&format!(
            "{}–{} / {}",
            if end > 0 { start + 1 } else { 0 },
            end,
            entries.len()
        ));
        if self.instructions.is_active() {
            let text = entries[start..end]
                .iter()
                .map(|&i| doc.instructions[i].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            self.content.append(&details(&text));
        } else {
            let group = adw::PreferencesGroup::new();
            for &i in &entries[start..end] {
                let q = &doc.questions[i];
                let row = adw::ExpanderRow::builder()
                    .use_markup(false)
                    .title(&q.prompt)
                    .subtitle(format!("{}    ·    {}", q.address, q.form))
                    .build();
                let box_ = vbox(0);
                let mut info = q.detail.clone();
                if !q.choices.is_empty() {
                    info.push_str("\n");
                    info.push_str(&q.choices.join("    "));
                }
                box_.append(&details(&info));
                if q.end > q.start + 1 {
                    box_.append(&details(&doc.instructions[q.start + 1..q.end].join("\n")));
                }
                row.add_row(&box_);
                group.add(&row);
            }
            self.content.append(&group);
        }
        self.scroll.vadjustment().set_value(0.);
    }
    fn read(self: &Rc<Self>, path: Option<PathBuf>) {
        self.source
            .set_text(tr("正在读取 UEFI 表单…", "Reading UEFI forms…"));
        self.load.set_sensitive(false);
        self.import.set_sensitive(false);
        self.export.set_sensitive(false);
        let label = path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr("本机 BIOS", "Local BIOS").into());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || match path {
                Some(path) => (|| {
                    use std::os::unix::fs::OpenOptionsExt;
                    let f = std::fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
                        .open(path)
                        .map_err(|e| e.to_string())?;
                    if !f.metadata().is_ok_and(|m| m.is_file()) {
                        return Err(tr("请选择普通文件", "Select a regular file").into());
                    }
                    let mut bytes = Vec::new();
                    f.take(1 + ifr::MAX_INPUT as u64)
                        .read_to_end(&mut bytes)
                        .map_err(|e| e.to_string())?;
                    ifr::parse(&bytes)
                })(),
                None => read_setup_forms(),
            })
            .await
            .unwrap_or_else(|_| Err("IFR".into()));
            let Some(b) = weak.upgrade() else { return };
            b.load.set_sensitive(true);
            b.import.set_sensitive(true);
            match result {
                Ok(doc) => {
                    b.source.set_text(&format!(
                        "{label}   ·   {} {}   ·   {} {}   ·   {} {}   ·   {} {}   ·   {} {}",
                        doc.sets,
                        tr("个表单集", "form sets"),
                        doc.forms,
                        tr("张表单", "forms"),
                        doc.stores,
                        tr("个变量区", "stores"),
                        doc.questions.len(),
                        tr("个设置项", "questions"),
                        doc.instructions.len(),
                        tr("条指令", "instructions")
                    ));
                    b.doc.replace(Some(doc));
                    b.export.set_sensitive(true);
                    b.find.set_text("");
                    b.filter();
                }
                Err(e) => {
                    b.doc.replace(None);
                    b.filter();
                    b.status.set_text("");
                    b.source.set_text(&format!("{label} · {}", explain(&e)));
                }
            }
        });
    }
}

fn explain(error: &str) -> String {
    if corepilot_client::i18n::is_english() {
        return error.to_owned();
    }
    if let Some(addr) = error.strip_prefix("Invalid or truncated IFR @ ") {
        return format!("{addr} 处的 IFR 指令无效或不完整。");
    }
    match error {
        "Missing IFRExtractor verbose byte dump" => {
            "IFR 数据不完整。请打开包含原始指令字节的 IFRExtractor 详细文本。"
        }
        "Expected complete IFR form sets, HII packages or IFRExtractor verbose output" => {
            "未找到完整的 IFR 表单集。请选择 HII 包、Setup 模块或 IFRExtractor 详细文本。"
        }
        "IFR input limit (32 MiB)" => "请选择不超过 32 MiB 的文件。",
        "Unmatched IFR End" | "Unclosed IFR scope" | "Invalid FormSet scope" => {
            "IFR 指令的起止范围不匹配。"
        }
        "Invalid or truncated IFR" => "IFR 数据无效或不完整。",
        "Invalid HII string header" => "HII 字符串包的头部不完整。",
        "IFR line limit" | "IFR output limit" | "HII package limit" | "HII string limit" => {
            "表单或字符串超出了允许的大小。"
        }
        e if e.starts_with("Unsupported HII string block ") => {
            return format!(
                "暂不支持类型为 {} 的 HII 字符串块。",
                e.split_whitespace().last().unwrap_or_default()
            );
        }
        _ => error,
    }
    .to_owned()
}

pub fn open(parent: &gtk::Button) {
    let Some(win) = parent.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let dialog = adw::Dialog::builder()
        .title(tr("UEFI 表单与设置项", "UEFI forms and settings"))
        .content_width(900)
        .content_height(720)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let body = padded_box(12, 18);
    body.set_margin_top(6);
    let header = hbox(8);
    let load = gtk::Button::with_label(tr("读取本机 BIOS", "Read local BIOS"));
    let import = gtk::Button::with_label(tr("打开文件…", "Open file…"));
    let export = gtk::Button::with_label(tr("导出…", "Export…"));
    let (tabs, buttons) = segments(&[tr("设置项", "Settings"), tr("全部指令", "Instructions")]);
    header.append(&tabs);
    header.append(&spacer());
    header.append(&load);
    header.append(&import);
    header.append(&export);
    body.append(&header);
    let hint = make_label(
        tr(
            "可打开 IFRExtractor 详细文本、原始 IFR 表单集、Setup 模块、HII 包或支持的 BIOS 镜像。",
            "Open an IFRExtractor verbose dump, a raw IFR form set, a Setup module, HII packages or a supported BIOS image.",
        ),
        &["caption", "dim-label"],
    );
    hint.set_wrap(true);
    hint.set_xalign(0.);
    body.append(&hint);
    let source = make_label("", &["caption", "numeric"]);
    source.set_xalign(0.);
    source.set_wrap(true);
    source.set_wrap_mode(pango::WrapMode::WordChar);
    body.append(&source);
    let nav = hbox(8);
    let find = gtk::SearchEntry::builder()
        .hexpand(true)
        .placeholder_text(tr(
            "搜索表单、变量、偏移、选项或指令…",
            "Search form, store, offset, option or opcode…",
        ))
        .build();
    let prev = gtk::Button::from_icon_name("go-previous-symbolic");
    let next = gtk::Button::from_icon_name("go-next-symbolic");
    let status = make_label("", &["caption", "numeric"]);
    nav.append(&find);
    nav.append(&prev);
    nav.append(&status);
    nav.append(&next);
    body.append(&nav);
    let content = padded_box(8, 3);
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&content)
        .build();
    body.append(&scroll);
    toolbar.set_content(Some(&body));
    dialog.set_child(Some(&toolbar));
    let b = Rc::new(Browser {
        source,
        status,
        content,
        scroll,
        find,
        instructions: buttons[1].clone(),
        prev,
        next,
        export,
        load,
        import,
        page: Cell::new(0),
        doc: RefCell::default(),
        matches: RefCell::default(),
    });
    let weak = Rc::downgrade(&b);
    b.find.connect_search_changed(move |_| {
        if let Some(b) = weak.upgrade() {
            b.filter()
        }
    });
    let weak = Rc::downgrade(&b);
    b.instructions.connect_toggled(move |_| {
        if let Some(b) = weak.upgrade() {
            b.filter()
        }
    });
    let weak = Rc::downgrade(&b);
    b.prev.connect_clicked(move |_| {
        if let Some(b) = weak.upgrade() {
            b.display(b.page.get().saturating_sub(1))
        }
    });
    let weak = Rc::downgrade(&b);
    b.next.connect_clicked(move |_| {
        if let Some(b) = weak.upgrade() {
            b.display(b.page.get() + 1)
        }
    });
    let weak = Rc::downgrade(&b);
    b.load.connect_clicked(move |_| {
        if let Some(b) = weak.upgrade() {
            b.read(None)
        }
    });
    let weak = Rc::downgrade(&b);
    let window = win.downgrade();
    b.import.connect_clicked(move |_| {
        let weak = weak.clone();
        gtk::FileDialog::new().open(
            window.upgrade().as_ref(),
            gio::Cancellable::NONE,
            move |res| {
                if let Some(path) = res.ok().and_then(|f| f.path())
                    && let Some(b) = weak.upgrade()
                {
                    b.read(Some(path))
                }
            },
        );
    });
    let window = win.downgrade();
    let weak = Rc::downgrade(&b);
    b.export.connect_clicked(move |_| {
        let Some(b) = weak.upgrade() else { return };
        let all = b.instructions.is_active();
        let save = gtk::FileDialog::builder()
            .initial_name(if all { "IFR.txt" } else { "UEFI-Settings.txt" })
            .build();
        save.save(
            window.upgrade().as_ref(),
            gio::Cancellable::NONE,
            move |result| {
                let Ok(file) = result else { return };
                let doc = b.doc.borrow();
                let Some(doc) = doc.as_ref() else { return };
                let contents = if all {
                    doc.instructions.join("\n")
                } else {
                    doc.settings()
                };
                let source = b.source.clone();
                file.replace_contents_async(
                    contents,
                    None,
                    false,
                    gio::FileCreateFlags::REPLACE_DESTINATION,
                    gio::Cancellable::NONE,
                    move |r| {
                        if let Err((_, e)) = r {
                            source.set_text(&e.to_string())
                        }
                    },
                );
            },
        )
    });
    b.filter();
    dialog.present(Some(&win));
    b.read(None);
    dialog.connect_closed(move |_| {
        b.doc.replace(None);
    });
}
