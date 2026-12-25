"""Exercise Dell WMI memory controls in a temporary sysfs tree."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import board_inventory
import firmware as fw


class MemoryDetectionTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        for name in ("_DMI", "_ATTR", "_PROFILES", "_BAT"):
            self.enterContext(patch.object(fw, name, root / name))
        for name in ("_ENTRIES", "_UDEV"):
            self.enterContext(patch.object(board_inventory, name, root / name))
        self.files(fw._DMI, sys_vendor="Dell Inc.", product_name="Dell G15 5511", bios_version="1.35.0")
        self.files(fw._ATTR, pending_reboot=0)
        self.enterContext(patch.object(fw, "fcntl"))
        self.writes = []
        self.writer = self.enterContext(patch.object(fw, "_write", side_effect=self.store))

    @staticmethod
    def files(path, **data):
        path.mkdir(parents=True, exist_ok=True)
        for name, value in data.items():
            (path / name).write_text(f"{value}\n", encoding="ascii")
        return path

    def store(self, rule, value):
        path = fw._ATTR / rule.attribute
        self.assertEqual(path.resolve().parent, fw._ATTR.resolve())
        self.assertTrue((path / "current_value").is_file())
        self.writes.append((rule.attribute, value))
        self.files(path, current_value=value)

    def attr(self, name, label, value, limits):
        metadata = dict(display_name=label, current_value=value, dell_modifier="")
        if isinstance(limits, str):
            metadata.update(type="enumeration", possible_values=limits, dell_value_modifier="")
        else:
            lo, hi, step = limits
            metadata.update(type="integer", min_value=lo, max_value=hi, scalar_increment=step)
        return self.files(fw._ATTR / name, **metadata)

    def install(self):
        self.attr("MemoryFrequency", "Memory Frequency (MT/s)", 2933, (2133, 3200, 1))
        self.attr("MemoryGearMode", "Memory Gear Mode", "Auto", "Auto;Gear 1;Gear 2;")
        self.attr("MemoryTcl", "CAS Latency (tCL)", 20, (14, 26, 2))
        self.attr("tRCD", "RAS to CAS Delay (tRCD)", "20", "Auto;18;20;22")
        self.attr("DramTrp", "Row Precharge Time (tRP)", 20, (16, 24, 1))
        self.attr("MemTras", "tRAS", 44, (32, 56, 4))

    def rejected(self, patch_data):
        for func in (fw.validate, fw.apply_settings):
            with self.assertRaises(ValueError):
                func(patch_data)
        self.writer.assert_not_called()

    def test_six_fields_and_restore(self):
        self.install()
        data = fw.read_settings()
        self.assertEqual(data, json.loads(json.dumps(data)))
        fields = {f"fw_mem_{name}" for name in ("rate", "gear", "tcl", "trcd", "trp", "tras")}
        self.assertEqual(set(data["fw_options"]), fields)
        self.assertEqual({data["fw_memory_status"][k] for k in fields}, {"可设置"})
        self.assertEqual(data["fw_options"]["fw_mem_tcl"], [14, 16, 18, 20, 22, 24, 26])
        self.assertEqual(data["fw_options"]["fw_mem_rate"], [2133, 2400, 2666, 2667, 2933, 3200])
        before = {key: data[key] for key in fields}
        desired = dict(
            fw_mem_rate=3200,
            fw_mem_gear="Gear 2",
            fw_mem_tcl=22,
            fw_mem_trcd="22",
            fw_mem_trp=22,
            fw_mem_tras=48,
        )
        fw.validate(desired)
        self.writer.assert_not_called()
        fw.apply_settings(desired)
        self.assertEqual(len(self.writes), 6)
        after = fw.read_settings()
        self.assertEqual({k: after[k] for k in desired}, desired)
        fw.apply_settings(desired)
        self.assertEqual(len(self.writes), 6)
        fw.validate(before)
        fw.apply_settings(before)
        self.assertEqual(fw.read_settings(), data)

    def test_enum_rate_and_integer_gear(self):
        self.attr("MemoryDataRate", "Memory Data Rate", "Auto", "Auto;2933 MT/s;3200 MT/s;")
        self.attr("MemoryControllerGear", "Memory Controller Gear", 1, (1, 2, 1))
        self.rejected({"fw_mem_rate": 3200})
        self.rejected({"fw_mem_gear": "2"})
        self.rejected({"fw_mem_gear": True})
        fw.apply_settings(dict(fw_mem_rate="3200 MT/s", fw_mem_gear=2))
        self.assertEqual(self.writes, [("MemoryDataRate", "3200 MT/s"), ("MemoryControllerGear", 2)])
        self.assertEqual(fw.describe("fw_mem_rate", "Auto"), "自动")

    def test_missing_or_unrelated_attributes(self):
        self.files(fw._DMI, bios_version="1.29.0")
        self.attr("MemorySpeed", "Memory Frequency", 2933, (2133, 3200, 1))
        self.attr("MemoryFrequency", "Memory Voltage", 2933, (2133, 3200, 1))
        self.attr("MemoryGearMode", "PCIe Gear Mode", 1, (1, 2, 1))
        self.attr("tCL", "tRCD", 18, (16, 24, 1))
        self.attr("tRPOverride", "tRP", 18, (16, 24, 1))
        self.attr("MemoryTras", "tRAS (ns)", 44, (32, 56, 1))
        self.assertFalse(fw.read_settings()["fw_options"])
        for key in (
            "fw_mem_rate",
            "fw_mem_trcd",
            "MemoryFrequency",
            "../MemoryFrequency",
            "fw_mem_path",
        ):
            self.rejected({key: 3200})

    def test_ambiguous_alias_and_symlinks(self):
        path = self.attr("MemoryGear", "Memory Gear", 1, (1, 2, 1))
        other = self.attr("MemGear", "Memory Gear", 1, (1, 2, 1))
        self.rejected({"fw_mem_gear": 2})
        other.rename(fw._ATTR / "Other")
        current = path / "current_value"
        current.unlink()
        current.symlink_to(fw._ATTR / "Other/current_value")
        self.rejected({"fw_mem_gear": 2})
        path.rename(fw._ATTR / "Backup")
        path.symlink_to(fw._ATTR / "Other", target_is_directory=True)
        self.rejected({"fw_mem_gear": 2})

    def test_restricted_values_and_device(self):
        self.install()
        for bad in (
            {"fw_mem_tcl": 21},
            {"fw_mem_tras": 58},
            {"fw_mem_trcd": 22},
            {"fw_mem_rate": 2800},
            {"fw_mem_gear": "Gear 2\n"},
            {"fw_mem_rate": "../3200"},
            {"fw_mem_tcl": 22, "fw_keyboard": "Bright"},
        ):
            self.rejected(bad)
        for field in ("sys_vendor", "product_name", "bios_version"):
            path = fw._DMI / field
            old = path.read_text()
            path.write_text("")
            self.rejected({"fw_mem_tcl": 22})
            path.write_text(old)

    def test_read_only_and_dependency_conditions(self):
        path = self.attr("MemoryGear", "Memory Gear", "1", "1;2;")
        for name in ("dell_modifier", "dell_value_modifier"):
            self.files(path, **{name: "[ReadOnlyIf:Other=Enabled]"})
            data = fw.read_settings()
            self.assertEqual(data["fw_mem_gear"], "1")
            self.assertEqual(data["fw_memory_status"]["fw_mem_gear"], "只读")
            self.rejected({"fw_mem_gear": "2"})
            (path / name).unlink()
            self.rejected({"fw_mem_gear": "2"})
            self.files(path, **{name: ""})
        (path / "current_value").chmod(0o400)
        self.rejected({"fw_mem_gear": "2"})

    def test_malformed_domain_or_unrecoverable_original(self):
        for name, value in (
            ("type", "string"),
            ("min_value", "0"),
            ("min_value", "25"),
            ("max_value", "65535"),
            ("scalar_increment", "0"),
            ("scalar_increment", "3"),
            ("current_value", "021"),
            ("current_value", "40"),
            ("display_name_language_code", "de"),
        ):
            path = self.attr("tCL", "tCL", 20, (16, 24, 1))
            self.files(path, **{name: value})
            self.rejected({"fw_mem_tcl": 22})
        for choices in ("1;1;2;", "1;2;3;", "1;;2;", "1;Gear 2;", "1;2;../x;", "2;", "1;"):
            self.attr("MemoryGear", "Memory Gear", "1", choices)
            self.rejected({"fw_mem_gear": "2"})
            self.assertNotIn("fw_mem_gear", fw.read_settings()["fw_options"])

    def test_failed_readback_reverts_in_reverse_order(self):
        self.install()
        before = fw.read_settings()

        def mismatch(rule, value):
            self.store(rule, "Gear 1" if value == "Gear 2" else value)

        self.writer.side_effect = mismatch
        with self.assertRaisesRegex(RuntimeError, "回读"):
            fw.apply_settings(dict(fw_mem_rate=3200, fw_mem_gear="Gear 2"))
        self.assertEqual(self.writes[-2:], [("MemoryGearMode", "Auto"), ("MemoryFrequency", 2933)])
        self.assertEqual(fw.read_settings(), before)

    def test_metadata_changed_before_next_write(self):
        self.install()

        def change(rule, value):
            self.store(rule, value)
            self.files(fw._ATTR / "MemoryGearMode", display_name="PCIe Gear")

        self.writer.side_effect = change
        with self.assertRaisesRegex(RuntimeError, "未能确认恢复.*Gear") as result:
            fw.apply_settings(dict(fw_mem_rate=3200, fw_mem_gear="Gear 2"))
        self.assertIn("固件属性", str(result.exception.__cause__))
        self.assertEqual(self.writes, [("MemoryFrequency", 3200), ("MemoryFrequency", 2933)])

    def test_do_not_restore_through_replaced_attribute(self):
        self.install()

        def change(rule, value):
            self.store(rule, value)
            self.files(fw._ATTR / rule.attribute, display_name="Voltage")

        self.writer.side_effect = change
        with self.assertRaisesRegex(RuntimeError, "未能确认恢复"):
            fw.apply_settings({"fw_mem_rate": 3200})
        self.assertEqual(self.writes, [("MemoryFrequency", 3200)])

    def test_firmware_changes_an_unrequested_timing(self):
        self.install()
        before = fw.read_settings()

        def coupled(rule, value):
            self.store(rule, value)
            self.files(fw._ATTR / "MemoryTcl", current_value=22 if value == 3200 else 20)

        self.writer.side_effect = coupled
        with self.assertRaisesRegex(RuntimeError, "其他内存参数"):
            fw.apply_settings({"fw_mem_rate": 3200})
        self.assertEqual(self.writes, [("MemoryFrequency", 3200), ("MemoryFrequency", 2933)])
        self.assertEqual(fw.read_settings(), before)

    def test_unrestored_timing_is_reported(self):
        self.install()

        def coupled(rule, value):
            self.store(rule, value)
            self.files(fw._ATTR / "MemoryTcl", current_value=22)

        self.writer.side_effect = coupled
        with self.assertRaisesRegex(RuntimeError, "未能确认恢复.*tCL"):
            fw.apply_settings({"fw_mem_rate": 3200})
        self.assertEqual(self.writes, [("MemoryFrequency", 3200), ("MemoryFrequency", 2933)])
