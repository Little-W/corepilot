// SPDX-License-Identifier: GPL-3.0-only
//! Static lighting selection and the cooling page's fan preview.

use super::{RgbProgram, ZONE_NAMES, Zone, effect_label};
use corepilot_client::i18n::tr;
use gtk4::{self as gtk, cairo, gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, OnceCell, RefCell},
    f64::consts::TAU,
    rc::Rc,
};

pub(super) type Rgb = [u8; 3];
const RAINBOW: [Rgb; 6] = [
    [255, 24, 64],
    [255, 157, 0],
    [66, 237, 102],
    [0, 204, 255],
    [72, 80, 255],
    [208, 52, 255],
];

pub(super) fn rgb(value: &str) -> Rgb {
    let number = u32::from_str_radix(value.trim_start_matches('#'), 16).unwrap_or(0);
    [(number >> 16) as u8, (number >> 8) as u8, number as u8]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Paint {
    #[default]
    Off,
    Solid(Rgb),
    Gradient([Rgb; 2]),
    Spectrum([Rgb; 6]),
    Stripes([Rgb; 4]),
}

impl Paint {
    fn for_zone(zone: &Zone, brightness: i32) -> Self {
        if brightness == 0 || zone.effect == "off" {
            return Self::Off;
        }
        let dim = |color: Rgb| color.map(|c| ((i32::from(c) * brightness + 50) / 100) as u8);
        let primary = dim(rgb(&zone.color));
        match zone.effect.as_str() {
            "morph" => Self::Gradient([primary, dim(rgb(&zone.color2))]),
            "spectrum" => Self::Spectrum(RAINBOW.map(dim)),
            _ => Self::Solid(primary),
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ColorStrip {
        pub(super) paint: Cell<Paint>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ColorStrip {
        const NAME: &'static str = "CorePilotLightingColorStrip";
        type Type = super::ColorStrip;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ColorStrip {}

    impl WidgetImpl for ColorStrip {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            if width <= 0. || height <= 0. {
                return;
            }
            let color = |rgb: Rgb| {
                let [r, g, b] = rgb.map(|v| f32::from(v) / 255.);
                gdk::RGBA::new(r, g, b, 1.)
            };
            let rect = graphene::Rect::new(0., 0., width, height);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, height.min(width) / 2.));
            match self.paint.get() {
                Paint::Off => {
                    let mut ink = widget.color();
                    ink.set_alpha(0.16);
                    snapshot.append_color(&ink, &rect);
                }
                Paint::Solid(rgb) => snapshot.append_color(&color(rgb), &rect),
                Paint::Stripes(colors) => {
                    for (index, rgb) in colors.into_iter().enumerate() {
                        let x = width * index as f32 / 4.;
                        let end = width * (index + 1) as f32 / 4.;
                        snapshot.append_color(
                            &color(rgb),
                            &graphene::Rect::new(x, 0., end - x, height),
                        );
                    }
                }
                paint => {
                    let colors: &[Rgb] = match &paint {
                        Paint::Gradient(colors) => colors,
                        Paint::Spectrum(colors) => colors,
                        _ => unreachable!(),
                    };
                    let mut stops = [gsk::ColorStop::new(0., gdk::RGBA::BLACK); 6];
                    for (index, rgb) in colors.iter().enumerate() {
                        stops[index] = gsk::ColorStop::new(
                            index as f32 / (colors.len() - 1) as f32,
                            color(*rgb),
                        );
                    }
                    snapshot.append_linear_gradient(
                        &rect,
                        &graphene::Point::new(0., 0.),
                        &graphene::Point::new(width, 0.),
                        &stops[..colors.len()],
                    );
                }
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct ColorStrip(ObjectSubclass<imp::ColorStrip>)
        @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ColorStrip {
    pub(super) fn new(width: i32, height: i32) -> Self {
        glib::Object::builder()
            .property("width-request", width)
            .property("height-request", height)
            .property("can-target", false)
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build()
    }

    fn set_paint(&self, paint: Paint) {
        if self.imp().paint.replace(paint) != paint {
            self.queue_draw();
        }
    }

    pub(super) fn set_color(&self, color: Rgb) {
        self.set_paint(Paint::Solid(color));
    }

    pub(super) fn set_palette(&self, colors: [Rgb; 4]) {
        self.set_paint(Paint::Stripes(colors));
    }
}

const BOARD_WIDTH: f32 = 900.;
const BOARD_HEIGHT: f32 = 300.;
type Rect = [f64; 4];

const MAIN: f64 = 14.50;
const PAD: f64 = 14.63;
const PITCH: f64 = 0.88;
const SPAN: f64 = PAD + 4.0 * PITCH;
const SPLITS: [f64; 5] = [0.0, MAIN / 3.0, 2.0 * MAIN / 3.0, PAD, SPAN];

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

fn layout() -> Vec<Key> {
    let (margin, top, ux, uy) = deck(f64::from(BOARD_WIDTH), f64::from(BOARD_HEIGHT));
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

fn rgba([r, g, b]: Rgb, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(
        f32::from(r) / 255.,
        f32::from(g) / 255.,
        f32::from(b) / 255.,
        alpha,
    )
}

fn key_face(key: &Key) -> (graphene::Rect, gsk::RoundedRect) {
    let [x, y, w, h] = key.rect.map(|value| value as f32);
    let rect = graphene::Rect::new(x, y, w, h);
    (rect, gsk::RoundedRect::from_rect(rect, w.min(h) * 0.16))
}

fn function_icon(name: &str) -> Option<&'static str> {
    Some(match name {
        "F1" => "audio-volume-muted-symbolic",
        "F2" => "audio-volume-low-symbolic",
        "F3" => "audio-volume-high-symbolic",
        "F4" => "media-playback-start-symbolic",
        "F5" => "keyboard-brightness-symbolic",
        "F6" => "display-brightness-symbolic",
        "F7" => "display-brightness-symbolic",
        "F8" => "video-display-symbolic",
        "F9" => "network-wireless-symbolic",
        "F10" => "camera-web-symbolic",
        "F11" => "go-home-symbolic",
        "F12" => "go-bottom-symbolic",
        "Power" => "system-shutdown-symbolic",
        _ => return None,
    })
}

fn tint(paint: Paint, position: f32) -> Option<Rgb> {
    let colors: &[Rgb] = match &paint {
        Paint::Off => return None,
        Paint::Solid(color) => return Some(*color),
        Paint::Gradient(colors) => colors,
        Paint::Spectrum(colors) => colors,
        Paint::Stripes(colors) => colors,
    };
    let index = (position.clamp(0., 1.) * (colors.len() - 1) as f32).round() as usize;
    Some(colors[index])
}

struct Layer {
    surface: cairo::ImageSurface,
    x: f64,
    y: f64,
}

impl Layer {
    fn rasterize(node: &gsk::RenderNode, width: i32, height: i32) -> Result<Self, cairo::Error> {
        let (sx, sy) = (
            f64::from(width) / f64::from(BOARD_WIDTH),
            f64::from(height) / f64::from(BOARD_HEIGHT),
        );
        let bounds = node.bounds();
        let x = (f64::from(bounds.x()) * sx).floor();
        let y = (f64::from(bounds.y()) * sy).floor();
        let right = (f64::from(bounds.x() + bounds.width()) * sx).ceil();
        let bottom = (f64::from(bounds.y() + bounds.height()) * sy).ceil();
        let surface = cairo::ImageSurface::create(
            cairo::Format::ARgb32,
            (right - x) as i32,
            (bottom - y) as i32,
        )?;
        let cr = cairo::Context::new(&surface)?;
        cr.translate(-x, -y);
        cr.scale(sx, sy);
        node.draw(&cr);
        Ok(Self { surface, x, y })
    }

    fn paint(&self, cr: &cairo::Context, opacity: f64) -> Result<(), cairo::Error> {
        cr.set_source_surface(&self.surface, self.x, self.y)?;
        cr.paint_with_alpha(opacity)
    }
}

fn compose_texture(
    base: &Layer,
    lights: &[Option<Layer>; 4],
    opacity: f64,
    selection: Option<&Layer>,
) -> Option<gdk::MemoryTexture> {
    let (width, height) = (base.surface.width(), base.surface.height());
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.set_operator(cairo::Operator::Source);
        base.paint(&cr, 1.).ok()?;
        if opacity > 0. {
            cr.set_operator(cairo::Operator::Over);
            for layer in lights.iter().flatten() {
                layer.paint(&cr, opacity).ok()?;
            }
        }
        if let Some(selection) = selection {
            cr.set_operator(cairo::Operator::Over);
            selection.paint(&cr, 1.).ok()?;
        }
    }
    let stride = surface.stride() as usize;
    let data = glib::Bytes::from_owned(surface.take_data().ok()?);
    #[cfg(target_endian = "little")]
    let format = gdk::MemoryFormat::B8g8r8a8Premultiplied;
    #[cfg(target_endian = "big")]
    let format = gdk::MemoryFormat::A8r8g8b8Premultiplied;
    Some(gdk::MemoryTexture::new(
        width, height, format, &data, stride,
    ))
}

mod keyboard_imp {
    use super::*;

    pub struct KeyboardDiagram {
        pub(super) keys: Vec<Key>,
        pub(super) paints: Cell<[Paint; 4]>,
        pub(super) brightness: Cell<i32>,
        pub(super) selected: Cell<usize>,
        pub(super) base: OnceCell<gsk::RenderNode>,
        pub(super) texture: RefCell<Option<gdk::MemoryTexture>>,
        pub(super) base_layer: RefCell<Option<Layer>>,
        pub(super) raster_size: Cell<(i32, i32)>,
        pub(super) lights: RefCell<[Option<Layer>; 4]>,
        pub(super) selections: RefCell<[Option<Layer>; 4]>,
    }

    impl Default for KeyboardDiagram {
        fn default() -> Self {
            Self {
                keys: layout(),
                paints: Cell::default(),
                brightness: Cell::new(100),
                selected: Cell::default(),
                base: OnceCell::new(),
                texture: RefCell::default(),
                base_layer: RefCell::default(),
                raster_size: Cell::default(),
                lights: RefCell::default(),
                selections: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for KeyboardDiagram {
        const NAME: &'static str = "CorePilotLightingKeyboard";
        type Type = super::KeyboardDiagram;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for KeyboardDiagram {}

    impl WidgetImpl for KeyboardDiagram {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                (220, BOARD_WIDTH as i32, -1, -1)
            } else {
                let width = if for_size > 0 { for_size } else { 220 };
                let height = (width as f32 * BOARD_HEIGHT / BOARD_WIDTH).ceil() as i32;
                (height, height, -1, -1)
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (widget.width() as f32, widget.height() as f32);
            if width <= 0. || height <= 0. {
                return;
            }
            let base = self.base.get_or_init(|| {
                let base = gtk::Snapshot::new();
                let rect = graphene::Rect::new(0., 0., BOARD_WIDTH, BOARD_HEIGHT);
                let outline = gsk::RoundedRect::from_rect(rect, 15.);
                base.push_rounded_clip(&outline);
                base.append_linear_gradient(
                    &rect,
                    &graphene::Point::new(0., 0.),
                    &graphene::Point::new(0., BOARD_HEIGHT),
                    &[
                        gsk::ColorStop::new(0., rgba([53, 64, 76], 1.)),
                        gsk::ColorStop::new(0.09, rgba([24, 30, 40], 1.)),
                        gsk::ColorStop::new(0.92, rgba([21, 26, 35], 1.)),
                        gsk::ColorStop::new(1., rgba([33, 41, 54], 1.)),
                    ],
                );
                let vents =
                    base.append_cairo(&graphene::Rect::new(16., 3., BOARD_WIDTH - 32., 15.));
                vents.set_source_rgba(0.03, 0.04, 0.055, 0.8);
                vents.set_line_width(1.6);
                for side in [-1., 1.] {
                    for distance in (8..417).step_by(7) {
                        let x = f64::from(BOARD_WIDTH) / 2. + side * f64::from(distance);
                        vents.move_to(x, 16.);
                        vents.line_to(x + side * 11., 4.);
                    }
                }
                let _ = vents.stroke();
                base.pop();
                let label = widget.create_pango_layout(None);
                let theme = gtk::IconTheme::for_display(&widget.display());
                for key in &self.keys {
                    let (rect, shape) = key_face(key);
                    base.push_rounded_clip(&shape);
                    base.append_linear_gradient(
                        &rect,
                        &graphene::Point::new(rect.x(), rect.y()),
                        &graphene::Point::new(rect.x(), rect.y() + rect.height()),
                        &[
                            gsk::ColorStop::new(0., rgba([56, 65, 79], 1.)),
                            gsk::ColorStop::new(0.58, rgba([42, 49, 62], 1.)),
                            gsk::ColorStop::new(1., rgba([32, 39, 50], 1.)),
                        ],
                    );
                    base.pop();
                    base.append_border(&shape, &[1.; 4], &[rgba([86, 98, 115], 1.); 4]);
                    let icon_name = function_icon(key.name);
                    let font = if icon_name.is_some() {
                        "Sans Bold 8"
                    } else if key.name.len() == 1 {
                        "Sans Bold 14"
                    } else {
                        "Sans Bold 10"
                    };
                    label.set_font_description(Some(&gtk::pango::FontDescription::from_string(
                        font,
                    )));
                    label.set_text(if key.name == "Space" {
                        "──────"
                    } else if key.name == "Power" {
                        ""
                    } else {
                        key.name
                    });
                    let (w, h) = label.pixel_size();
                    base.save();
                    base.translate(&graphene::Point::new(
                        rect.x()
                            + if icon_name.is_some() {
                                rect.width() - w as f32 - 2.
                            } else {
                                (rect.width() - w as f32) / 2.
                            },
                        rect.y()
                            + if icon_name.is_some() {
                                rect.height() - h as f32 - 1.
                            } else {
                                (rect.height() - h as f32) / 2.
                            },
                    ));
                    base.append_layout(&label, &rgba([221, 229, 241], 1.));
                    base.restore();
                    if let Some(name) = icon_name.filter(|name| theme.has_icon(name)) {
                        let icon = theme.lookup_icon(
                            name,
                            &[],
                            12,
                            1,
                            gtk::TextDirection::Ltr,
                            gtk::IconLookupFlags::FORCE_SYMBOLIC,
                        );
                        base.save();
                        base.translate(&graphene::Point::new(rect.x() + 3., rect.y() + 2.));
                        icon.snapshot(&base, 12., 12.);
                        base.restore();
                    }
                }
                base.to_node().expect("keyboard deck contains visible keys")
            });
            let scale = widget.scale_factor().clamp(1, 2);
            let raster_size = (widget.width() * scale, widget.height() * scale);
            if self.raster_size.replace(raster_size) != raster_size {
                self.base_layer.replace(None);
                self.texture.replace(None);
                self.lights.borrow_mut().fill_with(|| None);
                self.selections.borrow_mut().fill_with(|| None);
            }
            let (margin, _, units, _) = deck(f64::from(BOARD_WIDTH), f64::from(BOARD_HEIGHT));
            let opacity = f64::from(self.brightness.get()) / 100.;
            if self.texture.borrow().is_none() {
                let (w, h) = raster_size;
                let mut base_layer = self.base_layer.borrow_mut();
                if base_layer.is_none() {
                    *base_layer = Layer::rasterize(base, w, h).ok();
                }
                let mut lights = self.lights.borrow_mut();
                let mut selections = self.selections.borrow_mut();
                let selected = self.selected.get();
                if selections[selected].is_none() {
                    let zone = gtk::Snapshot::new();
                    for key in self
                        .keys
                        .iter()
                        .filter(|key| key.zone == selected && key.name != "Power")
                    {
                        let (rect, shape) = key_face(key);
                        zone.push_rounded_clip(&shape);
                        zone.append_color(&rgba([235, 245, 255], 0.16), &rect);
                        zone.pop();
                        zone.append_border(&shape, &[1.8; 4], &[rgba([230, 243, 255], 0.95); 4]);
                    }
                    selections[selected] = zone
                        .to_node()
                        .and_then(|node| Layer::rasterize(&node, w, h).ok());
                }
                if opacity > 0. {
                    for (index, paint) in self.paints.get().into_iter().enumerate() {
                        if lights[index].is_some() || tint(paint, 0.).is_none() {
                            continue;
                        }
                        let x = (margin + units * SPLITS[index]) as f32;
                        let width = (units * (SPLITS[index + 1] - SPLITS[index])) as f32;
                        let zone = gtk::Snapshot::new();
                        for key in self
                            .keys
                            .iter()
                            .filter(|key| key.zone == index && key.name != "Power")
                        {
                            let (rect, shape) = key_face(key);
                            let color = tint(paint, (rect.x() + rect.width() / 2. - x) / width)
                                .unwrap_or_default();
                            zone.append_outset_shadow(&shape, &rgba(color, 0.48), 0., 0., 0.4, 5.0);
                            zone.push_rounded_clip(&shape);
                            zone.append_color(&rgba(color, 0.12), &rect);
                            zone.pop();
                            zone.append_border(&shape, &[1.4; 4], &[rgba(color, 0.92); 4]);
                        }
                        lights[index] = zone
                            .to_node()
                            .and_then(|node| Layer::rasterize(&node, w, h).ok());
                    }
                }
                if let Some(base_layer) = base_layer.as_ref() {
                    self.texture.replace(compose_texture(
                        base_layer,
                        &lights,
                        opacity,
                        selections[selected].as_ref(),
                    ));
                }
            }
            let texture = self.texture.borrow();
            if let Some(texture) = texture.as_ref() {
                snapshot.append_texture(texture, &graphene::Rect::new(0., 0., width, height));
            }
            snapshot.save();
            snapshot.scale(width / BOARD_WIDTH, height / BOARD_HEIGHT);
            if texture.is_none() {
                snapshot.append_node(base);
            }
            for (index, paint) in self.paints.get().into_iter().enumerate() {
                let x = (margin + units * SPLITS[index]) as f32;
                let width = (units * (SPLITS[index + 1] - SPLITS[index])) as f32;
                let selected = self.selected.get() == index;
                let line = graphene::Rect::new(
                    x + 3.,
                    BOARD_HEIGHT - 10.,
                    width - 6.,
                    if selected { 4. } else { 2. },
                );
                let color =
                    if opacity > 0. { tint(paint, 0.5) } else { None }.unwrap_or([144, 156, 174]);
                snapshot.append_color(
                    &rgba(
                        if selected { [244, 248, 255] } else { color },
                        if selected { 1. } else { 0.75 },
                    ),
                    &line,
                );
            }
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct KeyboardDiagram(ObjectSubclass<keyboard_imp::KeyboardDiagram>)
        @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl KeyboardDiagram {
    fn new() -> Self {
        glib::Object::builder()
            .property("hexpand", true)
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .property(
                "tooltip-text",
                tr("点击键盘选择灯区", "Click the keyboard to select a zone"),
            )
            .build()
    }

    fn zone_at(&self, x: f64, y: f64) -> Option<usize> {
        let x = x * f64::from(BOARD_WIDTH) / f64::from(self.width());
        let y = y * f64::from(BOARD_HEIGHT) / f64::from(self.height());
        self.imp().keys.iter().find_map(|key| {
            let [left, top, w, h] = key.rect;
            ((left..=left + w).contains(&x) && (top..=top + h).contains(&y)).then_some(key.zone)
        })
    }

    fn set_colors(&self, paints: [Paint; 4], brightness: i32) {
        let previous = self.imp().paints.replace(paints);
        let brightness_changed = self.imp().brightness.replace(brightness) != brightness;
        if previous != paints {
            for (index, node) in self.imp().lights.borrow_mut().iter_mut().enumerate() {
                if previous[index] != paints[index] {
                    *node = None;
                }
            }
        }
        if previous != paints || brightness_changed {
            self.imp().texture.replace(None);
            self.queue_draw();
        }
    }

    fn select(&self, zone: usize) {
        if self.imp().selected.replace(zone) != zone {
            self.imp().texture.replace(None);
            self.queue_draw();
        }
    }
}

struct ZoneTile {
    button: gtk::ToggleButton,
    strip: ColorStrip,
    effect: gtk::Label,
}

pub(super) struct KeyboardPreview {
    pub(super) root: gtk::Box,
    diagram: KeyboardDiagram,
    tiles: [ZoneTile; 4],
    selected: Rc<Cell<usize>>,
}

impl KeyboardPreview {
    pub(super) fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        heading.append(&gtk::Image::from_icon_name("input-keyboard-symbolic"));
        heading.append(
            &gtk::Label::builder()
                .label(tr("选择灯区", "Select a zone"))
                .css_classes(["heading"])
                .build(),
        );
        root.append(&heading);
        let diagram = KeyboardDiagram::new();
        diagram.set_cursor_from_name(Some("pointer"));
        root.append(&diagram);

        let zones = gtk::Box::builder().homogeneous(true).spacing(8).build();
        zones.update_property(&[gtk::accessible::Property::Label(tr(
            "选择灯区",
            "Lighting zones",
        ))]);
        install_zone_style(&root.display());
        let tiles = ZONE_NAMES.map(|(zh, en)| {
            let name = tr(zh, en);
            let button = gtk::ToggleButton::builder()
                .css_classes(["corepilot-lighting-zone"])
                .hexpand(true)
                .build();
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let strip = ColorStrip::new(22, 5);
            tile.append(&strip);
            tile.append(
                &gtk::Label::builder()
                    .label(name)
                    .xalign(0.)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .css_classes(["heading"])
                    .build(),
            );
            let effect = gtk::Label::builder()
                .xalign(0.)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["caption", "dim-label"])
                .build();
            tile.append(&effect);
            button.set_child(Some(&tile));
            zones.append(&button);
            ZoneTile {
                button,
                strip,
                effect,
            }
        });
        for tile in &tiles[1..] {
            tile.button.set_group(Some(&tiles[0].button));
        }
        tiles[0].button.set_active(true);
        for (index, tile) in tiles.iter().enumerate() {
            let arrows = gtk::EventControllerKey::new();
            let previous = tiles[(index + 3) % 4].button.downgrade();
            let next = tiles[(index + 1) % 4].button.downgrade();
            arrows.connect_key_pressed(move |_, key, _, _| {
                let destination = match key {
                    gdk::Key::Left => &previous,
                    gdk::Key::Right => &next,
                    _ => return glib::Propagation::Proceed,
                };
                if let Some(button) = destination.upgrade() {
                    button.grab_focus();
                    button.set_active(true);
                }
                glib::Propagation::Stop
            });
            tile.button.add_controller(arrows);
        }
        root.append(&zones);
        root.append(
            &gtk::Label::builder()
                .label(tr(
                    "点击键盘或选择下方灯区。动态效果在实体键盘上播放。",
                    "Click the keyboard or choose a zone below. Effects play on the physical keyboard.",
                ))
                .wrap(true)
                .xalign(0.)
                .css_classes(["caption", "dim-label"])
                .build(),
        );
        let buttons = tiles.each_ref().map(|tile| tile.button.downgrade());
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .build();
        click.connect_released(move |gesture, _, x, y| {
            let zone = gesture
                .widget()
                .and_downcast::<KeyboardDiagram>()
                .and_then(|diagram| diagram.zone_at(x, y));
            if let Some(button) = zone.and_then(|i| buttons[i].upgrade()) {
                button.grab_focus();
                button.set_active(true);
            }
        });
        diagram.add_controller(click);
        Self {
            root,
            diagram,
            tiles,
            selected: Rc::new(Cell::new(0)),
        }
    }

    pub(super) fn connect_zone_selected(&self, callback: impl Fn(usize) + 'static) {
        let callback = Rc::new(callback);
        for (index, tile) in self.tiles.iter().enumerate() {
            let selected = self.selected.clone();
            let callback = callback.clone();
            let diagram = self.diagram.downgrade();
            tile.button.connect_toggled(move |button| {
                if button.is_active() && selected.replace(index) != index {
                    if let Some(diagram) = diagram.upgrade() {
                        diagram.select(index);
                    }
                    callback(index);
                }
            });
        }
    }

    pub(super) fn set_program(&self, program: &RgbProgram, selected: usize) {
        if self.selected.replace(selected) != selected {
            self.tiles[selected].button.set_active(true);
        }
        self.diagram.select(selected);
        for (tile, zone) in self.tiles.iter().zip(&program.zones) {
            let effect = effect_label(&zone.effect);
            if tile.effect.text() != effect {
                tile.effect.set_label(effect);
                tile.button.set_tooltip_text(Some(effect));
                tile.button
                    .update_property(&[gtk::accessible::Property::Description(effect)]);
            }
        }
        self.set_colors(program);
    }

    pub(super) fn set_colors(&self, program: &RgbProgram) {
        let paints = program
            .zones
            .each_ref()
            .map(|zone| Paint::for_zone(zone, program.brightness));
        self.diagram.set_colors(
            program
                .zones
                .each_ref()
                .map(|zone| Paint::for_zone(zone, 100)),
            program.brightness,
        );
        for (tile, paint) in self.tiles.iter().zip(paints) {
            tile.strip.set_paint(paint);
        }
    }
}

fn install_zone_style(display: &gdk::Display) {
    thread_local! {
        static STYLE: OnceCell<()> = const { OnceCell::new() };
    }
    STYLE.with(|installed| {
        installed.get_or_init(|| {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(
                r#"
                button.corepilot-lighting-zone {
                    padding: 11px;
                    min-width: 0;
                    border-radius: 12px;
                    border: 1px solid alpha(@window_fg_color, 0.12);
                    background: @card_bg_color;
                    color: @card_fg_color;
                    box-shadow: none;
                    transition: none;
                }
                button.corepilot-lighting-zone:hover {
                    background: mix(@card_bg_color, @card_fg_color, 0.07);
                }
                button.corepilot-lighting-zone:checked {
                    border-color: @accent_bg_color;
                    box-shadow: inset 0 0 0 1px @accent_bg_color;
                }
                button.corepilot-lighting-zone:focus-visible {
                    outline: 2px solid @accent_bg_color;
                    outline-offset: 2px;
                }
                button.corepilot-lighting-zone:disabled {
                    opacity: 0.55;
                }
            "#,
            );
            gtk::style_context_add_provider_for_display(
                display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        });
    });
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
    fn static_preview_represents_off_brightness_and_configured_effects() {
        let mut zone = RgbProgram::default().zones[0].clone();
        zone.color = "#FF8040".into();
        zone.color2 = "#0080FC".into();
        for effect in ["static", "pulse", "wave", "flash"] {
            zone.effect = effect.into();
            assert_eq!(Paint::for_zone(&zone, 50), Paint::Solid([128, 64, 32]));
        }
        zone.effect = "morph".into();
        assert_eq!(
            Paint::for_zone(&zone, 50),
            Paint::Gradient([[128, 64, 32], [0, 64, 126]])
        );
        zone.effect = "spectrum".into();
        assert_eq!(Paint::for_zone(&zone, 100), Paint::Spectrum(RAINBOW));
        assert_eq!(Paint::for_zone(&zone, 0), Paint::Off);
        zone.effect = "off".into();
        assert_eq!(Paint::for_zone(&zone, 100), Paint::Off);
    }

    fn wait_for_gui(milliseconds: u64) {
        let loop_ = glib::MainLoop::new(None, false);
        let quit = loop_.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(milliseconds), move || {
            quit.quit()
        });
        loop_.run();
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn fan_keeps_rotating_while_a_dialog_is_visible() {
        use libadwaita::prelude::{AdwApplicationWindowExt, AdwDialogExt};

        gtk::test_synced(|| {
            libadwaita::init().unwrap();
            let fan = Fan::new();
            let window = libadwaita::ApplicationWindow::builder()
                .content(&fan.area)
                .default_width(420)
                .default_height(300)
                .build();
            let settings = window.settings();
            let animations = settings.is_gtk_enable_animations();
            settings.set_gtk_enable_animations(true);
            window.present();
            let dialog = libadwaita::Dialog::new();
            dialog.present(Some(&window));
            assert!(window.visible_dialog().is_some());
            fan.set_speed(Some(2400.));
            for _ in 0..4 {
                gtk::test_widget_wait_for_draw(&window);
            }
            assert!(fan.rotor.angle.get() > 0.);
            let scale = fan.rotor.image.borrow().as_ref().unwrap().scale;
            assert_eq!(scale, fan.area.scale_factor() * 2);
            fan.set_speed(Some(0.));
            assert!(fan.rotor.tick.borrow().is_none());
            dialog.force_close();
            settings.set_gtk_enable_animations(animations);
            window.destroy();
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn lighting_zone_selection_and_idle_frames() {
        gtk::test_synced(|| {
            libadwaita::init().unwrap();
            let preview = KeyboardPreview::new();
            let window = gtk::Window::builder()
                .child(&preview.root)
                .default_width(420)
                .default_height(250)
                .build();
            let picks = Rc::new(RefCell::new(Vec::new()));
            let selected = picks.clone();
            preview.connect_zone_selected(move |index| selected.borrow_mut().push(index));
            let mut program = RgbProgram::default();
            program.zones[2].effect = "wave".into();
            program.zones[3].effect = "flash".into();
            preview.set_program(&program, 0);
            window.present();
            wait_for_gui(150);

            assert!(preview.diagram.imp().keys.len() >= 98);
            let controllers = preview.diagram.observe_controllers();
            let click = (0..controllers.n_items())
                .filter_map(|i| controllers.item(i))
                .find_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
                .unwrap();
            let [x, y, w, h] = preview
                .diagram
                .imp()
                .keys
                .iter()
                .find(|key| key.zone == 1)
                .unwrap()
                .rect;
            let x = (x + w / 2.) * f64::from(preview.diagram.width()) / f64::from(BOARD_WIDTH);
            let y = (y + h / 2.) * f64::from(preview.diagram.height()) / f64::from(BOARD_HEIGHT);
            assert_eq!(preview.diagram.zone_at(x, y), Some(1));
            click.emit_by_name::<()>("released", &[&1i32, &x, &y]);
            assert!(preview.tiles[1].button.is_active());
            assert_eq!(preview.diagram.imp().selected.get(), 1);
            assert_eq!(&*picks.borrow(), &[1]);
            picks.borrow_mut().clear();

            preview.tiles[2].button.emit_clicked();
            assert_eq!(&*picks.borrow(), &[2]);
            assert!(preview.tiles[2].button.is_active());
            preview.tiles[2].button.emit_clicked();
            assert!(preview.tiles[2].button.is_active());
            assert_eq!(picks.borrow().len(), 1);

            let controllers = preview.tiles[2].button.observe_controllers();
            let arrows = (0..controllers.n_items())
                .filter_map(|i| controllers.item(i))
                .find_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
                .unwrap();
            assert!(arrows.emit_by_name::<bool>(
                "key-pressed",
                &[&gdk::Key::Right, &0u32, &gdk::ModifierType::empty()]
            ));
            assert!(preview.tiles[3].button.is_active());
            assert_eq!(preview.diagram.imp().selected.get(), 3);
            assert_eq!(
                gtk::prelude::GtkWindowExt::focus(&window).as_ref(),
                Some(preview.tiles[3].button.upcast_ref()),
            );
            assert_eq!(&*picks.borrow(), &[2, 3]);

            for index in 0..4 {
                let [x, y, w, h] = preview
                    .diagram
                    .imp()
                    .keys
                    .iter()
                    .find(|key| key.zone == index && key.name != "Power")
                    .unwrap()
                    .rect;
                let x = (x + w / 2.) * f64::from(preview.diagram.width()) / f64::from(BOARD_WIDTH);
                let y =
                    (y + h / 2.) * f64::from(preview.diagram.height()) / f64::from(BOARD_HEIGHT);
                click.emit_by_name::<()>("released", &[&1i32, &x, &y]);
                assert_eq!(preview.diagram.imp().selected.get(), index);
                assert!(preview.tiles[index].button.is_active());
                wait_for_gui(40);
                let diagram = preview.diagram.imp();
                let layers = diagram.selections.borrow();
                let layer = layers[index].as_ref().expect("selection is cached");
                let (raster_width, raster_height) = diagram.raster_size.get();
                let stride = layer.surface.stride() as usize;
                layer.surface.flush();
                layer
                    .surface
                    .with_data(|pixels| {
                        for key in &diagram.keys {
                            let [x, y, width, height] = key.rect;
                            let x = ((x + width / 2.) * f64::from(raster_width)
                                / f64::from(BOARD_WIDTH)
                                - layer.x)
                                .floor() as i32;
                            let y = ((y + height / 2.) * f64::from(raster_height)
                                / f64::from(BOARD_HEIGHT)
                                - layer.y)
                                .floor() as i32;
                            let alpha = if x >= 0
                                && y >= 0
                                && x < layer.surface.width()
                                && y < layer.surface.height()
                            {
                                let pixel = y as usize * stride + x as usize * 4;
                                #[cfg(target_endian = "little")]
                                let alpha = pixel + 3;
                                #[cfg(target_endian = "big")]
                                let alpha = pixel;
                                pixels[alpha]
                            } else {
                                0
                            };
                            assert_eq!(
                                alpha > 0,
                                key.zone == index && key.name != "Power",
                                "zone {index}, key {}",
                                key.name
                            );
                        }
                    })
                    .unwrap();
                if let Some(dir) = std::env::var_os("COREPILOT_ZONE_CAPTURE_DIR") {
                    let snap = gtk::Snapshot::new();
                    window.snapshot_child(&preview.root, &snap);
                    let bounds =
                        graphene::Rect::new(0., 0., window.width() as f32, window.height() as f32);
                    window
                        .renderer()
                        .unwrap()
                        .render_texture(&snap.to_node().unwrap(), Some(&bounds))
                        .save_to_png(
                            std::path::PathBuf::from(dir).join(format!("zone-{index}.png")),
                        )
                        .unwrap();
                }
            }
            picks.borrow_mut().clear();

            preview.set_program(&program, 0);
            assert!(preview.tiles[0].button.is_active());
            assert!(picks.borrow().is_empty());
            let count = Rc::new(Cell::new(0));
            let after_paint = count.clone();
            let clock = window.frame_clock().unwrap();
            let handler =
                clock.connect_after_paint(move |_| after_paint.set(after_paint.get() + 1));
            wait_for_gui(150);
            count.set(0);
            preview.set_program(&program, 0);
            program.zones[3].duration = 600;
            preview.set_program(&program, 0);
            wait_for_gui(350);
            assert_eq!(
                count.get(),
                0,
                "idle effects and timing edits should leave the preview unchanged"
            );
            program.brightness = 65;
            preview.set_colors(&program);
            wait_for_gui(100);
            assert!(
                count.get() > 0,
                "changing brightness should redraw the preview"
            );
            clock.disconnect(handler);
            window.close();
        });
    }
}
