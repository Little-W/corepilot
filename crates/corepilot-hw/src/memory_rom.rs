// SPDX-License-Identifier: GPL-3.0-only
//! Verify UEFI memory forms from the Dell G15 5511 read-only SPI device.

use crate::firmware;
use crate::memory_ifr as mem;
use lzma_rust2::LzmaReader;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

const SECTION: u64 = 0x1D0090;
const LENGTH: usize = 0xA5AC4;
const EXPANDED: usize = 0x510010;
const HII: usize = 0x1172D0;
const SECTION_HASH: &str = "2194a41ad9403af928efde4b20cbd2219cd19a67e24a3e7df4780ed43c3b0bac";
const FORM_1028_HASH: &str = "4bb9b9e0541d9d9e817d11a054c05beb8f82cd91e0b071945f18b3bdb45edcb9";
const FORM_101C_HASH: &str = "3682dbd9824cf112f7bea1d0ee5313bc83ef7c0807a2ee6ef9dca9bc00e79233";

fn check(cond: bool, what: &str) -> Result<(), String> {
    if !cond {
        Err(format!("本机 BIOS 的{what}与 Dell G15 5511 1.29.0 不匹配。"))
    } else {
        Ok(())
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn flash_base(descriptor: &[u8]) -> Result<u64, String> {
    check(descriptor.len() == 4096 && &descriptor[16..20] == b"\x5a\xa5\xf0\x0f", "闪存描述符")?;
    let entry = (descriptor[22] as usize) * 16 + 4;
    check(entry + 4 <= descriptor.len(), "BIOS 区域")?;
    let base = u16::from_le_bytes([descriptor[entry], descriptor[entry + 1]]);
    let limit = u16::from_le_bytes([descriptor[entry + 2], descriptor[entry + 3]]);
    check((base, limit) == (0x1000, 0x1FFF), "BIOS 区域")?;
    Ok((base as u64) << 12)
}

fn pread_exact(file: &fs::File, start: u64, size: usize) -> Result<Vec<u8>, std::io::Error> {
    let mut out = vec![0u8; size];
    let mut pos = 0;
    while pos < size {
        let count = (size - pos).min(65536);
        let n = file.read_at(&mut out[pos..pos + count], start + pos as u64)?;
        if n != count {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "BIOS 读取不完整，请重新导出。",
            ));
        }
        pos += count;
    }
    Ok(out)
}

fn read_section() -> Result<Vec<u8>, String> {
    let mtd = Path::new("/sys/class/mtd/mtd1");
    let name = fs::read_to_string(mtd.join("name"))
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())?;
    check(name.trim() == "BIOS", "设备名称")?;
    let size: u64 = fs::read_to_string(mtd.join("size"))
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())?
        .trim()
        .parse()
        .unwrap_or(0);
    check(size == (32 << 20), "闪存容量")?;
    let dev = fs::read_to_string("/sys/class/mtd/mtd1ro/dev")
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open("/dev/mtd1ro")
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())?;
    let st = file
        .metadata()
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())?;
    let expected_rdev = libc::makedev(90, 3);
    check(
        st.file_type().is_char_device() && dev.trim() == "90:3" && st.rdev() == expected_rdev,
        "只读设备",
    )?;
    let desc = pread_exact(&file, 0, 4096)
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())?;
    let base = flash_base(&desc)?;
    pread_exact(&file, base + SECTION, LENGTH)
        .map_err(|_| "无法从本机只读设备读取 BIOS 表单。".to_string())
}

fn expand(section: &[u8]) -> Result<Vec<u8>, String> {
    check(section.len() == LENGTH && sha256_hex(section) == SECTION_HASH, "压缩段")?;
    let hdr_len = (section[0] as usize) | ((section[1] as usize) << 8) | ((section[2] as usize) << 16);
    check(hdr_len == section.len() && section[3] == 2, "节头")?;
    let lzma_guid = Uuid::parse_str("ee4e5898-3914-4259-9d6e-dc7bd79403cf").unwrap().to_bytes_le();
    check(&section[4..20] == lzma_guid && &section[20..22] == b"\x18\x00", "压缩格式")?;
    let mut reader = LzmaReader::new_mem_limit(&section[24..], 128 << 20, None)
        .map_err(|_| "本机 BIOS 的压缩格式与 Dell G15 5511 1.29.0 不匹配。".to_string())?;
    let mut data = Vec::with_capacity(EXPANDED);
    (&mut reader)
        .take((EXPANDED + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|_| "本机 BIOS 的解压长度与 Dell G15 5511 1.29.0 不匹配。".to_string())?;
    let mut extra = [0u8; 1];
    let has_more = reader.read(&mut extra).unwrap_or(0) > 0;
    check(!has_more && data.len() == EXPANDED, "解压长度")?;
    Ok(data)
}

fn iter_ops(data: &[u8]) -> Result<Vec<(usize, &[u8])>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        check(pos + 2 <= data.len(), "IFR 指令头")?;
        let length = (data[pos + 1] & 127) as usize;
        check(length >= 2 && pos + length <= data.len(), "IFR 指令长度")?;
        out.push((pos, &data[pos..pos + length]));
        pos += length;
    }
    Ok(out)
}

fn parse_forms(data: &[u8]) -> Result<BTreeMap<u16, Vec<u8>>, String> {
    check(HII + 4 <= data.len(), "HII 表单包")?;
    let header = u32::from_le_bytes(data[HII..HII + 4].try_into().unwrap());
    let end = HII + (header & 0xFFFFFF) as usize;
    check((header >> 24) == 2 && end <= data.len(), "HII 表单包")?;
    let body = &data[HII + 4..end];
    let adv_guid = Uuid::parse_str("e14f04fa-8706-4353-92f2-9c2424746f9f").unwrap().to_bytes_le();
    check(body.len() >= 18 && body[0] == 0x0E && &body[2..18] == adv_guid, "Advanced 表单集")?;

    let mut stores: BTreeMap<String, u16> = BTreeMap::new();
    let mut forms: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    let mut stack: Vec<(usize, &[u8])> = Vec::new();

    for (pos, op) in iter_ops(body)? {
        if op[0] == 0x26 {
            check(op.len() >= 27 && *op.last().unwrap() == 0, "变量声明")?;
            let name = std::str::from_utf8(&op[26..op.len() - 1])
                .map_err(|_| "本机 BIOS 的变量声明与 Dell G15 5511 1.29.0 不匹配。".to_string())?;
            if let Some(&(_, expected_guid, expected_size)) = mem::STORES.iter().find(|s| s.0 == name) {
                let ident = u16::from_le_bytes([op[2], op[3]]);
                let guid_bytes: [u8; 16] = op[4..20].try_into().unwrap();
                let attr = u32::from_le_bytes(op[20..24].try_into().unwrap());
                let size = u16::from_le_bytes([op[24], op[25]]) as usize;
                let guid_str = Uuid::from_bytes_le(guid_bytes).to_string();
                check(!stores.contains_key(name) && attr == 7, name)?;
                check(guid_str == expected_guid && size == expected_size, name)?;
                stores.insert(name.to_string(), ident);
            }
        }
        if op[0] == 0x29 {
            let Some((offset, opening)) = stack.pop() else {
                return Err("本机 BIOS 的IFR 作用域与 Dell G15 5511 1.29.0 不匹配。".into());
            };
            check(op.len() == 2, "IFR 作用域")?;
            if opening[0] == 1 && opening.len() >= 4 {
                let key = u16::from_le_bytes([opening[2], opening[3]]);
                let expected_hash = match key {
                    0x1028 => Some(FORM_1028_HASH),
                    0x101C => Some(FORM_101C_HASH),
                    _ => None,
                };
                if let Some(eh) = expected_hash {
                    let raw = &body[offset..pos + 2];
                    check(
                        !forms.contains_key(&key) && sha256_hex(raw) == eh,
                        &format!("表单 0x{key:04X}"),
                    )?;
                    forms.insert(key, raw.to_vec());
                }
            }
        } else if (op[1] & 128) != 0 {
            stack.push((pos, op));
        }
    }
    check(stack.is_empty() && forms.len() == 2, "内存表单")?;
    check(stores.len() == mem::STORES.len() && stores.get("SaSetup") == Some(&2), "变量列表")?;
    Ok(forms)
}

fn parse_choices(raw: &[u8], pos: usize, width: usize) -> Result<Vec<u16>, String> {
    let mut options = Vec::new();
    let mut depth = 1usize;
    for (_, child) in iter_ops(&raw[pos..])? {
        if child[0] == 0x29 {
            depth -= 1;
            if depth == 0 {
                return Ok(options);
            }
        } else if (child[1] & 128) != 0 {
            depth += 1;
        }
        if child[0] == 9 {
            check(child.len() == 6 + width && (1usize << child[5]) == width, "选项宽度")?;
            let val = if width == 1 {
                child[6] as u16
            } else {
                u16::from_le_bytes([child[6], child[7]])
            };
            options.push(val);
        }
    }
    Err("未找到内存选项结束标记。".into())
}

fn verify_fields(forms: &BTreeMap<u16, Vec<u8>>) -> Result<(), String> {
    let by_offset: BTreeMap<usize, &'static mem::IfrField> =
        mem::FIELDS.iter().map(|f| (f.offset, f)).collect();
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();
    let mut rates: BTreeMap<u16, u16> = BTreeMap::new();
    let mut clock: Option<u16> = None;

    for raw in forms.values() {
        for (pos, op) in iter_ops(raw)? {
            if !matches!(op[0], 5 | 7) {
                continue;
            }
            check(op.len() >= 14, "问题长度")?;
            let question = u16::from_le_bytes([op[6], op[7]]);
            let store = u16::from_le_bytes([op[8], op[9]]);
            let offset = u16::from_le_bytes([op[10], op[11]]) as usize;
            if store != 2 {
                continue;
            }
            let Some(&field) = by_offset.get(&offset) else {
                continue;
            };
            let w = 1usize << (op[13] & 3);
            check(w == field.size && op.len() == 14 + 3 * w && (op[1] & 128) != 0, field.title)?;
            if op[0] == 7 {
                let read_w = |idx: usize| -> u32 {
                    if w == 1 {
                        op[idx] as u32
                    } else {
                        u16::from_le_bytes([op[idx], op[idx + 1]]) as u32
                    }
                };
                let low = read_w(14);
                let high = read_w(14 + w);
                let step = read_w(14 + 2 * w);
                let expected_hi = if field.key == "trefi" {
                    65535u32
                } else {
                    match field.values {
                        mem::AllowedValues::Range(_, hi) => (hi as u32) - 1,
                        _ => u32::MAX,
                    }
                };
                check(step == 1 && low == 0 && high == expected_hi, field.title)?;
            } else {
                let values = parse_choices(raw, pos + op.len(), w)?;
                if field.key == "rate" {
                    check(
                        pos >= 10
                            && &raw[pos - 10..pos - 8] == b"\x12\x86"
                            && &raw[pos - 4..pos] == b"\x17\x02\x29\x02",
                        "速率条件",
                    )?;
                    let ref_id = u16::from_le_bytes([raw[pos - 8], raw[pos - 7]]);
                    let ref_clk = u16::from_le_bytes([raw[pos - 6], raw[pos - 5]]);
                    let expected_rates = mem::rates_for_ref(ref_clk)
                        .ok_or_else(|| "本机 BIOS 的速率分组与 Dell G15 5511 1.29.0 不匹配。".to_string())?;
                    check(!rates.contains_key(&ref_clk), "速率分组")?;
                    let filtered: Vec<u16> = values.into_iter().filter(|&v| v <= 3200).collect();
                    check(filtered.as_slice() == expected_rates, "速率编码")?;
                    rates.insert(ref_clk, ref_id);
                } else {
                    let mut sorted = values;
                    sorted.sort_unstable();
                    check(sorted == field.values.to_vec(), field.title)?;
                }
            }
            check(field.key == "rate" || !seen.contains(field.key), field.title)?;
            seen.insert(field.key);
            if field.key == "ref" {
                clock = Some(question);
            }
        }
    }
    check(seen.len() == mem::FIELDS.len(), "内存字段")?;
    let Some(clk) = clock else {
        return Err("本机 BIOS 的参考时钟条件与 Dell G15 5511 1.29.0 不匹配。".into());
    };
    check(rates.len() == 2 && rates.get(&0) == Some(&clk) && rates.get(&1) == Some(&clk), "参考时钟条件")?;
    Ok(())
}

pub fn manifest() -> Value {
    json!({
        "version": "1.29.0",
        "board": "0YC2KJ",
        "section": SECTION_HASH,
        "forms": {
            "0x1028": FORM_1028_HASH,
            "0x101C": FORM_101C_HASH,
        },
        "fields": mem::FIELDS.len(),
    })
}

pub fn verify(section: &[u8]) -> Result<Value, String> {
    let expanded = expand(section)?;
    let forms = parse_forms(&expanded)?;
    verify_fields(&forms)?;
    Ok(manifest())
}

pub fn inspect_image(data: &[u8]) -> Result<Value, String> {
    check(data.len() == (16 << 20) || data.len() == (32 << 20), "镜像大小")?;
    let base = if data.len() == (32 << 20) {
        flash_base(&data[..4096])?
    } else {
        0
    };
    let off = (base + SECTION) as usize;
    verify(&data[off..off + LENGTH])
}

pub fn snapshot(data: &Map<String, Value>) -> Result<Value, String> {
    let info = data.get("fw_info").and_then(Value::as_object);
    let get_s = |k: &str| info.and_then(|i| i.get(k)).and_then(Value::as_str);
    check(
        (get_s("vendor"), get_s("product"), get_s("bios"), get_s("date"))
            == (Some("Dell Inc."), Some("Dell G15 5511"), Some("1.29.0"), Some("04/11/2024")),
        "设备和版本",
    )?;
    check(
        data.get("fw_ifr")
            .and_then(Value::as_object)
            .and_then(|i| i.get("status"))
            .and_then(Value::as_str)
            == Some("matched"),
        "EFI 变量",
    )?;
    if data.get("fw_pending_reboot").and_then(Value::as_bool) != Some(false) {
        return Err("请确认 BIOS 没有待重启的设置，重新读取后再导出。".into());
    }
    Ok(json!({
        "fw_info": {
            "vendor": "Dell Inc.",
            "product": "Dell G15 5511",
            "bios": "1.29.0",
            "date": "04/11/2024",
        },
        "fw_ifr": data["fw_ifr"],
        "fw_memory": data["fw_memory"],
        "fw_pending_reboot": false,
    }))
}

pub fn live() -> Result<Map<String, Value>, String> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let _guard = LOCK
        .get_or_init(|| Mutex::new(()))
        .try_lock()
        .map_err(|_| "正在核对 BIOS，请稍后再试。".to_string())?;
    let settings = snapshot(&firmware::read_settings())?;
    let section = read_section()?;
    let proof = verify(&section)?;
    if settings != snapshot(&firmware::read_settings())? {
        return Err("内存设置已变化，请重新读取后再导出。".into());
    }
    let mut out = Map::new();
    out.insert("settings".into(), settings);
    out.insert("rom".into(), proof);
    Ok(out)
}

// The offsets below identify the HII string and form packages in the verified
// section. Only these packages can be requested by a connected desktop client.
pub fn setup_packages(image: &[u8]) -> Result<Vec<u8>, String> {
    let section = match image.len() {
        LENGTH => image,
        n if n == 16 << 20 || n == 32 << 20 => {
            let base = if n == 32 << 20 {
                flash_base(&image[..4096])?
            } else {
                0
            };
            let start = (base + SECTION) as usize;
            &image[start..start + LENGTH]
        }
        _ => return Err("BIOS 镜像大小不匹配".into()),
    };
    let data = expand(section)?;
    let mut out = Vec::new();
    for offset in [
        0xb4e10, 0x116fb0, HII, 0x141180, 0x173130, 0x175e00, 0x1b0f20, 0x1b3db0, 0x1fc8d8,
        0x1fece8, 0x343b08, 0x344be8,
    ] {
        let header = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        let n = (header & 0xffffff) as usize;
        check(
            matches!(header >> 24, 2 | 4) && n > 4 && offset + n <= data.len(),
            "HII",
        )?;
        out.extend_from_slice(&data[offset..offset + n]);
    }
    Ok(out)
}

pub fn ifr_page(page: u64) -> Result<Map<String, Value>, String> {
    use std::fmt::Write;
    const SIZE: usize = 128 * 1024;
    static PACKAGES: OnceLock<Vec<u8>> = OnceLock::new();
    if PACKAGES.get().is_none() {
        let _ = PACKAGES.set(setup_packages(&read_section()?)?);
    }
    let data = PACKAGES.get().unwrap();
    let pages = data.len().div_ceil(SIZE);
    if page >= pages as u64 {
        return Err("IFR 页码超出范围".into());
    }
    let start = page as usize * SIZE;
    let bytes = &data[start..data.len().min(start + SIZE)];
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02X}");
    }
    Ok(Map::from_iter([
        ("page".into(), page.into()),
        ("pages".into(), pages.into()),
        ("hii".into(), hex.into()),
    ]))
}
