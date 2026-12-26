// SPDX-License-Identifier: GPL-3.0-only

mod presentation;
mod view;

use super::{Selector, data_label, set};
use crate::style::vbox;
use corepilot_client::i18n::tr;
use corepilot_hw::lact_client::{SOCKET_PATH, request};
use gtk::glib;
use gtk4 as gtk;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use view::DetailView;

const CATEGORIES: &[(&str, &str, &str)] = &[
    ("", "硬件参数", "Hardware specifications"),
    ("device_stats", "传感器详情", "Sensor details"),
    ("device_info", "芯片与显存细节", "GPU and VRAM details"),
    ("get_power_states", "性能状态", "Performance states"),
    ("device_clocks_info", "频率与电压表", "Clocks and voltages"),
    (
        "get_gpu_config",
        "当前方案的显卡配置",
        "Active GPU profile settings",
    ),
    (
        "device_api_info",
        "图形与计算接口",
        "Graphics and compute APIs",
    ),
    ("displays_info", "显示设备", "Displays"),
    ("process_list", "显卡进程", "GPU processes"),
    ("device_power_profile_modes", "功耗模式", "Power mode"),
];

type OnChanged = dyn Fn(bool);

pub(super) struct Diagnostics {
    pub root: gtk::Box,
    choice: gtk::DropDown,
    spinner: adw::Spinner,
    message: gtk::Label,
    viewer: DetailView,
    selected: RefCell<Option<Target>>,
    on_changed: RefCell<Option<Box<OnChanged>>>,
    generation: Cell<u64>,
    inflight: Cell<bool>,
    last_sensor: Cell<Option<Instant>>,
}

#[derive(Clone)]
struct Target {
    pci: String,
    active: bool,
    addresses: Vec<(String, bool)>,
}

impl Diagnostics {
    pub fn new() -> Rc<Self> {
        let root = vbox(12);
        root.set_visible(false);
        let selector = Selector::new(tr("显示内容", "Show"));
        selector.populate(
            CATEGORIES
                .iter()
                .map(|&(key, zh, en)| (key.into(), tr(zh, en).into()))
                .collect(),
            Some(""),
        );
        let choice = selector.root;
        let selected = gtk::SignalListItemFactory::new();
        selected.connect_setup(|_, object| {
            if let Some(item) = object.downcast_ref::<gtk::ListItem>() {
                let label = gtk::Label::builder()
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .max_width_chars(28)
                    .build();
                item.set_child(Some(&label));
            }
        });
        selected.connect_bind(|_, object| {
            if let Some(item) = object.downcast_ref::<gtk::ListItem>()
                && let Some(label) = item.child().and_downcast::<gtk::Label>()
                && let Some(text) = item.item().and_downcast::<gtk::StringObject>()
            {
                label.set_text(&text.string());
            }
        });
        choice.set_factory(Some(&selected));
        let spinner = adw::Spinner::builder()
            .visible(false)
            .valign(gtk::Align::Center)
            .build();
        let group = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder()
            .title(tr("显示内容", "Show"))
            .activatable_widget(&choice)
            .build();
        row.add_suffix(&spinner);
        row.add_suffix(&choice);
        group.add(&row);
        root.append(&group);
        let message = data_label(&["dim-label"], 0.0, false);
        message.set_visible(false);
        root.append(&message);
        let viewer = DetailView::new();
        root.append(&viewer.root);
        let view = Rc::new(Self {
            root,
            choice,
            spinner,
            message,
            viewer,
            selected: RefCell::default(),
            on_changed: RefCell::default(),
            generation: Cell::default(),
            inflight: Cell::default(),
            last_sensor: Cell::default(),
        });
        let weak = Rc::downgrade(&view);
        view.choice.connect_selected_notify(move |_| {
            if let Some(view) = weak.upgrade() {
                view.clear();
                if let Some(callback) = view.on_changed.borrow().as_ref() {
                    callback(view.specialized());
                }
                if view.specialized() {
                    view.start();
                }
            }
        });
        view
    }

    pub fn connect_changed(&self, callback: impl Fn(bool) + 'static) {
        *self.on_changed.borrow_mut() = Some(Box::new(callback));
    }

    pub fn set_gpu(self: &Rc<Self>, pci: Option<&str>, cards: Option<&Map<String, Value>>) {
        let changed = self
            .selected
            .borrow()
            .as_ref()
            .map(|target| target.pci.as_str())
            != pci;
        let target = pci.map(|pci| {
            let addresses = cards
                .into_iter()
                .flatten()
                .map(|(address, gpu)| (address.clone(), gpu["state"] == "active"))
                .collect::<Vec<_>>();
            let active = addresses
                .iter()
                .any(|(address, active)| address == pci && *active);
            Target {
                pci: pci.into(),
                active,
                addresses,
            }
        });
        *self.selected.borrow_mut() = target;
        self.root.set_visible(pci.is_some());
        if changed {
            self.choice.set_selected(0);
            self.clear();
        } else if self.choice.selected() == 1
            && self.root.is_mapped()
            && self
                .last_sensor
                .get()
                .is_none_or(|when| when.elapsed() >= Duration::from_secs(1))
        {
            self.start();
        }
    }

    pub fn specialized(&self) -> bool {
        self.selected.borrow().is_some() && self.choice.selected() > 0
    }

    pub fn pci(&self) -> Option<String> {
        self.selected
            .borrow()
            .as_ref()
            .map(|target| target.pci.clone())
    }

    pub fn text(&self) -> Option<String> {
        self.viewer.text()
    }

    pub fn refresh(self: &Rc<Self>) {
        if self.specialized() && !self.inflight.get() {
            if self.choice.selected() != 1 {
                self.viewer.show(Vec::new());
            }
            self.start();
        }
    }

    fn clear(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.last_sensor.set(None);
        self.viewer.show(Vec::new());
        self.message.set_visible(false);
        self.spinner.set_visible(false);
    }

    fn start(self: &Rc<Self>) {
        let Some(&(command, _, _)) = CATEGORIES
            .get(self.choice.selected() as usize)
            .filter(|(key, _, _)| !key.is_empty())
        else {
            return;
        };
        let Some(target) = self.selected.borrow().clone() else {
            return;
        };
        if self.inflight.replace(true) {
            return;
        }
        if command == "device_stats" {
            self.last_sensor.set(Some(Instant::now()));
        }
        self.message.set_visible(false);
        self.spinner.set_visible(self.viewer.is_empty());
        let generation = self.generation.get();
        let (sender, receiver) = mpsc::sync_channel(1);
        let spawn = std::thread::Builder::new()
            .name("corepilot-gpu-details".into())
            .spawn(move || {
                let _ = sender.send(read_details(&target, command));
            });
        if let Err(error) = spawn {
            self.inflight.set(false);
            self.complete(command, Err(error.to_string()));
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(tr("读取任务已结束。", "The read task ended.").into())
                }
            };
            view.inflight.set(false);
            if generation == view.generation.get() {
                view.complete(command, result);
            } else if view.specialized() && view.root.is_mapped() {
                view.start();
            }
            glib::ControlFlow::Break
        });
    }

    fn complete(&self, command: &str, result: Result<Value, String>) {
        self.spinner.set_visible(false);
        match result {
            Ok(result) => {
                self.viewer.show(presentation::sections(command, &result));
                set(
                    &self.message,
                    tr(
                        "此设备没有提供此类别的数据。",
                        "This device has no data for this category.",
                    ),
                );
                self.message.set_visible(self.viewer.is_empty());
            }
            Err(message) => {
                self.viewer.show(Vec::new());
                set(
                    &self.message,
                    &format!(
                        "{} {message}",
                        tr("无法读取显卡详情。", "Cannot read GPU details."),
                    ),
                );
                self.message.set_visible(true);
            }
        }
    }
}

fn awake(path: &Path) -> bool {
    let power = fs::read_to_string(path.join("power_state"));
    power.as_ref().is_ok_and(|s| s.trim() == "D0") || power.is_err()
}

fn active(path: &Path) -> bool {
    awake(path)
        && fs::read_to_string(path.join("power/runtime_status")).is_ok_and(|s| s.trim() == "active")
}

fn pci_id(path: &Path, prefix: &str) -> Option<String> {
    let read = |suffix| {
        let raw = fs::read_to_string(path.join(format!("{prefix}{suffix}"))).ok()?;
        let id = raw.trim().strip_prefix("0x")?;
        (id.len() == 4 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| id.to_ascii_uppercase())
    };
    Some(format!("{}:{}", read("vendor")?, read("device")?))
}

fn identity(path: &Path, pci: &str) -> Option<String> {
    Some(format!(
        "{}-{}-{pci}",
        pci_id(path, "")?,
        pci_id(path, "subsystem_")?
    ))
}

fn can_enumerate(root: &Path, target: &Target) -> bool {
    if !target.addresses.iter().all(|(address, sampled_active)| {
        *sampled_active
            && super::resources::normalize_pci(address).is_some_and(|pci| active(&root.join(pci)))
    }) {
        return false;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    entries.into_iter().all(|entry| {
        let Ok(entry) = entry else { return false };
        if target
            .addresses
            .iter()
            .any(|(address, _)| entry.file_name() == address.as_str())
        {
            return true;
        }
        let Ok(class) = fs::read_to_string(entry.path().join("class")) else {
            return false;
        };
        !class.starts_with("0x03")
            && (!(class.starts_with("0x1200") || class.starts_with("0x0b40"))
                || active(&entry.path()))
    })
}

fn read_details(target: &Target, command: &str) -> Result<Value, String> {
    let pci = super::resources::normalize_pci(&target.pci).ok_or_else(|| {
        tr(
            "显卡已不可用，请重新读取设备列表。",
            "This GPU is unavailable. Refresh the device list.",
        )
        .to_owned()
    })?;
    let root = Path::new("/sys/bus/pci/devices");
    let path = root.join(&pci);
    let id = identity(&path, &pci).ok_or_else(|| {
        tr(
            "显卡已不可用，请重新读取设备列表。",
            "This GPU is unavailable. Refresh the device list.",
        )
        .to_owned()
    })?;
    if !target.active || !active(&path) {
        return Err(tr(
            "显卡未处于活动状态，请在显卡唤醒后重新读取。",
            "The GPU is asleep. Try again when it wakes up.",
        )
        .into());
    }
    if command == "device_api_info" && !can_enumerate(root, target) {
        return Err(tr(
            "请在所有显卡处于活动状态时重新读取。",
            "Try again when all GPUs are active.",
        )
        .into());
    }
    let args = if command == "device_info" {
        json!({"id": id, "include_api_info": false})
    } else {
        json!({"id": id})
    };
    let mut result = match request(SOCKET_PATH, command, Some(args)) {
        Err(err) if err.to_ascii_lowercase().contains("not supported") => Value::Null,
        result => result?,
    };
    if identity(&path, &pci).as_deref() != Some(id.as_str()) {
        return Err(tr(
            "显卡已不可用，请重新读取设备列表。",
            "This GPU is unavailable. Refresh the device list.",
        )
        .into());
    }
    if command == "device_stats"
        && let Some(stats) = result.as_object_mut()
    {
        add_fan_readings(&path, stats);
    }
    Ok(result)
}

fn add_fan_readings(device: &Path, stats: &mut Map<String, Value>) {
    let Ok(hwmon) = fs::read_dir(device.join("hwmon")) else {
        return;
    };
    let mut inputs: Vec<PathBuf> = hwmon
        .flatten()
        .filter_map(|entry| fs::read_dir(entry.path()).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("fan"))
                .and_then(|s| s.strip_suffix("_input"))
                .is_some_and(|s| s.parse::<u32>().is_ok())
        })
        .collect();
    if inputs.len() <= 1
        && stats
            .get("fan")
            .is_some_and(|fan| fan["speed_current"].is_number())
    {
        return;
    }
    inputs.sort();
    let mut channels = Vec::new();
    for input in inputs {
        if !active(device) {
            break;
        }
        let Some(name) = input
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix("_input"))
        else {
            continue;
        };
        let Some(rpm) = fs::read_to_string(&input)
            .ok()
            .and_then(|rpm| rpm.trim().parse::<u64>().ok())
        else {
            continue;
        };
        let label = fs::read_to_string(input.with_file_name(format!("{name}_label")))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{} {}", tr("风扇", "Fan"), name.trim_start_matches("fan")));
        channels.push(json!([label, rpm]));
    }
    if !channels.is_empty() {
        stats.insert("fan_channels".into(), Value::Array(channels));
    }
}
