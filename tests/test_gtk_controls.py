"""Test CPU editing with simulated service snapshots."""

import unittest

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

import hardware
import profiles
from gtk_controls import Controls
from i18n import tr

SETTINGS = dict(
    ratios=[46, 46] + [45] * 6,
    pl1=109,
    pl2=109,
    pl1_clamp=True,
    pl2_clamp=False,
    tau=56,
    tau2=0.00244140625,
    mmio_pl1=109,
    mmio_pl2=109,
    mmio_tau=55.967744,
    mmio_tau2=0.00244,
    locked=["mmio_tau2"],
    turbo=True,
    min_perf_pct=17,
    max_perf_pct=100,
    hwp_dynamic_boost=False,
    epp="balance_performance",
    epp_value=128,
    energy_perf_bias=6,
    ring_min=8,
    ring_max=38,
    temp_limit=100,
    c1e=True,
    clock_modulation=100,
    idle_states=["POLL", "C1_ACPI", "C2_ACPI", "C3_ACPI"],
    idle_limit=3,
    power_balance_core=16,
    power_balance_gpu=16,
    offsets=dict(core=-49.8046875, gpu=0, cache=0, uncore=0),
)


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(100, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class ControlTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.c = Controls()
        self.edits = []
        self.c.connect("field-edited", lambda _, key: self.edits.append(key))
        self.c.load(SETTINGS)

    def test_fields_and_reload(self):
        c = self.c
        self.assertEqual(set(c.fields) | {"offsets", "ratios"}, set(profiles.CPU_FIELDS))
        self.assertFalse(c.changes())
        self.assertFalse(self.edits)
        self.assertFalse(c.fields["mmio_tau2"].get_sensitive())
        self.assertFalse(c.slider["mmio_tau2"].get_sensitive())
        c.load({"locked": ["ratios", "offsets"], "ratios": [40] * 8, "offsets": {"core": -30}})
        self.assertFalse(any(w.get_sensitive() for w in c.fields.values()))
        self.assertFalse(c.ratios[0].get_sensitive())
        self.assertFalse(c.offsets["core"].get_sensitive())
        self.assertEqual(c.offsets["core"].get_value(), -30)
        self.assertFalse(c.changes())
        c.load({})
        self.assertFalse(c.ready)
        self.assertFalse(c.changes())
        self.assertFalse(self.edits)

    def test_epp_explicit_mode_at_original_value(self):
        c = self.c
        c.fields["epp_value"].set_value(101)
        self.assertEqual(c.changes(), {"epp_value": 101})
        c.epp.select(SETTINGS["epp"])
        self.assertEqual(c.changes(), {"epp": SETTINGS["epp"]})
        c.epp.select(None)
        self.assertEqual(c.changes(), {"epp_value": 128})
        c.epp.select("performance")
        self.assertEqual(c.changes(), {"epp": "performance"})
        self.assertEqual(self.edits, ["epp_value", "epp", "epp_value", "epp"])
        c.load(SETTINGS | dict(epp=None))
        self.assertIsNone(c.epp_mode)
        self.assertFalse(c.changes())
        c.fields["epp_value"].set_value(99)
        c.fields["epp_value"].set_value(128)
        self.assertEqual(c.changes(), {"epp_value": 128})

    def test_ratios(self):
        c = self.c
        self.assertEqual([w.get_label() for w in c.est], ["4.6 GHz"] * 2 + ["4.5 GHz"] * 6)
        c.stock.emit("clicked")
        self.assertEqual(c.changes(), {"ratios": profiles.STOCK})
        c.ratios[0].set_value(35)
        self.assertTrue(c.hint.has_css_class("warning"))
        c.all45.emit("clicked")
        self.assertFalse(c.changes())
        self.assertFalse(c.hint.has_css_class("warning"))
        self.assertEqual(set(self.edits), {"ratios"})

    def test_reported_ratio_limits_are_per_core_and_do_not_become_edits(self):
        c = self.c
        limits = [50, 50, 49, 49, 49, 48, 47, 46]
        current = [49, 49, 48, 48, 48, 47, 46, 45]
        data = SETTINGS | dict(ratios=current, ratio_limits=limits)
        c.load(data)
        self.assertEqual([field.get_range()[1] for field in c.ratios], limits)
        self.assertEqual(
            [label.get_text() for label in c.ratio_caps],
            [tr("上限 {}×", "Max {}×").format(limit) for limit in limits],
        )
        self.assertEqual([field.get_value_as_int() for field in c.ratios], current)
        self.assertIn(tr("可编程", "are programmable"), c.ratio_access.get_text())
        self.assertFalse(c.changes())
        self.assertFalse(self.edits)
        c.ratio_sliders[0].set_value(52)
        self.assertEqual(c.changes(), {"ratios": [50] + current[1:]})
        self.assertEqual(data["ratios"], [49, 49, 48, 48, 48, 47, 46, 45])

        c.load(data | dict(locked=["ratios"]))
        self.assertFalse(any(widget.get_sensitive() for widget in c.ratios + c.ratio_sliders))
        self.assertFalse(c.stock.get_sensitive())
        self.assertIn(tr("已锁定", "are locked"), c.ratio_access.get_text())
        c.stock.emit("clicked")
        self.assertEqual([field.get_value_as_int() for field in c.ratios], current)
        self.assertFalse(c.changes())

    def test_ratio_limits_accept_stock_and_reset_to_fallback_when_unavailable(self):
        c = self.c
        c.load(SETTINGS | dict(ratios=profiles.STOCK, ratio_limits=profiles.STOCK))
        self.assertEqual([field.get_range()[1] for field in c.ratios], profiles.STOCK)
        self.assertTrue(c.stock.get_sensitive())
        self.assertFalse(c.all45.get_sensitive())
        c.all45.emit("clicked")
        self.assertFalse(c.changes())

        for limits in (None, [50] * 7, [46, 50] + [46] * 6):
            with self.subTest(limits=limits):
                c.load(SETTINGS | dict(ratio_limits=limits))
                self.assertEqual([field.get_range()[1] for field in c.ratios], [46] * 8)
                self.assertTrue(c.all45.get_sensitive())
                self.assertFalse(c.changes())
        self.assertFalse(self.edits)

    def test_positive_offsets_and_per_domain_locks(self):
        c = self.c
        c.load(
            SETTINGS
            | dict(
                offsets=dict(core=12.5, cache=-5, gpu=10, uncore=25),
                voltage_modes={"gpu": "override"},
                voltage_locked=["cache"],
            )
        )
        for key, field in c.offsets.items():
            with self.subTest(key=key):
                self.assertEqual(field.get_range(), (hardware.OFFSET_MIN_MV, hardware.OFFSET_MAX_MV))
                self.assertEqual(field.get_sensitive(), key in ("core", "uncore"))
                self.assertEqual(c.slider[key].get_sensitive(), field.get_sensitive())
        self.assertEqual(c.offsets["gpu"].get_value(), 10)
        self.assertIn(tr("固定电压", "Fixed voltage"), c.rows["gpu"].get_subtitle())
        self.assertFalse(c.changes())
        self.assertFalse(self.edits)
        c.offsets["core"].set_text("+45")
        c.offsets["core"].update()
        self.assertEqual(c.changes(), {"offsets": {"core": 45}})
        c.zero.emit("clicked")
        self.assertEqual(c.changes(), {"offsets": {"core": 0, "uncore": 0}})
        self.assertEqual(c.offsets["cache"].get_value(), -5)
        self.assertEqual(c.offsets["gpu"].get_value(), 10)

    def test_power_and_offsets(self):
        c = self.c
        c.slider["cache"].set_value(-5)
        c.fields["idle_limit"].set_selected(0)
        c.fields["ring_max"].set_value(35)
        c.fields["pl1"].set_value(75.25)
        c.match.emit("clicked")
        self.assertEqual(
            c.changes(),
            dict(ring_max=35, idle_limit=1, pl1=75.25, mmio_pl1=75.25, offsets={"cache": -5}),
        )
        c.zero.emit("clicked")
        self.assertEqual(c.changes()["offsets"], {"core": 0})
        self.assertIn("offsets", self.edits)
        c.fields["tau2"].set_value(1 / 1024)
        self.assertEqual(c.changes()["tau2"], 0.000977)
        c.fields["clock_modulation"].select(62.5)
        self.assertEqual(c.changes()["clock_modulation"], 62.5)
        c.turbo.set_active(False)
        self.assertIs(c.changes()["turbo"], False)
        self.assertIs(type(c.changes()["ring_max"]), int)

    def test_mmio_reversible_minimum(self):
        c = self.c
        low = {"mmio_tau": 0.999424, "mmio_tau2": 0.000976}
        c.load(low)
        for key, value in low.items():
            self.assertEqual(c.fields[key].get_value(), value)
            self.assertTrue(c.fields[key].get_sensitive())
        self.assertFalse(c.changes())
        c.fields["mmio_tau"].set_value(0.9998)
        self.assertEqual(c.changes(), {"mmio_tau": 1})
        c.load(dict(mmio_tau=2, mmio_tau2=1))
        for key, value in low.items():
            c.fields[key].set_value(value)
        self.assertEqual(c.changes(), low)
        profiles.validate_saved(c.changes())

    def test_service_accepts_each_numeric_endpoint(self):
        c = self.c
        for key, field in (c.fields | c.offsets).items():
            if not isinstance(field, Gtk.SpinButton):
                continue
            lower, upper = field.get_range()
            if not field.get_digits():
                lower, upper = int(lower), int(upper)
            for value, previous in ((lower, upper), (upper, lower)):
                with self.subTest(key=key, value=value):
                    if key in c.offsets:
                        c.load({"offsets": {key: previous}})
                    else:
                        c.load({key: previous})
                    self.assertEqual(c.changes(), {})
                    field.set_value(value)
                    changes = c.changes()
                    self.assertEqual(list(changes), ["offsets" if key in c.offsets else key])
                    profiles.validate_saved(changes)

    def test_out_of_range_readings(self):
        c = self.c
        c.load(
            dict(
                pl1=201,
                mmio_pl1=120,
                tau2=0.0001,
                temp_limit=65,
                offsets={"core": -220, "cache": -40},
                ratios=[52] * 8,
            )
        )
        self.assertFalse(c.changes())
        self.assertFalse(self.edits)
        self.assertFalse(c.match.get_sensitive())
        self.assertFalse(c.stock.get_sensitive())
        for key in ("pl1", "tau2", "temp_limit", "core"):
            self.assertFalse(c.slider[key].get_sensitive())
            self.assertIn(tr("当前读数", "Current value"), c.rows[key].get_subtitle())
        c.zero.emit("clicked")
        self.assertEqual(c.changes(), {"offsets": {"cache": 0}})
        c.load(SETTINGS)
        self.assertTrue(c.fields["pl1"].get_visible())
        self.assertTrue(c.stock.get_sensitive())
        self.assertFalse(c.changes())

    def test_readings(self):
        c = self.c
        c.load(
            SETTINGS
            | dict(
                voltage_modes={"core": "adaptive", "gpu": "override"},
                voltage_targets={"gpu": 900},
                voltage_ratios={"core": 28},
                pp1_tau=0.001,
                pp1_limit=8,
                speed_shift=True,
                speed_shift_min=12,
                pl4=101.25,
                bd_prochot=True,
            )
        )
        self.assertIn("900 mV", c.vdetail.get_label())
        self.assertIn("28", c.vdetail.get_label())
        self.assertFalse(c.offsets["gpu"].get_sensitive())
        self.assertIn("8.00 W", c.planes.get_label())
        self.assertIn("0.001000", c.planes.get_label())
        self.assertIn("12", c.status.get_label())
        self.assertIn("101.2 W", c.mmio.get_label())
        self.assertIn(tr("开启", "On"), c.thermal.get_label())
        self.assertFalse(c.changes())

    def test_pages_fit(self):
        c = self.c
        for page in (c.frequency, c.power, c.voltage):
            window = Gtk.Window(default_width=610, default_height=480, child=page)
            self.addCleanup(window.destroy)
            window.present()
            render()
            self.assertEqual(window.get_width(), 610)
            self.assertEqual(page.get_policy()[0], Gtk.PolicyType.NEVER)
            self.assertLessEqual(page.get_hadjustment().get_upper(), 610)
            self.assertGreater(page.get_vadjustment().get_upper(), 480)
            window.destroy()
        self.assertFalse(c.changes())
