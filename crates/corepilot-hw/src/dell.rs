// SPDX-License-Identifier: GPL-3.0-only
//! Dell G15 5511 AWCC, keyboard backlight, and volatile AlienFX RGB controls.

use corepilot_protocol::{is_strict_int, json_eq};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use tempfile::NamedTempFile;

const PROFILES: &[&str] = &["cool", "quiet", "balanced", "balanced-performance", "performance", "custom"];
const THERMAL: &[&str] = &["cool", "quiet", "balanced", "performance"];
const TIMEOUTS: &[(i64, &str)] = &[
    (5, "5s"), (10, "10s"), (15, "15s"), (30, "30s"), (60, "1m"), (300, "5m"), (900, "15m"),
];
const EFFECTS: &[&str] = &["static", "pulse", "morph", "spectrum", "wave", "flash", "off"];
const PROFILES_KEYS: &[&str] = &["dell_thermal", "dell_profile"];
const FANS_KEYS: &[&str] = &["dell_fan_cpu", "dell_fan_gpu"];
const TRIGGERS_KEYS: &[&str] = &["dell_trigger_keyboard", "dell_trigger_touchpad"];
const LED_DIR: &str = "/sys/class/leds/dell::kbd_backlight";
const AC_PATH: &str = "/sys/class/power_supply/AC/online";
const CACHE_PATH: &str = "/var/lib/corepilot/dell_rgb.json";
const RGB_PROTOCOL: &str = "aw-elc-ffff-v1";
const REPORT_SIZE: usize = 34;
const SET_OUTPUT: u64 = 0xC022480B;
const GET_INPUT: u64 = 0xC022480A;
const PLATFORM_ID: u16 = 0x0E03;
const ZONES: &[u8] = &[0, 1, 2, 3];
const RAINBOW: &[&str] = &["#ff1840", "#ff9d00", "#42ed66", "#00ccff", "#4850ff", "#d034ff"];
const DESC: &[u8] = &[
    0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x21,
    0x09, 0x01, 0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xc0,
];

fn lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn dell_name(key: &str) -> &'static str {
    match key {
        "dell_profile" => "风扇控制策略",
        "dell_thermal" => "机身温控策略",
        "dell_fan_cpu" => "处理器风扇增量",
        "dell_fan_gpu" => "显卡风扇增量",
        "dell_brightness" => "键盘背光",
        "dell_timeout" => "背光超时",
        "dell_trigger_keyboard" => "键盘唤醒背光",
        "dell_trigger_touchpad" => "触控板唤醒背光",
        "dell_rgb" => "AlienFX 四区灯效",
        _ => "Dell 设置",
    }
}

fn is_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_rgb(rgb: &Value) -> Result<(), String> {
    let err_top = || "请指定四个灯区和 0 至 100 的灯效亮度".to_string();
    let err_zone = || "灯区需要支持的效果、两种 #RRGGBB 颜色和 150 至 10000 毫秒时长".to_string();
    let obj = rgb.as_object().ok_or_else(err_top)?;
    if obj.len() != 2 {
        return Err(err_top());
    }
    let br = obj.get("brightness").and_then(is_strict_int).ok_or_else(err_top)?;
    if !(0..=100).contains(&br) {
        return Err(err_top());
    }
    let zones = obj.get("zones").and_then(Value::as_array).ok_or_else(err_top)?;
    if zones.len() != 4 {
        return Err(err_top());
    }
    for z in zones {
        let zo = z.as_object().ok_or_else(err_zone)?;
        if zo.len() != 4 {
            return Err(err_zone());
        }
        let eff = zo.get("effect").and_then(Value::as_str).ok_or_else(err_zone)?;
        if !EFFECTS.contains(&eff) {
            return Err(err_zone());
        }
        let dur = zo.get("duration").and_then(is_strict_int).ok_or_else(err_zone)?;
        if !(150..=10000).contains(&dur) {
            return Err(err_zone());
        }
        let c1 = zo.get("color").and_then(Value::as_str).ok_or_else(err_zone)?;
        let c2 = zo.get("color2").and_then(Value::as_str).ok_or_else(err_zone)?;
        if !is_hex_color(c1) || !is_hex_color(c2) {
            return Err(err_zone());
        }
    }
    Ok(())
}

pub fn validate(patch: &Map<String, Value>) -> Result<(), String> {
    for (k, v) in patch {
        if !corepilot_protocol::is_dell_field(k) {
            return Err("Dell 设置字段无效".into());
        }
        if k == "dell_rgb" {
            validate_rgb(v)?;
            continue;
        }
        let ok = match k.as_str() {
            "dell_profile" => v.as_str().is_some_and(|s| PROFILES.contains(&s)),
            "dell_thermal" => v.as_str().is_some_and(|s| THERMAL.contains(&s)),
            "dell_fan_cpu" | "dell_fan_gpu" => is_strict_int(v).is_some_and(|n| (0..=255).contains(&n)),
            "dell_trigger_keyboard" | "dell_trigger_touchpad" => v.is_boolean(),
            "dell_brightness" => is_strict_int(v).is_some_and(|n| (0..=2).contains(&n)),
            "dell_timeout" => is_strict_int(v).is_some_and(|n| TIMEOUTS.iter().any(|&(t, _)| t == n)),
            _ => false,
        };
        if !ok {
            return Err(format!("{}的设置值无效", dell_name(k)));
        }
    }
    Ok(())
}

fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

fn write_text(path: &Path, value: &str) -> Result<(), String> {
    let payload = format!("{value}\n");
    let mut file = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(payload.as_bytes())
        .map_err(|_| format!("{} 写入不完整", path.file_name().unwrap_or_default().to_string_lossy()))
}

fn supported() -> bool {
    let dmi = Path::new("/sys/class/dmi/id");
    read_text(&dmi.join("sys_vendor")).as_deref() == Ok("Dell Inc.")
        && read_text(&dmi.join("product_name")).as_deref() == Ok("Dell G15 5511")
}

fn find_named(root: &Path, prefix: &str, name: &str) -> Result<PathBuf, String> {
    let mut found = Vec::new();
    let rd = fs::read_dir(root).map_err(|e| e.to_string())?;
    for entry in rd.flatten() {
        let fname = entry.file_name();
        let Some(s) = fname.to_str() else { continue };
        let Some(rest) = s.strip_prefix(prefix) else { continue };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let p = entry.path();
        if read_text(&p.join("name")).as_deref() == Ok(name) {
            found.push(p);
        }
    }
    if found.len() != 1 {
        return Err(format!("无法唯一确定 {name} 设备"));
    }
    Ok(found.pop().unwrap())
}

fn discover() -> (BTreeMap<String, PathBuf>, Map<String, Value>, Vec<String>) {
    let mut paths = BTreeMap::new();
    let mut meta = Map::new();
    let mut errors = Vec::new();
    for &(key, name, options) in &[
        ("dell_profile", "alienware-wmi", PROFILES),
        ("dell_thermal", "dell-pc", THERMAL),
    ] {
        match find_named(Path::new("/sys/class/platform-profile"), "platform-profile-", name) {
            Ok(p) => {
                if let Ok(raw) = read_text(&p.join("choices")) {
                    let avail: BTreeSet<&str> = raw.split_whitespace().collect();
                    let choices: Vec<Value> = options
                        .iter()
                        .filter(|&&k| avail.contains(k))
                        .map(|&k| Value::String(k.into()))
                        .collect();
                    meta.insert(format!("{key}_choices"), Value::Array(choices));
                    paths.insert(key.to_string(), p.join("profile"));
                } else {
                    errors.push(format!("无法读取 {name} choices"));
                }
            }
            Err(e) => errors.push(e),
        }
    }
    match find_named(Path::new("/sys/class/hwmon"), "hwmon", "alienware_wmi") {
        Ok(hw) => {
            for index in [1, 2] {
                let role = match read_text(&hw.join(format!("fan{index}_label"))).as_deref() {
                    Ok("CPU Fan") => Some("cpu"),
                    Ok("GPU Fan") => Some("gpu"),
                    _ => None,
                };
                if let Some(r) = role {
                    let key = format!("dell_fan_{r}");
                    if paths.contains_key(&key) {
                        errors.push("风扇名称重复".into());
                        break;
                    }
                    paths.insert(key.clone(), hw.join(format!("fan{index}_boost")));
                    for (suffix, field) in [("input", "rpm"), ("max", "max")] {
                        if let Ok(s) = read_text(&hw.join(format!("fan{index}_{suffix}")))
                            && let Ok(n) = s.parse::<i64>()
                        {
                            meta.insert(format!("{key}_{field}"), Value::from(n));
                        }
                    }
                    if let Ok(lbl) = read_text(&hw.join(format!("temp{index}_label"))) {
                        let lower = lbl.to_ascii_lowercase();
                        if matches!(lower.as_str(), "cpu" | "gpu")
                            && let Ok(s) = read_text(&hw.join(format!("temp{index}_input")))
                            && let Ok(n) = s.parse::<i64>()
                        {
                            meta.insert(format!("dell_temp_{lower}"), Value::from(n as f64 / 1000.0));
                        }
                    }
                }
            }
        }
        Err(e) => errors.push(e),
    }
    let led = Path::new(LED_DIR);
    match read_text(&led.join("max_brightness")).and_then(|s| s.parse::<i64>().map_err(|e| e.to_string())) {
        Ok(maximum) => {
            if (1..=2).contains(&maximum) {
                meta.insert("dell_brightness_max".into(), Value::from(maximum));
                paths.insert("dell_brightness".into(), led.join("brightness"));
            }
            paths.insert("dell_timeout".into(), led.join("stop_timeout"));
            for &t in TRIGGERS_KEYS {
                paths.insert(t.into(), led.join("start_triggers"));
            }
        }
        Err(e) => errors.push(e),
    }
    (paths, meta, errors)
}

fn get_field(key: &str, path: &Path) -> Result<Value, String> {
    let raw = read_text(path)?;
    if TRIGGERS_KEYS.contains(&key) {
        let trigger = key.strip_prefix("dell_trigger_").unwrap();
        let flags: BTreeSet<&str> = raw.split_whitespace().collect();
        let has_plus = flags.contains(format!("+{trigger}").as_str());
        let has_minus = flags.contains(format!("-{trigger}").as_str());
        if has_plus == has_minus {
            return Err(format!("无法读取 {trigger} 触发状态"));
        }
        return Ok(Value::Bool(has_plus));
    }
    if key == "dell_timeout" {
        let Some(unit) = raw.chars().last() else {
            return Err("无法读取背光超时".into());
        };
        let mult = match unit {
            's' => 1i64,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => return Err("无法读取背光超时".into()),
        };
        let num_s = &raw[..raw.len() - 1];
        if num_s.is_empty() || !num_s.bytes().all(|b| b.is_ascii_digit()) {
            return Err("无法读取背光超时".into());
        }
        let n: i64 = num_s.parse().map_err(|_| "无法读取背光超时".to_string())?;
        return Ok(Value::from(n * mult));
    }
    if PROFILES_KEYS.contains(&key) {
        Ok(Value::String(raw))
    } else {
        let n: i64 = raw.parse().map_err(|e: std::num::ParseIntError| e.to_string())?;
        Ok(Value::from(n))
    }
}

fn put_field(key: &str, path: &Path, value: &Value) -> Result<(), String> {
    let text = if TRIGGERS_KEYS.contains(&key) {
        let b = value.as_bool().ok_or_else(|| "布尔值无效".to_string())?;
        let trigger = key.strip_prefix("dell_trigger_").unwrap();
        format!("{}{}", if b { "+" } else { "-" }, trigger)
    } else if key == "dell_timeout" {
        let n = value.as_i64().ok_or_else(|| "超时值无效".to_string())?;
        TIMEOUTS
            .iter()
            .find(|&&(t, _)| t == n)
            .map(|&(_, s)| s.to_string())
            .ok_or_else(|| "超时值无效".to_string())?
    } else {
        match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return Err("值类型无效".into()),
        }
    };
    write_text(path, &text)?;
    let mut actual = Value::Null;
    for ms in [0u64, 15, 30, 60, 120, 180, 250] {
        if ms > 0 {
            thread::sleep(Duration::from_millis(ms));
        }
        actual = get_field(key, path)?;
        if json_eq(&actual, value) {
            return Ok(());
        }
    }
    Err(format!("{}回读不符，预期 {value}，实际 {actual}", dell_name(key)))
}

fn check_value(key: &str, value: &Value, meta: &Map<String, Value>) -> Result<(), String> {
    let mut one = Map::new();
    one.insert(key.to_string(), value.clone());
    validate(&one)?;
    if PROFILES_KEYS.contains(&key) {
        let ok = meta
            .get(&format!("{key}_choices"))
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|c| json_eq(c, value)));
        if !ok {
            return Err(format!("本机不支持 {} 的选项 {value}", dell_name(key)));
        }
    }
    if key == "dell_brightness" {
        let max = meta.get("dell_brightness_max").and_then(Value::as_i64).unwrap_or(0);
        if value.as_i64().unwrap_or(99) > max {
            return Err("背光亮度超出设备范围".into());
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
struct HidController {
    node: PathBuf,
    device: String,
    identity: String,
}

fn find_controller() -> Result<Option<HidController>, String> {
    let mut matches = Vec::new();
    let Ok(rd) = fs::read_dir("/sys/class/hidraw") else {
        return Ok(None);
    };
    for entry in rd.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        let Some(rest) = name.strip_prefix("hidraw") else { continue };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let dev_path = entry.path().join("device");
        let Ok(resolved) = fs::canonicalize(&dev_path) else { continue };
        let Some(hid) = resolved.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(suffix) = hid.strip_prefix("0003:187C:0550.") else { continue };
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(desc) = fs::read(dev_path.join("report_descriptor")) else { continue };
        if desc != DESC {
            continue;
        }
        let Ok(boot) = read_text(Path::new("/proc/sys/kernel/random/boot_id")) else { continue };
        let Ok(dev_num) = read_text(&entry.path().join("dev")) else { continue };
        matches.push(HidController {
            node: Path::new("/dev").join(name),
            device: dev_num,
            identity: format!("{boot}/{hid}"),
        });
    }
    if matches.len() > 1 {
        return Err("检测到多个 AlienFX 控制器".into());
    }
    Ok(matches.pop())
}

fn make_report(op: u8, data: &[u8]) -> [u8; REPORT_SIZE] {
    let mut buf = [0u8; REPORT_SIZE];
    buf[0] = 0;
    buf[1] = 3;
    buf[2] = op;
    let n = data.len().min(REPORT_SIZE - 3);
    buf[3..3 + n].copy_from_slice(&data[..n]);
    buf
}

fn parse_rgb_hex(s: &str) -> [u8; 3] {
    let r = u8::from_str_radix(&s[1..3], 16).unwrap_or(0);
    let g = u8::from_str_radix(&s[3..5], 16).unwrap_or(0);
    let b = u8::from_str_radix(&s[5..7], 16).unwrap_or(0);
    [r, g, b]
}

fn build_reports(rgb: &Value) -> Result<Vec<[u8; REPORT_SIZE]>, String> {
    validate_rgb(rgb)?;
    let mut out = Vec::new();
    out.push(make_report(0x21, &[0, 1, 0xFF, 0xFF]));
    let zones = rgb["zones"].as_array().unwrap();
    let brightness = rgb["brightness"].as_i64().unwrap() as u8;
    let mut palette: Vec<String> = zones
        .iter()
        .map(|z| z["color"].as_str().unwrap().to_string())
        .collect();
    let uniq: BTreeSet<String> = palette.iter().map(|s| s.to_ascii_lowercase()).collect();
    if uniq.len() == 1 {
        for slot in palette.iter_mut().skip(1) {
            *slot = "#000000".into();
        }
    }
    for (idx, (&zone_id, z)) in ZONES.iter().zip(zones.iter()).enumerate() {
        let name = z["effect"].as_str().unwrap();
        let mut colors: Vec<String> = vec![z["color"].as_str().unwrap().to_string()];
        let mut kind: u8 = 2;
        let mut ms: u16 = z["duration"].as_i64().unwrap() as u16;
        match name {
            "static" | "off" => {
                kind = 0;
                ms = 2000;
                if name == "off" {
                    colors = vec!["#000000".into()];
                }
            }
            "pulse" => {
                ms /= 2;
                colors.push("#000000".into());
            }
            "flash" => {
                kind = 1;
            }
            "morph" => {
                colors.push(z["color2"].as_str().unwrap().to_string());
            }
            "spectrum" => {
                colors = RAINBOW.iter().map(|s| (*s).to_string()).collect();
            }
            "wave" => {
                colors = (0..4)
                    .map(|step| palette[(idx + 4 - step) % 4].clone())
                    .collect();
            }
            _ => {}
        }
        let tempo: u16 = if kind == 0 {
            250
        } else {
            ((ms as f64 / 10.0).round() as u16).clamp(15, 250)
        };
        out.push(make_report(0x23, &[1, 0, 1, zone_id]));
        for chunk in colors.chunks(3) {
            let mut data = Vec::with_capacity(24);
            for color in chunk {
                data.push(kind);
                data.extend_from_slice(&ms.to_be_bytes());
                data.extend_from_slice(&tempo.to_be_bytes());
                data.extend_from_slice(&parse_rgb_hex(color));
            }
            out.push(make_report(0x24, &data));
        }
    }
    out.push(make_report(0x21, &[0, 3, 0xFF, 0xFF]));
    let mut dim = vec![100 - brightness, 0, ZONES.len() as u8];
    dim.extend_from_slice(ZONES);
    out.push(make_report(0x26, &dim));
    Ok(out)
}

fn hex_spaced(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

fn exchange(file: &File, packet: &[u8; REPORT_SIZE]) -> Result<[u8; REPORT_SIZE], String> {
    let op = packet[2];
    let finish = op == 0x21 && packet[4] == 3;
    let header = if op == 0x20 { 4 } else { 3 };
    let cmd_str = hex_spaced(&packet[2..if op == 0x21 { 5 } else { header }]);
    let mut tx = *packet;
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), SET_OUTPUT as libc::c_ulong, tx.as_mut_ptr()) };
    if rc < 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!("AlienFX 命令 {cmd_str} 通信失败，{e}。请重试。"));
    }
    if rc as usize != REPORT_SIZE {
        return Err(format!("AlienFX 命令 {cmd_str} 通信失败，只发送了 {rc}/{REPORT_SIZE} 字节。请重试。"));
    }
    let delays: &[u64] = if finish { &[120, 200, 300, 400] } else { &[65, 65, 100] };
    let mut reply = [0u8; REPORT_SIZE];
    let mut last_count = 0usize;
    for &ms in delays {
        thread::sleep(Duration::from_millis(ms));
        reply = [0u8; REPORT_SIZE];
        let rrc = unsafe { libc::ioctl(file.as_raw_fd(), GET_INPUT as libc::c_ulong, reply.as_mut_ptr()) };
        if rrc < 0 {
            let e = std::io::Error::last_os_error();
            return Err(format!("AlienFX 命令 {cmd_str} 通信失败，{e}。请重试。"));
        }
        last_count = rrc as usize;
        if last_count != REPORT_SIZE || reply[..header] != packet[..header] {
            continue;
        }
        if op == 0x21 && reply == *packet && &packet[5..7] == b"\xff\xff" {
            return Ok(reply);
        }
        if matches!(op, 0x23 | 0x24 | 0x26) && reply == *packet {
            continue;
        }
        if finish && reply[5] != 0 {
            continue;
        }
        return Ok(reply);
    }
    if finish && last_count == REPORT_SIZE && reply[..header] == packet[..header] {
        return Err(format!("AlienFX 播放未确认，状态码 0x{:02X}，请重试。", reply[5]));
    }
    Err(format!(
        "AlienFX 命令 {cmd_str} 应答无效，收到 {last_count} 字节，开头为 {}。请重试。",
        hex_spaced(&reply[..10])
    ))
}

#[repr(C)]
struct HidrawDevinfo {
    bustype: u32,
    vendor: u16,
    product: u16,
}

#[repr(C)]
struct HidrawReportDescriptor {
    size: u32,
    value: [u8; 4096],
}

fn open_controller(device: &HidController) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&device.node)
        .map_err(|e| e.to_string())?;
    let st = file.metadata().map_err(|e| e.to_string())?;
    let dev_str = format!("{}:{}", libc::major(st.rdev()), libc::minor(st.rdev()));
    if !st.file_type().is_char_device() || dev_str != device.device {
        return Err("AlienFX 设备编号已改变".into());
    }
    let mut info = HidrawDevinfo { bustype: 0, vendor: 0, product: 0 };
    if unsafe { libc::ioctl(file.as_raw_fd(), 0x80084803u64 as libc::c_ulong, &mut info) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if (info.bustype, info.vendor, info.product) != (3, 0x187C, 0x0550) {
        return Err("AlienFX USB 标识不符".into());
    }
    let mut desc_size: u32 = 0;
    if unsafe { libc::ioctl(file.as_raw_fd(), 0x80044801u64 as libc::c_ulong, &mut desc_size) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if desc_size as usize != DESC.len() {
        return Err("AlienFX 描述符长度不符".into());
    }
    let mut desc = HidrawReportDescriptor { size: DESC.len() as u32, value: [0u8; 4096] };
    if unsafe { libc::ioctl(file.as_raw_fd(), 0x90044802u64 as libc::c_ulong, &mut desc) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if &desc.value[..DESC.len()] != DESC || find_controller()?.as_ref() != Some(device) {
        return Err("AlienFX 设备已改变".into());
    }
    let plat_reply = exchange(&file, &make_report(0x20, &[2]))?;
    let platform = u16::from_be_bytes([plat_reply[4], plat_reply[5]]);
    if platform != PLATFORM_ID {
        return Err(format!("AlienFX 平台编号 0x{platform:04X} 与 Dell G15 5511 不符"));
    }
    Ok(file)
}

enum SendError {
    NotSent(String),
    Failed(String),
}

fn send_rgb(device: &HidController, rgb: &Value) -> Result<(), SendError> {
    let led_path = Path::new(LED_DIR).join("brightness");
    let (level, file) = (|| -> Result<(i64, File), String> {
        let lvl = get_field("dell_brightness", &led_path)?
            .as_i64()
            .unwrap_or(0);
        if !matches!(lvl, 1 | 2) {
            return Err("请先开启键盘背光".into());
        }
        put_field("dell_brightness", &led_path, &Value::from(lvl))?;
        thread::sleep(Duration::from_millis(350));
        let fd = open_controller(device)?;
        Ok((lvl, fd))
    })()
    .map_err(|e| SendError::NotSent(format!("无法连接 AlienFX 控制器，{e}。请重新读取设备后重试。")))?;

    (|| -> Result<(), String> {
        exchange(&file, &make_report(0x21, &[0, 4, 0xFF, 0xFF]))?;
        for packet in build_reports(rgb)? {
            exchange(&file, &packet)?;
        }
        let status = exchange(&file, &make_report(0x20, &[1]))?;
        if status[4] != 0 {
            return Err(format!("AlienFX 控制器尚未就绪，状态 0x{:02X}", status[4]));
        }
        if get_field("dell_brightness", &led_path)?.as_i64() != Some(level) {
            return Err("键盘背光档位已改变，请重新读取".into());
        }
        if find_controller()?.as_ref() != Some(device) {
            return Err("AlienFX 设备已断开，请重新读取后重试".into());
        }
        Ok(())
    })()
    .map_err(SendError::Failed)
}

fn load_rgb(device: &HidController) -> Result<Option<Value>, String> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(CACHE_PATH)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            if unsafe { libc::geteuid() != 0 } {
                return Ok(None);
            }
            return Err(e.to_string());
        }
        Err(e) => return Err(e.to_string()),
    };
    let st = file.metadata().map_err(|e| e.to_string())?;
    let euid = unsafe { libc::geteuid() };
    if !st.file_type().is_file() || st.uid() != euid || (st.mode() & 0o077) != 0 || st.size() > 4096 {
        return Err("灯效记录文件的权限或大小无效".into());
    }
    let raw = fs::read_to_string(CACHE_PATH).unwrap_or_default();
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else { return Ok(None) };
    if obj.get("device").and_then(Value::as_str) != Some(device.identity.as_str())
        || obj.get("protocol").and_then(Value::as_str) != Some(RGB_PROTOCOL)
    {
        return Ok(None);
    }
    match obj.get("rgb") {
        Some(v) if !v.is_null() => {
            if validate_rgb(v).is_ok() {
                Ok(Some(v.clone()))
            } else {
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

fn store_rgb(device: &HidController, rgb: Option<&Value>) -> Result<(), String> {
    let dir = Path::new(CACHE_PATH).parent().unwrap();
    let st = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    let euid = unsafe { libc::geteuid() };
    if !st.file_type().is_dir() || st.uid() != euid || (st.mode() & 0o022) != 0 {
        return Err("CorePilot 服务状态目录权限无效".into());
    }
    let mut tmp = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let payload = json!({
        "device": device.identity,
        "protocol": RGB_PROTOCOL,
        "rgb": rgb,
    });
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    tmp.write_all(&bytes).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(CACHE_PATH).map_err(|e| e.error.to_string())?;
    Ok(())
}

fn set_rgb(device: &HidController, rgb: &Value, previous: Option<&Value>) -> Result<(), String> {
    store_rgb(device, None)?;
    match send_rgb(device, rgb) {
        Ok(()) => {
            store_rgb(device, Some(rgb))?;
            Ok(())
        }
        Err(SendError::NotSent(e)) => {
            if let Some(prev) = previous {
                let _ = store_rgb(device, Some(prev));
            }
            Err(e)
        }
        Err(SendError::Failed(e)) => {
            if let Some(prev) = previous {
                match send_rgb(device, prev) {
                    Ok(()) => {
                        let _ = store_rgb(device, Some(prev));
                    }
                    Err(SendError::NotSent(re)) | Err(SendError::Failed(re)) => {
                        return Err(format!("灯效调整失败，{e}。恢复灯效失败，{re}"));
                    }
                }
            }
            Err(e)
        }
    }
}

pub fn initialize_rgb(rgb: &Value, confirmed: bool) -> Result<(), String> {
    if !confirmed {
        return Err("首次设置灯效需要单独确认".into());
    }
    validate_rgb(rgb)?;
    let _g = lock().lock().unwrap();
    if !supported() {
        return Err("只支持 Dell G15 5511".into());
    }
    let Some(device) = find_controller()? else {
        return Err("没有可用的 AlienFX 控制器".into());
    };
    let prev = load_rgb(&device)?;
    if let Some(ref p) = prev
        && !json_eq(p, rgb)
    {
        return Err("灯效已有记录，请重新读取并通过常规设置应用".into());
    }
    set_rgb(&device, rgb, prev.as_ref())
}

pub fn read_settings() -> Map<String, Value> {
    let mut warnings: Vec<Value> = Vec::new();
    let mut locked: Vec<Value> = Vec::new();
    let mut result = Map::new();
    result.insert("dell_rgb_available".into(), Value::Bool(false));
    result.insert("dell_rgb_known".into(), Value::Bool(false));

    let _g = lock().lock().unwrap();
    if !supported() {
        warnings.push(Value::String("本模块仅支持 Dell G15 5511".into()));
        result.insert("dell_warnings".into(), Value::Array(warnings));
        result.insert("dell_locked".into(), Value::Array(locked));
        return result;
    }
    let (paths, meta, issues) = discover();
    for iss in issues {
        warnings.push(Value::String(iss));
    }
    for (k, v) in &meta {
        result.insert(k.clone(), v.clone());
    }
    for (k, path) in &paths {
        match get_field(k, path).and_then(|v| check_value(k, &v, &meta).map(|()| v)) {
            Ok(v) => { result.insert(k.clone(), v); }
            Err(e) => warnings.push(Value::String(format!("{}读取失败，{e}", dell_name(k)))),
        }
    }
    if result.contains_key("dell_profile") && result.contains_key("dell_thermal") {
        result.insert("dell_linked".into(), Value::Bool(true));
    }
    if let Some(p) = result.get("dell_profile").and_then(Value::as_str) {
        result.insert("dell_gmode".into(), Value::Bool(p == "performance"));
    }
    if FANS_KEYS.iter().any(|&k| !result.contains_key(k)) {
        for &pk in PROFILES_KEYS {
            if result.contains_key(pk) {
                locked.push(Value::String(pk.into()));
            }
        }
    }
    match find_controller() {
        Ok(Some(dev)) => {
            result.insert("dell_rgb_available".into(), Value::Bool(true));
            if result.get("dell_brightness").and_then(Value::as_i64) == Some(0) {
                warnings.push(Value::String(
                    "系统键盘背光当前为零，若灯效不可见，请调高背光亮度。".into(),
                ));
            }
            match load_rgb(&dev) {
                Ok(Some(rgb)) => {
                    result.insert("dell_rgb".into(), rgb);
                    result.insert("dell_rgb_known".into(), Value::Bool(true));
                }
                Ok(None) => {}
                Err(e) => warnings.push(Value::String(e)),
            }
        }
        Ok(None) => {}
        Err(e) => warnings.push(Value::String(e)),
    }
    result.insert("dell_warnings".into(), Value::Array(warnings));
    result.insert("dell_locked".into(), Value::Array(locked));
    result
}

fn order_keys(values: &Map<String, Value>) -> Vec<String> {
    let mut triggers: Vec<&str> = TRIGGERS_KEYS
        .iter()
        .copied()
        .filter(|k| values.contains_key(*k))
        .collect();
    triggers.sort_by_key(|k| !values[*k].as_bool().unwrap_or(false));
    if let Some(br) = values.get("dell_brightness").and_then(Value::as_i64) {
        if br != 0 {
            triggers.insert(0, "dell_brightness");
        } else {
            triggers.push("dell_brightness");
        }
    }
    let mut seq = Vec::new();
    for &k in PROFILES_KEYS.iter().chain(FANS_KEYS.iter()).chain(&["dell_timeout"]) {
        if values.contains_key(k) {
            seq.push(k.to_string());
        }
    }
    for k in triggers {
        seq.push(k.to_string());
    }
    seq
}

fn sync_fields(
    paths: &BTreeMap<String, PathBuf>,
    values: &Map<String, Value>,
    power: Option<&str>,
    restore: bool,
) -> Result<(), String> {
    let mut errors = Vec::new();
    let mut thermal_written = false;
    for key in order_keys(values) {
        let target = &values[&key];
        let path = &paths[&key];
        let step: Result<(), String> = (|| {
            if key == "dell_timeout" {
                let cur_p = read_text(Path::new(AC_PATH))?;
                if Some(cur_p.as_str()) != power {
                    return Err("供电方式已改变，停止调整背光超时".into());
                }
            }
            let changed = match get_field(&key, path) {
                Ok(v) => !json_eq(&v, target),
                Err(_) if restore => true,
                Err(e) => return Err(e),
            };
            if changed || (key == "dell_profile" && (thermal_written || target.as_str() == Some("performance"))) {
                if key == "dell_thermal" {
                    thermal_written = true;
                }
                put_field(&key, path, target)?;
            }
            Ok(())
        })();
        if let Err(e) = step {
            if !restore {
                return Err(e);
            }
            errors.push(format!("{} {e}", dell_name(&key)));
        }
    }
    for (key, value) in values {
        match get_field(key, &paths[key]) {
            Ok(actual) if !json_eq(&actual, value) => {
                errors.push(format!("{}最终回读不符，预期 {value}，实际 {actual}", dell_name(key)));
            }
            Err(e) => errors.push(format!("{} {e}", dell_name(key))),
            _ => {}
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("，"));
    }
    Ok(())
}

pub fn apply_settings(patch: &Map<String, Value>) -> Result<(), String> {
    validate(patch)?;
    if patch.is_empty() {
        return Ok(());
    }
    let _g = lock().lock().unwrap();
    if !supported() {
        return Err("只支持 Dell G15 5511".into());
    }
    let mut rgb_ctx: Option<(HidController, Value)> = None;
    if patch.contains_key("dell_rgb") {
        let device = find_controller()?;
        let old_rgb = match &device {
            Some(d) => load_rgb(d)?,
            None => None,
        };
        let (Some(dev), Some(old)) = (device, old_rgb) else {
            return Err("首次灯效必须单独确认，不能随方案应用".into());
        };
        rgb_ctx = Some((dev, old));
    }

    let has_non_rgb = patch.keys().any(|k| k != "dell_rgb");
    let (paths, before, target, power) = if has_non_rgb {
        let (paths, meta, _) = discover();
        let requested: BTreeSet<&str> = patch.keys().filter(|k| k.as_str() != "dell_rgb").map(String::as_str).collect();
        let mut needed: BTreeSet<String> = requested.iter().map(|&s| s.to_string()).collect();
        if requested.iter().any(|k| PROFILES_KEYS.contains(k)) {
            for &k in FANS_KEYS {
                needed.insert(k.into());
            }
            for &k in PROFILES_KEYS {
                if paths.contains_key(k) {
                    needed.insert(k.into());
                }
            }
        }
        if requested.iter().any(|k| TRIGGERS_KEYS.contains(k)) {
            for &k in TRIGGERS_KEYS {
                needed.insert(k.into());
            }
            needed.insert("dell_brightness".into());
        }
        if requested.contains("dell_brightness") {
            for &k in TRIGGERS_KEYS {
                if let Some(p) = paths.get(k)
                    && get_field(k, p).is_ok()
                {
                    needed.insert(k.into());
                }
            }
        }
        let missing: Vec<&str> = needed
            .iter()
            .filter(|k| !paths.contains_key(k.as_str()))
            .map(|k| dell_name(k))
            .collect();
        if !missing.is_empty() {
            return Err(format!("缺少可恢复的设置 {}", missing.join("、")));
        }
        let power = if needed.contains("dell_timeout") {
            Some(read_text(Path::new(AC_PATH))?)
        } else {
            None
        };
        let mut before = Map::new();
        for key in &needed {
            let val = get_field(key, &paths[key])
                .and_then(|v| check_value(key, &v, &meta).map(|()| v))
                .map_err(|e| format!("无法读取或恢复{}，{e}", dell_name(key)))?;
            before.insert(key.clone(), val);
            if requested.contains(key.as_str()) {
                check_value(key, &patch[key], &meta)?;
            }
        }
        let mut target = before.clone();
        for &k in &requested {
            target.insert(k.to_string(), patch[k].clone());
        }
        if requested.iter().any(|k| TRIGGERS_KEYS.contains(k))
            && target.get("dell_brightness").and_then(Value::as_i64).unwrap_or(0) != 0
            && !TRIGGERS_KEYS.iter().any(|&k| target.get(k).and_then(Value::as_bool) == Some(true))
        {
            return Err("请保留至少一种背光唤醒方式，需要关闭背光时可将亮度设为零".into());
        }
        (paths, before, target, power)
    } else {
        (BTreeMap::new(), Map::new(), Map::new(), None)
    };

    let res: Result<(), String> = (|| {
        if has_non_rgb {
            sync_fields(&paths, &target, power.as_deref(), false)?;
        }
        if let Some((dev, old)) = &rgb_ctx {
            set_rgb(dev, &patch["dell_rgb"], Some(old))?;
        }
        Ok(())
    })();

    if let Err(err) = res {
        if has_non_rgb
            && let Err(re) = sync_fields(&paths, &before, power.as_deref(), true)
        {
            return Err(format!("Dell 设置失败，{err}，恢复失败，{re}"));
        }
        return Err(err);
    }
    Ok(())
}
