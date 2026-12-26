// SPDX-License-Identifier: GPL-3.0-only
//! Read vendor, device and subsystem names from the system PCI ID database.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

const DATABASES: &[&str] = &["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"];
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_VENDORS: usize = 16384;

#[derive(Clone, PartialEq, Eq)]
struct FileVersion {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
}

impl FileVersion {
    fn from_meta(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: m.mtime(),
            mtime_ns: m.mtime_nsec(),
            ctime: m.ctime(),
            ctime_ns: m.ctime_nsec(),
        }
    }
}

struct PciIndex {
    // vendor_hex_lower -> (vendor_name, raw device lines slice)
    data: Vec<u8>,
    vendors: HashMap<[u8; 4], (Option<String>, usize, usize)>,
}

impl PciIndex {
    fn parse(data: Vec<u8>) -> Self {
        let mut vendors = HashMap::new();
        let mut pos = 0;
        let len = data.len();
        let mut current_vendor: Option<([u8; 4], Option<String>, usize)> = None;

        while pos < len {
            let line_start = pos;
            let line_end = data[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|i| pos + i)
                .unwrap_or(len);
            let next_pos = if line_end < len { line_end + 1 } else { len };
            let line = &data[line_start..line_end];

            if !line.is_empty() && !matches!(line[0], b'#' | b'\t' | b'\r' | b'\n') {
                if let Some((key, name, dev_start)) = current_vendor.take() {
                    vendors.insert(key, (name, dev_start, line_start));
                }
                if vendors.len() >= MAX_VENDORS {
                    break;
                }
                if line.len() >= 6 && is_hex4(&line[..4]) && line[4].is_ascii_whitespace() {
                    let mut key = [0u8; 4];
                    for (dst, &src) in key.iter_mut().zip(&line[..4]) {
                        *dst = src.to_ascii_lowercase();
                    }
                    let rest = &line[4..];
                    let name = clean_name(rest);
                    current_vendor = Some((key, name, next_pos));
                }
            }
            pos = next_pos;
        }
        if let Some((key, name, dev_start)) = current_vendor.take()
            && vendors.len() < MAX_VENDORS
        {
            vendors.insert(key, (name, dev_start, len));
        }
        Self { data, vendors }
    }

    fn find(&self, vendor: [u8; 4], device: [u8; 4], sub: Option<([u8; 4], [u8; 4])>) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let entry = self.vendors.get(&vendor);
        if let Some((Some(vname), _, _)) = entry {
            out.insert("vendor".into(), vname.clone());
        }
        if let Some((subv, _)) = sub
            && let Some((Some(sname), _, _)) = self.vendors.get(&subv)
        {
            out.insert("subvendor".into(), sname.clone());
        }
        let Some((_, start, end)) = entry else {
            return out;
        };
        let slice = &self.data[*start..*end];
        let mut selected = false;
        for line in slice.split(|&b| b == b'\n') {
            if let Some(rest) = line.strip_prefix(b"\t\t") {
                if selected
                    && let Some((subv, subd)) = sub
                    && rest.len() >= 11
                    && is_hex4(&rest[..4])
                    && rest[4].is_ascii_whitespace()
                {
                    let trimmed = trim_ascii_start(&rest[4..]);
                    if trimmed.len() >= 5 && is_hex4(&trimmed[..4]) && trimmed[4].is_ascii_whitespace()
                    {
                        if eq_hex4(&rest[..4], &subv) && eq_hex4(&trimmed[..4], &subd) {
                            if let Some(s) = clean_name(&trimmed[4..]) {
                                out.insert("subsystem".into(), s);
                            }
                            break;
                        }
                    }
                }
            } else if let Some(rest) = line.strip_prefix(b"\t") {
                if selected {
                    break;
                }
                if rest.len() >= 6 && is_hex4(&rest[..4]) && rest[4].is_ascii_whitespace() && eq_hex4(&rest[..4], &device) {
                    if let Some(m) = clean_name(&rest[4..]) {
                        out.insert("model".into(), m);
                    }
                    if sub.is_none() {
                        break;
                    }
                    selected = true;
                }
            }
        }
        out
    }
}

fn is_hex4(b: &[u8]) -> bool {
    b.len() == 4 && b.iter().all(u8::is_ascii_hexdigit)
}

fn eq_hex4(a: &[u8], lower_b: &[u8; 4]) -> bool {
    a.len() == 4
        && a.iter()
            .zip(lower_b.iter())
            .all(|(&x, &y)| x.to_ascii_lowercase() == y)
}

fn trim_ascii_start(mut b: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = b.split_first() {
        if first.is_ascii_whitespace() {
            b = rest;
        } else {
            break;
        }
    }
    b
}

fn clean_name(raw: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(raw);
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.chars().take(160).collect())
}

fn parse_pair(s: &str) -> Option<([u8; 4], [u8; 4])> {
    let b = s.as_bytes();
    if b.len() != 9 || b[4] != b':' || !is_hex4(&b[..4]) || !is_hex4(&b[5..9]) {
        return None;
    }
    let mut a = [0u8; 4];
    let mut c = [0u8; 4];
    for i in 0..4 {
        a[i] = b[i].to_ascii_lowercase();
        c[i] = b[5 + i].to_ascii_lowercase();
    }
    Some((a, c))
}

fn trusted(m: &fs::Metadata) -> bool {
    m.uid() == 0 && (m.mode() & 0o022) == 0
}

type CacheMap = HashMap<String, (FileVersion, Arc<PciIndex>)>;

fn cache() -> &'static Mutex<CacheMap> {
    static CACHE: OnceLock<Mutex<CacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_index(path: &Path, expected: &FileVersion) -> Option<Arc<PciIndex>> {
    let key = path.to_string_lossy().into_owned();
    {
        let guard = cache().lock().ok()?;
        if let Some((ver, idx)) = guard.get(&key)
            && ver == expected
        {
            return Some(idx.clone());
        }
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta1 = file.metadata().ok()?;
    if FileVersion::from_meta(&meta1) != *expected {
        return None;
    }
    let mut data = Vec::with_capacity(expected.size as usize);
    let mut limited = (&mut file).take(MAX_BYTES + 1);
    limited.read_to_end(&mut data).ok()?;
    let meta2 = file.metadata().ok()?;
    if data.len() as u64 != expected.size || FileVersion::from_meta(&meta2) != *expected {
        return None;
    }
    let idx = Arc::new(PciIndex::parse(data));
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= 2 {
            guard.clear();
        }
        guard.insert(key, (expected.clone(), idx.clone()));
    }
    Some(idx)
}

pub fn lookup(pci_id: &str, subsystem_id: Option<&str>) -> HashMap<String, String> {
    let Some((vendor, device)) = parse_pair(pci_id) else {
        return HashMap::new();
    };
    let sub = subsystem_id.and_then(parse_pair);
    let is_root = unsafe { libc::geteuid() == 0 };
    let mut result = HashMap::new();
    for db in DATABASES {
        let path = Path::new(db);
        let Ok(info) = fs::symlink_metadata(path) else {
            continue;
        };
        if !info.file_type().is_file() || info.size() == 0 || info.size() > MAX_BYTES {
            continue;
        }
        if is_root {
            let Some(parent) = path.parent() else { continue };
            let Ok(pinfo) = fs::symlink_metadata(parent) else {
                continue;
            };
            if !pinfo.file_type().is_dir() || !trusted(&pinfo) || !trusted(&info) {
                continue;
            }
        }
        let ver = FileVersion::from_meta(&info);
        let Some(idx) = load_index(path, &ver) else {
            continue;
        };
        let names = idx.find(vendor, device, sub);
        if names.contains_key("model") {
            return names;
        }
        if result.is_empty() || names.contains_key("vendor") {
            result = names;
        }
    }
    result
}
