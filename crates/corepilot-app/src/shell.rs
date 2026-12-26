// SPDX-License-Identifier: GPL-3.0-only
//! CorePilot main window shell wrapping Mission Center's AdwApplicationWindow & AdwViewStack.

use crate::host::{collect_widgets, data_file, find_view_stack};
use crate::style::{BASE_CSS, hbox, make_label, plan_icon, vbox};
use corepilot_client::i18n::{is_english, profile_name, tr};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, pango};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub const RESOURCES: &str = "performance-page";
pub const APPS: &str = "apps-page";
pub const SERVICES: &str = "services-page";

pub fn sections() -> Vec<(&'static str, Vec<(&'static str, &'static str, &'static str)>)> {
    vec![
        (
            tr("系统", "System"),
            vec![
                ("dashboard", tr("概览", "Overview"), "view-grid-symbolic"),
                (APPS, tr("应用与进程", "Processes"), "view-list-symbolic"),
                (SERVICES, tr("系统服务", "Services"), "system-run-symbolic"),
                ("devices", tr("设备信息", "Device information"), "computer-symbolic"),
                (RESOURCES, tr("资源监测", "Resources"), "drive-harddisk-symbolic"),
            ],
        ),
        (
            tr("性能调校", "Performance"),
            vec![
                ("profiles", tr("性能方案", "Profiles"), "power-profile-performance-symbolic"),
                ("rules", tr("自动切换", "Automatic switching"), "media-playlist-repeat-symbolic"),
                ("frequency", tr("处理器频率", "Processor speed"), "speedometer-symbolic"),
                ("power", tr("功耗与温度", "Power and heat"), "battery-symbolic"),
                ("voltage", tr("电压调节", "Voltage"), "weather-storm-symbolic"),
                ("gpu", tr("显卡调校", "Graphics"), "video-display-symbolic"),
                ("cooling", tr("风扇与散热", "Cooling"), "weather-windy-symbolic"),
                ("dell", tr("键盘灯效", "Keyboard lighting"), "input-keyboard-symbolic"),
                ("firmware", tr("固件设置", "Firmware"), "preferences-system-symbolic"),
            ],
        ),
        (
            tr("诊断", "Diagnostics"),
            vec![
                ("inspector", tr("线程与限制", "Threads and limits"), "view-reveal-symbolic"),
                ("bios_regs", tr("BIOS 寄存器", "BIOS registers"), "application-x-firmware-symbolic"),
                ("bench", tr("压力测试", "Stress test"), "system-run-symbolic"),
                ("preferences", tr("偏好设置", "Preferences"), "preferences-system-symbolic"),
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
        if let Some(sub) = menu.item_link(i, gio::MENU_LINK_SECTION).and_then(|m| m.downcast::<gio::Menu>().ok()) {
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
        let stack = find_view_stack(&root_w)
            .ok_or_else(|| tr("系统监测组件与当前客户端版本不匹配", "The system monitor and client versions do not match").to_string())?;
        let parts = collect_widgets(&root_w);

        if is_english()
            && let Some(mb) = parts.get("menu_button").and_then(|w| w.downcast_ref::<gtk::MenuButton>())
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

        if let Some(about_btn) = parts.get("system_about").and_then(|w| w.downcast_ref::<gtk::Button>()) {
            about_btn.set_action_name(Some("app.about-corepilot"));
            about_btn.set_tooltip_text(Some(tr("关于 CorePilot", "About CorePilot")));
            about_btn.set_sensitive(true);
        }

        win.add_css_class("corepilot");
        win.set_icon_name(Some("corepilot"));

        let provider = gtk::CssProvider::new();
        provider.load_from_string(BASE_CSS);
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

        let arrow = gtk::Image::from_icon_name("go-next-symbolic");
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
            .icon_name("view-pin-symbolic")
            .tooltip_text(tr("固定显示侧边栏", "Pin the sidebar"))
            .build();
        pin.add_css_class("flat");
        if let Some(hdr) = editor.ancestor(adw::HeaderBar::static_type()).and_then(|w| w.downcast::<adw::HeaderBar>().ok()) {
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
        let nav_top = parts.get("nav_top").and_then(|w| w.downcast_ref::<gtk::Box>()).cloned();
        let nav_bottom = parts.get("nav_bottom").and_then(|w| w.downcast_ref::<gtk::Box>()).cloned();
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
                let img = gtk::Image::from_icon_name(icon);
                img.set_pixel_size(17);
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
        mode_popover.set_child(Some(&profile_list_box));

        let mode_btn = gtk::MenuButton::builder()
            .direction(gtk::ArrowType::Up)
            .hexpand(true)
            .popover(&mode_popover)
            .tooltip_text(tr("切换性能方案", "Switch profiles"))
            .build();
        mode_btn.add_css_class("flat");

        let power_icon = gtk::Image::from_icon_name("power-profile-balanced-symbolic");
        power_icon.set_pixel_size(17);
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
        let m_inner = hbox(10);
        m_inner.append(&power_icon);
        m_inner.append(&col);
        m_inner.append(&gtk::Image::from_icon_name("pan-up-symbolic"));
        mode_btn.set_child(Some(&m_inner));

        let retry_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text(tr("重新接管系统电源管理", "Take over power management"))
            .valign(gtk::Align::Center)
            .build();
        retry_btn.add_css_class("flat");
        let cb_rec = cb.on_reconnect.clone();
        retry_btn.connect_clicked(move |_| cb_rec());

        status_row.append(&mode_btn);
        status_row.append(&retry_btn);
        if let Some(ps) = parts.get("power_state").and_then(|w| w.downcast_ref::<gtk::Box>()) {
            ps.append(&status_row);
        }

        // Top-right header bar actions (profile switcher + CSV record)
        let header_popover = gtk::Popover::builder().has_arrow(false).build();
        header_popover.add_css_class("choice-menu");
        let header_profile_box = vbox(2);
        header_profile_box.set_width_request(216);
        header_popover.set_child(Some(&header_profile_box));
        let hdr_menu = gtk::MenuButton::builder()
            .icon_name("power-profile-performance-symbolic")
            .tooltip_text(tr("切换性能方案", "Switch profiles"))
            .popover(&header_popover)
            .build();
        hdr_menu.add_css_class("flat");
        let rec_btn = gtk::Button::builder()
            .icon_name("media-record-symbolic")
            .tooltip_text(tr("开始记录 CSV", "Record sensor readings"))
            .valign(gtk::Align::Center)
            .build();
        rec_btn.add_css_class("flat");
        let cb_log = cb.on_record.clone();
        rec_btn.connect_clicked(move |_| cb_log());

        if let Some(ma) = parts.get("main_actions").and_then(|w| w.downcast_ref::<gtk::Box>()) {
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
        reload_btn.add_css_class("flat");
        let undo_btn = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(tr("撤销上一次调整", "Undo last change"))
            .build();
        undo_btn.add_css_class("flat");
        let store_btn = gtk::Button::builder()
            .icon_name("document-save-as-symbolic")
            .tooltip_text(tr("将编辑后的参数保存为方案", "Save edits to a profile"))
            .build();
        store_btn.add_css_class("flat");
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
        if let Some(footer) = parts.get("footer").and_then(|w| w.downcast_ref::<gtk::Box>()) {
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
        let about_w = parts.get("system_about").cloned();
        split.connect_collapsed_notify(move |sp| {
            if sh_pin_check(&sh_col.pin) && sp.is_collapsed() {
                sp.set_collapsed(false);
            }
            sp.set_show_sidebar(!sp.is_collapsed());
            if let Some(ref ab) = about_w {
                ab.set_visible(!sp.is_collapsed());
            }
        });

        // Initial profile menu actions (populated dynamically via update_profiles)
        let _ = (cb.on_select_profile, cb.on_capture_profile, cb.on_restore_startup);

        shell.update_sidebar_layout();
        shell.go("dashboard");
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
        if !self.buttons.contains_key(key) {
            return;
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
            if k == &key {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        self.expand(key == RESOURCES);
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
        self.win.set_size_request(if pinned { 862 } else { 660 }, 480);
        if pinned {
            self.split.set_collapsed(false);
            self.split.set_show_sidebar(true);
        }
    }

    pub fn update_profiles(
        &self,
        saved: &Map<String, Value>,
        selected: &str,
        available: bool,
        on_select: Rc<dyn Fn(&str)>,
        on_manage: Rc<dyn Fn()>,
        on_restore: Rc<dyn Fn()>,
    ) {
        let saved_names: HashSet<String> = saved.keys().cloned().collect();
        for (container, pop) in [
            (&self.profile_list_box, &self.mode_popover),
            (&self.header_profile_box, &self.header_popover),
        ] {
            while let Some(c) = container.first_child() {
                container.remove(&c);
            }
            let cap = make_label(tr("切换性能方案", "Switch profiles"), &["caption", "dim-label"]);
            cap.set_xalign(0.0);
            cap.set_margin_start(10);
            cap.set_margin_top(4);
            container.append(&cap);

            for (name, vals) in saved {
                let title = profile_name(name, &saved_names);
                let icon = plan_icon(name, vals.as_object().unwrap_or(&Map::new()));
                let row = hbox(10);
                row.append(&gtk::Image::from_icon_name(icon));
                let l = make_label(&title, &[]);
                l.set_xalign(0.0);
                l.set_hexpand(true);
                row.append(&l);
                if name == selected {
                    row.append(&gtk::Image::from_icon_name("object-select-symbolic"));
                }
                let btn = gtk::Button::builder().child(&row).sensitive(available).build();
                btn.add_css_class("flat");
                if name == selected {
                    btn.add_css_class("selected");
                }
                let nm = name.clone();
                let sel_cb = on_select.clone();
                let pop_c = pop.clone();
                btn.connect_clicked(move |_| {
                    pop_c.popdown();
                    sel_cb(&nm);
                });
                container.append(&btn);
            }
            container.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let m_btn = gtk::Button::with_label(tr("管理方案", "Manage profiles"));
            m_btn.add_css_class("flat");
            let m_cb = on_manage.clone();
            let pop_m = pop.clone();
            m_btn.connect_clicked(move |_| {
                pop_m.popdown();
                m_cb();
            });
            container.append(&m_btn);

            let r_btn = gtk::Button::with_label(tr("恢复启动参数", "Restore startup settings"));
            r_btn.add_css_class("flat");
            r_btn.set_sensitive(available);
            let r_cb = on_restore.clone();
            let pop_r = pop.clone();
            r_btn.connect_clicked(move |_| {
                pop_r.popdown();
                r_cb();
            });
            container.append(&r_btn);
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

fn sh_pin_check(pin: &gtk::ToggleButton) -> bool {
    pin.is_active()
}
