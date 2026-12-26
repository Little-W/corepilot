// SPDX-License-Identifier: GPL-3.0-only

mod diagnostics;
mod resources;
mod specs;

use crate::style::{
    PAGE_MARGIN, SECTION_GAP, add_kv_row, hbox, make_label, reading, scrolled_page, vbox,
};
use corepilot_client::i18n::{is_english, tr};
use gtk::{glib, pango};
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use specs::{Page, Rows, array};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Clone)]
pub struct DevicesPage {
    pub root: gtk::ScrolledWindow,
    view: Rc<View>,
}

struct View {
    root: glib::WeakRef<gtk::ScrolledWindow>,
    scroll: gtk::ScrolledWindow,
    switcher: adw::ToggleGroup,
    copy: gtk::Button,
    loading: adw::StatusPage,
    content: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    subtitle: gtk::Label,
    picker: Selector,
    thread: Selector,
    metrics: gtk::Box,
    cells: Vec<(gtk::Box, gtk::Label, gtk::Label)>,
    bars: gtk::Box,
    meters: Vec<gtk::ProgressBar>,
    diagnostics: Rc<diagnostics::Diagnostics>,
    table: Table,
    bios: adw::PreferencesGroup,
    profiles: gtk::Button,
    report: RefCell<Value>,
    live: RefCell<Value>,
    peaks: RefCell<BTreeMap<String, f64>>,
    choices: RefCell<BTreeMap<&'static str, String>>,
    thread_choice: Cell<Option<u64>>,
    page: RefCell<Page>,
    rendering: Cell<bool>,
    resource_binding: RefCell<Option<resources::Binding>>,
}

const TABS: &[(&str, &str, &str, &str)] = &[
    ("cpu", "处理器", "CPU", "power-profile-performance-symbolic"),
    ("caches", "缓存", "Cache", "view-grid-symbolic"),
    ("board", "主板", "Board", "computer-symbolic"),
    ("memory", "内存", "Memory", "drive-multidisk-symbolic"),
    ("graphics", "显卡", "GPU", "video-display-symbolic"),
    ("system", "系统", "System", "preferences-system-symbolic"),
    ("power", "电源", "Power", "battery-symbolic"),
];

impl DevicesPage {
    pub fn new(on_refresh: impl Fn() + 'static, on_open_bios_regs: impl Fn() + 'static) -> Self {
        let (scroll, body) = scrolled_page();
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .build();
        let layout = vbox(0);
        root.set_child(Some(&layout));
        let header = gtk::Box::builder()
            .spacing(6)
            .margin_start(PAGE_MARGIN)
            .margin_end(PAGE_MARGIN)
            .margin_top(10)
            .margin_bottom(4)
            .build();
        let switcher = adw::ToggleGroup::builder()
            .hexpand(true)
            .homogeneous(!is_english())
            .can_shrink(true)
            .valign(gtk::Align::Center)
            .build();
        for &(name, zh, en, _) in TABS {
            switcher.add(adw::Toggle::builder().name(name).label(tr(zh, en)).build());
        }
        switcher.set_active(0);
        header.append(&switcher);
        let refresh = action(
            "view-refresh-symbolic",
            tr("重新读取设备信息", "Refresh device information"),
        );
        let copy = action(
            "edit-copy-symbolic",
            tr("复制当前分类的参数", "Copy details for this tab"),
        );
        copy.set_sensitive(false);
        header.append(&refresh);
        header.append(&copy);
        layout.append(
            &adw::Clamp::builder()
                .maximum_size(960)
                .tightening_threshold(780)
                .child(&header)
                .build(),
        );
        layout.append(&scroll);

        let loading = adw::StatusPage::builder()
            .title(tr("正在读取设备信息", "Reading device information"))
            .icon_name("computer-symbolic")
            .build();
        body.append(&loading);
        let content = vbox(SECTION_GAP);
        content.set_visible(false);
        body.append(&content);
        let head = hbox(12);
        let icon = gtk::Image::builder()
            .pixel_size(26)
            .css_classes(["accent"])
            .build();
        head.append(&icon);
        let heading = vbox(3);
        heading.set_hexpand(true);
        let title = data_label(&["title-3"], 0.0, true);
        let subtitle = data_label(&["dim-label", "caption"], 0.0, true);
        heading.append(&title);
        heading.append(&subtitle);
        head.append(&heading);
        let picker = Selector::new(tr(
            "选择处理器分组、插槽或显卡",
            "Select a CPU group, slot or GPU",
        ));
        let thread = Selector::new(tr("选择逻辑处理器", "Select a logical CPU"));
        head.append(&picker.root);
        head.append(&thread.root);
        content.append(&head);

        let metrics = hbox(0);
        metrics.set_homogeneous(true);
        metrics.add_css_class("card");
        let cells = (0..4)
            .map(|_| {
                let column = vbox(6);
                column.set_margin_top(14);
                column.set_margin_bottom(14);
                let name = data_label(&["caption", "dim-label"], 0.5, false);
                let value = data_label(&["heading", "numeric", "accent"], 0.5, true);
                column.append(&name);
                column.append(&value);
                metrics.append(&column);
                (column, name, value)
            })
            .collect();
        content.append(&metrics);
        let bars = vbox(10);
        let meters = (0..2)
            .map(|_| {
                let meter = gtk::ProgressBar::builder().show_text(true).build();
                bars.append(&meter);
                meter
            })
            .collect();
        content.append(&bars);
        let diagnostics = diagnostics::Diagnostics::new();
        content.append(&diagnostics.root);
        let table = Table::new();
        content.append(&table.root);

        let bios = adw::PreferencesGroup::new();
        let jump = adw::ActionRow::builder()
            .title(tr("查看 BIOS 寄存器解析", "Inspect BIOS Registers"))
            .subtitle(tr(
                "查看 CFG Lock、OC Lock、RAPL、PCI、MCHBAR、SPI 写保护和 UEFI Setup 变量",
                "Inspect CFG Lock, OC Lock, RAPL, PCI, MCHBAR, SPI write protection and UEFI Setup variables",
            ))
            .activatable(true)
            .build();
        jump.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        jump.connect_activated(move |_| on_open_bios_regs());
        bios.add(&jump);
        bios.set_visible(false);
        body.append(&bios);
        let profiles = gtk::Button::builder()
            .label(tr("管理电源方案", "Manage power profiles"))
            .halign(gtk::Align::Start)
            .build();
        content.append(&profiles);

        let view = Rc::new(View {
            root: root.downgrade(),
            scroll,
            switcher,
            copy,
            loading,
            content,
            icon,
            title,
            subtitle,
            picker,
            thread,
            metrics,
            cells,
            bars,
            meters,
            diagnostics,
            table,
            bios,
            profiles,
            report: RefCell::default(),
            live: RefCell::default(),
            peaks: RefCell::default(),
            choices: RefCell::default(),
            thread_choice: Cell::default(),
            page: RefCell::default(),
            rendering: Cell::default(),
            resource_binding: RefCell::default(),
        });
        let weak = Rc::downgrade(&view);
        view.switcher.connect_active_notify(move |_| {
            if let Some(view) = weak.upgrade() {
                view.select_changed();
            }
        });
        let weak = Rc::downgrade(&view);
        view.picker.root.connect_selected_notify(move |_| {
            if let Some(view) = weak.upgrade().filter(|view| !view.rendering.get()) {
                if let Some(key) = view.picker.selected() {
                    view.choices.borrow_mut().insert(view.tab().0, key);
                }
                view.select_changed();
            }
        });
        let weak = Rc::downgrade(&view);
        view.thread.root.connect_selected_notify(move |_| {
            if let Some(view) = weak.upgrade().filter(|view| !view.rendering.get()) {
                view.thread_choice
                    .set(view.thread.selected().and_then(|id| id.parse().ok()));
                view.select_changed();
            }
        });
        let weak = Rc::downgrade(&view);
        view.diagnostics.connect_changed(move |specialized| {
            if let Some(view) = weak.upgrade() {
                view.table
                    .root
                    .set_visible(!specialized && !view.page.borrow().sections.is_empty());
                view.scroll.vadjustment().set_value(0.0);
            }
        });
        let weak = Rc::downgrade(&view);
        refresh.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.diagnostics.refresh();
                view.toast(tr(
                    "正在重新读取设备信息。",
                    "Refreshing device information.",
                ));
            }
            on_refresh();
        });
        let weak = Rc::downgrade(&view);
        view.copy.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.copy_page();
            }
        });
        let weak = Rc::downgrade(&view);
        view.profiles.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.go("profiles");
            }
        });
        let weak = Rc::downgrade(&view);
        root.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                view.render();
            }
        });
        let weak = Rc::downgrade(&view);
        root.connect_root_notify(move |root| {
            if let Some(view) = weak.upgrade() {
                if root.root().is_none() {
                    view.resource_binding.borrow_mut().take();
                } else {
                    let weak = Rc::downgrade(&view);
                    glib::idle_add_local_once(move || {
                        if let Some(view) = weak.upgrade() {
                            View::bind_resources(&view);
                        }
                    });
                }
            }
        });
        Self { root, view }
    }

    #[allow(dead_code)]
    pub fn select(&self, section: &str) {
        self.select_device(section, None);
    }

    pub fn select_device(&self, section: &str, pci: Option<&str>) {
        self.view.select(section, pci);
    }

    #[allow(dead_code)]
    pub fn sample(&self, sample: &Map<String, Value>) {
        *self.view.live.borrow_mut() = Value::Object(sample.clone());
        if self.root.is_mapped() && self.view.tab().0 == "cpu" {
            self.view.render();
        }
    }

    #[allow(dead_code)]
    pub fn set_monitor_only(&self, enabled: bool) {
        self.view.profiles.set_sensitive(!enabled);
    }

    #[allow(dead_code)]
    pub fn reset_peaks(&self) {
        self.view.peaks.borrow_mut().clear();
        if self.root.is_mapped() && self.view.tab().0 == "graphics" {
            self.view.render();
        }
    }

    pub fn feed(&self, report: &Map<String, Value>) {
        if let Some(cards) = report.get("graphics").and_then(Value::as_object) {
            let mut peaks = self.view.peaks.borrow_mut();
            for (pci, gpu) in cards {
                if let Some(temp) = gpu["temp"].as_f64() {
                    let peak = peaks.entry(pci.clone()).or_insert(temp);
                    *peak = peak.max(temp);
                }
            }
        }
        *self.view.report.borrow_mut() = Value::Object(report.clone());
        if let Some(binding) = self.view.resource_binding.borrow().as_ref() {
            binding.feed_gpus(report.get("graphics").and_then(Value::as_object));
        }
        if self.root.is_mapped() || !self.view.content.is_visible() {
            self.view.render();
        }
    }
}

impl View {
    fn tab(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        TABS.get(self.switcher.active() as usize)
            .copied()
            .unwrap_or(TABS[0])
    }

    fn select(&self, section: &str, pci: Option<&str>) {
        let Some(index) = TABS.iter().position(|entry| entry.0 == section) else {
            return;
        };
        if section == "graphics"
            && let Some(pci) = pci.and_then(resources::normalize_pci)
        {
            self.choices.borrow_mut().insert("graphics", pci);
        }
        if self.switcher.active() == index as u32 {
            self.select_changed();
        } else {
            self.switcher.set_active(index as u32);
        }
    }

    fn select_changed(&self) {
        self.render();
        self.scroll.vadjustment().set_value(0.0);
    }

    fn pick(&self, section: &'static str, entries: Vec<(String, String)>) -> Option<String> {
        let previous = self.choices.borrow().get(section).cloned();
        let key = self.picker.populate(entries, previous.as_deref());
        if let Some(ref key) = key {
            self.choices.borrow_mut().insert(section, key.clone());
        }
        key
    }

    fn render(&self) {
        let (section, _, _, icon) = self.tab();
        self.bios.set_visible(section == "board");
        let report = self.report.borrow();
        if report.as_object().is_none_or(Map::is_empty) {
            self.loading.set_visible(true);
            self.content.set_visible(false);
            self.copy.set_sensitive(false);
            return;
        }
        self.rendering.set(true);
        self.loading.set_visible(false);
        self.content.set_visible(true);
        self.copy.set_sensitive(true);
        self.profiles.set_visible(section == "power");
        self.icon.set_icon_name(Some(icon));
        let cpu = &report["cpu"];
        let board = &report["board"];
        let usage = &report["usage"];
        let mut selected_gpu = None;
        if section != "cpu" {
            self.thread.root.set_visible(false);
        }
        if !matches!(section, "cpu" | "memory" | "graphics") {
            self.picker.root.set_visible(false);
        }
        let page = match section {
            "cpu" => {
                let groups = array(&cpu["groups"]);
                let entries = groups
                    .iter()
                    .enumerate()
                    .map(|(i, _)| (i.to_string(), format!("{} {}", tr("分组", "Group"), i + 1)))
                    .collect();
                let group = self
                    .pick(section, entries)
                    .and_then(|id| id.parse::<usize>().ok())
                    .and_then(|idx| groups.get(idx))
                    .unwrap_or(&Value::Null);
                let entries =
                    std::iter::once((String::new(), tr("全部线程", "All threads").into()))
                        .chain(
                            array(&group["online"])
                                .iter()
                                .filter_map(Value::as_u64)
                                .map(|id| (id.to_string(), format!("CPU {id}"))),
                        )
                        .collect();
                let selected = self.thread_choice.get().map(|id| id.to_string());
                let thread = self
                    .thread
                    .populate(entries, selected.as_deref().or(Some("")))
                    .and_then(|key| key.parse().ok());
                self.thread_choice.set(thread);
                specs::processor(cpu, group, &self.live.borrow(), thread)
            }
            "caches" => specs::caches(cpu),
            "board" => specs::board(board, &report["system"]),
            "memory" => {
                let slots = specs::modules(board);
                let mut keys = Vec::new();
                let entries = slots
                    .iter()
                    .enumerate()
                    .map(|(i, slot)| {
                        let label = slot["slot"]
                            .as_str()
                            .or_else(|| slot["locator"].as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("{} {}", tr("插槽", "Slot"), i + 1));
                        let mut key = format!("{label}/{} /{}", slot["bank"], slot["array_handle"]);
                        if keys.contains(&key) {
                            key.push_str(&format!("/{i}"));
                        }
                        keys.push(key.clone());
                        let short = if label.chars().count() > 21 {
                            format!("{}…", label.chars().take(20).collect::<String>())
                        } else {
                            label
                        };
                        (key, short)
                    })
                    .collect();
                let slot = self
                    .pick(section, entries)
                    .and_then(|key| keys.iter().position(|k| k == &key))
                    .and_then(|index| slots.get(index))
                    .unwrap_or(&Value::Null);
                specs::memory(board, slot, usage, &report["firmware_memory"])
            }
            "graphics" => {
                let cards = report["graphics"].as_object();
                let mut entries = cards
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, (pci, _))| (pci.clone(), format!("GPU {i}")))
                    .collect::<Vec<_>>();
                let target = self.choices.borrow().get(section).cloned();
                if let Some(pci) = target.filter(|pci| !entries.iter().any(|(key, _)| key == pci)) {
                    entries.push((pci.clone(), tr("暂不可用", "Unavailable").into()));
                    self.pick(section, entries);
                    let explanation = if is_english() {
                        format!(
                            "GPU {pci} was not detected. Refresh device information to try again."
                        )
                    } else {
                        format!("未检测到 {pci}，可重新读取设备信息。")
                    };
                    Page::new(tr("显卡暂不可用", "GPU unavailable"), explanation)
                } else {
                    selected_gpu = self.pick(section, entries);
                    let gpu = selected_gpu
                        .as_ref()
                        .and_then(|pci| cards.and_then(|c| c.get(pci)))
                        .unwrap_or(&Value::Null);
                    let peak = selected_gpu
                        .as_ref()
                        .and_then(|pci| self.peaks.borrow().get(pci).copied());
                    specs::graphics(gpu, peak)
                }
            }
            "system" => specs::operating(&report["system"], usage),
            _ => specs::power(&report["power"]),
        };
        let bars = if section == "system" {
            specs::usage_bars(usage)
        } else {
            Vec::new()
        };
        self.bars.set_visible(!bars.is_empty());
        for (i, meter) in self.meters.iter().enumerate() {
            meter.set_visible(i < bars.len());
            if let Some((text, fraction)) = bars.get(i) {
                meter.set_fraction(*fraction);
                meter.set_text(Some(text));
            }
        }
        set(&self.title, &page.title);
        set(&self.subtitle, &page.subtitle);
        self.subtitle.set_visible(!page.subtitle.is_empty());
        self.metrics.set_visible(!page.metrics.is_empty());
        for (i, (column, name, value)) in self.cells.iter().enumerate() {
            column.set_visible(i < page.metrics.len());
            if let Some((key, text)) = page.metrics.get(i) {
                set(name, key);
                set(value, if text.is_empty() { "—" } else { text });
            }
        }
        self.diagnostics
            .set_gpu(selected_gpu.as_deref(), report["graphics"].as_object());
        if !self.diagnostics.specialized() {
            self.table.show(&page.sections);
        }
        self.table
            .root
            .set_visible(!self.diagnostics.specialized() && !page.sections.is_empty());
        *self.page.borrow_mut() = page;
        self.rendering.set(false);
    }

    fn copy_page(&self) {
        let page = self.page.borrow();
        let text = if self.diagnostics.specialized() {
            let Some(details) = self.diagnostics.text() else {
                self.toast(tr("当前没有可复制的显卡详情。", "No GPU details to copy."));
                return;
            };
            format!(
                "{}\n{}\n{details}",
                page.title,
                self.diagnostics.pci().unwrap_or_default()
            )
        } else {
            page.text()
        };
        self.copy.clipboard().set_text(&text);
        let (_, zh, en, _) = self.tab();
        let message = if is_english() {
            format!("Copied {en} details.")
        } else {
            format!("已复制{zh}参数。")
        };
        self.toast(&message);
    }

    fn toast(&self, text: &str) {
        if let Some(overlay) = self
            .root
            .upgrade()
            .and_then(|root| root.ancestor(adw::ToastOverlay::static_type()))
            .and_downcast::<adw::ToastOverlay>()
        {
            overlay.add_toast(adw::Toast::new(text));
        }
    }

    fn stack(&self) -> Option<adw::ViewStack> {
        self.root
            .upgrade()?
            .ancestor(adw::ViewStack::static_type())
            .and_downcast()
    }

    fn go(&self, name: &str) {
        if let Some(stack) = self
            .stack()
            .filter(|stack| stack.child_by_name(name).is_some())
        {
            stack.set_visible_child_name(name);
            if let Some(split) = stack
                .ancestor(adw::OverlaySplitView::static_type())
                .and_downcast::<adw::OverlaySplitView>()
                && split.is_collapsed()
            {
                split.set_show_sidebar(false);
            }
        }
    }

    fn bind_resources(view: &Rc<Self>) {
        if view.resource_binding.borrow().is_some() {
            return;
        }
        let Some(resource_page) = view
            .stack()
            .and_then(|stack| stack.child_by_name("performance-page"))
        else {
            return;
        };
        let weak = Rc::downgrade(view);
        let binding = resources::Binding::new(&resource_page, move |section, pci| {
            if let Some(view) = weak.upgrade() {
                view.select(section, pci);
                view.go("devices");
            }
        });
        if let Some(binding) = &binding {
            binding.feed_gpus(view.report.borrow()["graphics"].as_object());
        }
        *view.resource_binding.borrow_mut() = binding;
    }
}

struct Selector {
    root: gtk::DropDown,
    entries: RefCell<Vec<(String, String)>>,
}

impl Selector {
    fn new(label: &str) -> Self {
        let root = gtk::DropDown::builder()
            .tooltip_text(label)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        root.update_property(&[gtk::accessible::Property::Label(label)]);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                let label = gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .max_width_chars(28)
                    .hexpand(true)
                    .build();
                let row = hbox(10);
                let slot = hbox(0);
                slot.set_width_request(16);
                let check = gtk::Image::builder()
                    .icon_name("object-select-symbolic")
                    .pixel_size(16)
                    .build();
                item.bind_property("selected", &check, "visible")
                    .sync_create()
                    .build();
                slot.append(&check);
                row.append(&label);
                row.append(&slot);
                item.set_child(Some(&row));
            }
        });
        factory.connect_bind(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>()
                && let Some(label) = item
                    .child()
                    .and_then(|child| child.first_child())
                    .and_downcast::<gtk::Label>()
                && let Some(text) = item.item().and_downcast::<gtk::StringObject>()
            {
                let text = text.string();
                label.set_text(&text);
                label.set_tooltip_text((text.chars().count() > 20).then_some(text.as_str()));
            }
        });
        root.set_list_factory(Some(&factory));
        Self {
            root,
            entries: RefCell::default(),
        }
    }

    fn selected(&self) -> Option<String> {
        self.entries
            .borrow()
            .get(self.root.selected() as usize)
            .map(|(key, _)| key.clone())
    }

    fn populate(&self, entries: Vec<(String, String)>, previous: Option<&str>) -> Option<String> {
        let current = self.selected();
        let previous = previous.or(current.as_deref());
        if *self.entries.borrow() != entries {
            let labels = entries
                .iter()
                .map(|(_, label)| label.as_str())
                .collect::<Vec<_>>();
            let model = gtk::StringList::new(&labels);
            self.root.set_enable_search(entries.len() > 10);
            *self.entries.borrow_mut() = entries;
            self.root.set_model(Some(&model));
        }
        let entries = self.entries.borrow();
        if !entries.is_empty() {
            self.root.set_selected(
                entries
                    .iter()
                    .position(|(key, _)| Some(key.as_str()) == previous)
                    .unwrap_or(0) as u32,
            );
        }
        self.root.set_visible(entries.len() > 1);
        drop(entries);
        self.selected()
    }
}

struct Table {
    root: gtk::Box,
    sections: RefCell<Vec<TableGroup>>,
}

struct TableGroup {
    group: adw::PreferencesGroup,
    rows: Vec<(adw::PreferencesRow, gtk::Label, gtk::Label)>,
}

impl Table {
    fn new() -> Self {
        Self {
            root: vbox(SECTION_GAP),
            sections: RefCell::default(),
        }
    }

    fn show(&self, sections: &[(String, Rows)]) {
        let mut groups = self.sections.borrow_mut();
        while groups.len() > sections.len() {
            if let Some(group) = groups.pop() {
                self.root.remove(&group.group);
            }
        }
        for (index, (title, rows)) in sections.iter().enumerate() {
            if index == groups.len() {
                let group = adw::PreferencesGroup::new();
                self.root.append(&group);
                groups.push(TableGroup {
                    group,
                    rows: Vec::new(),
                });
            }
            let part = &mut groups[index];
            if part.group.title() != title.as_str() {
                part.group.set_title(title);
            }
            while part.rows.len() > rows.len() {
                if let Some((row, _, _)) = part.rows.pop() {
                    part.group.remove(&row);
                }
            }
            for (i, (name, value)) in rows.iter().enumerate() {
                if i == part.rows.len() {
                    let (row, text) = add_kv_row(&part.group, name, value);
                    let key = row
                        .child()
                        .and_then(|w| w.first_child())
                        .and_downcast::<gtk::Label>()
                        .expect("add_kv_row creates a label for the row name");
                    part.rows.push((row, key, text));
                } else {
                    set(&part.rows[i].1, name);
                    set(&part.rows[i].2, value);
                }
            }
        }
    }
}

fn action(icon: &str, title: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(title)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    button
}

fn data_label(classes: &[&str], align: f32, selectable: bool) -> gtk::Label {
    let label = make_label("", classes);
    label.set_xalign(align);
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_selectable(selectable);
    if align == 0.5 {
        label.set_justify(gtk::Justification::Center);
    }
    if selectable {
        reading(&label);
    }
    label
}

fn set(label: &gtk::Label, text: &str) {
    if label.text() != text {
        label.set_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "requires a GTK display"]
    fn devices_gtk_resource_navigation_and_page_actions() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let refreshes = Rc::new(Cell::new(0));
            let bios_opens = Rc::new(Cell::new(0));
            let page = DevicesPage::new(
                {
                    let refreshes = refreshes.clone();
                    move || refreshes.set(refreshes.get() + 1)
                },
                {
                    let bios_opens = bios_opens.clone();
                    move || bios_opens.set(bios_opens.get() + 1)
                },
            );
            let report = json!({
                "cpu":{"groups":[{"model":"CPU One","online":[0, 1]}]},
                "board":{"system":{"product":"Test board"},
                    "modules":[
                        {"slot":"A1","mib":8192,"controller":0,"channel":0,"part_number":"Module A"},
                        {"slot":"B1","mib":8192,"controller":1,"channel":0,"part_number":"Module B"}
                    ],
                    "memory_timing":{"channels":[
                        {"controller":1,"channel":0,"tcl":22,"trcd":22,"trp":22,"tras":52,"tcwl":20},
                        {"controller":0,"channel":0,"tcl":18,"trcd":19,"trp":19,"tras":42,"tcwl":16}
                    ]}
                },
                "graphics":{"0000:00:02.0":{"name":"GPU A","temp":42},"0000:01:00.0":{"name":"GPU B","temp":55}},
                "system":{"name":"Test OS"}, "usage":{"total":4096,"used":1024},
                "power":{"fans":[{"name":"CPU Fan","rpm":2500}]}
            });
            page.feed(report.as_object().unwrap());

            let builder = gtk::Builder::from_string(
                r#"<interface>
                  <object class="GtkBox" id="resources">
                    <child><object class="GtkStack" id="page_stack"/></child>
                    <child><object class="AdwBin" id="info_bar"/></child>
                  </object>
                  <object class="GtkBox" id="PerformancePageCpu">
                    <child><object class="GtkLabel" id="cpu_name"><property name="label">CPU name</property></object></child>
                  </object>
                  <object class="GtkBox" id="PerformancePageGpu">
                    <child><object class="GtkLabel" id="device_name"><property name="label">GPU name</property></object></child>
                  </object>
                  <object class="GtkBox" id="PerformancePageMemory">
                    <child><object class="GtkLabel" id="total_ram"><property name="label">Memory total</property></object></child>
                  </object>
                  <object class="GtkBox" id="PerformancePageBattery">
                    <child><object class="GtkLabel" id="title_battery_model"><property name="label">Battery model</property></object></child>
                  </object>
                  <object class="GtkBox" id="PerformancePageFan">
                    <child><object class="GtkLabel" id="title_temp_name"><property name="label">Fan sensor</property></object></child>
                  </object>
                </interface>"#,
            );
            let resources = builder.object::<gtk::Box>("resources").unwrap();
            let resource_stack = builder.object::<gtk::Stack>("page_stack").unwrap();
            let cpu_resource = builder.object::<gtk::Box>("PerformancePageCpu").unwrap();
            let gpu_resource = builder.object::<gtk::Box>("PerformancePageGpu").unwrap();
            resource_stack.add_named(&cpu_resource, Some("cpu"));
            resource_stack.add_named(&gpu_resource, Some("gpu-0000:01:00.0"));
            let resource_routes = [
                ("PerformancePageMemory", "memory", "memory"),
                ("PerformancePageBattery", "battery-0-BAT0", "power"),
                ("PerformancePageFan", "fan-0", "power"),
            ];
            for (id, key, _) in resource_routes {
                let resource = builder.object::<gtk::Box>(id).unwrap();
                resource_stack.add_named(&resource, Some(key));
            }

            let stack = adw::ViewStack::new();
            stack.add_named(&resources, Some("performance-page"));
            stack.add_named(&page.root, Some("devices"));
            stack.add_named(&vbox(0), Some("profiles"));
            let window = gtk::Window::builder()
                .child(&stack)
                .default_width(800)
                .default_height(700)
                .build();
            window.present();
            let context = glib::MainContext::default();
            while page.view.resource_binding.borrow().is_none() && context.pending() {
                context.iteration(false);
            }
            let cpu_link = cpu_resource
                .last_child()
                .and_downcast::<gtk::Button>()
                .unwrap();
            assert!(
                !builder
                    .object::<gtk::Label>("cpu_name")
                    .unwrap()
                    .is_visible()
            );
            cpu_link.emit_clicked();
            assert_eq!(stack.visible_child_name().as_deref(), Some("devices"));
            assert_eq!(page.view.title.text(), "CPU One");
            assert_eq!(page.view.switcher.n_toggles(), 7);
            let sample = json!({"mhz":2500,"threads":[{"id":1,"mhz":1800}]});
            page.sample(sample.as_object().unwrap());
            page.view.thread.root.set_selected(2);
            assert_eq!(page.view.cells[0].2.text(), "1800 MHz");

            page.select("memory");
            let first = page.view.page.borrow().text();
            assert!(first.contains("Module A") && first.contains("18-19-19-42"));
            assert!(!first.contains("Module B") && !first.contains("22-22-22-52"));
            page.view.picker.root.set_selected(1);
            let second = page.view.page.borrow().text();
            assert!(second.contains("Module B") && second.contains("22-22-22-52"));
            assert!(!second.contains("Module A") && !second.contains("18-19-19-42"));
            page.feed(report.as_object().unwrap());
            assert_eq!(page.view.page.borrow().text(), second);

            page.select("board");
            assert_eq!(page.view.title.text(), "Test board");
            let bios_button = page.view.bios.first_child().unwrap();
            fn find_bios(widget: &gtk::Widget) -> Option<adw::ActionRow> {
                if let Ok(row) = widget.clone().downcast::<adw::ActionRow>() {
                    return Some(row);
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    if let Some(row) = find_bios(&widget) {
                        return Some(row);
                    }
                    child = widget.next_sibling();
                }
                None
            }
            find_bios(&bios_button)
                .unwrap()
                .emit_by_name::<()>("activated", &[]);
            assert_eq!(bios_opens.get(), 1);

            stack.set_visible_child_name("performance-page");
            resource_stack.set_visible_child_name("gpu-0000:01:00.0");
            assert!(cpu_link.parent().is_none());
            let gpu_link = gpu_resource
                .last_child()
                .and_downcast::<gtk::Button>()
                .unwrap();
            assert_eq!(gpu_link.tooltip_text().as_deref(), Some("0000:01:00.0"));
            gpu_link.emit_clicked();
            assert_eq!(page.view.title.text(), "GPU B");
            assert!(page.view.page.borrow().text().contains("55 °C"));
            page.reset_peaks();
            assert!(!page.view.page.borrow().sections.iter().any(|(_, rows)| {
                rows.iter()
                    .any(|(key, _)| key == tr("本次最高温度", "Peak temperature this session"))
            }));
            for (id, key, section) in resource_routes {
                stack.set_visible_child_name("performance-page");
                resource_stack.set_visible_child_name(key);
                let resource = builder.object::<gtk::Box>(id).unwrap();
                assert_eq!(
                    resource.first_child().unwrap().is_visible(),
                    section == "power"
                );
                resource
                    .last_child()
                    .and_downcast::<gtk::Button>()
                    .unwrap()
                    .emit_clicked();
                assert_eq!(stack.visible_child_name().as_deref(), Some("devices"));
                assert_eq!(page.view.tab().0, section);
            }
            assert!(page.view.page.borrow().text().contains("2500 RPM"));
            page.set_monitor_only(true);
            assert!(!page.view.profiles.is_sensitive());
            page.set_monitor_only(false);
            page.view.profiles.emit_clicked();
            assert_eq!(stack.visible_child_name().as_deref(), Some("profiles"));

            let header = page
                .root
                .child()
                .and_downcast::<gtk::Viewport>()
                .unwrap()
                .child()
                .and_downcast::<gtk::Box>()
                .unwrap()
                .first_child()
                .and_downcast::<adw::Clamp>()
                .unwrap()
                .child()
                .and_downcast::<gtk::Box>()
                .unwrap();
            header
                .first_child()
                .unwrap()
                .next_sibling()
                .and_downcast::<gtk::Button>()
                .unwrap()
                .emit_clicked();
            assert_eq!(refreshes.get(), 1);
            window.close();
        });
    }
}
