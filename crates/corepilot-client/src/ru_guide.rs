// SPDX-License-Identifier: GPL-3.0-only
//! Generate verified RU.EFI memory edit guides from live BIOS ROM proof + memory draft.

use crate::i18n::tr;
use crate::service_text::message;
use corepilot_hw::{memory_ifr as mem, memory_rom};
use corepilot_protocol::{MAX_LINE_BYTES, PROTOCOL_VERSION, SOCKET_PATH};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn receive_reply(reader: &mut BufReader<&UnixStream>, expected_op: &str) -> Result<Map<String, Value>, String> {
    let mut buf = Vec::new();
    let n = reader.read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
    if n == 0 || n > MAX_LINE_BYTES || !buf.ends_with(b"\n") {
        return Err(tr("系统服务返回的数据不完整。", "The service returned incomplete data.").into());
    }
    let val: Value = serde_json::from_slice(&buf).map_err(|e| e.to_string())?;
    let Some(obj) = val.as_object() else {
        return Err(tr("系统服务响应无效，请检查 CorePilot 版本。", "Invalid service response. Check the CorePilot version.").into());
    };
    if obj.get("op").and_then(Value::as_str) != Some(expected_op) {
        return Err(tr("系统服务响应无效，请检查 CorePilot 版本。", "Invalid service response. Check the CorePilot version.").into());
    }
    if let Some(err) = obj.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return Err(message(err));
    }
    Ok(obj.clone())
}

fn verified_service() -> Result<UnixStream, String> {
    let stream = UnixStream::connect(SOCKET_PATH).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        if libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        ) != 0
            || cred.uid != 0
        {
            return Err(tr("系统服务身份无效。", "Could not verify the system service.").into());
        }
    }

    let mut reader = BufReader::new(&stream);
    let hello = receive_reply(&mut reader, "hello")?;
    if hello.get("protocol").and_then(Value::as_u64) != Some(u64::from(PROTOCOL_VERSION)) {
        return Err(tr("请同步更新 CorePilot 系统服务。", "Update the CorePilot system service to match the client.").into());
    }
    Ok(stream)
}

pub fn read_setup_forms() -> Result<corepilot_hw::ifr::Document, String> {
    let stream = verified_service()?;
    let mut reader = BufReader::new(&stream);
    let mut data = Vec::new();
    let mut count = None;
    for page in 0..64 {
        writeln!(
            &stream,
            "{}",
            serde_json::json!({"op":"bios_ifr","page":page})
        )
        .map_err(|e| e.to_string())?;
        let reply = receive_reply(&mut reader, "bios_ifr")?;
        let pages = reply.get("pages").and_then(Value::as_u64).unwrap_or(0);
        let hex = reply.get("hii").and_then(Value::as_str).unwrap_or_default();
        if pages > 64
            || count.replace(pages).is_some_and(|n| n != pages)
            || reply.get("page").and_then(Value::as_u64) != Some(page)
            || pages <= page
            || hex.is_empty()
            || !hex.is_ascii()
            || hex.len() % 2 != 0
        {
            return Err(tr("IFR 数据不完整", "Incomplete IFR data").into());
        }
        for pos in (0..hex.len()).step_by(2) {
            data.push(u8::from_str_radix(&hex[pos..pos + 2], 16).map_err(|e| e.to_string())?);
        }
        if page + 1 == pages {
            return corepilot_hw::ifr::parse(&data);
        }
    }
    Err("HII package limit".into())
}

fn request_live_rom() -> Result<Map<String, Value>, String> {
    let stream = verified_service()?;
    let mut reader = BufReader::new(&stream);
    let mut writer=&stream;
    writer.write_all(b"{\"op\":\"ru_guide\"}\n").map_err(|e| e.to_string())?;
    receive_reply(&mut reader, "ru_guide")
}

pub fn request_guide(data: &Map<String, Value>, changes: &BTreeMap<String, u32>) -> Result<String, String> {
    let expected_val = memory_rom::snapshot(data)?;
    let expected = expected_val
        .as_object()
        .ok_or_else(|| "无效的内存快照".to_string())?;
    let response = request_live_rom()?;
    if response.get("settings").and_then(Value::as_object) != Some(expected) {
        return Err(tr(
            "设备或内存设置已变化，请重新读取并核对草稿。",
            "The device or memory settings changed. Refresh and check the draft.",
        )
        .into());
    }
    let proof = response
        .get("rom")
        .and_then(Value::as_object)
        .ok_or_else(|| tr("无法核实本机 ROM 中的内存设置。", "Could not verify memory settings in the system ROM.").to_string())?;
    render(expected, changes, proof)
}

fn hex_bytes(val: u32, size: usize) -> String {
    let bytes = val.to_le_bytes();
    bytes[..size]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn location(addr: usize) -> String {
    format!("`0x{addr:03X}` | `{:03X}` | `{:03X}` | `{:X}`", addr & !255, addr & !15, addr & 15)
}

pub fn render(
    data: &Map<String, Value>,
    changes: &BTreeMap<String, u32>,
    proof: &Map<String, Value>,
) -> Result<String, String> {
    let snap_val = memory_rom::snapshot(data)?;
    let snap_data = snap_val
        .as_object()
        .ok_or_else(|| "无效的内存快照".to_string())?;
    let manifest_val = memory_rom::manifest();
    if Some(proof) != manifest_val.as_object() {
        return Err(tr("无法核实本机 ROM 中的内存设置。", "Could not verify memory settings in the system ROM.").into());
    }
    let snapshot = snap_data
        .get("fw_ifr")
        .and_then(Value::as_object)
        .ok_or_else(|| "缺少 fw_ifr".to_string())?;
    let modules = snap_data
        .get("fw_memory")
        .and_then(Value::as_array)
        .ok_or_else(|| "缺少 fw_memory".to_string())?;
    if modules.is_empty()
        || modules.iter().any(|m| {
            m.get("type").and_then(Value::as_str) != Some("DDR4")
                || m.get("rated_mt").and_then(Value::as_i64).is_none_or(|r| r <= 0)
        })
    {
        return Err(tr("无法确认 DDR4 内存条的额定速率。", "Could not verify the rated speed of the DDR4 modules.").into());
    }

    let now_vals: BTreeMap<String, u32> = snapshot
        .get("values")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_u64().map(|n| (k.clone(), n as u32)))
                .collect()
        })
        .unwrap_or_default();

    let mut patch = BTreeMap::new();
    for (k, &v) in changes {
        if now_vals.get(k) != Some(&v) && mem::FIELDS.iter().any(|f| f.key == k) {
            patch.insert(k.clone(), v);
        }
    }

    let mut edits: Vec<(usize, &str, u8, u8)> = Vec::new();
    for (k, &v) in &patch {
        if let (Some(f), Some(&old_v)) = (mem::FIELDS.iter().find(|f| f.key == k), now_vals.get(k)) {
            let old_b = old_v.to_le_bytes();
            let new_b = v.to_le_bytes();
            for i in 0..f.size {
                if old_b[i] != new_b[i] {
                    edits.push((f.offset + i, f.title, old_b[i], new_b[i]));
                }
            }
        }
    }
    edits.sort_by_key(|e| e.0);

    let board = proof.get("board").and_then(Value::as_str).unwrap_or("");
    let version = proof.get("version").and_then(Value::as_str).unwrap_or("");
    let (_, guid, size) = mem::STORES
        .iter()
        .copied()
        .find(|&(name, _, _)| name == "SaSetup")
        .unwrap_or(("SaSetup", "72c5e28c-7783-43a1-8767-fad73fccafa4", 0x44C));

    let mut lines = vec![
        tr("# Dell G15 5511 · RU.EFI 内存设置指引", "# Dell G15 5511 · RU.EFI memory guide").to_string(),
        String::new(),
        format!(
            "{} `{board}` · BIOS `{version}` · {} `SaSetup`",
            tr("主板", "Board"),
            tr("UEFI 变量", "UEFI variable")
        ),
        String::new(),
        format!(
            "GUID `{}` · {} `0x{size:03X}`（{size} {}）",
            guid.to_ascii_uppercase(),
            tr("数据长度", "Data size"),
            tr("字节", "bytes")
        ),
        String::new(),
    ];

    for (idx, m) in modules.iter().enumerate() {
        let configured = m
            .get("mt")
            .and_then(Value::as_u64)
            .map(|n| format!("{n} MT/s"))
            .unwrap_or_else(|| tr("未报告", "Not reported").to_string());
        let cap = m
            .get("mib")
            .and_then(Value::as_u64)
            .map(|n| format!("{n} MiB"))
            .unwrap_or_else(|| tr("容量未知", "Unknown capacity").to_string());
        let rated = m.get("rated_mt").and_then(Value::as_u64).unwrap_or(0);
        lines.push(format!(
            "- {} {} · DDR4 · {cap} · {} {rated} MT/s · {} {configured}",
            tr("内存条", "Module"),
            idx + 1,
            tr("额定速率", "Rated speed"),
            tr("配置速率", "Configured speed")
        ));
    }

    lines.push(String::new());
    lines.push(tr("## 草稿修改表", "## Draft changes").to_string());
    lines.push(String::new());
    if patch.is_empty() {
        lines.push(
            tr(
                "当前没有改动。要生成修改表，请先在 CorePilot 保存内存草稿，再导出指引。",
                "No changes. To generate a list of edits, save a memory draft in CorePilot and export again.",
            )
            .to_string(),
        );
    } else {
        lines.push(tr("地址和字节均用十六进制表示。", "Addresses and bytes are in hexadecimal.").to_string());
        lines.push(String::new());
        lines.push(
            tr(
                "| 设置 | 偏移 | 页首 | 行首 | 列 | 原值 | 目标值 |",
                "| Setting | Offset | Page | Row | Column | Original | Target |",
            )
            .to_string(),
        );
        lines.push("|---|---|---|---|---|---|---|".into());
        for (off, title, a, b) in &edits {
            lines.push(format!("| {title} | {} | `{a:02X}` | `{b:02X}` |", location(*off)));
        }
        lines.push(String::new());
        lines.push(tr("**核对完整字段**", "**Check the full fields**").to_string());
        lines.push(String::new());
        for f in mem::FIELDS {
            if let Some(&v) = patch.get(f.key) {
                let old_v = now_vals.get(f.key).copied().unwrap_or(0);
                lines.push(format!(
                    "- {} · `0x{:03X}` · `{}` → `{}`",
                    f.title,
                    f.offset,
                    hex_bytes(old_v, f.size),
                    hex_bytes(v, f.size)
                ));
            }
        }
    }

    lines.push(String::new());
    lines.push(tr("## 在 RU.EFI 中手动操作", "## Manual steps in RU.EFI").to_string());
    lines.push(String::new());
    lines.push(tr("1. 出现 Dell 标志时按 `F12`，选择 UEFI 启动介质，启动 RU.EFI。", "1. At the Dell logo, press `F12`, select the UEFI boot device and start RU.EFI.").to_string());
    lines.push(tr("2. 按 `Alt+=`，选择 `SaSetup` 并按 `Enter`。核对机型、主板、BIOS 版本、GUID、数据长度和原字节。", "2. Press `Alt+=`, select `SaSetup` and press `Enter`. Check model, board, BIOS version, GUID, data size and original bytes.").to_string());
    let mut nav = tr(
        "3. 从变量数据的第一个字节（`0x000`）开始计算偏移，每页 256 字节，每行 16 字节。",
        "3. Count offsets from the first data byte (`0x000`), with 256 bytes per page and 16 per row.",
    )
    .to_string();
    if let Some(&(first, _, _, _)) = edits.first() {
        nav.push_str(&format!(
            " {} `0x{first:03X}` ({:03X} / {:X}).",
            tr("首个修改位置", "First change at"),
            first & !15,
            first & 15
        ));
    }
    lines.push(nav);
    if !patch.is_empty() {
        lines.push(tr("4. 用方向键选中表中的字节，按 `Enter`，输入两位十六进制目标值，再按 `Enter`。只修改表中列出的字节。", "4. Select each listed byte, press `Enter`, type the two-digit hex target and press `Enter`.").to_string());
        lines.push(tr("5. 核对完整字段，按 `Ctrl+W` 保存。重新打开 `SaSetup` 核对目标字节，再按 `Ctrl+Alt+Del` 重启。", "5. Verify full fields, press `Ctrl+W` to save, reopen `SaSetup` to verify, then press `Ctrl+Alt+Del` to restart.").to_string());
    }

    Ok(lines.join("\n") + "\n")
}
