// SPDX-License-Identifier: GPL-3.0-only
//! Dell G15 5511 BIOS memory IFR definitions and EFI variable reader.

use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

pub const STORES: &[(&str, &str, usize)] = &[
    ("Setup", "ec87d643-eba4-4bb5-a1e5-3f3e36b20da9", 0xAEC),
    ("SaSetup", "72c5e28c-7783-43a1-8767-fad73fccafa4", 0x44C),
    ("CpuSetup", "b08f97ff-e6e8-4193-a997-5e9e9b0adb32", 0x28E),
    ("PchSetup", "4570b7f1-ade8-4943-8dc3-406472842384", 0x7EC),
    ("MeSetup", "5432122d-d034-49d2-a6de-65a829eb4c74", 0x8F),
    ("SiSetup", "aaf8e719-48f8-4099-a6f7-645fbd694c3d", 7),
];

pub const RATES_133: &[u16] = &[
    0, 1067, 1200, 1333, 1467, 1600, 1733, 1867, 2000, 2133, 2267, 2400, 2533, 2667, 2800, 2933,
    3067, 3200,
];

pub const RATES_100: &[u16] = &[
    0, 1400, 1500, 1600, 1700, 1800, 1900, 2000, 2100, 2200, 2300, 2400, 2500, 2600, 2700, 2800,
    2900, 3000, 3100, 3200,
];

pub fn all_rates() -> Vec<u16> {
    let mut set = BTreeSet::new();
    set.extend(RATES_133);
    set.extend(RATES_100);
    set.into_iter().collect()
}

pub fn rates_for_ref(ref_clk: u16) -> Option<&'static [u16]> {
    match ref_clk {
        0 => Some(RATES_133),
        1 => Some(RATES_100),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub enum AllowedValues {
    Range(u16, u16), // inclusive..exclusive
    List(&'static [u16]),
    Rates,
    Voltage,
}

impl AllowedValues {
    pub fn contains(&self, v: u16) -> bool {
        match *self {
            AllowedValues::Range(lo, hi) => v >= lo && v < hi,
            AllowedValues::List(items) => items.contains(&v),
            AllowedValues::Rates => RATES_133.contains(&v) || RATES_100.contains(&v),
            AllowedValues::Voltage => {
                matches!(v, 0 | 500 | 600 | 1100) || (1200..=1650).contains(&v) && (v - 1200) % 50 == 0
            }
        }
    }

    pub fn to_vec(&self) -> Vec<u16> {
        match *self {
            AllowedValues::Range(lo, hi) => (lo..hi).collect(),
            AllowedValues::List(items) => items.to_vec(),
            AllowedValues::Rates => all_rates(),
            AllowedValues::Voltage => {
                let mut v = vec![0, 500, 600, 1100];
                v.extend((1200..=1650).step_by(50));
                v
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct IfrField {
    pub key: &'static str,
    pub title: &'static str,
    pub offset: usize,
    pub size: usize,
    pub values: AllowedValues,
}

const TWR_VALUES: &[u16] = &[
    0, 3, 5, 6, 7, 8, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 24, 25, 26, 28, 29, 30, 32,
    34, 38, 40, 44,
];

pub const FIELDS: &[IfrField] = &[
    IfrField { key: "profile", title: "内存配置", offset: 0x13B, size: 1, values: AllowedValues::Range(0, 4) },
    IfrField { key: "ref", title: "参考时钟", offset: 0xC, size: 1, values: AllowedValues::Range(0, 2) },
    IfrField { key: "rate", title: "传输速率上限", offset: 0x139, size: 2, values: AllowedValues::Rates },
    IfrField { key: "ratio", title: "内存倍率", offset: 0xE, size: 1, values: AllowedValues::Range(0, 85) },
    IfrField { key: "sagv", title: "系统代理调节 · SA GV", offset: 0x17D, size: 1, values: AllowedValues::Range(0, 6) },
    IfrField { key: "gear", title: "控制器比例 · Gear", offset: 0x18A, size: 1, values: AllowedValues::Range(0, 3) },
    IfrField { key: "voltage", title: "内存电压", offset: 0x3, size: 2, values: AllowedValues::Voltage },
    IfrField { key: "tcl", title: "CAS 延迟 · tCL", offset: 0x10, size: 1, values: AllowedValues::Range(0, 41) },
    IfrField { key: "trcd_rp", title: "行列与预充电延迟 · tRCD/tRP", offset: 0x16, size: 1, values: AllowedValues::Range(0, 64) },
    IfrField { key: "tras", title: "行激活时间 · tRAS", offset: 0x14, size: 2, values: AllowedValues::Range(0, 101) },
    IfrField { key: "nmode", title: "命令速率 · NMode", offset: 0x1F, size: 1, values: AllowedValues::Range(0, 3) },
    IfrField { key: "tcwl", title: "写入延迟 · tCWL", offset: 0x11, size: 1, values: AllowedValues::Range(0, 36) },
    IfrField { key: "tfaw", title: "四行激活窗口 · tFAW", offset: 0x12, size: 2, values: AllowedValues::Range(0, 128) },
    IfrField { key: "trefi", title: "刷新间隔 · tREFI", offset: 0x17, size: 2, values: AllowedValues::Range(0, 65535) }, // handled specially for 0..65536
    IfrField { key: "trfc", title: "刷新周期 · tRFC", offset: 0x19, size: 2, values: AllowedValues::Range(0, 1024) },
    IfrField { key: "trrd", title: "行激活间隔 · tRRD", offset: 0x1B, size: 1, values: AllowedValues::Range(0, 32) },
    IfrField { key: "trtp", title: "读取至预充电 · tRTP", offset: 0x1C, size: 1, values: AllowedValues::Range(0, 17) },
    IfrField { key: "twr", title: "写入恢复时间 · tWR", offset: 0x1D, size: 1, values: AllowedValues::List(TWR_VALUES) },
    IfrField { key: "twtr", title: "写入至读取 · tWTR", offset: 0x1E, size: 1, values: AllowedValues::Range(0, 29) },
    IfrField { key: "dynamic", title: "动态内存时序", offset: 0x427, size: 1, values: AllowedValues::Range(0, 2) },
    IfrField { key: "realtime", title: "实时内存超频", offset: 0x430, size: 1, values: AllowedValues::Range(0, 2) },
    IfrField { key: "fast_boot", title: "内存快速启动", offset: 0x13D, size: 1, values: AllowedValues::Range(0, 2) },
    IfrField { key: "warm_test", title: "重启时测试内存", offset: 0x14E, size: 1, values: AllowedValues::Range(0, 2) },
    IfrField { key: "safe_mode", title: "内存安全模式", offset: 0x14B, size: 1, values: AllowedValues::Range(0, 2) },
];

pub const PRIMARY: &[&str] = &["tcl", "trcd_rp", "tras", "nmode"];
pub const SECONDARY: &[&str] = &["tcwl", "tfaw", "trefi", "trfc", "trrd", "trtp", "twr", "twtr"];
pub const MANUAL: &[&str] = &[
    "ratio", "tcl", "trcd_rp", "tras", "nmode", "tcwl", "tfaw", "trefi", "trfc", "trrd", "trtp",
    "twr", "twtr",
];

pub fn field_by_key(key: &str) -> Option<&'static IfrField> {
    FIELDS.iter().find(|f| f.key == key)
}

pub fn field_allows(f: &IfrField, v: u16) -> bool {
    if f.key == "trefi" {
        return true; // 0..=65535
    }
    f.values.contains(v)
}

pub fn multiplier_rate(ref_clk: u16, ratio: u16) -> u16 {
    if ref_clk == 0 {
        ((400u32 * ratio as u32 + 1) / 3) as u16
    } else {
        100 * ratio
    }
}

pub fn choices(snapshot: &Map<String, Value>, modules: &[Value], values: &Map<String, Value>) -> BTreeMap<&'static str, Vec<u16>> {
    let mut available: BTreeMap<&'static str, Vec<u16>> = BTreeMap::new();
    let xmp = snapshot.get("xmp").and_then(Value::as_bool).unwrap_or(false);
    available.insert("profile", if xmp { vec![0, 1, 2, 3] } else { vec![0, 1] });
    available.insert("ref", vec![0, 1]);
    let sagv = values.get("sagv").and_then(Value::as_u64).unwrap_or(0);
    if sagv == 0 {
        available.insert("gear", vec![0, 1, 2]);
    }
    let limit = modules
        .iter()
        .filter_map(|m| m.get("rated_mt").and_then(Value::as_u64))
        .map(|v| v as u16)
        .min()
        .unwrap_or(3200);
    let ref_clk = values.get("ref").and_then(Value::as_u64).unwrap_or(0) as u16;
    let rates = rates_for_ref(ref_clk).unwrap_or(RATES_133);
    available.insert("rate", rates.iter().copied().filter(|&n| n <= limit).collect());
    if values.get("profile").and_then(Value::as_u64) == Some(1) {
        for &key in MANUAL {
            let list = match key {
                "tcl" => (0..32).collect(),
                "tcwl" => (0..21).collect(),
                "tfaw" => (0..64).collect(),
                "tras" => (0..65).collect(),
                "trrd" => (0..16).collect(),
                "trtp" => vec![0, 5, 6, 7, 8, 9, 10, 12],
                "twr" => vec![0, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 24],
                "trefi" => (0..=u16::MAX).collect(),
                _ => field_by_key(key).map(|f| f.values.to_vec()).unwrap_or_default(),
            };
            available.insert(key, list);
        }
        let max_rate = limit.min(3200);
        let mut ratios = vec![0];
        for n in 4..85u16 {
            if multiplier_rate(ref_clk, n) <= max_rate {
                ratios.push(n);
            }
        }
        available.insert("ratio", ratios);
    }
    available
}

fn read_efivar(name: &str, guid: &str, expected_size: usize) -> Result<Option<(Vec<u8>, Option<bool>)>, (bool, String)> {
    let path = Path::new("/sys/firmware/efi/efivars").join(format!("{name}-{guid}"));
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(&path)
        .map_err(|e| {
            let msg = match e.kind() {
                std::io::ErrorKind::NotFound => "缺少必要的 EFI 变量。",
                std::io::ErrorKind::PermissionDenied => "系统服务没有读取 EFI 变量的权限。",
                _ => "无法读取内存设置，请重试。",
            };
            (false, msg.to_string())
        })?;
    let meta = file.metadata().map_err(|_| (false, "无法读取内存设置，请重试。".into()))?;
    if !meta.file_type().is_file() || meta.size() as usize != expected_size + 4 {
        return Err((true, "变量长度不匹配。".into()));
    }
    let want = if name == "SaSetup" { expected_size + 4 } else { 4 };
    let mut buf = vec![0u8; want];
    let n = file.read(&mut buf).map_err(|_| (false, "无法读取内存设置，请重试。".into()))?;
    if n < 4 || &buf[..4] != b"\x07\x00\x00\x00" {
        return Err((true, "变量属性不匹配。".into()));
    }
    if name != "SaSetup" {
        return Ok(None);
    }
    if n != expected_size + 4 {
        return Err((false, "无法读取内存设置，请重试。".into()));
    }
    let mut flags: u64 = 0;
    let protected = unsafe {
        if libc::ioctl(file.as_raw_fd(), 0x80086601u64 as libc::c_ulong, &mut flags) == 0 {
            Some((flags as u32 & 0x10) != 0)
        } else {
            None
        }
    };
    let _ = meta.file_type().is_char_device(); // silence unused import if needed
    Ok(Some((buf[4..].to_vec(), protected)))
}

pub fn decode(data: &[u8]) -> Result<Map<String, Value>, String> {
    if data.len() != 0x44C {
        return Err("SaSetup 长度不匹配。".into());
    }
    let number = |offset: usize, size: usize| -> u16 {
        if size == 1 {
            data[offset] as u16
        } else {
            u16::from_le_bytes([data[offset], data[offset + 1]])
        }
    };
    let mut raw_values: BTreeMap<&'static str, u16> = BTreeMap::new();
    for f in FIELDS {
        raw_values.insert(f.key, number(f.offset, f.size));
    }
    let sagv = raw_values["sagv"];
    if sagv != 0 {
        raw_values.remove("gear");
    }
    if raw_values["profile"] != 2 {
        raw_values.remove("realtime");
    }
    for (&k, &v) in &raw_values {
        let f = field_by_key(k).unwrap();
        if !field_allows(f, v) {
            return Err("内存设置超出有效范围。".into());
        }
    }
    let ref_clk = raw_values["ref"];
    let rate = raw_values["rate"];
    if !rates_for_ref(ref_clk).is_some_and(|list| list.contains(&rate)) {
        return Err("传输速率与参考时钟不匹配。".into());
    }
    let mut points = Vec::new();
    if sagv != 0 {
        for n in 0..4usize {
            let gear = data[0x186 + n];
            if gear > 2 {
                return Err("性能点的控制器比例无效。".into());
            }
            points.push(json!({
                "rate": number(0x17E + 2 * n, 2),
                "gear": gear,
            }));
        }
    }
    let mut values = Map::new();
    for (k, v) in raw_values {
        values.insert(k.to_string(), Value::from(v));
    }
    let mut out = Map::new();
    out.insert("values".into(), Value::Object(values));
    out.insert("points".into(), Value::Array(points));
    out.insert("xmp".into(), Value::Bool(data[2] != 0));
    Ok(out)
}

fn is_tiger_lake() -> bool {
    let Ok(raw) = fs::read_to_string("/proc/cpuinfo") else {
        return false;
    };
    let block = raw.split("\n\n").next().unwrap_or("");
    let (mut v, mut f, mut m) = ("", "", "");
    for line in block.lines() {
        if let Some((k, val)) = line.split_once(':') {
            match k.trim() {
                "vendor_id" => v = val.trim(),
                "cpu family" => f = val.trim(),
                "model" => m = val.trim(),
                _ => {}
            }
        }
    }
    v == "GenuineIntel" && f == "6" && m == "141"
}

pub fn read(info: &Map<String, Value>, sku: Option<&str>, board: Option<&str>) -> Value {
    let vendor = info.get("vendor").and_then(Value::as_str);
    let product = info.get("product").and_then(Value::as_str);
    let bios = info.get("bios").and_then(Value::as_str);
    let date = info.get("date").and_then(Value::as_str);

    if vendor.is_none() || product.is_none() {
        return json!({"status": "unavailable", "message": "无法读取整机型号。"});
    }
    if (vendor, product) != (Some("Dell Inc."), Some("Dell G15 5511")) {
        return json!({"status": "unsupported", "message": "暂不支持读取此机型的 BIOS 内存设置。"});
    }
    if sku.is_none() || board.is_none() || bios.is_none() || date.is_none() {
        return json!({"status": "unavailable", "message": "主板或 BIOS 版本信息不完整。"});
    }
    if (sku, board) != (Some("0A70"), Some("0YC2KJ")) || (bios, date) != (Some("1.29.0"), Some("04/11/2024")) {
        return json!({"status": "unverified", "message": "尚未核实此主板或 BIOS 版本的内存设置。"});
    }
    if !is_tiger_lake() {
        return json!({"status": "unverified", "message": "处理器与内存设置表不匹配。"});
    }
    for &(name, guid, size) in STORES {
        if name != "SaSetup"
            && let Err((unverified, msg)) = read_efivar(name, guid, size)
        {
            let status = if unverified { "unverified" } else { "unavailable" };
            return json!({"status": status, "message": msg});
        }
    }
    let (_, guid, size) = STORES.iter().find(|s| s.0 == "SaSetup").copied().unwrap();
    match read_efivar("SaSetup", guid, size) {
        Ok(Some((data, protected))) => match decode(&data) {
            Ok(mut decoded) => {
                decoded.insert("status".into(), Value::String("matched".into()));
                decoded.insert("protected".into(), protected.map(Value::Bool).unwrap_or(Value::Null));
                Value::Object(decoded)
            }
            Err(msg) => json!({"status": "unverified", "message": msg}),
        },
        Ok(None) => json!({"status": "unavailable", "message": "无法读取内存设置，请重试。"}),
        Err((unverified, msg)) => {
            let status = if unverified { "unverified" } else { "unavailable" };
            json!({"status": status, "message": msg})
        }
    }
}
