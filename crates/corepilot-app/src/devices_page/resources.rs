// SPDX-License-Identifier: GPL-3.0-only

mod graphs;

use super::specs::SharedGpuReadings;
use corepilot_client::i18n::tr;
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::BinExt;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Instant;

type OpenDevice = dyn Fn(&str, Option<&str>);

pub(super) struct Binding {
    stack: gtk::Stack,
    info: adw::Bin,
    header_handler: Option<gtk::glib::SignalHandlerId>,
    info_handler: Option<gtk::glib::SignalHandlerId>,
    map_handler: Option<gtk::glib::SignalHandlerId>,
    state: Rc<ResourceLinks>,
}

struct ResourceLinks {
    open: Box<OpenDevice>,
    header: RefCell<Option<Header>>,
    hidden: RefCell<Vec<Hidden>>,
    gpu: RefCell<Option<SharedGpuPanel>>,
    history: RefCell<BTreeMap<String, Rc<RefCell<graphs::History>>>>,
}

struct Header {
    container: gtk::Box,
    button: gtk::Button,
    _hidden: Option<Hidden>,
}

impl Drop for Header {
    fn drop(&mut self) {
        if self.button.parent().as_ref() == Some(self.container.upcast_ref()) {
            self.container.remove(&self.button);
        }
    }
}

struct Hidden {
    widget: gtk::Widget,
    handler: Option<gtk::glib::SignalHandlerId>,
    visible: bool,
}

impl Hidden {
    fn new(widget: impl IsA<gtk::Widget>) -> Self {
        let widget = widget.upcast::<gtk::Widget>();
        let visible = widget.get_visible();
        let handler = widget.connect_visible_notify(|widget| {
            if widget.get_visible() {
                widget.set_visible(false);
            }
        });
        widget.set_visible(false);
        Self {
            widget,
            handler: Some(handler),
            visible,
        }
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        if let Some(handler) = self.handler.take() {
            self.widget.disconnect(handler);
        }
        self.widget.set_visible(self.visible);
    }
}

struct SharedGpuPanel {
    history: Rc<RefCell<graphs::History>>,
    page: gtk::Widget,
    details: gtk::Box,
    grid: gtk::Grid,
    panel: gtk::Box,
    readings: Rc<[(gtk::Box, gtk::Label); 4]>,
    _hidden: Vec<Hidden>,
    graphs: Vec<graphs::GpuGraph>,
    map_handler: Option<gtk::glib::SignalHandlerId>,
}

fn apply_readings(
    panel: &gtk::Box,
    readings: &[(gtk::Box, gtk::Label); 4],
    history: &graphs::History,
) {
    let values = history.latest().formatted();
    panel.set_visible(values.iter().any(|value| !value.is_empty()));
    for ((row, reading), value) in readings.iter().zip(values) {
        row.set_visible(!value.is_empty());
        super::set(reading, &value);
    }
}

impl SharedGpuPanel {
    fn new(
        page: &gtk::Widget,
        details: &gtk::Widget,
        history: &Rc<RefCell<graphs::History>>,
    ) -> Option<Self> {
        let details = details.clone().downcast::<gtk::Box>().ok()?;
        let dynamic = find(details.upcast_ref(), "dynamic_data").and_downcast::<gtk::Grid>()?;
        if dynamic.parent().as_ref() != Some(details.upcast_ref()) {
            return None;
        }
        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();
        let readings = [
            tr("实际核心频率", "Actual core frequency"),
            tr("请求核心频率", "Requested core frequency"),
            tr("最高核心频率", "Maximum core frequency"),
            tr("共享显存已用（估算）", "Estimated shared GPU memory usage"),
        ]
        .map(|title| {
            let row = gtk::Box::new(gtk::Orientation::Vertical, 3);
            let name = gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .wrap(true)
                .css_classes(["caption"])
                .build();
            let reading = gtk::Label::builder()
                .xalign(0.0)
                .selectable(true)
                .css_classes(["title-4", "numeric"])
                .build();
            row.append(&name);
            row.append(&reading);
            panel.append(&row);
            (row, reading)
        });
        readings[3].0.set_tooltip_text(Some(tr(
            "统计可读取的 DRM 客户端所占用的驻留系统内存。多个客户端使用的同一缓冲区可能重复计入。",
            "Counts resident system memory visible to the DRM sampler. A buffer shared by multiple clients may be counted more than once.",
        )));
        let mut next_row = 0;
        let mut child = dynamic.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            let (_, row, _, height) = dynamic.query_child(&widget);
            next_row = next_row.max(row + height);
        }
        dynamic.attach(&panel, 1, next_row, 1, 1);

        let dynamic_parts = collect_by_id(dynamic.upcast_ref());
        let hidden = [
            "clock_speed_current",
            "memory_usage_title",
            "shared_memory_usage_title",
            "legend_clock",
            "legend_clock_mem",
            "legend_vram",
            "legend_gtt",
        ]
        .into_iter()
        .filter_map(|id| {
            let widget = dynamic_parts.get(id)?;
            let widget = match id {
                "clock_speed_current" => widget.parent()?.parent()?,
                "memory_usage_title" | "shared_memory_usage_title" => widget.parent()?,
                _ => widget.clone(),
            };
            (widget.parent().as_ref() == Some(dynamic.upcast_ref())).then(|| Hidden::new(widget))
        })
        .collect();
        let page_parts = collect_by_id(page);
        let graphs = [
            ("middle_graph_box", "middle_graph_label", "middle_graph"),
            ("bottom_graph_box", "bottom_graph_label", "bottom_graph"),
        ]
        .into_iter()
        .filter_map(|(container, caption, chart)| {
            let selector = if chart == "bottom_graph" {
                page_parts
                    .get("device_name")
                    .and_then(|label| label.parent())
                    .and_downcast::<gtk::Box>()
            } else {
                None
            };
            graphs::GpuGraph::new(
                page_parts.get(container)?.clone(),
                page_parts.get(caption)?.clone(),
                page_parts.get(chart)?.clone(),
                page,
                selector,
                history.clone(),
            )
        })
        .collect();

        let readings = Rc::new(readings);
        let weak_panel = panel.downgrade();
        let weak_readings = Rc::downgrade(&readings);
        let weak_history = Rc::downgrade(history);
        let map_handler = details.connect_map(move |_| {
            if let (Some(panel), Some(readings), Some(history)) = (
                weak_panel.upgrade(),
                weak_readings.upgrade(),
                weak_history.upgrade(),
            ) {
                apply_readings(&panel, &readings, &history.borrow());
            }
        });

        Some(Self {
            page: page.clone(),
            history: history.clone(),
            details,
            grid: dynamic,
            panel,
            readings,
            _hidden: hidden,
            graphs,
            map_handler: Some(map_handler),
        })
    }

    fn update(&self, history: &graphs::History) {
        if self.details.is_mapped() || self.details.root().is_none() {
            apply_readings(&self.panel, &self.readings, history);
        }
        for graph in &self.graphs {
            graph.refresh(history);
        }
    }
}

impl Drop for SharedGpuPanel {
    fn drop(&mut self) {
        if let Some(handler) = self.map_handler.take() {
            self.details.disconnect(handler);
        }
        self.grid.remove(&self.panel);
    }
}

impl Binding {
    pub fn new(page: &gtk::Widget, open: impl Fn(&str, Option<&str>) + 'static) -> Option<Self> {
        let stack = find(page, "page_stack").and_downcast::<gtk::Stack>()?;
        let info = find(page, "info_bar").and_downcast::<adw::Bin>()?;
        let state = Rc::new(ResourceLinks {
            open: Box::new(open),
            header: RefCell::default(),
            hidden: RefCell::default(),
            gpu: RefCell::default(),
            history: RefCell::default(),
        });
        state.update_header(&stack);
        state.update_info(&stack, &info);
        let weak_state = Rc::downgrade(&state);
        let weak_info = info.downgrade();
        let header_handler = stack.connect_visible_child_notify(move |stack| {
            if let Some(state) = weak_state.upgrade() {
                state.update_header(stack);
                if let Some(info) = weak_info.upgrade() {
                    state.update_info(stack, &info);
                    state.update_gpu(stack, &info);
                }
            }
        });
        let weak_state = Rc::downgrade(&state);
        let weak_stack = stack.downgrade();
        let info_handler = info.connect_child_notify(move |info| {
            if let (Some(state), Some(stack)) = (weak_state.upgrade(), weak_stack.upgrade()) {
                state.update_info(&stack, info);
                state.update_gpu(&stack, info);
            }
        });
        let weak_state = Rc::downgrade(&state);
        let weak_info = info.downgrade();
        let map_handler = stack.connect_map(move |stack| {
            if let (Some(state), Some(info)) = (weak_state.upgrade(), weak_info.upgrade()) {
                state.update_gpu(stack, &info);
            }
        });
        Some(Self {
            stack,
            info,
            header_handler: Some(header_handler),
            info_handler: Some(info_handler),
            map_handler: Some(map_handler),
            state,
        })
    }

    pub fn feed_gpus(&self, cards: Option<&Map<String, Value>>) {
        let now = Instant::now();
        {
            let mut history = self.state.history.borrow_mut();
            history.retain(|pci, _| {
                cards.and_then(|cards| cards.get(pci))
                    .and_then(SharedGpuReadings::read)
                    .is_some()
            });
            for (pci, gpu) in cards.into_iter().flatten() {
                let (Some(pci), Some(sample)) = (normalize_pci(pci), SharedGpuReadings::read(gpu))
                else {
                    continue;
                };
                history.entry(pci).or_default().borrow_mut().push(now, sample);
            }
        }
        self.state.update_gpu(&self.stack, &self.info);
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        if let Some(handler) = self.header_handler.take() {
            self.stack.disconnect(handler);
        }
        if let Some(handler) = self.info_handler.take() {
            self.info.disconnect(handler);
        }
        if let Some(handler) = self.map_handler.take() {
            self.stack.disconnect(handler);
        }
        self.state.header.borrow_mut().take();
        self.state.hidden.borrow_mut().clear();
        self.state.gpu.borrow_mut().take();
    }
}

impl ResourceLinks {
    fn update_gpu(&self, stack: &gtk::Stack, info: &adw::Bin) {
        if !stack.is_mapped() && stack.root().is_some() {
            return;
        }
        let mut panel = self.gpu.borrow_mut();
        let target = (|| {
            let page = stack.visible_child()?;
            let details = info.child()?;
            let pci = resource_pci(&stack.visible_child_name()?)?;
            let history = self.history.borrow().get(&pci)?.clone();
            // Switching pages can notify before the monitor replaces its sidebar child.
            if page.find_property("infobar-content").is_some()
                && page.property::<Option<gtk::Widget>>("infobar-content").as_ref() != Some(&details)
            {
                return None;
            }
            Some((page, details, history))
        })();
        let Some((page, details, history)) = target else {
            panel.take();
            return;
        };
        if !panel.as_ref().is_some_and(|panel| {
            panel.page == page
                && panel.details.upcast_ref::<gtk::Widget>() == &details
                && Rc::ptr_eq(&panel.history, &history)
        }) {
            panel.take();
            *panel = SharedGpuPanel::new(&page, &details, &history);
        }
        if let Some(panel) = panel.as_ref() {
            panel.update(&history.borrow());
        }
    }

    fn update_header(self: &Rc<Self>, stack: &gtk::Stack) {
        self.header.borrow_mut().take();
        let Some(page) = stack.visible_child() else {
            return;
        };
        let (anchor, section) = match page_kind(&page).as_str() {
            "PerformancePageCpu" => ("cpu_name", "cpu"),
            "PerformancePageMemory" => ("total_ram", "memory"),
            "PerformancePageGpu" => ("device_name", "graphics"),
            "PerformancePageBattery" => ("title_battery_model", "power"),
            "PerformancePageFan" => ("title_temp_name", "power"),
            _ => return,
        };
        let pci = if section == "graphics" {
            let Some(pci) = stack.visible_child_name().as_deref().and_then(resource_pci) else {
                return;
            };
            Some(pci)
        } else {
            None
        };
        let Some(label) = find(&page, anchor).and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(container) = label.parent().and_downcast::<gtk::Box>() else {
            return;
        };
        let button = gtk::Button::builder()
            .label(tr("设备信息", "Device information"))
            .valign(gtk::Align::Center)
            .margin_start(8)
            .build();
        button.set_tooltip_text(pci.as_deref());
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |button| {
            if let Some(state) = weak.upgrade()
                && state
                    .header
                    .borrow()
                    .as_ref()
                    .is_some_and(|h| h.button == *button)
            {
                (state.open)(section, pci.as_deref());
            }
        });
        let hidden = (section != "power").then(|| Hidden::new(label));
        container.append(&button);
        *self.header.borrow_mut() = Some(Header {
            container,
            button,
            _hidden: hidden,
        });
    }

    fn update_info(&self, stack: &gtk::Stack, info: &adw::Bin) {
        let mut hidden = self.hidden.borrow_mut();
        hidden.clear();
        let (Some(page), Some(details)) = (stack.visible_child(), info.child()) else {
            return;
        };
        let kind = page_kind(&page);
        if !matches!(
            kind.as_str(),
            "PerformancePageCpu"
                | "PerformancePageMemory"
                | "PerformancePageGpu"
                | "PerformancePageBattery"
        ) {
            return;
        }
        let details_parts = collect_by_id(&details);
        let names: &[&str] = match kind.as_str() {
            "PerformancePageCpu" if details_parts.contains_key("virt_proc") => &[
                "base_speed",
                "sockets",
                "virt_proc",
                "l1_cache",
                "l2_cache",
                "l3_cache",
                "cpufreq_driver",
                "cpufreq_governor",
                "energy_performance_preference",
            ],
            "PerformancePageMemory" if details_parts.contains_key("slots_used") => {
                &["speed", "slots_used", "form_factor", "ram_type"]
            }
            "PerformancePageGpu"
                if stack
                    .visible_child_name()
                    .as_deref()
                    .and_then(resource_pci)
                    .is_some() =>
            {
                &["pci_addr", "max_pcie_speed", "vulkan_version"]
            }
            "PerformancePageBattery"
                if stack
                    .visible_child_name()
                    .as_deref()
                    .is_some_and(internal_battery) =>
            {
                &["energy_full", "energy_full_design"]
            }
            _ => return,
        };
        for name in names {
            let Some(label) = details_parts
                .get(*name)
                .and_then(|widget| widget.downcast_ref::<gtk::Label>())
            else {
                continue;
            };
            let Some(grid) = label.parent().and_downcast::<gtk::Grid>() else {
                continue;
            };
            let (_, row, _, _) = grid.query_child(label);
            let mut next = grid.first_child();
            while let Some(cell) = next {
                next = cell.next_sibling();
                if cell.is::<gtk::Label>()
                    && grid.query_child(&cell).1 == row
                    && !hidden.iter().any(|h| h.widget == cell)
                {
                    hidden.push(Hidden::new(cell));
                }
            }
        }
    }
}

fn page_kind(page: &gtk::Widget) -> String {
    let id = page.buildable_id();
    id.as_deref()
        .filter(|id| id.starts_with("PerformancePage"))
        .unwrap_or_else(|| page.type_().name())
        .to_owned()
}

fn collect_by_id(root: &gtk::Widget) -> HashMap<String, gtk::Widget> {
    fn visit(widget: &gtk::Widget, out: &mut HashMap<String, gtk::Widget>) {
        if let Some(id) = widget.buildable_id()
            && !id.is_empty()
        {
            out.entry(id.to_string()).or_insert_with(|| widget.clone());
        }
        let mut next = widget.first_child();
        while let Some(child) = next {
            visit(&child, out);
            next = child.next_sibling();
        }
    }
    let mut out = HashMap::new();
    visit(root, &mut out);
    out
}

fn find(widget: &gtk::Widget, id: &str) -> Option<gtk::Widget> {
    if widget.buildable_id().as_deref() == Some(id) {
        return Some(widget.clone());
    }
    let mut next = widget.first_child();
    while let Some(child) = next {
        if let Some(found) = find(&child, id) {
            return Some(found);
        }
        next = child.next_sibling();
    }
    None
}

fn resource_pci(name: &str) -> Option<String> {
    let prefix = name.get(..4)?;
    if !prefix.eq_ignore_ascii_case("gpu-") {
        return None;
    }
    normalize_pci(name.get(4..)?)
}

pub(super) fn normalize_pci(pci: &str) -> Option<String> {
    let bytes = pci.as_bytes();
    if bytes.len() != 12
        || bytes[4] != b':'
        || bytes[7] != b':'
        || bytes[10] != b'.'
        || !matches!(bytes[8], b'0' | b'1')
        || !matches!(bytes[11], b'0'..=b'7')
        || ![0, 1, 2, 3, 5, 6, 9]
            .iter()
            .all(|&i| bytes[i].is_ascii_hexdigit())
    {
        return None;
    }
    Some(pci.to_ascii_lowercase())
}

fn internal_battery(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower
        .strip_prefix("battery-")
        .and_then(|id| id.split_once("-bat"))
        .is_some_and(|(index, battery)| {
            [index, battery]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resource_targets_preserve_pci_domains_and_internal_battery_names() {
        assert_eq!(
            resource_pci("GPU-00A0:BC:1F.7").as_deref(),
            Some("00a0:bc:1f.7")
        );
        for name in [
            "gpu-0000:00:20.0",
            "gpu-0000:00:1f.8",
            "gpu-0000:00:1f.0-extra",
            "npu-0000:00:1f.0",
            "gpu-主板",
        ] {
            assert!(resource_pci(name).is_none(), "{name}");
        }
        assert!(internal_battery("battery-0-BAT1"));
        assert!(!internal_battery("battery-0-gamepad"));
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn shared_gpu_history_follows_resource_graph_selection() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let builder = gtk::Builder::from_string(
                r#"<interface>
                  <object class="GtkBox" id="resources">
                    <child><object class="GtkStack" id="page_stack"/></child>
                    <child><object class="AdwBin" id="info_bar"/></child>
                  </object>
                  <object class="GtkBox" id="PerformancePageGpu">
                    <child><object class="GtkBox" id="gpu_header">
                      <child><object class="GtkLabel" id="device_name"/></child>
                    </object></child>
                    <child><object class="GtkBox" id="bottom_graph_box">
                      <property name="orientation">vertical</property>
                      <child><object class="GtkBox">
                        <child><object class="GtkLabel" id="bottom_graph_label">
                          <property name="label">Memory usage over </property>
                        </object></child>
                      </object></child>
                      <child><object class="GtkDrawingArea" id="bottom_graph"/></child>
                    </object></child>
                  </object>
                  <object class="GtkBox" id="details">
                    <child><object class="GtkGrid" id="dynamic_data"/></child>
                  </object>
                </interface>"#,
            );
            let resources = builder.object::<gtk::Widget>("resources").unwrap();
            let stack = builder.object::<gtk::Stack>("page_stack").unwrap();
            let info = builder.object::<adw::Bin>("info_bar").unwrap();
            let intel = builder.object::<gtk::Widget>("PerformancePageGpu").unwrap();
            let header = builder.object::<gtk::Box>("gpu_header").unwrap();
            let graph_box = builder.object::<gtk::Box>("bottom_graph_box").unwrap();
            let native_graph = builder.object::<gtk::Widget>("bottom_graph").unwrap();
            let caption = builder.object::<gtk::Label>("bottom_graph_label").unwrap();
            let details = builder.object::<gtk::Box>("details").unwrap();
            stack.add_named(&intel, Some("gpu-0000:00:02.0"));
            stack.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("gpu-0000:01:00.0"));
            info.set_child(Some(&details));
            let binding = Binding::new(&resources, |_, _| {}).unwrap();

            let mut cards = json!({
                "0000:00:02.0": {"shared_memory":true,"mhz":0,"requested_mhz":600,"max_mhz":1450,"memory_used":64},
                "0000:01:00.0": {"mhz":1500,"memory_used":256,"memory_total":6144},
            });
            binding.feed_gpus(cards.as_object());
            assert!(!native_graph.is_visible());
            let plot = native_graph.next_sibling().unwrap();
            assert!(plot.is_visible());
            {
                let panel = binding.state.gpu.borrow();
                let readings = &panel.as_ref().unwrap().readings;
                assert_eq!(readings[0].1.text(), "0 MHz");
                assert_eq!(readings[1].1.text(), "600 MHz");
                assert_eq!(readings[3].1.text(), "64 MiB");
            }
            caption.set_text("Clock speed over ");
            assert!(plot.is_visible());
            caption.set_text("Power draw over ");
            assert!(!plot.is_visible());
            assert!(native_graph.is_visible());
            graph_box.set_visible(false);
            let selector = header.last_child().and_downcast::<gtk::DropDown>().unwrap();
            selector.set_selected(1);
            assert!(graph_box.is_visible());
            assert!(plot.is_visible());
            assert!(!native_graph.is_visible());
            selector.set_selected(2);
            assert!(plot.is_visible());
            selector.set_selected(0);
            assert!(!graph_box.is_visible());
            graph_box.set_visible(true);

            cards["0000:00:02.0"]["mhz"] = Value::Null;
            cards["0000:00:02.0"]["memory_used"] = Value::Null;
            binding.feed_gpus(cards.as_object());
            {
                let panel = binding.state.gpu.borrow();
                let readings = &panel.as_ref().unwrap().readings;
                assert!(!readings[0].0.is_visible());
                assert!(!readings[3].0.is_visible());
                assert_eq!(readings[1].1.text(), "600 MHz");
            }
            caption.set_text("Clock speed over ");
            stack.set_visible_child_name("gpu-0000:01:00.0");
            assert!(binding.state.gpu.borrow().is_none());
            assert!(binding.state.history.borrow().get("0000:01:00.0").is_none());
            assert!(native_graph.is_visible());
            assert!(plot.parent().is_none());
            stack.set_visible_child_name("gpu-0000:00:02.0");
            assert!(binding.state.gpu.borrow().is_some());
            assert!(!native_graph.is_visible());

            let window = gtk::Window::builder().child(&resources).build();
            window.present();
            gtk::test_widget_wait_for_draw(&window);
            resources.set_visible(false);
            binding.feed_gpus(None);
            cards["0000:00:02.0"]["mhz"] = json!(830);
            binding.feed_gpus(cards.as_object());
            resources.set_visible(true);
            gtk::test_widget_wait_for_draw(&window);
            {
                let panel = binding.state.gpu.borrow();
                let panel = panel.as_ref().unwrap();
                let histories = binding.state.history.borrow();
                assert!(Rc::ptr_eq(&panel.history, &histories["0000:00:02.0"]));
                assert_eq!(panel.readings[0].1.text(), "830 MHz");
            }
            window.destroy();
        });
    }
}
