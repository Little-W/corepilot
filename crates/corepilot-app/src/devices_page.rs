// SPDX-License-Identifier: GPL-3.0-only
//! Device Information page: System, Processor, Memory (with IMC runtime timing & BIOS IFR),
//! Motherboard/BIOS (with jump to BIOS Registers), Graphics, and Power/Fans.

use crate::style::{add_kv_row, fmt_opt, hbox, scrolled_page, vbox};
use corepilot_client::i18n::tr;
use gtk4::prelude::*;
use gtk4::{self as gtk};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct DevicesPage {
    pub root: gtk::ScrolledWindow,
    #[allow(dead_code)]
    stack: gtk::Stack,
    system_box: gtk::Box,
    cpu_box: gtk::Box,
    memory_box: gtk::Box,
    board_box: gtk::Box,
    graphics_box: gtk::Box,
    #[allow(dead_code)]
    tabs: Vec<(String, gtk::ToggleButton)>,
    last_report: Rc<RefCell<Map<String, Value>>>,
    on_open_bios_regs: Rc<dyn Fn()>,
}

impl DevicesPage {
    pub fn new(
        on_refresh: impl Fn() + 'static,
        on_open_bios_regs: impl Fn() + 'static,
    ) -> Self {
        let (root, body) = scrolled_page();

        let top = hbox(8);
        let segs = hbox(2);
        segs.add_css_class("segments");
        let defs = [
            ("system", tr("系统", "System")),
            ("cpu", tr("处理器", "Processor")),
            ("memory", tr("内存", "Memory")),
            ("board", tr("主板与 BIOS", "Board & BIOS")),
            ("graphics", tr("显卡", "Graphics")),
        ];
        let mut tabs = Vec::new();
        let mut first_btn: Option<gtk::ToggleButton> = None;
        for (key, label) in defs {
            let btn = gtk::ToggleButton::with_label(label);
            if let Some(ref f) = first_btn {
                btn.set_group(Some(f));
            } else {
                btn.set_active(true);
                first_btn = Some(btn.clone());
            }
            segs.append(&btn);
            tabs.push((key.to_string(), btn));
        }
        let sp = hbox(0);
        sp.set_hexpand(true);
        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(tr("重新读取硬件信息", "Refresh hardware information"))
            .build();
        refresh_btn.add_css_class("flat");
        top.append(&segs);
        top.append(&sp);
        top.append(&refresh_btn);
        body.append(&top);

        let stack = gtk::Stack::new();
        let system_box = vbox(16);
        let cpu_box = vbox(16);
        let memory_box = vbox(16);
        let board_box = vbox(16);
        let graphics_box = vbox(16);
        stack.add_named(&system_box, Some("system"));
        stack.add_named(&cpu_box, Some("cpu"));
        stack.add_named(&memory_box, Some("memory"));
        stack.add_named(&board_box, Some("board"));
        stack.add_named(&graphics_box, Some("graphics"));
        body.append(&stack);

        for (key, btn) in &tabs {
            let st = stack.clone();
            let k = key.clone();
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    st.set_visible_child_name(&k);
                }
            });
        }
        refresh_btn.connect_clicked(move |_| on_refresh());

        Self {
            root,
            stack,
            system_box,
            cpu_box,
            memory_box,
            board_box,
            graphics_box,
            tabs,
            last_report: Rc::new(RefCell::new(Map::new())),
            on_open_bios_regs: Rc::new(on_open_bios_regs),
        }
    }

    #[allow(dead_code)]
    pub fn select(&self, section: &str) {
        for (k, btn) in &self.tabs {
            if k == section {
                btn.set_active(true);
                self.stack.set_visible_child_name(section);
                break;
            }
        }
    }

    pub fn feed(&self, report: &Map<String, Value>) {
        *self.last_report.borrow_mut() = report.clone();
        self.render_system(report);
        self.render_cpu(report);
        self.render_memory(report);
        self.render_board(report);
        self.render_graphics(report);
    }

    fn render_system(&self, r: &Map<String, Value>) {
        clear_box(&self.system_box);
        let grp = adw::PreferencesGroup::builder()
            .title(tr("操作系统与运行环境", "Operating System & Runtime"))
            .build();
        if let Some(sys) = r.get("system").and_then(Value::as_object) {
            for (k, label) in [
                ("name", tr("系统版本", "OS")),
                ("kernel", tr("内核版本", "Kernel")),
                ("machine", tr("架构", "Architecture")),
                ("desktop", tr("桌面环境", "Desktop")),
                ("desktop_version", tr("桌面版本", "Desktop version")),
                ("session", tr("会话类型", "Session")),
                ("boot", tr("启动方式", "Boot mode")),
                ("package_manager_version", tr("包管理器", "Package manager")),
            ] {
                if let Some(v) = sys.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    add_kv_row(&grp, label, v);
                }
            }
        }
        if let Some(u) = r.get("usage").and_then(Value::as_object) {
            if let (Some(used), Some(tot)) = (u.get("used").and_then(Value::as_u64), u.get("total").and_then(Value::as_u64)) {
                add_kv_row(
                    &grp,
                    tr("内存已用 / 总计", "Memory used / total"),
                    &format!("{:.2} GiB / {:.2} GiB", used as f64 / 1073741824.0, tot as f64 / 1073741824.0),
                );
            }
            if let Some(up) = u.get("uptime").and_then(Value::as_u64) {
                let hrs = up / 3600;
                let mins = (up % 3600) / 60;
                add_kv_row(&grp, tr("运行时长", "Uptime"), &format!("{hrs}h {mins}m"));
            }
            if let Some(la) = u.get("loadavg").and_then(Value::as_array) {
                let s: Vec<String> = la.iter().filter_map(Value::as_f64).map(|x| format!("{x:.2}")).collect();
                if !s.is_empty() {
                    add_kv_row(&grp, tr("系统负载", "Load average"), &s.join(" · "));
                }
            }
        }
        self.system_box.append(&grp);
    }

    fn render_cpu(&self, r: &Map<String, Value>) {
        clear_box(&self.cpu_box);
        let Some(cpu) = r.get("cpu").and_then(Value::as_object) else { return };
        let grp = adw::PreferencesGroup::builder()
            .title(tr("处理器规格", "Processor Specifications"))
            .build();
        if let Some(g) = cpu.get("groups").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_object) {
            for (k, lbl) in [
                ("model", tr("型号", "Model")),
                ("vendor", tr("厂商", "Vendor")),
                ("codename", tr("架构代号", "Codename")),
                ("process", tr("制程工艺", "Process")),
                ("package_type", tr("封装类型", "Package")),
                ("microcode", tr("微码版本", "Microcode")),
                ("driver", tr("调频驱动", "Frequency driver")),
                ("address_sizes", tr("地址宽度", "Address sizes")),
            ] {
                if let Some(v) = g.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    add_kv_row(&grp, lbl, v);
                }
            }
            let cores = g.get("cores").and_then(Value::as_u64).unwrap_or(0);
            let threads = g.get("threads").and_then(Value::as_u64).unwrap_or(0);
            add_kv_row(&grp, tr("核心 / 线程", "Cores / Threads"), &format!("{cores} / {threads}"));
            let min_f = g.get("min_mhz").and_then(Value::as_f64);
            let max_f = g.get("max_mhz").and_then(Value::as_f64);
            add_kv_row(&grp, tr("频率范围", "Frequency range"), &format!("{} – {} MHz", fmt_opt(min_f, 0), fmt_opt(max_f, 0)));
        }
        self.cpu_box.append(&grp);

        if let Some(caches) = cpu.get("caches").and_then(Value::as_array) {
            let cgrp = adw::PreferencesGroup::builder()
                .title(tr("缓存拓扑", "Cache Hierarchy"))
                .build();
            for c in caches {
                let lvl = c.get("level").and_then(Value::as_u64).unwrap_or(0);
                let typ = c.get("type").and_then(Value::as_str).unwrap_or("");
                let inst = c.get("instances").and_then(Value::as_u64).unwrap_or(0);
                let sz = c.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
                let tot = c.get("total_bytes").and_then(Value::as_u64).unwrap_or(0);
                let ways = c.get("ways").and_then(Value::as_u64).unwrap_or(0);
                add_kv_row(
                    &cgrp,
                    &format!("L{lvl} {typ}"),
                    &format!("{inst} × {} ({} · {ways}-way)", fmt_bytes(sz), fmt_bytes(tot)),
                );
            }
            self.cpu_box.append(&cgrp);
        }
    }

    fn render_memory(&self, r: &Map<String, Value>) {
        clear_box(&self.memory_box);
        let board = r.get("board").and_then(Value::as_object);

        // Runtime IMC memory timings!
        if let Some(channels) = board
            .and_then(|b| b.get("memory_timing"))
            .and_then(|t| t.get("channels"))
            .and_then(Value::as_array)
            && !channels.is_empty()
        {
            let tgrp = adw::PreferencesGroup::builder()
                .title(tr("运行时内存时序 (Intel 内存控制器实测)", "Runtime Memory Timings (Intel IMC)"))
                .build();
            for ch in channels {
                let ctrl = ch.get("controller").and_then(Value::as_u64).unwrap_or(0);
                let chn = ch.get("channel").and_then(Value::as_u64).unwrap_or(0);
                let cap = ch.get("capacity_mib").and_then(Value::as_u64).unwrap_or(0);
                let tcl = ch.get("tcl").and_then(Value::as_u64).unwrap_or(0);
                let trcd = ch.get("trcd").and_then(Value::as_u64).unwrap_or(0);
                let trp = ch.get("trp").and_then(Value::as_u64).unwrap_or(0);
                let tras = ch.get("tras").and_then(Value::as_u64).unwrap_or(0);
                let tcwl = ch.get("tcwl").and_then(Value::as_u64).unwrap_or(0);
                add_kv_row(
                    &tgrp,
                    &format!("{} {ctrl} · {} {chn}", tr("控制器", "MC"), tr("通道", "CH")),
                    &format!("{cap} MiB  ·  {tcl}-{trcd}-{trp}-{tras}  ·  tCWL {tcwl}"),
                );
            }
            self.memory_box.append(&tgrp);
        }

        // BIOS saved IFR memory settings
        if let Some(ifr) = r.get("firmware_memory").and_then(Value::as_object)
            && let Some(vals) = ifr.get("values").and_then(Value::as_object)
        {
            let fgrp = adw::PreferencesGroup::builder()
                .title(tr("BIOS 保存的内存设置 (SaSetup IFR)", "BIOS Saved Memory Settings (SaSetup)"))
                .build();
            for (k, lbl) in [
                ("profile", tr("配置方案", "Profile")),
                ("rate", tr("速率上限", "Rate limit")),
                ("gear", tr("控制器 Gear", "Gear mode")),
                ("tcl", "tCL"),
                ("trcd_trp", "tRCD / tRP"),
                ("tras", "tRAS"),
                ("tcwl", "tCWL"),
                ("nmode", tr("命令速率", "Command rate")),
            ] {
                if let Some(v) = vals.get(k) {
                    add_kv_row(&fgrp, lbl, &v.to_string());
                }
            }
            self.memory_box.append(&fgrp);
        }

        // DMI Memory Modules
        if let Some(mods) = board.and_then(|b| b.get("memory_modules")).and_then(Value::as_array) {
            let mgrp = adw::PreferencesGroup::builder()
                .title(tr("内存插槽与模组 (SMBIOS)", "Memory Modules (SMBIOS)"))
                .build();
            for (idx, m) in mods.iter().enumerate() {
                let loc = m.get("locator").and_then(Value::as_str).unwrap_or("");
                let mib = m.get("size_mib").and_then(Value::as_u64).unwrap_or(0);
                let typ = m.get("type").and_then(Value::as_str).unwrap_or("");
                let mt = m.get("configured_mts").or_else(|| m.get("speed_mts")).and_then(Value::as_u64).unwrap_or(0);
                let mfr = m.get("manufacturer").and_then(Value::as_str).unwrap_or("");
                let part = m.get("part_number").and_then(Value::as_str).unwrap_or("");
                let summary = if mib == 0 {
                    tr("空插槽", "Empty slot").to_string()
                } else {
                    format!("{mib} MiB {typ} · {mt} MT/s · {mfr} {part}")
                };
                let slot_lbl = if loc.is_empty() {
                    format!("Slot {}", idx + 1)
                } else {
                    loc.to_string()
                };
                add_kv_row(&mgrp, &slot_lbl, &summary);
            }
            self.memory_box.append(&mgrp);
        }
    }

    fn render_board(&self, r: &Map<String, Value>) {
        clear_box(&self.board_box);
        let Some(board) = r.get("board").and_then(Value::as_object) else { return };
        let grp = adw::PreferencesGroup::builder()
            .title(tr("主板与系统 BIOS", "Motherboard & System BIOS"))
            .build();
        if let Some(sys) = board.get("system").and_then(Value::as_object) {
            for (k, lbl) in [("vendor", tr("整机厂商", "Vendor")), ("product", tr("机型名称", "Model")), ("sku", "SKU")] {
                if let Some(v) = sys.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    add_kv_row(&grp, lbl, v);
                }
            }
        }
        if let Some(mb) = board.get("board").and_then(Value::as_object) {
            for (k, lbl) in [("vendor", tr("主板厂商", "Board vendor")), ("name", tr("主板型号", "Board model")), ("version", tr("主板版本", "Board revision"))] {
                if let Some(v) = mb.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    add_kv_row(&grp, lbl, v);
                }
            }
        }
        if let Some(bios) = board.get("bios").and_then(Value::as_object) {
            for (k, lbl) in [("vendor", tr("BIOS 厂商", "BIOS vendor")), ("version", tr("BIOS 版本", "BIOS version")), ("date", tr("发布日期", "BIOS date"))] {
                if let Some(v) = bios.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    add_kv_row(&grp, lbl, v);
                }
            }
        }
        let jump_row = adw::ActionRow::builder()
            .title(tr("查看 BIOS 寄存器解析", "Inspect BIOS Registers"))
            .subtitle(tr(
                "只读查看 CFG Lock / OC Lock / RAPL / PCI / MCHBAR / SPI 写保护与 UEFI Setup 变量",
                "Read-only view of CFG Lock, OC Lock, RAPL, PCI, MCHBAR, SPI BIOS_CNTL & UEFI Setup variables",
            ))
            .activatable(true)
            .build();
        jump_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let cb = self.on_open_bios_regs.clone();
        jump_row.connect_activated(move |_| cb());
        grp.add(&jump_row);
        self.board_box.append(&grp);
    }

    fn render_graphics(&self, r: &Map<String, Value>) {
        clear_box(&self.graphics_box);
        let Some(cards) = r.get("graphics").and_then(Value::as_object) else { return };
        for (pci, card_val) in cards {
            let Some(c) = card_val.as_object() else { continue };
            let title = c.get("name").and_then(Value::as_str).unwrap_or(pci);
            let grp = adw::PreferencesGroup::builder()
                .title(title)
                .description(&format!("PCI {pci}"))
                .build();
            for (k, lbl) in [
                ("vendor", tr("厂商", "Vendor")),
                ("driver", tr("内核驱动", "Driver")),
                ("driver_version", tr("驱动版本", "Driver version")),
                ("pci_id", "PCI ID"),
                ("subsystem_id", "Subsystem ID"),
                ("state", tr("电源状态", "Power state")),
                ("pcie_current", tr("当前 PCIe 链路", "Current PCIe link")),
                ("pcie_max", tr("最大 PCIe 链路", "Max PCIe link")),
                ("vbios", "VBIOS"),
            ] {
                if let Some(v) = c.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    add_kv_row(&grp, lbl, v);
                }
            }
            if let Some(vram) = c.get("vram_mib").and_then(Value::as_f64) {
                add_kv_row(&grp, tr("显存容量", "VRAM"), &format!("{vram:.0} MiB"));
            }
            if let Some(t) = c.get("temp").and_then(Value::as_f64) {
                add_kv_row(&grp, tr("当前温度", "Temperature"), &format!("{t:.0} °C"));
            }
            self.graphics_box.append(&grp);
        }
    }
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1024 * 1024 {
        format!("{} MiB", b / (1024 * 1024))
    } else if b >= 1024 {
        format!("{} KiB", b / 1024)
    } else {
        format!("{b} B")
    }
}

fn clear_box(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}
