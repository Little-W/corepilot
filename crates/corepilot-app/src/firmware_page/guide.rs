// SPDX-License-Identifier: GPL-3.0-only
//! Guide preview and localized reference tables for the selected memory profile.

use super::draft::{self, Patch, Snapshot, get, number};
use super::{Notify, labels};
use adw::prelude::*;
use corepilot_client::{
    i18n::{is_english, tr},
    ru_guide,
};
use corepilot_hw::memory_ifr as mem;
use gtk4 as gtk;
use libadwaita as adw;
use std::fmt::Write;

pub(super) fn check(snapshot: &Snapshot, patch: &Patch) -> Result<(), String> {
    if snapshot.read(&draft::path()).as_ref() != Ok(patch) {
        return Err(tr(
            "本地草稿已变化或无法读取，请重新读取固件设置。",
            "The draft changed or could not be read. Refresh the firmware settings.",
        )
        .into());
    }
    Ok(())
}

pub(super) fn generate(s: &Snapshot, patch: &Patch, export: bool) -> Result<String, String> {
    if export {
        check(s, patch)?;
    }
    let changes = s.validate(patch)?;
    if s.modules().is_empty() {
        return Err(tr(
            "无法确认 DDR4 内存条的额定速率。",
            "Could not verify the rated speed of the DDR4 modules.",
        )
        .into());
    }
    let text = ru_guide::request_guide(&s.data, &changes)?;
    Ok(complete(s, &changes, text))
}

pub(super) fn complete(s: &Snapshot, changes: &Patch, mut text: String) -> String {
    let mut second_page = false;
    for field in mem::FIELDS {
        if let Some(&target) = changes.get(field.key) {
            let current = get(s.saved(), field.key);
            let detail = format!("- {} · ", field.title);
            if let Some(pos) = text.find(&detail) {
                text.insert_str(
                    pos + detail.len(),
                    &format!(
                        "{} → {} · ",
                        labels::memory(field.key, current),
                        labels::memory(field.key, target as u16)
                    ),
                );
            }
            second_page |= field.offset >= 256;
        }
        if is_english() {
            text = text.replace(field.title, labels::field(field.key));
        }
    }
    let intro = description(s, changes);
    if let Some(pos) = text.find(tr("\n## 草稿修改表", "\n## Draft changes")) {
        text.insert_str(pos, &intro);
    } else {
        text.push_str(&intro);
    }
    if let Some(pos) = text.find("\n3. ") {
        text.insert_str(
            pos,
            tr(
                "如有不符，请退出并重新读取。",
                " If anything differs, exit and refresh the readings.",
            ),
        );
    }
    if second_page && let Some(pos) = text.find("\n4. ") {
        text.insert_str(
            pos,
            tr(
                "在首页按 `Ctrl+PgDn` 可进入第二页（`100`）。",
                " From the first page, press `Ctrl+PgDn` to reach page `100`.",
            ),
        );
    }
    if changes.is_empty() {
        text.push_str(tr(
            "4. 核对读数后退出。\n",
            "4. Check the readings and exit.\n",
        ));
    } else {
        text.push_str(tr("6. 在 CorePilot 中重新读取 BIOS 内存设置，核对时序，并在内存详情中查看配置速率。\n\n**还原字节**　在 RU.EFI 中确认当前字节与目标值一致，逐项改回表中的原值。核对后按 `Ctrl+W` 保存并重启。\n",
            "6. Refresh BIOS memory settings in CorePilot. Check the timings and open Memory details to verify the configured speed.\n\n**Restore original bytes**  In RU.EFI, verify that the current bytes match the targets. Restore each original byte, check the values, press `Ctrl+W` to save and restart.\n"));
    }
    text.push_str(&reference(s, changes));
    text
}

fn options(key: &str, values: Option<&Vec<u16>>) -> String {
    let Some(items) = values.filter(|v| !v.is_empty()) else {
        return tr("只读", "Read-only").into();
    };
    let end = items[items.len() - 1];
    match key {
        "rate" => tr("见速率表", "See rate table").into(),
        "gear" | "ref" | "profile" | "nmode" => items
            .iter()
            .map(|&v| format!("`{v:02X}` {}", labels::memory(key, v)))
            .collect::<Vec<_>>()
            .join(tr("、", ", ")),
        "ratio" if items.len() > 1 => {
            format!("0 {} {} {} {end}", tr("或", "or"), items[1], tr("至", "to"))
        }
        "ratio" | "trtp" | "twr" => items
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(tr("、", ", ")),
        _ => format!("{} {} {end}", items[0], tr("至", "to")),
    }
}

fn description(s: &Snapshot, changes: &Patch) -> String {
    let values = s.target(changes);
    let mut out = String::new();
    if let Some(d) = s.rate_difference() {
        let _ = writeln!(out, "\n{d}");
    }
    if changes.keys().any(|k| {
        matches!(k.as_str(), "ratio" | "ref" | "rate" | "gear" | "profile")
            || mem::PRIMARY.contains(&k.as_str())
    }) {
        let _ = writeln!(
            out,
            "\n{}  {}",
            tr("**草稿预览**", "**Draft preview**"),
            draft::rate_summary(&values)
        );
        let profile = labels::memory("profile", get(&values, "profile"));
        let _ = writeln!(
            out,
            "{}",
            tr(
                &format!("内存配置为{profile}。"),
                &format!("Memory profile is {profile}.")
            )
        );
        if let Some(gear) = values.get("gear").and_then(number) {
            let v = labels::memory("gear", gear);
            let _ = writeln!(
                out,
                "{}",
                tr(
                    &format!("草稿中的控制器比例为 {v}。"),
                    &format!("The draft uses {v} for the controller.")
                )
            );
        }
        let [cl, delay, active, mode] =
            ["tcl", "trcd_rp", "tras", "nmode"].map(|k| get(&values, k));
        if get(&values, "profile") == 1 && cl > 0 && delay > 0 && active > 0 {
            let timing = format!("{cl}-{delay}-{delay}-{active}");
            let command = labels::memory("nmode", mode);
            let _ = writeln!(
                out,
                "{}",
                tr(
                    &format!("主时序（tCL、tRCD、tRP、tRAS）为 `{timing}`，命令速率为 {command}。"),
                    &format!(
                        "Primary timings (tCL, tRCD, tRP, tRAS) are `{timing}`. Command rate is {command}."
                    )
                )
            );
        }
    }
    out
}

fn reference(s: &Snapshot, changes: &Patch) -> String {
    let values = s.target(changes);
    let choices = s.choices(&values);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "\n{}\n\n{}\n\n{}\n|---|---|---|---|---|---|",
        tr(
            "## BIOS 当前值与草稿选项",
            "## BIOS values and draft options"
        ),
        tr(
            "字节按地址升序排列。可选范围用十进制表示。倍率、时序和速率上限为 0 时表示自动。",
            "Bytes are in address order. Ranges are decimal. For the multiplier, timings and data rate limit, 0 means Auto."
        ),
        tr(
            "| 设置 | 起始偏移 | 字节数 | 原字节 | 当前值 | 草稿选项 |",
            "| Setting | Offset | Size (bytes) | Original bytes | Current value | Draft options |"
        )
    );
    for f in mem::FIELDS {
        let Some(v) = s.saved().get(f.key).and_then(number) else {
            continue;
        };
        let bytes = v.to_le_bytes()[..f.size]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(
            out,
            "| {} | `0x{:03X}` | {} | `{bytes}` | {} | {} |",
            labels::field(f.key),
            f.offset,
            f.size,
            labels::memory(f.key, v),
            options(f.key, choices.get(f.key))
        );
    }
    let _ = writeln!(
        out,
        "\n{}",
        tr(
            "选择自定义配置可调整倍率和时序。tRCD 和 tRP 共用 `0x016`。",
            "Select Custom to adjust the multiplier and timings. tRCD and tRP share `0x016`."
        )
    );
    for (i, point) in s.points().iter().enumerate() {
        let _ = writeln!(
            out,
            "- SA GV {} {} · {} · {}",
            tr("性能点", "performance point"),
            i + 1,
            labels::memory("rate", number(&point["rate"]).unwrap_or(0)),
            labels::memory("gear", number(&point["gear"]).unwrap_or(0))
        );
    }
    let clock = labels::memory("ref", get(&values, "ref"));
    let _ = writeln!(
        out,
        "\n{}\n\n{}\n|---|---|---|---|",
        tr(
            &format!("### 速率表 · 参考时钟 {clock}"),
            &format!("### Data rates · {clock} reference clock")
        ),
        tr(
            "| 速率上限 | 十六进制 | 0x139 低字节 | 0x13A 高字节 |",
            "| Data rate limit | Hex | 0x139 low byte | 0x13A high byte |"
        )
    );
    for &v in &choices["rate"] {
        let [low, high] = v.to_le_bytes();
        let _ = writeln!(
            out,
            "| {} | `0x{v:04X}` | `{low:02X}` | `{high:02X}` |",
            labels::memory("rate", v)
        );
    }
    out
}

pub(super) fn preview(win: &adw::ApplicationWindow, md: String, notify: Notify) {
    let dlg = adw::Dialog::builder()
        .title(tr("RU.EFI 内存设置指引", "RU.EFI Memory Guide"))
        .content_width(740)
        .content_height(640)
        .build();
    let view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text(tr("复制指引文本", "Copy guide"))
        .build();
    let tv = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(14)
        .bottom_margin(18)
        .left_margin(16)
        .right_margin(16)
        .build();
    tv.buffer().set_text(&md);
    copy.connect_clicked(move |b| {
        b.clipboard().set_text(&md);
        notify(tr("已复制 RU.EFI 操作指引。", "Copied RU.EFI guide."));
    });
    header.pack_end(&copy);
    view.add_top_bar(&header);
    view.set_content(Some(&gtk::ScrolledWindow::builder().child(&tv).build()));
    dlg.set_child(Some(&view));
    dlg.present(Some(win));
}
