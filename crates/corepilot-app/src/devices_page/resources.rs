// SPDX-License-Identifier: GPL-3.0-only

use corepilot_client::i18n::tr;
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::BinExt;
use std::cell::RefCell;
use std::rc::Rc;

type OpenDevice = dyn Fn(&str, Option<&str>);

pub(super) struct Binding {
    stack: gtk::Stack,
    info: adw::Bin,
    header_handler: Option<gtk::glib::SignalHandlerId>,
    info_handler: Option<gtk::glib::SignalHandlerId>,
    state: Rc<ResourceLinks>,
}

struct ResourceLinks {
    open: Box<OpenDevice>,
    header: RefCell<Option<Header>>,
    hidden: RefCell<Vec<Hidden>>,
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
        let visible = widget.is_visible();
        let handler = widget.connect_visible_notify(|widget| {
            if widget.is_visible() {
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

impl Binding {
    pub fn new(page: &gtk::Widget, open: impl Fn(&str, Option<&str>) + 'static) -> Option<Self> {
        let stack = find(page, "page_stack").and_downcast::<gtk::Stack>()?;
        let info = find(page, "info_bar").and_downcast::<adw::Bin>()?;
        let state = Rc::new(ResourceLinks {
            open: Box::new(open),
            header: RefCell::default(),
            hidden: RefCell::default(),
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
                }
            }
        });
        let weak_state = Rc::downgrade(&state);
        let weak_stack = stack.downgrade();
        let info_handler = info.connect_child_notify(move |info| {
            if let (Some(state), Some(stack)) = (weak_state.upgrade(), weak_stack.upgrade()) {
                state.update_info(&stack, info);
            }
        });
        Some(Self {
            stack,
            info,
            header_handler: Some(header_handler),
            info_handler: Some(info_handler),
            state,
        })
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
        self.state.header.borrow_mut().take();
        self.state.hidden.borrow_mut().clear();
    }
}

impl ResourceLinks {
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
        let names: &[&str] = match page_kind(&page).as_str() {
            "PerformancePageCpu" if find(&details, "virt_proc").is_some() => &[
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
            "PerformancePageMemory" if find(&details, "slots_used").is_some() => {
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
            let Some(label) = find(&details, name).and_downcast::<gtk::Label>() else {
                continue;
            };
            let Some(grid) = label.parent().and_downcast::<gtk::Grid>() else {
                continue;
            };
            let (_, row, _, _) = grid.query_child(&label);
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
}
