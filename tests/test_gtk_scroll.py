"""Exercise the scroll controller with a deterministic frame clock."""

import unittest
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Gdk", "4.0")
    from gi.repository import Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_scroll import WheelScroll, _scroll_area, _target

SETTLE_US = 500_000


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class WheelTests(unittest.TestCase):
    def setUp(self):
        self.win = Mock()
        self.win.add_tick_callback.return_value = 11
        self.settings = self.win.get_settings.return_value.props
        self.settings.gtk_enable_animations = True
        self.clock = self.win.get_frame_clock.return_value
        self.clock.get_frame_time.return_value = 0
        self.area = Mock()
        self.adj = Gtk.Adjustment(lower=0, upper=2000, page_size=512)
        self.wheel = WheelScroll(self.win)

    def move(self, delta, at=None):
        if at is not None:
            self.clock.get_frame_time.return_value = at
        return self.wheel.move(self.win, self.area, self.adj, delta)

    def frame(self, at):
        self.clock.get_frame_time.return_value = at
        callback = self.win.add_tick_callback.call_args.args[0]
        return callback(self.win, self.clock)

    def settle(self):
        if not self.wheel.tick:
            return
        start = self.clock.get_frame_time.return_value
        for elapsed in range(6_060, SETTLE_US, 6_060):
            if not self.frame(start + elapsed):
                self.assertFalse(self.wheel.tick)
                return
        self.fail("Wheel motion did not settle")

    def scroll_controller(self, unit=Gdk.ScrollUnit.WHEEL):
        controller = Mock()
        controller.get_widget.return_value = self.win
        controller.get_unit.return_value = unit
        controller.get_current_event_state.return_value = 0
        return controller

    def test_list_updates_resume_on_every_exit(self):
        for reason in ("complete", "stop", "drag", "unmap"):
            with self.subTest(reason=reason):
                self.area.get_mapped.return_value = True
                self.move(1, 0)
                self.assertIs(self.win.props.wheel_scrolling, True)
                if reason == "stop":
                    self.wheel.stop(self.win)
                else:
                    if reason == "drag":
                        self.adj.set_value(7)
                    if reason == "unmap":
                        self.area.get_mapped.return_value = False
                    if reason == "complete":
                        self.settle()
                    else:
                        self.assertFalse(self.frame(100))
                self.assertIs(self.win.props.wheel_scrolling, False)

    def test_table_refresh_waits_for_visible_page_and_end_of_motion(self):
        self.area.get_mapped.return_value = True
        self.wheel.show_tables(self.win, False)
        self.assertTrue(self.win.props.wheel_scrolling)
        self.move(1)
        self.settle()
        self.assertTrue(self.win.props.wheel_scrolling)
        self.wheel.show_tables(self.win, True)
        self.assertFalse(self.win.props.wheel_scrolling)
        self.move(1, 500_000)
        self.wheel.show_tables(self.win, False)
        self.wheel.show_tables(self.win, True)
        self.assertTrue(self.win.props.wheel_scrolling)
        self.wheel.stop(self.win)
        self.assertFalse(self.win.props.wheel_scrolling)

    def test_regular_window_without_monitor_lists(self):
        self.win.find_property.return_value = None
        self.wheel = WheelScroll(self.win)
        self.move(1)
        self.settle()
        self.assertNotIn("wheel_scrolling", vars(self.win.props))

    def test_single_step_accelerates_then_decelerates_to_exact_distance(self):
        self.move(1)
        self.assertEqual(self.adj.get_value(), 0)
        positions = [0]
        for i in range(1, 17):
            self.assertTrue(self.frame(i * 6_250))
            positions.append(self.adj.get_value())
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), 64)
        travel = [b - a for a, b in zip(positions, positions[1:])]
        self.assertGreater(min(travel), 0)
        peak = travel.index(max(travel))
        self.assertIn(peak, range(4, 9))
        self.assertEqual(travel[:peak], sorted(travel[:peak]))
        self.assertEqual(travel[peak:], sorted(travel[peak:], reverse=True))
        self.assertGreater(travel[peak], travel[0])
        self.assertGreater(travel[peak], travel[-1])

    def test_delayed_frame_does_not_jump_to_destination(self):
        self.move(4)
        self.assertTrue(self.frame(200_000))
        self.assertGreater(self.adj.get_value(), 0)
        self.assertLess(self.adj.get_value(), 80)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), 256)

    def test_new_step_preserves_position_and_velocity(self):
        self.move(1)
        at, interval = 85_000, 100
        for t in range(6_000, at - interval, 6_000):
            self.frame(t)
        self.frame(at - interval)
        before = self.adj.get_value()
        self.frame(at)
        current = self.adj.get_value()
        self.move(1, at)
        self.assertEqual(self.adj.get_value(), current)
        self.frame(at + interval)
        self.assertAlmostEqual(self.adj.get_value() - current, current - before, delta=0.002)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), 128)

    def test_continuous_same_direction_speed_at_162_hz(self):
        self.adj.set_upper(20_000)
        for spacing, delta, events in ((85_000, 1, 20), (8_000, 1 / 16, 180)):
            for direction in (1, -1):
                with self.subTest(spacing=spacing, direction=direction):
                    self.adj.set_value(5_000)
                    self.win.add_tick_callback.reset_mock()
                    next_event = 0
                    last_event = (events - 1) * spacing
                    positions = [(0, self.adj.get_value())]
                    for i in range(1, 400):
                        at = round(i * 1_000_000 / 162)
                        while next_event <= min(at, last_event):
                            self.move(direction * delta, next_event)
                            next_event += spacing
                        active = self.frame(at)
                        positions.append((at, self.adj.get_value()))
                        if not active:
                            break
                    speed = [
                        direction * (b - a) / (end - start)
                        for (start, a), (end, b) in zip(positions, positions[1:])
                        if 200_000 <= start and end <= last_event
                    ]
                    expected = delta * 64 / spacing
                    self.assertTrue(speed)
                    self.assertGreaterEqual(min(speed), 0.9 * expected)
                    self.assertLessEqual(max(speed), 1.1 * expected)
                    self.assertEqual(
                        [direction * position for _, position in positions],
                        sorted(direction * position for _, position in positions),
                    )
                    self.assertAlmostEqual(
                        self.adj.get_value(), 5_000 + direction * events * delta * 64
                    )
                    self.assertFalse(self.wheel.tick)
                    self.win.add_tick_callback.assert_called_once()

    def test_fractional_wheel_burst_uses_one_tick_and_keeps_moving(self):
        self.move(0.25)
        self.move(0.75)
        self.frame(35_000)
        first = self.adj.get_value()
        self.move(2, 52_500)
        self.frame(52_500)
        self.assertGreater(self.adj.get_value(), first)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), 192)
        self.win.add_tick_callback.assert_called_once()

    def test_service_list_wheel_burst_with_batched_reports(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        events = [(0, 1), (36, 1), (48, 1), (56, 1), (64, 1), (72, 1), (76, 3)]
        positions = [0]
        for t in range(6_060, 500_000, 6_060):
            while events and events[0][0] * 1000 <= t:
                ms, delta = events.pop(0)
                self.move(delta, ms * 1_000)
            active = self.frame(t)
            positions.append(self.adj.get_value())
            if not active:
                break
        self.assertEqual(positions, sorted(positions))
        self.assertGreater(positions[8], 16)
        self.assertEqual(positions[-1], 9 * 64)
        self.assertFalse(self.wheel.tick)
        self.win.add_tick_callback.assert_called_once()

    def test_rapid_direction_changes_start_at_visible_position(self):
        self.adj.set_value(200)
        self.move(6)
        self.frame(40_000)
        current = self.adj.get_value()
        self.move(-1, 45_000)
        self.assertEqual(self.adj.get_value(), current)
        self.frame(51_173)
        self.assertLess(self.adj.get_value(), current)
        current = self.adj.get_value()
        self.move(0.5, 52_000)
        self.frame(58_173)
        self.assertGreater(self.adj.get_value(), current)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), current + 32)
        self.win.add_tick_callback.assert_called_once()

    def test_same_frame_reversal_and_quick_return_use_the_visible_position(self):
        self.adj.set_value(256)
        for at in (0, 8_000, 16_000):
            self.assertTrue(self.move(1, at))
            self.frame(at)
        before = self.adj.get_value()
        self.assertTrue(self.move(-1, 16_000))
        self.assertEqual(self.adj.get_value(), before)
        self.assertTrue(self.frame(24_000))
        after = self.adj.get_value()
        self.assertLess(after, before)
        self.assertTrue(self.move(1, 24_000))
        self.assertTrue(self.frame(30_000))
        self.assertGreater(self.adj.get_value(), after)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), after + 64)
        self.win.add_tick_callback.assert_called_once()

    def test_reversal_after_partial_motion_moves_one_notch_from_the_visible_position(self):
        self.adj.set_value(256)
        self.move(1, 0)
        self.frame(16_000)
        before = self.adj.get_value()
        self.assertGreater(before, 256)
        self.move(-1, 21_000)
        self.assertEqual(self.adj.get_value(), before)
        self.assertTrue(self.frame(27_000))
        self.assertLess(self.adj.get_value(), before)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), before - 64)

    def test_sustained_reversal_takes_over_at_current_position(self):
        self.adj.set_value(256)
        self.move(4, 0)
        self.frame(14_000)
        current = self.adj.get_value()
        self.move(-1, 14_000)
        self.frame(22_000)
        self.assertLess(self.adj.get_value(), current)
        self.move(-1, 22_000)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), current - 128)

    def test_high_precision_wheel_reverses_within_a_frame(self):
        area = Gtk.ScrolledWindow(child=Gtk.Label(), vadjustment=self.adj)
        controller = self.scroll_controller()
        with (
            patch("gtk_scroll._target", return_value=area),
            patch.object(area, "get_mapped", return_value=True),
        ):
            for delay in (0, 1_000):
                with self.subTest(delay=delay):
                    self.adj.set_value(256)
                    self.clock.get_frame_time.return_value = 0
                    self.assertTrue(self.wheel._scroll(controller, 0, 5 / 120))
                    self.assertTrue(self.frame(18_000))
                    before = self.adj.get_value()
                    self.assertGreater(before, 256)
                    self.clock.get_frame_time.return_value = 18_000 + delay
                    self.assertTrue(self.wheel._scroll(controller, 0, -1 / 120))
                    self.assertEqual(self.adj.get_value(), before)
                    self.assertTrue(self.frame(24_000 + delay))
                    self.assertLess(self.adj.get_value(), before)
                    self.settle()
                    self.assertAlmostEqual(self.adj.get_value(), before - 64 / 120)

    def test_zero_sized_area_does_not_consume_wheel_input(self):
        self.adj.set_page_size(0)
        self.assertFalse(self.move(1, 0))
        self.assertFalse(self.wheel.tick)

    def test_wheel_burst_keeps_distance_during_column_view_row_reestimation(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        initial = 256
        self.adj.set_value(initial)
        layout_shift = 0
        positions = [initial]
        for at_ms in (0, 16, 28, 36, 40, 44, 60):
            if at_ms == 28:
                # A reallocation can change both the estimated range and the row anchor.
                self.adj.set_upper(2_080)
                self.adj.set_value(self.adj.get_value() + 14)
                layout_shift += 14
            self.assertTrue(self.move(1, at_ms * 1_000))
            if at_ms == 44:
                self.adj.set_upper(1_984)
                self.adj.set_value(self.adj.get_value() - 17)
                layout_shift -= 17
            self.assertTrue(self.frame(at_ms * 1_000))
            positions.append(self.adj.get_value() - layout_shift)

        self.settle()
        positions.append(self.adj.get_value() - layout_shift)
        self.assertEqual(positions, sorted(positions))
        self.assertAlmostEqual(positions[-1] - initial, 7 * 64)

    def test_fractional_distance_survives_virtual_row_rounding_between_gestures(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        for i in range(20):
            at = i * 2 * SETTLE_US
            self.move(0.00625, at)
            self.settle()
            self.assertEqual(self.adj.get_value(), round((i + 1) * 0.4))
        for i in range(1, 3):
            at += 2 * SETTLE_US
            self.move(-0.00625, at)
            self.settle()
            self.assertEqual(self.adj.get_value(), round(8 - i * 0.4))

    def test_virtual_rows_preserve_direction_and_fractional_bounds(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        self.adj.set_lower(0.25)
        self.adj.set_upper(600.75)
        self.adj.set_value(12.4)
        self.move(2)
        self.assertTrue(self.frame(6_173))
        self.assertGreaterEqual(self.adj.get_value(), 12.4)
        self.settle()
        self.assertEqual(self.adj.get_value(), 88.75)
        self.move(-2)
        self.assertTrue(self.frame(SETTLE_US + 6_173))
        self.assertLessEqual(self.adj.get_value(), 88.75)
        self.settle()
        self.assertEqual(self.adj.get_value(), 0.25)

    def test_virtual_row_reversal_discards_the_fraction_behind_the_visible_pixel(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        self.adj.set_value(256)
        self.move(0.75 / 64, 0)
        self.settle()
        self.assertEqual(self.adj.get_value(), 257)
        # The previous forward goal rounds up. Another forward report is still
        # below the painted value when the opposite report arrives in the same frame.
        self.move(0.125 / 64, SETTLE_US)
        self.move(-0.4375 / 64, SETTLE_US)
        self.settle()
        self.assertEqual(self.adj.get_value(), 257)

    def test_virtual_row_allocation_and_drag_takeover(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        self.move(1)
        self.frame(40_000)
        self.adj.set_value(self.adj.get_value() - 1)
        self.assertTrue(self.frame(46_000))
        self.adj.set_value(self.adj.get_value() + 1)
        self.move(1, 47_000)
        self.settle()
        self.assertEqual(self.adj.get_value(), 128)
        self.move(1, 250_000)
        self.frame(267_000)
        press = Mock()
        press.get_widget.return_value = self.win
        self.wheel._pressed(press)
        self.assertFalse(self.wheel.tick)
        self.assertFalse(self.win.props.wheel_scrolling)
        self.assertEqual(self.wheel.velocity, 0.0)
        self.assertEqual(self.wheel.rate, 0.0)

    def test_virtual_rows_keep_moving_at_high_refresh_rates(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        for hz in (60, 120, 144, 162, 165, 240):
            with self.subTest(hz=hz):
                self.clock.get_frame_time.return_value = 0
                self.adj.set_value(0)
                self.move(1)
                values = []
                for i in range(1, hz):
                    active = self.frame(round(1_000_000 * i / hz))
                    self.assertEqual(self.adj.get_value(), int(self.adj.get_value()))
                    self.adj.set_value(int(self.adj.get_value()))
                    values.append(self.adj.get_value())
                    if not active:
                        break
                self.assertGreater(len(set(values)), 5)
                self.assertEqual(values, sorted(values))
                self.assertEqual(values[-1], 64)

    def test_native_column_view_scrolls_full_distance(self):
        model = Gtk.StringList.new([f"服务 {i}" for i in range(300)])
        view = Gtk.ColumnView(model=Gtk.NoSelection(model=model))
        factory = Gtk.SignalListItemFactory()
        factory.connect("setup", lambda _, item: item.set_child(Gtk.Label()))
        factory.connect(
            "bind", lambda _, item: item.get_child().set_label(item.get_item().get_string())
        )
        view.append_column(Gtk.ColumnViewColumn.new("名称", factory))
        area = Gtk.ScrolledWindow(child=view)
        win = Gtk.Window(child=area, default_height=340, default_width=300)
        self.addCleanup(win.destroy)
        wheel = WheelScroll(win)
        win.present()
        loop = GLib.MainLoop()
        GLib.timeout_add(200, loop.quit)
        loop.run()
        adj = area.get_vadjustment()
        self.assertGreater(adj.get_upper(), adj.get_page_size())
        positions = []
        # ColumnView may adjust row placement during layout. Measure each painted frame.
        clock = win.get_frame_clock()
        handler = clock.connect("after-paint", lambda _: positions.append(adj.get_value()))
        self.addCleanup(clock.disconnect, handler)

        def next_step(delta):
            wheel.move(win, area, adj, delta)
            return GLib.SOURCE_REMOVE

        wheel.move(win, area, adj, 1)
        GLib.timeout_add(50, next_step, 0.25)
        GLib.timeout_add(85, next_step, 0.75)
        GLib.timeout_add(550, loop.quit)
        loop.run()
        self.assertGreater(len(set(positions)), 8)
        self.assertEqual(positions, sorted(positions))
        self.assertEqual(positions[-1], adj.get_value())
        self.assertEqual(adj.get_value(), round(2 * adj.get_page_size() ** (2 / 3)))
        self.assertFalse(wheel.tick)

    def test_monitor_table_fills_viewport_after_jumps_and_resize(self):
        model = Gtk.StringList.new([str(i) for i in range(650)])
        view = Gtk.ColumnView(model=Gtk.NoSelection(model=model), css_classes=["corepilot-table"])
        factory = Gtk.SignalListItemFactory()
        factory.connect("setup", lambda _, item: item.set_child(Gtk.Label(height_request=50)))
        factory.connect(
            "bind", lambda _, item: item.get_child().set_label(item.get_item().get_string())
        )
        column = Gtk.ColumnViewColumn.new("服务", factory)
        column.set_expand(True)
        view.append_column(column)
        area = Gtk.ScrolledWindow(child=view)
        win = Gtk.Window(child=area, default_height=360, default_width=300)
        self.addCleanup(win.destroy)
        win.present()

        def settle():
            loop = GLib.MainLoop()
            GLib.timeout_add(90, loop.quit)
            loop.run()

        settle()
        adj = area.get_vadjustment()
        for size, fraction in ((360, 0.5), (620, 0.8), (620, 1.0), (460, 0.15), (460, 0.0)):
            win.set_default_size(300, size)
            settle()
            adj.set_value(round((adj.get_upper() - adj.get_page_size()) * fraction))
            settle()
            visible = []
            for y in range(65, view.get_height() - 12, 20):
                node = view.pick(100, y, Gtk.PickFlags.DEFAULT)
                while node is not None and node.get_css_name() != "cell":
                    node = node.get_parent()
                self.assertIsNotNone(node, (size, fraction, y))
                visible.append(int(node.get_first_child().get_label()))
            self.assertEqual(sorted(set(visible)), list(range(visible[0], visible[-1] + 1)))
            if fraction == 0:
                self.assertEqual(visible[0], 0)
            elif fraction == 1:
                self.assertEqual(visible[-1], 649)

    def test_limits_external_position_and_unmap(self):
        self.move(-3)
        self.assertFalse(self.wheel.tick)
        self.move(60)
        self.move(1, 65_000)
        self.settle()
        self.assertEqual(self.adj.get_value(), 1488)
        self.move(-1)
        self.adj.set_value(1487)
        self.assertFalse(self.frame(self.clock.get_frame_time.return_value + 6_000))
        self.assertEqual(self.adj.get_value(), 1487)
        self.move(1)
        self.area.get_mapped.return_value = False
        self.assertFalse(self.frame(200_000))
        self.assertEqual(self.adj.get_value(), 1487)

    def test_empty_scroll_events_allow_wheel_motion_to_finish(self):
        controller = Mock()
        controller.get_widget.return_value = self.win
        self.move(1)
        self.frame(35_000)
        for unit in (Gdk.ScrollUnit.WHEEL, Gdk.ScrollUnit.SURFACE):
            controller.get_unit.return_value = unit
            self.assertFalse(self.wheel._scroll(controller, 0, 0))
            self.assertTrue(self.wheel.tick)
        self.settle()
        self.assertAlmostEqual(self.adj.get_value(), 64)
        self.win.remove_tick_callback.assert_not_called()

    def test_touchpad_and_modified_events_interrupt_animation(self):
        controller = Mock()
        controller.get_widget.return_value = self.win
        for unit, state in (
            (Gdk.ScrollUnit.SURFACE, 0),
            (Gdk.ScrollUnit.WHEEL, Gdk.ModifierType.CONTROL_MASK),
            (Gdk.ScrollUnit.WHEEL, Gdk.ModifierType.SHIFT_MASK),
        ):
            self.move(1)
            controller.get_unit.return_value = unit
            controller.get_current_event_state.return_value = state
            with patch("gtk_scroll._target", return_value=None):
                self.assertFalse(self.wheel._scroll(controller, 0, 1))
            self.assertFalse(self.wheel.tick)
        self.assertEqual(self.win.remove_tick_callback.call_count, 3)

    def test_touchpad_and_drag_take_over_after_column_view_row_reestimation(self):
        self.area.get_child.return_value = Gtk.ColumnView()
        for takeover in ("touchpad", "drag"):
            with self.subTest(takeover=takeover):
                self.adj.set_upper(2_000)
                self.adj.set_value(256)
                self.assertTrue(self.move(2, 0))
                self.assertTrue(self.frame(24_000))
                self.adj.set_upper(2_080)
                self.adj.set_value(self.adj.get_value() + 15)
                self.assertTrue(self.frame(36_000))
                if takeover == "touchpad":
                    controller = self.scroll_controller(Gdk.ScrollUnit.SURFACE)
                    with patch("gtk_scroll._target", return_value=None):
                        self.assertFalse(self.wheel._scroll(controller, 0, 20))
                    self.win.remove_tick_callback.assert_called_with(11)
                else:
                    dragged = self.adj.get_value() + 20
                    self.adj.set_value(dragged)
                    self.assertFalse(self.frame(48_000))
                    self.assertEqual(self.adj.get_value(), dragged)
                self.assertFalse(self.win.props.wheel_scrolling)

    def test_disable_animations(self):
        self.move(1)
        self.settings.gtk_enable_animations = False
        self.assertFalse(self.frame(17_500))
        self.assertAlmostEqual(self.adj.get_value(), 64)
        controller = Mock()
        controller.get_widget.return_value = self.win
        controller.get_unit.return_value = Gdk.ScrollUnit.WHEEL
        controller.get_current_event_state.return_value = 0
        with patch("gtk_scroll._target", return_value=None):
            self.assertFalse(self.wheel._scroll(controller, 0, 1))

    def test_nested_scroll_area_and_horizontal_axis(self):
        item = Gtk.Label()
        inner = Gtk.ScrolledWindow(child=item, vadjustment=self.adj)
        outer = Gtk.ScrolledWindow(child=Gtk.Box())
        outer.get_child().get_child().append(inner)
        outer.get_hadjustment().set_upper(1024)
        self.assertEqual(_scroll_area(item, False), (inner, self.adj))
        self.assertEqual(_scroll_area(item, True), (outer, outer.get_hadjustment()))

    def test_wheel_at_nested_boundary_can_scroll_outer_area(self):
        item = Gtk.Label()
        inner = Gtk.ScrolledWindow(child=item, vadjustment=self.adj)
        box = Gtk.Box()
        box.append(inner)
        outer = Gtk.ScrolledWindow(child=box)
        outer_adj = outer.get_vadjustment()
        outer_adj.configure(256, 0, 2_000, 1, 64, 512)
        controller = self.scroll_controller()
        for direction in (-1, 1):
            with self.subTest(direction=direction):
                edge = self.adj.get_lower() if direction < 0 else 1_488
                self.adj.set_value(edge)
                outer_adj.set_value(256)
                self.clock.get_frame_time.return_value = 0
                with patch("gtk_scroll._target", return_value=item):
                    self.assertTrue(self.wheel._scroll(controller, 0, direction))
                    with patch.object(outer, "get_mapped", return_value=True):
                        self.settle()
                    self.assertEqual(self.adj.get_value(), edge)
                    self.assertAlmostEqual(outer_adj.get_value(), 256 + direction * 64)
                    outer_adj.set_value(edge)
                    self.assertTrue(self.wheel._scroll(controller, 0, direction))
                    self.assertFalse(self.wheel.tick)
                    self.assertTrue(self.wheel._scroll(controller, 0, -direction))
                    with patch.object(inner, "get_mapped", return_value=True):
                        self.settle()
                    self.assertAlmostEqual(self.adj.get_value(), edge - direction * 64)
                    self.assertEqual(outer_adj.get_value(), edge)

    def test_excess_edge_input_never_delays_first_reverse_notch(self):
        item = Gtk.Label()
        area = Gtk.ScrolledWindow(child=item, vadjustment=self.adj)
        wheel = self.scroll_controller()
        surface = self.scroll_controller(Gdk.ScrollUnit.SURFACE)
        with (
            patch("gtk_scroll._target", return_value=item),
            patch.object(area, "get_mapped", return_value=True),
        ):
            for sign, edge in ((1, 1488), (-1, 0)):
                self.adj.set_value(edge - sign * 2)
                self.assertTrue(self.wheel._scroll(surface, 0, sign * 15))
                for _ in range(20):
                    self.assertTrue(self.wheel._scroll(surface, 0, sign * 15))
                    self.assertTrue(self.wheel._scroll(wheel, 0, sign / 8))
                self.assertEqual(self.adj.get_value(), edge)
                self.assertFalse(self.wheel._scroll(surface, 0, -sign * 15))
                self.assertTrue(self.wheel._scroll(wheel, 0, -sign / 8))
                self.settle()
                self.assertAlmostEqual(self.adj.get_value(), edge - sign * 8)

    def test_scroll_event_position_is_converted_to_widget_coordinates(self):
        controller = self.scroll_controller()
        event = controller.get_current_event.return_value
        surface = event.get_surface.return_value
        pointer = event.get_seat.return_value.get_pointer.return_value
        native = Mock()
        native.get_surface_transform.return_value = (12, -8)
        surface.get_device_position.return_value = (True, 50, 30, 0)
        for has_event_position in (True, False):
            with self.subTest(has_event_position=has_event_position):
                event.get_position.return_value = (has_event_position, 50, 30)
                surface.get_device_position.reset_mock()
                native.pick.reset_mock()
                with patch.object(Gtk.Native, "get_for_surface", return_value=native):
                    self.assertIs(_target(controller), native.pick.return_value)
                native.pick.assert_called_once_with(38, 38, Gtk.PickFlags.DEFAULT)
                if has_event_position:
                    surface.get_device_position.assert_not_called()
                else:
                    surface.get_device_position.assert_called_once_with(pointer)

    def test_diagonal_wheel_event_is_left_to_gtk(self):
        controller = self.scroll_controller()
        area = Gtk.ScrolledWindow()
        for adj in (area.get_hadjustment(), area.get_vadjustment()):
            adj.configure(256, 0, 2_000, 1, 64, 512)
        for dx, dy in ((1, 0.25), (0.25, -1)):
            with self.subTest(dx=dx, dy=dy):
                self.assertTrue(self.move(1, 0))
                self.assertTrue(self.frame(24_000))
                current = self.adj.get_value()
                with patch("gtk_scroll._target", return_value=area):
                    self.assertFalse(self.wheel._scroll(controller, dx, dy))
                self.assertEqual(self.adj.get_value(), current)
                self.assertFalse(self.win.props.wheel_scrolling)
