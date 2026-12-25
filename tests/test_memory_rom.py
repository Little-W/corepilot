"""使用合成的闪存描述符、HII 表单和模拟设备验证 BIOS 内存读取。"""

import hashlib
import json
import lzma
import os
import stat
import struct
import threading
import unittest
import uuid
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, call, patch

import memory_ifr as mem
import memory_rom as rom

_END = b"\x29\x02"
_CLOCK_ID = 0x1234
_INFO = dict(vendor="Dell Inc.", product="Dell G15 5511", bios="1.29.0", date="04/11/2024")


def descriptor(base=0x1000, limit=0x1FFF):
    data = bytearray(4096)
    data[16:20] = b"\x5a\xa5\xf0\x0f"
    data[22] = 4
    struct.pack_into("<HH", data, 0x44, base, limit)
    return bytes(data)


class InputTests(unittest.TestCase):
    def setUp(self):
        self.files = {
            Path("/sys/class/mtd/mtd1/name"): "BIOS\n",
            Path("/sys/class/mtd/mtd1/size"): "33554432\n",
            Path("/sys/class/mtd/mtd1ro/dev"): "90:3\n",
        }
        self.enterContext(
            patch.object(Path, "read_text", autospec=True, side_effect=self.files.__getitem__)
        )
        self.system = self.enterContext(patch.object(rom, "os", spec_set=os))
        for key in ("O_RDONLY", "O_CLOEXEC", "O_NOFOLLOW", "makedev"):
            setattr(self.system, key, getattr(os, key))
        self.system.open.return_value = 123
        self.device = SimpleNamespace(st_mode=stat.S_IFCHR | 0o400, st_rdev=os.makedev(90, 3))
        self.system.fstat.return_value = self.device

    def test_read_only_descriptor_and_section_chunks(self):
        self.system.pread.side_effect = [descriptor(), b"a" * 65536, b"end"]
        with patch.object(rom, "_LENGTH", 65539):
            self.assertEqual(rom._read_section(), b"a" * 65536 + b"end")
        self.system.open.assert_called_once_with(
            "/dev/mtd1ro", os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC
        )
        self.system.fstat.assert_called_once_with(123)
        start = (16 << 20) + 0x1D0090
        self.assertEqual(
            self.system.pread.call_args_list,
            [call(123, 4096, 0), call(123, 65536, start), call(123, 3, start + 65536)],
        )
        self.system.close.assert_called_once_with(123)
        self.system.write.assert_not_called()
        self.system.pwrite.assert_not_called()

    def test_invalid_device_metadata(self):
        for key, value in (("name", "Other"), ("size", "16777216"), ("size", "invalid")):
            with (
                self.subTest(key=key, value=value),
                patch.dict(self.files, {Path("/sys/class/mtd/mtd1") / key: value}),
                self.assertRaises(ValueError),
            ):
                rom._read_section()
        self.system.open.assert_not_called()
        for mode, minor, dev in (
            (stat.S_IFREG, 3, "90:3"),
            (stat.S_IFCHR, 2, "90:3"),
            (stat.S_IFCHR, 3, "90:2"),
        ):
            with self.subTest(mode=mode, minor=minor, dev=dev):
                self.device.st_mode, self.device.st_rdev = mode, os.makedev(90, minor)
                self.files[Path("/sys/class/mtd/mtd1ro/dev")] = dev
                self.system.close.reset_mock()
                with self.assertRaises(ValueError):
                    rom._read_section()
                self.system.close.assert_called_once_with(123)
        self.system.pread.assert_not_called()

    def test_open_failure_prevents_reads(self):
        self.system.open.side_effect = PermissionError()
        with self.assertRaises(PermissionError):
            rom._read_section()
        self.system.pread.assert_not_called()
        self.system.close.assert_not_called()

    def test_short_read_and_io_errors_close_descriptor(self):
        for reads, error in (
            ([bytes(4095)], OSError),
            ([bytes(4096)], ValueError),
            ([descriptor(), b"short"], OSError),
            ([descriptor(), PermissionError()], PermissionError),
        ):
            with self.subTest(error=error):
                self.system.close.reset_mock()
                self.system.pread.side_effect = reads
                with self.assertRaises(error):
                    rom._read_section()
                self.system.close.assert_called_once_with(123)

    def test_descriptor_region_bounds(self):
        self.assertEqual(rom._base(descriptor()), 16 << 20)
        for data in (descriptor()[:-1], bytes(4096), descriptor(0xFFF), descriptor(limit=0x2000)):
            with self.assertRaises(ValueError):
                rom._base(data)

    def test_image_layouts_use_only_descriptor_and_target_section(self):
        for mib in (16, 32):
            with (
                self.subTest(mib=mib),
                patch.object(rom, "verify", return_value={"ok": True}) as verify,
            ):
                image = MagicMock()
                image.__len__.return_value = mib << 20
                start = (16 << 20 if mib == 32 else 0) + 0x1D0090
                reads = [call(slice(start, start + 0xA5AC4))]
                if mib == 32:
                    reads.insert(0, call(slice(None, 4096)))
                image.__getitem__.side_effect = (
                    [descriptor(), b"section"] if mib == 32 else [b"section"]
                )
                self.assertEqual(rom.inspect_image(image), {"ok": True})
                self.assertEqual(image.__getitem__.call_args_list, reads)
                verify.assert_called_once_with(b"section")

    def test_invalid_images_do_not_reach_verifier(self):
        with patch.object(rom, "verify") as verify:
            with self.assertRaises(ValueError):
                rom.inspect_image(b"short")
            image = MagicMock()
            image.__len__.return_value = 32 << 20
            image.__getitem__.return_value = bytes(4096)
            with self.assertRaises(ValueError):
                rom.inspect_image(image)
            verify.assert_not_called()


def op(code, payload=b"", scope=False):
    return bytes([code, len(payload) + 2 | (0x80 if scope else 0)]) + payload


def store(name, ident, *, attributes=7, extra=0):
    guid, size = mem.STORES[name]
    header = struct.pack("<H16sIH", ident, uuid.UUID(guid).bytes_le, attributes, size + extra)
    return op(0x26, header + name.encode("ascii") + b"\0")


def question(key, ident, *, choices=None, step=1):
    field = mem.FIELDS[key]
    width = field.size
    header = struct.pack("<HHHHHBB", 1, 2, ident, 2, field.offset, 0, width - 1)
    if choices is None:
        limits = (min(field.values), max(field.values), step)
        return op(7, header + b"".join(v.to_bytes(width, "little") for v in limits), True) + _END
    options = b"".join(
        op(9, struct.pack("<HBB", 3, 0, width - 1) + v.to_bytes(width, "little")) for v in choices
    )
    return op(5, header + bytes(3 * width), True) + options + _END


def rates(ref, *, clock=_CLOCK_ID, choices=None):
    condition = op(0x12, struct.pack("<HH", clock, ref), True) + op(0x17) + _END
    values = mem.RATES[ref] if choices is None else choices
    return op(0x0A, scope=True) + condition + question("rate", 10 + ref, choices=values) + _END


def package(body):
    return (len(body) + 4).to_bytes(3, "little") + b"\x02" + body


def compressed(data, suffix=b""):
    payload = lzma.compress(data, format=lzma.FORMAT_ALONE, preset=0) + suffix
    return (24 + len(payload)).to_bytes(3, "little") + b"\x02" + rom._LZMA + b"\x18\0\x01\0" + payload


def digest(data):
    return hashlib.sha256(data).hexdigest()


class FormTests(unittest.TestCase):
    def setUp(self):
        # 两个表单包含完整的内存字段，省略与测试无关的固件内容。
        opening = op(0x0E, rom._ADVANCED + bytes(5), True)
        stores = ("Setup", "SaSetup", "CpuSetup", "PchSetup", "MeSetup", "SiSetup")
        self.declarations = opening + b"".join(store(name, i) for i, name in enumerate(stores, 1))
        self.clock = question("ref", _CLOCK_ID, choices=(0, 1))
        self.frequency = (
            op(1, struct.pack("<HH", 0x1028, 1), True) + self.clock + rates(0) + rates(1) + _END
        )
        fields = []
        for i, (key, field) in enumerate(mem.FIELDS.items(), 20):
            if key not in ("ref", "rate"):
                choices = None if isinstance(field.values, range) else field.values
                fields.append(question(key, i, choices=choices))
        self.timings = op(1, struct.pack("<HH", 0x101C, 1), True) + b"".join(fields) + _END
        self.forms = {0x1028: self.frequency, 0x101C: self.timings}
        self.body = self.declarations + self.frequency + self.timings + _END
        self.data = package(self.body)
        self.section = compressed(self.data)
        self.hashes = {k: digest(v) for k, v in self.forms.items()}
        self.enterContext(
            patch.multiple(
                rom,
                _HII=0,
                _FORMS=self.hashes,
                _LENGTH=len(self.section),
                _EXPANDED=len(self.data),
                _SECTION_HASH=digest(self.section),
            )
        )

    def test_verify_complete_synthetic_section(self):
        self.assertEqual(rom._forms(self.data), self.forms)
        proof = rom.verify(self.section)
        self.assertEqual(
            proof,
            dict(
                version="1.29.0",
                board="0YC2KJ",
                section=digest(self.section),
                forms={f"0x{k:04X}": v for k, v in self.hashes.items()},
                fields=len(mem.FIELDS),
            ),
        )
        self.assertEqual(json.loads(json.dumps(proof)), proof)

    def test_corrupt_section_rejected_before_decompression(self):
        with patch.object(rom.lzma, "LZMADecompressor") as decoder:
            for bad in (self.section[:-1], self.section[:-1] + bytes([self.section[-1] ^ 1])):
                with self.assertRaises(ValueError):
                    rom.verify(bad)
            decoder.assert_not_called()

    def test_headers_trailing_data_and_expansion_limits(self):
        for offset in (0, 3, 4, 20):
            bad = bytearray(self.section)
            bad[offset] ^= 1
            with self.subTest(offset=offset), patch.object(rom, "_SECTION_HASH", digest(bad)):
                with self.assertRaises(ValueError):
                    rom._expand(bad)
        for section in (
            compressed(self.data, b"extra"),
            compressed(self.data[:-1]),
            compressed(self.data + b"x"),
        ):
            with patch.multiple(rom, _SECTION_HASH=digest(section), _LENGTH=len(section)):
                with self.assertRaises(ValueError):
                    rom._expand(section)

    def test_invalid_hii_headers_and_scopes(self):
        for data in (
            self.data[:-1],
            self.data[:3] + b"\x01" + self.body,
            package(self.body.replace(rom._ADVANCED, bytes(16))),
            package(self.body[:-2]),
            package(self.body + _END),
            package(self.declarations + self.frequency + _END),
            package(self.body[:-2] + self.timings + _END),
            package(self.body.replace(self.clock, question("ref", 9, choices=(0, 1)))),
        ):
            with self.assertRaises(ValueError):
                rom._forms(data)

    def test_varstore_identity_and_size(self):
        original = store("SaSetup", 2)
        for wrong in (
            b"",
            original * 2,
            store("SaSetup", 9),
            store("SaSetup", 2, extra=1),
            store("SaSetup", 2, attributes=3),
            original[:4] + bytes(16) + original[20:],
            original[:-1] + b"x",
            op(0x26, b"\0"),
        ):
            with self.assertRaises(ValueError):
                rom._forms(package(self.body.replace(original, wrong)))

    def test_nested_options_end_at_the_question_boundary(self):
        first = op(9, struct.pack("<HBBH", 1, 0, 1, 2933))
        second = op(9, struct.pack("<HBBH", 2, 0, 1, 3200))
        nested = op(0x0A, scope=True) + op(0x46) + first + _END
        raw = nested + second + _END + first
        self.assertEqual(rom._choices(raw, 0, 2), [2933, 3200])

    def test_invalid_opcodes_and_choices(self):
        for invalid in (b"\x05", b"\x05\x00", b"\x05\x81", b"\x05\x04\x00"):
            with self.assertRaises(ValueError):
                list(rom._ops(invalid))
        for invalid in (b"", op(9, bytes(4)) + _END, op(9, b"\0\0\0\1\0") + _END):
            with self.assertRaises(ValueError):
                rom._choices(invalid, 0, 1)

    def test_invalid_rate_groups_and_clock_reference(self):
        for replacement in (
            b"",
            rates(0) * 2,
            rates(1),
            rates(0, clock=99),
            rates(0, choices=(0, 2933)),
            rates(0, choices=mem.RATES[0][::-1]),
            question("rate", 10, choices=mem.RATES[0]),
        ):
            with self.assertRaises(ValueError):
                rom._fields(self.forms | {0x1028: self.frequency.replace(rates(0), replacement)})

    def test_invalid_question_store_width_limits_and_duplicates(self):
        index = list(mem.FIELDS).index("tcl") + 20
        tcl = question("tcl", index)
        self.assertIn(tcl, self.timings)
        for replacement in (
            b"",
            tcl * 2,
            op(7, b"\0"),
            question("tcl", index, step=2),
            question("tcl", index, choices=(0, 1)),
            tcl[:8] + b"\x03\0" + tcl[10:],
            tcl[:13] + b"\x01" + tcl[14:],
            tcl[:15] + b"\xff" + tcl[16:],
        ):
            with self.assertRaises(ValueError):
                rom._fields(self.forms | {0x101C: self.timings.replace(tcl, replacement)})


class LiveTests(unittest.TestCase):
    def setUp(self):
        self.settings = dict(
            fw_info=_INFO | {"unused": "ignored"},
            fw_ifr={"status": "matched", "values": {"gear": 1}},
            fw_memory=[{"slot": "DIMM A", "rated_mt": 3200}],
            fw_pending_reboot=False,
            fw_thermal="Quiet",
        )
        self.lock = threading.Lock()
        self.enterContext(patch.object(rom, "_LOCK", self.lock))
        self.read = self.enterContext(
            patch.object(rom.firmware, "read_settings", return_value=self.settings)
        )
        self.section = self.enterContext(patch.object(rom, "_read_section", return_value=b"section"))
        self.verify = self.enterContext(patch.object(rom, "verify", return_value={"version": "1.29.0"}))
        self.write = self.enterContext(patch.object(rom.firmware, "apply_settings"))

    def tearDown(self):
        self.assertFalse(self.lock.locked())
        self.write.assert_not_called()

    def test_stable_snapshot_filters_unrelated_settings(self):
        after = deepcopy(self.settings)
        after["fw_thermal"] = "Cool"
        self.read.side_effect = [self.settings, after]
        expected = {k: self.settings[k] for k in ("fw_memory", "fw_pending_reboot", "fw_ifr")}
        result = rom.live()
        self.assertEqual(
            result, dict(settings=expected | {"fw_info": _INFO}, rom={"version": "1.29.0"})
        )
        self.assertEqual(self.read.call_count, 2)
        self.section.assert_called_once_with()
        self.verify.assert_called_once_with(b"section")

    def test_mismatch_or_pending_reboot_stops_before_rom_access(self):
        for changes in (
            *({"fw_info": _INFO | {key: "other"}} for key in _INFO),
            {"fw_info": {}},
            {"fw_ifr": {"status": "unverified"}},
            {"fw_ifr": {}},
            {"fw_pending_reboot": None},
            {"fw_pending_reboot": True},
            {"fw_pending_reboot": 0},
        ):
            self.read.return_value = self.settings | changes
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                rom.live()
        self.section.assert_not_called()
        self.verify.assert_not_called()

    def test_second_read_detects_changes_and_revalidates(self):
        for change, error in (
            ({"fw_memory": []}, RuntimeError),
            ({"fw_ifr": {"status": "matched", "values": {"gear": 2}}}, RuntimeError),
            ({"fw_pending_reboot": True}, ValueError),
            ({"fw_ifr": {"status": "unavailable"}}, ValueError),
        ):
            self.read.side_effect = [self.settings, self.settings | change]
            with self.subTest(change=change), self.assertRaises(error):
                rom.live()

    def test_device_and_verification_errors_allow_retry(self):
        self.section.side_effect = [PermissionError(), b"invalid", b"valid"]
        self.verify.side_effect = [ValueError("表单不匹配"), {"version": "1.29.0"}]
        with self.assertRaises(RuntimeError) as error:
            rom.live()
        self.assertIsInstance(error.exception.__cause__, PermissionError)
        self.verify.assert_not_called()
        with self.assertRaises(ValueError):
            rom.live()
        self.assertEqual(rom.live()["rom"], {"version": "1.29.0"})
        self.assertEqual(self.read.call_count, 4)

    def test_second_settings_read_failure_releases_lock(self):
        self.read.side_effect = [self.settings, OSError("读取设置失败"), self.settings, self.settings]
        with self.assertRaises(OSError):
            rom.live()
        self.assertFalse(self.lock.locked())
        self.assertEqual(rom.live()["settings"]["fw_ifr"], self.settings["fw_ifr"])
        self.assertEqual(self.section.call_count, 2)

    def test_concurrent_reader_is_rejected_before_access(self):
        with self.lock:
            with self.assertRaises(RuntimeError):
                rom.live()
            self.assertTrue(self.lock.locked())
        self.read.assert_not_called()
        self.section.assert_not_called()
        self.verify.assert_not_called()
