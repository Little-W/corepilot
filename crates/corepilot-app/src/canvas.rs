// SPDX-License-Identifier: GPL-3.0-only
//! Cairo widget backed by a cached GPU-uploadable `gdk::MemoryTexture`.

use gtk4::{self as gtk, cairo, gdk, glib, prelude::*, subclass::prelude::*};
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type DrawFn = Rc<dyn Fn(&gtk::Widget, &cairo::Context, i32, i32)>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct ThemeKey {
    fg: [u32; 4],
    accent: [u32; 4],
    dark: bool,
}

impl ThemeKey {
    fn current(widget: &gtk::Widget) -> Self {
        let fg = widget.color();
        let style = adw::StyleManager::default();
        let accent = style.accent_color_rgba();
        Self {
            fg: [
                fg.red().to_bits(),
                fg.green().to_bits(),
                fg.blue().to_bits(),
                fg.alpha().to_bits(),
            ],
            accent: [
                accent.red().to_bits(),
                accent.green().to_bits(),
                accent.blue().to_bits(),
                accent.alpha().to_bits(),
            ],
            dark: style.is_dark(),
        }
    }
}

struct Cache {
    width: i32,
    height: i32,
    scale: i32,
    theme: ThemeKey,
    texture: gdk::MemoryTexture,
}

fn render(
    widget: &gtk::Widget,
    width: i32,
    height: i32,
    scale: i32,
    draw_fn: &dyn Fn(&gtk::Widget, &cairo::Context, i32, i32),
) -> Option<gdk::MemoryTexture> {
    let px_w = width.checked_mul(scale)?;
    let px_h = height.checked_mul(scale)?;
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, px_w, px_h).ok()?;
    surface.set_device_scale(f64::from(scale), f64::from(scale));
    let cr = cairo::Context::new(&surface).ok()?;
    draw_fn(widget, &cr, width, height);
    cr.status().ok()?;
    drop(cr);
    let stride = usize::try_from(surface.stride()).ok()?;
    let data = surface.take_data().ok()?;
    let bytes = glib::Bytes::from_owned(data);
    let format = if cfg!(target_endian = "little") {
        gdk::MemoryFormat::B8g8r8a8Premultiplied
    } else {
        gdk::MemoryFormat::A8r8g8b8Premultiplied
    };
    Some(gdk::MemoryTexture::new(px_w, px_h, format, &bytes, stride))
}

glib::wrapper! {
    pub struct CachedCanvas(ObjectSubclass<imp::CachedCanvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for CachedCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl CachedCanvas {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn set_content_width(&self, width: i32) {
        if self.imp().content_width.replace(width) != width {
            self.queue_resize();
        }
    }

    pub fn set_content_height(&self, height: i32) {
        if self.imp().content_height.replace(height) != height {
            self.queue_resize();
        }
    }

    pub fn set_draw_func(&self, f: impl Fn(&gtk::Widget, &cairo::Context, i32, i32) + 'static) {
        *self.imp().draw_fn.borrow_mut() = Some(Rc::new(f));
        self.invalidate();
    }

    /// Notify the canvas when inputs captured by the drawing callback change.
    /// GTK can request a new snapshot without changing those inputs.
    pub fn invalidate(&self) {
        if !self.imp().dirty.replace(true) && self.is_mapped() {
            self.queue_draw();
        }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct CachedCanvas {
        pub content_width: Cell<i32>,
        pub content_height: Cell<i32>,
        pub dirty: Cell<bool>,
        pub draw_fn: RefCell<Option<DrawFn>>,
        pub(super) cache: RefCell<Option<Cache>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CachedCanvas {
        const NAME: &'static str = "CorePilotCachedCanvas";
        type Type = super::CachedCanvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for CachedCanvas {}

    impl WidgetImpl for CachedCanvas {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = match orientation {
                gtk::Orientation::Horizontal => self.content_width.get().max(0),
                gtk::Orientation::Vertical => self.content_height.get().max(0),
                _ => 0,
            };
            (size, size, -1, -1)
        }

        fn map(&self) {
            self.parent_map();
            if self.dirty.get() {
                self.obj().queue_draw();
            }
        }

        fn unmap(&self) {
            self.parent_unmap();
            self.cache.borrow_mut().take();
            self.dirty.set(true);
        }

        fn system_setting_changed(&self, settings: &gtk::SystemSetting) {
            self.parent_system_setting_changed(settings);
            self.obj().invalidate();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let w = obj.width();
            let h = obj.height();
            if w <= 0 || h <= 0 {
                return;
            }
            let scale = obj.scale_factor().max(1);
            let theme = ThemeKey::current(obj.upcast_ref());
            let needs_rebuild = self.dirty.get()
                || self.cache.borrow().as_ref().is_none_or(|c| {
                    c.width != w || c.height != h || c.scale != scale || c.theme != theme
                });
            if needs_rebuild {
                let Some(draw_fn) = self.draw_fn.borrow().clone() else {
                    return;
                };
                self.dirty.set(false);
                let built = render(obj.upcast_ref(), w, h, scale, &*draw_fn).map(|texture| Cache {
                    width: w,
                    height: h,
                    scale,
                    theme,
                    texture,
                });
                *self.cache.borrow_mut() = built;
            }
            let bounds = gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
            if let Some(cache) = self.cache.borrow().as_ref() {
                snapshot.append_texture(&cache.texture, &bounds);
            } else if let Some(draw_fn) = self.draw_fn.borrow().clone() {
                draw_fn(obj.upcast_ref(), &snapshot.append_cairo(&bounds), w, h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display"]
    fn cache_tracks_content_size_and_remapping() {
        gtk::test_synced(|| {
            adw::init().unwrap();
            let canvas = CachedCanvas::new();
            canvas.set_content_width(64);
            canvas.set_content_height(32);
            assert_eq!(canvas.measure(gtk::Orientation::Horizontal, -1).0, 64);
            assert_eq!(canvas.measure(gtk::Orientation::Vertical, -1).0, 32);
            let draws = Rc::new(Cell::new(0));
            let count = draws.clone();
            canvas.set_draw_func(move |_, cr, _, _| {
                count.set(count.get() + 1);
                cr.set_source_rgba(1., 0., 0., 0.5);
                cr.paint().unwrap();
            });
            let window = gtk::Window::builder().child(&canvas).build();
            window.present();
            gtk::test_widget_wait_for_draw(&window);
            assert_eq!(draws.get(), 1);
            let texture = || {
                canvas
                    .imp()
                    .cache
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .texture
                    .clone()
            };
            let first = texture();
            assert_eq!(first.width(), canvas.width() * canvas.scale_factor());
            assert_eq!(first.height(), canvas.height() * canvas.scale_factor());
            let stride = first.width() as usize * 4;
            let mut pixels = vec![0; stride * first.height() as usize];
            first.download(&mut pixels, stride);
            assert_eq!(pixels[..4], 0x80800000_u32.to_ne_bytes());

            canvas.queue_draw();
            gtk::test_widget_wait_for_draw(&window);
            assert_eq!(texture(), first);
            assert_eq!(draws.get(), 1);
            for _ in 0..10 {
                canvas.invalidate();
            }
            gtk::test_widget_wait_for_draw(&window);
            assert_eq!(draws.get(), 2);
            assert_ne!(texture(), first);

            canvas.set_visible(false);
            assert!(canvas.imp().cache.borrow().is_none());
            canvas.invalidate();
            canvas.set_visible(true);
            gtk::test_widget_wait_for_draw(&window);
            assert_eq!(draws.get(), 3);
            window.destroy();
        });
    }
}
