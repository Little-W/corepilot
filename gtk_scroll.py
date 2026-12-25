# ruff: noqa: E402
"""Animate wheel input on the GTK frame clock. Surface scrolling stays native."""

from math import exp, isfinite

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gtk

OMEGA = 35.0
MAX_FRAME = 0.025
FIRST_STEP_US = 20_000
BURST_STEP_US = 52_000
BURST_GAP_US = 110_000
COUNTER_STEP_MS = 32


def _target(controller):
    window = controller.get_widget()
    event = controller.get_current_event()
    surface = event.get_surface()
    native = Gtk.Native.get_for_surface(surface)
    if native is None:
        return None
    positioned, x, y = event.get_position()
    if not positioned:
        # X11 wheel events can lack coordinates. Query the seat pointer in surface units.
        seat = event.get_seat() or window.get_display().get_default_seat()
        pointer = seat.get_pointer() if seat else None
        if pointer is None:
            return None
        positioned, x, y, _ = surface.get_device_position(pointer)
        if not positioned:
            return None
    tx, ty = native.get_surface_transform()
    return native.pick(x - tx, y - ty, Gtk.PickFlags.DEFAULT)


def _scroll_area(widget, horizontal, delta=0):
    while widget is not None:
        if isinstance(widget, (Gtk.Range, Gtk.SpinButton)):
            if any(
                isinstance(c, Gtk.EventControllerScroll)
                and c.get_propagation_phase() != Gtk.PropagationPhase.NONE
                for c in widget.observe_controllers()
            ):
                return None
        if isinstance(widget, Gtk.ScrolledWindow):
            adj = widget.get_hadjustment() if horizontal else widget.get_vadjustment()
            policy = widget.get_policy()[0 if horizontal else 1]
            if (
                policy != Gtk.PolicyType.NEVER
                and adj.get_upper() - adj.get_lower() > adj.get_page_size()
                and (delta >= 0 or adj.get_value() > adj.get_lower())
                and (delta <= 0 or adj.get_value() < adj.get_upper() - adj.get_page_size())
            ):
                return widget, adj
        if isinstance(widget, Gtk.Native):
            break
        widget = widget.get_parent()
    return None


class WheelScroll:
    def __init__(self, window):
        self.tick = 0
        self.defer_lists = window.find_property("wheel-scrolling") is not None
        self.tables_visible = True
        self.area = self.adjustment = None
        self.velocity = self.rate = 0.0
        self.event_time = 0
        self.event_delta = 0
        controller = Gtk.EventControllerScroll.new(Gtk.EventControllerScrollFlags.BOTH_AXES)
        controller.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
        controller.set_propagation_limit(Gtk.PropagationLimit.NONE)
        controller.connect("scroll", self._scroll)
        window.add_controller(controller)
        press = Gtk.GestureClick(button=0)
        press.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
        press.connect("pressed", self._pressed)
        window.add_controller(press)
        window.connect("unmap", self.stop)

    def _pressed(self, gesture, *_):
        if self.tick:
            self.stop(gesture.get_widget())

    def _displaced(self, value):
        shift = value - self.last
        if not self.tick or not self.pixel_rows:
            return shift != 0
        # GTK preserves the visible row as it replaces estimated heights.
        # Move the destination with that row, keeping the remaining travel.
        upper = self.adjustment.get_upper()
        resized = abs(upper - self.upper)
        self.upper = upper
        if resized and abs(shift) <= resized + 1:
            self.goal += shift
            self.position += shift
            self.target += shift
            self.last = value
            return False
        return abs(shift) > 1

    def stop(self, window):
        if self.tick:
            window.remove_tick_callback(self.tick)
        self._finish(window)
        self.area = self.adjustment = None
        self.event_delta = 0

    def _finish(self, window):
        if self.tick and self.defer_lists:
            window.props.wheel_scrolling = not self.tables_visible
        self.velocity = self.rate = 0.0
        self.tick = 0

    def show_tables(self, window, visible):
        """The monitor keeps the latest process and service sample until needed."""
        self.tables_visible = visible
        if self.defer_lists:
            window.props.wheel_scrolling = not visible or bool(self.tick)

    def _scroll(self, controller, dx, dy):
        # A scroll-stop event carries no displacement, even if its unit is SURFACE.
        if not (dx or dy):
            return False
        window = controller.get_widget()
        if (
            controller.get_unit() != Gdk.ScrollUnit.WHEEL
            or (dx and dy)
            or not window.get_settings().props.gtk_enable_animations
            or controller.get_current_event_state() & Gtk.accelerator_get_default_mod_mask()
        ):
            self.stop(window)
            return False
        horizontal = bool(dx)
        delta = dx if horizontal else dy
        target = _scroll_area(_target(controller), horizontal, delta)
        if not target:
            self.stop(window)
            return False
        area, adj = target
        return self.wheel_input(window, area, adj, delta, controller.get_current_event_time())

    def wheel_input(self, window, area, adj, delta, timestamp):
        elapsed = (timestamp - self.event_time) & 0xFFFFFFFF
        counter = elapsed <= COUNTER_STEP_MS and self.event_delta * delta < 0
        self.event_time, self.event_delta = timestamp, delta
        return self.move(window, area, adj, delta, counter=counter)

    def _integrate(self, dt, rate):
        # Critically damped tracking, adapted from Waywallen's WheelScrollAnimator
        # (LICENSE.waywallen). The reference may move at a constant speed.
        error = self.position - self.target + 2 * rate / OMEGA
        relative = self.velocity - rate
        slope = relative + OMEGA * error
        decay = exp(-OMEGA * dt)
        self.target += rate * dt
        self.position = self.target - 2 * rate / OMEGA + (error + slope * dt) * decay
        self.velocity = rate + (relative - OMEGA * slope * dt) * decay

    def _evolve(self, now):
        if now <= self.time:
            return
        dt = min(MAX_FRAME, (now - self.time) / 1_000_000)
        self.time = now
        if self.rate:
            until = (self.goal - self.target) / self.rate
            moving = min(max(0.0, until), dt)
            self._integrate(moving, self.rate)
            dt -= moving
            if moving >= until:
                self.rate = 0.0
                self.target = self.goal
        if dt > 0:
            self._integrate(dt, 0.0)

    def move(self, window, area, adj, delta, *, counter=False):
        page = adj.get_page_size()
        if page <= 0 or not delta or not isfinite(delta):
            return False
        now = window.get_frame_clock().get_frame_time()
        current = adj.get_value()
        lower, upper = adj.get_lower(), adj.get_upper() - page
        if upper <= lower:
            return False
        same = self.adjustment == adj and not self._displaced(current)
        interval = 0
        if not self.tick or not same:
            self.position = self.last = current
            if not same:
                self.goal = current
            self.target = current
            self.time = now
            self.velocity = self.rate = 0.0
        else:
            self._evolve(now)
            interval = now - self.last_input
            # Brief opposing reports from a wheel cancel pending distance.
            # A deliberate reversal takes over at the visible position.
            if not counter and delta * self.direction < 0:
                self.goal = self.target = self.position = current
                self.velocity = self.rate = 0.0
                interval = 0

        if area != self.area:
            self.pixel_rows = isinstance(area.get_child(), (Gtk.ColumnView, Gtk.ListView, Gtk.GridView))
        self.area, self.adjustment = area, adj
        self.upper = adj.get_upper()
        self.last_input = now
        self.goal = max(lower, min(upper, self.goal + delta * page ** (2 / 3)))
        self.direction = self.goal - current
        if not self.direction:
            self.stop(window)
            return True
        if self.direction * self.velocity < 0:
            self.velocity = 0.0
            self.position = current
        # Spread repeated notches over their measured interval. This keeps
        # regularly spaced input moving evenly at a high display refresh rate.
        repeat = 0 < interval <= BURST_GAP_US or (interval == 0 and self.rate)
        if (self.goal - self.target) * self.direction > 0:
            span = max(interval, BURST_STEP_US) if repeat else FIRST_STEP_US
            self.rate = (self.goal - self.target) * 1_000_000 / span
        else:
            self.target = self.goal
            self.rate = 0.0

        if not self.tick:
            self.tick = window.add_tick_callback(self._advance)
            if self.defer_lists:
                window.props.wheel_scrolling = True
        return True

    def _advance(self, window, clock):
        adj = self.adjustment
        if not self.area.get_mapped() or self._displaced(adj.get_value()):
            self._finish(window)
            self.area = self.adjustment = None
            return False
        lower, upper = adj.get_lower(), max(adj.get_lower(), adj.get_upper() - adj.get_page_size())
        self.goal = max(lower, min(upper, self.goal))
        self._evolve(clock.get_frame_time())
        done = (
            not window.get_settings().props.gtk_enable_animations
            or (self.goal - self.position) * self.direction <= 0
            or (abs(self.goal - self.position) < 0.04 and abs(self.velocity) < 0.8)
        )
        value = self.goal if done else max(lower, min(upper, self.position))
        if self.pixel_rows and lower < value < upper:
            value = max(lower, min(upper, round(value)))
            if lower < self.goal < upper and value == round(self.goal):
                done = True
        if (value - self.last) * self.direction > 0:
            adj.set_value(value)
            self.last = adj.get_value()
        if not done:
            return True
        # Retain fractional travel between gestures on integer-pixel lists.
        if not self.pixel_rows:
            self.adjustment = None
        self.area = None
        self._finish(window)
        return False
