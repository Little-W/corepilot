// SPDX-License-Identifier: GPL-3.0-only
//! Dell fan controls, keyboard backlight and AlienFX editor.

mod preview;

use crate::{
    controls_page::{Choice, NumberRow, button, contains, group, note, spin},
    style::scrolled_page,
};
use corepilot_client::{
    i18n::{is_english, tr},
    service_text::message,
};
use corepilot_hw::dell::validate_rgb;
use corepilot_protocol::{FAN_BOOSTS, FAN_DURATIONS, json_eq};
use gtk4::{self as gtk, gdk, glib, pango, prelude::*};
use libadwaita::{self as adw, prelude::*};
use preview::{ColorStrip, Fan, KeyboardPreview, rgb};
use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

const FULL_BOOST: i32 = 100;
const ZONE_NAMES: [(&str, &str); 4] = [
    ("左侧", "Left"),
    ("中左", "Center left"),
    ("中右", "Center right"),
    ("数字区", "Number pad"),
];
const PRESETS: [(&str, &str, [&str; 4]); 4] = [
    (
        "极光",
        "Aurora",
        ["#78C6F7", "#68B9FF", "#9A8BFF", "#E77CDA"],
    ),
    (
        "冰川",
        "Glacier",
        ["#C2F7FF", "#75DFFF", "#459FFF", "#4274EA"],
    ),
    (
        "余晖",
        "Sunset",
        ["#FFC474", "#F89062", "#E65674", "#AD71D7"],
    ),
    ("月白", "Moonlight", ["#E6F3FF"; 4]),
];
const EFFECTS: [(&str, &str, &str); 7] = [
    ("static", "常亮", "Steady"),
    ("pulse", "呼吸", "Pulse"),
    ("morph", "渐变", "Fade"),
    ("spectrum", "光谱循环", "Color cycle"),
    ("wave", "波浪", "Wave"),
    ("flash", "闪烁", "Flash"),
    ("off", "关闭", "Off"),
];

fn effect_label(effect: &str) -> &str {
    EFFECTS
        .iter()
        .find(|(key, _, _)| *key == effect)
        .map(|(_, zh, en)| tr(zh, en))
        .unwrap_or(effect)
}

#[derive(Clone, Debug, PartialEq)]
struct Zone {
    effect: String,
    color: String,
    color2: String,
    duration: i64,
}

#[derive(Clone, Debug, PartialEq)]
struct RgbProgram {
    brightness: i32,
    zones: [Zone; 4],
}

impl Default for RgbProgram {
    fn default() -> Self {
        let palette = PRESETS[0].2;
        Self {
            brightness: 100,
            zones: std::array::from_fn(|i| Zone {
                effect: "static".into(),
                color: palette[i].into(),
                color2: palette[(i + 1) % 4].into(),
                duration: 1500,
            }),
        }
    }
}

impl RgbProgram {
    fn from_value(value: &Value) -> Option<Self> {
        validate_rgb(value).ok()?;
        Some(Self {
            brightness: value["brightness"].as_i64()? as i32,
            zones: std::array::from_fn(|i| {
                let zone = &value["zones"][i];
                Zone {
                    effect: zone["effect"].as_str().unwrap().into(),
                    color: zone["color"].as_str().unwrap().into(),
                    color2: zone["color2"].as_str().unwrap().into(),
                    duration: zone["duration"].as_i64().unwrap(),
                }
            }),
        })
    }

    fn to_value(&self) -> Value {
        json!({"brightness": self.brightness, "zones": self.zones.each_ref().map(|zone| {
            json!({"effect": zone.effect, "color": zone.color, "color2": zone.color2, "duration": zone.duration})
        })})
    }

    fn apply_palette(&mut self, palette: [&str; 4]) {
        for (i, zone) in self.zones.iter_mut().enumerate() {
            zone.color = palette[i].into();
            zone.color2 = palette[(i + 1) % 4].into();
            if matches!(zone.effect.as_str(), "off" | "spectrum") {
                zone.effect = "static".into();
            }
        }
    }
}

struct Swatch {
    button: gtk::Button,
    strip: ColorStrip,
    caption: gtk::Label,
}

impl Swatch {
    fn new(title: &str) -> Self {
        let button = gtk::Button::builder()
            .tooltip_text(title)
            .valign(gtk::Align::Center)
            .build();
        let content = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .build();
        let strip = ColorStrip::new(14, 14);
        strip.set_valign(gtk::Align::Center);
        let caption = gtk::Label::builder()
            .css_classes(["caption"])
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        content.append(&strip);
        content.append(&caption);
        button.set_child(Some(&content));
        Self {
            button,
            strip,
            caption,
        }
    }

    fn set(&self, color: &str, title: &str) {
        if self.caption.text() != color {
            self.caption.set_label(color);
            self.button
                .update_property(&[gtk::accessible::Property::Label(&format!(
                    "{title} {color}"
                ))]);
        }
        self.strip.set_color(rgb(color));
    }
}

fn palette_button(title: &str, colors: [&str; 4]) -> gtk::Button {
    let sample = ColorStrip::new(28, 10);
    sample.set_halign(gtk::Align::Center);
    sample.set_palette(colors.map(rgb));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    content.append(&sample);
    content.append(
        &gtk::Label::builder()
            .label(title)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["caption"])
            .build(),
    );
    let button = button(title);
    button.set_tooltip_text(Some(title));
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    button.set_child(Some(&content));
    button
}

fn connect_fan_menu(group: &adw::PreferencesGroup, menu: &gtk::Popover, enabled: &gtk::Button) {
    let open = {
        let enabled = enabled.clone();
        let menu = menu.clone();
        move |widget: &gtk::Widget, x: i32, y: i32| {
            if !enabled.is_sensitive() {
                return;
            }
            if menu.parent().is_none() {
                menu.set_parent(widget);
            }
            menu.set_pointing_to(Some(&gdk::Rectangle::new(x, y, 1, 1)));
            menu.popup();
        }
    };
    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .build();
    let show = open.clone();
    click.connect_pressed(move |controller, _, x, y| {
        if let Some(widget) = controller.widget() {
            show(&widget, x as i32, y as i32);
        }
    });
    group.add_controller(click);

    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(move |controller, key, _, modifiers| {
        if key == gdk::Key::Menu
            || (key == gdk::Key::F10 && modifiers.contains(gdk::ModifierType::SHIFT_MASK))
        {
            if let Some(widget) = controller.widget() {
                open(&widget, widget.width() / 2, widget.height() / 2);
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    group.add_controller(keys);
    menu.connect_closed(|menu| {
        if menu.parent().is_some() {
            menu.unparent();
        }
    });
    let menu = menu.downgrade();
    group.connect_unmap(move |_| {
        if let Some(menu) = menu.upgrade() {
            menu.popdown();
        }
    });
}

fn warning(body: &gtk::Box) -> gtk::Label {
    let label = gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["warning"])
        .build();
    body.append(&label);
    label
}

fn brightness_label(value: i64) -> &'static str {
    match value {
        1 => tr("低亮度", "Low"),
        2 => tr("高亮度", "High"),
        _ => tr("关闭", "Off"),
    }
}

fn duration_label(seconds: i64) -> String {
    if seconds >= 60 {
        format!("{} {}", seconds / 60, tr("分钟", "min"))
    } else {
        format!("{seconds} {}", tr("秒", "s"))
    }
}

struct FanControl {
    number: NumberRow,
    icon: Fan,
}

impl FanControl {
    fn sensor(&self, rpm: Option<f64>, temp: Option<f64>) {
        self.icon.set_speed(rpm);
        let speed = rpm.map(|n| format!("{n:.0}")).unwrap_or_else(|| "—".into());
        let heat = temp
            .map(|n| format!("{n:.0}"))
            .unwrap_or_else(|| "—".into());
        self.number
            .row
            .set_subtitle(&format!("{speed} RPM   {heat} °C"));
    }
}

#[derive(Clone)]
pub struct DellPages {
    pub cooling_root: gtk::ScrolledWindow,
    pub lighting_root: gtk::ScrolledWindow,
    controls: Rc<DellControls>,
}

type RgbCallback = Box<dyn Fn(Value)>;

struct DellControls {
    data: RefCell<Map<String, Value>>,
    loading: Cell<bool>,
    generation: Cell<u64>,
    on_edited: Box<dyn Fn()>,
    on_initialize: RgbCallback,
    on_resend: RefCell<Option<RgbCallback>>,
    profile: RefCell<Option<String>>,
    previous_boosts: Cell<[i32; 2]>,
    g_mode: adw::SwitchRow,
    fans: [FanControl; 2],
    clear: gtk::Button,
    full: gtk::Button,
    brightness: Choice,
    timeout: Choice,
    triggers: [adw::SwitchRow; 2],
    cooling_message: gtk::Label,
    keyboard_message: gtk::Label,
    rgb_card: adw::PreferencesGroup,
    status: gtk::Label,
    editor: gtk::Box,
    backlight_notice: adw::PreferencesGroup,
    backlight_row: adw::ActionRow,
    enable_backlight: gtk::Button,
    preview: KeyboardPreview,
    zone_settings: adw::PreferencesGroup,
    effect: Choice,
    duration: gtk::SpinButton,
    intensity: NumberRow,
    primary: Swatch,
    secondary: Swatch,
    secondary_row: adw::ActionRow,
    copy_zone: gtk::Button,
    initialize: gtk::Button,
    resend: gtk::Button,
    program: RefCell<RgbProgram>,
    saved_program: RefCell<Option<RgbProgram>>,
    selected: Cell<usize>,
    known: Cell<bool>,
    initial_draft: Cell<bool>,
}

impl DellPages {
    pub fn new(
        on_edited: impl Fn() + 'static,
        on_fan_override: impl Fn(Map<String, Value>, u64) + 'static,
        on_init_rgb: impl Fn(Value) + 'static,
    ) -> Self {
        let (cooling_root, cooling) = scrolled_page();
        let (lighting_root, lighting) = scrolled_page();

        let policy = group(&cooling, tr("散热策略", "Cooling settings"), "");
        let g_mode = adw::SwitchRow::builder()
            .title(tr("G 模式", "G mode"))
            .build();
        policy.add(&g_mode);
        let fans_group = group(&cooling, tr("风扇增量", "Fan boost"), "");
        let fan_actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let clear = button(tr("增量归零", "Clear boosts"));
        let full = button(tr("全速", "Full speed"));
        fan_actions.append(&clear);
        fan_actions.append(&full);
        fans_group.set_header_suffix(Some(&fan_actions));
        let override_popover = gtk::Popover::new();
        let duration_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_start(6)
            .margin_end(6)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        let duration_buttons = FAN_DURATIONS
            .iter()
            .map(|&seconds| {
                let title = if seconds == 0 {
                    tr("直到切换方案", "Until the profile changes").into()
                } else {
                    duration_label(seconds)
                };
                let action = button(&title);
                action.add_css_class("flat");
                duration_box.append(&action);
                (seconds as u64, action)
            })
            .collect::<Vec<_>>();
        override_popover.set_child(Some(&duration_box));
        connect_fan_menu(&fans_group, &override_popover, &full);

        let fans = [tr("处理器", "Processor"), tr("显卡", "Graphics")].map(|title| {
            let number = NumberRow::new(&fans_group, title, 0., 255., 0);
            let icon = Fan::new();
            let label = if is_english() {
                format!("{title} fan boost")
            } else {
                format!("{title}风扇增量")
            };
            number
                .field
                .update_property(&[gtk::accessible::Property::Label(&label)]);
            number
                .scale
                .update_property(&[gtk::accessible::Property::Label(&label)]);
            number.row.add_prefix(&icon.area);
            FanControl { number, icon }
        });
        note(
            &fans_group,
            tr(
                "风扇增量范围为 0 至 255。增量为 0 时，固件按所选模式自动调速。本机风扇在增量为 100 时即可达到全速。实际转速见上方 RPM 读数。",
                "Fan boost ranges from 0 to 255. At 0, firmware controls the fan in the selected mode. A boost of 100 reaches full speed on this machine. See the measured RPM above.",
            ),
        );
        let cooling_message = warning(&cooling);

        let rgb_card = group(&lighting, tr("四区灯效", "Four-zone lighting"), "");
        let lighting_actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let status = gtk::Label::builder()
            .css_classes(["caption", "dim-label"])
            .build();
        let resend = button(tr("重新发送", "Resend"));
        lighting_actions.append(&status);
        lighting_actions.append(&resend);
        rgb_card.set_header_suffix(Some(&lighting_actions));

        let editor = gtk::Box::new(gtk::Orientation::Vertical, 10);
        rgb_card.add(&editor);
        let backlight_notice = adw::PreferencesGroup::new();
        let backlight_row = adw::ActionRow::new();
        let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        icon.add_css_class("warning");
        backlight_row.add_prefix(&icon);
        let enable_backlight = button(tr("开启背光", "Turn on backlight"));
        enable_backlight.add_css_class("suggested-action");
        backlight_row.add_suffix(&enable_backlight);
        backlight_notice.add(&backlight_row);
        editor.append(&backlight_notice);
        let program = RgbProgram::default();
        let preview = KeyboardPreview::new();
        editor.append(&preview.root);
        let initialize = button(tr("应用初始灯效…", "Set initial lighting…"));
        initialize.add_css_class("suggested-action");
        initialize.set_halign(gtk::Align::End);
        initialize.set_margin_top(2);
        editor.append(&initialize);

        let preset_group = group(&editor, tr("预设配色", "Color presets"), "");
        let presets = gtk::Box::builder().homogeneous(true).spacing(6).build();
        presets.update_property(&[gtk::accessible::Property::Label(tr(
            "预设配色",
            "Color presets",
        ))]);
        let palette_buttons = PRESETS.map(|(zh, en, colors)| {
            let action = palette_button(tr(zh, en), colors);
            presets.append(&action);
            (action, colors)
        });
        preset_group.add(&presets);
        let zone_settings = group(&editor, "", "");
        let effect = Choice::new(&zone_settings, tr("效果", "Effect"));
        effect.populate(
            EFFECTS
                .iter()
                .map(|&(value, zh, en)| (json!(value), tr(zh, en).into()))
                .collect(),
            Some(&json!("static")),
        );
        let primary = Swatch::new(tr("主色", "Main color"));
        let secondary = Swatch::new(tr("渐变目标色", "Second color"));
        let copy_zone = button(tr("复制到四区", "Copy to all zones"));
        let colors = adw::ActionRow::builder()
            .title(tr("主色", "Main color"))
            .build();
        colors.add_suffix(&primary.button);
        zone_settings.add(&colors);
        let secondary_row = adw::ActionRow::builder()
            .title(tr("渐变目标色", "Second color"))
            .build();
        secondary_row.add_suffix(&secondary.button);
        zone_settings.add(&secondary_row);
        let duration_title = tr("单步时长 (ms)", "Step time (ms)");
        let duration_row = adw::ActionRow::builder().title(duration_title).build();
        let duration = spin(duration_title, 150., 10000., 0, 50.);
        duration_row.add_suffix(&duration);
        zone_settings.add(&duration_row);
        copy_zone.set_halign(gtk::Align::End);
        editor.append(&copy_zone);
        let settings = group(&editor, tr("全部灯区", "All zones"), "");
        let intensity =
            NumberRow::new(&settings, tr("灯效亮度 (%)", "Brightness (%)"), 0., 100., 0);

        let backlight = group(&lighting, tr("键盘背光", "Keyboard backlight"), "");
        let brightness = Choice::new(&backlight, tr("背光亮度", "Brightness"));
        let timeout = Choice::new(
            &backlight,
            tr("当前供电方式下的背光超时", "Timeout on this power source"),
        );
        let triggers = [
            tr("按下键盘时唤醒背光", "Turn on when you press a key"),
            tr("使用触控板时唤醒背光", "Turn on when you use the touchpad"),
        ]
        .map(|title| {
            let row = adw::SwitchRow::builder().title(title).build();
            backlight.add(&row);
            row
        });
        let keyboard_message = warning(&lighting);
        let controls = Rc::new(DellControls {
            data: RefCell::default(),
            loading: Cell::new(false),
            generation: Cell::default(),
            on_edited: Box::new(on_edited),
            on_initialize: Box::new(on_init_rgb),
            on_resend: RefCell::default(),
            profile: RefCell::default(),
            previous_boosts: Cell::default(),
            g_mode,
            fans,
            clear,
            full,
            brightness,
            timeout,
            triggers,
            cooling_message,
            keyboard_message,
            rgb_card,
            status,
            editor,
            backlight_notice,
            backlight_row,
            enable_backlight,
            preview,
            zone_settings,
            effect,
            duration,
            intensity,
            primary,
            secondary,
            secondary_row,
            copy_zone,
            initialize,
            resend,
            program: RefCell::new(program),
            saved_program: RefCell::default(),
            selected: Cell::new(0),
            known: Cell::new(false),
            initial_draft: Cell::new(false),
        });
        controls.connect();
        for (button, palette) in palette_buttons {
            let weak = Rc::downgrade(&controls);
            button.connect_clicked(move |_| {
                let Some(page) = weak.upgrade() else { return };
                page.program.borrow_mut().apply_palette(palette);
                page.show_zone(page.selected.get());
                (page.on_edited)();
            });
        }
        let on_fan_override = Rc::new(on_fan_override);
        for (seconds, button) in duration_buttons {
            let weak = Rc::downgrade(&controls);
            let callback = on_fan_override.clone();
            let popup = override_popover.downgrade();
            button.connect_clicked(move |_| {
                let Some(page) = weak.upgrade() else { return };
                let patch: Map<String, Value> = FAN_BOOSTS
                    .iter()
                    .zip(&page.fans)
                    .filter(|(_, fan)| fan.number.field.is_sensitive())
                    .map(|(&key, fan)| (key.into(), json!(fan.number.field.value_as_int())))
                    .collect();
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
                if !patch.is_empty() {
                    callback(patch, seconds);
                }
            });
        }
        let page = Self {
            cooling_root,
            lighting_root,
            controls,
        };
        page.load(&Map::new());
        page
    }

    pub fn load(&self, settings: &Map<String, Value>) {
        self.controls.load(settings);
    }

    pub fn changes(&self) -> Map<String, Value> {
        self.controls.changes()
    }

    pub fn has_changes(&self) -> bool {
        self.controls.has_changes()
    }

    /// Receive live telemetry independently of settings refreshes.
    pub fn update_sensors(&self, sample: &Map<String, Value>, devices: &Map<String, Value>) {
        self.controls.update_sensors(sample, devices);
    }

    /// Override the resend operation while keeping the existing first-send callback.
    pub fn set_on_resend_rgb(&self, callback: impl Fn(Value) + 'static) {
        *self.controls.on_resend.borrow_mut() = Some(Box::new(callback));
    }
}

const TRIGGERS: [&str; 2] = ["dell_trigger_keyboard", "dell_trigger_touchpad"];

impl DellControls {
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.g_mode.connect_active_notify(move |row| {
            let Some(page) = weak
                .upgrade()
                .filter(|p| !p.loading.get() && row.is_sensitive())
            else {
                return;
            };
            let active = row.is_active();
            *page.profile.borrow_mut() =
                Some(if active { "performance" } else { "balanced" }.into());
            if active {
                page.previous_boosts.set(
                    page.fans
                        .each_ref()
                        .map(|fan| fan.number.field.value_as_int()),
                );
            }
            page.set_boosts(if active {
                [FULL_BOOST; 2]
            } else {
                page.previous_boosts.get()
            });
        });
        for (button, boosts) in [(&self.clear, [0; 2]), (&self.full, [FULL_BOOST; 2])] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.set_boosts(boosts);
                }
            });
        }
        for fan in &self.fans {
            let weak = Rc::downgrade(self);
            fan.number.field.connect_value_changed(move |field| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && field.is_sensitive())
                {
                    page.edited();
                }
            });
        }
        for row in &self.triggers {
            let weak = Rc::downgrade(self);
            row.connect_active_notify(move |row| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && row.is_sensitive())
                {
                    page.edited();
                }
            });
        }
        for choice in [&self.brightness, &self.timeout] {
            let weak = Rc::downgrade(self);
            choice.row.connect_selected_notify(move |row| {
                if let Some(page) = weak
                    .upgrade()
                    .filter(|p| !p.loading.get() && row.is_sensitive())
                {
                    page.edited();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.enable_backlight.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            if page.brightness.row.is_sensitive()
                && page.brightness.value() == Some(json!(0))
                && let Some(level) = page
                    .brightness
                    .options()
                    .into_iter()
                    .filter_map(|v| v.as_i64())
                    .max()
            {
                page.brightness.select(&json!(level));
            }
        });
        let weak = Rc::downgrade(self);
        self.preview.connect_zone_selected(move |index| {
            if let Some(page) = weak.upgrade() {
                page.show_zone(index);
            }
        });
        let weak = Rc::downgrade(self);
        self.effect.row.connect_selected_notify(move |_| {
            if let Some(page) = weak.upgrade() {
                page.edit_effect();
            }
        });
        let weak = Rc::downgrade(self);
        self.duration.connect_value_changed(move |field| {
            let Some(page) = weak
                .upgrade()
                .filter(|p| !p.loading.get() && p.editor.is_sensitive())
            else {
                return;
            };
            let index = page.selected.get();
            let duration = i64::from(field.value_as_int());
            let mut program = page.program.borrow_mut();
            if program.zones[index].duration == duration {
                return;
            }
            program.zones[index].duration = duration;
            drop(program);
            page.edited();
        });
        let weak = Rc::downgrade(self);
        self.intensity.field.connect_value_changed(move |field| {
            let Some(page) = weak
                .upgrade()
                .filter(|page| !page.loading.get() && page.editor.is_sensitive())
            else {
                return;
            };
            let next = field.value_as_int();
            if page.program.borrow().brightness != next {
                page.program.borrow_mut().brightness = next;
                page.preview.set_colors(&page.program.borrow());
                page.edited();
            }
        });
        for (swatch, secondary) in [(&self.primary, false), (&self.secondary, true)] {
            let weak = Rc::downgrade(self);
            swatch.button.connect_clicked(move |button| {
                if let Some(page) = weak.upgrade() {
                    page.choose_color(button, secondary);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.copy_zone.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            let mut program = page.program.borrow_mut();
            let zone = program.zones[page.selected.get()].clone();
            program.zones.fill(zone);
            drop(program);
            page.paint();
            (page.on_edited)();
        });
        let weak = Rc::downgrade(self);
        self.initialize.connect_clicked(move |button| {
            let Some(page) = weak
                .upgrade()
                .filter(|p| p.initial_draft.get() && button.is_sensitive())
            else {
                return;
            };
            let value = page.program.borrow().to_value();
            (page.on_initialize)(value);
        });
        let weak = Rc::downgrade(self);
        self.resend.connect_clicked(move |button| {
            let Some(page) = weak
                .upgrade()
                .filter(|p| p.known.get() && button.is_sensitive())
            else {
                return;
            };
            let value = page.data.borrow().get("dell_rgb").cloned();
            if let Some(value) = value {
                if let Some(callback) = page.on_resend.borrow().as_ref() {
                    callback(value);
                } else {
                    (page.on_initialize)(value);
                }
            }
        });
    }

    fn set_boosts(&self, boosts: [i32; 2]) {
        self.loading.set(true);
        for (fan, boost) in self.fans.iter().zip(boosts) {
            if fan.number.field.is_sensitive() {
                fan.number.field.set_value(f64::from(boost));
            }
        }
        self.loading.set(false);
        self.edited();
    }

    fn update_sensors(&self, sample: &Map<String, Value>, devices: &Map<String, Value>) {
        let gpus = devices.get("gpus").and_then(Value::as_array);
        let gpu = gpus.and_then(|gpus| {
            gpus.iter()
                .find(|gpu| {
                    !gpu.get("vendor")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.eq_ignore_ascii_case("intel"))
                })
                .or_else(|| gpus.first())
        });
        let gpu_temp = match gpu {
            Some(gpu)
                if matches!(
                    gpu.get("state").and_then(Value::as_str),
                    Some("suspended" | "suspending" | "resuming")
                ) =>
            {
                None
            }
            Some(gpu) => gpu.get("temp").and_then(Value::as_f64),
            None => sample.get("gpu").and_then(|value| {
                value
                    .as_f64()
                    .or_else(|| value.get("temp").and_then(Value::as_f64))
            }),
        };
        let list = devices.get("fans").and_then(Value::as_array);
        for ((fan, role), key) in self.fans.iter().zip(["cpu", "gpu"]).zip(FAN_BOOSTS) {
            let from_device = list
                .into_iter()
                .flatten()
                .filter(|item| {
                    item.get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.to_ascii_lowercase().contains(role))
                })
                .filter_map(|item| {
                    let rpm = item.get("rpm")?.as_f64()?;
                    let preferred =
                        item.get("source").and_then(Value::as_str) == Some("alienware_wmi");
                    Some((preferred, rpm))
                })
                .max_by_key(|(preferred, _)| *preferred)
                .map(|(_, rpm)| rpm);
            let data = self.data.borrow();
            let rpm =
                from_device.or_else(|| data.get(&format!("{key}_rpm")).and_then(Value::as_f64));
            let temp = sample
                .get(&format!("{role}_temp"))
                .and_then(Value::as_f64)
                .or_else(|| match role {
                    "cpu" => sample.get("temp").and_then(Value::as_f64),
                    _ => gpu_temp,
                })
                .filter(|temp| (0.0..=150.0).contains(temp))
                .or_else(|| {
                    data.get(&format!("dell_temp_{role}"))
                        .and_then(Value::as_f64)
                });
            fan.sensor(rpm, temp);
        }
    }

    fn load(&self, data: &Map<String, Value>) {
        self.loading.set(true);
        *self.data.borrow_mut() = data
            .iter()
            .filter(|(key, _)| key.starts_with("dell_"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let locked = |key| contains(data, "dell_locked", key) || contains(data, "locked", key);
        self.previous_boosts.set([0; 2]);
        let profile = data.get("dell_profile").and_then(Value::as_str);
        *self.profile.borrow_mut() = profile.map(str::to_owned);
        self.g_mode.set_active(profile == Some("performance"));
        let supports_g = data.get("dell_profile_choices").is_none()
            || ["balanced", "performance"]
                .iter()
                .all(|mode| contains(data, "dell_profile_choices", mode));
        let thermal_locked = data.get("dell_linked").and_then(Value::as_bool) == Some(true)
            && locked("dell_thermal");
        self.g_mode.set_sensitive(
            profile.is_some() && !locked("dell_profile") && supports_g && !thermal_locked,
        );

        for ((fan, key), role) in self.fans.iter().zip(FAN_BOOSTS).zip(["cpu", "gpu"]) {
            let boost = data
                .get(*key)
                .and_then(Value::as_i64)
                .filter(|b| (0..=255).contains(b));
            fan.number.field.set_value(boost.unwrap_or(0) as f64);
            fan.number.set_enabled(boost.is_some() && !locked(key));
            let max = data
                .get(&format!("{key}_max"))
                .and_then(Value::as_i64)
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into());
            fan.number.row.set_tooltip_text(Some(&format!(
                "{} {max} RPM",
                tr("额定最高转速", "Rated maximum")
            )));
            fan.sensor(
                data.get(&format!("{key}_rpm")).and_then(Value::as_f64),
                data.get(&format!("dell_temp_{role}"))
                    .and_then(Value::as_f64),
            );
        }
        let can_boost = self.fans.iter().any(|fan| fan.number.field.get_sensitive());
        self.clear.set_sensitive(can_boost);
        self.full.set_sensitive(can_boost);

        let limit = data
            .get("dell_brightness_max")
            .and_then(Value::as_i64)
            .unwrap_or(2)
            .clamp(0, 2);
        let brightness = (0..=limit)
            .map(|n| (json!(n), brightness_label(n).to_owned()))
            .collect();
        let timeouts = [5, 10, 15, 30, 60, 300, 900]
            .map(|n| (json!(n), duration_label(n)))
            .to_vec();
        for (choice, key, mut options) in [
            (&self.brightness, "dell_brightness", brightness),
            (&self.timeout, "dell_timeout", timeouts),
        ] {
            if let Some(allowed) = data
                .get(&format!("{key}_choices"))
                .and_then(Value::as_array)
            {
                options.retain(|(value, _)| allowed.contains(value));
            }
            let available = if let Some(current) = data.get(key)
                && options.iter().any(|(value, _)| json_eq(value, current))
                && choice
                    .options()
                    .iter()
                    .eq(options.iter().map(|(value, _)| value))
            {
                choice.select(current);
                true
            } else {
                choice.populate(options, data.get(key))
            };
            choice.row.set_sensitive(available && !locked(key));
        }
        for (row, key) in self.triggers.iter().zip(TRIGGERS) {
            let active = data.get(key).and_then(Value::as_bool);
            row.set_active(active.unwrap_or(false));
            row.set_sensitive(active.is_some() && !locked(key));
        }

        let available = data
            .get("dell_rgb_available")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let known = if available
            && data
                .get("dell_rgb_known")
                .and_then(Value::as_bool)
                .unwrap_or(true)
        {
            data.get("dell_rgb").and_then(RgbProgram::from_value)
        } else {
            None
        };
        let initial = available && known.is_none();
        let keep_draft = self.initial_draft.replace(initial) && initial;
        let keep_zone = keep_draft || (known.is_some() && *self.saved_program.borrow() == known);
        let keep_editor =
            keep_zone && (keep_draft || known.as_ref() == Some(&*self.program.borrow()));
        if !keep_editor {
            self.generation.set(self.generation.get().wrapping_add(1));
        }
        self.known.set(known.is_some());
        *self.saved_program.borrow_mut() = known.clone();
        if !keep_draft {
            *self.program.borrow_mut() = known.unwrap_or_default();
        }
        self.editor.set_visible(available);
        self.editor.set_sensitive(!locked("dell_rgb"));
        self.initialize.set_visible(initial);
        self.resend.set_visible(self.known.get());
        self.rgb_card.set_description(Some(if self.known.get() {
            tr(
                "修改后请应用设置。可重新发送已记录的灯效。",
                "Apply your changes or resend the saved lighting.",
            )
        } else if initial {
            tr(
                "首次使用请确认初始灯效。",
                "Confirm the initial lighting to finish setup.",
            )
        } else {
            tr(
                "四区灯效需要 Dell G15 5511 的 AW-ELC 控制器。",
                "Four-zone lighting requires the AW-ELC controller on the Dell G15 5511.",
            )
        }));

        let mut cooling = Vec::new();
        let mut keyboard = Vec::new();
        for warning in data
            .get("dell_warnings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let warning = message(warning);
            if available
                && [
                    "系统键盘背光当前为零",
                    "The keyboard backlight is off",
                    "Backlight is off.",
                ]
                .iter()
                .any(|prefix| warning.starts_with(prefix))
            {
                continue;
            }
            let lower = warning.to_lowercase();
            if [
                "风扇",
                "热管理",
                "散热",
                "温控",
                "fan",
                "thermal",
                "cooling",
                "alienware-wmi",
                "alienware_wmi",
                "dell-pc",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
            {
                cooling.push(warning);
            } else {
                keyboard.push(warning);
            }
        }
        for (label, messages) in [
            (&self.cooling_message, cooling),
            (&self.keyboard_message, keyboard),
        ] {
            label.set_label(&messages.join("\n"));
            label.set_visible(!messages.is_empty());
        }
        if keep_editor {
            self.update_status();
        } else {
            self.show_zone(if keep_zone { self.selected.get() } else { 0 });
        }
        self.loading.set(false);
    }

    fn show_zone(&self, index: usize) {
        let loading = self.loading.replace(true);
        self.selected.set(index);
        {
            let program = self.program.borrow();
            let zone = &program.zones[index];
            self.effect.select(&json!(zone.effect));
            self.duration.set_value(zone.duration as f64);
            self.intensity
                .field
                .set_value(f64::from(program.brightness));
        }
        self.loading.set(loading);
        self.paint();
    }

    fn edit_effect(&self) {
        if self.loading.get() || !self.editor.is_sensitive() {
            return;
        }
        let effect = self.effect.value();
        let Some(effect) = effect.as_ref().and_then(Value::as_str) else {
            return;
        };
        {
            let mut program = self.program.borrow_mut();
            let zone = &mut program.zones[self.selected.get()];
            if zone.effect == effect {
                return;
            }
            zone.effect = effect.into();
        }
        self.paint();
        (self.on_edited)();
    }

    fn choose_color(self: &Rc<Self>, button: &gtk::Button, secondary: bool) {
        let Some(window) = button.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let index = self.selected.get();
        let generation = self.generation.get();
        let color = {
            let program = self.program.borrow();
            let zone = &program.zones[index];
            gdk::RGBA::parse(if secondary { &zone.color2 } else { &zone.color }).ok()
        };
        let dialog = gtk::ColorDialog::builder()
            .title(tr("选择灯区颜色", "Choose a zone color"))
            .with_alpha(false)
            .modal(true)
            .build();
        let weak = Rc::downgrade(self);
        dialog.choose_rgba(
            Some(&window),
            color.as_ref(),
            gtk::gio::Cancellable::NONE,
            move |result| {
                let (Ok(color), Some(page)) = (result, weak.upgrade()) else {
                    return;
                };
                if page.generation.get() != generation || !page.editor.is_sensitive() {
                    return;
                }
                let [r, g, b] =
                    [color.red(), color.green(), color.blue()].map(|v| (v * 255.).round() as u8);
                let hex = format!("#{r:02X}{g:02X}{b:02X}");
                {
                    let mut program = page.program.borrow_mut();
                    let zone = &mut program.zones[index];
                    if secondary {
                        zone.color2 = hex;
                    } else {
                        zone.color = hex;
                    }
                }
                page.paint();
                (page.on_edited)();
            },
        );
    }

    fn paint(&self) {
        let program = self.program.borrow();
        let index = self.selected.get();
        self.preview.set_program(&program, index);
        let (zh, en) = ZONE_NAMES[index];
        let title = tr(zh, en);
        if self.zone_settings.title() != title {
            self.zone_settings.set_title(title);
        }
        let zone = &program.zones[index];
        self.primary.set(&zone.color, tr("主色", "Main color"));
        self.primary
            .button
            .set_sensitive(!matches!(zone.effect.as_str(), "spectrum" | "off"));
        self.secondary
            .set(&zone.color2, tr("渐变目标色", "Second color"));
        self.secondary_row.set_visible(zone.effect == "morph");
        self.secondary.button.set_visible(zone.effect == "morph");
        self.duration
            .set_sensitive(!matches!(zone.effect.as_str(), "static" | "off"));
        self.effect.row.set_subtitle(match zone.effect.as_str() {
            "wave" => tr("按四个灯区的主色依次变换。四区使用相同颜色时，亮区会从左向右移动。",
                "Cycle through the four main colors. If the colors match, light moves from left to right."),
            "spectrum" => tr("按控制器内置的六种颜色循环。", "Cycle through the six built-in colors."),
            "morph" => tr("在主色和目标色之间过渡。", "Fade between the two colors."),
            _ => "",
        });
        drop(program);
        self.update_status();
    }

    fn edited(&self) {
        self.update_status();
        (self.on_edited)();
    }

    fn update_status(&self) {
        if !self.editor.is_visible() {
            self.status.set_css_classes(&["caption", "dim-label"]);
            self.status
                .set_label(tr("未检测到控制器", "No controller found"));
            return;
        }
        let pending = self.has_changes();
        let data = self.data.borrow();
        let current = data.get("dell_brightness").and_then(Value::as_i64);
        let target = self.brightness.value().and_then(|v| v.as_i64());
        let off = target.or(current) == Some(0);
        let notice = off || current == Some(0);
        let can_enable = off
            && self.brightness.row.get_sensitive()
            && self
                .brightness
                .options()
                .iter()
                .any(|v| v.as_i64().is_some_and(|n| n > 0));
        self.backlight_notice.set_visible(notice);
        self.enable_backlight.set_visible(can_enable);
        if notice {
            if off {
                self.backlight_row.set_title(if current == Some(0) {
                    tr("键盘背光已关闭", "Backlight off")
                } else {
                    tr("键盘背光将关闭", "Backlight will turn off")
                });
                self.backlight_row.set_subtitle(if can_enable {
                    tr(
                        "请开启背光并应用设置，键盘才能显示灯效。",
                        "Turn on the backlight and apply your changes to see the effects.",
                    )
                } else {
                    tr(
                        "开启键盘背光后才能看到灯效。",
                        "Turn on the backlight to see the effects.",
                    )
                });
            } else {
                self.backlight_row.set_title(&format!(
                    "{} {}",
                    tr("已选择", "Selected"),
                    brightness_label(target.unwrap_or_default())
                ));
                self.backlight_row.set_subtitle(if self.known.get() {
                    tr(
                        "请应用设置以开启键盘背光。",
                        "Apply changes to turn on the backlight.",
                    )
                } else {
                    tr(
                        "请先应用并保留背光设置，再单独确认初始灯效。",
                        "Apply and keep the backlight setting before setting up lighting.",
                    )
                });
            }
        }
        let enabled =
            !pending && !contains(&data, "dell_locked", "dell_rgb") && self.editor.get_sensitive();
        self.initialize
            .set_sensitive(self.initial_draft.get() && enabled);
        self.resend.set_sensitive(self.known.get() && enabled);
        let hint = pending.then_some(tr(
            "请先应用或撤销其他更改。",
            "Apply or undo your other changes first.",
        ));
        if self.initialize.tooltip_text().as_deref() != hint {
            self.initialize.set_tooltip_text(hint);
        }
        let resend_hint = hint.or(Some(tr(
            "将已记录的四区灯效再次发送到键盘。",
            "Send the saved colors and effects to the keyboard again.",
        )));
        if self.resend.tooltip_text().as_deref() != resend_hint {
            self.resend.set_tooltip_text(resend_hint);
        }
        let dark = self.program.borrow().brightness == 0;
        let style = if dark || off { "warning" } else { "accent" };
        if !self.status.has_css_class(style) {
            self.status.set_css_classes(&["caption", style]);
        }
        let label = if dark {
            tr("灯效亮度为零", "Brightness is zero")
        } else if off {
            tr("仅预览", "Preview only")
        } else if !self.known.get() {
            tr("首次预览", "First preview")
        } else if pending {
            tr("待应用", "Pending")
        } else {
            tr("已记录", "Saved")
        };
        if self.status.text() != label {
            self.status.set_label(label);
        }
    }

    fn rgb_changed(&self) -> bool {
        self.editor.get_sensitive()
            && self
                .saved_program
                .borrow()
                .as_ref()
                .is_some_and(|saved| saved != &*self.program.borrow())
    }

    fn has_changes(&self) -> bool {
        self.rgb_changed() || !self.control_changes().is_empty()
    }

    fn changes(&self) -> Map<String, Value> {
        let mut patch = self.control_changes();
        if self.rgb_changed() {
            patch.insert("dell_rgb".into(), self.program.borrow().to_value());
        }
        patch
    }

    fn control_changes(&self) -> Map<String, Value> {
        let data = self.data.borrow();
        let mut patch = Map::new();
        let mut check = |key: &str, value: Value, include_unchanged: bool| {
            if data
                .get(key)
                .is_some_and(|old| include_unchanged || !json_eq(old, &value))
            {
                patch.insert(key.into(), value);
            }
        };
        let mut profile_changed = false;
        if self.g_mode.get_sensitive()
            && let Some(profile) = self.profile.borrow().as_ref()
        {
            profile_changed = data.get("dell_profile").and_then(Value::as_str) != Some(profile);
            check("dell_profile", json!(profile), false);
        }
        for (&key, fan) in FAN_BOOSTS.iter().zip(&self.fans) {
            if fan.number.field.get_sensitive() {
                check(key, json!(fan.number.field.value_as_int()), profile_changed);
            }
        }
        for (key, choice) in [
            ("dell_brightness", &self.brightness),
            ("dell_timeout", &self.timeout),
        ] {
            if choice.row.get_sensitive()
                && let Some(value) = choice.value()
            {
                check(key, value, false);
            }
        }
        for (key, row) in TRIGGERS.into_iter().zip(&self.triggers) {
            if row.get_sensitive() {
                check(key, json!(row.is_active()), false);
            }
        }
        patch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_presets_are_above_zone_settings() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            fn find_group(widget: &gtk::Widget, title: &str) -> Option<adw::PreferencesGroup> {
                if let Ok(group) = widget.clone().downcast::<adw::PreferencesGroup>()
                    && group.title() == title
                {
                    return Some(group);
                }
                let mut child = widget.first_child();
                while let Some(current) = child {
                    if let Some(group) = find_group(&current, title) {
                        return Some(group);
                    }
                    child = current.next_sibling();
                }
                None
            }
            for width in [340, 640, 940] {
                let page = DellPages::new(|| {}, |_, _| {}, |_| {});
                let data = json!({"dell_rgb_available": true, "dell_rgb_known": true,
                    "dell_brightness": 1, "dell_brightness_max": 1,
                    "dell_rgb": RgbProgram::default().to_value()});
                page.load(data.as_object().unwrap());
                let window = gtk::Window::builder()
                    .child(&page.lighting_root)
                    .default_width(width)
                    .default_height(760)
                    .build();
                window.present();
                let main = glib::MainLoop::new(None, false);
                let quit = main.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                    quit.quit()
                });
                main.run();
                let preset = find_group(
                    page.lighting_root.upcast_ref(),
                    tr("预设配色", "Color presets"),
                )
                .unwrap();
                let zone = &page.controls.zone_settings;
                assert_eq!(preset.parent(), zone.parent());
                let position = preset.compute_bounds(&window).unwrap();
                let below = zone.compute_bounds(&window).unwrap();
                assert!(position.y() + position.height() <= below.y() + 1.);
                assert!(
                    position.x() >= 0. && position.x() + position.width() <= window.width() as f32
                );
                fn find_button(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
                    if let Ok(button) = widget.clone().downcast::<gtk::Button>()
                        && button.tooltip_text().as_deref() == Some(label)
                    {
                        return Some(button);
                    }
                    let mut child = widget.first_child();
                    while let Some(current) = child {
                        if let Some(button) = find_button(&current, label) {
                            return Some(button);
                        }
                        child = current.next_sibling();
                    }
                    None
                }
                let (zh, en, colors) = PRESETS[1];
                find_button(preset.upcast_ref(), tr(zh, en))
                    .unwrap()
                    .emit_clicked();
                assert_eq!(
                    page.controls
                        .program
                        .borrow()
                        .zones
                        .each_ref()
                        .map(|zone| zone.color.as_str()),
                    colors
                );
                if let Some(dir) = std::env::var_os("COREPILOT_PRESET_CAPTURE_DIR") {
                    let adjustment = page.lighting_root.vadjustment();
                    adjustment.set_value((adjustment.value() + position.y() as f64 - 80.).max(0.));
                    let wait = glib::MainLoop::new(None, false);
                    let quit = wait.clone();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(100),
                        move || quit.quit(),
                    );
                    wait.run();
                    let snapshot = gtk::Snapshot::new();
                    let bounds = gtk::graphene::Rect::new(
                        0.,
                        0.,
                        window.width() as f32,
                        window.height() as f32,
                    );
                    snapshot.append_color(&gdk::RGBA::WHITE, &bounds);
                    window.snapshot_child(&page.lighting_root, &snapshot);
                    window
                        .renderer()
                        .unwrap()
                        .render_texture(&snapshot.to_node().unwrap(), Some(&bounds))
                        .save_to_png(
                            std::path::PathBuf::from(dir).join(format!("preset-{width}.png")),
                        )
                        .unwrap();
                }
                window.close();
            }
        });
    }

    #[test]
    #[ignore = "local rendering performance measurement, requires a GTK display"]
    fn measure_lighting_page_rendering() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            for width in [340, 640, 940] {
                let page = DellPages::new(|| {}, |_, _| {}, |_| {});
                let mut program = RgbProgram::default();
                for (zone, effect) in program
                    .zones
                    .iter_mut()
                    .zip(["static", "morph", "spectrum", "off"])
                {
                    zone.effect = effect.into();
                }
                let settings = json!({
                    "dell_rgb_available": true, "dell_rgb_known": true,
                    "dell_brightness": 1, "dell_brightness_max": 1,
                    "dell_rgb": program.to_value()
                });
                page.load(settings.as_object().unwrap());
                page.controls.show_zone(1);
                let window = gtk::Window::builder()
                    .child(&page.lighting_root)
                    .default_width(width)
                    .default_height(760)
                    .build();
                window.present();
                let main = glib::MainLoop::new(None, false);
                let quit = main.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(160), move || {
                    quit.quit()
                });
                main.run();
                assert_eq!(window.width(), width);
                let renderer = window.renderer().unwrap();
                let page_bounds =
                    gtk::graphene::Rect::new(0., 0., width as f32, window.height() as f32);
                let preview_bounds = page.controls.preview.root.compute_bounds(&window).unwrap();
                let background = if adw::StyleManager::default().is_dark() {
                    gdk::RGBA::BLACK
                } else {
                    gdk::RGBA::WHITE
                };
                let render = |scale: f32, bounds: gtk::graphene::Rect, capture: bool| {
                    let snapshot = gtk::Snapshot::new();
                    snapshot.scale(scale, scale);
                    if capture {
                        snapshot.append_color(&background, &page_bounds);
                    }
                    window.snapshot_child(&page.lighting_root, &snapshot);
                    let target = gtk::graphene::Rect::new(
                        bounds.x() * scale,
                        bounds.y() * scale,
                        bounds.width() * scale,
                        bounds.height() * scale,
                    );
                    renderer.render_texture(&snapshot.to_node().unwrap(), Some(&target))
                };
                if let Some(dir) = std::env::var_os("COREPILOT_LIGHTING_CAPTURE_DIR") {
                    render(1., page_bounds, true)
                        .save_to_png(
                            std::path::PathBuf::from(dir).join(format!("lighting-{width}.png")),
                        )
                        .unwrap();
                }
                for (scale, area, bounds) in [
                    (1., "page", page_bounds),
                    (2., "preview", preview_bounds),
                    (2., "page", page_bounds),
                ] {
                    let mut times = Vec::new();
                    for frame in 0..120 {
                        let start = std::time::Instant::now();
                        program.brightness = 30 + frame % 70;
                        page.controls.preview.set_colors(&program);
                        std::hint::black_box(render(scale, bounds, false));
                        times.push(start.elapsed().as_secs_f64() * 1000.);
                    }
                    times.sort_by(f64::total_cmp);
                    eprintln!(
                        "{width}×{}, {scale}x {area}: {:.3} ms median, {:.3} ms p95",
                        window.height(),
                        times[60],
                        times[113],
                    );
                }
                let adjustment = page.lighting_root.vadjustment();
                let distance = (adjustment.upper() - adjustment.page_size()).max(0.);
                assert!(
                    distance > 0.,
                    "the screenshot viewport must allow scrolling"
                );
                let starts = Rc::new(Cell::new(None));
                let durations = Rc::new(RefCell::new(Vec::new()));
                let clock = window.frame_clock().unwrap();
                let begin = starts.clone();
                let before =
                    clock.connect_before_paint(move |_| begin.set(Some(std::time::Instant::now())));
                let recorded = durations.clone();
                let presented = Rc::new(RefCell::new(Vec::new()));
                let frames = presented.clone();
                let after = clock.connect_after_paint(move |clock| {
                    if let Some(timings) = clock.current_timings() {
                        frames.borrow_mut().push(timings);
                    }
                    if let Some(start) = starts.take() {
                        recorded
                            .borrow_mut()
                            .push(start.elapsed().as_secs_f64() * 1000.);
                    }
                });
                let scroll = glib::MainLoop::new(None, false);
                let complete = scroll.clone();
                let frame = Cell::new(0);
                let tick = window.add_tick_callback(move |_, _| {
                    let index = frame.get();
                    adjustment
                        .set_value(distance * f64::from(24 - (index % 48 - 24i32).abs()) / 24.);
                    frame.set(index + 1);
                    if index == 48 {
                        complete.quit();
                    }
                    glib::ControlFlow::Continue
                });
                let timeout = scroll.clone();
                let timed_out = Rc::new(Cell::new(false));
                let expired = timed_out.clone();
                let timeout =
                    glib::timeout_add_local_once(std::time::Duration::from_secs(5), move || {
                        expired.set(true);
                        timeout.quit();
                    });
                scroll.run();
                tick.remove();
                clock.disconnect(before);
                clock.disconnect(after);
                let flush = glib::MainLoop::new(None, false);
                let quit = flush.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
                    quit.quit()
                });
                flush.run();
                if !timed_out.get() {
                    timeout.remove();
                }
                let mut times = durations.borrow_mut();
                assert!(times.len() >= 32, "too few scroll frames");
                times.sort_by(f64::total_cmp);
                eprintln!(
                    "{width}px scroll, {} frames: {:.3} ms median, {:.3} ms p95 for GTK paint",
                    times.len(),
                    times[times.len() / 2],
                    times[(times.len() * 95).div_ceil(100) - 1]
                );
                let mut stamps: Vec<i64> = presented
                    .borrow()
                    .iter()
                    .filter(|t| t.is_complete())
                    .map(|t| t.presentation_time())
                    .filter(|&time| time > 0)
                    .collect();
                stamps.sort_unstable();
                stamps.dedup();
                if stamps.len() > 2 {
                    let fps = (stamps.len() - 1) as f64 * 1_000_000.
                        / (stamps.last().unwrap() - stamps[0]) as f64;
                    let mut gaps: Vec<f64> = stamps
                        .windows(2)
                        .map(|pair| (pair[1] - pair[0]) as f64 / 1000.)
                        .collect();
                    gaps.sort_by(f64::total_cmp);
                    eprintln!(
                        "{width}px presented {} frames: {:.2} FPS, {:.3} ms p95, {:.3} ms p99, {:.3} ms max",
                        stamps.len(),
                        fps,
                        gaps[(gaps.len() * 95).div_ceil(100) - 1],
                        gaps[(gaps.len() * 99).div_ceil(100) - 1],
                        gaps[gaps.len() - 1]
                    );
                } else {
                    eprintln!("{width}px presentation timestamps unavailable");
                }
                window.close();
            }
        });
    }

    #[test]
    #[ignore = "local editor performance measurement, requires a GTK display"]
    fn measure_keyboard_editor() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let page = DellPages::new(|| {}, |_, _| {}, |_| {});
            let mut program = RgbProgram::default();
            program.zones[0].effect = "morph".into();
            let settings = json!({
                "dell_rgb_available": true, "dell_rgb_known": true,
                "dell_brightness": 1, "dell_brightness_max": 1,
                "dell_rgb": program.to_value()
            });
            page.load(settings.as_object().unwrap());
            let c = &page.controls;
            let started = std::time::Instant::now();
            for n in 0..4000 {
                c.duration.set_value(f64::from(500 + n % 500));
            }
            println!(
                "Duration edits: {:.1} µs/edit",
                started.elapsed().as_secs_f64() * 1e6 / 4000.
            );
        });
    }

    #[test]
    fn restoration_dell_controls() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            let first = Rc::new(RefCell::new(Vec::new()));
            let resent = Rc::new(RefCell::new(Vec::new()));
            let page = DellPages::new(|| {}, |_, _| {}, {
                let first = first.clone();
                move |value| first.borrow_mut().push(value)
            });
            page.set_on_resend_rgb({
                let resent = resent.clone();
                move |value| resent.borrow_mut().push(value)
            });
            let c = &page.controls;
            let mut snapshot = json!({
            "dell_profile": "balanced", "dell_profile_choices": ["balanced", "performance"],
            "dell_fan_cpu": 18, "dell_fan_gpu": 25, "dell_brightness": 0, "dell_brightness_max": 1,
            "dell_timeout": 30, "dell_trigger_keyboard": false, "dell_trigger_touchpad": true,
            "dell_rgb_available": true, "dell_rgb_known": false,
        })
        .as_object()
        .unwrap()
        .clone();
            page.cooling_root.set_sensitive(false);
            page.lighting_root.set_sensitive(false);
            page.load(&snapshot);
            assert!(c.full.get_sensitive());
            assert!(!c.full.is_sensitive());
            assert!(c.initialize.get_sensitive());
            page.cooling_root.set_sensitive(true);
            page.lighting_root.set_sensitive(true);
            assert!(c.full.is_sensitive());
            assert!(c.initialize.is_sensitive());
            assert!(page.changes().is_empty());
            assert!(c.initialize.is_visible());
            c.g_mode.set_active(true);
            assert_eq!(
                json!(page.changes()),
                json!({
                    "dell_profile": "performance", "dell_fan_cpu": 100, "dell_fan_gpu": 100,
                })
            );
            c.g_mode.set_active(false);
            assert!(page.changes().is_empty());
            c.show_zone(3);
            c.effect.select(&json!("morph"));
            c.duration.set_value(725.);
            c.intensity.field.set_value(45.);
            assert!(c.secondary.button.is_visible());
            assert!(page.changes().is_empty());
            c.enable_backlight.emit_clicked();
            assert_eq!(json!(page.changes()), json!({"dell_brightness": 1}));
            assert!(!c.initialize.is_sensitive());
            snapshot.insert("dell_brightness".into(), json!(1));
            page.load(&snapshot);
            assert_eq!(c.selected.get(), 3);
            assert_eq!(c.duration.value_as_int(), 725);
            c.initialize.emit_clicked();
            let rgb = first.borrow()[0].clone();
            assert_eq!(rgb["zones"][3]["effect"], "morph");
            assert!(validate_rgb(&rgb).is_ok());

            snapshot.insert("dell_rgb_known".into(), json!(true));
            snapshot.insert("dell_rgb".into(), rgb.clone());
            page.lighting_root.set_sensitive(false);
            page.load(&snapshot);
            assert!(c.resend.get_sensitive());
            page.lighting_root.set_sensitive(true);
            c.resend.emit_clicked();
            assert_eq!(&*resent.borrow(), &[rgb]);
            c.show_zone(3);
            let generation = c.generation.get();
            let choices = c.brightness.row.model();
            page.load(&snapshot);
            assert_eq!(c.selected.get(), 3);
            assert_eq!(c.generation.get(), generation);
            assert_eq!(c.brightness.row.model(), choices);
            assert!(!page.has_changes());
            c.intensity.field.set_value(60.);
            assert!(page.has_changes());
            assert_eq!(page.changes()["dell_rgb"]["brightness"], 60);
            page.load(&snapshot);
            assert_eq!(c.intensity.field.value_as_int(), 45);
            assert!(!page.has_changes());
            c.copy_zone.emit_clicked();
            assert_eq!(page.changes()["dell_rgb"]["zones"][0]["duration"], 725);
            assert!(!c.resend.is_sensitive());
            assert!(corepilot_hw::dell::validate(&page.changes()).is_ok());

            let sample = json!({"temp": 73, "gpu": 65});
            let devices =
                json!({"fans": [{"name": "CPU Fan", "rpm": 2350}, {"name": "GPU Fan", "rpm": 0}]});
            page.update_sensors(sample.as_object().unwrap(), devices.as_object().unwrap());
            assert_eq!(c.fans[0].number.row.subtitle().unwrap(), "2350 RPM   73 °C");
            assert_eq!(c.fans[1].number.row.subtitle().unwrap(), "0 RPM   65 °C");
            let mut devices = devices.as_object().unwrap().clone();
            devices.insert(
                "gpus".into(),
                json!([
                    {"vendor": "Intel", "temp": 65},
                    {"vendor": "NVIDIA", "temp": 47},
                ]),
            );
            page.update_sensors(sample.as_object().unwrap(), &devices);
            assert_eq!(c.fans[1].number.row.subtitle().unwrap(), "0 RPM   47 °C");
        });
    }
}
