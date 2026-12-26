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
.segments > button:checked {
  background: var(--card-bg-color);
  color: var(--accent-color);
  box-shadow: 0 1px 3px alpha(black, .12);
}
.corepilot columnview.corepilot-table listview > row { min-height: 50px; }
.corepilot .nav button { min-height: 22px; padding: 5px 12px; border-radius: 9px; font-weight: 500; }
.corepilot .nav .active { background: alpha(var(--accent-bg-color),0.16); color: var(--accent-color); font-weight: 700; }
.corepilot .nav .active:hover { background: alpha(var(--accent-bg-color),0.23); }
.corepilot .nav .section { font-size: 0.84em; font-weight: 700; opacity: 0.65; margin: 8px 10px 3px; }
.corepilot button.dial { background: var(--card-bg-color); color: var(--card-fg-color); padding: 12px 3px; border-radius: 14px; box-shadow: 0 1px 4px alpha(black,.11); }
.corepilot button.dial:hover { background: color-mix(in srgb, var(--card-bg-color),var(--accent-bg-color) 6%); }
.corepilot button.chosen { box-shadow: inset 0 0 0 2px alpha(var(--accent-bg-color),.8), 0 1px 4px alpha(black,.08); }
.corepilot .numeric { font-feature-settings: "tnum"; }
.corepilot .mono { font-family: monospace; font-feature-settings: "tnum"; }
.corepilot .inset { padding: 14px; }
.corepilot .owner { border-top: 1px solid var(--border-color); padding: 6px 10px; }
.corepilot .owner menubutton > button { padding: 7px 12px; border-radius: 11px; }
.corepilot .owner .profile-label { font-weight: 650; }
.corepilot .transaction { padding: 7px 14px; border-top: 1px solid var(--border-color); }
.corepilot .status-active { color: var(--accent-color); }
.corepilot .group-arrow { transition: transform 200ms ease-out; }
.corepilot .group-arrow.open { transform: rotate(90deg); }
.badge-ok { background: alpha(#2ec27e, 0.16); color: #26a269; border-radius: 999px; padding: 2px 10px; font-size: 0.85em; font-weight: 600; }
.badge-warn { background: alpha(#e5a50a, 0.18); color: #c64600; border-radius: 999px; padding: 2px 10px; font-size: 0.85em; font-weight: 600; }
.badge-lock { background: alpha(#e01b24, 0.14); color: #c01c28; border-radius: 999px; padding: 2px 10px; font-size: 0.85em; font-weight: 600; }
.badge-info { background: alpha(var(--accent-bg-color), 0.15); color: var(--accent-color); border-radius: 999px; padding: 2px 10px; font-size: 0.85em; font-weight: 600; }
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
    let dell = values.get("dell_profile").and_then(Value::as_str).unwrap_or("");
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

pub fn add_kv_row(group: &adw::PreferencesGroup, title: &str, value: &str) -> (adw::PreferencesRow, gtk::Label) {
    let row = adw::PreferencesRow::builder().activatable(false).build();
    let line = gtk::Box::builder()
        .spacing(14)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(16)
        .margin_end(16)
        .build();
    let k = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(22)
        .width_request(140)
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
    line.append(&k);
    line.append(&v);
    row.set_child(Some(&line));
    group.add(&row);
    (row, v)
}
