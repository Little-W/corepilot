// SPDX-License-Identifier: GPL-3.0-only
//! libadwaita wheel animation. Touchpad scrolling stays with GTK.

use crate::shell::{APPS, SERVICES};
use adw::prelude::*;
use gtk4::{self as gtk, gdk, glib};
use libadwaita as adw;
use std::{cell::RefCell, rc::Rc, time::Duration};

#[derive(Debug, PartialEq)]
enum Route {
    Native,
    Wheel,
    Edge(f64),
}

#[derive(Clone, Copy)]
struct Viewport {
    value: f64,
    lower: f64,
    upper: f64,
    page: f64,
}

impl Viewport {
    fn read(adj: &gtk::Adjustment) -> Self {
        Self {
            value: adj.value(),
            lower: adj.lower(),
            upper: adj.upper(),
            page: adj.page_size(),
        }
    }

    fn end(self) -> f64 {
        (self.upper - self.page).max(self.lower)
    }

    fn clamp(self, v: f64) -> f64 {
        v.clamp(self.lower, self.end())
    }

    fn edge(self, delta: f64) -> f64 {
        if delta < 0.0 { self.lower } else { self.end() }
    }

    fn wheel_step(self) -> f64 {
        // Logical pixels per detent. Keep at least two thirds of a short viewport in view.
        120.0_f64.min(self.page / 3.0)
    }

    fn route(self, delta: f64, unit: gdk::ScrollUnit) -> Route {
        let edge = self.edge(delta);
        let wheel = unit == gdk::ScrollUnit::Wheel;
        // Consume excess travel only at the outermost boundary so a reversal
        // can move immediately without waiting for GTK's overscroll animation.
        if self.value == edge || (!wheel && delta.abs() >= (edge - self.value).abs()) {
            Route::Edge(edge)
        } else if wheel && self.page > 0.0 {
            // AdwAnimation applies the same target immediately when animations are disabled.
            Route::Wheel
        } else {
            Route::Native
        }
    }
}

fn pointer_widget(controller: &gtk::EventControllerScroll) -> Option<gtk::Widget> {
    let event = controller.current_event()?;
    let surface = event.surface()?;
    let native = gtk::Native::for_surface(&surface)?;
    let (x, y) = event.position().or_else(|| {
        let seat = event.seat().or_else(|| surface.display().default_seat())?;
        let (x, y, _) = surface.device_position(&seat.pointer()?)?;
        Some((x, y))
    })?;
    let (tx, ty) = native.surface_transform();
    native.pick(x - tx, y - ty, gtk::PickFlags::DEFAULT)
}

fn find_area(
    mut widget: gtk::Widget,
    horizontal: bool,
    delta: f64,
) -> Option<(gtk::ScrolledWindow, gtk::Adjustment)> {
    let mut boundary = None;
    loop {
        if widget.is::<gtk::Range>() || widget.is::<gtk::SpinButton>() {
            let controllers = widget.observe_controllers();
            if (0..controllers.n_items()).any(|i| {
                controllers
                    .item(i)
                    .and_downcast::<gtk::EventControllerScroll>()
                    .is_some_and(|c| c.propagation_phase() != gtk::PropagationPhase::None)
            }) {
                return None;
            }
        }
        if let Some(area) = widget.downcast_ref::<gtk::ScrolledWindow>() {
            let (policy, adj) = if horizontal {
                (area.hscrollbar_policy(), area.hadjustment())
            } else {
                (area.vscrollbar_policy(), area.vadjustment())
            };
            let view = Viewport::read(&adj);
            if policy != gtk::PolicyType::Never && view.end() > view.lower {
                let target = Some((area.clone(), adj));
                if view.value != view.edge(delta) {
                    return target;
                }
                boundary = target;
            }
        }
        if widget.is::<gtk::Native>() {
            break;
        }
        let Some(parent) = widget.parent() else {
            break;
        };
        widget = parent;
    }
    boundary
}

struct Gesture {
    area: glib::WeakRef<gtk::ScrolledWindow>,
    adjustment: glib::WeakRef<gtk::Adjustment>,
    animation: adw::SpringAnimation,
    integral_rows: bool,
    last_delta: f64,
    pending: Option<f64>,
    origin: f64,
    painted: f64,
    upper: f64,
}

impl Gesture {
    fn new(driver: &Rc<Driver>, area: &gtk::ScrolledWindow, adj: &gtk::Adjustment) -> Self {
        let weak = Rc::downgrade(driver);
        let target = adw::CallbackAnimationTarget::new(move |distance| {
            if let Some(driver) = weak.upgrade() {
                driver.apply_distance(distance);
            }
        });
        // AdwCarousel's critically damped scroll parameters, in logical pixels.
        let params = adw::SpringParams::new(1.0, 0.5, 500.0);
        let animation = adw::SpringAnimation::new(area, 0.0, 0.0, params, target);
        animation.set_clamp(true);
        animation.set_epsilon(0.5);
        let weak = Rc::downgrade(driver);
        animation.connect_value_notify(move |spring| {
            if let Some(driver) = weak.upgrade() {
                let extend = driver
                    .gesture
                    .borrow_mut()
                    .as_mut()
                    .is_some_and(|g| g.extend(spring));
                if extend {
                    spring.play();
                }
            }
        });
        let weak = Rc::downgrade(driver);
        animation.connect_done(move |_| {
            if let Some(driver) = weak.upgrade() {
                driver.sync_tables();
            }
        });
        Self {
            area: area.downgrade(),
            adjustment: adj.downgrade(),
            animation,
            integral_rows: area.child().is_some_and(|w| {
                w.is::<gtk::ColumnView>() || w.is::<gtk::GridView>() || w.is::<gtk::ListView>()
            }),
            last_delta: 0.0,
            pending: None,
            origin: adj.value(),
            painted: adj.value(),
            upper: adj.upper(),
        }
    }

    fn playing(&self) -> bool {
        self.animation.state() == adw::AnimationState::Playing
    }

    // Virtual lists refine their row heights as they scroll. Shift the origin
    // with the visible row, but let independent scrollbar changes take over.
    fn follow_layout(&mut self, view: Viewport) -> bool {
        let shift = view.value - self.painted;
        if !self.integral_rows {
            return shift == 0.0;
        }
        let resized = (view.upper - self.upper).abs();
        self.upper = view.upper;
        if resized > 0.0 && shift.abs() <= resized + 1.0 {
            self.origin += shift;
            self.painted = view.value;
            return true;
        }
        shift.abs() <= 1.0
    }

    fn retarget(&mut self, view: Viewport, delta: f64) -> bool {
        let step = delta * view.wheel_step();
        let mut target = view.value;
        if self.last_delta * delta > 0.0 && self.follow_layout(view) {
            if self.playing() {
                // Let the current frame advance even when wheel events arrive
                // faster than the display refreshes.
                let distance = self.pending.unwrap_or_else(|| self.animation.value_to());
                self.pending = Some(view.clamp(self.origin + distance + step) - self.origin);
                return false;
            }
            if self.integral_rows && view.value == self.painted {
                // Carry subpixel wheel steps across completed gestures.
                target = self.origin + self.animation.value_to();
            }
        }
        self.pending = None;
        self.last_delta = delta;
        self.origin = view.value;
        self.painted = view.value;
        self.upper = view.upper;
        self.animation.set_initial_velocity(0.0);
        self.animation
            .set_value_to(view.clamp(target + step) - view.value);
        true
    }

    fn extend(&mut self, spring: &adw::SpringAnimation) -> bool {
        if spring != &self.animation {
            return false;
        }
        let Some(target) = self.pending.take() else {
            return false;
        };
        if target == spring.value_to() {
            return false;
        }
        let distance = spring.value();
        self.origin += distance;
        spring.set_initial_velocity(spring.velocity());
        spring.set_value_to(target - distance);
        true
    }

    fn position(&mut self, distance: f64) -> Option<(gtk::Adjustment, f64)> {
        let area = self.area.upgrade()?;
        let adj = self.adjustment.upgrade()?;
        let view = Viewport::read(&adj);
        if !area.is_mapped() || !self.follow_layout(view) {
            return None;
        }
        let mut value = view.clamp(self.origin + distance);
        if self.integral_rows && value > view.lower && value < view.end() {
            value = view.clamp(value.round_ties_even());
        }
        self.painted = value;
        Some((adj, value))
    }
}

struct NativeScroll {
    adjustment: glib::WeakRef<gtk::Adjustment>,
    last_value: f64,
    unchanged: u8,
}

struct Driver {
    window: glib::WeakRef<gtk::Window>,
    stack: glib::WeakRef<adw::ViewStack>,
    gesture: RefCell<Option<Gesture>>,
    native: RefCell<Option<NativeScroll>>,
    native_timer: RefCell<Option<glib::SourceId>>,
}

impl Driver {
    fn sync_tables(&self) {
        let (Some(win), Some(stack)) = (self.window.upgrade(), self.stack.upgrade()) else {
            return;
        };
        let visible = win.is_mapped()
            && matches!(stack.visible_child_name().as_deref(), Some(APPS | SERVICES));
        let defer = !visible
            || self.gesture.borrow().as_ref().is_some_and(Gesture::playing)
            || self.native.borrow().is_some();
        if win.property::<bool>("wheel-scrolling") != defer {
            win.set_property("wheel-scrolling", defer);
        }
    }

    fn cancel_native(&self) {
        self.native.take();
        if let Some(id) = self.native_timer.take() {
            id.remove();
        }
        self.sync_tables();
    }

    fn begin_native(self: &Rc<Self>, adjustment: &gtk::Adjustment) {
        let Some(stack) = self.stack.upgrade() else {
            return;
        };
        if !matches!(stack.visible_child_name().as_deref(), Some(APPS | SERVICES)) {
            return;
        }
        if let Some(native) = self.native.borrow_mut().as_mut()
            && native.adjustment.upgrade().as_ref() == Some(adjustment)
        {
            native.unchanged = 0;
            return;
        }
        self.cancel_native();
        self.native.replace(Some(NativeScroll {
            adjustment: adjustment.downgrade(),
            last_value: adjustment.value(),
            unchanged: 0,
        }));
        self.sync_tables();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_millis(80), move || {
            let Some(driver) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let continuing = {
                let mut state = driver.native.borrow_mut();
                if let Some(native) = state.as_mut()
                    && let Some(adjustment) = native.adjustment.upgrade()
                {
                    let value = adjustment.value();
                    if value == native.last_value {
                        native.unchanged += 1;
                    } else {
                        native.last_value = value;
                        native.unchanged = 0;
                    }
                    native.unchanged < 3
                } else {
                    false
                }
            };
            if continuing {
                glib::ControlFlow::Continue
            } else {
                driver.native.take();
                driver.native_timer.take();
                driver.sync_tables();
                glib::ControlFlow::Break
            }
        });
        self.native_timer.replace(Some(id));
    }

    fn cancel(&self) {
        if let Some(gesture) = self.gesture.take() {
            gesture.animation.pause();
            self.sync_tables();
        }
    }

    fn apply_distance(&self, distance: f64) {
        let position = self
            .gesture
            .borrow_mut()
            .as_mut()
            .and_then(|g| g.position(distance));
        if let Some((adj, value)) = position {
            if adj.value() != value {
                adj.set_value(value);
            }
        } else {
            self.cancel();
        }
    }

    fn start(
        self: &Rc<Self>,
        area: &gtk::ScrolledWindow,
        adj: &gtk::Adjustment,
        delta: f64,
    ) -> bool {
        let view = Viewport::read(adj);
        if !area.is_mapped()
            || view.page <= 0.0
            || view.end() <= view.lower
            || !delta.is_finite()
            || delta == 0.0
        {
            return false;
        }
        let mut gesture = match self.gesture.take() {
            Some(g)
                if g.adjustment.upgrade().as_ref() == Some(adj)
                    && g.area.upgrade().as_ref() == Some(area) =>
            {
                g
            }
            old => {
                if let Some(g) = old {
                    g.animation.pause();
                }
                Gesture::new(self, area, adj)
            }
        };
        let restart = gesture.retarget(view, delta);
        let animation = gesture.animation.clone();
        self.gesture.replace(Some(gesture));
        if restart {
            animation.play();
            self.sync_tables();
        }
        true
    }

    fn scroll(
        self: &Rc<Self>,
        c: &gtk::EventControllerScroll,
        dx: f64,
        dy: f64,
    ) -> glib::Propagation {
        if dx == 0.0 && dy == 0.0 {
            return glib::Propagation::Proceed;
        }
        let horizontal = dx != 0.0;
        if c.current_event_state()
            .intersects(gtk::accelerator_get_default_mod_mask())
        {
            self.cancel();
            return glib::Propagation::Proceed;
        }
        if horizontal && dy != 0.0 {
            if c.unit() != gdk::ScrollUnit::Wheel
                && let Some((_, adj)) =
                    pointer_widget(c).and_then(|widget| find_area(widget, false, dy))
            {
                self.begin_native(&adj);
            }
            self.cancel();
            return glib::Propagation::Proceed;
        }
        let delta = if horizontal { dx } else { dy };
        let Some((area, adj)) =
            pointer_widget(c).and_then(|widget| find_area(widget, horizontal, delta))
        else {
            self.cancel();
            return glib::Propagation::Proceed;
        };
        match Viewport::read(&adj).route(delta, c.unit()) {
            Route::Wheel if self.start(&area, &adj, delta) => {
                self.cancel_native();
                glib::Propagation::Stop
            }
            Route::Edge(edge) => {
                self.cancel_native();
                self.cancel();
                adj.set_value(edge);
                glib::Propagation::Stop
            }
            _ => {
                if c.unit() != gdk::ScrollUnit::Wheel {
                    self.begin_native(&adj);
                } else {
                    self.cancel_native();
                }
                self.cancel();
                glib::Propagation::Proceed
            }
        }
    }
}

pub fn install(win: &adw::ApplicationWindow, stack: &adw::ViewStack) {
    let driver = attach(win.upcast_ref());
    if win.find_property("wheel-scrolling").is_some() {
        driver.stack.set(Some(stack));
        let d = driver.clone();
        win.connect_map(move |_| d.sync_tables());
        let d = driver.clone();
        stack.connect_visible_child_name_notify(move |_| d.sync_tables());
        driver.sync_tables();
    }
}

pub fn install_panel(window: &impl IsA<gtk::Window>) {
    attach(window.as_ref());
}

fn attach(win: &gtk::Window) -> Rc<Driver> {
    let driver = Rc::new(Driver {
        window: win.downgrade(),
        stack: glib::WeakRef::new(),
        gesture: RefCell::default(),
        native: RefCell::default(),
        native_timer: RefCell::default(),
    });
    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    controller.set_propagation_limit(gtk::PropagationLimit::None);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let d = driver.clone();
    controller.connect_scroll(move |c, x, y| d.scroll(c, x, y));
    win.add_controller(controller);
    let press = gtk::GestureClick::builder()
        .button(0)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    let d = driver.clone();
    press.connect_pressed(move |_, _, _, _| d.cancel());
    win.add_controller(press);
    let d = driver.clone();
    win.connect_unmap(move |_| {
        d.cancel_native();
        d.cancel();
        d.sync_tables();
    });
    driver
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Viewport = Viewport {
        value: 5000.0,
        lower: 0.0,
        upper: 20_000.0,
        page: 512.0,
    };

    fn wait_until(ready: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let context = glib::MainContext::default();
        while !ready() {
            assert!(std::time::Instant::now() < deadline);
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn with_scroller(test: fn(&Rc<Driver>, &gtk::ScrolledWindow, &gtk::Adjustment)) {
        gtk::test_synced(move || {
            adw::init().unwrap();
            let window = gtk::Window::builder()
                .default_width(400)
                .default_height(300)
                .build();
            let child = gtk::Box::new(gtk::Orientation::Vertical, 0);
            child.set_height_request(8000);
            let area = gtk::ScrolledWindow::builder().child(&child).build();
            window.set_child(Some(&area));
            let driver = attach(&window);
            let settings = area.settings();
            let animations = settings.is_gtk_enable_animations();
            settings.set_gtk_enable_animations(true);
            window.present();
            let adj = area.vadjustment();
            wait_until(|| area.is_mapped() && adj.page_size() > 0.0 && adj.upper() >= 8000.0);
            adj.set_value(1000.0);
            test(&driver, &area, &adj);
            settings.set_gtk_enable_animations(animations);
            window.destroy();
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn wheel_accumulates_steps_and_reverses_from_visible_position() {
        with_scroller(|driver, area, adj| {
            let step = Viewport::read(adj).wheel_step();
            let from = adj.value();
            for _ in 0..8 {
                assert!(driver.start(area, adj, 0.25));
            }
            let spring = driver.gesture.borrow().as_ref().unwrap().animation.clone();
            wait_until(|| adj.value() > from);
            assert!(spring.velocity() > 0.0);
            driver.start(area, adj, 1.0);
            wait_until(|| driver.gesture.borrow().as_ref().unwrap().pending.is_none());
            assert!(spring.initial_velocity() > 0.0);
            wait_until(|| spring.state() == adw::AnimationState::Finished);
            assert!((adj.value() - from - 3.0 * step).abs() < 1e-6);

            let start = adj.value();
            driver.start(area, adj, 1.0);
            wait_until(|| adj.value() > start);
            let visible = adj.value();
            driver.start(area, adj, 1.0);
            driver.start(area, adj, -0.5);
            driver.start(area, adj, -0.5);
            assert_eq!(spring.initial_velocity(), 0.0);
            wait_until(|| adj.value() != visible);
            assert!(adj.value() < visible);
            wait_until(|| spring.state() == adw::AnimationState::Finished);
            assert!((adj.value() - visible + step).abs() < 1e-6);
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn high_resolution_wheel_moves_while_events_are_arriving() {
        with_scroller(|driver, area, adj| {
            let from = adj.value();
            let step = Viewport::read(adj).wheel_step();
            let clock = area.frame_clock().unwrap();
            for _ in 0..8 {
                let frame = clock.frame_counter();
                for _ in 0..4 {
                    driver.start(area, adj, 1.0 / 16.0);
                }
                wait_until(|| clock.frame_counter() > frame);
            }
            let visible = adj.value();
            assert!(visible > from && visible < from + 2.0 * step);
            wait_until(|| !driver.gesture.borrow().as_ref().unwrap().playing());
            assert!((adj.value() - from - 2.0 * step).abs() < 1e-6);
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn scrollbar_and_animation_settings_take_precedence() {
        with_scroller(|driver, area, adj| {
            driver.start(area, adj, 1.0);
            adj.set_value(42.0);
            wait_until(|| driver.gesture.borrow().is_none());
            assert_eq!(adj.value(), 42.0);
            driver.start(area, adj, 1.0);
            let spring = driver.gesture.borrow().as_ref().unwrap().animation.clone();
            driver.cancel();
            assert_eq!(spring.state(), adw::AnimationState::Paused);
            assert_eq!(adj.value(), 42.0);
            area.settings().set_gtk_enable_animations(false);
            let view = Viewport::read(adj);
            assert_eq!(view.route(1.0, gdk::ScrollUnit::Wheel), Route::Wheel);
            driver.start(area, adj, 1.0);
            assert_eq!(adj.value(), view.value + view.wheel_step());
            assert!(!driver.gesture.borrow().as_ref().unwrap().playing());
            driver.start(area, adj, -10.0);
            assert_eq!(adj.value(), adj.lower());
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn virtual_rows_keep_fractional_steps_and_follow_layout() {
        with_scroller(|driver, area, _| {
            let adj = gtk::Adjustment::new(5000.0, 0.0, 20_000.0, 1.0, 10.0, 512.0);
            let mut gesture = Gesture::new(driver, area, &adj);
            gesture.integral_rows = true;
            let spring = gesture.animation.clone();
            driver.gesture.replace(Some(gesture));
            for i in 1..=20 {
                driver.start(area, &adj, 0.4 / 120.0);
                spring.skip();
                assert_eq!(adj.value(), 5000.0 + (i as f64 * 0.4).round());
            }
            driver.start(area, &adj, 1.0);
            adj.set_upper(adj.upper() + 80.0);
            adj.set_value(adj.value() + 14.0);
            spring.skip();
            assert_eq!(adj.value(), 5008.0 + 14.0 + 120.0);
            adj.configure(12.4, 0.25, 600.75, 1.0, 10.0, 512.0);
            driver.start(area, &adj, 2.0);
            spring.skip();
            assert_eq!(adj.value(), 88.75);
            driver.start(area, &adj, -2.0);
            spring.skip();
            assert_eq!(adj.value(), 0.25);
        });
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn nested_scroll_passes_edges_to_parent_and_respects_controls() {
        gtk::test_synced(|| {
            let outer = gtk::ScrolledWindow::new();
            let inner = gtk::ScrolledWindow::new();
            let spin = gtk::SpinButton::with_range(0.0, 10.0, 1.0);
            inner.set_child(Some(&spin));
            outer.set_child(Some(&inner));
            for area in [&outer, &inner] {
                area.vadjustment()
                    .configure(100.0, 0.0, 300.0, 1.0, 10.0, 100.0);
            }
            let target = |delta| find_area(inner.clone().upcast(), false, delta).unwrap().0;
            assert_eq!(target(1.0), inner);
            inner.vadjustment().set_value(200.0);
            assert_eq!(target(1.0), outer);
            assert_eq!(target(-1.0), inner);
            assert!(find_area(spin.upcast(), false, -1.0).is_none());
        });
    }

    #[test]
    fn native_scrolling_waits_for_inertia_to_settle() {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return;
        }
        gtk::test_synced(|| {
            adw::init().unwrap();
            let stack = adw::ViewStack::new();
            stack.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some(APPS));
            stack.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("other"));
            stack.set_visible_child_name(APPS);
            let driver = Rc::new(Driver {
                window: glib::WeakRef::new(),
                stack: stack.downgrade(),
                gesture: RefCell::default(),
                native: RefCell::default(),
                native_timer: RefCell::default(),
            });
            let adjustment = gtk::Adjustment::new(0.0, 0.0, 1000.0, 1.0, 10.0, 100.0);
            let run_for = |ms| {
                let end = std::time::Instant::now() + Duration::from_millis(ms);
                let context = glib::MainContext::default();
                while std::time::Instant::now() < end {
                    while context.pending() {
                        context.iteration(false);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            driver.begin_native(&adjustment);
            assert!(driver.native.borrow().is_some());
            run_for(180);
            adjustment.set_value(30.0);
            run_for(180);
            assert!(driver.native.borrow().is_some());
            run_for(300);
            assert!(driver.native.borrow().is_none());
            assert!(driver.native_timer.borrow().is_none());
            stack.set_visible_child_name("other");
            driver.begin_native(&adjustment);
            assert!(driver.native.borrow().is_none());
        });
    }

    #[test]
    fn wheel_step_is_stable_across_pages_and_limited_in_small_views() {
        for page in [360.0, 444.0, 730.0, 1080.0] {
            assert_eq!(Viewport { page, ..VIEW }.wheel_step(), 120.0);
        }
        for page in [90.0, 180.0, 260.0] {
            assert_eq!(Viewport { page, ..VIEW }.wheel_step(), page / 3.0);
        }
    }

    #[test]
    fn touchpad_motion_stays_native_until_the_edge() {
        use gdk::ScrollUnit::{Surface, Wheel};
        for sign in [-1.0, 1.0] {
            let mut view = VIEW;
            let edge = view.edge(sign);
            view.value = edge - sign * 2.0;
            assert_eq!(view.route(sign, Surface), Route::Native);
            assert_eq!(view.route(sign * 15.0, Surface), Route::Edge(edge));
            view.value = edge;
            for unit in [Surface, Wheel] {
                assert_eq!(view.route(sign, unit), Route::Edge(edge));
            }
            assert_eq!(view.route(-sign * 15.0, Surface), Route::Native);
            assert_eq!(view.route(-sign / 8.0, Wheel), Route::Wheel);
        }
    }
}
