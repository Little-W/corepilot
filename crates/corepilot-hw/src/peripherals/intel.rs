// SPDX-License-Identifier: GPL-3.0-only
//! Intel GT clocks and resident system memory reported by visible DRM clients.

use super::{MIB, read_int};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) fn integrated(pci: &str, driver: Option<&str>) -> bool {
    matches!(driver, Some("i915" | "xe"))
        && pci
            .split_once(':')
            .is_some_and(|(_, slot)| slot == "00:02.0")
}

pub(super) fn clocks(dev: &Path, card: Option<&Path>, gpu: &mut Map<String, Value>) {
    // Zero is a valid instantaneous reading while the GT is idle. The
    // governor's request can stay nonzero even when the GT is in RC6.
    let freq = |gt: &str, legacy: &str, xe: &str| {
        let valid = |p: PathBuf| read_int(&p).filter(|&v| v >= 0);
        card.and_then(|dir| valid(dir.join("gt/gt0").join(gt)))
            .or_else(|| card.and_then(|dir| valid(dir.join(legacy))))
            .or_else(|| valid(dev.join("tile0/gt0/freq0").join(xe)))
    };
    let actual = freq("rps_act_freq_mhz", "gt_act_freq_mhz", "act_freq");
    let requested = freq("rps_cur_freq_mhz", "gt_cur_freq_mhz", "cur_freq");
    let max = freq("rps_max_freq_mhz", "gt_max_freq_mhz", "max_freq");
    if actual.is_some() || gpu.get("shared_memory").and_then(Value::as_bool) == Some(true) {
        gpu.insert("mhz".into(), Value::from(actual));
    }
    gpu.insert("requested_mhz".into(), Value::from(requested));
    gpu.insert("max_mhz".into(), Value::from(max));
}

fn bytes(value: &str) -> Option<u64> {
    let mut parts = value.split_ascii_whitespace();
    let n = parts.next()?.parse::<u64>().ok()?;
    let scale = match parts.next() {
        None | Some("B" | "bytes") => 1,
        Some("KiB") => 1024,
        Some("MiB") => 1024 * 1024,
        Some("GiB") => 1024 * 1024 * 1024,
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    n.checked_mul(scale)
}

fn client_memory(text: &str, pci: &str) -> Option<(u64, u64)> {
    let mut client = None;
    let mut device = None;
    let mut resident = None::<u64>;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "drm-pdev" => device = Some(value),
            "drm-client-id" => client = value.parse::<u64>().ok(),
            _ => {
                let Some(region) = key.strip_prefix("drm-resident-") else {
                    continue;
                };
                if region == "memory"
                    || region
                        .strip_prefix("system")
                        .is_some_and(|i| i.bytes().all(|c| c.is_ascii_digit()))
                {
                    resident = Some(resident.unwrap_or_default().checked_add(bytes(value)?)?);
                }
            }
        }
    }
    if !device?.eq_ignore_ascii_case(pci) {
        return None;
    }
    Some((client?, resident?))
}

// Group duplicated descriptors by client within one PCI device. The kernel
// doesn't expose buffer identities in fdinfo, so an imported buffer may
// contribute to more than one client. This is an estimate, not a VRAM limit.
fn resident_mib(pci: &str, infos: impl Iterator<Item = String>) -> Option<f64> {
    let mut clients = HashSet::new();
    let mut total = 0u64;
    for (id, size) in infos.filter_map(|text| client_memory(&text, pci)) {
        if clients.insert(id) {
            total = total.checked_add(size)?;
        }
    }
    (!clients.is_empty()).then_some(total as f64 / MIB)
}

#[derive(Default)]
pub(super) struct SharedMemory {
    devices: HashMap<String, Descriptors>,
}

struct Descriptors {
    scanned: Instant,
    paths: Vec<PathBuf>,
}

impl SharedMemory {
    pub(super) fn sample(&mut self, pci: &str, dev: &Path) -> Option<f64> {
        let descriptors = self
            .devices
            .entry(pci.to_owned())
            .or_insert_with(|| discover(dev));
        // Rediscover clients periodically. Reread counters, device and client
        // ID on every sample because a process can reuse a descriptor number.
        if descriptors.scanned.elapsed() >= Duration::from_secs(5) {
            *descriptors = discover(dev);
        }
        resident_mib(
            pci,
            descriptors
                .paths
                .iter()
                .filter_map(|p| fs::read_to_string(p).ok()),
        )
    }
}

fn discover(dev: &Path) -> Descriptors {
    let nodes: HashSet<PathBuf> = entries(&dev.join("drm"))
        .filter(|e| {
            let name = e.file_name();
            let Some(name) = name.to_str() else {
                return false;
            };
            ["card", "renderD"].iter().any(|prefix| {
                name.strip_prefix(prefix)
                    .is_some_and(|s| s.parse::<u32>().is_ok())
            })
        })
        .map(|e| Path::new("/dev/dri").join(e.file_name()))
        .collect();
    let mut paths = Vec::new();
    if !nodes.is_empty() {
        for process in entries(Path::new("/proc")) {
            if !process
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
            {
                continue;
            }
            let pid = process.path();
            for fd in entries(&pid.join("fd")) {
                if fs::read_link(fd.path()).is_ok_and(|target| nodes.contains(&target)) {
                    paths.push(pid.join("fdinfo").join(fd.file_name()));
                }
            }
        }
    }
    Descriptors {
        scanned: Instant::now(),
        paths,
    }
}

fn entries(dir: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(dir).into_iter().flatten().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PCI: &str = "0000:00:02.0";

    fn entry(client: u32, fields: &str) -> String {
        format!("drm-driver: i915\ndrm-client-id: {client}\ndrm-pdev: {PCI}\n{fields}\n")
    }

    #[test]
    fn resident_memory_counts_each_client_once_on_the_selected_gpu() {
        let first = entry(
            100,
            "drm-total-system0: 107 MiB\ndrm-shared-system0: 91 MiB\ndrm-resident-system0: 3 MiB\ndrm-resident-stolen-system0: 4 MiB\ndrm-resident-local0: 5 MiB",
        );
        let other = entry(2, "drm-resident-system0: 67 MiB").replace(PCI, "0000:01:00.0");
        let second = entry(
            101,
            "drm-resident-system0: 512 KiB\ndrm-resident-system1: 262144",
        );
        let client = entry(102, "drm-resident-system: 512 KiB");
        let infos = [
            other,
            first.clone(),
            first,
            client,
            second,
            entry(103, "drm-resident-system0: 0"),
        ];
        assert_eq!(resident_mib(PCI, infos.into_iter()), Some(4.25));
    }

    #[test]
    fn missing_memory_is_not_a_zero_reading() {
        for fields in [
            "drm-total-system0: 2 MiB",
            "drm-resident-system0: -5 KiB",
            "drm-resident-system0: 5 Hz",
            "drm-resident-system0: 18446744073709551615 MiB",
            "drm-resident-system0: 4 MiB extra",
            "drm-resident-system-other: 32 MiB",
        ] {
            assert_eq!(client_memory(&entry(1, fields), PCI), None);
        }
        assert_eq!(resident_mib(PCI, std::iter::empty()), None);
        assert_eq!(
            client_memory("drm-pdev: 0000:00:02.0\ndrm-resident-system0: 0", PCI),
            None
        );
        assert_eq!(
            client_memory(&entry(1, "drm-resident-memory: 0"), PCI),
            Some((1, 0))
        );
        assert_eq!(bytes("4 GiB"), Some(1 << 32));
        assert_eq!(bytes("128 B"), Some(128));
    }

    #[test]
    fn actual_clock_is_distinct_from_the_governor_request() {
        let temp = tempfile::tempdir().unwrap();
        let dev = temp.path();
        let card = dev.join("drm/card6");
        let gt = card.join("gt/gt0");
        fs::create_dir_all(&gt).unwrap();
        let mut gpu = Map::new();
        gpu.insert("shared_memory".into(), Value::Bool(true));
        fs::write(card.join("gt_cur_freq_mhz"), "350").unwrap();
        clocks(dev, Some(&card), &mut gpu);
        assert!(gpu["mhz"].is_null());
        assert_eq!(gpu["requested_mhz"], 350);
        fs::write(card.join("gt_act_freq_mhz"), "850").unwrap();
        fs::write(gt.join("rps_act_freq_mhz"), "0").unwrap();
        fs::write(gt.join("rps_cur_freq_mhz"), "583").unwrap();
        fs::write(gt.join("rps_max_freq_mhz"), "1450").unwrap();
        clocks(dev, Some(&card), &mut gpu);
        assert_eq!(gpu["mhz"], 0);
        assert_eq!(gpu["requested_mhz"], 583);
        assert_eq!(gpu["max_mhz"], 1450);
        fs::write(gt.join("rps_act_freq_mhz"), "650\n").unwrap();
        clocks(dev, Some(&card), &mut gpu);
        assert_eq!(gpu["mhz"], 650);
        let freq = dev.join("tile0/gt0/freq0");
        fs::create_dir_all(&freq).unwrap();
        fs::write(freq.join("act_freq"), "901").unwrap();
        fs::write(freq.join("cur_freq"), "1300").unwrap();
        clocks(dev, None, &mut gpu);
        assert_eq!(gpu["mhz"], 901);
        assert_eq!(gpu["requested_mhz"], 1300);
        assert!(integrated(PCI, Some("xe")));
        assert!(integrated(PCI, Some("i915")));
        assert!(!integrated("0000:01:00.0", Some("i915")));
        assert!(!integrated(PCI, Some("amdgpu")));
    }
}
