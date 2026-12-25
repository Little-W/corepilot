"""使用内存中的 Dell 属性验证固件读取、写入顺序和恢复。"""

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import board_inventory
import firmware as fw


class MemoryTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(board_inventory, "_ENTRIES", root / "entries"))
        self.enterContext(patch.object(board_inventory, "_UDEV", root / "udev"))
        self.raw = board_inventory._ENTRIES / "17-0" / "raw"
        self.raw.parent.mkdir(parents=True)

    def module(self, data):
        self.raw.write_bytes(data)
        return next(iter(fw._memory()), None)

    def record(self):
        data = bytearray(92)
        data[0:2] = bytes([17, 92])
        data[10:14] = bytes([64, 0, 0, 32])
        data[14], data[16], data[18], data[27] = 13, 1, 26, 1
        data[21:23] = (3200).to_bytes(2, "little")
        data[32:34] = (2933).to_bytes(2, "little")
        data[38:40] = (1200).to_bytes(2, "little")
        return data + b"DIMM A\0BANK 0\0\0"

    def test_type17(self):
        self.assertEqual(
            self.module(self.record()),
            dict(
                slot="DIMM A",
                mib=8192,
                form="SODIMM",
                type="DDR4",
                rank=1,
                width=64,
                rated_mt=3200,
                mt=2933,
                mv=1200,
            ),
        )

    def test_extended_size_and_speed(self):
        data = self.record()
        data[12:14] = b"\xff\x7f"
        data[28:32] = (65536).to_bytes(4, "little")
        data[21:23] = data[32:34] = b"\xff\xff"
        data[84:88] = (6400).to_bytes(4, "little")
        data[88:92] = (5600).to_bytes(4, "little")
        result = self.module(data)
        self.assertEqual((result["mib"], result["rated_mt"], result["mt"]), (65536, 6400, 5600))

    def test_short_records_empty_slots_and_unknowns(self):
        data = self.record()
        for bad in (b"", data[:38], bytes(92), b"\x10" + data[1:]):
            self.assertIsNone(self.module(bad))
        for size in (0, 65535):
            data[12:14] = size.to_bytes(2, "little")
            self.assertIsNone(self.module(data))
        data = self.record()
        data[1] = 23
        self.assertIsNone(self.module(data)["mt"])

    def test_udev_fallback_omits_identifiers(self):
        lines = (
            "SIZE=8589934592",
            "TYPE=DDR4",
            "LOCATOR=DIMM B",
            "SPEED_MTS=3200",
            "CONFIGURED_SPEED_MTS=2933",
            "SERIAL_NUMBER=private",
        )
        text = "\n".join("E:MEMORY_DEVICE_1_" + item for item in lines)
        board_inventory._UDEV.write_text(text, encoding="ascii")
        with patch.object(board_inventory.os, "scandir", side_effect=PermissionError):
            modules = fw._memory()
        self.assertEqual(len(modules), 1)
        self.assertEqual(modules[0]["mt"], 2933)
        self.assertEqual(modules[0]["mib"], 8192)
        self.assertNotIn("private", json.dumps(modules))


class AttributeTests(unittest.TestCase):
    def test_readonly_or_symlink_cannot_be_written(self):
        path = Mock()
        with patch.object(fw.os, "access", return_value=True):
            for mode in (0o100400, 0o120777, 0o40600):
                path.lstat.return_value.st_mode = mode
                self.assertFalse(fw._writable(path))
            path.lstat.return_value.st_mode = 0o100600
            self.assertTrue(fw._writable(path))

    def test_short_write_closes_descriptor(self):
        with (
            patch.object(fw.os, "open", return_value=123) as opened,
            patch.object(fw.os, "write", return_value=1) as write,
            patch.object(fw.os, "close") as close,
        ):
            with self.assertRaises(OSError):
                fw._write(fw._BASE["fw_thermal"], "Quiet")
            opened.assert_called_once_with(
                fw._ATTR / "ThermalManagement/current_value", os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC
            )
            write.assert_called_once_with(123, b"Quiet\n")
            close.assert_called_once_with(123)


class FirmwareTests(unittest.TestCase):
    def setUp(self):
        self.files = {
            fw._DMI / "sys_vendor": "Dell Inc.",
            fw._DMI / "product_name": "Dell G15 5511",
            fw._DMI / "bios_version": "1.29.0",
            fw._ATTR / "pending_reboot": "0",
            fw._BAT / "charge_types": "Trickle Fast Standard [Adaptive] Custom",
            fw._BAT / "charge_control_start_threshold": "50",
            fw._BAT / "charge_control_end_threshold": "90",
        }
        self.enterContext(patch.object(fw, "_text", side_effect=self.files.get))
        self.enterContext(patch.object(fw, "_memory", return_value=[]))
        self.enterContext(patch.object(fw, "_PROFILES")).glob.return_value = []
        self.enterContext(patch.object(fw, "fcntl"))
        self.system = self.enterContext(patch.object(fw, "os", wraps=os))
        self.system.open.side_effect = AssertionError("未模拟的文件访问")
        self.writable = self.enterContext(patch.object(fw, "_writable", return_value=True))
        self.writes = []
        self.write = self.enterContext(patch.object(fw, "_write", side_effect=self.store))
        for key, value in dict(
            fw_charge_mode="Adaptive",
            fw_charge_start=50,
            fw_charge_stop=90,
            fw_thermal="Optimized",
            fw_keyboard="Bright",
            fw_timeout_ac="1m",
            fw_timeout_battery="1m",
        ).items():
            self.install(fw._BASE[key], value)

    def install(self, rule, value):
        root = fw._ATTR / rule.attribute
        attrs = dict(display_name=rule.label, current_value=str(value), dell_modifier="")
        if isinstance(value, int):
            attrs.update(
                type="integer",
                min_value=str(min(rule.values)),
                max_value=str(max(rule.values)),
                scalar_increment="1",
            )
        else:
            attrs.update(
                type="enumeration", possible_values=";".join(rule.values) + ";", dell_value_modifier=""
            )
        self.files.update({root / k: v for k, v in attrs.items()})
        return root

    def store(self, rule, value):
        self.writes.append((rule.attribute, value))
        self.files[fw._ATTR / rule.attribute / "current_value"] = str(value)

    def memory_model(self):
        # 仅在内存中模拟一个有明确属性定义的测试机型。
        self.files[fw._DMI / "product_name"] = "Test system"
        rules = {
            "fw_mem_rate": fw._Rule("TestRate", (2666, 2933, 3200), "Test transfer rate"),
            "fw_mem_gear": fw._Rule("TestRatio", ("1", "2"), "Test ratio"),
        }
        for key in ("fw_mem_tcl", "fw_mem_trcd", "fw_mem_trp", "fw_mem_tras"):
            rules[key] = fw._Rule("Test" + key[-3:].upper(), (16, 18, 20), key)
        for rule in rules.values():
            self.install(rule, rule.values[0])
        self.enterContext(
            patch.object(fw, "_MEMORY_RULES", {("Dell Inc.", "Test system", "1.29.0"): rules})
        )
        return rules

    def test_backlight_timeout_labels(self):
        for lang, minute, minutes, seconds in (
            ("en", "1 minute", "5 minutes", "30 seconds"),
            ("zh", "1 分钟", "5 分钟", "30 秒"),
        ):
            with self.subTest(lang=lang), patch("i18n._language", lang):
                self.assertEqual(fw.describe("fw_timeout_ac", "1m"), minute)
                self.assertEqual(fw.describe("fw_timeout_ac", "5m"), minutes)
                self.assertEqual(fw.describe("fw_timeout_battery", "30s"), seconds)

    def test_read_and_serialize(self):
        data = fw.read_settings()
        self.assertEqual(set(data["fw_options"]), fw.FIELDS)
        self.assertEqual(data["fw_charge_mode"], "Adaptive")
        self.assertEqual(data["fw_info"]["battery_start"], 50)
        self.assertEqual(set(data["fw_memory_status"]), set(fw.MEMORY_NAMES))
        self.assertEqual(set(data["fw_memory_status"].values()), {"固件未公开"})
        self.assertFalse(data["fw_pending_reboot"])
        self.assertTrue(all(k.startswith("fw_") for k in data))
        self.assertEqual(json.loads(json.dumps(data)), data)
        self.write.assert_not_called()

    def test_protected_unknown_and_invalid_inputs(self):
        for bad in (
            None,
            {},
            [],
            {"fw_charge_start": True},
            {"fw_charge_stop": 101},
            {"fw_charge_start": 49},
            {"fw_charge_mode": "Custom\n"},
            {"fw_thermal": "../../current_value"},
            {"fw_keyboard": 1},
            {"fw_timeout_ac": "2m"},
            {"fw_memory": {}},
            {"fw_mem_gear": "1"},
            {"SecureBoot": "Disabled"},
            {"reset_bios": 1},
            {"fw_mem_rate": 2933},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                fw.apply_settings(bad)
        self.write.assert_not_called()

    def test_readonly_missing_and_conditional_options(self):
        root = fw._ATTR / "ThermalManagement"
        for attr, value in (
            ("type", "integer"),
            ("dell_modifier", "conditional"),
            ("dell_value_modifier", "conditional"),
            ("current_value", None),
            ("current_value", "Unknown"),
            ("possible_values", "Quiet;Cool;"),
        ):
            with self.subTest(attr=attr), patch.dict(self.files, {root / attr: value}):
                self.assertNotIn("fw_thermal", fw.read_settings()["fw_options"])
                with self.assertRaises(ValueError):
                    fw.apply_settings({"fw_thermal": "Quiet"})
        self.writable.return_value = False
        self.assertEqual(fw.read_settings()["fw_options"], {})
        self.write.assert_not_called()

    def test_wrong_model(self):
        self.files[fw._DMI / "product_name"] = "Other"
        self.assertEqual(fw.read_settings()["fw_options"], {})
        with self.assertRaises(ValueError):
            fw.apply_settings({"fw_keyboard": "Disabled"})
        self.write.assert_not_called()

    def test_mode_and_safe_threshold_order(self):
        fw.apply_settings({"fw_charge_mode": "Custom", "fw_charge_start": 95, "fw_charge_stop": 100})
        self.assertEqual(
            self.writes,
            [("PrimaryBattChargeCfg", "Custom"), ("CustomChargeStop", 100), ("CustomChargeStart", 95)],
        )
        fw.apply_settings({"fw_charge_start": 50, "fw_charge_stop": 55})
        self.assertEqual(self.writes[-2:], [("CustomChargeStart", 50), ("CustomChargeStop", 55)])
        fw.apply_settings({"fw_charge_mode": "Standard"})
        self.assertEqual(self.writes[-1], ("PrimaryBattChargeCfg", "Standard"))

    def test_thresholds_require_custom_mode_and_safe_interval(self):
        for bad in (
            {"fw_charge_start": 55},
            {"fw_charge_mode": "Custom", "fw_charge_start": 86},
            {"fw_charge_mode": "Custom", "fw_charge_start": 80, "fw_charge_stop": 81},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                fw.apply_settings(bad)
        self.write.assert_not_called()

    def test_unchanged_value(self):
        fw.apply_settings({"fw_keyboard": "Bright"})
        self.write.assert_not_called()

    def test_restore_after_partial_write(self):
        def fail(rule, value):
            self.store(rule, value)
            if value == "Disabled":
                raise OSError("写入失败")

        self.write.side_effect = fail
        with self.assertRaises(OSError):
            fw.apply_settings({"fw_thermal": "Quiet", "fw_keyboard": "Disabled"})
        self.assertEqual(
            self.writes[-2:], [("KeyboardIllumination", "Bright"), ("ThermalManagement", "Optimized")]
        )

    def test_restore_failure_reported(self):
        def fail(rule, value):
            if value == "Quiet":
                self.store(rule, value)
            raise OSError("写入失败")

        self.write.side_effect = fail
        with self.assertRaisesRegex(RuntimeError, "散热策略"):
            fw.apply_settings({"fw_thermal": "Quiet"})

    def test_verified_model_memory_fields(self):
        rules = self.memory_model()
        self.assertEqual(set(fw.read_settings()["fw_options"]), set(rules))
        updates = {key: rule.values[1] for key, rule in rules.items()}
        fw.apply_settings(updates)
        result = fw.read_settings()
        self.assertEqual({k: result[k] for k in updates}, updates)
        self.assertEqual(len(self.writes), 6)

    def test_memory_model_requires_exact_bios_and_name(self):
        self.memory_model()
        for field, value in (
            ("bios_version", "1.29.1"),
            ("product_name", "Other"),
            ("sys_vendor", "Other"),
        ):
            with patch.dict(self.files, {fw._DMI / field: value}), self.assertRaises(ValueError):
                fw.apply_settings({"fw_mem_rate": 2933})
        root = fw._ATTR / "TestRate"
        for field, value in (
            ("display_name", "Other"),
            ("type", "enumeration"),
            ("max_value", "2700"),
            ("scalar_increment", "20"),
            ("current_value", "2999"),
        ):
            with (
                self.subTest(field=field),
                patch.dict(self.files, {root / field: value}),
                self.assertRaises(ValueError),
            ):
                fw.apply_settings({"fw_mem_rate": 2933})
        self.write.assert_not_called()

    def test_memory_values_must_be_approved_and_advertised(self):
        self.memory_model()
        self.files[fw._ATTR / "TestRatio" / "possible_values"] = "1;3;"
        for bad in (
            {"fw_mem_gear": "2"},
            {"fw_mem_gear": "3"},
            {"fw_mem_rate": 3000},
            {"fw_mem_tcl": True},
            {"fw_mem_rate": 2933, "fw_keyboard": "Bright"},
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                fw.apply_settings(bad)
        self.write.assert_not_called()

    def test_memory_readback_failure_restores_all_attempted_fields(self):
        self.memory_model()

        def mismatch(rule, value):
            self.store(rule, "3" if value == "2" else value)

        self.write.side_effect = mismatch
        with self.assertRaisesRegex(RuntimeError, "回读"):
            fw.apply_settings({"fw_mem_rate": 2933, "fw_mem_gear": "2"})
        self.assertEqual(self.writes[-2:], [("TestRatio", "1"), ("TestRate", 2666)])
