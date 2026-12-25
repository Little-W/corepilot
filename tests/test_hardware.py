# SPDX-License-Identifier: GPL-3.0-only
"""In-memory hardware model. Never open a hardware device."""

import unittest
from pathlib import Path
from unittest.mock import patch

import hardware as h

STOCK = [46, 46, 45, 45, 45, 44, 43, 42]
CURRENT = [46, 46, 45, 45, 45, 45, 45, 45]
MIN = h._PSTATE / "min_perf_pct"
MAX = h._PSTATE / "max_perf_pct"
BOOST = h._PSTATE / "hwp_dynamic_boost"
CPUINFO = """vendor_id: GenuineIntel
cpu family: 6
model: 141
model name: 11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz
physical id: 0"""


class HardwareTests(unittest.TestCase):
    def setUp(self):
        self.reg = {
            0x1AD: int.from_bytes(bytes(CURRENT), "little"),
            0x606: 3 | (10 << 16),
            0x638: 0,
            0x639: 0,
            0x63A: 0x10,
            0x640: 0,
            0x641: 0,
            0x642: 0x10,
            0x64B: 0,
            0x610: (
                109 * 8
                | 3 << 15
                | 111 << 17
                | 0x55 << 24
                | (109 * 8 | 3 << 15 | 42 << 17 | 9 << 24) << 32
            ),
            0x1A2: 0x123440640055,
            0xCE: (1 << 30) | (1 << 28),
            0x194: 0x90000,
            0x150: 0,
            0x1FC: 0x800003,
            0x770: 1,
            0x1A0: 1 << 16,
        }
        self.cpus = {0: {0x19A: 0x100, 0x774: 0}, 1: {0x19A: 0x200, 0x774: 0}}
        self.cpu_writes = []
        self.volts = {0: 0xF9A00000, 1: 0, 2: 0, 4: 0}
        self.caps = {0: 0x732, 1: 0x72A, 2: 0x72A, 4: 0x600}
        self.cap_queries = []
        self.writes = []
        policies = [Path("policy0"), Path("policy1")]
        self.paths = [p / "energy_performance_preference" for p in policies]
        self.files = {Path("/proc/cpuinfo"): CPUINFO, h._TURBO: "0", MIN: "17", MAX: "100", BOOST: "0"}
        self.files[h._CPU / "online"] = "0-1"
        self.files[h._CPU / "present"] = "0-1"
        self.idle_names = ["POLL", "C1_ACPI", "C2_ACPI", "C3_ACPI"]
        for cpu in self.cpus:
            self.files[h._bias_path(cpu)] = "6"
            for i, label in enumerate(self.idle_names):
                directory = h._idle_dir(cpu) / f"state{i}"
                self.files[directory / "name"] = label
                self.files[directory / "disable"] = "0"
        for name in ("initial_min", "min", "initial_max", "max"):
            self.files[h._RING / (name + "_freq_khz")] = "800000" if "min" in name else "3800000"
        self.sys_writes = []
        for p, path in zip(policies, self.paths):
            self.files[p / "scaling_driver"] = "intel_pstate"
            self.files[path] = "performance"
            self.files[p / "energy_performance_available_preferences"] = " ".join(h._EPP)
        for name, mock in (
            ("_read", self.read_file),
            ("_write", self.write_file),
            ("_idle_indices", lambda cpu: list(range(len(self.idle_names)))),
            ("_idle_writable", lambda d: d / "disable" in self.files),
            ("_policies", lambda: policies),
            ("_rd", self.reg.__getitem__),
            ("_wr", self.wr),
            ("_rd_cpu", lambda cpu, reg: self.cpus[cpu][reg]),
            ("_wr_cpu", self.wr_cpu),
        ):
            proc = patch.object(h, name, mock)
            proc.start()
            self.addCleanup(proc.stop)

    def read_file(self, path):
        if path not in self.files:
            raise FileNotFoundError(str(path))
        return self.files[path]

    def write_file(self, path, value):
        self.assertIn(path, self.files)
        self.sys_writes.append((path, value))
        if path == h._TURBO and value == "1" and MIN in self.files:
            self.files[MIN] = str(min(int(self.files[MIN]), 50))
        if path == MIN:
            value = str(min(int(value), int(self.files[MAX])))
        if path == MAX:
            value = str(max(int(value), int(self.files[MIN])))
        self.files[path] = value

    def wr_cpu(self, cpu, reg, value):
        self.assertEqual(reg, 0x19A)
        self.cpu_writes.append((cpu, reg, value))
        self.cpus[cpu][reg] = value

    def wr(self, reg, value):
        if reg == 0x150 and (value >> 32) & 255 == 1:
            plane = (value >> 40) & 255
            self.assertEqual(value, 0x8000000100000000 | (plane << 40))
            self.cap_queries.append(plane)
            self.reg[reg] = self.caps[plane]
            return
        self.writes.append((reg, value))
        if reg != 0x150:
            self.reg[reg] = value
            return
        self.assertTrue(value >> 63)
        plane = (value >> 40) & 255
        op = (value >> 32) & 255
        self.assertIn(op, (16, 17))
        if plane not in self.volts:
            self.reg[reg] = 0x500000000
            return
        if op == 17:
            self.volts[plane] = value & 0xFFFFFFFF
        self.reg[reg] = self.volts[plane] if op == 16 else 0

    def test_no_plane_echo_and_status_five(self):
        data = h.read_settings()
        self.assertEqual(data["offsets"], dict(core=-49.8046875, cache=0, gpu=0, uncore=0))
        self.assertFalse(data["warnings"])
        self.assertEqual([v >> 40 & 255 for _, v in self.writes], [0, 2, 1, 4])
        with self.assertRaisesRegex(RuntimeError, "状态码 5"):
            h._mailbox(3)
        del self.volts[4]
        data = h.read_settings()
        self.assertNotIn("uncore", data["offsets"])
        self.assertIn("uncore", data["warnings"][0])
        self.assertIn("状态码 5", data["warnings"][0])
        self.assertEqual(data["locked"], [])
        self.assertEqual(data["ratios"], CURRENT)
        self.assertEqual(data["tau"], 56)
        self.assertEqual(data["pl1"], 109)
        self.assertEqual(data["temp_limit"], 100)
        self.assertTrue(data["turbo"])
        with self.assertRaises(RuntimeError):
            h.apply_settings({"turbo": False, "offsets": {"uncore": -20}})
        self.assertEqual(self.files[h._TURBO], "0")

    def test_apply_and_restore(self):
        before = h.read_settings()
        oldpower, oldtemp = self.reg[0x610], self.reg[0x1A2]
        change = dict(
            ratios=STOCK,
            pl1=45,
            pl2=90,
            tau=28,
            temp_limit=85,
            turbo=False,
            epp="power",
            offsets={"core": 0, "gpu": -125},
        )
        self.assertIsNone(h.apply_settings(change))
        data = h.read_settings()
        for k in change.keys() - {"offsets"}:
            self.assertEqual(data[k], change[k])
        self.assertEqual(data["offsets"]["gpu"], -125)
        self.assertIn((0x150, 0x80000111F0000000), self.writes)
        self.assertEqual(self.reg[0x1A2] ^ oldtemp, 15 << 24)
        mask = 0x7FFF | (127 << 17) | (0x7FFF << 32)
        self.assertEqual((self.reg[0x610] ^ oldpower) & ~mask, 0)
        h.apply_settings({k: before[k] for k in change.keys() - {"offsets"}})
        self.assertEqual(self.reg[0x610], oldpower)
        self.assertEqual(h.read_settings()["ratios"], CURRENT)

    def test_invalid_before_access(self):
        for bad in (
            {},
            [],
            {"locked": []},
            {"warnings": []},
            {"turbo": 1},
            {"ratios": [46] * 7},
            {"ratios": [47] * 8},
            {"ratios": STOCK[::-1]},
            {"ratios": [True] * 8},
            {"offsets": {"cache": 50.001}},
            {"offsets": {"core": True}},
            {"offsets": {"analogio": -5}},
            {"offsets": {"gpu": -201}},
            {"offsets": {"foo": 0}},
            {"offsets": {"core": float("nan")}},
            {"temp_limit": 101},
            {"pl2": float("inf")},
            {"tau": 0},
            {"pl1": False},
            {"epp": "power\n"},
            {"no_turbo": 1},
            {"pl1": 120},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                h.apply_settings(bad)
        self.assertFalse(self.writes)

    def test_power_plane_weights_and_restore(self):
        data = h.read_settings()
        for field in ("power_balance_core", "power_balance_gpu"):
            self.assertEqual(data[field], 16)
            self.assertNotIn(field, data["locked"])
        self.assertIs(data["pp0_enabled"], False)
        self.assertIs(data["pp1_enabled"], False)
        self.reg[0x63A] |= 0xFEDCBA98765432E0
        self.reg[0x642] |= 0x123456789ABCDE20
        before = self.reg.copy()
        self.writes.clear()
        h.apply_settings(dict(power_balance_core=0, power_balance_gpu=31))
        self.assertEqual(self.writes, [(0x63A, 0xFEDCBA98765432E0), (0x642, 0x123456789ABCDE3F)])
        h.apply_settings(dict(power_balance_core=16, power_balance_gpu=16))
        self.assertEqual(self.reg, before)
        self.assertFalse(self.sys_writes or self.cpu_writes)

    def test_plane_status_and_tdp_decode(self):
        self.reg[0x606] = 3 | (14 << 8) | (10 << 16)
        self.reg[0x638] = (1 << 63) | (10 << 17) | (1 << 15) | 361
        self.reg[0x640] = (1 << 31) | (11 << 17) | (1 << 16) | 80
        self.reg[0x639] = (1 << 32) | 24576
        self.reg[0x641] = 4096
        self.reg[0x64B] = 0xFFFFFFFE
        data = h.read_settings()
        self.assertEqual((data["pp0_limit"], data["pp1_limit"]), (45.125, 10))
        self.assertEqual((data["pp0_tau"], data["pp1_tau"]), (1, 2))
        self.assertEqual((data["pp0_energy_j"], data["pp1_energy_j"]), (1.5, 0.25))
        self.assertIs(data["pp0_enabled"], True)
        self.assertIs(data["pp1_enabled"], False)
        self.assertIs(data["pp0_clamp"], False)
        self.assertIs(data["pp1_clamp"], True)
        self.assertIs(data["pp0_locked"], False)
        self.assertIs(data["pp1_locked"], True)
        self.assertEqual(data["tdp_level"], 2)
        self.assertIs(data["tdp_locked"], True)
        self.assertEqual(data["locked"], ["power_balance_gpu"])
        for key in data:
            if key.startswith(("pp0_", "pp1_", "tdp_")):
                with self.subTest(key=key), self.assertRaises(ValueError):
                    h.apply_settings({key: data[key]})

    def test_plane_validation_and_independent_locking(self):
        for key in ("power_balance_core", "power_balance_gpu"):
            for invalid in (True, -1, 32, 16.0, "15", None):
                with self.subTest(key=key, value=invalid), self.assertRaises(ValueError):
                    h.apply_settings({key: invalid})
        for locked, other in ((0x638, 0x640), (0x640, 0x638)):
            self.reg[locked] = 1 << 31
            self.reg[other] = 0
            self.writes.clear()
            with self.assertRaisesRegex(RuntimeError, "已锁定"):
                h.apply_settings(dict(power_balance_core=11, power_balance_gpu=19))
            self.assertFalse(self.writes)
            key = "power_balance_core" if other == 0x638 else "power_balance_gpu"
            h.apply_settings({key: 29})
            self.assertEqual(self.writes, [(other + 2, 29)])

    def test_plane_lock_changes_during_transaction(self):
        def lock_gpu(reg, value):
            self.wr(reg, value)
            self.reg[0x640] = 1 << 31

        with patch.object(h, "_wr", lock_gpu), self.assertRaisesRegex(RuntimeError, "已锁定"):
            h.apply_settings(dict(power_balance_core=10, power_balance_gpu=22))
        self.assertEqual(self.writes, [(0x63A, 10), (0x63A, 16)])

    def test_plane_ignored_write_rolls_back(self):
        original = self.reg.copy()

        def ignore_gpu(reg, value):
            if reg != 0x642:
                self.wr(reg, value)

        with patch.object(h, "_wr", ignore_gpu), self.assertRaisesRegex(RuntimeError, "回读"):
            h.apply_settings(dict(pl1=65, power_balance_core=30, power_balance_gpu=1))
        self.assertEqual(self.reg, original)

    def test_plane_missing_limit_or_status(self):
        def read(reg):
            if reg in (0x638, 0x641, 0x64B):
                raise OSError("unsupported")
            return self.reg[reg]

        with patch.object(h, "_rd", read):
            data = h.read_settings()
            self.assertIn("power_balance_core", data["locked"])
            self.assertEqual(data["power_balance_core"], 16)
            self.assertNotIn("pp0_limit", data)
            self.assertNotIn("pp1_energy_j", data)
            self.assertNotIn("tdp_level", data)
            self.assertNotIn("tdp_locked", data)
            self.assertEqual(data["pp1_limit"], 0)
            self.writes.clear()
            with self.assertRaises(OSError):
                h.apply_settings(dict(power_balance_core=1))
            self.assertFalse(self.writes)

    def test_locked_and_disabled(self):
        self.reg[0x610] |= 1 << 63
        self.reg[0x1A2] |= 1 << 31
        self.assertEqual(
            set(h.read_settings()["locked"]),
            {"temp_limit", "pl1", "pl2", "tau", "tau2", "pl1_clamp", "pl2_clamp"},
        )
        self.reg[0x610] &= ~((1 << 63) | (1 << 15))
        self.reg[0x1A2] &= ~(1 << 31)
        self.reg[0xCE] &= ~(1 << 30)
        self.assertEqual(set(h.read_settings()["locked"]), {"temp_limit", "pl1", "tau", "pl1_clamp"})
        self.writes.clear()
        for key in ("pl1", "tau", "temp_limit"):
            with self.assertRaises(RuntimeError):
                h.apply_settings({"ratios": STOCK, key: 80})
        self.assertFalse(self.writes)
        self.reg[0x610] ^= (1 << 15) | (1 << 47)
        self.assertIn("pl2", h.read_settings()["locked"])

    def test_ignored_write_rolls_back_prior_changes(self):
        h._ratio_limits()
        original = self.reg.copy()
        oldfiles = self.files.copy()

        def ignore(path, value):
            if path != self.paths[1]:
                self.files[path] = value

        with patch.object(h, "_write", ignore), self.assertRaisesRegex(RuntimeError, "回读"):
            h.apply_settings(dict(pl1=45, ratios=STOCK, turbo=False, epp="power"))
        self.assertEqual(self.files, oldfiles)
        self.assertEqual(self.reg, original)

    def test_failure_after_mutation(self):
        original = self.volts.copy()

        def fail(reg, value):
            self.wr(reg, value)
            if value == 0x80000111F0000000:
                raise OSError("device error")

        with patch.object(h, "_wr", fail), self.assertRaisesRegex(RuntimeError, "device error"):
            h.apply_settings({"offsets": {"core": 0, "gpu": -125}})
        self.assertEqual(self.volts, original)

    def test_voltage_rounding_preserves_other_bits(self):
        self.volts[2] = 0x12345
        h.apply_settings({"offsets": {"cache": -50}})
        self.assertEqual(self.volts[2], 0xF9A12345)
        h.apply_settings({"offsets": {"cache": -200}})
        self.assertGreaterEqual(h.read_settings()["offsets"]["cache"], -200)

    def test_positive_offsets_are_reversible_in_every_domain(self):
        self.volts[2] = 0x12345
        original = self.volts.copy()
        before = h.read_settings()["offsets"]
        h.apply_settings({"offsets": dict(core=50, gpu=5, cache=12.5, uncore=1)})
        self.assertEqual(self.volts, {0: 51 << 21, 1: 5 << 21, 2: (13 << 21) | 0x12345, 4: 1 << 21})
        self.assertEqual(h.read_settings()["offsets"]["core"], 49.8046875)
        h.apply_settings({"offsets": before})
        self.assertEqual(original, self.volts)

    def test_only_supported_voltage_domains_are_writable(self):
        self.caps[1] &= ~(1 << 10)
        self.caps[2] = 5 << 32
        self.volts[4] = 52 << 21
        data = h.read_settings()
        self.assertEqual(set(data["voltage_locked"]), {"gpu", "cache", "uncore"})
        self.assertEqual(data["offsets"]["uncore"], 52 / 1.024)
        initial = self.volts.copy()
        for domain in data["voltage_locked"]:
            with self.assertRaises(RuntimeError):
                h.apply_settings({"offsets": {"core": 20, domain: 0}})
        self.assertEqual(self.volts, initial)

    def test_turbo_bins_and_live_capabilities(self):
        maximum = [50, 50, 49, 49, 49, 48, 47, 46]
        self.assertEqual(h.read_settings()["ratio_limits"], maximum)
        h.apply_settings({"ratios": maximum})
        self.assertEqual(h.read_settings()["ratios"], maximum)
        h.apply_settings({"ratios": CURRENT})
        self.caps[0] = 0x72F
        self.assertEqual(h.read_settings()["ratio_limits"], [47] * 7 + [46])
        with self.assertRaises(ValueError):
            h.apply_settings({"ratios": maximum})
        self.caps[0] = 0x732
        self.reg[0x194] = 1 << 17
        self.assertEqual(h.read_settings()["ratio_limits"], [v + 1 for v in STOCK])
        self.assertIn("ratios", h.read_settings()["locked"])
        self.assertEqual(self.reg[0x1AD], int.from_bytes(bytes(CURRENT), "little"))

    def test_cpu_locks_and_invalid_replies_cannot_raise_ratios(self):
        for reg, flags in ((0x194, 1 << 20), (0xCE, 0)):
            with patch.dict(self.reg, {reg: flags}):
                self.assertIn("ratios", h.read_settings()["locked"])
                with self.assertRaises(RuntimeError):
                    h.apply_settings({"ratios": STOCK})
                if reg == 0x194:
                    with self.assertRaises(RuntimeError):
                        h.apply_settings({"offsets": {"core": 10}})
        for invalid in (0, 0x632, 0x7FF, 0x500000000):
            self.caps[0] = invalid
            self.assertIn("ratios", h.read_settings()["locked"])
            with self.assertRaises(RuntimeError):
                h.apply_settings({"ratios": STOCK})
        self.assertFalse(any(reg == 0x1AD for reg, _ in self.writes))

    def test_busy_timeout(self):
        self.reg[0x150] = 1 << 63
        with patch.object(h.time, "monotonic", side_effect=[0, 1]), self.assertRaises(TimeoutError):
            h.apply_settings({"offsets": {"core": -20}})
        self.assertFalse(self.writes)

    def test_wrong_model(self):
        self.files[Path("/proc/cpuinfo")] = CPUINFO.replace("11800H", "11850H")
        with self.assertRaises(RuntimeError):
            h.apply_settings({"turbo": False})
        self.assertTrue(h.read_settings()["warnings"])
        self.assertFalse(self.writes)

    def test_tpl_fields_and_protection_bits(self):
        start = self.reg[0x610]
        before = h.read_settings()
        for key in ("pl1_enabled", "pl2_enabled", "pl1_clamp", "pl2_clamp"):
            self.assertIs(before[key], True)
        self.assertIs(before["pl_locked"], False)
        self.assertEqual(before["tau2"], 1.25)
        patch_values = dict(pl1_clamp=False, pl2_clamp=False, tau2=0.00244140625)
        h.apply_settings(patch_values)
        self.assertEqual(len(self.writes) - 4, 1)
        mask = (1 << 16) | (1 << 48) | (127 << 49)
        self.assertEqual(self.reg[0x610], (start & ~mask) | (33 << 49))
        after = h.read_settings()
        self.assertEqual({key: after[key] for key in patch_values}, patch_values)
        h.apply_settings({key: before[key] for key in patch_values})
        self.assertEqual(self.reg[0x610], start)
        self.reg[0x610] &= ~(1 << 47)
        for bad in (dict(tau2=1), dict(pl2_clamp=False)):
            with self.assertRaises(RuntimeError):
                h.apply_settings(bad)

    def test_mmio_fields_by_constraint_name(self):
        self.files.update({h._MMIO / "name": "package-0", h._MMIO / "enabled": "1"})
        for index, (kind, watts, seconds) in enumerate(
            (("short_term", 95, 0.25), ("long_term", 45, 28), ("peak_power", 180, 0))
        ):
            stem = f"constraint_{index}_"
            self.files[h._MMIO / (stem + "name")] = kind
            self.files[h._MMIO / (stem + "power_limit_uw")] = str(watts * 1000000)
            if seconds:
                self.files[h._MMIO / (stem + "time_window_us")] = str(int(seconds * 1e6))
        data = h.read_settings()
        self.assertEqual((data["mmio_pl1"], data["mmio_pl2"], data["pl4"]), (45, 95, 180))
        self.assertEqual((data["mmio_tau"], data["mmio_tau2"]), (28, 0.25))
        self.assertTrue(data["mmio_enabled"])
        self.assertEqual(data["pl1"], 109)
        self.assertFalse(data["warnings"])
        self.assertFalse(self.sys_writes)

    def test_read_only_and_invalid_controls(self):
        for bad in (
            dict(pl1_enabled=False),
            dict(pl2_enabled=False),
            dict(bd_prochot=False),
            dict(pl_locked=False),
            dict(temp_locked=False),
            dict(iccmax={"core": 20}),
            dict(pl4=200),
            dict(mmio_enabled=False),
            dict(speed_shift=False),
            dict(speedstep=False),
            dict(msr=0x1FC, value=0),
            dict(clock_modulation=0),
            dict(clock_modulation=51),
            dict(c1e=1),
            dict(pl2_clamp=1),
            dict(pl1_clamp=0),
            dict(tau2=0),
            dict(tau2=129),
            dict(epp_value=True),
            dict(epp_value=256),
            dict(epp_value=0, epp="power"),
            dict(epp="-1"),
            dict(epp="256"),
            dict(energy_perf_bias=16),
            dict(ring_min=7),
            dict(ring_max=39),
            dict(ring_min=25, ring_max=24),
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                h.apply_settings(bad)
        self.assertFalse(self.writes or self.cpu_writes or self.sys_writes)

    def test_ring_disjoint_ranges_and_rollback(self):
        minimum, maximum = h._RING / "min_freq_khz", h._RING / "max_freq_khz"
        self.files[maximum] = "1600000"
        before = self.files.copy()

        def fail(path, value):
            if path == BOOST:
                raise OSError("boost failure")
            self.write_file(path, value)

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "boost failure"):
            h.apply_settings(dict(ring_min=30, ring_max=35, hwp_dynamic_boost=True))
        self.assertEqual(self.files, before)
        self.assertEqual(
            self.sys_writes,
            [(maximum, "3500000"), (minimum, "3000000"), (minimum, "800000"), (maximum, "1600000")],
        )
        self.files[h._RING / "initial_max_freq_khz"] = "3400000"
        with self.assertRaises(ValueError):
            h.apply_settings(dict(ring_max=35))
        with self.assertRaises(ValueError):
            h.apply_settings(dict(ring_min=17))

    def test_epp_numeric_and_named_round_trip(self):
        names = {"0": "performance", "255": "power", "128": "balance_performance"}

        def driver(path, value):
            if path in self.paths:
                cpu = self.paths.index(path)
                if value.isdecimal():
                    self.cpus[cpu][0x774] = int(value) << 24
                value = names.get(value, value)
            self.write_file(path, value)

        with patch.object(h, "_write", driver):
            for number in (1, 128, 255, 0, 97):
                h.apply_settings(dict(epp_value=number))
                data = h.read_settings()
                self.assertEqual(data["epp_value"], number)
                self.assertEqual(data["epp"], names.get(str(number), str(number)))
            h.apply_settings(dict(epp="performance"))
            h.apply_settings(dict(epp="97"))
        self.assertEqual(h.read_settings()["epp_value"], 97)
        self.assertFalse(self.cpu_writes)

    def test_epp_and_epb_partial_failure(self):
        before = self.files.copy()

        def fail(path, value):
            self.write_file(path, value)
            if path == h._bias_path(1) and value == "15":
                raise OSError("EPB failure")

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "EPB failure"):
            h.apply_settings(dict(epp_value=60, energy_perf_bias=15))
        self.assertEqual(h.read_settings()["epp_value"], 0)
        self.assertEqual(h.read_settings()["energy_perf_bias"], 6)
        self.assertEqual(self.files, before)

    def test_online_cpu_change_aborts(self):
        def hotplug(path, value):
            self.write_file(path, value)
            self.files[h._CPU / "online"] = "0-2"

        with patch.object(h, "_write", hotplug), self.assertRaisesRegex(RuntimeError, "在线处理器"):
            h.apply_settings(dict(energy_perf_bias=11))
        self.assertEqual([self.files[h._bias_path(cpu)] for cpu in self.cpus], ["6", "6"])

    def test_hwp_and_voltage_metadata(self):
        for cpu in self.cpus.values():
            cpu[0x774] = 0x2E08
        self.volts[2] = 0x100000 | (1024 << 8) | 38
        data = h.read_settings()
        self.assertEqual((data["speed_shift_min"], data["speed_shift_max"]), (8, 46))
        self.assertEqual(data["voltage_modes"]["cache"], "override")
        self.assertEqual(data["voltage_targets"]["cache"], 1000)
        self.assertEqual(data["voltage_ratios"]["cache"], 38)
        with self.assertRaises(RuntimeError):
            h.apply_settings(dict(offsets={"cache": -20}))

    def setup_mmio(self, short_us=2440):
        self.files.update({h._MMIO / "name": "package-0", h._MMIO / "enabled": "1"})
        for index, (kind, power, time_us) in enumerate(
            (("short_term", 109, short_us), ("long_term", 109, 55967744))
        ):
            stem = f"constraint_{index}_"
            self.files[h._MMIO / (stem + "name")] = kind
            self.files[h._MMIO / (stem + "power_limit_uw")] = str(power * 1000000)
            self.files[h._MMIO / (stem + "time_window_us")] = str(time_us)
        return h._constraint_paths(h._MMIO, "mmio_")

    @staticmethod
    def kernel_window(us):
        # Linux rapl_default_compute_time_window, using integer microseconds.
        ticks = max(1, us // 976)
        power = 1 << (ticks.bit_length() - 1)
        f = 4 * (ticks - power) // power
        return power * (4 + f) * 976 // 4

    def test_mmio_nonrestorable_window_isolated(self):
        paths = self.setup_mmio()
        data = h.read_settings()
        self.assertEqual(data["locked"], ["mmio_tau2"])
        self.assertEqual(data["mmio_tau2"], 0.00244)
        self.assertEqual(self.kernel_window(2440), 1952)
        self.writes.clear()
        with self.assertRaisesRegex(RuntimeError, "精确恢复"):
            h.apply_settings(dict(mmio_pl1=45, mmio_tau2=0.01, pl1=50))
        self.assertFalse(self.sys_writes or self.writes)
        before = self.files.copy()
        h.apply_settings(dict(mmio_pl1=45, mmio_pl2=80, mmio_tau=28))
        self.assertEqual(
            self.sys_writes,
            [
                (paths["mmio_pl1"], "45000000"),
                (paths["mmio_pl2"], "80000000"),
                (paths["mmio_tau"], "27983872"),
            ],
        )
        h.apply_settings({k: data[k] for k in ("mmio_pl1", "mmio_pl2", "mmio_tau")})
        self.assertEqual(self.files, before)
        self.assertFalse(self.writes)

    def test_mmio_all_roundtrippable_times(self):
        paths = self.setup_mmio(3904)
        for key in ("mmio_tau", "mmio_tau2"):
            path = paths[key]
            for us in h._WINDOWS_US:
                if key == "mmio_tau" and us < 999424:
                    continue
                self.assertEqual(self.kernel_window(us), us)
                h.apply_settings({key: us / 1e6})
                self.assertEqual(int(self.files[path]), us)

    def test_mmio_failure_restores_reverse_order(self):
        paths = self.setup_mmio(3904)
        before = self.files.copy()

        def fail(path, value):
            self.write_file(path, value)
            if path == paths["mmio_tau2"] and value != "3904":
                raise OSError("MMIO failure")

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "MMIO failure"):
            h.apply_settings(dict(mmio_pl1=120, mmio_pl2=140, mmio_tau=56, mmio_tau2=1))
        self.assertEqual(self.files, before)
        self.assertEqual(
            [p for p, v in self.sys_writes],
            [
                paths[k]
                for k in ("mmio_pl2", "mmio_pl1", "mmio_tau2", "mmio_tau2", "mmio_pl1", "mmio_pl2")
            ],
        )
        self.assertFalse(self.writes)

    def test_mmio_disabled_locked_and_invalid(self):
        paths = self.setup_mmio()
        for bad in (
            dict(mmio_pl1=True),
            dict(mmio_pl2=151),
            dict(mmio_pl1=110),
            dict(mmio_pl2=100),
            dict(mmio_tau=0),
            dict(mmio_tau2=float("nan")),
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                h.apply_settings(bad)
        self.files[h._MMIO / "enabled"] = "0"
        self.assertTrue(h._MMIO_LIMITS.issubset(h.read_settings()["locked"]))
        with self.assertRaises(RuntimeError):
            h.apply_settings(dict(mmio_pl1=60))
        self.assertFalse(self.sys_writes)
        self.files[h._MMIO / "enabled"] = "1"
        before = self.files.copy()

        def ignore(path, value):
            if path != paths["mmio_pl2"]:
                self.write_file(path, value)

        with patch.object(h, "_write", ignore), self.assertRaisesRegex(RuntimeError, "回读"):
            h.apply_settings(dict(mmio_pl1=60, mmio_pl2=95))
        self.assertEqual(self.files, before)
        self.files[h._MMIO / "name"] = "psys"
        with self.assertRaises(OSError):
            h.apply_settings(dict(mmio_pl1=60))

    def test_msr_and_mmio_rollback_independently(self):
        paths = self.setup_mmio(3904)
        before, msr = self.files.copy(), self.reg.copy()

        def fail(path, value):
            if path == BOOST:
                raise OSError("later failure")
            self.write_file(path, value)

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "later failure"):
            h.apply_settings(
                dict(
                    pl1=45,
                    pl2=90,
                    tau=28,
                    tau2=1,
                    pl2_clamp=False,
                    mmio_pl1=40,
                    mmio_pl2=75,
                    mmio_tau=24,
                    mmio_tau2=0.5,
                    hwp_dynamic_boost=True,
                )
            )
        self.assertEqual(self.files, before)
        self.assertEqual(self.reg, msr)
        self.assertEqual([reg for reg, _ in self.writes], [0x610, 0x610])
        self.assertEqual({path for path, _ in self.sys_writes}, set(paths.values()))

    def test_mmio_refuses_changed_binding_and_does_not_touch_enable(self):
        paths = self.setup_mmio()
        (change,) = h._mmio_changes({"mmio_pl1": 60})
        self.files[paths["mmio_pl2"]] = "45000000"
        with self.assertRaises(RuntimeError):
            change.write(change.new)
        self.files[h._MMIO / "constraint_1_name"] = "short_term"
        with self.assertRaises(ValueError):
            change.write(change.new)
        self.assertFalse(self.sys_writes or self.cpu_writes or self.writes)

    def test_c1e_and_clock_modulation_restore(self):
        before = h.read_settings()
        for key in ("speedstep", "speed_shift", "bd_prochot", "c1e"):
            self.assertIs(before[key], True)
        self.assertEqual(before["clock_modulation"], 100)
        h.apply_settings(dict(c1e=False, clock_modulation=62.5))
        self.assertEqual(self.reg[0x1FC], 0x800001)
        self.assertEqual(self.cpu_writes, [(0, 0x19A, 0x11A), (1, 0x19A, 0x21A)])
        self.assertEqual(h.read_settings()["clock_modulation"], 62.5)
        h.apply_settings(dict(c1e=True, clock_modulation=100))
        self.assertEqual(self.reg[0x1FC], 0x800003)
        self.assertEqual([c[0x19A] for c in self.cpus.values()], [0x100, 0x200])

    def test_clock_failure_restores_cpu_and_package(self):
        before = self.reg.copy()

        def fail(cpu, reg, value):
            self.wr_cpu(cpu, reg, value)
            if cpu == 1 and value & 16:
                raise OSError("CPU 1 failed")

        with patch.object(h, "_wr_cpu", fail), self.assertRaisesRegex(RuntimeError, "CPU 1 failed"):
            h.apply_settings(dict(pl1_clamp=False, c1e=False, clock_modulation=75))
        self.assertEqual(self.reg, before)
        self.assertEqual([c[0x19A] for c in self.cpus.values()], [0x100, 0x200])
        self.cpus[1][0x19A] |= 0x1E
        self.assertNotIn("clock_modulation", h.read_settings())
        with self.assertRaises(RuntimeError):
            h.apply_settings(dict(clock_modulation=100))

    def test_idle_limit_order_and_restore(self):
        before = self.files.copy()
        data = h.read_settings()
        self.assertEqual(data["idle_states"], self.idle_names)
        self.assertEqual(data["idle_limit"], 3)
        self.writes.clear()
        h.apply_settings({"idle_limit": 1})
        expected = [(h._idle_dir(cpu) / f"state{i}/disable", "1") for i in (3, 2) for cpu in self.cpus]
        self.assertEqual(self.sys_writes, expected)
        h.apply_settings({"idle_limit": 1})
        self.assertEqual(self.sys_writes, expected)
        h.apply_settings({"idle_limit": 3})
        expected.extend(
            (h._idle_dir(cpu) / f"state{i}/disable", "0") for i in (2, 3) for cpu in self.cpus
        )
        self.assertEqual(self.sys_writes, expected)
        self.assertEqual(self.files, before)
        self.assertFalse(self.writes or self.cpu_writes)

    def test_idle_limit_invalid_inputs_and_read_only_names(self):
        for invalid in (0, -1, 4, True, 2.0, "2", None):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                h.apply_settings(dict(idle_limit=invalid, turbo=False))
        with self.assertRaises(ValueError):
            h.apply_settings(dict(idle_states=self.idle_names))
        self.assertFalse(self.sys_writes or self.writes or self.cpu_writes)

    def test_idle_limit_rejects_mismatched_or_incomplete_layouts(self):
        cpu1 = h._idle_dir(1)
        for path, value in (
            (cpu1 / "state2/name", "C6"),
            (cpu1 / "state2/disable", "2"),
            (cpu1 / "state3/disable", "1"),
            (h._CPU / "online", "0"),
        ):
            with self.subTest(path=path), patch.dict(self.files, {path: value}):
                data = h.read_settings()
                self.assertIn("idle_limit", data["locked"])
                self.assertNotIn("idle_limit", data)
                with self.assertRaises(RuntimeError):
                    h.apply_settings(dict(idle_limit=2))
        with patch.object(h, "_idle_indices", return_value=[0, 1, 3]):
            with self.assertRaises(RuntimeError):
                h.apply_settings(dict(idle_limit=1))
        with patch.object(h, "_idle_writable", return_value=False):
            self.assertIn("idle_limit", h.read_settings()["locked"])
            with self.assertRaises(RuntimeError):
                h.apply_settings(dict(idle_limit=1))
        del self.files[cpu1 / "state3/disable"]
        self.assertIn("idle_limit", h.read_settings()["locked"])
        with self.assertRaises(FileNotFoundError):
            h.apply_settings(dict(idle_limit=1))
        self.assertFalse(self.sys_writes)

    def test_idle_limit_protects_poll_and_rejects_gaps(self):
        for index in (0, 1, 2):
            disabled = {h._idle_dir(cpu) / f"state{index}/disable": "1" for cpu in self.cpus}
            with self.subTest(index=index), patch.dict(self.files, disabled):
                data = h.read_settings()
                self.assertEqual(data["idle_limit"], 3)
                self.assertIn("idle_limit", data["locked"])
                with self.assertRaises(RuntimeError):
                    h.apply_settings(dict(idle_limit=2))
        self.assertFalse(self.sys_writes)

    def test_idle_partial_failure_and_ignored_write(self):
        before = self.files.copy()
        for ignored in (False, True):

            def fail(path, value, ignored=ignored):
                if path == h._idle_dir(1) / "state2/disable" and value == "1":
                    if ignored:
                        return
                    self.write_file(path, value)
                    raise OSError("cpuidle write failed")
                self.write_file(path, value)

            with self.subTest(ignored=ignored), patch.object(h, "_write", fail):
                with self.assertRaisesRegex(RuntimeError, "回读|cpuidle write failed"):
                    h.apply_settings(dict(idle_limit=1))
                self.assertEqual(self.files, before)
        self.assertFalse(self.writes or self.cpu_writes)

    def test_idle_limit_restored_when_later_control_fails(self):
        h.apply_settings(dict(idle_limit=1))
        before = self.files.copy()

        def fail(path, value):
            if path == BOOST:
                raise OSError("boost failed")
            self.write_file(path, value)

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "boost failed"):
            h.apply_settings(dict(idle_limit=3, hwp_dynamic_boost=True))
        self.assertEqual(self.files, before)
        self.assertEqual(h.read_settings()["idle_limit"], 1)

    def test_optional_pstate_controls(self):
        data = h.read_settings()
        self.assertEqual(data["min_perf_pct"], 17)
        self.assertEqual(data["max_perf_pct"], 100)
        self.assertIs(data["hwp_dynamic_boost"], False)
        del self.files[BOOST]
        self.assertNotIn("hwp_dynamic_boost", h.read_settings())
        with self.assertRaises(FileNotFoundError):
            h.apply_settings(dict(ratios=STOCK, hwp_dynamic_boost=True))
        self.assertEqual(self.reg[0x1AD], int.from_bytes(bytes(CURRENT), "little"))
        del self.files[MAX], self.files[MIN]
        data = h.read_settings()
        self.assertFalse({"min_perf_pct", "max_perf_pct"} & data.keys())
        self.assertFalse(data["warnings"])
        with self.assertRaises(ValueError):
            h.apply_settings(dict(turbo=False, min_perf_pct=20))
        h.apply_settings(dict(turbo=False))
        self.assertEqual(self.sys_writes, [(h._TURBO, "1")])

    def test_invalid_perf_inputs_before_writes(self):
        self.files[MAX] = "80"
        for bad in (
            dict(min_perf_pct=True),
            dict(max_perf_pct=50.0),
            dict(min_perf_pct=-1),
            dict(max_perf_pct=101),
            dict(hwp_dynamic_boost=1),
            dict(hwp_dynamic_boost="0"),
            dict(min_perf_pct=81),
            dict(max_perf_pct=16),
            dict(min_perf_pct=33, max_perf_pct=32),
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                h.apply_settings(dict(bad, turbo=False, ratios=STOCK))
        self.assertFalse(self.sys_writes)
        self.assertFalse(self.writes)

    def test_disjoint_ranges_and_explicit_restore(self):
        self.files[MAX] = "40"
        h.apply_settings(dict(min_perf_pct=80, max_perf_pct=90))
        h.apply_settings(dict(max_perf_pct=40, min_perf_pct=17))
        self.assertEqual(self.sys_writes, [(MAX, "90"), (MIN, "80"), (MIN, "17"), (MAX, "40")])
        h.apply_settings(dict(min_perf_pct=0, max_perf_pct=0))
        h.apply_settings(dict(min_perf_pct=100, max_perf_pct=100))
        self.assertEqual((self.files[MIN], self.files[MAX]), ("100", "100"))

    def test_no_unrelated_writes(self):
        h.apply_settings(dict(hwp_dynamic_boost=True))
        self.assertIs(h.read_settings()["hwp_dynamic_boost"], True)
        h.apply_settings(dict(min_perf_pct=17, turbo=True, hwp_dynamic_boost=True))
        h.apply_settings(dict(max_perf_pct=65))
        h.apply_settings(dict(turbo=False))
        self.assertEqual(self.sys_writes, [(BOOST, "1"), (MAX, "65"), (h._TURBO, "1")])

    def test_turbo_preserves_unrequested_minimum(self):
        self.files[MIN] = "75"
        h.apply_settings(dict(turbo=False))
        self.assertEqual(self.sys_writes, [(h._TURBO, "1"), (MIN, "75")])
        self.assertEqual(self.files[MIN], "75")

    def test_rollback_leaves_external_upper_bound_change_intact(self):
        def fail(path, value):
            if path == BOOST:
                self.files[MAX] = "85"
                raise OSError("boost failed")
            self.write_file(path, value)

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "boost failed"):
            h.apply_settings(dict(min_perf_pct=35, hwp_dynamic_boost=True))
        self.assertEqual(self.files[MAX], "85")
        self.assertEqual(self.sys_writes, [(MIN, "35"), (MIN, "17")])

    def test_rollback_disabling_turbo_rechecks_minimum(self):
        self.files[h._TURBO] = "1"
        self.files[MIN] = "70"
        before = self.files.copy()

        def ignore_boost(path, value):
            if path != BOOST:
                self.write_file(path, value)

        with patch.object(h, "_write", ignore_boost), self.assertRaisesRegex(RuntimeError, "回读"):
            h.apply_settings(dict(turbo=True, hwp_dynamic_boost=True))
        self.assertEqual(self.files, before)
        self.assertEqual(self.sys_writes, [(h._TURBO, "0"), (h._TURBO, "1"), (MIN, "70")])

    def test_turbo_rollback_after_later_failure(self):
        self.files[MIN] = "75"
        before = self.files.copy()

        def fail(path, value):
            self.write_file(path, value)
            if path == BOOST and value == "1":
                raise OSError("boost failure")

        with patch.object(h, "_write", fail), self.assertRaisesRegex(RuntimeError, "boost failure"):
            h.apply_settings(
                dict(turbo=False, min_perf_pct=20, max_perf_pct=40, hwp_dynamic_boost=True)
            )
        self.assertEqual(self.files, before)
        self.assertEqual(
            self.sys_writes,
            [
                (h._TURBO, "1"),
                (MIN, "20"),
                (MAX, "40"),
                (BOOST, "1"),
                (BOOST, "0"),
                (h._TURBO, "0"),
                (MAX, "100"),
                (MIN, "75"),
            ],
        )

    def test_kernel_minimum_clamp_rolls_back(self):
        self.files[MIN] = "70"
        before = self.files.copy()

        def clamp(path, value):
            self.write_file(path, "17" if path == MIN and value == "0" else value)

        with patch.object(h, "_write", clamp), self.assertRaisesRegex(RuntimeError, "回读"):
            h.apply_settings(dict(turbo=False, min_perf_pct=0, max_perf_pct=30))
        self.assertEqual(self.files, before)
        self.assertNotIn(MAX, [path for path, value in self.sys_writes])


if __name__ == "__main__":
    unittest.main()
