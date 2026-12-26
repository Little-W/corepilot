// SPDX-License-Identifier: GPL-3.0-only
//! Sidebar symbols share an 18-unit grid and inherit the GTK foreground color.

use gtk4::{self as gtk, gdk, glib, gsk, prelude::*, subclass::prelude::*};

const SIZE: i32 = 18;
const WEIGHT: f32 = 1.65;

#[derive(Clone, Copy)]
pub(super) struct Icon(&'static str);

impl Icon {
    pub const OVERVIEW: Self = Self(
        "M3 2H6Q7 2 7 3V6Q7 7 6 7H3Q2 7 2 6V3Q2 2 3 2Z
         M12 2H15Q16 2 16 3V6Q16 7 15 7H12Q11 7 11 6V3Q11 2 12 2Z
         M3 11H6Q7 11 7 12V15Q7 16 6 16H3Q2 16 2 15V12Q2 11 3 11Z
         M12 11H15Q16 11 16 12V15Q16 16 15 16H12Q11 16 11 15V12Q11 11 12 11Z",
    );
    pub const PROCESSES: Self = Self("M2 3.5H3.5M7 3.5H16M2 9H3.5M7 9H16M2 14.5H3.5M7 14.5H16");
    pub const SERVICES: Self = Self(
        "M7.5 1.5H10.5L11 3.4L12.7 4.4L14.6 3.9L16.1 6.5L14.7 7.9V10.1L16.1 11.5L14.6 14.1L12.7 13.6L11 14.6L10.5 16.5H7.5L7 14.6L5.3 13.6L3.4 14.1L1.9 11.5L3.3 10.1V7.9L1.9 6.5L3.4 3.9L5.3 4.4L7 3.4Z
         M11.4 9A2.4 2.4 0 1 1 6.6 9A2.4 2.4 0 1 1 11.4 9Z",
    );
    pub const DEVICES: Self = Self(
        "M3.5 3H14.5Q16 3 16 4.5V11Q16 12.5 14.5 12.5H3.5Q2 12.5 2 11V4.5Q2 3 3.5 3Z
         M9 12.5V15.5M5.5 15.5H12.5",
    );
    pub const RESOURCES: Self = Self("M2 2V14.5Q2 16 3.5 16H16M5.5 12V8M10 12V3M14.5 12V6");
    pub const PROFILES: Self = Self(
        "M3 14A7.3 7.3 0 1 1 15 14M9 4V5.5M3.6 6.4L4.7 7.5M9 11.8L13.6 6.4
         M10.2 12A1.2 1.2 0 1 1 7.8 12A1.2 1.2 0 1 1 10.2 12Z",
    );
    pub const RULES: Self = Self(
        "M2 7V6Q2 4 4 4H15.5M12.5 1L15.5 4L12.5 7M16 11V12Q16 14 14 14H2.5M5.5 11L2.5 14L5.5 17",
    );
    pub const FREQUENCY: Self = Self("M1.5 9H4.5L7.3 2L10.7 16L13.5 9H16.5");
    pub const POWER: Self = Self(
        "M5 10V4A2.5 2.5 0 0 1 10 4V10A3.6 3.6 0 1 1 5 10Z
         M7.5 8V13M13.5 4H16M13.5 8H15",
    );
    pub const VOLTAGE: Self = Self("M10.2 1.5L2.6 10H8L7.8 16.5L15.4 8H10Z");
    pub const GPU: Self = Self(
        "M1.5 2.5H3V15.5M3 4H15Q16.5 4 16.5 5.5V11.5Q16.5 13 15 13H3
         M6 13V15H11V13M10.5 8.5A2.3 2.3 0 1 1 5.9 8.5A2.3 2.3 0 1 1 10.5 8.5Z
         M13.5 7V10",
    );
    pub const COOLING: Self = Self(
        "M10.6 9A1.6 1.6 0 1 1 7.4 9A1.6 1.6 0 1 1 10.6 9Z
         M7.6 8.2C3.5 4.8 7 1.2 10.4 1.7C13 2.1 9 5.7 9.6 7.5
         M9.8 7.6C13.2 3.5 16.8 7 16.3 10.4C15.9 13 12.3 9 10.5 9.6
         M10.4 9.8C14.5 13.2 11 16.8 7.6 16.3C5 15.9 9 12.3 8.4 10.5
         M8.2 10.4C4.8 14.5 1.2 11 1.7 7.6C2.1 5 5.7 9 7.5 8.4",
    );
    pub const KEYBOARD: Self = Self(
        "M3 4H15Q16.5 4 16.5 5.5V12.5Q16.5 14 15 14H3Q1.5 14 1.5 12.5V5.5Q1.5 4 3 4Z
         M4.6 7.5H4.7M7.5 7.5H7.6M10.4 7.5H10.5M13.3 7.5H13.4M6 10.7H12",
    );
    pub const FIRMWARE: Self = Self(
        "M5.5 4H12.5Q14 4 14 5.5V12.5Q14 14 12.5 14H5.5Q4 14 4 12.5V5.5Q4 4 5.5 4Z
         M7 7H11V11H7ZM7 1.5V4M11 1.5V4M7 14V16.5M11 14V16.5M1.5 7H4M1.5 11H4M14 7H16.5M14 11H16.5",
    );
    pub const THREADS: Self = Self(
        "M4 6V12M4 9H9Q14 9 14 5.8M6 4A2 2 0 1 1 2 4A2 2 0 1 1 6 4Z
         M6 14A2 2 0 1 1 2 14A2 2 0 1 1 6 14ZM16 4A2 2 0 1 1 12 4A2 2 0 1 1 16 4Z",
    );
    pub const REGISTERS: Self = Self(
        "M3.5 2.5H14.5Q16 2.5 16 4V14Q16 15.5 14.5 15.5H3.5Q2 15.5 2 14V4Q2 2.5 3.5 2.5Z
         M2 9H16M5 5.8H5.2M9 5.8H13M5 12.2H5.2M9 12.2H13",
    );
    pub const BENCH: Self =
        Self("M6 1.8H12M7 2V7L2.6 13.7Q1.5 16 4.2 16H13.8Q16.5 16 15.4 13.7L11 7V2M5 10.5H13");
    pub const PREFERENCES: Self = Self(
        "M2 5H4M8 5H16M2 13H10M14 13H16
         M8 5A2 2 0 1 1 4 5A2 2 0 1 1 8 5ZM14 13A2 2 0 1 1 10 13A2 2 0 1 1 14 13Z",
    );
    pub const PIN: Self = Self("M5 2H13M6 2V7L3 10V11H15V10L12 7V2M9 11V16");
    pub const NEXT: Self = Self("M7 4L12 9L7 14");
    pub const UP: Self = Self("M4 11L9 6L14 11");
    pub const RETRY: Self = Self("M16 2V7H11M15.8 7A7 7 0 1 0 15.4 12");
    pub const BALANCED: Self =
        Self("M9 2V16M5.5 16H12.5M2 4H16M4.5 4L1.5 11H7.5L4.5 4M13.5 4L10.5 11H16.5L13.5 4");
    const SAVER: Self = Self("M4 14C1 3 11 5 16 2C16 11 13 17 4 14ZM2 16L11 8");
    const BATTERY: Self = Self(
        "M6 3.5H12Q13.5 3.5 13.5 5V14.5Q13.5 16 12 16H6Q4.5 16 4.5 14.5V5Q4.5 3.5 6 3.5Z
         M7 1.3H11M7.5 9V13M10.5 9V13",
    );

    pub fn profile(icon_name: &str) -> Self {
        match icon_name {
            "power-profile-performance-symbolic" => Self::PROFILES,
            "power-profile-balanced-symbolic" => Self::BALANCED,
            "power-profile-power-saver-symbolic" => Self::SAVER,
            "battery-good-symbolic" => Self::BATTERY,
            _ => Self::PREFERENCES,
        }
    }

    pub fn paintable(self) -> Symbol {
        let symbol: Symbol = glib::Object::new();
        let path = gsk::Path::parse(self.0).expect("invalid sidebar icon");
        symbol.imp().path.set(path).unwrap();
        symbol
    }

    pub fn image(self) -> gtk::Image {
        let image = gtk::Image::from_paintable(Some(&self.paintable()));
        image.set_pixel_size(SIZE);
        image.set_valign(gtk::Align::Center);
        image
    }
}

glib::wrapper! {
    pub struct Symbol(ObjectSubclass<imp::Symbol>)
        @implements gdk::Paintable, gtk::SymbolicPaintable;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display"]
    fn sidebar_icons_share_a_canvas_and_each_page_has_one_entry() {
        gtk::test_synced(|| {
            libadwaita::init().unwrap();
            let mut pages = std::collections::HashSet::new();
            let mut icons = vec![
                Icon::PIN,
                Icon::NEXT,
                Icon::UP,
                Icon::RETRY,
                Icon::BALANCED,
                Icon::SAVER,
                Icon::BATTERY,
            ];
            for (_, items) in super::super::sections() {
                for (page, _, icon) in items {
                    assert!(pages.insert(page), "{page}");
                    icons.push(icon);
                }
            }
            assert!(pages.contains("bios_regs"));
            for icon in icons {
                let symbol = icon.paintable();
                assert_eq!(symbol.intrinsic_width(), SIZE);
                assert_eq!(symbol.intrinsic_height(), SIZE);
                let bounds = symbol.imp().path.get().unwrap().bounds().unwrap();
                let margin = WEIGHT / 2.;
                assert!(bounds.x() >= margin && bounds.y() >= margin, "{}", icon.0);
                assert!(
                    bounds.x() + bounds.width() + margin <= SIZE as f32,
                    "{}",
                    icon.0
                );
                assert!(
                    bounds.y() + bounds.height() + margin <= SIZE as f32,
                    "{}",
                    icon.0
                );
            }
        });
    }
}

mod imp {
    use super::*;
    use std::cell::OnceCell;

    #[derive(Default)]
    pub struct Symbol {
        pub path: OnceCell<gsk::Path>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Symbol {
        const NAME: &'static str = "CorePilotSidebarSymbol";
        type Type = super::Symbol;
        type Interfaces = (gdk::Paintable, gtk::SymbolicPaintable);
    }

    impl ObjectImpl for Symbol {}

    impl PaintableImpl for Symbol {
        fn flags(&self) -> gdk::PaintableFlags {
            gdk::PaintableFlags::SIZE | gdk::PaintableFlags::CONTENTS
        }
        fn intrinsic_width(&self) -> i32 {
            SIZE
        }
        fn intrinsic_height(&self) -> i32 {
            SIZE
        }
        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            self.snapshot_symbolic(snapshot, width, height, &[]);
        }
    }

    impl SymbolicPaintableImpl for Symbol {
        fn snapshot_symbolic(
            &self,
            snapshot: &gdk::Snapshot,
            width: f64,
            height: f64,
            colors: &[gdk::RGBA],
        ) {
            let snapshot = snapshot.downcast_ref::<gtk::Snapshot>().unwrap();
            let stroke = gsk::Stroke::new(WEIGHT);
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            let color = colors.first().copied().unwrap_or(gdk::RGBA::BLACK);
            snapshot.save();
            snapshot.scale(width as f32 / SIZE as f32, height as f32 / SIZE as f32);
            snapshot.append_stroke(self.path.get().unwrap(), &stroke, &color);
            snapshot.restore();
        }
    }
}
