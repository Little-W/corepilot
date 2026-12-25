"""LACT V/F curve data, gestures and driver limits."""

import unittest
from copy import deepcopy
from unittest.mock import Mock

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Gdk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_gpu_amd import AmdLevels
from gtk_gpu_vf import CurveState, VfCurve
from lact_client import LactError


def table(n=127):
    return dict(
        gpu_offsets={"0": dict(min=-1000, max=500)},
        gpu_locked_clocks=[950, 1890],
        gpu_vf_curve=[
            dict(
                index=2 * i,
                voltage=450 + 6 * i,
                base_voltage=450 + 6 * i,
                freq=210 + i * 15,
                base_freq=210 + i * 15 - 8,
                freq_offset=-49,
            )
            for i in range(n)
        ],
    )


class ModelTests(unittest.TestCase):
    def setUp(self):
        self.model = CurveState(table())

    def test_preserve_reported_offsets_and_indices(self):
        m = self.model
        expected = m.config()
        self.assertEqual(len(expected), 127)
        self.assertEqual(expected["252"], dict(voltage=1206, clockspeed_offset=-49))
        m.set_clock(87, 1543)
        actual = m.config()
        self.assertEqual([i for i in actual if actual[i] != expected[i]], ["174"])
        self.assertEqual(actual["174"]["clockspeed_offset"], 36)
        self.assertEqual(actual, m.config(expected))
        self.assertEqual(m.vf, table()["gpu_vf_curve"])

    def test_sparse_config(self):
        m = self.model
        sparse = {"10": dict(clockspeed_offset=-49), "8": dict(voltage=474, clockspeed_offset=-49)}
        m.set_clock(30, 680)
        self.assertEqual(m.config(sparse), sparse | {"60": dict(voltage=630, clockspeed_offset=28)})

    def test_flat_segment_keeps_driver_offsets(self):
        data = table()
        for p in data["gpu_vf_curve"][-17:]:
            p["freq"] = 2025
        m = CurveState(data)
        before = m.config()
        m.flatten(110, False)
        self.assertEqual(m.config(), before)
        self.assertFalse(m.changed)
        self.assertFalse(m.undo)
        m.set_clock(113, 2030)
        m.flatten(110, False)
        self.assertEqual(m.config(), before)
        self.assertFalse(m.changed)

    def test_missing_p0_cannot_export(self):
        m = CurveState(table() | {"gpu_offsets": {}})
        self.assertFalse(m.supported)
        with self.assertRaises(LactError):
            m.config()
        self.assertGreater(m.bounds()[3], m.bounds()[2])

    def test_visible_and_reversed_ranges(self):
        m = self.model
        for end, start in [(100, 30), (30, 100)]:
            m.visible_range(start, end)
            self.assertEqual((m.first, m.stop), (38, 127))
            self.assertEqual(m.bounds()[:2], (678, 1206))
        m.visible_range(100, 100)
        self.assertEqual((m.first, m.stop), (125, 127))
        m = CurveState(table(1))
        m.visible_range(10, 10)
        x1, x2, y1, y2 = m.bounds()
        self.assertGreater(x2, x1)
        self.assertGreater(y2, y1)

    def test_shift_drag_on_visible_points(self):
        m = self.model
        m.visible_range(30, 80)
        before = m.state()
        m.selection = (780, 800)
        m.move(57, m.initial[57][1] + 50, True, before)
        for i, p in enumerate(m.points):
            self.assertEqual(p[1] - m.initial[i][1], 50 if 38 <= i < 101 else 0)
        m.move(57, m.initial[57][1], True, before)
        self.assertEqual(m.state(), before)

    def test_selected_and_limit_clamping(self):
        m = self.model
        m.selection = (490, 466)
        self.assertEqual(m.members(), [3, 4, 5, 6])
        before = m.state()
        m.move(4, 9999, False, before)
        for i in m.members():
            self.assertEqual(m.offsets[i], 500)
        m.move(4, -50, False, before)
        self.assertEqual(m.points[3][1], 1)
        self.assertEqual(m.points[4][1], 1)
        self.assertEqual(m.points[6][1], 31)
        self.assertEqual(m.offsets[7], -49)

    def test_flatten_selection_and_visible_right(self):
        m = self.model
        m.visible_range(10, 80)
        m.selection = (680, 720)
        m.flatten(24, True)
        self.assertTrue(all(m.points[i][1] == m.initial[24][1] for i in m.members()))
        self.assertEqual(m.points[46], m.initial[46])
        m.flatten(54, False)
        self.assertEqual(m.points[53], m.initial[53])
        self.assertEqual(m.points[100][1], m.points[54][1])
        self.assertEqual(m.points[101], m.initial[101])

    def test_defaults_restore_and_undo(self):
        m = self.model
        before = m.state()
        m.reset(True)
        self.assertTrue(m.changed)
        self.assertEqual(m.points, m.base)
        self.assertFalse(any(m.offsets))
        m.step()
        self.assertEqual(m.state(), before)
        m.step(True)
        self.assertTrue(m.changed)
        m.reset(False)
        self.assertFalse(m.changed)
        self.assertEqual(m.state(), before)
        m.step()
        m.flatten(40, False)
        self.assertFalse(m.redo)


def wait():
    loop = GLib.MainLoop()
    GLib.timeout_add(100, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class CurveTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.trial = Mock()
        self.editor = e = VfCurve(table(), self.trial, lambda: self.editor.model.changed)
        self.window = Adw.Window(content=e, default_width=610, default_height=560)
        self.addCleanup(self.window.destroy)
        self.addCleanup(e.close_editor)
        self.window.present()
        wait()

    def test_visible_drag_reverses(self):
        e = self.editor
        e.start.set_value(85)
        e.end.set_value(65)
        self.assertEqual((e.model.first, e.model.stop), (82, 107))
        e.pick.choose(6)
        self.assertEqual(e.plot.index, 6)
        self.assertEqual((e.model.first, e.model.stop), (0, 127))
        e.offset.set_value(40)
        self.assertEqual(e.y.get_value_as_int(), 332)
        e.y.set_value(305)
        self.assertEqual(e.offset.get_value_as_int(), 13)

    def test_drag_and_cancel(self):
        e = self.editor
        p = e.plot
        x, y = p.xy(*p.points[62])
        original = e.model.state()
        e._begin(e.drag, x, y)
        bounds = p.scale
        e._drag(e.drag, 0, -100)
        self.assertEqual(p.scale, bounds)
        self.assertTrue(e.model.changed)
        e._cancel()
        self.assertEqual(e.model.state(), original)

    def test_original_offset_restores_measured_frequency(self):
        e = self.editor
        e.select(90)
        e.offset.set_value(-48)
        self.assertTrue(e.model.changed)
        e.offset.set_value(-49)
        self.assertEqual(e.y.get_value_as_int(), e.initial[90][1])
        self.assertFalse(e.model.changed)
        e.offset.set_value(8)
        self.assertEqual(e.model.offsets[90], 8)
        self.assertTrue(e.model.changed)

    def test_shift_changes_during_one_drag(self):
        e = self.editor
        p = e.plot
        g = Mock()
        g.get_current_event_state.return_value = Gdk.ModifierType.SHIFT_MASK
        e._begin(g, *p.xy(*p.points[60]))
        e._drag(g, 0, -9)
        group = p.points.copy()
        g.get_current_event_state.return_value = Gdk.ModifierType(0)
        e._drag(g, 0, -13)
        self.assertEqual([i for i, point in enumerate(p.points) if point != group[i]], [60])
        g.get_current_event_state.return_value = Gdk.ModifierType.SHIFT_MASK
        e._drag(g, 0, -17)
        e._end()
        self.assertGreater(p.points[61][1], group[61][1])
        self.assertGreater(p.points[60][1] - group[60][1], p.points[61][1] - group[61][1])
        e._undo()
        self.assertFalse(e.model.changed)

    def test_drag_select_move_group_and_shift(self):
        e = self.editor
        p = e.plot
        g = Mock()
        g.get_current_event_state.return_value = Gdk.ModifierType(0)
        xa, y = p.xy(790, p.scale[3] - 30)
        xb, _ = p.xy(810, 0)
        e._begin(g, xb, y)
        e._drag(g, xa - xb, 0)
        e._end()
        self.assertEqual(e.model.members(), [57, 58, 59, 60])
        x, y = p.xy(*p.points[58])
        e._begin(g, x, y)
        e._drag(g, 0, -15)
        e._end()
        changed = [i for i, v in enumerate(p.points) if v != e.initial[i]]
        self.assertEqual(changed, e.model.members())
        e._undo()
        self.assertFalse(e.model.changed)
        g.get_current_event_state.return_value = Gdk.ModifierType.SHIFT_MASK
        e._begin(g, x, y)
        e._drag(g, 0, -8)
        e._end()
        self.assertEqual(sum(a != b for a, b in zip(p.points, e.initial)), 89)

    def test_menu_and_view_only(self):
        e = self.editor
        p = e.plot
        e.model.selection = (810, 880)
        x, y = p.xy(*p.points[72])
        e._context(None, 1, x, y)
        wait()
        self.assertTrue(e._menu.get_visible())
        e._menu.get_child().get_first_child().emit("clicked")
        self.assertTrue(e.model.changed)
        e.reset()
        e.set_access(False, True)
        e._context(None, 1, x, y)
        e._begin(e.drag, x, y)
        e._drag(e.drag, 0, 60)
        e._end()
        e.flatten()
        e.restore_base()
        self.assertFalse(e.model.changed)
        self.assertFalse(e.y.get_sensitive())
        self.assertFalse(e.buttons.get_visible())

    def test_popout_close_and_trial(self):
        e = self.editor
        e.present_editor(self.window)
        wait()
        self.assertFalse(e.try_btn.get_sensitive())
        e.y.set_value(1150)
        self.assertTrue(e.try_btn.get_sensitive())
        e.window.close()
        self.assertIsNone(e.window)
        self.assertIs(e.body.get_parent(), e)
        e.present_editor(self.window)
        self.assertEqual(e.y.get_value_as_int(), 1150)
        e.try_btn.emit("clicked")
        self.assertIsNone(e.window)
        self.trial.assert_called_once()

    def test_live_clock_does_not_edit(self):
        e = self.editor
        e.feed(
            dict(
                clockspeed={"gpu_clockspeed": 1575},
                voltage={"gpu": 887},
                active_power_states={"core": {"Index": 3}},
            )
        )
        self.assertEqual(e.plot.live, (887, 1575))
        self.assertIn("P3", e.live.get_label())
        self.assertFalse(e.model.changed)

    def test_rdna_point_bounds_and_removal(self):
        t = dict(
            kind="rdna",
            data=dict(
                vddc_curve=[dict(clockspeed=1351, voltage=770), dict(clockspeed=1900, voltage=1050)],
                od_range=dict(
                    curve_sclk_points=[dict(min=800, max=2150)] * 2,
                    curve_voltage_points=[None, dict(min=750, max=1200)],
                ),
            ),
        )
        initial = dict(gpu_vf_curve={"1": dict(voltage=1050)}, other=3)
        levels = AmdLevels(Gtk.Box(), t, initial)
        cfg = deepcopy(initial)
        levels.apply_to(cfg)
        self.assertEqual(cfg, initial)
        self.assertNotIn(("gpu_vf_curve", "0", "voltage"), levels.fields)
        levels.fields["gpu_vf_curve", "1", "voltage"][0].set_active(False)
        levels.fields["gpu_vf_curve", "0", "clockspeed"][1].set_value(2200)
        levels.apply_to(cfg)
        self.assertEqual(cfg, dict(gpu_vf_curve={"0": dict(clockspeed=2150)}, other=3))

    def test_gcn_memory_and_core(self):
        data = dict(
            od_range=dict(
                sclk=dict(min=300, max=2000), mclk=dict(min=200, max=1200), vddc=dict(min=800, max=1200)
            ),
            sclk_levels=[dict(clockspeed=852 + i * 150, voltage=800 + i * 90) for i in range(4)],
            mclk_levels=[dict(clockspeed=800, voltage=900)],
        )
        levels = AmdLevels(Gtk.Box(), dict(kind="gcn", data=data), {})
        self.assertEqual(len(levels.secondary), 4)
        self.assertFalse(any(row.get_visible() for row in levels.secondary))
        levels.expand.set_active(True)
        self.assertTrue(all(row.get_visible() for row in levels.secondary))
        levels.fields["mem_vf_curve", "0", "voltage"][1].set_value(910)
        levels.fields["gpu_vf_curve", "1", "clockspeed"][1].set_value(970)
        config = {}
        levels.apply_to(config)
        self.assertEqual(
            config,
            dict(mem_vf_curve={"0": dict(voltage=910)}, gpu_vf_curve={"1": dict(clockspeed=970)}),
        )
