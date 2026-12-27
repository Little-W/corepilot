// SPDX-License-Identifier: GPL-3.0-only
//! Per-GPU static metadata & PCIe link reader (preserves sleeping dGPUs).

use corepilot_hw::pci_names;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const PCI_ROOT: &str = "/sys/bus/pci/devices";
const SPEEDS: &[f64] = &[2.5, 5.0, 8.0, 16.0, 32.0, 64.0, 128.0];

fn clean_text(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || matches!(t.to_ascii_lowercase().as_str(), "unknown" | "n/a" | "none") {
        None
    } else {
        Some(t.to_string())
    }
}

fn read_clean(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().and_then(|s| clean_text(&s))
}

fn awake(dev: &Path) -> bool {
    let ps = read_clean(&dev.join("power_state"));
    let rt = read_clean(&dev.join("power/runtime_status"));
    matches!(ps.as_deref(), None | Some("D0")) && rt.as_deref() == Some("active")
}

fn active_read(dev: &Path, name: &str) -> Option<String> {
    if awake(dev) {
        read_clean(&dev.join(name))
    } else {
        None
    }
}

fn format_link(speed: Option<&str>, width: Option<&str>) -> Option<String> {
    let sp = speed?;
    let w = width?;
    if !matches!(w, "1" | "2" | "4" | "8" | "12" | "16" | "32") {
        return None;
    }
    let first = sp.split_whitespace().next()?;
    let mut rate: f64 = first.parse().ok()?;
    if rate == 2.0 && sp.ends_with("Gen 1") {
        rate = 2.5;
    }
    let generation = SPEEDS.iter().position(|&s| (s - rate).abs() < 0.01)? + 1;
    let rate_str = if rate.fract() == 0.0 {
        format!("{}", rate as u32)
    } else {
        format!("{rate}")
    };
    Some(format!("PCIe {generation}.0 ×{w} ({rate_str} GT/s)"))
}

fn hex_id(dev: &Path, name: &str, width: usize) -> Option<String> {
    let raw = read_clean(&dev.join(name))?.to_ascii_lowercase();
    let hex = raw.strip_prefix("0x").unwrap_or(&raw);
    if hex.len() == width && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_string())
    } else {
        None
    }
}

#[derive(Default)]
struct CachedGpu {
    static_fields: Map<String, Value>,
    pcie_max: Option<String>,
    vbios: Option<String>,
}

#[derive(Default)]
pub struct GpuInventory {
    cache: HashMap<String, CachedGpu>,
}

impl GpuInventory {
    pub fn invalidate(&mut self) {
        self.cache.clear();
    }

    pub fn read(&mut self, gpus: &[Value]) -> Map<String, Value> {
        let mut out = Map::new();
        for gpu in gpus {
            let Some(obj) = gpu.as_object() else { continue };
            let Some(pci) = obj
                .get("pci")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let dev = Path::new(PCI_ROOT).join(&pci);
            let entry = self.cache.entry(pci.clone()).or_insert_with(|| {
                let mut static_fields = Map::new();
                let pci_id = match (hex_id(&dev, "vendor", 4), hex_id(&dev, "device", 4)) {
                    (Some(v), Some(d)) => Some(format!("{v}:{d}")),
                    _ => None,
                };
                let sub_id = match (
                    hex_id(&dev, "subsystem_vendor", 4),
                    hex_id(&dev, "subsystem_device", 4),
                ) {
                    (Some(v), Some(d)) => Some(format!("{v}:{d}")),
                    _ => None,
                };
                let driver = fs::read_link(dev.join("driver"))
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                    .or_else(|| obj.get("driver").and_then(Value::as_str).map(str::to_string));

                if let Some(ref pid) = pci_id {
                    static_fields.insert("pci_id".into(), Value::String(pid.clone()));
                    for (k, v) in pci_names::lookup(pid, sub_id.as_deref()) {
                        static_fields.insert(k, Value::String(v));
                    }
                }
                if let Some(ref sid) = sub_id {
                    static_fields.insert("subsystem_id".into(), Value::String(sid.clone()));
                }
                if let Some(rev) = hex_id(&dev, "revision", 2) {
                    static_fields.insert("revision".into(), Value::String(rev));
                }
                if let Some(ref drv) = driver {
                    static_fields.insert("driver".into(), Value::String(drv.clone()));
                }
                if let Some(dver) = read_clean(&dev.join("driver/module/version")) {
                    static_fields.insert("driver_version".into(), Value::String(dver));
                }
                CachedGpu {
                    static_fields,
                    pcie_max: None,
                    vbios: None,
                }
            });
            let mut card = entry.static_fields.clone();
            if let Some(name) = obj.get("name").and_then(Value::as_str).and_then(clean_text) {
                card.entry("model".to_string()).or_insert(Value::String(name));
            }
            if let Some(v) = obj.get("vendor").and_then(Value::as_str).and_then(clean_text) {
                card.entry("vendor".to_string()).or_insert(Value::String(v));
            }
            if let Some(vram) = obj.get("memory_total").and_then(Value::as_f64).filter(|&x| x > 0.0) {
                card.insert("vram_mib".into(), Value::from(vram));
            }

            if obj.get("state").and_then(Value::as_str) == Some("active") && awake(&dev) {
                let cur_link = format_link(
                    active_read(&dev, "current_link_speed").as_deref(),
                    active_read(&dev, "current_link_width").as_deref(),
                );
                if let Some(l) = cur_link {
                    card.insert("pcie_current".into(), Value::String(l));
                }
                if entry.pcie_max.is_none() {
                    entry.pcie_max = format_link(
                        active_read(&dev, "max_link_speed").as_deref(),
                        active_read(&dev, "max_link_width").as_deref(),
                    );
                }
                if entry.vbios.is_none() {
                    entry.vbios = active_read(&dev, "vbios_version");
                }
            }

            if let Some(ref m) = entry.pcie_max {
                card.entry("pcie_max".to_string()).or_insert_with(|| Value::String(m.clone()));
            }
            if let Some(ref vb) = entry.vbios {
                card.entry("vbios".to_string()).or_insert_with(|| Value::String(vb.clone()));
            }
            out.insert(pci, Value::Object(card));
        }
        out
    }
}
