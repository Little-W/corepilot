// SPDX-License-Identifier: GPL-3.0-only
//! Cairo drawing and frame-clock animation for the Dell previews.

use super::{RgbProgram, ZONE_NAMES};
use corepilot_client::i18n::tr;
use gtk4::{self as gtk, cairo, gdk, glib, prelude::*, subclass::prelude::*};
use libadwaita::{self as adw, prelude::*};
use std::{
    cell::{Cell, RefCell},
    f64::consts::{FRAC_PI_2, PI, TAU},
    rc::Rc,
};

const MAIN: f64 = 14.50;
const PAD: f64 = 14.63;
const PITCH: f64 = 0.88;
const SPAN: f64 = PAD + 4.0 * PITCH;
const SPLITS: [f64; 5] = [0.0, MAIN / 3.0, 2.0 * MAIN / 3.0, PAD, SPAN];

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct KeyboardArea;

    #[glib::object_subclass]
    impl ObjectSubclass for KeyboardArea {
        const NAME: &'static str = "CorePilotKeyboardArea";
        type Type = super::KeyboardArea;
        type ParentType = gtk::DrawingArea;
    }

    impl ObjectImpl for KeyboardArea {}

    impl WidgetImpl for KeyboardArea {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, width: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Vertical && width > 0 {
                let height =
                    (8 + (f64::from(width) * 0.35).round_ties_even() as i32).clamp(205, 342);
                (height, height, -1, -1)
            } else {
                self.parent_measure(orientation, width)
            }
        }
    }

    impl DrawingAreaImpl for KeyboardArea {}
}

glib::wrapper! {
    pub struct KeyboardArea(ObjectSubclass<imp::KeyboardArea>)
        @extends gtk::DrawingArea, gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

type Rgb = [u8; 3];
type Rect = [f64; 4];

pub(super) fn rgb(value: &str) -> Rgb {
    let number = u32::from_str_radix(value.trim_start_matches('#'), 16).unwrap_or(0);
    [(number >> 16) as u8, (number >> 8) as u8, number as u8]
}

fn paint_color(cr: &cairo::Context, color: Rgb) {
    let [r, g, b] = color.map(|value| f64::from(value) / 255.0);
    cr.set_source_rgb(r, g, b);
}

#[derive(Clone, Debug, PartialEq)]
struct Frame {
    effect: String,
    duration: i64,
    colors: Vec<Rgb>,
}

fn frames(program: &RgbProgram) -> [Frame; 4] {
    let palette = program.zones.each_ref().map(|zone| rgb(&zone.color));
    let wave = if palette.iter().all(|&c| c == palette[0]) {
        [palette[0], [0; 3], [0; 3], [0; 3]]
    } else {
        palette
    };
    std::array::from_fn(|i| {
        let zone = &program.zones[i];
        let colors = match zone.effect.as_str() {
            "off" => vec![[0; 3]],
            "pulse" | "flash" => vec![palette[i], [0; 3]],
            "morph" => vec![palette[i], rgb(&zone.color2)],
            "spectrum" => [
                "#ff1840", "#ff9d00", "#42ed66", "#00ccff", "#4850ff", "#d034ff",
            ]
            .map(rgb)
            .to_vec(),
            "wave" => (0..4).map(|step| wave[(4 + i - step) % 4]).collect(),
            _ => vec![palette[i]],
        };
        Frame {
            effect: zone.effect.clone(),
            duration: zone.duration,
            colors,
        }
    })
}

impl Frame {
    fn color(&self, elapsed: i64, brightness: i32) -> Rgb {
        let step = (elapsed / self.duration) as usize;
        let phase = (elapsed % self.duration) as f64 / self.duration as f64;
        let count = self.colors.len();
        let (a, b, weight) = match self.effect.as_str() {
            "pulse" => (
                self.colors[0],
                self.colors[1],
                (1.0 - (TAU * phase).cos()) / 2.0,
            ),
            "flash" => (self.colors[step % count], [0; 3], 0.0),
            _ => (
                self.colors[step % count],
                self.colors[(step + 1) % count],
                phase,
            ),
        };
        std::array::from_fn(|i| {
            let a = f64::from(a[i]);
            ((a + weight * (f64::from(b[i]) - a)) * f64::from(brightness) / 100.0).round_ties_even()
                as u8
        })
    }
}

struct Key {
    name: &'static str,
    rect: Rect,
    zone: usize,
}

fn deck(width: f64, height: f64) -> (f64, f64, f64, f64) {
    let margin = (width * 0.016).round_ties_even().max(9.0);
    let top = (height * 0.078).round_ties_even();
    (
        margin,
        top,
        (width - 2.0 * margin) / SPAN,
        (height - top - 15.0) / 5.83,
    )
}

fn layout(width: i32, height: i32) -> Vec<Key> {
    let (margin, top, ux, uy) = deck(f64::from(width), f64::from(height));
    let half = (ux.min(uy) * 0.112).round_ties_even().max(3.0) / 2.0;
    let mut keys = Vec::with_capacity(105);
    let mut key = |name, x: f64, y: f64, w: f64, h: f64| {
        let zone = SPLITS[1..]
            .iter()
            .position(|edge| x + w / 2.0 < *edge)
            .unwrap_or(3);
        let left = (margin + x * ux + half).round_ties_even();
        let right = (margin + (x + w) * ux - half).round_ties_even();
        let upper = (top + y * uy + half).round_ties_even();
        let lower = (top + (y + h) * uy - half).round_ties_even();
        keys.push(Key {
            name,
            rect: [left, upper, right - left, lower - upper],
            zone,
        });
    };
    key("Esc", 0.0, 0.0, 1.08, 0.71);
    for (i, name) in [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    ]
    .into_iter()
    .enumerate()
    {
        key(name, 1.08 + i as f64 * 0.94, 0.0, 0.94, 0.71);
    }
    key("Insert", 12.36, 0.0, 0.94, 0.71);
    key("Delete", 13.3, 0.0, 1.2, 0.71);
    for (i, name) in ["Calc", "CE", "±", "Power"].into_iter().enumerate() {
        key(name, PAD + i as f64 * PITCH, 0.0, PITCH, 0.71);
    }
    let rows: &[&[(&str, f64)]] = &[
        &[
            ("`", 0.82),
            ("1", 1.0),
            ("2", 1.0),
            ("3", 1.0),
            ("4", 1.0),
            ("5", 1.0),
            ("6", 1.0),
            ("7", 1.0),
            ("8", 1.0),
            ("9", 1.0),
            ("0", 1.0),
            ("-", 1.0),
            ("=", 1.0),
            ("Backspace", 1.68),
        ],
        &[
            ("Tab", 1.28),
            ("Q", 1.0),
            ("W", 1.0),
            ("E", 1.0),
            ("R", 1.0),
            ("T", 1.0),
            ("Y", 1.0),
            ("U", 1.0),
            ("I", 1.0),
            ("O", 1.0),
            ("P", 1.0),
            ("[", 1.0),
            ("]", 1.0),
            ("\\", 1.22),
        ],
        &[
            ("Caps", 1.5),
            ("A", 1.0),
            ("S", 1.0),
            ("D", 1.0),
            ("F", 1.0),
            ("G", 1.0),
            ("H", 1.0),
            ("J", 1.0),
            ("K", 1.0),
            ("L", 1.0),
            (";", 1.0),
            ("'", 1.0),
            ("Enter", 2.0),
        ],
        &[
            ("Shift", 2.0),
            ("Z", 1.0),
            ("X", 1.0),
            ("C", 1.0),
            ("V", 1.0),
            ("B", 1.0),
            ("N", 1.0),
            ("M", 1.0),
            (",", 1.0),
            (".", 1.0),
            ("/", 1.0),
            ("Shift", 2.5),
        ],
        &[
            ("Ctrl", 1.0),
            ("Fn", 1.0),
            ("Win", 1.0),
            ("Alt", 1.0),
            ("Space", 5.1),
            ("Alt", 1.0),
            ("Ctrl", 1.0),
        ],
    ];
    for (i, row) in rows.iter().enumerate() {
        let mut x = 0.0;
        for &(name, w) in *row {
            key(name, x, 0.76 + i as f64, w, if i == 4 { 1.07 } else { 1.0 });
            x += w;
        }
    }
    let arrow_pitch = (MAIN - 11.1) / 3.0;
    for (i, row) in [["Pg Up", "↑", "Pg Dn"], ["←", "↓", "→"]]
        .iter()
        .enumerate()
    {
        for (j, name) in row.iter().enumerate() {
            key(
                name,
                11.1 + j as f64 * arrow_pitch,
                4.76 + i as f64 * 0.535,
                arrow_pitch,
                0.535,
            );
        }
    }
    let pad_rows: &[&[&str]] = &[
        &["Num", "/", "*", "−"],
        &["7", "8", "9"],
        &["4", "5", "6"],
        &["1", "2", "3"],
    ];
    for (i, row) in pad_rows.iter().enumerate() {
        for (j, name) in row.iter().enumerate() {
            key(name, PAD + j as f64 * PITCH, 0.76 + i as f64, PITCH, 1.0);
        }
    }
    key("+", PAD + 3.0 * PITCH, 1.76, PITCH, 2.0);
    key("Enter", PAD + 3.0 * PITCH, 3.76, PITCH, 2.07);
    key("0", PAD, 4.76, 2.0 * PITCH, 1.07);
    key(".", PAD + 2.0 * PITCH, 4.76, PITCH, 1.07);
    keys
}

pub(super) fn rounded(cr: &cairo::Context, [x, y, w, h]: Rect, radius: f64) {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    for (i, (cx, cy)) in [
        (x + w - r, y + r),
        (x + w - r, y + h - r),
        (x + r, y + h - r),
        (x + r, y + r),
    ]
    .into_iter()
    .enumerate()
    {
        cr.arc(
            cx,
            cy,
            r,
            (i as f64 - 1.0) * FRAC_PI_2,
            i as f64 * FRAC_PI_2,
        );
    }
    cr.close_path();
}

fn centered(cr: &cairo::Context, text: &str, x: f64, y: f64, size: f64, width: f64) {
    let _ = cr.save();
    cr.set_font_size(size.round_ties_even());
    if let Ok(ext) = cr.text_extents(text) {
        cr.translate(x.round_ties_even(), y.round_ties_even());
        cr.scale((width / ext.width().max(1.0)).clamp(0.1, 1.0), 1.0);
        cr.move_to(
            (-ext.x_bearing() - ext.width() / 2.0).round_ties_even(),
            (-ext.y_bearing() - ext.height() / 2.0).round_ties_even(),
        );
        let _ = cr.show_text(text);
    }
    cr.new_path();
    let _ = cr.restore();
}

fn line(cr: &cairo::Context, points: &[(f64, f64)]) {
    let (x, y) = points[0];
    cr.move_to(x, y);
    for &(x, y) in &points[1..] {
        cr.line_to(x, y);
    }
    let _ = cr.stroke();
}

fn function_icon(cr: &cairo::Context, number: usize) {
    match number {
        1..=3 => {
            line(
                cr,
                &[
                    (-6., -2.),
                    (-4., -2.),
                    (-1., -4.),
                    (-1., 4.),
                    (-4., 2.),
                    (-6., 2.),
                    (-6., -2.),
                ],
            );
            if number == 1 {
                line(cr, &[(1., -2.), (5., 2.)]);
                line(cr, &[(1., 2.), (5., -2.)]);
            } else {
                for radius in [3., 5.].into_iter().take(number - 1) {
                    cr.arc(-1., 0., radius, -0.8, 0.8);
                    let _ = cr.stroke();
                }
            }
        }
        4 => {
            line(cr, &[(-5., -4.), (0., 0.), (-5., 4.), (-5., -4.)]);
            for x in [2., 5.] {
                line(cr, &[(x, -3.), (x, 3.)]);
            }
        }
        5 => {
            line(cr, &[(-6., 3.), (-4., 0.), (4., 0.), (6., 3.), (-6., 3.)]);
            for x in [-4., 0., 4.] {
                line(cr, &[(x * 0.8, -2.), (x, -4.)]);
            }
        }
        6 | 7 => {
            cr.arc(0., 0., 2.2, 0., TAU);
            if number == 7 {
                let _ = cr.fill();
            } else {
                let _ = cr.stroke();
            }
            for _ in 0..8 {
                cr.rotate(PI / 4.);
                line(cr, &[(0., 4.), (0., 5.)]);
            }
        }
        8 => {
            line(cr, &[(-3., -1.), (-3., -4.), (5., -4.), (5., 1.), (2., 1.)]);
            line(cr, &[(-6., 4.), (-5., -1.), (2., -1.), (3., 4.), (-6., 4.)]);
        }
        9 => line(
            cr,
            &[
                (5., -3.),
                (-3., -3.),
                (-6., 0.),
                (-3., 3.),
                (5., 3.),
                (5., 0.),
                (1., 0.),
            ],
        ),
        _ => {}
    }
}

fn legend(cr: &cairo::Context, key: &Key, size: f64) {
    let [x, y, w, h] = key.rect;
    let pad = key.zone == 3;
    let text = key.name;
    let small = (size * 0.7).min(h * 0.53);
    let shifted = "`1234567890-=[]\\;',./"
        .chars()
        .zip("~!@#$%^&*()_+{}|:\"<>?".chars())
        .find_map(|(plain, symbol)| (text.len() == 1 && text.starts_with(plain)).then_some(symbol));
    let _ = cr.save();
    cr.translate(x + w / 2., y + h / 2.);
    cr.set_line_width(1.25);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    match text {
        "Space" => line(cr, &[(-w * 0.14, h * 0.26), (w * 0.14, h * 0.26)]),
        "Win" => {
            for x in [-5., 0.5] {
                for y in [-5., 0.5] {
                    cr.rectangle(x, y, 4.5, 4.5);
                }
            }
            let _ = cr.fill();
        }
        "Power" => {
            cr.arc(0., 0., 4.5, -PI / 4., 5. * PI / 4.);
            let _ = cr.stroke();
            line(cr, &[(0., -5.5), (0., 0.)]);
        }
        "Calc" => {
            rounded(cr, [-4.5, -5.5, 9., 11.], 1.0);
            let _ = cr.stroke();
            cr.rectangle(-3., -4., 6., 2.);
            for x in [-3., -0.7, 1.6] {
                for y in [-0.5, 2.] {
                    cr.rectangle(x, y, 1.4, 1.4);
                }
            }
            let _ = cr.fill();
        }
        "↑" | "↓" | "←" | "→" => {
            cr.rotate(match text {
                "↓" => PI,
                "←" => -FRAC_PI_2,
                "→" => FRAC_PI_2,
                _ => 0.,
            });
            cr.set_line_width(1.6);
            line(cr, &[(-3.6, 1.6), (0., -1.6), (3.6, 1.6)]);
        }
        "Backspace" if w < 63. => {
            line(cr, &[(-8., 0.), (8., 0.)]);
            line(cr, &[(-4., -4.), (-8., 0.), (-4., 4.)]);
        }
        "Enter" if pad && w < 33. => {
            line(cr, &[(5., -5.), (5., 2.), (-5., 2.)]);
            line(cr, &[(-2., -1.), (-5., 2.), (-2., 5.)]);
        }
        "Pg Up" | "Pg Dn" => {
            let label = if w >= 34. {
                text.to_lowercase()
            } else {
                text.replace(' ', "")
            };
            centered(cr, &label, 0., 0., 11_f64.min(h * 0.68), w - 5.);
        }
        "Num" if w < 28. => centered(cr, "num", 0., 0., 9., w - 4.),
        "Num" if w >= 28. => {
            centered(cr, "num", 0., -h * 0.19, small * 0.88, w - 3.);
            centered(cr, "lock", 0., h * 0.2, small * 0.88, w - 3.);
        }
        _ => {
            if let Some(n) = text
                .strip_prefix('F')
                .and_then(|t| t.parse::<usize>().ok())
                .filter(|_| h >= 20. && w >= 31.)
            {
                centered(cr, text, w * 0.24, h * 0.24, 9., w * 0.45);
                if n >= 10 {
                    centered(
                        cr,
                        ["prt sc", "home", "end"][n - 10],
                        -2.,
                        -h * 0.15,
                        10.,
                        w - 7.,
                    );
                } else {
                    let _ = cr.save();
                    cr.translate(-3., -h * 0.1);
                    function_icon(cr, n);
                    let _ = cr.restore();
                }
            } else if text
                .strip_prefix('F')
                .is_some_and(|suffix| suffix.parse::<usize>().is_ok())
            {
                centered(cr, text, 0., 0., small, w - 4.);
            } else if let Some(symbol) = shifted.filter(|_| !pad) {
                centered(
                    cr,
                    symbol.encode_utf8(&mut [0; 4]),
                    0.,
                    -h * 0.23,
                    size * 0.78,
                    w - 4.,
                );
                centered(cr, text, 0., h * 0.19, size * 0.9, w - 4.);
            } else if text.chars().count() == 1 || text == "CE" {
                centered(
                    cr,
                    text,
                    0.,
                    0.,
                    if text == "CE" { small } else { size },
                    w - 4.,
                );
            } else {
                let label = match text {
                    "Caps" if w >= 64. => "caps lock".into(),
                    "Insert" if w < 55. => "ins".into(),
                    "Delete" if w < 55. => "del".into(),
                    _ => text.to_lowercase(),
                };
                centered(cr, &label, 0., 0., small, w - if w > 36. { 8. } else { 5. });
            }
        }
    }
    if text == "Caps" {
        cr.arc(w / 2. - 4., -h / 2. + 4., 1.25, 0., TAU);
        let _ = cr.fill();
    }
    if matches!(text, "F" | "J") || (pad && text == "5") {
        line(cr, &[(-4., h / 2. - 3.), (4., h / 2. - 3.)]);
    }
    if matches!(text, "W" | "A" | "S" | "D") {
        rounded(cr, [-w / 2. + 2.5, -h / 2. + 2.5, w - 5., h - 5.], 2.);
        cr.set_line_width(1.);
        let _ = cr.stroke();
    }
    let _ = cr.restore();
}

struct ZoneMask {
    left: f64,
    width: f64,
    glow: cairo::ImageSurface,
    ink: cairo::ImageSurface,
}

struct Layers {
    size: (i32, i32, i32),
    base: cairo::ImageSurface,
    masks: [ZoneMask; 4],
    lit: cairo::ImageSurface,
    painted: Option<[Rgb; 4]>,
    keys: Vec<Key>,
    track: [f64; 5],
}

impl Layers {
    fn build(width: i32, height: i32, scale: i32) -> Result<Self, cairo::Error> {
        fn layer(
            format: cairo::Format,
            w: i32,
            h: i32,
            scale: i32,
        ) -> Result<cairo::ImageSurface, cairo::Error> {
            let surface = cairo::ImageSurface::create(format, w * scale, h * scale)?;
            surface.set_device_scale(f64::from(scale), f64::from(scale));
            Ok(surface)
        }
        let base = layer(cairo::Format::ARgb32, width, height, scale)?;
        let keys = layout(width, height);
        // Wide keys can cross a zone boundary. Include the outer glow of
        // every key in its own mask, even when the neighbouring zone is off.
        let mask = |zone| -> Result<ZoneMask, cairo::Error> {
            let (mut left, mut right) = (width, 0);
            for key in keys.iter().filter(|k| k.zone == zone) {
                left = left.min((key.rect[0] as i32 - 6).max(0));
                right = right.max(((key.rect[0] + key.rect[2]) as i32 + 6).min(width));
            }
            let make = || layer(cairo::Format::A8, right - left, height, scale);
            Ok(ZoneMask {
                left: left.into(),
                width: (right - left).into(),
                glow: make()?,
                ink: make()?,
            })
        };
        let masks = [mask(0)?, mask(1)?, mask(2)?, mask(3)?];
        let lit = layer(cairo::Format::ARgb32, width, height, scale)?;
        let cr = cairo::Context::new(&base)?;
        let (w, h) = (f64::from(width), f64::from(height));
        let (margin, top, ux, uy) = deck(w, h);
        rounded(&cr, [0., 0., w, h], 14.);
        let shell = cairo::LinearGradient::new(0., 0., 0., h);
        for (offset, gray) in [
            (0., 0.27),
            (0.075, 0.19),
            (0.09, 0.11),
            (0.91, 0.08),
            (1., 0.16),
        ] {
            shell.add_color_stop_rgb(offset, gray, gray + 0.018, gray + 0.045);
        }
        cr.set_source(&shell)?;
        cr.fill()?;
        cr.set_line_cap(cairo::LineCap::Round);
        for side in [-1., 1.] {
            for x in (3..(w / 2. - margin - top) as i32).step_by(7) {
                let start = w / 2. + side * f64::from(x);
                let end = start + side * (top - 8.);
                for (shift, gray) in [(1., 0.32), (0., 0.07)] {
                    cr.set_source_rgb(gray, gray + 0.01, gray + 0.03);
                    cr.set_line_width(2.);
                    line(&cr, &[(start, top - 5. + shift), (end, 4. + shift)]);
                }
            }
        }
        let size = (ux.min(uy) * 0.47).round_ties_even().clamp(12., 19.);
        cr.select_font_face(
            "DejaVu Sans",
            cairo::FontSlant::Normal,
            cairo::FontWeight::Bold,
        );
        for key in &keys {
            let [x, y, w, h] = key.rect;
            let radius = (h * 0.18).min(5.);
            rounded(&cr, [x - 1., y - 1., w + 2., h + 3.], radius + 1.);
            cr.set_source_rgb(0.025, 0.03, 0.045);
            cr.fill()?;
            rounded(&cr, key.rect, radius);
            let face = cairo::LinearGradient::new(x, y, x + w * 0.14, y + h);
            for (offset, gray) in [(0., 0.245), (0.08, 0.195), (0.80, 0.145), (1., 0.105)] {
                face.add_color_stop_rgb(offset, gray, gray + 0.016, gray + 0.049);
            }
            cr.set_source(&face)?;
            cr.fill_preserve()?;
            let rim = cairo::LinearGradient::new(0., y, 0., y + h);
            rim.add_color_stop_rgba(0., 1., 1., 1., 0.3);
            rim.add_color_stop_rgba(1., 1., 1., 1., 0.04);
            cr.set_source(&rim)?;
            cr.set_line_width(1.);
            cr.stroke()?;
            cr.set_source_rgb(0.54, 0.56, 0.61);
            legend(&cr, key, size);
            if key.name == "Power" {
                continue;
            }
            let mask = &masks[key.zone];
            let light = cairo::Context::new(&mask.glow)?;
            light.translate(-mask.left, 0.);
            rounded(&light, key.rect, radius);
            for (width, alpha) in [(10., 0.032), (6., 0.065), (3., 0.14), (1., 0.52)] {
                light.set_line_width(width);
                light.set_source_rgba(1., 1., 1., alpha);
                light.stroke_preserve()?;
            }
            let shine = cairo::LinearGradient::new(0., y, 0., y + h);
            for (offset, alpha) in [(0., 0.105), (0.45, 0.025), (1., 0.115)] {
                shine.add_color_stop_rgba(offset, 1., 1., 1., alpha);
            }
            light.set_source(&shine)?;
            light.fill()?;
            let text = cairo::Context::new(&mask.ink)?;
            text.translate(-mask.left, 0.);
            text.select_font_face(
                "DejaVu Sans",
                cairo::FontSlant::Normal,
                cairo::FontWeight::Bold,
            );
            text.set_source_rgb(1., 1., 1.);
            legend(&text, key, size);
        }
        Ok(Self {
            size: (width, height, scale),
            base,
            masks,
            lit,
            painted: None,
            keys,
            track: SPLITS.map(|x| margin + ux * x),
        })
    }
    fn illuminate(&mut self, colors: [Rgb; 4]) -> Result<(), cairo::Error> {
        if self.painted == Some(colors) {
            return Ok(());
        }
        let cr = cairo::Context::new(&self.lit)?;
        let height = f64::from(self.size.1);
        if let Some(previous) = self.painted {
            for (i, mask) in self.masks.iter().enumerate() {
                if previous[i] != colors[i] {
                    cr.rectangle(mask.left, 0., mask.width, height);
                }
            }
            cr.clip();
        }
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_surface(&self.base, 0., 0.)?;
        cr.paint()?;
        // Recompose intersecting masks in keyboard order, including light
        // spilling over from unchanged keys.
        for (mask, color) in self.masks.iter().zip(colors) {
            if color == [0; 3] {
                continue;
            }
            cr.save()?;
            cr.rectangle(mask.left, 0., mask.width, height);
            cr.clip();
            cr.set_operator(cairo::Operator::Add);
            paint_color(&cr, color);
            cr.mask_surface(&mask.glow, mask.left, 0.)?;
            cr.set_operator(cairo::Operator::Over);
            let peak = f64::from(color.into_iter().max().unwrap());
            let [r, g, b] = color.map(|c| (0.35 + 0.75 * f64::from(c) / peak).min(1.));
            cr.set_source_rgba(r, g, b, peak / 255.);
            cr.mask_surface(&mask.ink, mask.left, 0.)?;
            cr.restore()?;
        }
        self.painted = Some(colors);
        Ok(())
    }
}

type SelectZone = Box<dyn Fn(usize)>;

pub(super) struct KeyboardPreview {
    pub(super) area: KeyboardArea,
    state: Rc<KeyboardState>,
}

struct KeyboardState {
    frames: RefCell<[Frame; 4]>,
    brightness: Cell<i32>,
    started: Cell<i64>,
    colors: Cell<[Rgb; 4]>,
    selected: Cell<usize>,
    marker: Cell<f64>,
    marker_animation: RefCell<Option<adw::TimedAnimation>>,
    hover: Cell<Option<usize>>,
    pressed: Cell<Option<usize>>,
    layers: RefCell<Option<Layers>>,
    resize: RefCell<Option<glib::SourceId>>,
    display_size: Cell<(i32, i32)>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    flash: RefCell<Option<glib::SourceId>>,
    onscreen: Cell<bool>,
    select_zone: RefCell<Option<SelectZone>>,
}

impl KeyboardPreview {
    pub(super) fn new(program: &RgbProgram) -> Self {
        let area: KeyboardArea = glib::Object::builder()
            .property("content-height", 190)
            .property("hexpand", true)
            .property("focusable", true)
            .build();
        area.set_tooltip_text(Some(tr(
            "点击按键选择灯区，或使用左右方向键切换",
            "Click a key or use the left and right arrows to select a zone",
        )));
        area.update_property(&[gtk::accessible::Property::Label(tr(
            "键盘四区灯效预览",
            "Four-zone keyboard preview",
        ))]);
        let state = Rc::new(KeyboardState {
            frames: RefCell::new(frames(program)),
            brightness: Cell::new(program.brightness),
            started: Cell::new(glib::monotonic_time()),
            colors: Cell::default(),
            selected: Cell::default(),
            marker: Cell::new(SPLITS[1] / 2.),
            marker_animation: RefCell::default(),
            hover: Cell::default(),
            pressed: Cell::default(),
            layers: RefCell::default(),
            resize: RefCell::default(),
            display_size: Cell::default(),
            tick: RefCell::default(),
            flash: RefCell::default(),
            onscreen: Cell::new(true),
            select_zone: RefCell::default(),
        });
        let drawing = state.clone();
        area.set_draw_func(move |area, cr, width, height| drawing.draw(area, cr, width, height));
        let resizing = state.clone();
        area.connect_resize(move |area, w, h| {
            resizing.display_size.set((w, h));
            resizing.cancel_resize();
            if resizing
                .layers
                .borrow()
                .as_ref()
                .is_some_and(|l| l.size != (w, h, area.scale_factor()))
            {
                let weak = Rc::downgrade(&resizing);
                let area = area.downgrade();
                let timer = glib::timeout_add_local_once(
                    std::time::Duration::from_millis(100),
                    move || {
                        if let (Some(state), Some(area)) = (weak.upgrade(), area.upgrade()) {
                            state.resize.borrow_mut().take();
                            area.queue_draw();
                        }
                    },
                );
                *resizing.resize.borrow_mut() = Some(timer);
            }
        });
        let mapping = state.clone();
        area.connect_map(move |area| {
            mapping.onscreen.set(in_view(area));
            mapping.sync(area);
        });
        let settings = area.settings();
        let weak = area.downgrade();
        let animation = Rc::downgrade(&state);
        let changes = settings.connect_gtk_enable_animations_notify(move |_| {
            if let (Some(area), Some(state)) = (weak.upgrade(), animation.upgrade()) {
                state.sync(&area);
            }
        });
        area.add_weak_ref_notify_local(move || settings.disconnect(changes));
        let unmapping = state.clone();
        area.connect_unmap(move |area| {
            unmapping.stop();
            unmapping.cancel_resize();
            unmapping.hover.set(None);
            unmapping.pressed.set(None);
            area.set_cursor(None);
        });
        area.connect_has_focus_notify(WidgetExt::queue_draw);
        let motion = gtk::EventControllerMotion::new();
        let moving = state.clone();
        motion.connect_motion(move |controller, x, y| {
            let Some(area) = controller.widget() else {
                return;
            };
            let hit = moving.hit(x, y);
            if moving.hover.replace(hit) != hit {
                area.set_cursor_from_name(hit.map(|_| "pointer"));
                area.queue_draw();
            }
        });
        let leaving = state.clone();
        motion.connect_leave(move |controller| {
            leaving.hover.set(None);
            if let Some(area) = controller.widget() {
                area.set_cursor(None);
                area.queue_draw();
            }
        });
        area.add_controller(motion);
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        let pressing = state.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            pressing.pressed.set(pressing.hit(x, y));
            if let Some(area) = gesture.widget() {
                area.grab_focus();
                area.queue_draw();
            }
        });
        let releasing = state.clone();
        click.connect_released(move |gesture, _, x, y| {
            let hit = releasing.pressed.take();
            if let Some(index) = hit.filter(|_| hit == releasing.hit(x, y)) {
                let zone = releasing
                    .layers
                    .borrow()
                    .as_ref()
                    .map(|l| l.keys[index].zone);
                if let Some(zone) = zone {
                    releasing.choose(zone);
                }
            }
            if let Some(area) = gesture.widget() {
                area.queue_draw();
            }
        });
        let cancelling = state.clone();
        click.connect_cancel(move |gesture, _| {
            cancelling.pressed.set(None);
            if let Some(area) = gesture.widget() {
                area.queue_draw();
            }
        });
        area.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        let selecting = state.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let offset = match key {
                gdk::Key::Left => 3,
                gdk::Key::Right => 1,
                _ => return glib::Propagation::Proceed,
            };
            selecting.choose((selecting.selected.get() + offset) % 4);
            glib::Propagation::Stop
        });
        area.add_controller(keys);
        Self { area, state }
    }

    pub(super) fn watch_scroll(&self, scroll: &gtk::ScrolledWindow) {
        let area = self.area.downgrade();
        let state = Rc::downgrade(&self.state);
        let update = move |_: &gtk::Adjustment| {
            if let (Some(area), Some(state)) = (area.upgrade(), state.upgrade()) {
                let visible = in_view(&area);
                if state.onscreen.replace(visible) != visible {
                    state.sync(&area);
                }
            }
        };
        let adjustment = scroll.vadjustment();
        adjustment.connect_value_changed(update.clone());
        adjustment.connect_changed(update);
    }

    pub(super) fn set_brightness(&self, brightness: i32) {
        if self.state.brightness.replace(brightness) != brightness {
            self.state.sync(&self.area);
        }
    }

    pub(super) fn connect_zone_selected(&self, callback: impl Fn(usize) + 'static) {
        *self.state.select_zone.borrow_mut() = Some(Box::new(callback));
    }

    pub(super) fn set_program(&self, program: &RgbProgram, selected: usize) {
        let state = &self.state;
        let next = frames(program);
        if *state.frames.borrow() != next {
            *state.frames.borrow_mut() = next;
            state.started.set(glib::monotonic_time());
        }
        state.brightness.set(program.brightness);
        if state.selected.replace(selected) != selected {
            let target = adw::CallbackAnimationTarget::new({
                let weak = Rc::downgrade(state);
                let area = self.area.downgrade();
                move |value| {
                    if let (Some(state), Some(area)) = (weak.upgrade(), area.upgrade()) {
                        state.marker.set(value);
                        area.queue_draw();
                    }
                }
            });
            let animation = adw::TimedAnimation::new(
                &self.area,
                state.marker.get(),
                (SPLITS[selected] + SPLITS[selected + 1]) / 2.,
                190,
                target,
            );
            animation.set_easing(adw::Easing::EaseOutCubic);
            if self.area.is_mapped() {
                animation.play();
            } else {
                animation.skip();
            }
            if let Some(old) = self.area_animation().replace(Some(animation)) {
                old.pause();
            }
        }
        let description = format!(
            "{} {}",
            tr("已选择", "Selected"),
            tr(ZONE_NAMES[selected].0, ZONE_NAMES[selected].1)
        );
        self.area
            .update_property(&[gtk::accessible::Property::Description(&description)]);
        state.sync(&self.area);
    }

    fn area_animation(&self) -> &RefCell<Option<adw::TimedAnimation>> {
        &self.state.marker_animation
    }
}

fn in_view(area: &KeyboardArea) -> bool {
    if !area.is_mapped() {
        return false;
    }
    let Some(viewport) = area
        .ancestor(gtk::Viewport::static_type())
        .and_downcast::<gtk::Viewport>()
    else {
        return true;
    };
    let Some(adjustment) = viewport.vadjustment() else {
        return true;
    };
    if area.height() == 0 || adjustment.page_size() <= 0. {
        return true;
    }
    // Adjustment events precede the viewport's next allocation. Read the
    // keyboard's position in content coordinates against the new offset.
    viewport
        .child()
        .and_then(|child| area.compute_bounds(&child))
        .is_none_or(|rect| {
            let top = f64::from(rect.y()) - adjustment.value();
            top < adjustment.page_size() && top + f64::from(rect.height()) > 0.
        })
}

impl KeyboardState {
    fn choose(&self, zone: usize) {
        if let Some(callback) = self.select_zone.borrow().as_ref() {
            callback(zone);
        }
    }

    fn cancel_resize(&self) {
        if let Some(timer) = self.resize.borrow_mut().take() {
            timer.remove();
        }
    }

    fn hit(&self, x: f64, y: f64) -> Option<usize> {
        let layers = self.layers.borrow();
        let layers = layers.as_ref()?;
        let (w, h) = self.display_size.get();
        let x = x * f64::from(layers.size.0) / f64::from(w);
        let y = y * f64::from(layers.size.1) / f64::from(h);
        layers.keys.iter().position(|key| {
            let [left, top, w, h] = key.rect;
            (left..=left + w).contains(&x) && (top..=top + h).contains(&y)
        })
    }

    fn stop(&self) {
        if let Some(timer) = self.flash.borrow_mut().take() {
            timer.remove();
        }
        if let Some(tick) = self.tick.borrow_mut().take() {
            tick.remove();
        }
    }

    fn update_colors(&self, time: i64) -> bool {
        let elapsed = (time - self.started.get()).max(0) / 1000;
        let colors = self
            .frames
            .borrow()
            .each_ref()
            .map(|frame| frame.color(elapsed, self.brightness.get()));
        self.colors.replace(colors) != colors
    }

    fn sync(self: &Rc<Self>, area: &KeyboardArea) {
        if !area.is_mapped() || !self.onscreen.get() {
            self.stop();
            return;
        }
        let now = glib::monotonic_time();
        if self.update_colors(now) {
            area.queue_draw();
        }
        if !area.settings().is_gtk_enable_animations() || self.brightness.get() == 0 {
            self.stop();
            return;
        }
        let mut delay = None;
        let mut continuous = false;
        let elapsed = (now - self.started.get()).max(0);
        for frame in self.frames.borrow().iter() {
            if frame.colors.iter().all(|&c| c == frame.colors[0]) {
                continue;
            }
            if frame.effect != "flash" {
                continuous = true;
                break;
            }
            let step = frame.duration * 1000;
            let next = step - elapsed % step;
            delay = Some(delay.map_or(next, |d: i64| d.min(next)));
        }
        if continuous && self.tick.borrow().is_some() {
            return;
        }
        self.stop();
        let state = Rc::downgrade(self);
        if continuous {
            let next_frame = Cell::new(0);
            *self.tick.borrow_mut() = Some(area.add_tick_callback(move |area, clock| {
                let Some(state) = state.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let time = clock.frame_time();
                if time >= next_frame.get() {
                    // Limit preview work on high-refresh displays. The phase
                    // comes from the clock, independent of skipped frames.
                    next_frame.set((next_frame.get() + 16_666).max(time + 8_000));
                    if state.update_colors(time) {
                        area.queue_draw();
                    }
                }
                glib::ControlFlow::Continue
            }));
        } else if let Some(delay) = delay {
            let area = area.downgrade();
            let wait = std::time::Duration::from_millis((delay as u64).div_ceil(1000));
            *self.flash.borrow_mut() = Some(glib::timeout_add_local_once(wait, move || {
                if let (Some(state), Some(area)) = (state.upgrade(), area.upgrade()) {
                    state.flash.borrow_mut().take();
                    state.sync(&area);
                }
            }));
        }
    }

    fn draw(&self, area: &gtk::DrawingArea, cr: &cairo::Context, width: i32, height: i32) {
        if width < 200 || height < 120 {
            return;
        }
        let scale = area.scale_factor();
        let mut layers = self.layers.borrow_mut();
        if layers
            .as_ref()
            .is_none_or(|l| l.size != (width, height, scale) && self.resize.borrow().is_none())
        {
            *layers = Layers::build(width, height, scale).ok();
        }
        let Some(layers) = layers.as_mut() else {
            return;
        };
        let colors = self.colors.get();
        if layers.illuminate(colors).is_err() {
            return;
        }
        // During interactive resizing scale the last full-resolution image.
        // The same transform is used for the pointer and selection marker.
        cr.scale(
            f64::from(width) / f64::from(layers.size.0),
            f64::from(height) / f64::from(layers.size.1),
        );
        let (width, height, _) = layers.size;
        let _ = cr.set_source_surface(&layers.lit, 0., 0.);
        let _ = cr.paint();
        cr.set_line_cap(cairo::LineCap::Round);
        let y = f64::from(height) - 9.;
        for (i, color) in colors.into_iter().enumerate() {
            let active = self.selected.get() == i;
            cr.set_line_width(if active { 3. } else { 2. });
            cr.move_to(layers.track[i] + 5., y);
            cr.line_to(layers.track[i + 1] - 5., y);
            cr.set_source_rgb(0.22, 0.26, 0.32);
            let _ = cr.stroke_preserve();
            let [r, g, b] = color.map(|c| f64::from(c) / 255.);
            cr.set_source_rgba(
                r,
                g,
                b,
                (2. * r.max(g).max(b)).min(if active { 1. } else { 0.48 }),
            );
            let _ = cr.stroke();
        }
        let center =
            layers.track[0] + (layers.track[4] - layers.track[0]) / SPAN * self.marker.get();
        cr.set_line_width(3.);
        cr.set_source_rgb(0.94, 0.96, 1.);
        line(cr, &[(center - 10., y), (center + 10., y)]);
        if let Some(key) = self.hover.get().and_then(|i| layers.keys.get(i)) {
            rounded(cr, key.rect, 4.);
            let alpha = if self.pressed.get() == self.hover.get() {
                0.23
            } else {
                0.10
            };
            cr.set_source_rgba(1., 1., 1., alpha);
            let _ = cr.fill_preserve();
            cr.set_source_rgb(0.90, 0.94, 1.);
            cr.set_line_width(1.5);
            let _ = cr.stroke();
        }
        if area.has_visible_focus() {
            rounded(
                cr,
                [1., 1., f64::from(width - 2), f64::from(height - 2)],
                12.,
            );
            cr.set_source_rgb(0.52, 0.79, 1.);
            cr.set_line_width(2.);
            let _ = cr.stroke();
        }
    }
}

pub(super) struct Fan {
    pub(super) area: gtk::DrawingArea,
    rotor: Rc<Rotor>,
}

#[derive(Default)]
struct Rotor {
    speed: Cell<f64>,
    angle: Cell<f64>,
    image: RefCell<Option<RotorImage>>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
}

struct RotorImage {
    color: gdk::RGBA,
    rotating: bool,
    scale: i32,
    surface: cairo::ImageSurface,
}

impl RotorImage {
    fn draw(color: gdk::RGBA, rotating: bool, scale: i32) -> Result<Self, cairo::Error> {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 32 * scale, 32 * scale)?;
        surface.set_device_scale(f64::from(scale), f64::from(scale));
        let cr = cairo::Context::new(&surface)?;
        cr.translate(16., 16.);
        cr.set_source_rgba(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
            f64::from(color.alpha()) * if rotating { 0.95 } else { 0.4 },
        );
        cr.arc(0., 0., 2.8, 0., TAU);
        cr.fill()?;
        for _ in 0..7 {
            cr.rotate(TAU / 7.);
            cr.move_to(3.8, 0.);
            cr.curve_to(8., -2., 14., -5., 13., -9.);
            cr.curve_to(7., -11., 4., -7., 3.8, 0.);
            cr.fill()?;
        }
        Ok(Self {
            color,
            rotating,
            scale,
            surface,
        })
    }
}

impl Fan {
    pub(super) fn new() -> Self {
        let area = gtk::DrawingArea::builder()
            .content_width(32)
            .content_height(32)
            .valign(gtk::Align::Center)
            .css_classes(["accent"])
            .build();
        let rotor = Rc::new(Rotor::default());
        let drawing = rotor.clone();
        area.set_draw_func(move |area, cr, width, height| {
            let color = area.color();
            let rotating = drawing.speed.get() > 0.;
            let scale = area.scale_factor() * 2;
            let mut cached = drawing.image.borrow_mut();
            if cached.as_ref().is_none_or(|image| {
                image.color != color || image.rotating != rotating || image.scale != scale
            }) {
                *cached = RotorImage::draw(color, rotating, scale).ok();
            }
            if let Some(image) = cached.as_ref() {
                cr.translate(f64::from(width) / 2., f64::from(height) / 2.);
                cr.rotate(drawing.angle.get());
                let _ = cr.set_source_surface(&image.surface, -16., -16.);
                let _ = cr.paint();
            }
        });
        let mapping = rotor.clone();
        area.connect_map(move |area| mapping.sync(area));
        let unmapping = rotor.clone();
        area.connect_unmap(move |_| unmapping.stop());
        Self { area, rotor }
    }

    pub(super) fn set_speed(&self, rpm: Option<f64>) {
        let speed = (rpm.unwrap_or(0.) / 1200.).clamp(0., 5.);
        if self.rotor.speed.replace(speed) != speed {
            self.rotor.sync(&self.area);
        }
    }
}

impl Rotor {
    fn stop(&self) {
        if let Some(tick) = self.tick.borrow_mut().take() {
            tick.remove();
        }
    }

    fn sync(self: &Rc<Self>, area: &gtk::DrawingArea) {
        area.queue_draw();
        if !area.is_mapped()
            || self.speed.get() == 0.
            || !area.settings().is_gtk_enable_animations()
        {
            self.stop();
        } else if self.tick.borrow().is_none() {
            let state = Rc::downgrade(self);
            let previous = Cell::new(None);
            *self.tick.borrow_mut() = Some(area.add_tick_callback(move |area, clock| {
                let Some(state) = state.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let now = clock.frame_time();
                if let Some(then) = previous.replace(Some(now)) {
                    let elapsed = (now - then) as f64 / 1_000_000.;
                    state
                        .angle
                        .set((state.angle.get() + state.speed.get() * elapsed) % TAU);
                }
                area.queue_draw();
                glib::ControlFlow::Continue
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_cache_matches_a_full_repaint_at_zone_edges() {
        for scale in [1, 2] {
            let mut layers = Layers::build(752, 271, scale).unwrap();
            let mut colors = [[0u8; 3]; 4];
            for (i, color) in [
                (1, [18, 235, 170]),
                (0, [243, 20, 80]),
                (2, [0, 255, 100]),
                (3, [15, 70, 200]),
                (1, [0; 3]),
            ] {
                colors[i] = color;
                layers.illuminate(colors).unwrap();
                let partial = layers.lit.data().unwrap().to_vec();
                layers.painted = None;
                layers.illuminate(colors).unwrap();
                assert!(
                    partial == *layers.lit.data().unwrap(),
                    "zone {i} at {scale}x"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn preview_only_animates_while_visible() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let mut program = RgbProgram::default();
            let preview = KeyboardPreview::new(&program);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.append(&preview.area);
            column.append(&gtk::Box::builder().height_request(1100).build());
            let viewport = gtk::ScrolledWindow::builder().child(&column).build();
            preview.watch_scroll(&viewport);
            let window = gtk::Window::builder()
                .child(&viewport)
                .default_width(780)
                .default_height(450)
                .build();
            let wait = || {
                let main = glib::MainLoop::new(None, false);
                let quit = main.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
                    quit.quit()
                });
                main.run();
            };
            window.present();
            wait();
            let state = &preview.state;
            assert!(state.tick.borrow().is_none());
            assert!(state.flash.borrow().is_none());
            program.zones[2].effect = "flash".into();
            program.zones[2].duration = 500;
            preview.set_program(&program, 2);
            assert!(state.flash.borrow().is_some());
            assert!(state.tick.borrow().is_none());
            program.zones[0].effect = "wave".into();
            preview.set_program(&program, 0);
            assert!(state.flash.borrow().is_none());
            assert!(state.tick.borrow().is_some());
            preview.set_brightness(0);
            assert!(state.tick.borrow().is_none());
            preview.set_brightness(70);
            assert!(state.tick.borrow().is_some());
            viewport.vadjustment().set_value(720.);
            wait();
            assert!(state.tick.borrow().is_none());
            viewport.vadjustment().set_value(0.);
            wait();
            assert!(state.tick.borrow().is_some());
            window.set_default_size(690, 480);
            wait();
            assert_eq!(
                state.layers.borrow().as_ref().unwrap().size.0,
                preview.area.width()
            );
            window.close();
            assert!(state.tick.borrow().is_none());
            assert!(state.flash.borrow().is_none());
        });
    }

    #[test]
    fn restoration_keyboard_effects_and_layout() {
        let mut program = RgbProgram::default();
        for (zone, color) in program
            .zones
            .iter_mut()
            .zip(["#FF0000", "#00FF00", "#0000FF", "#FF00FF"])
        {
            zone.color = color.into();
            zone.color2 = "#0000FF".into();
            zone.duration = 1000;
        }
        for (effect, time, expected) in [
            ("static", 750, [255, 0, 0]),
            ("off", 0, [0; 3]),
            ("flash", 1000, [0; 3]),
            ("pulse", 500, [0; 3]),
            ("morph", 500, [128, 0, 128]),
            ("spectrum", 1000, [255, 157, 0]),
            ("wave", 1000, [255, 0, 255]),
        ] {
            program.zones[0].effect = effect.into();
            assert_eq!(frames(&program)[0].color(time, 100), expected, "{effect}");
        }
        for zone in &mut program.zones {
            zone.effect = "wave".into();
            zone.color = "#FFFFFF".into();
            zone.duration = 250;
        }
        for i in 0..4 {
            assert_eq!(
                frames(&program).map(|f| f.color(i * 250, 40)[0]),
                std::array::from_fn(|j| if j == i as usize { 102 } else { 0 })
            );
        }
        for (width, height) in [(550, 205), (760, 274), (950, 341)] {
            let layers = Layers::build(width, height, 1).unwrap();
            assert!(layers.keys.len() >= 98);
            for (i, key) in layers.keys.iter().enumerate() {
                let [x, y, w, h] = key.rect;
                assert!(x > 0. && y > 0. && w > 0. && h > 0.);
                assert!(x + w < f64::from(width) && y + h < f64::from(height));
                assert!(
                    layers.keys[..i].iter().all(|other| {
                        let [a, b, c, d] = other.rect;
                        x + w <= a || a + c <= x || y + h <= b || b + d <= y
                    }),
                    "{}",
                    key.name
                );
            }
            let surface =
                cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).unwrap();
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_surface(&layers.base, 0., 0.).unwrap();
            cr.paint().unwrap();
        }
    }
}
