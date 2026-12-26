# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the memory controller reader using synthetic PCI files."""

import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import memory_timing


class MemoryTimingTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.cpu = self.root / "cpuinfo"
        self.cpu.write_text("vendor_id : GenuineIntel\ncpu family : 6\nmodel : 141\n\n")
        self.pci = self.root / "pci"
        self.host = self.pci / "0000:00:00.0"
        self.gpu = self.pci / "0000:00:02.0"
        for folder in (self.host, self.gpu / "power"):
            folder.mkdir(parents=True)
        for directory, vendor, device in (
            (self.host, "0x8086", "0x9a36"),
            (self.gpu, "0x8086", "0x9a60"),
        ):
            (directory / "vendor").write_text(vendor)
            (directory / "device").write_text(device)
        (self.gpu / "power/runtime_status").write_text("active")
        self.enterContext(patch.object(memory_timing, "_PCI", self.pci))
        self.enterContext(patch.object(memory_timing, "_CPUINFO", self.cpu))
        self.registers = bytearray(memory_timing._LENGTH)

    def channel(self, controller, channel, *, capacity=16, tcl=22, trcd=22, trp=22, tras=52, tcwl=20):
        base = memory_timing._MIRROR + controller * 0x10000
        struct.pack_into("<I", self.registers, base + 0xD80C + channel * 4, capacity)
        pre = (trcd << 41) | (tras << 33) | trp
        odt = (tcwl << 23) | (tcl << 16)
        offset = base + 0xE000 + channel * 0x800
        struct.pack_into("<Q", self.registers, offset, pre)
        struct.pack_into("<Q", self.registers, offset + 0x70, odt)

    def write_bar(self):
        (self.gpu / "resource0").write_bytes(self.registers)

    def test_decodes_populated_channels_and_all_timing_fields(self):
        self.channel(0, 0)
        self.channel(1, 0, tcl=20, trcd=21, trp=22, tras=48, tcwl=16)
        self.channel(0, 1, capacity=0, tcl=9)
        self.write_bar()
        result = memory_timing.read()
        self.assertEqual(result["source"], "intel_memory_controller")
        self.assertEqual(
            result["channels"],
            [
                dict(
                    controller=0,
                    channel=0,
                    capacity_mib=8192,
                    tcl=22,
                    trcd=22,
                    trp=22,
                    tras=52,
                    tcwl=20,
                ),
                dict(
                    controller=1,
                    channel=0,
                    capacity_mib=8192,
                    tcl=20,
                    trcd=21,
                    trp=22,
                    tras=48,
                    tcwl=16,
                ),
            ],
        )

    def test_inactive_or_unverified_device_is_not_opened(self):
        self.write_bar()
        paths = (
            (self.gpu / "power/runtime_status", "suspended"),
            (self.host / "device", "0x1234"),
            (self.gpu / "vendor", "0x1002"),
            (self.cpu, "vendor_id : GenuineIntel\ncpu family : 6\nmodel : 142\n"),
        )
        for path, value in paths:
            old = path.read_text()
            path.write_text(value)
            with self.subTest(path=path), patch.object(memory_timing.os, "open") as opened:
                self.assertIsNone(memory_timing.read())
                opened.assert_not_called()
            path.write_text(old)

    def test_missing_short_or_invalid_registers_are_unavailable(self):
        self.assertIsNone(memory_timing.read())
        (self.gpu / "resource0").write_bytes(b"short")
        self.assertIsNone(memory_timing.read())
        self.channel(0, 0, tcl=0)
        self.write_bar()
        self.assertIsNone(memory_timing.read())
        with patch.object(memory_timing.os, "open", side_effect=PermissionError()):
            self.assertIsNone(memory_timing.read())


if __name__ == "__main__":
    unittest.main()
