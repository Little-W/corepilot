// SPDX-License-Identifier: GPL-3.0-only

use super::super::{Table, set};
use super::presentation::{Section, TableData};
use crate::style::{SECTION_GAP, hbox, reading, vbox};
use corepilot_client::i18n::{is_english, tr};
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const PAGE_SIZE: usize = 12;

pub(super) struct DetailView {
    pub root: gtk::Box,
    groups: RefCell<Vec<Group>>,
}

enum Group {
    Fields {
        title: String,
        widget: Table,
        rows: Vec<(String, String)>,
    },
    Grid(Rc<PagedTable>),
    Note(gtk::Label),
}

impl DetailView {
    pub fn new() -> Self {
        Self {
            root: vbox(SECTION_GAP),
            groups: RefCell::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.groups.borrow().is_empty()
    }

    pub fn show(&self, sections: Vec<Section>) {
        let mut previous = std::mem::take(&mut *self.groups.borrow_mut());
        let mut groups = self.groups.borrow_mut();
        for section in sections {
            let group = if let Some(i) = previous.iter().position(|group| group.matches(&section)) {
                let mut group = previous.remove(i);
                group.update(section);
                group
            } else {
                let group = Group::new(section);
                self.root.append(group.widget());
                group
            };
            let previous = groups.last().map(Group::widget);
            if group.widget().prev_sibling().as_ref() != previous {
                self.root.reorder_child_after(group.widget(), previous);
            }
            groups.push(group);
        }
        for group in previous {
            self.root.remove(group.widget());
        }
    }

    pub fn text(&self) -> Option<String> {
        let text = self
            .groups
            .borrow()
            .iter()
            .filter_map(Group::text)
            .collect::<Vec<_>>()
            .join("\n\n");
        (!text.is_empty()).then_some(text)
    }
}

impl Group {
    fn new(section: Section) -> Self {
        match section {
            Section::Fields(title, rows) => {
                let widget = Table::new();
                widget.show(&[(title.clone(), rows.clone())]);
                Self::Fields {
                    title,
                    widget,
                    rows,
                }
            }
            Section::Grid(data) => Self::Grid(PagedTable::new(data)),
            Section::Note(text) => Self::Note(label(&text, true)),
        }
    }

    fn matches(&self, section: &Section) -> bool {
        match (self, section) {
            (Self::Fields { title, .. }, Section::Fields(other, _)) => title == other,
            (Self::Grid(table), Section::Grid(data)) => {
                table.title == data.title && table.headers == data.headers
            }
            (Self::Note(label), Section::Note(text)) => label.text() == *text,
            _ => false,
        }
    }

    fn update(&mut self, section: Section) {
        match (self, section) {
            (
                Self::Fields {
                    title,
                    widget,
                    rows,
                },
                Section::Fields(_, next),
            ) if *rows != next => {
                widget.show(&[(title.clone(), next.clone())]);
                *rows = next;
            }
            (Self::Grid(table), Section::Grid(data)) => table.set_rows(data.rows),
            _ => {}
        }
    }

    fn widget(&self) -> &gtk::Widget {
        match self {
            Self::Fields { widget, .. } => widget.root.upcast_ref(),
            Self::Grid(table) => table.root.upcast_ref(),
            Self::Note(widget) => widget.upcast_ref(),
        }
    }

    fn text(&self) -> Option<String> {
        match self {
            Self::Fields { title, rows, .. } => {
                let body = rows
                    .iter()
                    .map(|(key, value)| line([key.as_str(), value.as_str()]))
                    .collect::<Vec<_>>()
                    .join("\n");
                Some(format!("{title}\n{body}"))
            }
            Self::Grid(table) => table.text(),
            Self::Note(_) => None,
        }
    }
}

struct PagedTable {
    root: adw::PreferencesGroup,
    title: String,
    headers: Vec<&'static str>,
    search: Option<gtk::SearchEntry>,
    pager: gtk::Box,
    previous: gtk::Button,
    next: gtk::Button,
    position: gtk::Label,
    grid: gtk::Grid,
    rows: RefCell<Vec<Vec<String>>>,
    cells: RefCell<Vec<Vec<gtk::Label>>>,
    page: Cell<usize>,
}

impl PagedTable {
    fn new(data: TableData) -> Rc<Self> {
        let root = adw::PreferencesGroup::builder().title(&data.title).build();
        let content = vbox(6);
        root.add(&content);
        let search = data.search.then(|| {
            let entry = gtk::SearchEntry::builder()
                .placeholder_text(tr("按名称搜索", "Search by name"))
                .build();
            content.append(&entry);
            entry
        });
        let pager = hbox(6);
        let previous = gtk::Button::with_label(tr("上一页", "Previous"));
        let next = gtk::Button::with_label(tr("下一页", "Next"));
        let position = gtk::Label::builder().hexpand(true).build();
        pager.append(&previous);
        pager.append(&position);
        pager.append(&next);
        content.append(&pager);

        let grid = gtk::Grid::builder()
            .column_spacing(10)
            .row_spacing(8)
            .margin_start(12)
            .margin_end(12)
            .margin_top(10)
            .margin_bottom(10)
            .build();
        for (column, title) in data.headers.iter().enumerate() {
            let header = label(title, true);
            header.set_hexpand(data.expand.contains(&column));
            grid.attach(&header, column as i32, 0, 1, 1);
        }
        let separator = gtk::Separator::builder().hexpand(true).build();
        grid.attach(&separator, 0, 1, data.headers.len() as i32, 1);
        let card = vbox(0);
        card.add_css_class("card");
        card.append(&grid);
        content.append(&card);
        let table = Rc::new(Self {
            root,
            title: data.title,
            headers: data.headers,
            search,
            pager,
            previous,
            next,
            position,
            grid,
            rows: RefCell::new(data.rows),
            cells: RefCell::default(),
            page: Cell::default(),
        });
        if let Some(search) = &table.search {
            let weak = Rc::downgrade(&table);
            search.connect_notify_local(Some("text"), move |_, _| {
                if let Some(table) = weak.upgrade() {
                    table.page.set(0);
                    table.render();
                }
            });
        }
        let weak = Rc::downgrade(&table);
        table.previous.connect_clicked(move |_| {
            if let Some(table) = weak.upgrade() {
                table.page.set(table.page.get().saturating_sub(1));
                table.render();
            }
        });
        let weak = Rc::downgrade(&table);
        table.next.connect_clicked(move |_| {
            if let Some(table) = weak.upgrade() {
                table.page.set(table.page.get() + 1);
                table.render();
            }
        });
        table.render();
        table
    }

    fn set_rows(&self, rows: Vec<Vec<String>>) {
        if *self.rows.borrow() != rows {
            *self.rows.borrow_mut() = rows;
            self.render();
        }
    }

    fn query(&self) -> String {
        self.search
            .as_ref()
            .filter(|entry| entry.is_visible())
            .map(|entry| gtk::glib::casefold(entry.text().trim()).to_string())
            .unwrap_or_default()
    }

    fn matching<'a>(&self, rows: &'a [Vec<String>]) -> Vec<&'a Vec<String>> {
        let query = self.query();
        rows.iter()
            .filter(|row| query.is_empty() || gtk::glib::casefold(&row[0]).contains(&query))
            .collect()
    }

    fn render(&self) {
        let rows = self.rows.borrow();
        let paginated = rows.len() > PAGE_SIZE;
        self.pager.set_visible(paginated);
        if let Some(search) = &self.search {
            search.set_visible(paginated);
        }
        let matching = self.matching(&rows);
        let count = matching.len();
        let page = self.page.get().min(count.saturating_sub(1) / PAGE_SIZE);
        self.page.set(page);
        let first = page * PAGE_SIZE;
        let end = (first + PAGE_SIZE).min(count);
        let position = if count == 0 {
            tr("没有匹配的项目", "No matches").into()
        } else if is_english() {
            format!("{}–{end} of {count}", first + 1)
        } else {
            format!("第 {}–{end} 项，共 {count} 项", first + 1)
        };
        set(&self.position, &position);
        self.previous.set_sensitive(first > 0);
        self.next.set_sensitive(end < count);
        let mut cells = self.cells.borrow_mut();
        while cells.len() > end - first {
            if let Some(row) = cells.pop() {
                for cell in row {
                    self.grid.remove(&cell);
                }
            }
        }
        for (row, values) in matching[first..end].iter().enumerate() {
            if row == cells.len() {
                cells.push(
                    values
                        .iter()
                        .enumerate()
                        .map(|(column, text)| {
                            let cell = label(text, false);
                            self.grid.attach(&cell, column as i32, row as i32 + 2, 1, 1);
                            cell
                        })
                        .collect(),
                );
            } else {
                for (label, text) in cells[row].iter().zip(values.iter()) {
                    set(label, text);
                }
            }
        }
    }

    fn text(&self) -> Option<String> {
        let rows = self.rows.borrow();
        let visible = self.matching(&rows);
        if visible.is_empty() {
            return None;
        }
        let title = if self.query().is_empty() {
            self.title.clone()
        } else {
            let count = rows.len();
            let found = visible.len();
            let (suffix, replacement) = if is_english() {
                (format!(" ({count})"), format!(" ({found} matched)"))
            } else {
                (format!("（{count} 项）"), format!("（匹配 {found} 项）"))
            };
            format!(
                "{}{}",
                self.title.strip_suffix(&suffix).unwrap_or(&self.title),
                replacement
            )
        };
        let mut lines = vec![title, line(self.headers.iter().copied())];
        lines.extend(
            visible
                .iter()
                .map(|row| line(row.iter().map(String::as_str))),
        );
        Some(lines.join("\n"))
    }
}

fn line<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    values
        .into_iter()
        .map(|v| v.replace(['\t', '\r', '\n'], " "))
        .collect::<Vec<_>>()
        .join("\t")
}

fn label(text: &str, dim: bool) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .yalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .build();
    if dim {
        label.add_css_class("dim-label");
    }
    reading(&label);
    label
}

#[cfg(test)]
mod tests {
    use super::super::presentation;
    use super::*;

    #[test]
    #[ignore = "requires a GTK display"]
    fn device_details_gtk_tables_page_search_copy_and_keep_all_columns() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let viewer = DetailView::new();
            let fixture = |limit: usize| {
                let entries = |stem: &str| {
                    (0..limit)
                        .map(|i| (format!("{stem}{i:02}"), serde_json::Value::Bool(i % 2 == 0)))
                        .collect::<serde_json::Map<_, _>>()
                };
                serde_json::json!({"vulkan_instances":[{
                    "features":entries("feature"), "extensions":entries("extension"),
                }]})
            };
            viewer.show(presentation::sections("device_api_info", &fixture(25)));
            let table = |index| match &viewer.groups.borrow()[index] {
                Group::Grid(table) => table.clone(),
                _ => panic!("Expected a capability table"),
            };
            let first = table(0);
            let second = table(1);
            assert!(first.pager.is_visible() && second.pager.is_visible());
            assert_eq!(first.cells.borrow().len(), 12);
            first.next.emit_clicked();
            first.next.emit_clicked();
            assert_eq!(first.page.get(), 2);
            assert_eq!(first.cells.borrow()[0][0].text(), "feature24");
            assert_eq!(first.cells.borrow().len(), 1);
            assert!(!first.next.is_sensitive());
            assert_eq!(second.page.get(), 0);
            first.search.as_ref().unwrap().set_text("  FEATURE1  ");
            assert_eq!(first.page.get(), 0);
            assert_eq!(first.cells.borrow().len(), 10);
            assert!(first.text().unwrap().contains("feature19"));
            assert!(!first.text().unwrap().contains("feature24"));
            assert!(viewer.text().unwrap().contains("extension24"));
            first.search.as_ref().unwrap().set_text("unsupported");
            assert!(first.text().is_none());
            assert_eq!(first.cells.borrow().len(), 0);

            let stats = |current: i32| {
                serde_json::json!({
                    "temps": (0..13).map(|i| (format!("sensor{i}"), serde_json::json!({
                        "current":current,"crit":100,"crit_hyst":90,"primary":false,"display_only":true
                    }))).collect::<serde_json::Map<_,_>>(),
                })
            };
            viewer.show(presentation::sections("device_stats", &stats(40)));
            let temperatures = table(0);
            temperatures.next.emit_clicked();
            viewer.show(presentation::sections("device_stats", &stats(41)));
            assert!(Rc::ptr_eq(&temperatures, &table(0)));
            assert_eq!(temperatures.page.get(), 1);
            assert_eq!(temperatures.cells.borrow()[0].len(), 6);
            assert_eq!(temperatures.cells.borrow()[0][1].text(), "41 °C");
            assert_eq!(temperatures.cells.borrow()[0][5].text(), tr("是", "Yes"));
            assert_eq!(
                temperatures
                    .grid
                    .child_at(5, 0)
                    .and_downcast::<gtk::Label>()
                    .unwrap()
                    .text(),
                tr("仅显示", "Display only")
            );

            let process = serde_json::json!({"processes":{"45":{
                "name":"An application with a long executable name that wraps",
                "memory_used":1024,"types":["Graphics","Compute"],"util":{"Graphics":7,"Compute":1},
                "args":"/usr/bin/application --test-long-option-for-a-narrow-window"
            }}});
            viewer.show(presentation::sections("process_list", &process));
            let processes = table(0);
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&viewer.root)
                .build();
            let window = gtk::Window::builder()
                .default_width(420)
                .default_height(350)
                .child(&scroll)
                .build();
            window.present();
            let context = gtk::glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            let last = processes
                .grid
                .child_at(4, 2)
                .and_downcast::<gtk::Label>()
                .unwrap();
            let bounds = last.compute_bounds(&viewer.root).unwrap();
            assert!(
                bounds.width() > 0.0 && bounds.x() + bounds.width() <= viewer.root.width() as f32
            );
            assert!(last.text().contains("--test-long-option"));
            assert!(viewer.text().unwrap().contains("PID 45"));

            viewer.show(presentation::sections("device_clocks_info", &serde_json::json!({
                "table":{"type":"nvidia","value":{"gpu_vf_curve":[{
                    "index":0,"voltage":720,"base_voltage":700,"freq":1700,"base_freq":1650,"freq_offset":50
                }]}}
            })));
            let curve = table(0);
            assert_eq!(curve.cells.borrow()[0].len(), 6);
            assert_eq!(curve.cells.borrow()[0][5].text(), "50");
            assert!(curve.grid.child_at(5, 0).is_some());
            window.close();
        });
    }
}
