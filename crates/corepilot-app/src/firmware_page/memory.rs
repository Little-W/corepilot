// SPDX-License-Identifier: GPL-3.0-only
//! Expandable BIOS readings and local draft actions.

use super::draft::{self, Editor, Patch, Snapshot, get, number};
use super::{Notify, Settings, button, guide, hbox, labels, make_label};
use adw::prelude::*;
use corepilot_client::i18n::tr;
use corepilot_hw::memory_ifr as mem;
use gtk4::{self as gtk, gio, glib};
use libadwaita as adw;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(super) struct Memory {
    pub group: adw::PreferencesGroup,
    pub edit: gtk::Button,
    pub export: gtk::Button,
    pub editor: RefCell<Option<Rc<Editor>>>,
    parent: glib::WeakRef<adw::ApplicationWindow>,
    notify: Notify,
    monitor: Cell<bool>,
    rows: RefCell<Vec<adw::ExpanderRow>>,
    snapshot: RefCell<Option<Snapshot>>,
    draft: RefCell<Patch>,
    valid: Cell<bool>,
    job: RefCell<Option<gio::Cancellable>>,
}

fn memory_row(key: &'static str, v: u16, target: Option<u32>) -> adw::ActionRow {
    let mut text = labels::memory(key, v);
    if let Some(t) = target {
        text.push_str(&format!("   →   {}", labels::memory(key, t as u16)));
    }
    let info = mem::field_by_key(key).unwrap();
    let row = adw::ActionRow::builder()
        .title(labels::field(key))
        .use_markup(false)
        .tooltip_text(format!("SaSetup · 0x{:03X} · {} B", info.offset, info.size))
        .build();
    row.add_suffix(&make_label(
        &text,
        &[
            "numeric",
            if target.is_some() {
                "accent"
            } else {
                "dim-label"
            },
        ],
    ));
    row
}

fn summary(v: &Settings, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|&k| v.get(k).and_then(number).map(|n| labels::memory(k, n)))
        .collect::<Vec<_>>()
        .join("   ·   ")
}

impl Memory {
    pub fn new(win: &adw::ApplicationWindow, notify: Notify) -> Rc<Self> {
        let actions = hbox(6);
        let export = button(tr("导出 RU 指引", "Export RU guide"));
        let edit = button(tr("编辑草稿", "Edit draft"));
        actions.append(&export);
        actions.append(&edit);
        let group = adw::PreferencesGroup::builder()
            .title(tr("BIOS 内存设置", "BIOS memory settings"))
            .header_suffix(&actions)
            .build();
        let s = Rc::new(Self {
            group,
            export,
            edit,
            parent: win.downgrade(),
            notify,
            editor: RefCell::default(),
            monitor: Cell::new(false),
            rows: RefCell::default(),
            snapshot: RefCell::default(),
            draft: RefCell::default(),
            valid: Cell::new(false),
            job: RefCell::default(),
        });
        let weak = Rc::downgrade(&s);
        s.edit.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.open_editor()
            }
        });
        let weak = Rc::downgrade(&s);
        s.export.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.start_guide(false)
            }
        });
        let weak = Rc::downgrade(&s);
        super::context_menu(
            &s.export,
            tr("预览 RU.EFI 指引", "Preview RU.EFI guide"),
            move || {
                if let Some(s) = weak.upgrade() {
                    s.start_guide(true)
                }
            },
        );
        let weak = Rc::downgrade(&s);
        s.group.connect_unmap(move |_| {
            if let Some(s) = weak.upgrade() {
                s.cancel_job()
            }
        });
        s
    }

    pub fn set_monitor_only(&self, enabled: bool) {
        self.monitor.set(enabled);
        self.edit.set_sensitive(!enabled);
        if enabled {
            self.close_editor();
        }
    }
    fn close_editor(&self) {
        let editor = self.editor.take();
        if let Some(e) = editor {
            e.dialog.force_close();
        }
    }
    pub fn load(&self, data: &Settings) {
        let snapshot = Snapshot::from_data(data);
        let changed = self.snapshot.borrow().as_ref() != snapshot.as_ref();
        if changed {
            self.close_editor();
        }
        let draft = snapshot.as_ref().and_then(|s| s.read(&draft::path()).ok());
        self.valid.set(draft.is_some());
        if self.job.borrow().is_some() && (changed || draft.as_ref() != Some(&*self.draft.borrow()))
        {
            self.cancel_job();
            (self.notify)(tr(
                "固件设置或草稿已变化，已取消导出。",
                "Export canceled because the firmware settings or draft changed.",
            ));
        }
        self.draft.replace(draft.unwrap_or_default());
        self.edit.set_visible(snapshot.is_some());
        self.export.set_visible(snapshot.is_some());
        self.snapshot.replace(snapshot);
        self.enable_guide();
        let open = self
            .rows
            .take()
            .into_iter()
            .filter_map(|r| {
                self.group.remove(&r);
                r.is_expanded().then(|| r.title())
            })
            .collect::<Vec<_>>();
        let snap = self.snapshot.borrow();
        let Some(s) = snap.as_ref() else {
            self.group.set_visible(
                data.get("fw_info")
                    .and_then(Value::as_object)
                    .is_some_and(|i| !i.is_empty())
                    && !labels::MEMORY_FIELDS
                        .iter()
                        .any(|&k| data.get(k).is_some_and(|v| !v.is_null())),
            );
            self.group.set_tooltip_text(None);
            let msg = data
                .get("fw_ifr")
                .and_then(|s| s.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(tr(
                    "尚未读取 BIOS 内存设置。",
                    "BIOS memory settings have not been read yet.",
                ));
            self.group.set_description(Some(labels::message(msg)));
            return;
        };
        self.group.set_visible(true);
        let mut text = tr(
            "以下数值来自 BIOS 的 SaSetup 变量。保存草稿后，可导出字节偏移、原值和目标值，在 RU.EFI 中核对并修改。",
            "These values come from the SaSetup variable. Save a draft to export byte offsets, original values and targets for use in RU.EFI.",
        ).to_owned();
        if let Some(msg) = s.rate_difference() {
            text.push('\n');
            text.push_str(&msg);
        }
        if !self.valid.get() {
            text.push_str(tr(
                " 草稿与当前设置不匹配或无法读取。",
                " The draft does not match these settings or could not be read.",
            ));
        }
        self.group.set_description(Some(&text));
        let product = s.info()["product"].as_str().unwrap_or_default();
        self.group
            .set_tooltip_text(Some(&format!("SaSetup · {product}")));
        let draft = self.draft.borrow();
        let tooltip = if draft.is_empty() {
            tr(
                "导出当前设置和可选值",
                "Export current settings and options",
            )
        } else {
            tr(
                "导出当前设置、可选值和草稿改动",
                "Export current settings, options and draft changes",
            )
        };
        self.export.set_tooltip_text(Some(&format!(
            "{tooltip}\n{}",
            tr(
                "右键或长按可预览指引",
                "Right-click or hold to preview the guide"
            )
        )));
        let v = s.saved();
        let section = |title: &str, icon: &str, keys: &[&'static str], subtitle: &str| {
            let exp = adw::ExpanderRow::builder()
                .title(title)
                .subtitle(subtitle)
                .use_markup(false)
                .build();
            exp.add_prefix(&gtk::Image::from_icon_name(icon));
            for &k in keys {
                if let Some(n) = v.get(k).and_then(number) {
                    exp.add_row(&memory_row(k, n, None));
                }
            }
            self.group.add(&exp);
            self.rows.borrow_mut().push(exp.clone());
            exp
        };
        let clock = section(
            tr("频率与控制器", "Frequency and controller"),
            "power-profile-performance-symbolic",
            &["profile", "ref", "rate", "ratio", "gear", "sagv", "voltage"],
            &summary(
                v,
                &[
                    "profile",
                    "ref",
                    if v.contains_key("gear") {
                        "gear"
                    } else {
                        "sagv"
                    },
                ],
            ),
        );
        for (i, point) in s.points().iter().filter_map(Value::as_object).enumerate() {
            let row = adw::ActionRow::builder()
                .title(format!("{} {}", tr("性能点", "Performance point"), i + 1))
                .subtitle(summary(point, &["rate", "gear"]))
                .build();
            if usize::from(get(v, "sagv")) == i + 1 {
                row.add_suffix(&make_label(tr("固定", "Fixed"), &["accent"]));
            }
            clock.add_row(&row);
        }
        let timing = if get(v, "profile") != 1 {
            tr("由 BIOS 设置", "Set by the BIOS").into()
        } else if mem::PRIMARY.iter().any(|k| get(v, k) > 0) {
            summary(v, mem::PRIMARY)
        } else {
            tr("自动", "Auto").into()
        };
        section(
            tr("主时序", "Primary timings"),
            "alarm-symbolic",
            mem::PRIMARY,
            &timing,
        );
        let mut other = mem::SECONDARY.to_vec();
        other.extend(["dynamic", "realtime", "fast_boot", "warm_test", "safe_mode"]);
        section(
            tr("其他时序与选项", "Other timings and options"),
            "preferences-system-symbolic",
            &other,
            tr(
                "刷新间隔、读写延迟和启动选项",
                "Refresh interval, read and write delays, and boot options",
            ),
        );
        if !draft.is_empty() {
            let n = draft.len();
            let diff = section(
                tr("本地草稿", "Local draft"),
                "document-edit-symbolic",
                &[],
                &format!(
                    "{n} {}",
                    tr("项改动", if n == 1 { "change" } else { "changes" })
                ),
            );
            let mut lines = vec![format!(
                "{product} · BIOS {} · {}",
                s.info()["bios"].as_str().unwrap_or_default(),
                tr("内存草稿", "Memory draft")
            )];
            for f in mem::FIELDS {
                if let Some(&target) = draft.get(f.key) {
                    let now = get(v, f.key);
                    diff.add_row(&memory_row(f.key, now, Some(target)));
                    lines.push(format!(
                        "{}    {} → {}",
                        labels::field(f.key),
                        labels::memory(f.key, now),
                        labels::memory(f.key, target as u16)
                    ));
                }
            }
            let row = adw::ActionRow::builder()
                .title(tr("草稿内容", "Draft details"))
                .build();
            let copy = button(tr("复制清单", "Copy list"));
            let notify = self.notify.clone();
            copy.connect_clicked(move |b| {
                b.clipboard().set_text(&lines.join("\n"));
                notify(tr("已复制内存草稿。", "Memory draft copied."));
            });
            row.add_suffix(&copy);
            diff.add_row(&row);
        }
        for row in self.rows.borrow().iter() {
            row.set_expanded(open.contains(&row.title()));
        }
    }

    fn open_editor(self: &Rc<Self>) {
        if self.monitor.get() || self.editor.borrow().is_some() || self.group.root().is_none() {
            return;
        }
        let Some(win) = self.parent.upgrade() else {
            return;
        };
        let Some(s) = self.snapshot.borrow().clone() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let editor = Editor::new(s, self.draft.borrow().clone(), move |patch| {
            let msg = tr("请重新打开草稿。", "Reopen the draft.");
            let p = weak.upgrade().ok_or(msg)?;
            if p.monitor.get() || p.editor.borrow().is_none() {
                return Err(msg.into());
            }
            let snapshot = p.snapshot.borrow().clone().ok_or(msg)?;
            snapshot.save(&draft::path(), patch)?;
            p.load(&snapshot.data);
            (p.notify)(if patch.is_empty() {
                tr("已清除本地内存草稿。", "Memory draft cleared.")
            } else {
                tr("内存草稿已保存在本机。", "Memory draft saved locally.")
            });
            Ok(())
        });
        let weak = Rc::downgrade(self);
        editor.dialog.connect_closed(move |d| {
            if let Some(p) = weak.upgrade()
                && p.editor.borrow().as_ref().is_some_and(|e| e.dialog == *d)
            {
                p.editor.take();
            }
        });
        self.editor.replace(Some(editor.clone()));
        editor.dialog.present(Some(&win));
    }

    fn enable_guide(&self) {
        self.export
            .set_sensitive(self.valid.get() && self.job.borrow().is_none());
    }
    fn cancel_job(&self) {
        if let Some(cancel) = self.job.take() {
            cancel.cancel();
        }
        self.enable_guide();
    }

    fn start_guide(self: &Rc<Self>, preview: bool) {
        if self.job.borrow().is_some() || (!preview && !self.valid.get()) {
            return;
        }
        let Some(window) = self.parent.upgrade() else {
            return;
        };
        let Some(s) = self.snapshot.borrow().clone() else {
            return;
        };
        let patch = self.draft.borrow().clone();
        let cancel = gio::Cancellable::new();
        self.job.replace(Some(cancel.clone()));
        self.enable_guide();
        let weak = Rc::downgrade(self);
        let start = move |file: Option<gio::File>| {
            let Some(p) = weak.upgrade() else { return };
            if cancel.is_cancelled() {
                return;
            }
            if !preview && file.is_none() {
                p.cancel_job();
                return;
            }
            let weak = Rc::downgrade(&p);
            glib::spawn_future_local(async move {
                let job = gio::spawn_blocking(move || guide::generate(&s, &patch, !preview)).await;
                let Some(p) = weak.upgrade() else { return };
                if cancel.is_cancelled() {
                    return;
                }
                let result = job
                    .map_err(|_| {
                        tr(
                            "未能生成有效的 RU 指引。",
                            "Could not generate a valid RU guide.",
                        )
                        .to_owned()
                    })
                    .and_then(|v| v)
                    .and_then(|md| {
                        if let Some(file) = file {
                            let snapshot = p.snapshot.borrow();
                            let s = snapshot.as_ref().ok_or(tr(
                                "请重新读取固件设置。",
                                "Refresh the firmware settings.",
                            ))?;
                            guide::check(s, &p.draft.borrow())?;
                            file.replace_contents(
                                md.as_bytes(),
                                None,
                                false,
                                gio::FileCreateFlags::PRIVATE
                                    | gio::FileCreateFlags::REPLACE_DESTINATION,
                                Some(&cancel),
                            )
                            .map_err(|e| e.to_string())?;
                            let name = file.basename().unwrap_or_default();
                            (p.notify)(&format!(
                                "{}{}",
                                tr("已将 RU 指引导出到 ", "RU guide exported to "),
                                name.display()
                            ));
                        } else if let Some(win) = p.parent.upgrade() {
                            guide::preview(&win, md, p.notify.clone());
                        }
                        Ok(())
                    });
                p.cancel_job();
                if let Err(e) = result {
                    (p.notify)(&e);
                }
            });
        };
        if preview {
            start(None);
            return;
        }
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Markdown (*.md)"));
        filter.add_suffix("md");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dlg = gtk::FileDialog::builder()
            .title(tr("导出 RU 指引", "Export RU guide"))
            .initial_name("CorePilot-RU.md")
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let notify = self.notify.clone();
        let cancellation = self.job.borrow().clone();
        dlg.save(Some(&window), cancellation.as_ref(), move |result| {
            match result {
                Ok(file)
                    if file.is_native()
                        && file.path().is_some_and(|path| {
                            path.extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                        }) =>
                {
                    start(Some(file));
                    return;
                }
                Ok(_) => notify(tr("请选择本地 .md 文件。", "Choose a local .md file.")),
                Err(e)
                    if e.matches(gtk::DialogError::Cancelled)
                        || e.matches(gtk::DialogError::Dismissed)
                        || e.matches(gio::IOErrorEnum::Cancelled) => {}
                Err(e) => notify(&e.to_string()),
            }
            start(None);
        });
    }
}
