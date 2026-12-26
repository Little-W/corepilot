// SPDX-License-Identifier: GPL-3.0-only
//! Shared GTK4/Libadwaita styles, layout helpers, and reusable widgets.

use gtk4::prelude::*;
use gtk4::{self as gtk, pango};
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{Map, Value};

pub const PAGE_MARGIN: i32 = 18;
pub const SECTION_GAP: i32 = 20;

pub const BASE_CSS: &str = r#"
:root {
  --cp-control-radius: 10px;
  --cp-surface-radius: 16px;
  --cp-selection: alpha(var(--accent-bg-color), .15);
  --cp-hover: alpha(var(--accent-bg-color), .09);
}
label {
  caret-color: transparent;
  -gtk-secondary-caret-color: transparent;
}
popover.choice-menu, popover.menu {
  background: transparent;
  border: none;
  border-radius: var(--cp-surface-radius);
}
popover.choice-menu > contents, popover.menu > contents {
  border-radius: var(--cp-surface-radius);
  background: var(--popover-bg-color);
  color: var(--popover-fg-color);
  box-shadow: 0 0 0 1px alpha(black, .09), 0 3px 10px alpha(black, .12),
              0 10px 22px alpha(black, .07);
}
popover.choice-menu > contents { padding: 6px; }
popover.choice-menu { padding: 5px 0; }
popover.choice-menu button.flat, popover.choice-menu .current-state,
popover.menu modelbutton, .choice-options > row,
popover.menu listview > row, popover.menu list > row {
  min-height: 32px;
  padding: 2px 10px;
  border-radius: var(--cp-control-radius);
  font-weight: 500;
}
popover.choice-menu .current-state, popover.choice-menu button.selected,
popover.menu listview > row:selected, popover.menu list > row:selected {
  background: var(--cp-selection);
  color: var(--accent-color);
}
popover.choice-menu button.flat:hover, popover.menu modelbutton:hover,
popover.menu listview > row:hover, popover.menu list > row:hover,
.choice-options > row:hover {
  background: var(--cp-hover);
}
popover.choice-menu button.flat.selected:hover,
popover.menu listview > row:selected:hover, popover.menu list > row:selected:hover {
  background: alpha(var(--accent-bg-color), .22);
}
popover.menu listview > row, popover.menu list > row { margin: 1px 6px; }
popover.menu listview > row > box, popover.menu list > row > box { border-spacing: 10px; }
popover.menu listview, popover.menu list, .choice-options { background: transparent; }
dropdown popover.menu > contents, row.combo popover.menu > contents { min-width: 156px; }
dropdown > button, spinbutton, entry, searchentry { border-radius: var(--cp-control-radius); }
dropdown > button > box { border-spacing: 8px; }
dropdown > button:checked, row.combo.has-open-popup listview.inline {
  color: var(--accent-color);
}
.card, list.boxed-list { border-radius: 14px; }
.segments {
  padding: 3px;
  background: alpha(currentColor, .065);
  border-radius: 12px;
}
.segments > button {
  padding: 2px 14px;
  min-height: 26px;
  background: transparent;
  font-weight: 550;
  border-radius: 9px;
  box-shadow: none;
}
.segments > button:hover { background: var(--cp-hover); }
.segments.overview-tabs > button { padding: 2px 9px; }
.segments > button:checked {
  background: var(--card-bg-color);
  color: var(--accent-color);
  box-shadow: 0 1px 3px alpha(black, .12);
}
.corepilot columnview.corepilot-table listview > row { min-height: 50px; }
.corepilot .nav button { min-height: 22px; padding: 5px 12px; border-radius: 9px; font-weight: 500; }
.corepilot .nav .active { background: alpha(var(--accent-bg-color),0.16); color: var(--accent-color); font-weight: 700; }
.corepilot .nav .active:hover {background: alpha(var(--accent-bg-color),0.23);}
.corepilot .nav .section {font-size: 0.84em; font-weight: 700; opacity: 0.65; margin: 8px 10px 3px;}
.corepilot progressbar.meter-blue progress { background: #338aef; }
.corepilot progressbar.meter-orange progress, .corepilot .core-heat progress { background: #ed7d38; }
.corepilot progressbar.meter-purple progress { background: #9173e3; }
.corepilot progressbar.meter-teal progress { background: #14a8ab; }
.corepilot .core-heat .accent { color: var(--warning-color); }
.corepilot button.dial { background: var(--card-bg-color); color: var(--card-fg-color); padding: 12px 3px; border-radius: 14px; box-shadow: 0 1px 4px alpha(black,.11); }
.corepilot button.dial:hover {background: color-mix(in srgb, var(--card-bg-color),var(--accent-bg-color) 6%);}
.corepilot button.chosen { box-shadow: inset 0 0 0 2px alpha(var(--accent-bg-color),.8), 0 1px 4px alpha(black,.08); }
.corepilot grid.inset progressbar trough { min-width: 44px; }
.corepilot .numeric { font-feature-settings: "tnum"; }
.corepilot .inset {padding:14px;}
.corepilot .owner {border-top: 1px solid var(--border-color); padding: 6px 10px;}
.corepilot .owner menubutton > button {padding: 7px 12px; border-radius: 11px;}
.corepilot .owner .profile-label {font-weight: 650;}
.profile-list separator { margin: 4px 10px; }
.profile-list .menu-caption { padding: 5px 10px 4px; }
.corepilot .transaction {padding: 7px 14px; border-top:1px solid var(--border-color);}
.corepilot .status-active {color: var(--accent-color);}
.corepilot .group-arrow {transition: transform 200ms ease-out;}
.corepilot .group-arrow.open {transform:rotate(90deg);}
.corepilot .mono { font-family: monospace; font-feature-settings: "tnum"; }
.badge-ok, .badge-warn, .badge-lock, .badge-info {
  background: alpha(currentColor, 0.12);
  border-radius: 999px;
  padding: 2px 10px;
  font-size: 0.85em;
  font-weight: 600;
}
.badge-ok { color: var(--success-color); }
.badge-warn { color: var(--warning-color); }
.badge-lock { color: var(--error-color); }
.badge-info { color: var(--accent-color); }
.reg-hex { font-family: monospace; font-size: 0.9em; padding: 2px 8px; border-radius: 6px; background: alpha(currentColor, 0.08); }
.reg-addr { font-family: monospace; font-size: 0.85em; opacity: 0.72; }
"#;

pub fn vbox(gap: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, gap)
}

pub fn hbox(gap: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, gap)
}

pub fn make_label(text: &str, classes: &[&str]) -> gtk::Label {
    let lbl = gtk::Label::new(Some(text));
    for c in classes {
        lbl.add_css_class(c);
    }
    lbl
}

pub fn scrolled_page() -> (gtk::ScrolledWindow, gtk::Box) {
    let sc = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(SECTION_GAP)
        .margin_start(PAGE_MARGIN)
        .margin_end(PAGE_MARGIN)
        .margin_top(PAGE_MARGIN)
        .margin_bottom(24)
        .build();
    let clamp = adw::Clamp::builder()
        .maximum_size(960)
        .tightening_threshold(780)
        .child(&body)
        .build();
    sc.set_child(Some(&clamp));
    (sc, body)
}

pub fn plan_icon(name: &str, values: &Map<String, Value>) -> &'static str {
    if name.is_empty() {
        return "preferences-other-symbolic";
    }
    if name == "电池续航" {
        return "battery-good-symbolic";
    }
    let epp = values.get("epp").and_then(Value::as_str).unwrap_or("");
    let dell = values
        .get("dell_profile")
        .and_then(Value::as_str)
        .unwrap_or("");
    if epp == "performance" || dell == "performance" {
        return "power-profile-performance-symbolic";
    }
    if matches!(epp, "power" | "balance_power") || dell == "quiet" {
        return "power-profile-power-saver-symbolic";
    }
    if epp == "balance_performance" {
        return "power-profile-balanced-symbolic";
    }
    "preferences-system-symbolic"
}

pub fn fmt_opt(val: Option<f64>, decimals: usize) -> String {
    match val {
        Some(v) if v.is_finite() => format!("{v:.decimals$}"),
        _ => "—".into(),
    }
}

pub fn add_kv_row(
    group: &adw::PreferencesGroup,
    title: &str,
    value: &str,
) -> (adw::PreferencesRow, gtk::Label) {
    let row = adw::PreferencesRow::builder().activatable(false).build();
    let line = gtk::Box::builder()
        .spacing(14)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(16)
        .margin_end(16)
        .build();
    let k = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(18)
        .width_request(135)
        .build();
    k.add_css_class("dim-label");
    let v = gtk::Label::builder()
        .label(value)
        .xalign(1.0)
        .hexpand(true)
        .selectable(true)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .justify(gtk::Justification::Right)
        .build();
    v.add_css_class("numeric");
    reading(&v);
    line.append(&k);
    line.append(&v);
    row.set_child(Some(&line));
    group.add(&row);
    (row, v)
}
pub fn reading(label: &gtk::Label) {
    label.connect_cursor_notify(|w| {
        if w.cursor().and_then(|c| c.name()).as_deref() == Some("text") {
            w.set_cursor_from_name(Some("default"));
        }
    });
    label.set_cursor_from_name(Some("default"));
}

pub fn padded_box(gap: i32, pad: i32) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(gap)
        .margin_start(pad)
        .margin_end(pad)
        .margin_top(pad)
        .margin_bottom(pad)
        .build()
}

pub fn segments(labels: &[&str]) -> (gtk::Box, Vec<gtk::ToggleButton>) {
    let bar = hbox(2);
    bar.add_css_class("segments");
    let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
    for text in labels {
        let b = gtk::ToggleButton::with_label(text);
        if let Some(first) = buttons.first() {
            b.set_group(Some(first));
        } else {
            b.set_active(true);
        }
        bar.append(&b);
        buttons.push(b);
    }
    (bar, buttons)
}

pub fn spacer() -> gtk::Box {
    let b = hbox(0);
    b.set_hexpand(true);
    b
}

pub fn flat_button(title: &str) -> gtk::Button {
    let b = gtk::Button::with_label(title);
    b.add_css_class("flat");
    b.set_valign(gtk::Align::Center);
    b
}

pub fn menu_item(title: &str, icon: Option<&str>, checked: Option<bool>) -> gtk::Box {
    let row = hbox(10);
    if let Some(icon) = icon {
        row.append(&gtk::Image::builder().icon_name(icon).pixel_size(16).build());
    }
    let name = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .max_width_chars(20)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    row.append(&name);
    if let Some(yes) = checked {
        let check = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .pixel_size(16)
            .build();
        check.set_opacity(if yes { 1.0 } else { 0.0 });
        row.append(&check);
    }
    row
}

pub fn choice_factory(compact: bool) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(move |_, o| {
        let item = o.downcast_ref::<gtk::ListItem>().unwrap();
        if compact {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            item.set_child(Some(&label));
        } else {
            let row = menu_item("", None, None);
            let slot = hbox(0);
            slot.set_width_request(16);
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.set_pixel_size(16);
            item.bind_property("selected", &check, "visible")
                .sync_create()
                .build();
            slot.append(&check);
            row.append(&slot);
            item.set_child(Some(&row));
        }
    });
    f.connect_bind(move |_, o| {
        let item = o.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(s) = item.item().and_downcast::<gtk::StringObject>() else {
            return;
        };
        let widget = item.child().unwrap();
        let label = if compact {
            widget
        } else {
            widget.first_child().unwrap()
        }
        .downcast::<gtk::Label>()
        .unwrap();
        let text = s.string();
        label.set_label(&text);
        label.set_tooltip_text((compact || text.chars().count() > 20).then_some(&text));
    });
    f
}

pub fn dropdown(labels: &[&str]) -> gtk::DropDown {
    let d = gtk::DropDown::from_strings(labels);
    d.set_list_factory(Some(&choice_factory(false)));
    d
}

pub fn limit_name(reason: &str) -> &str {
    if !corepilot_client::i18n::is_english() {
        return reason;
    }
    match reason {
        "外部 PROCHOT 信号" => "External PROCHOT signal",
        "处理器温度限制" => "CPU thermal limit",
        "平均温度限制" => "Average temperature limit",
        "稳压器温度限制" => "Voltage regulator thermal limit",
        "稳压器电流限制" => "Voltage regulator current limit",
        "电气或其他限制" => "Electrical or other limit",
        "封装或平台功耗限制（PL1）" => "Package or platform power limit (PL1)",
        "封装或平台功耗限制（PL2/PL3）" => "Package or platform power limit (PL2/PL3)",
        "处理器驻留状态限制" => "CPU residency limit",
        "多核睿频上限" => "Multi-core turbo limit",
        "睿频切换限制" => "Turbo transition limit",
        "核显温度限制" => "Integrated GPU thermal limit",
        "核显频率低于目标频率" => "Integrated GPU below target frequency",
        "环形总线温度限制" => "Ring bus thermal limit",
        "功耗限制" => "Power limit",
        "电流限制" => "Current limit",
        other => other,
    }
}
