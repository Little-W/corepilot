// SPDX-License-Identifier: GPL-3.0-only
//! Bounded, read-only Linux board and DIMM inventory (DMTF DSP0134 3.8.0).

use crate::pci_names;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MIB: f64 = 1_048_576.0;
const MIB_U64: u64 = 1 << 20;

const CHASSIS: &[Option<&str>] = &[
    Some("Other"), None, Some("Desktop"), Some("Low-profile desktop"), Some("Pizza box"),
    Some("Mini tower"), Some("Tower"), Some("Portable"), Some("Laptop"), Some("Notebook"),
    Some("Handheld"), Some("Docking station"), Some("All-in-one"), Some("Subnotebook"),
    Some("Space-saving"), Some("Lunch box"), Some("Server"), Some("Expansion chassis"),
    Some("Subchassis"), Some("Bus expansion"), Some("Peripheral chassis"), Some("RAID"),
    Some("Rack mount"), Some("Sealed PC"), Some("Multi-system"), Some("CompactPCI"),
    Some("AdvancedTCA"), Some("Blade"), Some("Blade enclosure"), Some("Tablet"),
    Some("Convertible"), Some("Detachable"), Some("IoT gateway"), Some("Embedded PC"),
    Some("Mini PC"), Some("Stick PC"),
];

const UPGRADES: &[Option<&str>] = &[
    Some("Other"), None, Some("Daughter board"), Some("ZIF"), Some("Replaceable piggyback"),
    Some("None"), Some("LIF"), Some("Slot 1"), Some("Slot 2"), Some("Socket 370"),
    Some("Slot A"), Some("Slot M"), Some("Socket 423"), Some("Socket A"), Some("Socket 478"),
    Some("Socket 754"), Some("Socket 940"), Some("Socket 939"), Some("mPGA604"), Some("LGA771"),
    Some("LGA775"), Some("S1"), Some("AM2"), Some("Socket F"), Some("LGA1366"), Some("G34"),
    Some("AM3"), Some("C32"), Some("LGA1156"), Some("LGA1567"), Some("PGA988A"),
    Some("BGA1288"), Some("rPGA988B"), Some("BGA1023"), Some("BGA1224"), Some("BGA1155"),
    Some("LGA1356"), Some("LGA2011"), Some("FS1"), Some("FS2"), Some("FM1"), Some("FM2"),
    Some("LGA2011-3"), Some("LGA1356-3"), Some("LGA1150"), Some("BGA1168"), Some("BGA1234"),
    Some("BGA1364"), Some("AM4"), Some("LGA1151"), Some("BGA1356"), Some("BGA1440"),
    Some("BGA1515"), Some("LGA3647-1"), Some("SP3"), Some("SP3r2"), Some("LGA2066"),
    Some("BGA1392"), Some("BGA1510"), Some("BGA1528"), Some("LGA4189"), Some("LGA1200"),
    Some("LGA4677"), Some("LGA1700"), Some("BGA1744"), Some("BGA1781"), Some("BGA1211"),
    Some("BGA2422"), Some("LGA1211"), Some("LGA2422"), Some("LGA5773"), Some("BGA5773"),
    Some("AM5"), Some("SP5"), Some("SP6"), Some("BGA883"), Some("BGA1190"), Some("BGA4129"),
    Some("LGA4710"), Some("LGA7529"),
];

const FORMS: &[Option<&str>] = &[
    Some("Other"), None, Some("SIMM"), Some("SIP"), Some("Chip"), Some("DIP"), Some("ZIP"),
    Some("Proprietary card"), Some("DIMM"), Some("TSOP"), Some("Row of chips"), Some("RIMM"),
    Some("SODIMM"), Some("SRIMM"), Some("FB-DIMM"), Some("Die"),
];

const TYPES: &[Option<&str>] = &[
    Some("Other"), None, Some("DRAM"), Some("EDRAM"), Some("VRAM"), Some("SRAM"), Some("RAM"),
    Some("ROM"), Some("Flash"), Some("EEPROM"), Some("FEPROM"), Some("EPROM"), Some("CDRAM"),
    Some("3DRAM"), Some("SDRAM"), Some("SGRAM"), Some("RDRAM"), Some("DDR"), Some("DDR2"),
    Some("DDR2 FB-DIMM"), None, None, None, Some("DDR3"), Some("FBD2"), Some("DDR4"),
    Some("LPDDR"), Some("LPDDR2"), Some("LPDDR3"), Some("LPDDR4"),
    Some("Logical non-volatile"), Some("HBM"), Some("HBM2"), Some("DDR5"), Some("LPDDR5"),
    Some("HBM3"),
];

const DETAIL: &[Option<&str>] = &[
    Some("Other"), None, Some("Fast-paged"), Some("Static column"), Some("Pseudo-static"),
    Some("RAMBus"), Some("Synchronous"), Some("CMOS"), Some("EDO"), Some("Window DRAM"),
    Some("Cache DRAM"), Some("Non-volatile"), Some("Registered"), Some("Unbuffered"),
    Some("LRDIMM"),
];

const TECH: &[Option<&str>] = &[
    Some("Other"), None, Some("DRAM"), Some("NVDIMM-N"), Some("NVDIMM-F"), Some("NVDIMM-P"),
    Some("Intel Optane"),
];

const MODES: &[Option<&str>] = &[
    Some("Other"), None, Some("Volatile memory"), Some("Byte-accessible persistent memory"),
    Some("Block-accessible persistent memory"),
];

const BOARD_TYPES: &[Option<&str>] = &[
    Some("Other"), None, Some("Server blade"), Some("Connectivity switch"),
    Some("System module"), Some("Processor module"), Some("I/O module"), Some("Memory module"),
    Some("Daughterboard"), Some("Motherboard"), Some("Processor/memory module"),
    Some("Processor/I/O module"), Some("Interconnect"),
];

const ARRAY_LOCATIONS: &[Option<&str>] = &[
    Some("Other"), None, Some("Motherboard"), Some("ISA"), Some("EISA"), Some("PCI"),
    Some("MCA"), Some("PCMCIA"), Some("Proprietary"), Some("NuBus"),
];

const ARRAY_USES: &[Option<&str>] = &[
    Some("Other"), None, Some("System Memory"), Some("Video Memory"), Some("Flash Memory"),
    Some("Non-volatile RAM"), Some("Cache Memory"),
];

const ARRAY_ECC: &[Option<&str>] = &[
    Some("Other"), None, Some("None"), Some("Parity"), Some("Single-bit ECC"),
    Some("Multi-bit ECC"), Some("CRC"),
];

fn jedec_lookup(bank: u16, code: u8) -> Option<&'static str> {
    if code.count_ones() % 2 == 0 {
        return None;
    }
    match (bank, code & 0x7F) {
        (1, 44) => Some("Micron"),
        (1, 45) => Some("SK hynix"),
        (1, 78) => Some("Samsung"),
        (2, 24) => Some("Kingston"),
        (2, 79) => Some("Transcend"),
        (2, 122) => Some("Apacer"),
        (3, 30) => Some("Corsair"),
        (3, 126) => Some("Elpida"),
        (4, 11) => Some("Nanya"),
        (4, 37) => Some("Kingmax"),
        (5, 67) => Some("Ramaxel"),
        (5, 72) => Some("Powerchip"),
        (5, 75) => Some("ADATA"),
        (5, 77) => Some("G.Skill"),
        (5, 111) => Some("Team Group"),
        (6, 27) => Some("Crucial"),
        _ => None,
    }
}

fn manufacturer_name(value: Option<&str>, module_id: Option<u16>, udev_id: Option<&str>) -> Option<&'static str> {
    if let Some(s) = udev_id
        && let Some(rest) = s.strip_prefix("Bank ")
        && let Some((bank_s, hex_s)) = rest.split_once(", Hex 0x")
        && (1..=3).contains(&bank_s.len())
        && !bank_s.starts_with('0')
        && bank_s.bytes().all(|b| b.is_ascii_digit())
        && hex_s.len() == 2
        && hex_s.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let bank: u16 = bank_s.parse().ok()?;
        let code = u8::from_str_radix(hex_s, 16).ok()?;
        return jedec_lookup(bank, code);
    }
    let id = match module_id {
        Some(v) if v != 0 && v != 0xFFFF => v,
        _ => {
            let raw = value?;
            let hex = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")).unwrap_or(raw);
            if !matches!(hex.len(), 4 | 8 | 12) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let b0 = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let b1 = u8::from_str_radix(&hex[2..4], 16).ok()?;
            u16::from_le_bytes([b0, b1])
        }
    };
    jedec_lookup((id & 0x7F) + 1, (id >> 8) as u8)
}

fn read_bytes(path: &Path, limit: usize) -> Vec<u8> {
    let Ok(mut file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    if !meta.file_type().is_file() {
        return Vec::new();
    }
    let mut data = Vec::new();
    if (&mut file).take((limit + 1) as u64).read_to_end(&mut data).is_err() || data.len() > limit {
        return Vec::new();
    }
    data
}

fn looks_like_uuid_or_hex32(s: &str) -> bool {
    let b = s.as_bytes();
    for i in 0..b.len() {
        // 8-4-4-4-12 UUID
        if i + 36 <= b.len()
            && b[i + 8] == b'-'
            && b[i + 13] == b'-'
            && b[i + 18] == b'-'
            && b[i + 23] == b'-'
            && b[i..i + 8].iter().all(u8::is_ascii_hexdigit)
            && b[i + 9..i + 13].iter().all(u8::is_ascii_hexdigit)
            && b[i + 14..i + 18].iter().all(u8::is_ascii_hexdigit)
            && b[i + 19..i + 23].iter().all(u8::is_ascii_hexdigit)
            && b[i + 24..i + 36].iter().all(u8::is_ascii_hexdigit)
        {
            return true;
        }
        // word-bounded 32 hex chars
        if i + 32 <= b.len()
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric() && b[i - 1] != b'_')
            && (i + 32 == b.len() || !b[i + 32].is_ascii_alphanumeric() && b[i + 32] != b'_')
            && b[i..i + 32].iter().all(u8::is_ascii_hexdigit)
        {
            return true;
        }
    }
    false
}

fn clean_str(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || collapsed.chars().any(char::is_control) {
        return None;
    }
    let lowered = collapsed.to_ascii_lowercase();
    let stripped = lowered.trim_matches(|c| c == '.' || c == ' ');
    if matches!(
        stripped,
        "" | "unknown"
            | "undefined"
            | "none"
            | "n/a"
            | "not applicable"
            | "default string"
            | "to be filled by o.e.m"
            | "not specified"
            | "system manufacturer"
            | "system product name"
            | "system version"
            | "base board product name"
            | "base board manufacturer"
            | "out of spec"
    ) {
        return None;
    }
    if looks_like_uuid_or_hex32(&collapsed) {
        return None;
    }
    let mut end = collapsed.len().min(96);
    while end > 0 && !collapsed.is_char_boundary(end) {
        end -= 1;
    }
    Some(collapsed[..end].to_string())
}

fn clean_bytes(raw: &[u8]) -> Option<String> {
    clean_str(&String::from_utf8_lossy(raw))
}

fn read_text(path: &Path) -> Option<String> {
    clean_bytes(&read_bytes(path, 4096))
}

fn positive_u64(v: Option<u64>, limit: u64) -> Option<u64> {
    v.filter(|&x| x > 0 && x <= limit)
}

fn positive_str(s: &str, limit: u64) -> Option<u64> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    positive_u64(s.parse::<u64>().ok(), limit)
}

fn enum_lookup(names: &[Option<&'static str>], code: Option<u64>) -> Option<&'static str> {
    let c = code? as usize;
    if c == 0 || c > names.len() {
        return None;
    }
    names[c - 1]
}

fn flags_lookup(names: &[Option<&'static str>], flags: Option<u64>) -> Option<String> {
    let f = flags.unwrap_or(0);
    let mut out = Vec::new();
    for (i, item) in names.iter().enumerate() {
        if let Some(name) = item
            && (f & (1u64 << (i + 1))) != 0
        {
            out.push(*name);
        }
    }
    if out.is_empty() { None } else { Some(out.join(", ")) }
}

fn version_pair(major: Option<u64>, minor: Option<u64>) -> Option<String> {
    let (maj, min) = (major?, minor?);
    if maj != 255 && min != 255 && (maj != 0 || min != 0) {
        Some(format!("{maj}.{min}"))
    } else {
        None
    }
}

fn smbios_version() -> Option<String> {
    let data = read_bytes(Path::new("/sys/firmware/dmi/tables/smbios_entry_point"), 64);
    if data.starts_with(b"_SM3_") && data.len() >= 24 {
        let len = data[6] as usize;
        if (24..=data.len()).contains(&len) {
            let sum: u8 = data[..len].iter().copied().fold(0u8, u8::wrapping_add);
            if sum == 0 && data[7] >= 3 {
                return Some(format!("{}.{}.{}", data[7], data[8], data[9]));
            }
        }
    }
    if data.starts_with(b"_SM_") && data.len() >= 31 {
        let len = data[5] as usize;
        if (30..=data.len()).contains(&len) && &data[16..21] == b"_DMI_" {
            let s1: u8 = data[..len].iter().copied().fold(0u8, u8::wrapping_add);
            let s2: u8 = data[16..31].iter().copied().fold(0u8, u8::wrapping_add);
            if s1 == 0 && s2 == 0 {
                return version_pair(Some(data[6] as u64), Some(data[7] as u64));
            }
        }
    }
    None
}

fn boot_info() -> Map<String, Value> {
    let efi = Path::new("/sys/firmware/efi");
    let uefi = match fs::metadata(efi) {
        Ok(m) => Some(m.file_type().is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if efi.parent().is_some_and(Path::is_dir) { Some(false) } else { None }
        }
        Err(_) => None,
    };
    let mut secure = None;
    if uefi == Some(true) {
        let data = read_bytes(
            &efi.join("efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"),
            5,
        );
        if data.len() == 5 && matches!(data[4], 0 | 1) {
            secure = Some(data[4] == 1);
        }
    }
    let mut m = Map::new();
    m.insert("uefi".into(), uefi.map(Value::Bool).unwrap_or(Value::Null));
    m.insert("secure_boot".into(), secure.map(Value::Bool).unwrap_or(Value::Null));
    m.insert("smbios".into(), smbios_version().map(Value::String).unwrap_or(Value::Null));
    m
}

fn insert_opt<T: Into<Value>>(m: &mut Map<String, Value>, k: &str, v: Option<T>) {
    if let Some(val) = v {
        m.insert(k.to_string(), val.into());
    }
}

fn parse_record(kind: u8, data: &[u8]) -> Option<Map<String, Value>> {
    let min_len = match kind {
        0 => 18, 1 => 8, 2 => 8, 3 => 9, 4 => 26, 16 => 15, 17 => 21, _ => return None,
    };
    if data.len() < 4 || data[0] != kind {
        return None;
    }
    let length = data[1] as usize;
    if length < min_len || length > data.len() {
        return None;
    }
    let tail = &data[length..];
    let str_end = tail
        .windows(2)
        .position(|w| w == [0, 0])
        .unwrap_or(tail.len());
    let strings: Vec<&[u8]> = tail[..str_end].split(|&b| b == 0).take(255).collect();

    let number = |offset: usize, size: usize| -> Option<u64> {
        if offset + size > length {
            return None;
        }
        let mut val = 0u64;
        for i in 0..size {
            val |= (data[offset + i] as u64) << (8 * i);
        }
        Some(val)
    };

    let private_offsets: &[usize] = match kind {
        1 => &[7],
        2 => &[7, 8],
        3 => &[7, 8],
        4 => &[32, 33],
        17 => &[24, 25],
        _ => &[],
    };
    let private: BTreeSet<u64> = private_offsets
        .iter()
        .filter_map(|&off| number(off, 1))
        .collect();

    let text = |offset: usize| -> Option<String> {
        let idx = number(offset, 1)?;
        if idx > 0 && (idx as usize) <= strings.len() && !private.contains(&idx) {
            clean_bytes(strings[(idx - 1) as usize])
        } else {
            None
        }
    };

    let mut out = Map::new();
    match kind {
        0 => {
            let size = number(9, 1)?;
            let rom = if size == 255 && length >= 26 {
                let extra = number(24, 2).unwrap_or(0);
                let unit = extra >> 14;
                if unit <= 1 {
                    let v = (extra & 0x3FFF) as f64 * if unit == 0 { 1.0 } else { 1024.0 };
                    if v > 0.0 { Some(v) } else { None }
                } else {
                    None
                }
            } else {
                let v = (size + 1) as f64 / 16.0;
                if v > 0.0 { Some(v) } else { None }
            };
            insert_opt(&mut out, "vendor", text(4));
            insert_opt(&mut out, "version", text(5));
            insert_opt(&mut out, "date", text(8));
            insert_opt(&mut out, "rom_mib", rom);
            insert_opt(&mut out, "release", version_pair(number(20, 1), number(21, 1)));
            insert_opt(&mut out, "ec_release", version_pair(number(22, 1), number(23, 1)));
            if length >= 20 {
                insert_opt(&mut out, "uefi_capable", number(19, 1).map(|v| (v & 8) != 0));
            }
        }
        1 => {
            insert_opt(&mut out, "vendor", text(4));
            insert_opt(&mut out, "product", text(5));
            insert_opt(&mut out, "version", text(6));
            insert_opt(&mut out, "family", text(26));
        }
        2 => {
            insert_opt(&mut out, "vendor", text(4));
            insert_opt(&mut out, "name", text(5));
            insert_opt(&mut out, "version", text(6));
            insert_opt(&mut out, "type", enum_lookup(BOARD_TYPES, number(13, 1)));
        }
        3 => {
            insert_opt(&mut out, "vendor", text(4));
            insert_opt(&mut out, "type", enum_lookup(CHASSIS, number(5, 1).map(|v| v & 127)));
            insert_opt(&mut out, "version", text(6));
            insert_opt(&mut out, "height_u", positive_u64(number(17, 1), 254));
        }
        4 => {
            let status = number(24, 1)?;
            let populated = (status & 64) != 0;
            insert_opt(&mut out, "socket", text(4));
            out.insert("populated".into(), Value::Bool(populated));
            insert_opt(&mut out, "upgrade", enum_lookup(UPGRADES, number(25, 1)));
            let st_str = if populated {
                match status & 7 {
                    1 => Some("Enabled"),
                    2 => Some("Disabled by user"),
                    3 => Some("Disabled by firmware"),
                    4 => Some("Idle"),
                    7 => Some("Other"),
                    _ => None,
                }
            } else {
                Some("Empty")
            };
            insert_opt(&mut out, "status", st_str);
            if populated {
                let count = |byte: usize, ext: usize| -> Option<u64> {
                    let v = number(byte, 1)?;
                    positive_u64(if v == 255 { number(ext, 2) } else { Some(v) }, 65534)
                };
                insert_opt(&mut out, "manufacturer", text(7));
                insert_opt(&mut out, "version", text(16));
                insert_opt(&mut out, "cores", count(35, 42));
                insert_opt(&mut out, "enabled_cores", count(36, 44));
                insert_opt(&mut out, "threads", count(37, 46));
                insert_opt(&mut out, "enabled_threads", positive_u64(number(48, 2), 65534));
                insert_opt(&mut out, "max_mhz", positive_u64(number(20, 2), 65534));
                insert_opt(&mut out, "current_mhz", positive_u64(number(22, 2), 65534));
                insert_opt(&mut out, "external_mhz", positive_u64(number(18, 2), 65534));
            }
        }
        16 => {
            let cap = number(7, 4)?;
            let max_mib: Option<f64> = if cap == 0x80000000 {
                let ext = positive_u64(number(15, 8), u64::MAX - 1).unwrap_or(0);
                if ext > 0 { Some(ext as f64 / MIB) } else { None }
            } else if cap < 0x80000000 && cap > 0 {
                Some(cap as f64 / 1024.0)
            } else {
                None
            };
            let loc_code = number(4, 1);
            let loc = if loc_code == Some(0xA4) {
                Some("CXL")
            } else {
                enum_lookup(ARRAY_LOCATIONS, loc_code)
            };
            insert_opt(&mut out, "handle", number(2, 2));
            insert_opt(&mut out, "location", loc);
            insert_opt(&mut out, "use", enum_lookup(ARRAY_USES, number(5, 1)));
            insert_opt(&mut out, "ecc", enum_lookup(ARRAY_ECC, number(6, 1)));
            insert_opt(&mut out, "slots", positive_u64(number(13, 2), 65534));
            insert_opt(&mut out, "max_mib", max_mib);
            out.insert("source".into(), Value::String("dmi".into()));
        }
        17 => {
            let size = number(12, 2)?;
            insert_opt(&mut out, "slot", text(16));
            insert_opt(&mut out, "bank", text(17));
            insert_opt(&mut out, "array_handle", number(4, 2));
            out.insert("source".into(), Value::String("dmi".into()));
            out.insert("present".into(), Value::Bool(size != 0));
            if size == 0 {
                return Some(out);
            }
            let mib_val: Option<Value> = if size == 0xFFFF {
                None
            } else if size == 0x7FFF {
                positive_u64(number(28, 4), 0x7FFF_FFFF).map(Value::from)
            } else if (size & 0x8000) != 0 {
                let kb = size & 0x7FFF;
                if kb > 0 { Some(Value::from(kb as f64 / 1024.0)) } else { None }
            } else {
                Some(Value::from(size))
            };
            let speed = |off: usize, ext: usize| -> Option<u64> {
                let mut v = number(off, 2)?;
                if v == 0xFFFF {
                    v = number(ext, 4)?;
                }
                positive_u64(Some(v), 0x7FFF_FFFF)
            };
            let mfg = text(23);
            let mfg_name = manufacturer_name(mfg.as_deref(), number(44, 2).map(|v| v as u16), None);
            let rank = number(27, 1).map(|v| v & 15).filter(|&v| v > 0);
            insert_opt(&mut out, "mib", mib_val);
            insert_opt(&mut out, "width", positive_u64(number(10, 2), 65534));
            insert_opt(&mut out, "rank", rank);
            insert_opt(&mut out, "total_width", positive_u64(number(8, 2), 65534));
            insert_opt(&mut out, "type", enum_lookup(TYPES, number(18, 1)));
            insert_opt(&mut out, "form", enum_lookup(FORMS, number(14, 1)));
            insert_opt(&mut out, "rated_mt", speed(21, 84));
            insert_opt(&mut out, "mt", speed(32, 88));
            insert_opt(&mut out, "manufacturer", mfg);
            insert_opt(&mut out, "manufacturer_name", mfg_name);
            insert_opt(&mut out, "part_number", text(26));
            insert_opt(&mut out, "firmware", text(43));
            insert_opt(&mut out, "min_mv", positive_u64(number(34, 2), 65534));
            insert_opt(&mut out, "max_mv", positive_u64(number(36, 2), 65534));
            insert_opt(&mut out, "mv", positive_u64(number(38, 2), 65534));
            insert_opt(&mut out, "detail", flags_lookup(DETAIL, number(19, 2)));
            insert_opt(&mut out, "technology", enum_lookup(TECH, number(40, 1)));
            insert_opt(&mut out, "operating_mode", flags_lookup(MODES, number(41, 2)));
            for &(off, name) in &[
                (52usize, "nonvolatile_mib"),
                (60, "volatile_mib"),
                (68, "cache_mib"),
                (76, "logical_mib"),
            ] {
                if let Some(val) = positive_u64(number(off, 8), u64::MAX - 1) {
                    out.insert(name.into(), Value::from(val as f64 / MIB));
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

fn dmi_entries(kinds: &[u8]) -> BTreeMap<u8, BTreeMap<usize, Map<String, Value>>> {
    let mut result: BTreeMap<u8, BTreeMap<usize, Map<String, Value>>> =
        kinds.iter().map(|&k| (k, BTreeMap::new())).collect();
    let entries_dir = Path::new("/sys/firmware/dmi/entries");
    let Ok(rd) = fs::read_dir(entries_dir) else {
        return result;
    };
    for entry in rd.flatten().take(4096) {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        let Some((k_s, i_s)) = name.split_once('-') else { continue };
        if i_s.is_empty() || i_s.len() > 4 || !i_s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(kind) = k_s.parse::<u8>() else { continue };
        let Ok(index) = i_s.parse::<usize>() else { continue };
        let limit = match kind {
            0..=3 => 1,
            4 | 16 => 32,
            17 => 128,
            _ => continue,
        };
        if !result.contains_key(&kind) || index >= limit {
            continue;
        }
        let raw = read_bytes(&entry.path().join("raw"), 16384);
        if let Some(rec) = parse_record(kind, &raw)
            && !rec.is_empty()
        {
            result.get_mut(&kind).unwrap().insert(index, rec);
        }
    }
    result
}

fn read_udev() -> (Option<Map<String, Value>>, BTreeMap<usize, Map<String, Value>>) {
    let mut array = Map::new();
    let mut slots: BTreeMap<usize, Map<String, Value>> = BTreeMap::new();
    let mut mfg_ids: BTreeMap<usize, String> = BTreeMap::new();
    let data = read_bytes(Path::new("/run/udev/data/+dmi:id"), 256 * 1024);
    for line in data.split(|&b| b == b'\n') {
        let Some(rest) = line.strip_prefix(b"E:MEMORY_") else {
            continue;
        };
        let Some(eq) = rest.iter().position(|&b| b == b'=') else {
            continue;
        };
        let name = &rest[..eq];
        let Some(value) = clean_bytes(&rest[eq + 1..]) else {
            continue;
        };
        match name {
            b"ARRAY_LOCATION" => { array.insert("location".into(), Value::String(value)); }
            b"ARRAY_EC_TYPE" => { array.insert("ecc".into(), Value::String(value)); }
            b"ARRAY_NUM_DEVICES" => { insert_opt(&mut array, "slots", positive_str(&value, 65534)); }
            b"ARRAY_MAX_CAPACITY" => {
                if let Some(sz) = positive_str(&value, u64::MAX - 1) {
                    array.insert("max_mib".into(), Value::from(sz as f64 / MIB));
                }
            }
            _ => {
                let Some(rem) = name.strip_prefix(b"DEVICE_") else { continue };
                let Some(us) = rem.iter().position(|&b| b == b'_') else { continue };
                let idx_b = &rem[..us];
                if idx_b.is_empty() || idx_b.len() > 3 || !idx_b.iter().all(u8::is_ascii_digit) {
                    continue;
                }
                let Ok(i) = std::str::from_utf8(idx_b).unwrap_or("").parse::<usize>() else {
                    continue;
                };
                if i >= 128 {
                    continue;
                }
                let Ok(field) = std::str::from_utf8(&rem[us + 1..]) else { continue };
                if field == "MODULE_MANUFACTURER_ID" {
                    mfg_ids.insert(i, value);
                    continue;
                }
                let entry = slots.entry(i).or_insert_with(|| {
                    let mut m = Map::new();
                    m.insert("source".into(), Value::String("udev".into()));
                    m
                });
                match field {
                    "LOCATOR" => { entry.insert("slot".into(), Value::String(value)); }
                    "BANK_LOCATOR" => { entry.insert("bank".into(), Value::String(value)); }
                    "MANUFACTURER" => { entry.insert("manufacturer".into(), Value::String(value)); }
                    "PART_NUMBER" => { entry.insert("part_number".into(), Value::String(value)); }
                    "TYPE" => { entry.insert("type".into(), Value::String(value)); }
                    "FORM_FACTOR" => { entry.insert("form".into(), Value::String(value)); }
                    "TYPE_DETAIL" => { entry.insert("detail".into(), Value::String(value)); }
                    "MEMORY_TECHNOLOGY" => { entry.insert("technology".into(), Value::String(value)); }
                    "MEMORY_OPERATING_MODE_CAPABILITY" => { entry.insert("operating_mode".into(), Value::String(value)); }
                    "FIRMWARE_VERSION" => { entry.insert("firmware".into(), Value::String(value)); }
                    "SPEED_MTS" => { insert_opt(entry, "rated_mt", positive_str(&value, 65534)); }
                    "CONFIGURED_SPEED_MTS" => { insert_opt(entry, "mt", positive_str(&value, 65534)); }
                    "DATA_WIDTH" => { insert_opt(entry, "width", positive_str(&value, 65534)); }
                    "TOTAL_WIDTH" => { insert_opt(entry, "total_width", positive_str(&value, 65534)); }
                    "RANK" => { insert_opt(entry, "rank", positive_str(&value, 15)); }
                    "SIZE" | "VOLATILE_SIZE" | "NON_VOLATILE_SIZE" | "CACHE_SIZE" | "LOGICAL_SIZE" => {
                        let key = match field {
                            "SIZE" => "mib",
                            "VOLATILE_SIZE" => "volatile_mib",
                            "NON_VOLATILE_SIZE" => "nonvolatile_mib",
                            "CACHE_SIZE" => "cache_mib",
                            _ => "logical_mib",
                        };
                        if let Some(sz) = positive_str(&value, u64::MAX - 1) {
                            let v = if sz % MIB_U64 == 0 {
                                Value::from(sz / MIB_U64)
                            } else {
                                Value::from(sz as f64 / MIB)
                            };
                            entry.insert(key.into(), v);
                        }
                    }
                    "MINIMUM_VOLTAGE" | "MAXIMUM_VOLTAGE" | "CONFIGURED_VOLTAGE" => {
                        let key = match field {
                            "MINIMUM_VOLTAGE" => "min_mv",
                            "MAXIMUM_VOLTAGE" => "max_mv",
                            _ => "mv",
                        };
                        let parts: Vec<&str> = value.split('.').collect();
                        if parts.len() == 2
                            && parts[0].len() == 1
                            && parts[0].bytes().all(|b| b.is_ascii_digit())
                            && (1..=3).contains(&parts[1].len())
                            && parts[1].bytes().all(|b| b.is_ascii_digit())
                            && let Ok(volts) = value.parse::<f64>()
                        {
                            insert_opt(entry, key, positive_u64(Some((volts * 1000.0).round() as u64), 65534));
                        }
                    }
                    "PRESENT" if value == "0" || value == "1" => {
                        entry.insert("present".into(), Value::Bool(value == "1"));
                    }
                    _ => {}
                }
            }
        }
    }
    for (i, slot) in &mut slots {
        if slot.get("present").and_then(Value::as_bool) == Some(false) {
            slot.retain(|k, _| matches!(k.as_str(), "slot" | "bank" | "source" | "present"));
        } else {
            if slot.contains_key("mib") {
                slot.insert("present".into(), Value::Bool(true));
            }
            let mfg = slot.get("manufacturer").and_then(Value::as_str).map(str::to_string);
            if let Some(name) = manufacturer_name(mfg.as_deref(), None, mfg_ids.get(i).map(String::as_str)) {
                slot.insert("manufacturer_name".into(), Value::String(name.into()));
            }
        }
    }
    let arr_opt = if array.is_empty() {
        None
    } else {
        array.insert("source".into(), Value::String("udev".into()));
        array.insert("use".into(), Value::String("System Memory".into()));
        Some(array)
    };
    (arr_opt, slots)
}

fn chipsets() -> Vec<Value> {
    let mut chips: BTreeMap<(String, String, String), Map<String, Value>> = BTreeMap::new();
    let pci = Path::new("/sys/bus/pci/devices");
    let Ok(rd) = fs::read_dir(pci) else {
        return Vec::new();
    };
    for entry in rd.flatten().take(512) {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        if !is_pci_addr(name) {
            continue;
        }
        let path = entry.path();
        let Some(code) = read_text(&path.join("class")) else { continue };
        if code.len() != 8 || !code.starts_with("0x") || !code[2..].bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let role = match code[2..6].to_ascii_lowercase().as_str() {
            "0600" => "host_bridge",
            "0601" => "isa_bridge",
            "0c05" => "smbus",
            _ => continue,
        };
        let (Some(vendor), Some(device)) = (read_text(&path.join("vendor")), read_text(&path.join("device"))) else {
            continue;
        };
        if vendor.len() != 6 || device.len() != 6 || !vendor.starts_with("0x") || !device.starts_with("0x")
            || !vendor[2..].bytes().all(|b| b.is_ascii_hexdigit())
            || !device[2..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            continue;
        }
        let v = vendor[2..].to_ascii_lowercase();
        let d = device[2..].to_ascii_lowercase();
        let rev = read_text(&path.join("revision"))
            .filter(|r| r.len() == 4 && r.starts_with("0x") && r[2..].bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|r| r[2..].to_ascii_lowercase());
        let mut chip = Map::new();
        chip.insert("role".into(), Value::String(role.into()));
        chip.insert("vendor_id".into(), Value::String(v.clone()));
        chip.insert("device_id".into(), Value::String(d.clone()));
        insert_opt(&mut chip, "revision", rev);
        chips.insert((role.into(), v, d), chip);
        if chips.len() >= 16 {
            break;
        }
    }
    let mut out = Vec::new();
    for ((_, v, d), mut chip) in chips {
        let names = pci_names::lookup(&format!("{v}:{d}"), None);
        let fallback_v = match v.as_str() {
            "8086" => Some("Intel"),
            "1022" | "1002" => Some("AMD"),
            "10de" => Some("NVIDIA"),
            "1106" => Some("VIA"),
            _ => None,
        };
        let vendor = names.get("vendor").and_then(|s| clean_str(s)).or_else(|| fallback_v.map(str::to_string));
        let model = names.get("model").and_then(|s| clean_str(s));
        insert_opt(&mut chip, "vendor", vendor);
        insert_opt(&mut chip, "model", model);
        out.push(Value::Object(chip));
    }
    out
}

fn is_pci_addr(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 || !(4..=8).contains(&parts[0].len()) || parts[1].len() != 2 {
        return false;
    }
    let Some((dev, func)) = parts[2].split_once('.') else { return false };
    dev.len() == 2
        && func.len() == 1
        && parts[0].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && parts[1].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && dev.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && matches!(func.as_bytes()[0], b'0'..=b'7')
}

fn memory_inventory(records: &BTreeMap<u8, BTreeMap<usize, Map<String, Value>>>) -> (Vec<Value>, Vec<Value>, Option<Value>) {
    let (udev_arr, udev_slots) = read_udev();
    let mut arrays: Vec<Value> = records
        .get(&16)
        .map(|m| m.values().cloned().map(Value::Object).collect())
        .unwrap_or_default();
    if arrays.is_empty()
        && let Some(a) = udev_arr
    {
        arrays.push(Value::Object(a));
    }
    let empty = BTreeMap::new();
    let dmi_slots = records.get(&17).unwrap_or(&empty);
    let mut all_indices: BTreeSet<usize> = udev_slots.keys().copied().collect();
    all_indices.extend(dmi_slots.keys().copied());
    let mut modules = Vec::new();
    for i in all_indices {
        let mut m = dmi_slots
            .get(&i)
            .or_else(|| udev_slots.get(&i))
            .cloned()
            .unwrap();
        m.entry("slot".to_string()).or_insert_with(|| Value::String(format!("DIMM {i}")));
        modules.push(Value::Object(m));
    }
    let excluded: BTreeSet<u64> = arrays
        .iter()
        .filter_map(|a| {
            let h = a.get("handle").and_then(Value::as_u64)?;
            let u = a.get("use").and_then(Value::as_str);
            if !matches!(u, None | Some("System Memory") | Some("Other")) { Some(h) } else { None }
        })
        .collect();
    let mut total_f = 0.0;
    let mut all_int = true;
    let mut total_i = 0u64;
    for m in &modules {
        if m.get("present").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        if let Some(h) = m.get("array_handle").and_then(Value::as_u64)
            && excluded.contains(&h)
        {
            continue;
        }
        if let Some(mib) = m.get("mib") {
            if let Some(u) = mib.as_u64() {
                total_i += u;
                total_f += u as f64;
            } else if let Some(f) = mib.as_f64() {
                all_int = false;
                total_f += f;
            }
        }
    }
    let total = if total_f == 0.0 {
        None
    } else if all_int {
        Some(Value::from(total_i))
    } else {
        Some(Value::from(total_f))
    };
    (arrays, modules, total)
}

pub fn memory_modules(board: Option<&Map<String, Value>>) -> Vec<Value> {
    let owned_board;
    let (arrays, modules): (&[Value], &[Value]) = match board {
        Some(b) => (
            b.get("arrays").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]),
            b.get("modules").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]),
        ),
        None => {
            let recs = dmi_entries(&[16, 17]);
            let (a, m, _) = memory_inventory(&recs);
            owned_board = (a, m);
            (&owned_board.0, &owned_board.1)
        }
    };
    let excluded: BTreeSet<u64> = arrays
        .iter()
        .filter_map(|a| {
            let h = a.get("handle").and_then(Value::as_u64)?;
            let u = a.get("use").and_then(Value::as_str);
            if !matches!(u, None | Some("System Memory") | Some("Other")) { Some(h) } else { None }
        })
        .collect();
    let mut out = Vec::new();
    for m in modules {
        if m.get("present").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        if let Some(h) = m.get("array_handle").and_then(Value::as_u64)
            && excluded.contains(&h)
        {
            continue;
        }
        let Some(mib) = m.get("mib").filter(|v| v.as_f64().is_some_and(|x| x > 0.0)) else {
            continue;
        };
        out.push(json!({
            "slot": m.get("slot").and_then(Value::as_str).unwrap_or(""),
            "mib": mib,
            "type": m.get("type").and_then(Value::as_str).unwrap_or("RAM"),
            "form": m.get("form").cloned().unwrap_or(Value::Null),
            "rated_mt": m.get("rated_mt").cloned().unwrap_or(Value::Null),
            "mt": m.get("mt").cloned().unwrap_or(Value::Null),
            "width": m.get("width").cloned().unwrap_or(Value::Null),
            "rank": m.get("rank").cloned().unwrap_or(Value::Null),
            "mv": m.get("mv").cloned().unwrap_or(Value::Null),
        }));
    }
    out
}

pub fn memory_info(board: Option<&Map<String, Value>>) -> Vec<Value> {
    memory_modules(board)
        .into_iter()
        .filter(|m| m.get("mt").and_then(Value::as_u64).is_some_and(|v| v > 0))
        .map(|m| json!({"mib": m["mib"], "mt": m["mt"], "type": m["type"]}))
        .collect()
}

pub fn read() -> Map<String, Value> {
    let records = dmi_entries(&[0, 1, 2, 3, 4, 16, 17]);
    let dmi = Path::new("/sys/class/dmi/id");
    let group = |kind: u8, pairs: &[(&str, &str)]| -> Map<String, Value> {
        let mut base = records
            .get(&kind)
            .and_then(|m| m.get(&0))
            .cloned()
            .unwrap_or_default();
        for &(k, attr) in pairs {
            if let Some(v) = read_text(&dmi.join(attr)) {
                base.insert(k.into(), Value::String(v));
            }
        }
        base
    };
    let mut system = group(
        1,
        &[
            ("vendor", "sys_vendor"),
            ("product", "product_name"),
            ("version", "product_version"),
            ("family", "product_family"),
        ],
    );
    let mut board = group(
        2,
        &[
            ("vendor", "board_vendor"),
            ("name", "board_name"),
            ("version", "board_version"),
        ],
    );
    let mut bios = group(
        0,
        &[
            ("vendor", "bios_vendor"),
            ("version", "bios_version"),
            ("date", "bios_date"),
            ("release", "bios_release"),
            ("ec_release", "ec_firmware_release"),
        ],
    );
    for (k, v) in boot_info() {
        bios.insert(k, v);
    }
    let mut chassis = group(
        3,
        &[("vendor", "chassis_vendor"), ("version", "chassis_version")],
    );
    if let Some(ct_s) = read_text(&dmi.join("chassis_type"))
        && let Some(kind) = positive_str(&ct_s, 255)
        && let Some(name) = enum_lookup(CHASSIS, Some(kind & 127))
    {
        chassis.insert("type".into(), Value::String(name.into()));
    }
    let dt = Path::new("/sys/firmware/devicetree/base");
    if !system.contains_key("product") || !board.contains_key("name") {
        let model_raw = read_bytes(&dt.join("model"), 4096);
        let first = model_raw.split(|&b| b == 0).next().unwrap_or(&[]);
        if let Some(model) = clean_bytes(first) {
            board.entry("name").or_insert_with(|| Value::String(model.clone()));
            system.entry("product").or_insert_with(|| Value::String(model));
        }
        let compat_raw = read_bytes(&dt.join("compatible"), 4096);
        let compat: Vec<Value> = compat_raw
            .split(|&b| b == 0)
            .take(8)
            .filter_map(clean_bytes)
            .map(Value::String)
            .collect();
        if !compat.is_empty() {
            system.insert("compatible".into(), Value::Array(compat));
        }
    }
    let processors: Vec<Value> = records
        .get(&4)
        .map(|m| m.values().cloned().map(Value::Object).collect())
        .unwrap_or_default();
    let (arrays, modules, total_mib) = memory_inventory(&records);
    let mut out = Map::new();
    out.insert("system".into(), Value::Object(system));
    out.insert("board".into(), Value::Object(board));
    out.insert("chassis".into(), Value::Object(chassis));
    out.insert("bios".into(), Value::Object(bios));
    out.insert("processors".into(), Value::Array(processors));
    out.insert("chipsets".into(), Value::Array(chipsets()));
    out.insert("arrays".into(), Value::Array(arrays));
    out.insert("modules".into(), Value::Array(modules));
    out.insert("total_mib".into(), total_mib.unwrap_or(Value::Null));
    out
}
