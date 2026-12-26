// SPDX-License-Identifier: GPL-3.0-only
//! About CorePilot dialog and User Guide dialog.

use crate::host::{APP_ID, VERSION, data_file};
use crate::shell::present_sheet;
use corepilot_client::i18n::tr;
use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::env;
use std::fs;

const PREPARED_ABOUT: &str = "corepilot-prepared-about-dialog";

pub fn prepare_about(win: &adw::ApplicationWindow) {
    let win = win.downgrade();
    glib::idle_add_local_once(move || {
        let Some(win) = win.upgrade() else { return };
        if win.visible_dialog().is_some() {
            return;
        }
        // This key is private to this module and only stores an AboutDialog.
        unsafe {
            if win.data::<adw::AboutDialog>(PREPARED_ABOUT).is_none() {
                win.set_data(PREPARED_ABOUT, build_about(&win));
            }
        }
    });
}

pub fn show_about(win: &adw::ApplicationWindow) {
    if let Some(visible) = win.visible_dialog()
        && visible.is::<adw::AboutDialog>()
    {
        return;
    }
    // Take a fresh instance so the next opening always starts on the main page.
    let dlg = unsafe { win.steal_data::<adw::AboutDialog>(PREPARED_ABOUT) }
        .unwrap_or_else(|| build_about(win));
    let window = win.downgrade();
    dlg.connect_closed(move |_| {
        if let Some(window) = window.upgrade() {
            prepare_about(&window);
        }
    });
    dlg.present(Some(win));
}

fn build_about(win: &adw::ApplicationWindow) -> adw::AboutDialog {
    let display = gtk::prelude::WidgetExt::display(win);
    let backend = display.type_().name().to_string();
    let session = env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
    let debug_info = format!(
        "CorePilot: {VERSION} ({APP_ID})\n\
         Runtime: Rust\n\
         GTK: {}.{}.{}\n\
         Libadwaita: {}.{}.{}\n\
         Display: {backend} ({session})\n\
         Language: {}",
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version(),
        tr("简体中文 (zh)", "English (en)"),
    );

    let dlg = adw::AboutDialog::builder()
        .application_name("CorePilot")
        .application_icon(APP_ID)
        .developers(vec!["Yusen https://github.com/Little-W".to_string()])
        .version(VERSION)
        .issue_url("https://github.com/Little-W/corepilot/issues")
        .copyright("© 2026 Yusen")
        .license_type(gtk::License::Gpl30Only)
        .comments(tr(
            "CorePilot 是一款面向 Linux 桌面的系统监测、性能调校和电源管理应用。\n\n\
             您可以查看实时传感器读数和硬件信息，管理应用及系统服务，\
             调整处理器、显卡、风扇和键盘灯效，并根据设定的条件自动切换性能方案。",
            "CorePilot is a Linux desktop application for system monitoring, \
             performance tuning and power management.\n\n\
             View live sensor readings and hardware information, manage applications and \
             system services, adjust CPU and GPU settings, fans and keyboard lighting, \
             and switch performance profiles automatically based on rules.",
        ))
        .debug_info(debug_info)
        .debug_info_filename("corepilot-debug-info.txt")
        .build();

    dlg.add_link(
        tr("源代码仓库", "Source Code Repository"),
        "https://github.com/Little-W/corepilot",
    );
    dlg.add_link(
        tr("使用指南", "User Guide"),
        tr(
            "https://github.com/Little-W/corepilot/blob/main/GUIDE.md",
            "https://github.com/Little-W/corepilot/blob/main/GUIDE.en.md",
        ),
    );
    dlg.add_link(
        tr("构建与许可说明", "Build and License Notes"),
        "https://github.com/Little-W/corepilot/blob/main/BUILD.md",
    );
    dlg.add_credit_section(
        Some(tr("集成与改编的开源项目", "Open Source Components")),
        &[
            "Mission Center 1.2.0 https://gitlab.com/mission-center-devs/mission-center",
            "LACT 0.10.1 https://github.com/ilya-zlobintsev/LACT",
            "undervolt https://github.com/georgewhewell/undervolt",
            "libcpuid 0.8.2 https://github.com/anrieff/libcpuid",
            "NVTOP https://github.com/Syllo/nvtop",
            "gtk4-rs and libadwaita-rs https://gtk-rs.org",
        ],
    );
    dlg.add_acknowledgement_section(
        Some(tr("参考资料与致谢", "References and Acknowledgements")),
        &[
            "CPU-X https://github.com/TheTumultuousUnicornOfDarkness/CPU-X",
            "Linux Kernel (turbostat / Alienware WMI) https://www.kernel.org",
            "PowerMonkey https://github.com/psyq321/PowerMonkey",
            "OpenRGB https://github.com/CalcProgrammer1/OpenRGB",
            "AlienFX Tools https://github.com/T-Troll/alienfx-tools",
            "alienfx-leds https://github.com/Zeecka/alienfx-leds",
            "Dell G Series Controller https://github.com/cemkaya-mpi/Dell-G-Series-Controller",
        ],
    );
    dlg.add_legal_section(
        "Mission Center 1.2.0",
        Some("© Mission Center Developers"),
        gtk::License::Gpl30Only,
        None,
    );
    dlg.add_legal_section(
        "LACT 0.10.1",
        Some("© 2023 Ilya Zlobintsev"),
        gtk::License::MitX11,
        None,
    );
    dlg.add_legal_section(
        "undervolt",
        Some("© George Whewell"),
        gtk::License::Gpl20,
        None,
    );
    dlg.add_legal_section(
        "libcpuid 0.8.2",
        Some("© 2008 Veselin Georgiev"),
        gtk::License::Bsd,
        None,
    );
    dlg.add_legal_section(
        "NVTOP (Magpie)",
        Some("© Maxime Schmitt and contributors"),
        gtk::License::Gpl30,
        None,
    );

    dlg
}

fn guide_lines(markdown: &str) -> impl Iterator<Item = (bool, String)> + '_ {
    let links = glib::Regex::new(
        r"\[([^]]+)\]\([^)]+\)",
        glib::RegexCompileFlags::empty(),
        glib::RegexMatchFlags::empty(),
    )
    .expect("guide link pattern")
    .expect("guide link regex");
    markdown.lines().filter_map(move |raw| {
        if raw.is_empty() || raw.starts_with("# ") {
            return None;
        }
        let plain = raw.replace('`', "");
        let line = links
            .replace(plain.as_str(), 0, r"\1", glib::RegexMatchFlags::empty())
            .map(|s| s.to_string())
            .unwrap_or(plain);
        let title = line.strip_prefix("## ");
        let text = title.unwrap_or(&line);
        Some((
            title.is_some(),
            text.strip_prefix("- ").unwrap_or(text).to_owned(),
        ))
    })
}

pub fn show_guide(win: &adw::ApplicationWindow, on_error: impl Fn(&str)) {
    let fname = tr("GUIDE.md", "GUIDE.en.md");
    let Some(path) = data_file(fname) else {
        on_error(tr("未找到使用指南文件。", "User guide file not found."));
        return;
    };
    let Ok(text) = fs::read_to_string(&path) else {
        on_error(tr("无法读取使用指南文件。", "Could not read user guide."));
        return;
    };
    let dlg = adw::Dialog::builder()
        .title(tr("CorePilot 使用指南", "CorePilot user guide"))
        .content_width(740)
        .content_height(660)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    let sc = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&guide_text_view(&text))
        .build();
    view.set_content(Some(&sc));
    dlg.set_child(Some(&view));
    present_sheet(win, &dlg);
}

fn guide_text_view(text: &str) -> gtk::TextView {
    let buffer = gtk::TextBuffer::builder().enable_undo(false).build();
    // Match the Adwaita title-3 style for headings within the text buffer.
    let heading = gtk::TextTag::builder()
        .scale(1.36)
        .weight(700)
        .pixels_above_lines(12)
        .build();
    buffer.tag_table().add(&heading);
    let mut end = buffer.end_iter();
    for (index, (is_heading, line)) in guide_lines(text).enumerate() {
        if index != 0 {
            buffer.insert(&mut end, "\n");
        }
        if is_heading {
            buffer.insert_with_tags(&mut end, &line, &[&heading]);
        } else {
            buffer.insert(&mut end, &line);
        }
    }
    let view = gtk::TextView::builder()
        .buffer(&buffer)
        .editable(false)
        .cursor_visible(false)
        .wrap_mode(gtk::WrapMode::Word)
        .css_classes(["inline"])
        .left_margin(24)
        .right_margin(24)
        .top_margin(12)
        .bottom_margin(13)
        .pixels_below_lines(11)
        .build();
    let start = buffer.start_iter();
    let mut first_end = start;
    if view.settings().is_gtk_label_select_on_focus() {
        first_end.forward_to_line_end();
    }
    buffer.select_range(&first_end, &start);
    view
}

#[cfg(test)]
mod tests {
    use super::guide_lines;

    #[test]
    fn guide_displays_link_labels_and_preserves_indentation() {
        let text = "# CorePilot\n\n## [概览](docs/dashboard.png)\r\n- `F1` · [English](GUIDE.en.md)\n  [CPU](cpu.png) / [GPU](gpu.png)\n";
        let lines: Vec<_> = guide_lines(text).collect();
        assert_eq!(
            lines,
            [
                (true, "概览".into()),
                (false, "F1 · English".into()),
                (false, "  CPU / GPU".into()),
            ]
        );
    }
}
