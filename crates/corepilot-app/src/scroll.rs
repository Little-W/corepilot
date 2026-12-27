// SPDX-License-Identifier: GPL-3.0-only
//! Wheel motion on the GTK frame clock. Touchpad scrolling stays with GTK.

use crate::shell::{APPS, SERVICES};
use gtk4::{self as gtk, gdk, glib, prelude::*};
use libadwaita as adw;
use std::{cell::RefCell, rc::Rc, time::Duration};

const WHEEL_US: i64 = 200_000;
const FAST_WHEEL_US: i64 = 160_000;
const MAX_FRAME_US: i64 = 25_000;

#[derive(Debug, PartialEq)]
enum Route {
    Native,
    Animate,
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

    fn route(self, delta: f64, unit: gdk::ScrollUnit, enabled: bool) -> Route {
        let edge = self.edge(delta);
        let wheel = unit == gdk::ScrollUnit::Wheel;
        // Consume excess travel only at the outermost boundary so a reversal
        // can move immediately without waiting for GTK's overscroll animation.
        if self.value == edge || (!wheel && delta.abs() >= (edge - self.value).abs()) {
            Route::Edge(edge)
        } else if wheel && enabled && self.page > 0.0 {
            Route::Animate
        } else {
            Route::Native
        }
    }
}

/// Wheel motion in logical pixels. A new step extends the target and starts
/// a Hermite segment with the current position and velocity.
struct Motion {
    position: f64,
    velocity: f64,
    origin: f64,
    tangent: f64,
    destination: f64,
    frame_us: i64,
    input_us: i64,
    elapsed_us: i64,
    duration_us: i64,
    last_delta: f64,
    direction: f64,
    painted: f64,
    content_end: f64,
    integral_rows: bool,
}

impl Motion {
    fn new(view: Viewport, now: i64, integral_rows: bool) -> Self {
        Self {
            position: view.value,
            velocity: 0.0,
            origin: view.value,
            tangent: 0.0,
            destination: view.value,
            frame_us: now,
            input_us: now,
            elapsed_us: 0,
            duration_us: WHEEL_US,
            last_delta: 0.0,
            direction: 0.0,
            painted: view.value,
            content_end: view.upper,
            integral_rows,
        }
    }

    fn advance(&mut self, now: i64) {
        if now <= self.frame_us {
            return;
        }
        self.elapsed_us += (now - self.frame_us).min(MAX_FRAME_US);
        self.frame_us = now;
        if self.elapsed_us >= self.duration_us {
            self.position = self.destination;
            self.velocity = 0.0;
            return;
        }
        let t = self.elapsed_us as f64 / self.duration_us as f64;
        let u = 1.0 - t;
        let distance = self.destination - self.origin;
        // Blend cubic and quintic smoothstep equally from rest. Fade out
        // the quintic as incoming momentum approaches the average speed.
        let soft = 0.5
            * (distance.abs() - self.tangent.abs())
                .max(0.0)
                .copysign(distance);
        let cubic = distance - soft;
        let smooth = t * t * (3.0 - 2.0 * t);
        let smoother = t * t * t * (10.0 + t * (6.0 * t - 15.0));
        self.position = self.origin + cubic * smooth + soft * smoother + self.tangent * t * u * u;
        self.velocity = u
            * (6.0 * t * (cubic + 5.0 * soft * t * u) + self.tangent * (1.0 - 3.0 * t))
            / self.duration_us as f64;
    }

    /// GTK can move a virtual list's visible row while refining height estimates.
    /// Keep the outstanding wheel distance when the adjustment follows that row.
    fn follow_layout(&mut self, view: Viewport) -> bool {
        let shift = view.value - self.painted;
        if !self.integral_rows {
            return shift == 0.0;
        }
        let resized = (view.upper - self.content_end).abs();
        self.content_end = view.upper;
        if resized > 0.0 && shift.abs() <= resized + 1.0 {
            self.position += shift;
            self.origin += shift;
            self.destination += shift;
            self.painted = view.value;
            return true;
        }
        shift.abs() <= 1.0
    }

    fn wheel(&mut self, view: Viewport, delta: f64, now: i64, running: bool) {
        let reverse = self.last_delta * delta < 0.0;
        if reverse || !running || !self.follow_layout(view) {
            // A virtual list paints whole pixels. Preserve the unpainted fraction
            // between gestures as long as the user continues in the same direction.
            let carry = if !running && !reverse && self.integral_rows && view.value == self.painted
            {
                self.destination - self.painted
            } else {
                0.0
            };
            *self = Self::new(view, now, self.integral_rows);
            self.destination += carry;
        }
        self.advance(now);
        // Closely spaced wheel events need less time to settle. Events within
        // the same frame share one segment and add their full travel.
        let interval = now - self.input_us;
        if reverse && running {
            self.duration_us = FAST_WHEEL_US;
        } else if self.last_delta != 0.0 && interval > 0 {
            self.duration_us = FAST_WHEEL_US + interval.min(WHEEL_US - FAST_WHEEL_US);
        }
        self.input_us = now;
        self.last_delta = delta;
        self.destination = view.clamp(self.destination + delta * view.page.powf(2.0 / 3.0));
        self.direction = self.destination - view.value;
        self.origin = self.position;
        self.elapsed_us = 0;
        let distance = self.destination - self.origin;
        // With zero terminal velocity, slopes in [0, 3] give monotone motion.
        self.tangent = if distance * self.velocity > 0.0 {
            (self.velocity.abs() * self.duration_us as f64)
                .min(3.0 * distance.abs())
                .copysign(distance)
        } else {
            0.0
        };
    }

    fn frame(&mut self, view: Viewport, now: i64, animations: bool) -> (f64, bool) {
        self.advance(now);
        let target = view.clamp(self.destination);
        let mut done = !animations
            || self.elapsed_us >= self.duration_us
            || self.direction * (target - self.position) <= 0.0;
        if done {
            self.destination = target;
        }
        let mut value = if done {
            self.destination
        } else {
            view.clamp(self.position)
        };
        if self.integral_rows && value > view.lower && value < view.end() {
            value = view.clamp(value.round_ties_even());
            done |= self.destination > view.lower
                && self.destination < view.end()
                && value == self.destination.round_ties_even();
        }
        if (value - self.painted) * self.direction > 0.0 {
            self.painted = value;
        }
        (self.painted, done)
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
    motion: Motion,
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
    tick: RefCell<Option<gtk::TickCallbackId>>,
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
        let defer = !visible || self.tick.borrow().is_some() || self.native.borrow().is_some();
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
        self.gesture.take();
        if let Some(id) = self.tick.take() {
            id.remove();
            self.sync_tables();
        }
    }

    fn frame(&self, time: i64) -> glib::ControlFlow {
        if let Some(mut gesture) = self.gesture.take()
            && let Some(area) = gesture.area.upgrade()
            && area.is_mapped()
            && let Some(adj) = gesture.adjustment.upgrade()
        {
            let view = Viewport::read(&adj);
            if gesture.motion.follow_layout(view) {
                let last = gesture.motion.painted;
                let (value, done) =
                    gesture
                        .motion
                        .frame(view, time, area.settings().is_gtk_enable_animations());
                if last != value {
                    adj.set_value(value);
                    gesture.motion.painted = adj.value();
                }
                if !done || gesture.motion.integral_rows {
                    self.gesture.replace(Some(gesture));
                }
                if !done {
                    return glib::ControlFlow::Continue;
                }
            }
        }
        self.tick.take();
        self.sync_tables();
        glib::ControlFlow::Break
    }

    fn start(
        self: &Rc<Self>,
        area: &gtk::ScrolledWindow,
        adj: &gtk::Adjustment,
        delta: f64,
    ) -> bool {
        let view = Viewport::read(adj);
        let Some(win) = self.window.upgrade() else {
            return false;
        };
        let Some(clock) = win.frame_clock() else {
            return false;
        };
        if view.page <= 0.0 || view.end() <= view.lower || !delta.is_finite() || delta == 0.0 {
            return false;
        }
        let now = clock.frame_time();
        let mut gesture = self
            .gesture
            .take()
            .filter(|g| {
                g.adjustment.upgrade().as_ref() == Some(adj)
                    && g.area.upgrade().as_ref() == Some(area)
            })
            .unwrap_or_else(|| {
                let integral = area.child().is_some_and(|w| {
                    w.is::<gtk::ColumnView>() || w.is::<gtk::GridView>() || w.is::<gtk::ListView>()
                });
                Gesture {
                    area: area.downgrade(),
                    adjustment: adj.downgrade(),
                    motion: Motion::new(view, now, integral),
                }
            });
        let running = self.tick.borrow().is_some();
        gesture.motion.wheel(view, delta, now, running);
        if gesture.motion.direction == 0.0 {
            self.cancel();
            return true;
        }
        self.gesture.replace(Some(gesture));
        if !running {
            let driver = self.clone();
            let id = win.add_tick_callback(move |_, clock| driver.frame(clock.frame_time()));
            self.tick.replace(Some(id));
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
        let route =
            Viewport::read(&adj).route(delta, c.unit(), area.settings().is_gtk_enable_animations());
        match route {
            Route::Animate if self.start(&area, &adj, delta) => {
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
        tick: RefCell::default(),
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
    press.connect_pressed(move |_, _, _, _| {
        if d.tick.borrow().is_some() {
            d.cancel()
        }
    });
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

    fn settle(m: &mut Motion, mut view: Viewport) -> f64 {
        let start = m.frame_us;
        for n in 1..=90 {
            assert!(m.follow_layout(view));
            let (value, done) = m.frame(view, start + n * 6060, true);
            assert!((value - view.value) * m.direction >= 0.0);
            if done {
                return value;
            }
            view.value = value;
        }
        panic!("motion still active after 545 ms")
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
                tick: RefCell::default(),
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
    fn smooth_step_and_delayed_frame() {
        let mut m = Motion::new(VIEW, 0, false);
        m.wheel(VIEW, 1.0, 0, false);
        let mut view = VIEW;
        let distances = (1..=31)
            .map(|i| {
                let (v, done) = m.frame(view, 6250 * i, true);
                assert!(!done && v > view.value);
                let d = v - view.value;
                view.value = v;
                d
            })
            .collect::<Vec<_>>();
        let peak = distances
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .unwrap()
            .0;
        assert!((15..=16).contains(&peak));
        assert!(distances[..=peak].is_sorted());
        assert!(distances[peak..].windows(2).all(|w| w[0] >= w[1]));
        assert_eq!(settle(&mut m, view), 5064.0);
        let mut m = Motion::new(VIEW, 0, false);
        m.wheel(VIEW, 4.0, 0, false);
        let (pos, _) = m.frame(VIEW, 200_000, true);
        assert!((5000.0..5080.0).contains(&pos));
        assert_eq!(settle(&mut m, Viewport { value: pos, ..VIEW }), 5256.0);
    }

    #[test]
    fn bursts_are_even_at_162_hz() {
        for (interval, step, count) in [(85_000, 1.0, 20), (8_000, 1.0 / 16.0, 180)] {
            for sign in [-1.0, 1.0] {
                let mut view = VIEW;
                let mut m = Motion::new(view, 0, false);
                let mut input = 0;
                let mut previous = 0;
                let end = interval * (count - 1);
                for frame in 1..=400 {
                    let now = (frame * 1_000_000 + 81) / 162;
                    while input <= now.min(end) {
                        m.wheel(view, sign * step, input, input > 0);
                        input += interval;
                    }
                    let (value, done) = m.frame(view, now, true);
                    let travel = (value - view.value) * sign;
                    assert!(travel >= 0.0);
                    if previous >= 200_000 && now <= end {
                        let expected = step * 64.0 * (now - previous) as f64 / interval as f64;
                        assert!((0.9..=1.1).contains(&(travel / expected)));
                    }
                    previous = now;
                    view.value = value;
                    if done {
                        break;
                    }
                }
                assert_eq!(view.value, VIEW.value + sign * step * 64.0 * count as f64);
            }
        }
    }

    #[test]
    fn wheel_step_matches_browser_easing_across_refresh_rates() {
        // Fraction of a wheel step at quarter points of the animation.
        for hz in [60, 90, 120, 144, 165, 240] {
            let mut m = Motion::new(VIEW, 0, false);
            m.wheel(VIEW, 1.0, 0, false);
            let mut view = VIEW;
            let mut n = 1;
            for (time, fraction) in [
                (50_000, 0.13),
                (100_000, 0.5),
                (150_000, 0.87),
                (200_000, 1.0),
            ] {
                while n * 1_000_000 / hz < time {
                    view.value = m.frame(view, n * 1_000_000 / hz, true).0;
                    n += 1;
                }
                let (value, done) = m.frame(view, time, true);
                assert!(((value - VIEW.value) / 64.0 - fraction).abs() < 0.01);
                assert_eq!(done, time == 200_000);
                view.value = value;
            }
            assert_eq!(m.velocity, 0.0);
        }
    }

    #[test]
    fn repeated_steps_keep_velocity_and_reverse_from_visible_position() {
        for list in [false, true] {
            let mut view = VIEW;
            let mut m = Motion::new(view, 0, list);
            m.wheel(view, 1.0, 0, false);
            for i in 1..=8 {
                view.value = m.frame(view, i * 6060, true).0;
            }
            let speed = m.velocity;
            let position = m.position;
            m.wheel(view, 0.5, 48_480, true);
            assert_eq!(m.origin, position);
            assert!((m.tangent / m.duration_us as f64 - speed).abs() < 1e-12);
            assert_eq!(m.destination, VIEW.value + 96.0);
            for i in 9..=15 {
                let (value, done) = m.frame(view, i * 6060, true);
                assert!(!done && value > view.value);
                view.value = value;
            }
            let visible = view.value;
            m.wheel(view, -1.0, 15 * 6060, true);
            for i in 16..=17 {
                let (value, done) = m.frame(view, i * 6060, true);
                assert!(!done && value <= view.value);
                view.value = value;
            }
            assert!(view.value < visible);
            assert!((settle(&mut m, view) - (visible - 64.0)).abs() < 1e-8);
        }
    }

    #[test]
    fn wheel_cadence_changes_gradually_and_coalesced_steps_keep_distance() {
        for interval in [30_000, 60_000, 85_000, 105_000, 110_000, 115_000, 130_000] {
            let mut m = Motion::new(VIEW, 0, false);
            let mut view = VIEW;
            let mut next = 0;
            let mut speeds = Vec::new();
            for frame in 1..=330 {
                let now = frame * 1_000_000 / 165;
                while next <= now {
                    m.wheel(view, 1.0, next, next > 0);
                    next += interval;
                }
                let (value, done) = m.frame(view, now, true);
                assert!(!done && value > view.value);
                if now > 400_000 {
                    speeds.push(value - view.value);
                }
                view.value = value;
            }
            let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
            let variance =
                speeds.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / speeds.len() as f64;
            assert!(variance.sqrt() / mean < 0.1, "interval {interval}");
        }
        let mut split = Motion::new(VIEW, 0, false);
        let mut single = Motion::new(VIEW, 0, false);
        single.wheel(VIEW, 1.0, 0, false);
        for i in 0..8 {
            split.wheel(VIEW, 0.125, 0, i > 0);
        }
        let mut view = VIEW;
        for frame in 1..=34 {
            let now = frame * 6060;
            let step = single.frame(view, now, true);
            assert_eq!(split.frame(view, now, true), step);
            view.value = step.0;
        }
        assert_eq!(view.value, VIEW.value + 64.0);
    }

    #[test]
    fn reverse_from_visible_position_and_disable_animation() {
        let mut m = Motion::new(VIEW, 0, false);
        m.wheel(VIEW, 5.0 / 120.0, 0, false);
        let mut view = VIEW;
        view.value = m.frame(view, 18_000, true).0;
        let visible = view.value;
        assert!(visible > VIEW.value);
        m.wheel(view, -1.0 / 120.0, 18_000, true);
        view.value = m.frame(view, 24_000, true).0;
        assert!(view.value < visible);
        let (value, done) = m.frame(view, 30_000, false);
        assert!(done);
        assert!((value - visible + 64.0 / 120.0).abs() < 1e-9);
    }

    #[test]
    fn virtual_rows_preserve_subpixel_distance_and_handle_reallocation() {
        let mut view = VIEW;
        let mut m = Motion::new(view, 0, true);
        for i in 1..=20 {
            m.wheel(view, 0.00625, i * 1_000_000, false);
            view.value = settle(&mut m, view);
            assert_eq!(view.value, VIEW.value + (i as f64 * 0.4).round());
        }
        m.wheel(view, 1.0, 21_000_000, false);
        view.value = m.frame(view, 21_014_000, true).0;
        view.value += 14.0;
        view.upper += 80.0;
        assert!(m.follow_layout(view));
        m.wheel(view, 1.0, 21_023_000, true);
        assert_eq!(settle(&mut m, view), VIEW.value + 8.0 + 14.0 + 128.0);
        view.value = m.painted - 15.0;
        assert!(!m.follow_layout(view));
    }

    #[test]
    fn touchpad_motion_stays_native_until_the_edge() {
        use gdk::ScrollUnit::{Surface, Wheel};
        assert_eq!(VIEW.route(1.0, Wheel, false), Route::Native);
        for sign in [-1.0, 1.0] {
            let mut view = VIEW;
            let edge = view.edge(sign);
            view.value = edge - sign * 2.0;
            assert_eq!(view.route(sign, Surface, true), Route::Native);
            assert_eq!(view.route(sign * 15.0, Surface, true), Route::Edge(edge));
            view.value = edge;
            for unit in [Surface, Wheel] {
                assert_eq!(view.route(sign, unit, true), Route::Edge(edge));
            }
            assert_eq!(view.route(-sign * 15.0, Surface, true), Route::Native);
            assert_eq!(view.route(-sign / 8.0, Wheel, true), Route::Animate);
        }
    }

    #[test]
    fn fractional_limits_do_not_overshoot() {
        let mut view = Viewport {
            value: 12.4,
            lower: 0.25,
            upper: 600.75,
            page: 512.0,
        };
        let mut m = Motion::new(view, 0, true);
        m.wheel(view, 2.0, 0, false);
        view.value = settle(&mut m, view);
        assert_eq!(view.value, 88.75);
        m.wheel(view, -2.0, 500_000, false);
        assert_eq!(settle(&mut m, view), 0.25);
    }
}
