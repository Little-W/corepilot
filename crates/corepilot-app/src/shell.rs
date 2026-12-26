// SPDX-License-Identifier: GPL-3.0-only
//! CorePilot main window shell wrapping Mission Center's AdwApplicationWindow & AdwViewStack.

mod icons;

use crate::host::{collect_widgets, data_file, find_view_stack};
use crate::style::{BASE_CSS, hbox, make_label, menu_item, plan_icon, vbox};
use corepilot_client::i18n::{is_english, profile_name, tr};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, pango};
use icons::Icon;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const RESOURCES: &str = "performance-page";
pub const APPS: &str = "apps-page";
pub const SERVICES: &str = "services-page";

fn sections() -> Vec<(&'static str, Vec<(&'static str, &'static str, Icon)>)> {
    vec![
        (
            tr("系统", "System"),
            vec![
                ("dashboard", tr("概览", "Overview"), Icon::OVERVIEW),
                (APPS, tr("应用与进程", "Processes"), Icon::PROCESSES),
                (SERVICES, tr("系统服务", "Services"), Icon::SERVICES),
                (
                    "devices",
                    tr("设备信息", "Device information"),
                    Icon::DEVICES,
                ),
                (RESOURCES, tr("资源监测", "Resources"), Icon::RESOURCES),
            ],
        ),
        (
            tr("性能调校", "Performance"),
            vec![
                ("profiles", tr("性能方案", "Profiles"), Icon::PROFILES),
                ("rules", tr("自动切换", "Automatic switching"), Icon::RULES),
                (
                    "frequency",
                    tr("处理器频率", "Processor speed"),
                    Icon::FREQUENCY,
                ),
                ("power", tr("功耗与温度", "Power and heat"), Icon::POWER),
                ("voltage", tr("电压调节", "Voltage"), Icon::VOLTAGE),
                ("gpu", tr("显卡调校", "Graphics"), Icon::GPU),
                ("cooling", tr("风扇与散热", "Cooling"), Icon::COOLING),
                ("dell", tr("键盘灯效", "Keyboard lighting"), Icon::KEYBOARD),
                ("firmware", tr("固件设置", "Firmware"), Icon::FIRMWARE),
            ],
        ),
        (
            tr("诊断", "Diagnostics"),
            vec![
                (
                    "inspector",
                    tr("线程与限制", "Threads and limits"),
                    Icon::THREADS,
                ),
                (
                    "bios_regs",
                    tr("BIOS 寄存器", "BIOS registers"),
                    Icon::REGISTERS,
                ),
                ("bench", tr("压力测试", "Stress test"), Icon::BENCH),
                (
                    "preferences",
                    tr("偏好设置", "Preferences"),
                    Icon::PREFERENCES,
                ),
            ],
        ),
    ]
}

pub fn page_title(key: &str) -> &'static str {
    for (_, items) in sections() {
        for (k, title, _) in items {
            if k == key {
                return title;
            }
        }
    }
    "CorePilot"
}

fn translate_english_menu(menu: &gio::Menu) {
    for i in 0..menu.n_items() {
        if let Some(sub) = menu
            .item_link(i, gio::MENU_LINK_SECTION)
            .and_then(|m| m.downcast::<gio::Menu>().ok())
        {
            translate_english_menu(&sub);
        }
        if let Some(act) = menu
            .item_attribute_value(i, gio::MENU_ATTRIBUTE_ACTION, None)
            .and_then(|v| v.get::<String>())
        {
            let label = match act.as_str() {
                "app.tuning-preferences" => Some("Preferences"),
                "app.guide" => Some("CorePilot user guide"),
                "app.preferences" => Some("Monitor settings"),
                "app.open-wiki" => Some("Monitor help"),
                "app.first-run-dialog" => Some("Monitoring permissions"),
                "app.about-corepilot" => Some("About CorePilot"),
                "app.quit" => Some("Quit"),
                _ => None,
            };
            if let Some(lbl) = label {
                let item = gio::MenuItem::from_model(menu, i);
                item.set_label(Some(lbl));
                menu.remove(i);
                menu.insert_item(i, &item);
            }
        }
    }
}

fn style_monitor_tables(widget: &gtk::Widget) {
    if widget.is::<gtk::ColumnView>() {
        widget.add_css_class("corepilot-table");
        let mut parent = widget.parent();
        while let Some(p) = parent {
            if let Ok(sc) = p.clone().downcast::<gtk::ScrolledWindow>() {
                sc.set_overlay_scrolling(false);
                break;
            }
            parent = p.parent();
        }
        return;
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        style_monitor_tables(&c);
        child = c.next_sibling();
    }
}

#[derive(Clone)]
pub struct Shell {
    pub win: adw::ApplicationWindow,
    pub stack: adw::ViewStack,
    pub split: adw::OverlaySplitView,
    pub overlay: adw::ToastOverlay,
    pub page_title_w: adw::WindowTitle,
    pub pin: gtk::ToggleButton,
    pub buttons: Rc<HashMap<String, gtk::Button>>,
    pub details: gtk::Revealer,
    pub arrow: gtk::Image,
    pub editor: gtk::ToggleButton,
    pub owner_lbl: gtk::Label,
    pub mode_lbl: gtk::Label,
    pub power_icon: gtk::Image,
    pub retry_btn: gtk::Button,
    pub rec_btn: gtk::Button,
    pub bar: gtk::Revealer,
    pub status_lbl: gtk::Label,
    pub reload_btn: gtk::Button,
    pub undo_btn: gtk::Button,
    pub store_btn: gtk::Button,
    pub apply_btn: gtk::Button,
    pub revert_btn: gtk::Button,
    pub keep_btn: gtk::Button,
    profile_list_box: gtk::Box,
    header_profile_box: gtk::Box,
    pub mode_btn: gtk::MenuButton,
    about_btn: Option<gtk::Widget>,
    callbacks: Rc<ShellCallbacks>,
    profile_state: Rc<RefCell<Option<(Map<String, Value>, String, String, bool, bool, bool)>>>,
    mode_popover: gtk::Popover,
    header_popover: gtk::Popover,
    on_page_changed: Rc<RefCell<Option<Rc<dyn Fn(&str)>>>>,
}

pub struct ShellCallbacks {
    pub on_reconnect: Rc<dyn Fn()>,
    pub on_record: Rc<dyn Fn()>,
    pub on_reload: Rc<dyn Fn()>,
    pub on_undo: Rc<dyn Fn()>,
    pub on_save_draft: Rc<dyn Fn()>,
    pub on_apply: Rc<dyn Fn()>,
    pub on_keep: Rc<dyn Fn()>,
    pub on_revert: Rc<dyn Fn()>,
    pub on_select_profile: Rc<dyn Fn(&str)>,
    pub on_capture_profile: Rc<dyn Fn()>,
    pub on_restore_startup: Rc<dyn Fn()>,
}

impl Shell {
    pub fn new(
        win: adw::ApplicationWindow,
        pages: Vec<(&str, gtk::Widget)>,
        cb: ShellCallbacks,
    ) -> Result<Self, String> {
        let root_w: gtk::Widget = win.clone().upcast();
        let stack = find_view_stack(&root_w).ok_or_else(|| {
            tr(
                "系统监测组件与当前客户端版本不匹配",
                "The system monitor and client versions do not match",
            )
            .to_string()
        })?;
        let parts = collect_widgets(&root_w);

        if is_english()
            && let Some(mb) = parts
                .get("menu_button")
                .and_then(|w| w.downcast_ref::<gtk::MenuButton>())
            && let Some(menu) = mb.menu_model().and_then(|m| m.downcast::<gio::Menu>().ok())
        {
            translate_english_menu(&menu);
        }

        let split = parts
            .get("split_view")
            .and_then(|w| w.downcast_ref::<adw::OverlaySplitView>())
            .cloned()
            .ok_or_else(|| "Missing split_view".to_string())?;
        split.set_min_sidebar_width(260.0);
        split.set_max_sidebar_width(260.0);
        split.set_sidebar_width_fraction(0.184);
        split.set_sidebar_width_unit(adw::LengthUnit::Sp);

        if let Some(about_btn) = parts
            .get("system_about")
            .and_then(|w| w.downcast_ref::<gtk::Button>())
        {
            about_btn.set_action_name(Some("app.about-corepilot"));
            about_btn.set_tooltip_text(Some(tr("关于 CorePilot", "About CorePilot")));
            about_btn.set_sensitive(true);
        }

        win.add_css_class("corepilot");
        win.set_icon_name(Some("corepilot"));

        let provider = gtk::CssProvider::new();
        provider.load_from_string(&format!("{BASE_CSS}\n{DIALOG_CSS}"));
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let details = parts
            .get("resource_panel")
            .and_then(|w| w.downcast_ref::<gtk::Revealer>())
            .cloned()
            .ok_or_else(|| "Missing resource_panel".to_string())?;
        let d_vis = |p: &gtk::Revealer| {
            p.set_visible(p.reveals_child() || p.is_child_revealed());
        };
        d_vis(&details);
        details.connect_reveal_child_notify(d_vis);
        details.connect_child_revealed_notify(d_vis);

        let arrow = Icon::NEXT.image();
        arrow.add_css_class("group-arrow");

        let editor = parts
            .get("toggle_sidebar_edit_mode_button")
            .and_then(|w| w.downcast_ref::<gtk::ToggleButton>())
            .cloned()
            .ok_or_else(|| "Missing toggle_sidebar_edit_mode_button".to_string())?;
        editor.set_visible(false);

        let brand = hbox(7);
        let logo = if let Some(svg) = data_file("corepilot.svg") {
            gtk::Image::from_file(svg)
        } else {
            gtk::Image::from_icon_name("io.corepilot.CorePilot")
        };
        logo.set_pixel_size(23);
        brand.append(&logo);
        brand.append(&make_label("CorePilot", &["title-4"]));

        let pin = gtk::ToggleButton::builder()
            .child(&Icon::PIN.image())
            .tooltip_text(tr("固定显示侧边栏", "Pin the sidebar"))
            .build();
        pin.set_css_classes(&["flat"]);
        if let Some(hdr) = editor
            .ancestor(adw::HeaderBar::static_type())
            .and_then(|w| w.downcast::<adw::HeaderBar>().ok())
        {
            hdr.set_title_widget(Some(&brand));
            hdr.pack_start(&pin);
        }

        let overlay = parts
            .get("notifications")
            .and_then(|w| w.downcast_ref::<adw::ToastOverlay>())
            .cloned()
            .ok_or_else(|| "Missing notifications".to_string())?;
        let page_title_w = parts
            .get("page_title")
            .and_then(|w| w.downcast_ref::<adw::WindowTitle>())
            .cloned()
            .ok_or_else(|| "Missing page_title".to_string())?;

        // Mount custom pages into stack
        let page_map: HashMap<&str, gtk::Widget> = pages.into_iter().collect();
        let nav_top = parts
            .get("nav_top")
            .and_then(|w| w.downcast_ref::<gtk::Box>())
            .cloned();
        let nav_bottom = parts
            .get("nav_bottom")
            .and_then(|w| w.downcast_ref::<gtk::Box>())
            .cloned();
        let mut buttons = HashMap::new();

        for (sec_idx, (sec_title, items)) in sections().into_iter().enumerate() {
            let nav = vbox(2);
            nav.set_margin_start(10);
            nav.set_margin_end(10);
            nav.add_css_class("nav");
            let st_lbl = make_label(sec_title, &["section"]);
            st_lbl.set_xalign(0.0);
            nav.append(&st_lbl);

            for (key, title, icon) in items {
                if let Some(widget) = page_map.get(key) {
                    stack.add_titled(widget, Some(key), title);
                }
                let btn = gtk::Button::new();
                btn.add_css_class("flat");
                let row = hbox(12);
                let img = icon.image();
                let lbl = make_label(title, &[]);
                lbl.set_xalign(0.0);
                lbl.set_hexpand(true);
                row.append(&img);
                row.append(&lbl);
                if key == RESOURCES {
                    row.append(&arrow);
                }
                btn.set_child(Some(&row));
                nav.append(&btn);
                buttons.insert(key.to_string(), btn);
            }
            if sec_idx == 0 {
                if let Some(ref nt) = nav_top {
                    nt.append(&nav);
                }
            } else if let Some(ref nb) = nav_bottom {
                nb.append(&nav);
            }
        }

        if let Some(services) = stack.child_by_name(SERVICES) {
            let btn = buttons[SERVICES].clone();
            btn.set_tooltip_text(Some(tr(
                "查看系统服务和用户服务",
                "View system and user services",
            )));
            let page = stack.page(&services);
            page.connect_visible_notify(move |p| btn.set_sensitive(p.is_visible()));
        }
        if let Some(sidebar) = parts
            .get("sidebar")
            .and_then(|w| w.downcast_ref::<gtk::ListBox>())
        {
            let split = split.clone();
            sidebar.connect_row_activated(move |_, _| {
                if split.is_collapsed() {
                    split.set_show_sidebar(false)
                }
            });
            let fit = |rows: &gtk::gio::ListModel, start: u32, n: u32| {
                for i in start..start + n {
                    let Some(summary) = rows
                        .item(i)
                        .and_downcast::<gtk::ListBoxRow>()
                        .and_then(|r| r.child())
                    else {
                        continue;
                    };
                    let parts = collect_widgets(&summary);
                    if let Some(g) = parts.get("graph_widget") {
                        g.set_width_request(52);
                    }
                    if let Some(col) = parts.get("label_heading").and_then(|l| l.parent()) {
                        col.set_width_request(-1);
                        col.set_hexpand(true);
                    }
                }
            };
            let rows = sidebar.observe_children();
            fit(&rows, 0, rows.n_items());
            rows.connect_items_changed(move |r, start, _, n| fit(r, start, n));
            sidebar.connect_map(move |_| fit(&rows, 0, rows.n_items()));
        }
        for k in [APPS, SERVICES] {
            if let Some(child) = stack.child_by_name(k) {
                style_monitor_tables(&child);
            }
        }

        // Bottom sidebar power status & profile switcher
        let status_row = hbox(2);
        status_row.add_css_class("owner");
        let mode_popover = gtk::Popover::builder()
            .has_arrow(false)
            .position(gtk::PositionType::Top)
            .build();
        mode_popover.add_css_class("choice-menu");
        let profile_list_box = vbox(2);
        profile_list_box.set_width_request(216);
        profile_list_box.add_css_class("profile-list");
        mode_popover.set_child(Some(
            &gtk::ScrolledWindow::builder()
                .child(&profile_list_box)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_width(true)
                .propagate_natural_height(true)
                .max_content_height(390)
                .build(),
        ));

        let mode_btn = gtk::MenuButton::builder()
            .direction(gtk::ArrowType::Up)
            .hexpand(true)
            .popover(&mode_popover)
            .tooltip_text(tr("切换性能方案", "Switch profiles"))
            .build();
        mode_btn.add_css_class("flat");

        let power_icon = Icon::BALANCED.image();
        let mode_lbl = make_label("", &["profile-label"]);
        mode_lbl.set_xalign(0.0);
        mode_lbl.set_ellipsize(pango::EllipsizeMode::End);
        let owner_lbl = make_label(tr("正在连接服务", "Connecting…"), &["caption", "dim-label"]);
        owner_lbl.set_xalign(0.0);
        owner_lbl.set_hexpand(true);
        owner_lbl.set_ellipsize(pango::EllipsizeMode::End);
        let col = vbox(2);
        col.set_hexpand(true);
        col.append(&mode_lbl);
        col.append(&owner_lbl);
        let m_inner = hbox(12);
        m_inner.append(&power_icon);
        m_inner.append(&col);
        let up = Icon::UP.image();
        up.add_css_class("dim-label");
        m_inner.append(&up);
        mode_btn.set_child(Some(&m_inner));

        let retry_btn = gtk::Button::builder()
            .child(&Icon::RETRY.image())
            .tooltip_text(tr("重新接管系统电源管理", "Take over power management"))
            .valign(gtk::Align::Center)
            .build();
        retry_btn.set_css_classes(&["flat"]);
        let cb_rec = cb.on_reconnect.clone();
        retry_btn.connect_clicked(move |_| cb_rec());

        status_row.append(&mode_btn);
        status_row.append(&retry_btn);
        if let Some(ps) = parts
            .get("power_state")
            .and_then(|w| w.downcast_ref::<gtk::Box>())
        {
            ps.append(&status_row);
        }

        // Top-right header bar actions (profile switcher + CSV record)
        let header_popover = gtk::Popover::builder().has_arrow(false).build();
        header_popover.add_css_class("choice-menu");
        let header_profile_box = vbox(2);
        header_profile_box.set_width_request(216);
        header_profile_box.add_css_class("profile-list");
        header_popover.set_child(Some(
            &gtk::ScrolledWindow::builder()
                .child(&header_profile_box)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_width(true)
                .propagate_natural_height(true)
                .max_content_height(390)
                .build(),
        ));
        let hdr_menu = gtk::MenuButton::builder()
            .icon_name("power-profile-performance-symbolic")
            .tooltip_text(tr("切换性能方案", "Switch profiles"))
            .popover(&header_popover)
            .build();
        hdr_menu.set_css_classes(&["flat"]);
        let rec_btn = gtk::Button::builder()
            .icon_name("media-record-symbolic")
            .tooltip_text(tr("开始记录 CSV", "Record sensor readings"))
            .valign(gtk::Align::Center)
            .build();
        rec_btn.set_css_classes(&["flat"]);
        let cb_log = cb.on_record.clone();
        rec_btn.connect_clicked(move |_| cb_log());

        if let Some(ma) = parts
            .get("main_actions")
            .and_then(|w| w.downcast_ref::<gtk::Box>())
        {
            ma.append(&hdr_menu);
            ma.append(&rec_btn);
        }

        // Bottom transaction bar
        let bar = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .transition_duration(180)
            .build();
        let foot = hbox(7);
        foot.add_css_class("transaction");
        let status_lbl = make_label("", &["caption"]);
        status_lbl.set_hexpand(true);
        status_lbl.set_xalign(0.0);
        status_lbl.set_ellipsize(pango::EllipsizeMode::End);

        let reload_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(tr("重新读取硬件设置", "Reload hardware settings"))
            .build();
        reload_btn.set_css_classes(&["flat"]);
        let undo_btn = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(tr("撤销上一次调整", "Undo last change"))
            .build();
        undo_btn.set_css_classes(&["flat"]);
        let store_btn = gtk::Button::builder()
            .icon_name("document-save-as-symbolic")
            .tooltip_text(tr("将编辑后的参数保存为方案", "Save edits to a profile"))
            .build();
        store_btn.set_css_classes(&["flat"]);
        let apply_btn = gtk::Button::with_label(tr("应用修改", "Apply"));
        apply_btn.add_css_class("suggested-action");
        apply_btn.add_css_class("pill");
        let revert_btn = gtk::Button::with_label(tr("恢复原值", "Restore"));
        let keep_btn = gtk::Button::with_label(tr("保留设置", "Keep"));
        keep_btn.add_css_class("suggested-action");
        keep_btn.add_css_class("pill");

        {
            let f = cb.on_reload.clone();
            reload_btn.connect_clicked(move |_| f());
        }
        {
            let f = cb.on_undo.clone();
            undo_btn.connect_clicked(move |_| f());
        }
        {
            let f = cb.on_save_draft.clone();
            store_btn.connect_clicked(move |_| f());
        }
        {
            let f = cb.on_apply.clone();
            apply_btn.connect_clicked(move |_| f());
        }
        {
            let f = cb.on_revert.clone();
            revert_btn.connect_clicked(move |_| f());
        }
        {
            let f = cb.on_keep.clone();
            keep_btn.connect_clicked(move |_| f());
        }

        for w in [
            status_lbl.clone().upcast::<gtk::Widget>(),
            reload_btn.clone().upcast(),
            undo_btn.clone().upcast(),
            store_btn.clone().upcast(),
            apply_btn.clone().upcast(),
            revert_btn.clone().upcast(),
            keep_btn.clone().upcast(),
        ] {
            foot.append(&w);
        }
        bar.set_child(Some(&foot));
        if let Some(footer) = parts
            .get("footer")
            .and_then(|w| w.downcast_ref::<gtk::Box>())
        {
            footer.append(&bar);
        }

        let shell = Self {
            win: win.clone(),
            stack: stack.clone(),
            split: split.clone(),
            overlay,
            page_title_w,
            pin: pin.clone(),
            buttons: Rc::new(buttons),
            details,
            arrow,
            editor,
            owner_lbl,
            mode_lbl,
            power_icon,
            retry_btn,
            rec_btn,
            bar,
            status_lbl,
            reload_btn,
            undo_btn,
            store_btn,
            apply_btn,
            revert_btn,
            keep_btn,
            profile_list_box,
            header_profile_box,
            callbacks: Rc::new(cb),
            profile_state: Rc::default(),
            mode_btn,
            about_btn: parts.get("system_about").cloned(),
            mode_popover,
            header_popover,
            on_page_changed: Rc::new(RefCell::new(None)),
        };

        // Wire nav button clicks
        for (key, btn) in shell.buttons.iter() {
            let sh = shell.clone();
            let k = key.clone();
            btn.connect_clicked(move |_| sh.go(&k));
        }

        let sh_sel = shell.clone();
        stack.connect_visible_child_name_notify(move |_| sh_sel.on_selected());

        let sh_pin = shell.clone();
        pin.connect_toggled(move |_| sh_pin.update_sidebar_layout());

        let sh_col = shell.clone();
        split.connect_collapsed_notify(move |_| sh_col.resize());
        let sh_summary = shell.clone();
        win.connect_notify_local(Some("summary-mode"), move |_, _| {
            sh_summary.update_sidebar_layout()
        });
        let sh_narrow = shell.clone();
        win.connect_current_breakpoint_notify(move |_| {
            if sh_narrow.pin.is_active() {
                sh_narrow.update_sidebar_layout();
            }
        });
        shell.update_sidebar_layout();
        shell.go("dashboard");
        crate::about::prepare_about(&win);
        Ok(shell)
    }

    pub fn set_on_page_changed(&self, f: impl Fn(&str) + 'static) {
        *self.on_page_changed.borrow_mut() = Some(Rc::new(f));
    }

    pub fn current(&self) -> String {
        self.stack
            .visible_child_name()
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    pub fn go(&self, key: &str) {
        if !self.buttons.get(key).is_some_and(|b| b.is_sensitive()) {
            return;
        }
        if self.summary() && key != RESOURCES {
            self.toggle_summary();
        }
        if key == RESOURCES && self.current() == RESOURCES {
            self.expand(!self.details.reveals_child());
        } else {
            self.stack.set_visible_child_name(key);
        }
        if key != RESOURCES && self.split.is_collapsed() {
            self.split.set_show_sidebar(false);
        }
    }

    fn expand(&self, reveal: bool) {
        self.details.set_reveal_child(reveal);
        self.editor.set_visible(reveal);
        if !reveal {
            self.editor.set_active(false);
        }
        if reveal {
            self.arrow.add_css_class("open");
        } else {
            self.arrow.remove_css_class("open");
        }
    }

    fn on_selected(&self) {
        let key = self.current();
        for (k, btn) in self.buttons.iter() {
            btn.update_state(&[gtk::accessible::State::Selected(Some(k == &key))]);
            if k == &key {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        self.expand(key == RESOURCES);
        if let Some(button) = self.buttons.get(&key)
            && button.is_mapped()
            && let Some(viewport) = button
                .ancestor(gtk::Viewport::static_type())
                .and_downcast::<gtk::Viewport>()
        {
            viewport.scroll_to(button, None);
        }
        self.page_title_w.set_title(page_title(&key));
        if let Some(ref f) = *self.on_page_changed.borrow() {
            f(&key);
        }
    }

    pub fn update_sidebar_layout(&self) {
        let pinned = self.pin.is_active();
        self.pin.set_tooltip_text(Some(if pinned {
            tr("取消固定侧边栏", "Unpin the sidebar")
        } else {
            tr("固定显示侧边栏", "Pin the sidebar")
        }));
        let summary = self.summary();
        self.win
            .set_size_request(if pinned && !summary { 862 } else { 660 }, 480);
        self.split
            .set_collapsed(summary || (!pinned && self.win.current_breakpoint().is_some()));
        self.resize();
    }

    pub fn summary(&self) -> bool {
        self.win.property::<bool>("summary-mode")
    }
    pub fn toggle_summary(&self) {
        self.win.present();
        if !self.summary() && self.current() != RESOURCES {
            self.go(RESOURCES);
        }
        if let Some(graph) = self.stack.child_by_name(RESOURCES) {
            let _ = graph.activate_action("graph.summary", None);
        }
    }
    fn resize(&self) {
        if !self.summary() {
            if self.pin.is_active() && self.split.is_collapsed() {
                self.split.set_collapsed(false);
            }
            self.split.set_show_sidebar(!self.split.is_collapsed());
        }
        if let Some(btn) = &self.about_btn {
            btn.set_visible(!self.split.is_collapsed());
        }
    }

    pub fn capture(&self) {
        (self.callbacks.on_capture_profile)()
    }
    pub fn profile(&self, name: &str) {
        (self.callbacks.on_select_profile)(name)
    }
    pub fn update_profiles(
        &self,
        saved: &Map<String, Value>,
        selected: &str,
        title: &str,
        available: bool,
        capture: bool,
        restore: bool,
    ) {
        let mut prior = self.profile_state.borrow_mut();
        if let Some((items, key, label, a, c, r)) = prior.as_ref()
            && items == saved
            && items.keys().eq(saved.keys())
            && key == selected
            && label == title
            && *a == available
            && *c == capture
            && *r == restore
        {
            return;
        }
        *prior = Some((
            saved.clone(),
            selected.into(),
            title.into(),
            available,
            capture,
            restore,
        ));
        let icon = plan_icon(
            selected,
            saved
                .get(selected)
                .and_then(Value::as_object)
                .unwrap_or(&Map::new()),
        );
        self.power_icon
            .set_paintable(Some(&Icon::profile(icon).paintable()));
        let names = saved.keys().cloned().collect::<HashSet<_>>();
        for (container, pop) in [
            (&self.profile_list_box, &self.mode_popover),
            (&self.header_profile_box, &self.header_popover),
        ] {
            while let Some(child) = container.first_child() {
                container.remove(&child)
            }
            let caption = make_label(
                tr("切换性能方案", "Switch profiles"),
                &["caption", "dim-label", "menu-caption"],
            );
            caption.set_xalign(0.);
            container.append(&caption);
            if !saved.contains_key(selected) {
                let current = menu_item(title, Some(plan_icon("", &Map::new())), Some(true));
                current.add_css_class("current-state");
                container.append(&current);
            }
            let append = |title: &str,
                          icon: &str,
                          checked: Option<bool>,
                          enabled: bool,
                          action: Rc<dyn Fn()>| {
                let b = gtk::Button::builder()
                    .sensitive(enabled)
                    .tooltip_text(title)
                    .valign(gtk::Align::Center)
                    .child(&menu_item(title, Some(icon), checked))
                    .build();
                b.add_css_class("flat");
                if checked == Some(true) {
                    b.add_css_class("selected");
                }
                let pop = pop.downgrade();
                let split = self.split.downgrade();
                b.connect_clicked(move |_| {
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                    if let Some(split) = split.upgrade()
                        && split.is_collapsed()
                    {
                        split.set_show_sidebar(false);
                    }
                    action();
                });
                container.append(&b);
            };
            for (name, values) in saved {
                let key = name.clone();
                let action = self.callbacks.on_select_profile.clone();
                append(
                    &profile_name(name, &names),
                    plan_icon(name, values.as_object().unwrap_or(&Map::new())),
                    Some(selected == name),
                    available,
                    Rc::new(move || action(&key)),
                );
            }
            container.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            append(
                tr("保存当前配置为方案", "Save current settings as a profile"),
                "document-save-as-symbolic",
                None,
                capture,
                self.callbacks.on_capture_profile.clone(),
            );
            let manage = self.buttons["profiles"].downgrade();
            append(
                tr("管理方案", "Manage profiles"),
                "preferences-system-symbolic",
                None,
                true,
                Rc::new(move || {
                    if let Some(b) = manage.upgrade() {
                        b.emit_clicked()
                    }
                }),
            );
            append(
                tr("恢复启动参数", "Restore startup settings"),
                "edit-undo-symbolic",
                None,
                restore,
                self.callbacks.on_restore_startup.clone(),
            );
        }
    }

    pub fn toast(&self, text: &str) {
        let t = adw::Toast::builder()
            .title(text)
            .use_markup(false)
            .timeout(4)
            .build();
        self.overlay.add_toast(t);
    }

    pub fn confirm(&self, title: &str, body: &str, ok_label: &str, on_ok: impl Fn() + 'static) {
        let dlg = adw::AlertDialog::builder()
            .heading(title)
            .body(body)
            .build();
        dlg.add_response("cancel", tr("取消", "Cancel"));
        dlg.add_response("ok", ok_label);
        dlg.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dlg.set_close_response("cancel");
        dlg.set_default_response(Some("cancel"));
        dlg.connect_response(None, move |_, resp| {
            if resp == "ok" {
                on_ok();
            }
        });
        dlg.present(Some(&self.win));
    }
}

const DIALOG_CSS: &str = r#"
window.corepilot dialog.corepilot-sheet bottom-sheet > sheet {
  box-shadow: 0 0 0 1px var(--border-color);
}
window.corepilot dialog.corepilot-sheet bottom-sheet {
  background-color: alpha(var(--shade-color), 2);
}
window.corepilot dialog.corepilot-sheet bottom-sheet > dimming {
  background: none;
}
window.corepilot dialog.corepilot-sheet bottom-sheet > sheet,
window.corepilot dialog.corepilot-sheet bottom-sheet > sheet > outline {
  transition: none;
}
window.corepilot dialog.corepilot-sheet.bottom-sheet:not(.narrow) bottom-sheet > sheet {
  margin-bottom: 24px;
  border-radius: 15px;
}
"#;

pub(crate) fn present_sheet(win: &adw::ApplicationWindow, dialog: &impl IsA<adw::Dialog>) {
    let dialog: &adw::Dialog = dialog.as_ref();
    dialog.add_css_class("corepilot-sheet");
    // The native slide keeps text and sheet geometry at a fixed scale.
    dialog.set_presentation_mode(adw::DialogPresentationMode::BottomSheet);
    dialog.present(Some(win));
}
