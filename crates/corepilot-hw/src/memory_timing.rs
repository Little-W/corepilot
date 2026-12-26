// SPDX-License-Identifier: GPL-3.0-only
//! Read current memory timings on supported Intel Tiger Lake-H systems.

use memmap2::MmapOptions;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MIRROR: usize = 0x140000;
const LENGTH: usize = 0x160000;

fn read_lower(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
}

fn supported() -> bool {
    let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") else {
        return false;
    };
    let first = cpuinfo.split("\n\n").next().unwrap_or("");
    let mut vendor = "";
    let mut family = "";
    let mut model = "";
    for line in first.lines() {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "vendor_id" => vendor = v.trim(),
                "cpu family" => family = v.trim(),
                "model" => model = v.trim(),
                _ => {}
            }
        }
    }
    if vendor != "GenuineIntel" || family != "6" || model != "141" {
        return false;
    }
    let pci = Path::new("/sys/bus/pci/devices");
    let host = pci.join("0000:00:00.0");
    let gpu = pci.join("0000:00:02.0");
    read_lower(&host.join("vendor")).as_deref() == Some("0x8086")
        && read_lower(&host.join("device")).as_deref() == Some("0x9a36")
        && read_lower(&gpu.join("vendor")).as_deref() == Some("0x8086")
        && read_lower(&gpu.join("device")).as_deref() == Some("0x9a60")
        && read_lower(&gpu.join("power/runtime_status")).as_deref() == Some("active")
}

pub fn decode(registers: &[u8]) -> Vec<Value> {
    let mut channels = Vec::new();
    if registers.len() < LENGTH {
        return channels;
    }
    for controller in 0..2usize {
        let base = MIRROR + controller * 0x10000;
        for channel in 0..2usize {
            let dimm_off = base + 0xD80C + channel * 4;
            let dimm = u32::from_le_bytes(registers[dimm_off..dimm_off + 4].try_into().unwrap());
            let capacity = ((dimm & 0x7F) + ((dimm >> 16) & 0x7F)) * 512;
            if capacity == 0 {
                continue;
            }
            let offset = base + 0xE000 + channel * 0x800;
            let pre = u64::from_le_bytes(registers[offset..offset + 8].try_into().unwrap());
            let odt =
                u64::from_le_bytes(registers[offset + 0x70..offset + 0x78].try_into().unwrap());
            let tcl = (odt >> 16) & 0x7F;
            let trcd = (pre >> 41) & 0x7F;
            let trp = pre & 0x7F;
            let tras = (pre >> 33) & 0xFF;
            let tcwl = (odt >> 23) & 0x7F;
            if [tcl, trcd, trp, tras, tcwl]
                .iter()
                .all(|&v| v > 0 && v < 128)
            {
                channels.push(json!({
                    "controller": controller,
                    "channel": channel,
                    "capacity_mib": capacity,
                    "tcl": tcl,
                    "trcd": trcd,
                    "trp": trp,
                    "tras": tras,
                    "tcwl": tcwl,
                }));
            }
        }
    }
    channels
}

pub fn read() -> Option<Value> {
    if !supported() {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC)
        .open("/sys/bus/pci/devices/0000:00:02.0/resource0")
        .ok()?;
    let meta = file.metadata().ok()?;
    if (meta.len() as usize) < LENGTH {
        return None;
    }
    let mmap = unsafe { MmapOptions::new().len(LENGTH).map(&file).ok()? };
    let channels = decode(&mmap);
    if channels.is_empty() {
        None
    } else {
        Some(json!({
            "source": "intel_memory_controller",
            "channels": channels,
        }))
    }
}
