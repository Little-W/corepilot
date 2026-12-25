"""Simulate self-describing Dell memory attributes without firmware access."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import board_inventory
import firmware as fw


class MemoryWmiTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        for name in ("_DMI", "_ATTR", "_BAT", "_PROFILES"):
            self.enterContext(patch.object(fw, name, root / name))
        for name in ("_ENTRIES", "_UDEV"):
            self.enterContext(patch.object(board_inventory, name, root / name))
        self.files(fw._DMI, sys_vendor="Dell Inc.", product_name="Dell G15 5511", bios_version="1.35.0")
        self.files(fw._ATTR, pending_reboot=0)
        self.enterContext(patch.object(fw, "fcntl"))
        self.writer = self.enterContext(patch.object(fw, "_write", side_effect=self.write))
        self.writes = []

    @staticmethod
    def files(path, **attrs):
        path.mkdir(exist_ok=True)
        for name, value in attrs.items():
            (path / name).write_text(f"{value}\n", encoding="ascii")
        return path

    def install(self, name, label, current, domain):
        attrs = dict(current_value=current, display_name=label, dell_modifier="")
        if isinstance(domain, str):
            attrs.update(type="enumeration", possible_values=domain, dell_value_modifier="")
        else:
            lo, hi, step = domain
            attrs.update(type="integer", min_value=lo, max_value=hi, scalar_increment=step)
        return self.files(fw._ATTR / name, **attrs)

    def write(self, rule, value):
        path = fw._ATTR / rule.attribute
        self.assertEqual(path.resolve().parent, fw._ATTR)
        self.assertTrue((path / "current_value").is_file())
        self.writes.append((rule.attribute, value))
        self.files(path, current_value=value)

    def state(self):
        rules = fw._rules()
        return fw._available(rules, rules)

    def reject(self, **change):
        for call in (fw.validate, fw.apply_settings):
            with self.assertRaises(ValueError):
                call(change)
        self.writer.assert_not_called()

    def test_secondary_timings_and_auto_round_trip(self):
        for symbol, maximum in (
            ("tCWL", 35),
            ("tFAW", 127),
            ("tRFC", 1023),
            ("tRRD", 31),
            ("tRTP", 16),
            ("tWR", 44),
            ("tWTR", 28),
            ("NMode", 2),
        ):
            self.install("Memory" + symbol, symbol, 0, (0, maximum, 1))
        self.install("MemoryTrcdTrp", "tRCD/tRP", 0, (0, 63, 1))
        original, options = self.state()
        updated = dict(
            fw_mem_trcd_rp=20,
            fw_mem_tcwl=16,
            fw_mem_tfaw=32,
            fw_mem_trfc=560,
            fw_mem_trrd=6,
            fw_mem_trtp=8,
            fw_mem_twr=16,
            fw_mem_twtr=8,
            fw_mem_nmode=2,
        )
        self.assertEqual(original, dict.fromkeys(updated, 0))
        self.assertEqual(options["fw_mem_trtp"], [0, 5, 6, 7, 8, 9, 10, 12])
        self.assertEqual(options["fw_mem_twr"], [0, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 24, 30, 34, 40])
        for key, maximum in dict(
            fw_mem_tcwl=34,
            fw_mem_tfaw=63,
            fw_mem_trfc=1023,
            fw_mem_trrd=15,
            fw_mem_twtr=28,
            fw_mem_nmode=2,
        ).items():
            self.assertEqual(max(options[key]), maximum)
            self.reject(**{key: maximum + 1})
        self.reject(fw_mem_trtp=11)
        self.reject(fw_mem_twr=22)
        self.reject(fw_mem_nmode=True)
        self.reject(fw_mem_trfc="560")
        self.reject(fw_mem_tcwl=16, fw_thermal="Cool")
        fw.validate(updated)
        fw.apply_settings(updated)
        self.assertEqual(self.state()[0], updated)
        fw.apply_settings(original)
        self.assertEqual(self.state()[0], original)
        self.assertEqual(len(self.writes), 2 * len(updated))

    def test_merged_and_separate_attributes_are_read_only_if_both_present(self):
        self.install("tRCD_tRP", "tRCD / tRP", 20, (0, 63, 1))
        self.install("tRCD", "tRCD", 20, (16, 24, 1))
        self.install("tRP", "tRP", 18, (16, 24, 1))
        current, options = self.state()
        self.assertEqual(current, dict(fw_mem_trcd_rp=20, fw_mem_trcd=20, fw_mem_trp=18))
        self.assertFalse(options)
        for key in current:
            self.reject(**{key: 22})
        self.reject(fw_mem_trcd=20, fw_mem_trcd_rp=20)

    def test_alias_conflict_and_misleading_name(self):
        self.install("tRCDtRP", "tRCD/tRP", 18, (0, 63, 1))
        self.install("MemoryTrp", "Row Precharge Time (ns)", 18, (10, 22, 1))
        self.assertFalse(self.state()[1])
        self.reject(fw_mem_trcd_rp=20)
        self.install("MemTrcdRp", "tRCD/tRP", 18, (0, 63, 1))
        self.assertNotIn("fw_mem_trcd_rp", self.state()[0])

    def test_profile_is_separate_and_limited_to_known_values(self):
        p = self.install("MemoryProfile", "Memory Profile", "Default", "Default;Custom;")
        self.install("MemoryGearMode", "Memory Gear Mode", 1, (1, 2, 1))
        self.reject(fw_mem_profile="XMP1")
        self.reject(fw_mem_profile="Custom", fw_mem_gear=2)
        for raw in (
            "Auto;Custom;",
            "Default;Custom;XMP1;",
            "Default;Custom Profile;",
            "Default;Custom;Custom;",
        ):
            self.files(p, possible_values=raw)
            self.assertNotIn("fw_mem_profile", self.state()[1])
            self.reject(fw_mem_profile="Custom")
        self.files(p, possible_values="Default;Custom;", dell_modifier="[SuppressIf:Other=Enabled]")
        self.assertEqual(self.state()[0]["fw_mem_profile"], "Default")
        self.reject(fw_mem_profile="Custom")
        self.files(p, dell_modifier="")
        fw.apply_settings({"fw_mem_profile": "Custom"})
        fw.apply_settings({"fw_mem_profile": "Default"})
        self.assertEqual(self.writes, [("MemoryProfile", "Custom"), ("MemoryProfile", "Default")])

    def test_profile_dependencies(self):
        p = self.install("SpdProfileSelected", "Memory profile", 0, (0, 1, 1))
        self.install("tCWL", "tCWL", 14, (0, 34, 1))
        self.assertFalse(self.state()[1])
        self.reject(fw_mem_tcwl=16)
        self.reject(fw_mem_profile=1)
        self.files(p, current_value=1, dell_modifier="conditional")
        self.reject(fw_mem_tcwl=16)
        self.files(p, dell_modifier="", max_value=3)
        self.reject(fw_mem_tcwl=16)
        self.files(p, max_value=1)
        self.assertEqual(set(self.state()[1]), {"fw_mem_tcwl"})
        fw.apply_settings({"fw_mem_tcwl": 16})
        self.assertEqual(self.writes, [("tCWL", 16)])

    def test_limit_and_rate_are_distinct(self):
        self.install(
            "MaximumMemoryFrequency", "Maximum Memory Frequency", "Auto", "Auto;2933 MT/s;3200 MT/s;"
        )
        self.install("MemoryDataRate", "Memory Data Rate", 2933, (2133, 3200, 1))
        self.reject(fw_mem_max_rate=3200)
        self.reject(fw_mem_rate="3200 MT/s")
        fw.apply_settings({"fw_mem_max_rate": "3200 MT/s"})
        self.assertEqual(self.state()[0], dict(fw_mem_rate=2933, fw_mem_max_rate="3200 MT/s"))
        fw.apply_settings({"fw_mem_max_rate": "Auto"})
        self.assertEqual([name for name, _ in self.writes], ["MaximumMemoryFrequency"] * 2)

    def test_limit_rejects_mislabeled_and_duplicate_sources(self):
        path = self.install("DdrFreqLimit", "Memory Frequency", 0, (0, 3200, 1))
        self.reject(fw_mem_max_rate=3200)
        self.reject(fw_mem_rate=3200)
        self.files(path, display_name="Maximum Memory Frequency")
        options = self.state()[1]["fw_mem_max_rate"]
        self.assertIn(0, options)
        self.assertIn(2933, options)
        self.reject(fw_mem_max_rate=8400)
        self.install("MaxMemoryFrequency", "Maximum Memory Frequency", 0, (0, 3200, 1))
        self.reject(fw_mem_max_rate=3200)

    def test_unknown_enumerations_and_modifiers(self):
        path = self.install("NMode", "Command Rate", "Auto", "Auto;1N;2N;")
        self.assertEqual(self.state()[1]["fw_mem_nmode"], ["Auto", "1N", "2N"])
        for raw in ("Auto;1N;2N;3N;", "Auto;1N;2;", "0;Auto;1;2;", "Auto;1N;;2N;"):
            self.files(path, possible_values=raw)
            self.reject(fw_mem_nmode="1N")
            self.assertNotIn("fw_mem_nmode", self.state()[1])
        self.files(path, possible_values="Auto;1N;2N;", dell_value_modifier="unknown")
        self.reject(fw_mem_nmode="1N")
        self.install("tWR", "tWR", "Auto", "Auto;12;13;16;")
        self.reject(fw_mem_twr="16")

    def test_bounded_choices(self):
        path = self.install("tRFC", "tRFC", 0, (0, 1023, 1))
        self.assertLessEqual(len(self.state()[1]["fw_mem_trfc"]), 1024)
        self.files(path, max_value=10**14)
        self.reject(fw_mem_trfc=560)
        self.files(path, max_value=1023, scalar_increment=16)
        self.reject(fw_mem_trfc=561)
        self.assertIn(560, self.state()[1]["fw_mem_trfc"])
        self.install("tREFI", "tREFI", 0, (0, 65535, 1))
        self.assertNotIn("fw_mem_trefi", self.state()[1])
        self.reject(fw_mem_trefi=12000)
        spec = fw._timing("tRFC", "Refresh Recovery Time", "RefreshRecoveryTime", range(10**14))
        self.assertEqual(fw._memory_choices(path, "fw_mem_trfc", spec), ())
        self.files(path, type="enumeration", possible_values="0;" * 4096)
        self.assertNotIn("fw_mem_trfc", self.state()[1])

    def test_timing_bounds_and_explicit_command_rate(self):
        self.install("tRRD", "tRRD", 6, (0, 255, 1))
        self.reject(fw_mem_trrd=8)
        self.install("NModeSupport", "Command Rate", "Auto", "Auto;1T;2T;")
        self.reject(fw_mem_nmode="1N")
        fw.apply_settings({"fw_mem_nmode": "2T"})
        self.assertEqual(self.writes, [("NModeSupport", "2T")])

    def test_recovery_after_partial_write(self):
        self.install("tRCDtRP", "tRCD/tRP", 20, (0, 63, 1))
        self.install("tRFC", "tRFC", 560, (0, 1023, 1))
        before = self.state()

        def partial(rule, value):
            self.write(rule, value)
            if value == 640:
                raise OSError("simulated WMI failure")

        self.writer.side_effect = partial
        with self.assertRaisesRegex(OSError, "WMI"):
            fw.apply_settings({"fw_mem_trfc": 640, "fw_mem_trcd_rp": 22})
        self.assertEqual(self.state(), before)
        self.assertEqual(self.writes[-2:], [("tRFC", 560), ("tRCDtRP", 20)])

    def test_descriptions(self):
        self.assertEqual(fw.describe("fw_mem_max_rate", 2933), "2933 MT/s")
        self.assertEqual(fw.describe("fw_mem_nmode", 2), "2N")
        self.assertEqual(fw.describe("fw_mem_tcwl", 16), "16 周期")
        self.assertEqual(fw.describe("fw_mem_profile", 0), "默认")
        self.assertEqual(fw.describe("fw_mem_profile", "Custom Profile"), "自定义")
        for value in ("0", "Auto", 0):
            self.assertEqual(fw.describe("fw_mem_trcd_rp", value), "自动")

    def test_matched_bios_and_wmi_obey_same_controls(self):
        self.install("MaxMemFreq", "Maximum Memory Frequency", 0, (0, 3200, 1))
        self.install("MemoryGear", "Memory Gear", "Gear 1", "Auto;Gear 1;Gear 2;")
        self.install("tCL", "tCL", 0, (0, 40, 1))
        self.install("tRCD", "tRCD", 18, (10, 24, 1))
        self.install("tRP", "tRP", 18, (10, 24, 1))
        data = bytearray(0x44C)
        data[0x13B] = 1
        data[0x18A] = 1
        snapshot = dict(status="matched", protected=True, **fw.memory_ifr.decode(data))
        with patch.object(fw, "_memory_snapshot", return_value=snapshot):
            result = fw.read_settings()
            opts = result["fw_options"]
            self.assertEqual(set(opts), {"fw_mem_max_rate", "fw_mem_gear", "fw_mem_tcl"})
            self.assertIn(2933, opts["fw_mem_max_rate"])
            self.assertNotIn(2900, opts["fw_mem_max_rate"])
            self.reject(fw_mem_trcd=22)
            self.reject(fw_mem_trp=22)
            self.reject(fw_mem_tcl=32)
            self.reject(fw_mem_max_rate=2900)
            snapshot["values"].update(profile=0, ref=1, sagv=5)
            snapshot["values"].pop("gear")
            result = fw.read_settings()
            self.assertEqual(set(result["fw_options"]), {"fw_mem_max_rate"})
            self.assertIn(2900, result["fw_options"]["fw_mem_max_rate"])
            self.reject(fw_mem_max_rate=2933)
            self.reject(fw_mem_gear="Gear 2")
            self.reject(fw_mem_tcl=20)
            fw.apply_settings({"fw_mem_max_rate": 2900})
            self.assertEqual(self.writes, [("MaxMemFreq", 2900)])

    def test_verified_129_timings_follow_draft_limits(self):
        self.files(
            fw._DMI,
            bios_version="1.29.0",
            bios_date="04/11/2024",
            product_sku="0A70",
            board_name="0YC2KJ",
        )
        data = bytearray(0x44C)
        data[0x13B] = 1
        self.enterContext(patch.object(fw.memory_ifr, "_tiger_lake", return_value=True))
        self.enterContext(patch.object(fw.memory_ifr, "_variable", return_value=(data, True)))
        cwl = self.install("tCWL", "tCWL", 0, (0, 35, 1))
        wr = self.install("tWR", "tWR", "Auto", "Auto;12;16;24;30;34;40;")
        current, options = self.state()
        self.assertEqual(current, {"fw_mem_tcwl": 0, "fw_mem_twr": "Auto"})
        self.assertEqual(options["fw_mem_tcwl"], [0, *range(9, 21)])
        self.assertEqual(options["fw_mem_twr"], ["Auto", "12", "16", "24"])
        fw.validate({"fw_mem_tcwl": 20, "fw_mem_twr": "24"})
        self.reject(fw_mem_tcwl=21)
        for value in ("30", "34", "40"):
            self.reject(fw_mem_twr=value)

        self.files(cwl, current_value=34)
        self.files(wr, current_value="40")
        current, options = self.state()
        self.assertEqual(current, {"fw_mem_tcwl": 34, "fw_mem_twr": "40"})
        self.assertFalse(options)
        self.reject(fw_mem_tcwl=20)
        self.reject(fw_mem_twr="24")

    def test_validation_reads_current_module_rating(self):
        self.install("MaxMemFreq", "Maximum Memory Frequency", 0, (0, 3200, 1))
        snapshot = dict(status="matched", protected=True, **fw.memory_ifr.decode(bytearray(0x44C)))
        memory = "E:MEMORY_DEVICE_0_SIZE=8589934592\nE:MEMORY_DEVICE_0_SPEED_MTS="
        board_inventory._UDEV.write_text(memory + "3200\n", encoding="ascii")
        with patch.object(fw, "_memory_snapshot", return_value=snapshot):
            with patch.object(fw, "_memory", wraps=fw._memory) as read:
                result = fw.read_settings()
                read.assert_called_once_with()
            self.assertEqual(result["fw_memory"][0]["rated_mt"], 3200)
            self.assertIn(3200, result["fw_options"]["fw_mem_max_rate"])
            board_inventory._UDEV.write_text(memory + "2933\n", encoding="ascii")
            self.reject(fw_mem_max_rate=3200)
            fw.validate({"fw_mem_max_rate": 2933})

    def test_efi_settings_never_accepted_as_wmi_parameters(self):
        self.install("MemoryGear", "Memory Gear", "Gear 1", "Auto;Gear 1;Gear 2;")
        for key in ("fw_ifr", "fw_ifr_gear", "fw_mem_ref", "SaSetup", "fw_mem_voltage"):
            self.reject(**{key: 1})
        self.reject(fw_mem_gear="Gear 2", fw_ifr={"offset": 0x18A})
