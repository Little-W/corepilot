// SPDX-License-Identifier: GPL-3.0-only
//! Intel GT clocks and resident system memory reported by visible DRM clients.

use super::{MIB, read_int};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::c_char;
use std::fs::{self, File};
use std::io::Read;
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
#[cfg(test)]
fn resident_mib_from<'a>(pci: &str, infos: impl Iterator<Item = &'a str>) -> Option<f64> {
    let mut clients = HashSet::new();
    let mut total = 0u64;
    for (id, size) in infos.filter_map(|text| client_memory(text, pci)) {
        if clients.insert(id) {
            total = total.checked_add(size)?;
        }
    }
    (!clients.is_empty()).then_some(total as f64 / MIB)
}

#[cfg(test)]
fn resident_mib(pci: &str, infos: impl Iterator<Item = String>) -> Option<f64> {
    let owned: Vec<String> = infos.collect();
    resident_mib_from(pci, owned.iter().map(String::as_str))
}

#[derive(Default)]
pub(super) struct SharedMemory {
    devices: HashMap<String, Descriptors>,
    buf: String,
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
        let mut clients = HashSet::new();
        let mut total = 0u64;
        for path in &descriptors.paths {
            self.buf.clear();
            let Ok(mut file) = File::open(path) else {
                continue;
            };
            if file.read_to_string(&mut self.buf).is_err() {
                continue;
            }
            if let Some((id, size)) = client_memory(&self.buf, pci)
                && clients.insert(id)
            {
                total = total.checked_add(size)?;
            }
        }
        (!clients.is_empty()).then_some(total as f64 / MIB)
    }
}

fn target_matches_node(link_cstr: &[u8], nodes: &[Vec<u8>], target_buf: &mut [u8; 64]) -> bool {
    let n = unsafe {
        libc::readlink(
            link_cstr.as_ptr().cast::<c_char>(),
            target_buf.as_mut_ptr().cast::<c_char>(),
            target_buf.len(),
        )
    };
    if n <= 0 || (n as usize) >= target_buf.len() {
        return false;
    }
    let target = &target_buf[..n as usize];
    target.starts_with(b"/dev/dri/") && nodes.iter().any(|node| node.as_slice() == target)
}

fn discover(dev: &Path) -> Descriptors {
    let nodes: Vec<Vec<u8>> = entries(&dev.join("drm"))
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_str()?;
            ["card", "renderD"].iter().any(|prefix| {
                s.strip_prefix(prefix)
                    .is_some_and(|rest| rest.parse::<u32>().is_ok())
            })
            .then(|| format!("/dev/dri/{s}").into_bytes())
        })
        .collect();
    let mut paths = Vec::new();
    if !nodes.is_empty() {
        let mut link_cstr = Vec::with_capacity(64);
        let mut target_buf = [0u8; 64];
        let mut fd_dir = String::with_capacity(32);
        for process in entries(Path::new("/proc")) {
            let pid_os = process.file_name();
            let pid_bytes = pid_os.as_encoded_bytes();
            if pid_bytes.is_empty() || !pid_bytes.iter().all(u8::is_ascii_digit) {
                continue;
            }
            let Ok(pid_str) = std::str::from_utf8(pid_bytes) else {
                continue;
            };
            fd_dir.clear();
            fd_dir.push_str("/proc/");
            fd_dir.push_str(pid_str);
            fd_dir.push_str("/fd");
            let Ok(fds) = fs::read_dir(&fd_dir) else {
                continue;
            };
            let prefix_len = fd_dir.len();
            link_cstr.clear();
            link_cstr.extend_from_slice(fd_dir.as_bytes());
            link_cstr.push(b'/');
            for fd in fds.flatten() {
                let fd_os = fd.file_name();
                let fd_bytes = fd_os.as_encoded_bytes();
                if fd_bytes.is_empty() || !fd_bytes.iter().all(u8::is_ascii_digit) {
                    continue;
                }
                link_cstr.truncate(prefix_len + 1);
                link_cstr.extend_from_slice(fd_bytes);
                link_cstr.push(0);
                if target_matches_node(&link_cstr, &nodes, &mut target_buf) {
                    let Ok(fd_str) = std::str::from_utf8(fd_bytes) else {
                        continue;
                    };
                    let mut info_path = String::with_capacity(prefix_len + 8 + fd_str.len());
                    info_path.push_str("/proc/");
                    info_path.push_str(pid_str);
                    info_path.push_str("/fdinfo/");
                    info_path.push_str(fd_str);
                    paths.push(PathBuf::from(info_path));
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

    #[test]
    fn target_matches_node_compares_symlink_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("fd0");
        std::os::unix::fs::symlink("/dev/dri/renderD128", &link).unwrap();
        let mut cstr = link.to_string_lossy().into_owned().into_bytes();
        cstr.push(0);
        let mut buf = [0u8; 64];
        assert!(target_matches_node(&cstr, &[b"/dev/dri/renderD128".to_vec()], &mut buf));
        assert!(!target_matches_node(&cstr, &[b"/dev/dri/renderD129".to_vec()], &mut buf));
    }
}
