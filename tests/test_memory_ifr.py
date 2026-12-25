"""用合成的处理器信息、EFI 文件及文件属性测试内存读取与草稿。"""

import io
import os
import stat
import struct
import unittest
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import memory_ifr as mem
from i18n import is_english, tr

_INFO = dict(vendor="Dell Inc.", product="Dell G15 5511", bios="1.29.0", date="04/11/2024")
_CPU = "processor : 0\nvendor_id\t: GenuineIntel\ncpu family : 6\nmodel : 141\nmodel name : CPU\n"
_HEADER = b"\x07\x00\x00\x00"
_SIZES = {
    "Setup": 0xAEC,
    "SaSetup": 0x44C,
    "CpuSetup": 0x28E,
    "PchSetup": 0x7EC,
    "MeSetup": 0x8F,
    "SiSetup": 7,
}


def payload(*, profile=1, xmp=1, ref=0, rate=2933, sagv=0):
    """独立于 FIELDS 构造小端序的 SaSetup 数据，不含属性头。"""
    raw = bytearray(0x44C)
    raw[2] = xmp
    struct.pack_into("<H", raw, 3, 1200)
    raw[0xC], raw[0xE] = ref, 11
    struct.pack_into("<BBHHBHH5B", raw, 0x10, 21, 17, 26, 46, 22, 0x3456, 512, 7, 8, 16, 9, 2)
    struct.pack_into("<HB", raw, 0x139, rate, profile)
    raw[0x13D], raw[0x14B], raw[0x14E] = 1, 0, 1
    struct.pack_into("<B4H5B", raw, 0x17D, sagv, 1067, 1600, 2400, 3200, 0, 1, 2, 1, 2)
    raw[0x427], raw[0x430] = 1, 1
    return raw


class ReadTests(unittest.TestCase):
    def setUp(self):
        self.cpu = self.enterContext(patch.object(mem, "_CPU"))
        self.cpu.open.side_effect = lambda **kw: io.StringIO(_CPU)
        self.ioctl = self.enterContext(patch.object(mem, "fcntl")).ioctl
        self.ioctl.return_value = struct.pack("<Q", 0x30)
        self.files = {k: _HEADER + bytes(n) for k, n in _SIZES.items()}
        self.files["SaSetup"] = _HEADER + payload()
        self.handles = {}
        self.reads = []
        self.system = self.enterContext(patch.object(mem, "os", spec_set=os))
        for attr in ("O_RDONLY", "O_NOFOLLOW", "O_CLOEXEC", "O_NONBLOCK"):
            setattr(self.system, attr, getattr(os, attr))
        self.system.open.side_effect = self.open_file
        self.system.close.side_effect = self.handles.pop
        self.system.read.side_effect = self.read_file
        self.system.fstat.side_effect = lambda fd: SimpleNamespace(
            st_mode=stat.S_IFREG | 0o444, st_size=len(self.files[self.handles[fd]])
        )
        self.addCleanup(self.assertEqual, self.handles, {})

    def open_file(self, path, flags):
        self.assertEqual(flags, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
        name = path.name.split("-", 1)[0]
        self.assertIn(name, _SIZES)
        self.assertEqual(path, Path("/sys/firmware/efi/efivars") / f"{name}-{mem.STORES[name][0]}")
        if name not in self.files:
            raise FileNotFoundError
        fd = 100 + self.system.open.call_count
        self.handles[fd] = name
        return fd

    def read_file(self, fd, count):
        name = self.handles[fd]
        self.reads.append((name, count))
        return self.files[name][:count]

    def read(self, sku="0A70", board="0YC2KJ", **info):
        return mem.read(_INFO | info, sku, board)

    def assert_rejected(self, status, **changes):
        result = self.read(**changes)
        self.assertEqual(result["status"], status)
        self.assertTrue(result["message"])
        self.assertNotIn("values", result)
        self.assertFalse(self.handles)

    def test_read_only_and_current_values(self):
        result = self.read()
        self.assertEqual(result["status"], "matched")
        self.assertIs(result["protected"], True)
        self.assertIs(result["xmp"], True)
        self.assertEqual(result["points"], [])
        self.assertEqual(
            result["values"],
            dict(
                profile=1,
                ref=0,
                rate=2933,
                ratio=11,
                sagv=0,
                gear=2,
                voltage=1200,
                tcl=21,
                tcwl=17,
                tfaw=26,
                tras=46,
                trcd_rp=22,
                trefi=0x3456,
                trfc=512,
                trrd=7,
                trtp=8,
                twr=16,
                twtr=9,
                nmode=2,
                dynamic=1,
                fast_boot=1,
                safe_mode=0,
                warm_test=1,
            ),
        )
        self.assertCountEqual(self.reads, [(name, 1104 if name == "SaSetup" else 4) for name in _SIZES])
        self.ioctl.assert_called_once_with(106, 0x80086601, bytes(8))
        self.system.write.assert_not_called()

    def test_protected_snapshot_allows_local_draft_without_device_access(self):
        snapshot = self.read()
        operations = self.system.mock_calls.copy()
        self.assertEqual(mem.validate_draft(snapshot, [], {"trcd_rp": 19}), {"trcd_rp": 19})
        self.assertEqual(snapshot["values"]["trcd_rp"], 22)
        self.assertEqual(self.system.mock_calls, operations)
        self.ioctl.assert_called_once()

    def test_unprotected_and_unknown_flags(self):
        self.ioctl.return_value = struct.pack("<Q", 0x20)
        self.assertIs(self.read()["protected"], False)
        self.ioctl.side_effect = OSError("不支持")
        result = self.read()
        self.assertEqual(result["status"], "matched")
        self.assertIsNone(result["protected"])
        self.assertEqual(result["values"]["rate"], 2933)

    def test_machine_and_bios_checked_before_cpu_or_efi(self):
        for status, changes in (
            ("unsupported", dict(vendor="Other")),
            ("unsupported", dict(product="Dell G15 5510")),
            ("unavailable", dict(product="")),
            ("unavailable", dict(sku=None)),
            ("unavailable", dict(board="")),
            ("unavailable", dict(date=None)),
            ("unavailable", dict(bios="")),
            ("unverified", dict(sku="0ABC")),
            ("unverified", dict(board="Other")),
            ("unverified", dict(date="04/12/2024")),
            ("unverified", dict(bios="1.30.0")),
        ):
            with self.subTest(changes=changes):
                self.assert_rejected(status, **changes)
        self.cpu.open.assert_not_called()
        self.system.open.assert_not_called()

    def test_cpu_vendor_family_model_and_first_record(self):
        for text in (
            "",
            _CPU.replace("GenuineIntel", "Other"),
            _CPU.replace("6", "7"),
            _CPU.replace("141", "142") + "\n" + _CPU,
            _CPU.replace("model :", "model name :"),
        ):
            with self.subTest(text=text):
                self.cpu.open.side_effect = [io.StringIO(text)]
                self.assert_rejected("unverified")
        self.cpu.open.side_effect = PermissionError()
        self.assert_rejected("unavailable")
        self.system.open.assert_not_called()

    def test_each_variable_is_required_with_correct_length_and_attributes(self):
        for name, original in self.files.copy().items():
            with self.subTest(missing=name), patch.dict(self.files):
                del self.files[name]
                self.assert_rejected("unavailable")
            for invalid in (original[:-1], original + b"\0", b"\x00\x00\x00\x07" + original[4:]):
                with (
                    self.subTest(name=name, length=len(invalid)),
                    patch.dict(self.files, {name: invalid}),
                ):
                    self.assert_rejected("unverified")
        self.ioctl.assert_not_called()

    def test_nonregular_file_is_rejected_before_read(self):
        self.system.fstat.side_effect = lambda fd: SimpleNamespace(
            st_mode=stat.S_IFLNK, st_size=len(self.files[self.handles[fd]])
        )
        self.assert_rejected("unverified")
        self.system.read.assert_not_called()

    def test_short_header_or_short_sa_setup(self):
        for name, status in (("Setup", "unverified"), ("SaSetup", "unavailable")):
            with self.subTest(name=name):

                def partial(fd, count, target=name):
                    data = self.read_file(fd, count)
                    return data[:-1] if self.handles[fd] == target else data

                self.system.read.side_effect = partial
                self.assert_rejected(status)
        self.ioctl.assert_not_called()

    def test_errors_close_open_descriptors(self):
        for operation, exc in (("open", PermissionError()), ("read", OSError()), ("fstat", OSError())):
            with (
                self.subTest(operation=operation),
                patch.object(getattr(self.system, operation), "side_effect", exc),
            ):
                self.assert_rejected("unavailable")

    def test_invalid_active_field_marks_layout_unverified(self):
        self.files["SaSetup"] = _HEADER + payload(ref=1, rate=2933)
        self.assert_rejected("unverified")


class DecodeTests(unittest.TestCase):
    def test_bounds_and_discrete_values(self):
        for invalid in (
            payload()[:-1],
            payload() + b"\0",
            payload(profile=4),
            payload(ref=2),
            payload(sagv=6),
        ):
            with self.assertRaises(ValueError):
                mem.decode(invalid)
        for offset, value in ((0x10, 41), (0x16, 64), (0x1D, 4), (0x18A, 3), (0x430, 2), (0x427, 2)):
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                raw = payload(profile=2)
                raw[offset] = value
                mem.decode(raw)
        raw = payload()
        struct.pack_into("<HH", raw, 0x17, 65535, 1023)
        self.assertEqual(mem.decode(raw)["values"]["trefi"], 65535)
        struct.pack_into("<H", raw, 0x19, 1024)
        with self.assertRaises(ValueError):
            mem.decode(raw)

    def test_sagv_hides_manual_gear_and_exposes_four_points(self):
        for sagv in range(1, 6):
            with self.subTest(sagv=sagv):
                raw = payload(sagv=sagv)
                raw[0x18A] = 255
                state = mem.decode(raw)
                self.assertNotIn("gear", state["values"])
                self.assertEqual(
                    state["points"],
                    [dict(rate=r, gear=g) for r, g in ((1067, 0), (1600, 1), (2400, 2), (3200, 1))],
                )
                self.assertNotIn("gear", mem.choices(state, [], state["values"]))
                with self.assertRaises(ValueError):
                    mem.validate_draft(state, [], {"gear": 1})
        for offset in range(0x186, 0x18A):
            raw = payload(sagv=5)
            raw[offset] = 3
            with self.assertRaises(ValueError):
                mem.decode(raw)
            raw[0x17D] = 0
            self.assertEqual(mem.decode(raw)["points"], [])

    def test_xmp_and_realtime_visibility(self):
        for profile in range(4):
            with self.subTest(profile=profile):
                values = mem.decode(payload(profile=profile))["values"]
                self.assertEqual("realtime" in values, profile == 2)
        self.assertFalse(mem.decode(payload(xmp=0))["xmp"])
        self.assertEqual(mem.describe("profile", 2), "XMP 1")
        self.assertEqual(mem.describe("profile", 3), "XMP 2")

    def test_display_language_and_units(self):
        self.assertEqual(mem.describe("ref", 1), "100 MHz")
        self.assertEqual(mem.describe("rate", 2933), "2933 MT/s")
        self.assertEqual(mem.describe("voltage", 1200), "1.2 V")
        self.assertEqual(mem.describe("gear", 1), "Gear 1")
        self.assertEqual(mem.describe("nmode", 2), "2N")
        self.assertEqual(mem.describe("tcl", 1), tr("1 周期", "1 cycle"))
        self.assertEqual(mem.describe("tcl", 20), tr("20 周期", "20 cycles"))
        self.assertEqual(mem.describe("profile", 1), tr("自定义", "Custom"))
        self.assertEqual(mem.describe("rate", 0), tr("自动", "Auto"))
        self.assertIn("tRCD/tRP", mem.FIELDS["trcd_rp"].title)
        if is_english():
            for field in mem.FIELDS.values():
                self.assertNotRegex(field.title, r"[一-鿿]")
        self.assertEqual(
            mem.read_message("缺少必要的 EFI 变量。"),
            tr("缺少必要的 EFI 变量。", "Required EFI variables are missing."),
        )
        self.assertEqual(mem.read_message("外部消息"), "外部消息")

    def test_rate_branches(self):
        for ref, rate in (
            (0, 0),
            (1, 0),
            (0, 1067),
            (0, 2933),
            (1, 1400),
            (1, 3100),
            (0, 3200),
            (1, 3200),
        ):
            with self.subTest(ref=ref, rate=rate):
                self.assertEqual(mem.decode(payload(ref=ref, rate=rate))["values"]["rate"], rate)
        for ref, rate in ((1, 1067), (1, 2933), (0, 1400), (0, 3100), (1, 3300)):
            with self.subTest(ref=ref, rate=rate), self.assertRaises(ValueError):
                mem.decode(payload(ref=ref, rate=rate))


class RateDifferenceTests(unittest.TestCase):
    def setUp(self):
        self.values = dict(profile=1, ref=0, ratio=24, rate=0, sagv=0, gear=1)
        self.module = dict(type="DDR4", mt=2933, rated_mt=3200)
        self.modules = [self.module.copy(), self.module.copy()]

    def test_saved_multiplier_and_consistent_boot_speed_required(self):
        for changes in (
            dict(profile=0),
            dict(profile=2),
            dict(profile=3),
            dict(ratio=0),
            dict(ratio=22),
        ):
            with self.subTest(changes=changes):
                self.assertEqual(mem.rate_difference(self.values | changes, self.modules), "")
        for speeds in (
            (),
            (2933,),
            (0, 0),
            (None, None),
            (2933, 0),
            (2933, None),
            (2933, 2933.0),
            (2933, 2933, 3200),
            (3200, 3200),
        ):
            with self.subTest(speeds=speeds):
                modules = [dict(mt=speed) if speed is not None else {} for speed in speeds]
                self.assertEqual(mem.rate_difference(self.values, modules), "")

    def test_gear_comparison_for_both_clocks_and_limits(self):
        modules = [*self.modules, self.module | dict(rated_mt=3600)]
        for ref, ratio in ((0, 24), (1, 32)):
            for rate in (0, 3200):
                with self.subTest(ref=ref, rate=rate):
                    values = self.values | dict(ref=ref, ratio=ratio, rate=rate)
                    text = mem.rate_difference(values, modules)
                    self.assertIn(tr("目标速率为 3200 MT/s", "target of 3200 MT/s"), text)
                    self.assertIn(tr("本次启动报告的配置速率为 2933 MT/s", "reported 2933 MT/s"), text)
                    for label in ("Intel", "Gear 1", "Gear 2"):
                        self.assertIn(label, text)
                    if is_english():
                        self.assertNotRegex(text, r"[一-鿿]")

    def test_other_differences_do_not_suggest_gear_changes(self):
        for changes in (dict(gear=0), dict(gear=2), dict(rate=2933), dict(sagv=5), dict(ratio=20)):
            with self.subTest(changes=changes):
                values = self.values | changes
                if values["sagv"]:
                    del values["gear"]
                text = mem.rate_difference(values, self.modules)
                self.assertIn("2933 MT/s", text)
                self.assertNotIn("Gear", text)
                if values["ratio"] == 20:
                    self.assertIn("2667 MT/s", text)
        for change in (
            dict(type="DDR5"),
            dict(rated_mt=2933),
            dict(rated_mt=None),
            dict(rated_mt="3200"),
        ):
            with self.subTest(change=change):
                text = mem.rate_difference(self.values, [self.module, self.module | change])
                self.assertIn("3200 MT/s", text)
                self.assertNotIn("Gear", text)
        text = mem.rate_difference(self.values, [dict(self.module, mt=2667)] * 2)
        self.assertIn("2667 MT/s", text)
        self.assertNotIn("Gear", text)


class DraftTests(unittest.TestCase):
    def setUp(self):
        self.snapshot = mem.decode(payload())
        self.modules = [{"rated_mt": 3200}, {"rated_mt": 2933}]

    def validate(self, **changes):
        return mem.validate_draft(self.snapshot, self.modules, changes)

    def test_only_changed_values_and_shared_trcd_rp(self):
        initial = deepcopy(self.snapshot)
        self.assertEqual(self.validate(), {})
        self.assertEqual(self.validate(trcd_rp=22, tcl=20), {"tcl": 20})
        self.assertEqual(self.validate(trcd_rp=23), {"trcd_rp": 23})
        for key in (
            "trcd",
            "trp",
            "offset",
            "voltage",
            "sagv",
            "warm_test",
            "safe_mode",
            "fast_boot",
            "dynamic",
        ):
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.validate(**{key: 1})
        self.assertEqual(self.snapshot, initial)

    def test_draft_requires_available_form(self):
        for snapshot in (
            None,
            {},
            {"status": "matched"},
            {"status": "unavailable"},
            {"status": "unsupported"},
            {"status": "unverified"},
            self.snapshot | {"status": "unverified"},
        ):
            with self.subTest(snapshot=snapshot), self.assertRaises(ValueError):
                mem.validate_draft(snapshot, self.modules, {"gear": 1})

    def test_draft_types_and_unknown_reference(self):
        for changes in (
            None,
            [],
            {"tcl": False},
            {"tcl": 20.0},
            {"gear": "1"},
            {"ref": -1},
            {"ref": 2},
        ):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                mem.validate_draft(self.snapshot, self.modules, changes)

    def test_profile_change_controls_manual_timings_and_xmp(self):
        self.snapshot = mem.decode(payload(profile=0, xmp=0))
        self.assertEqual(self.validate(profile=1, tcl=20), {"profile": 1, "tcl": 20})
        for changes in (dict(tcl=20), dict(profile=2), dict(profile=3), dict(profile=4)):
            with self.assertRaises(ValueError):
                self.validate(**changes)
        self.snapshot = mem.decode(payload())
        for profile in (2, 3):
            self.assertEqual(self.validate(profile=profile), {"profile": profile})
            with self.assertRaises(ValueError):
                self.validate(profile=profile, ratio=10)

    def test_reference_change_and_slowest_module(self):
        for changes in (dict(ref=1), dict(rate=3067), dict(ref=1, rate=3000), dict(ref=1, rate=2933)):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.validate(**changes)
        self.assertEqual(self.validate(ref=1, rate=2900), {"ref": 1, "rate": 2900})
        self.assertEqual(self.validate(ref=1, rate=0), {"ref": 1, "rate": 0})
        for modules in ([], [{"rated_mt": None}], [{"rated_mt": 3600}]):
            self.modules = modules
            self.assertEqual(self.validate(rate=3200), {"rate": 3200})
            with self.assertRaises(ValueError):
                self.validate(rate=3333)

    def test_timing_readback_keeps_values_outside_draft_choices(self):
        for tcwl, twr in ((21, 30), (30, 34), (34, 40), (35, 44)):
            with self.subTest(tcwl=tcwl, twr=twr):
                raw = payload()
                raw[0x11], raw[0x1D] = tcwl, twr
                self.snapshot = mem.decode(raw)
                values = self.snapshot["values"]
                self.assertEqual((values["tcwl"], values["twr"]), (tcwl, twr))
                self.assertEqual(self.validate(tcl=20), {"tcl": 20})
                for change in ({"tcwl": tcwl}, {"twr": twr}):
                    with self.assertRaises(ValueError):
                        self.validate(**change)
                self.assertEqual(self.validate(tcwl=20, twr=24), {"tcwl": 20, "twr": 24})

    def test_manual_draft_limits(self):
        for key, maximum in dict(
            ratio=22,
            tcl=31,
            trcd_rp=63,
            tras=64,
            tcwl=20,
            tfaw=63,
            trefi=65535,
            trfc=1023,
            trrd=15,
            trtp=12,
            twr=24,
            twtr=28,
            nmode=2,
            gear=2,
        ).items():
            with self.subTest(key=key):
                for value in (0, maximum):
                    change = self.validate(**{key: value})
                    self.assertEqual((self.snapshot["values"] | change)[key], value)
                for value in (-1, maximum + 1):
                    with self.assertRaises(ValueError):
                        self.validate(**{key: value})
        for key, value in (("ratio", 3), ("trtp", 11), ("twr", 13)):
            with self.assertRaises(ValueError):
                self.validate(**{key: value})

    def test_multiplier_and_limit_follow_reference_clock(self):
        self.assertEqual(mem.multiplier_rate(0, 22), 2933)
        self.assertEqual(mem.multiplier_rate(0, 24), 3200)
        self.assertEqual(mem.multiplier_rate(1, 32), 3200)
        self.assertRaises(ValueError, self.validate, ratio=24, rate=0)
        self.modules[1]["rated_mt"] = 3200
        self.assertRaises(ValueError, self.validate, ratio=24)
        self.assertRaises(ValueError, self.validate, ratio=25, rate=0)
        self.assertRaises(ValueError, self.validate, ratio=33, ref=1, rate=0)
        self.assertEqual(self.validate(ratio=24, rate=0), {"ratio": 24, "rate": 0})
        self.assertEqual(
            self.validate(ratio=32, ref=1, rate=3200), {"ref": 1, "ratio": 32, "rate": 3200}
        )
