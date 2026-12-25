# SPDX-License-Identifier: GPL-3.0-only
import json
import os
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import board_inventory as inventory
import firmware
import helper
import pci_names


def _write(path, data):
    path.parent.mkdir(exist_ok=True, parents=True)
    path.write_bytes(data if isinstance(data, (bytes, bytearray)) else data.encode())


def _header(kind, length, handle=0):
    data = bytearray(length)
    struct.pack_into("<BBH", data, 0, kind, length, handle)
    return data


def _array(handle, use=3):
    data = _header(16, 23, handle)
    struct.pack_into("<BBBIHHQ", data, 4, 3, use, 5, 0x80000000, 0, 4, 2**42)
    return data


def _dimm(size=8192, handle=10):
    data = _header(17, 92)
    struct.pack_into("<HHHHHB", data, 4, handle, 0, 72, 64, size, 13)
    struct.pack_into("<BBBHH", data, 16, 1, 2, 34, 0x4080, 0xFFFF)
    data[23:28] = bytes([3, 4, 5, 6, 2])
    struct.pack_into("<IHHHH", data, 28, 65536, 0xFFFF, 1100, 1250, 1200)
    struct.pack_into("<BHBH", data, 40, 3, 8, 7, 0xCE80)
    struct.pack_into("<Q", data, 60, 2**33)
    struct.pack_into("<II", data, 84, 7200, 6400)
    return data


class BoardInventoryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        paths = {
            key: self.root / key
            for key in ("_DMI", "_ENTRIES", "_ENTRY_POINT", "_DT", "_EFI", "_UDEV", "_PCI")
        }
        self.enterContext(patch.object(pci_names, "_DATABASES", (self.root / "pci.ids",)))
        mock = patch.multiple(inventory, **paths)
        mock.start()
        self.addCleanup(mock.stop)

    def entry(self, data, *strings, index=0):
        path = inventory._ENTRIES / f"{data[0]}-{index}" / "raw"
        _write(path, data + "\0".join(strings).encode() + b"\0\0")

    def test_no_access(self):
        with (
            patch.object(os, "scandir", side_effect=PermissionError),
            patch.object(os, "open", side_effect=PermissionError),
        ):
            result = inventory.read()
        for key in ("system", "board", "chassis"):
            self.assertEqual(result[key], {})
        for key in ("arrays", "modules", "chipsets", "processors"):
            self.assertEqual(result[key], [])
        self.assertIsNone(result["total_mib"])
        self.assertIsNone(result["bios"]["secure_boot"])
        self.assertEqual(json.loads(json.dumps(result, allow_nan=False)), result)

    def test_device_tree(self):
        _write(inventory._DT / "model", b"Example ARM SBC\0")
        _write(inventory._DT / "compatible", b"sample,sbc\0vendor,soc\0")
        _write(inventory._DT / "serial-number", "private")
        result = inventory.read()
        self.assertEqual(result["system"]["product"], "Example ARM SBC")
        self.assertEqual(result["board"]["name"], "Example ARM SBC")
        self.assertEqual(result["system"]["compatible"], ["sample,sbc", "vendor,soc"])
        self.assertNotIn("private", json.dumps(result))

    def test_board_chassis_and_system(self):
        system = _header(1, 27)
        system[4:8] = bytes([1, 2, 3, 4])
        system[26] = 5
        self.entry(system, "OEM", "Laptop", "v1", "private", "Pro")
        board = _header(2, 15)
        board[4:9] = bytes([1, 2, 3, 4, 5])
        board[13] = 10
        self.entry(board, "OEM", "Main board", "A", "private", "private")
        chassis = _header(3, 21)
        chassis[4:9] = bytes([1, 0x8A, 2, 3, 4])
        chassis[17] = 2
        self.entry(chassis, "OEM", "B", "private", "private")
        _write(inventory._DMI / "board_name", "Board 2\n")
        _write(inventory._DMI / "product_name", "To Be Filled By O.E.M.")
        _write(inventory._DMI / "product_serial", "private")
        _write(inventory._DMI / "product_uuid", "private")
        _write(inventory._DMI / "board_version", "12345678-abcd-abcd-1234-012345678901")
        result = inventory.read()
        self.assertEqual(
            result["system"], dict(vendor="OEM", product="Laptop", version="v1", family="Pro")
        )
        self.assertEqual(
            result["board"], dict(vendor="OEM", name="Board 2", version="A", type="Motherboard")
        )
        self.assertEqual(
            result["chassis"], dict(vendor="OEM", type="Notebook", version="B", height_u=2)
        )
        self.assertNotIn("private", json.dumps(result))

    def test_bios_and_smbios3(self):
        bios = _header(0, 26)
        bios[4:6] = bytes([1, 2])
        bios[8:10] = bytes([3, 255])
        bios[19:24] = bytes([8, 1, 30, 2, 9])
        bios[24:26] = (0x4001).to_bytes(2, "little")
        self.entry(bios, "OEM", "1.30.0", "01/02/2025")
        ep = bytearray(24)
        ep[:10] = b"_SM3_\0\x18\x03\x06\x01"
        ep[5] = -sum(ep) & 255
        _write(inventory._ENTRY_POINT, ep)
        result = inventory.read()["bios"]
        self.assertEqual(result["smbios"], "3.6.1")
        self.assertEqual(result["rom_mib"], 1024)
        self.assertEqual(result["release"], "1.30")
        self.assertEqual(result["ec_release"], "2.9")
        self.assertTrue(result["uefi_capable"])
        ep[5] ^= 1
        _write(inventory._ENTRY_POINT, ep)
        self.assertIsNone(inventory.read()["bios"]["smbios"])

    def test_legacy_bios_and_smbios2(self):
        bios = _header(0, 18)
        bios[9] = 127
        self.entry(bios)
        ep = bytearray(31)
        ep[:8] = b"_SM_\0\x1f\x02\x08"
        ep[16:21] = b"_DMI_"
        ep[21] = -sum(ep[16:]) & 255
        ep[4] = -sum(ep) & 255
        _write(inventory._ENTRY_POINT, ep)
        result = inventory.read()["bios"]
        self.assertEqual(result["smbios"], "2.8")
        self.assertEqual(result["rom_mib"], 8)
        self.assertNotIn("release", result)

    def test_boot_state_reads_only_secure_boot(self):
        path = inventory._EFI / "efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"
        for value, expected in [
            (b"\1", True),
            (b"\0", False),
            (b"\2", None),
            (b"\1\0", None),
            (b"", None),
        ]:
            _write(path, b"\6\0\0\0" + value)
            with patch.object(os, "open", wraps=os.open) as opened:
                bios = inventory.read()["bios"]
            self.assertTrue(bios["uefi"])
            self.assertIs(bios["secure_boot"], expected)
            self.assertEqual(
                [p for (p, _), _kw in opened.call_args_list if inventory._EFI in p.parents], [path]
            )
            self.assertTrue(
                all(args[1] & os.O_ACCMODE == os.O_RDONLY for args, _ in opened.call_args_list)
            )

    def test_processors(self):
        data = _header(4, 50)
        data[4], data[7], data[16] = 1, 2, 3
        struct.pack_into("<HHHBB", data, 18, 100, 4600, 2300, 0x41, 0x40)
        data[32:38] = bytes([4, 5, 0, 255, 255, 255])
        struct.pack_into("<4H", data, 42, 256, 254, 512, 508)
        self.entry(data, "CPU0", "Vendor", "Model", "private", "private")
        data[24] = 0
        self.entry(data, "CPU1", index=1)
        full, empty = inventory.read()["processors"]
        self.assertEqual(
            full,
            dict(
                socket="CPU0",
                manufacturer="Vendor",
                version="Model",
                upgrade="LGA1700",
                status="Enabled",
                populated=True,
                max_mhz=4600,
                current_mhz=2300,
                external_mhz=100,
                cores=256,
                enabled_cores=254,
                threads=512,
                enabled_threads=508,
            ),
        )
        self.assertEqual(empty, dict(socket="CPU1", populated=False, status="Empty", upgrade="LGA1700"))

    def test_arrays_and_modules(self):
        self.entry(_array(10))
        self.entry(_array(11, 4), index=1)
        self.entry(
            _dimm(0x7FFF), "DIMM 1", "Bank A", "80CE000080CE", "private", "private", "Part", "rev A"
        )
        self.entry(_dimm(0), "DIMM 2", index=1)
        self.entry(_dimm(0xFFFF), "DIMM 3", index=2)
        self.entry(_dimm(8192, 11), "GPU", index=3)
        result = inventory.read()
        self.assertEqual(result["total_mib"], 65536)
        array, video = result["arrays"]
        self.assertEqual(
            array,
            dict(
                handle=10,
                location="Motherboard",
                use="System Memory",
                max_mib=2**22,
                slots=4,
                ecc="Single-bit ECC",
                source="dmi",
            ),
        )
        self.assertEqual(video["use"], "Video Memory")
        full, empty, unknown, gpu = result["modules"]
        self.assertEqual(
            full,
            dict(
                slot="DIMM 1",
                bank="Bank A",
                array_handle=10,
                source="dmi",
                present=True,
                mib=65536,
                width=64,
                rank=2,
                total_width=72,
                type="DDR5",
                form="SODIMM",
                rated_mt=7200,
                mt=6400,
                manufacturer="80CE000080CE",
                manufacturer_name="Samsung",
                part_number="Part",
                firmware="rev A",
                min_mv=1100,
                max_mv=1250,
                mv=1200,
                detail="Synchronous, Unbuffered",
                technology="DRAM",
                operating_mode="Volatile memory",
                volatile_mib=8192,
            ),
        )
        self.assertEqual(empty, dict(slot="DIMM 2", source="dmi", array_handle=10, present=False))
        self.assertTrue(unknown["present"])
        self.assertNotIn("mib", unknown)
        self.assertEqual(unknown["mt"], 6400)
        self.assertEqual(unknown["mv"], 1200)
        self.assertEqual(gpu["mib"], 8192)
        self.assertNotIn("private", json.dumps(result))

    def test_shared_memory_snapshot(self):
        self.entry(_array(10))
        self.entry(_array(11, 4), index=1)
        self.entry(_dimm(0x7FFF), "DIMM A", index=0)
        self.entry(_dimm(0), "DIMM B", index=1)
        self.entry(_dimm(0xFFFF), "Unknown size", index=2)
        self.entry(_dimm(4096, 11), "Graphics", index=3)
        board = inventory.read()
        original = json.dumps(board)
        expected = [
            dict(
                slot="DIMM A",
                mib=65536,
                type="DDR5",
                form="SODIMM",
                mt=6400,
                rated_mt=7200,
                width=64,
                rank=2,
                mv=1200,
            )
        ]
        legacy = [dict(mib=65536, mt=6400, type="DDR5")]
        with patch.object(inventory, "_read", side_effect=AssertionError("Unexpected file access")):
            self.assertEqual(inventory.memory_modules(board), expected)
            self.assertEqual(helper.memory_info(board), legacy)
            self.assertEqual(helper.memory_info({}), [])
        self.assertEqual(json.dumps(board), original)
        self.assertEqual(firmware._memory(), expected)
        self.assertEqual(helper.memory_info(), legacy)

    def test_live_memory_only_reads_arrays_and_devices(self):
        self.entry(_header(4, 50))
        self.entry(_header(0, 26))
        self.entry(_array(10))
        self.entry(_dimm(8192), "DIMM A")
        with patch.object(inventory, "_read", wraps=inventory._read) as read:
            self.assertEqual(firmware._memory()[0]["mib"], 8192)
        paths = {call.args[0] for call in read.call_args_list}
        self.assertEqual(
            paths,
            {
                inventory._ENTRIES / "16-0/raw",
                inventory._ENTRIES / "17-0/raw",
                inventory._UDEV,
            },
        )
        self.entry(_dimm(16384), "DIMM A")
        self.assertEqual(firmware._memory()[0]["mib"], 16384)
        self.assertEqual(helper.memory_info()[0]["mib"], 16384)

    def test_missing_configuration_keeps_rated_speed_for_firmware(self):
        _write(inventory._UDEV, "E:MEMORY_DEVICE_0_SIZE=8589934592\nE:MEMORY_DEVICE_0_SPEED_MTS=3200\n")
        self.assertEqual(
            firmware._memory(),
            [
                dict(
                    slot="DIMM 0",
                    mib=8192,
                    type="RAM",
                    form=None,
                    mt=None,
                    rated_mt=3200,
                    rank=None,
                    width=None,
                    mv=None,
                )
            ],
        )
        self.assertEqual(helper.memory_info(), [])

    def test_record_boundaries(self):
        data = _dimm(0x8200)
        data[1] = 21
        self.entry(data[:21], "DIMM", "bank", "private")
        self.entry(_header(17, 20), index=1)
        _write(inventory._ENTRIES / "17-2" / "raw", _dimm()[:91])
        self.entry(_dimm(), index=128)
        self.entry(_dimm() + bytes(16384), index=3)
        result = inventory.read()
        self.assertEqual(len(result["modules"]), 1)
        self.assertEqual(result["total_mib"], 0.5)
        self.assertNotIn("rated_mt", result["modules"][0])
        self.assertNotIn("manufacturer", result["modules"][0])
        for kind, length in inventory._MIN_LENGTH.items():
            for n in range(4, length):
                self.assertEqual(inventory._record(kind, _header(kind, n)), {})

    def test_reserved_values_and_missing_id(self):
        data = _dimm(0x7FFF)
        for offset in (28, 84, 88):
            data[offset : offset + 4] = bytes([255] * 4)
        data[44:46] = b"\0\0"
        self.entry(data, "DIMM A", "Bank 0", "80CE000080CE")
        module = inventory.read()["modules"][0]
        self.assertEqual(module["manufacturer_name"], "Samsung")
        self.assertTrue({"mib", "mt", "rated_mt"}.isdisjoint(module))
        data[44:46] = b"\x01\x98"
        self.entry(data, "DIMM A", "Bank 0", "0198000080CE")
        module = inventory.read()["modules"][0]
        self.assertEqual(module["manufacturer"], "0198000080CE")
        self.assertEqual(module["manufacturer_name"], "Kingston")

    def test_udev_fallback_and_privacy(self):
        _write(
            inventory._UDEV,
            """E:MEMORY_ARRAY_MAX_CAPACITY=137438953472
E:MEMORY_ARRAY_NUM_DEVICES=2
E:MEMORY_ARRAY_LOCATION=Motherboard
E:MEMORY_DEVICE_0_PRESENT=1
E:MEMORY_DEVICE_0_LOCATOR=DIMM A
E:MEMORY_DEVICE_0_MANUFACTURER=80CE000080CE
E:MEMORY_DEVICE_0_MODULE_MANUFACTURER_ID=Bank 1, Hex 0xCE
E:MEMORY_DEVICE_0_SIZE=8589934592
E:MEMORY_DEVICE_0_CONFIGURED_SPEED_MTS=2933
E:MEMORY_DEVICE_0_SPEED_MTS=3200
E:MEMORY_DEVICE_0_RANK=1
E:MEMORY_DEVICE_0_MINIMUM_VOLTAGE=1.20
E:MEMORY_DEVICE_0_CONFIGURED_VOLTAGE=1
E:MEMORY_DEVICE_0_SERIAL_NUMBER=private
E:MEMORY_DEVICE_0_ASSET_TAG=private
E:MEMORY_DEVICE_1_PRESENT=0
E:MEMORY_DEVICE_1_LOCATOR=DIMM B
E:MEMORY_DEVICE_1_SIZE=8589934592
E:MEMORY_DEVICE_128_SIZE=8589934592
E:MEMORY_DEVICE_3_SIZE=9999999999999999999999999999
E:HOSTNAME=private
""",
        )
        result = inventory.read()
        self.assertEqual(result["arrays"][0]["max_mib"], 131072)
        self.assertEqual(result["total_mib"], 8192)
        full, empty = result["modules"]
        self.assertEqual(
            full,
            dict(
                slot="DIMM A",
                source="udev",
                mib=8192,
                mt=2933,
                rated_mt=3200,
                rank=1,
                present=True,
                manufacturer="80CE000080CE",
                manufacturer_name="Samsung",
                min_mv=1200,
            ),
        )
        self.assertEqual(empty, dict(slot="DIMM B", source="udev", present=False))
        self.assertNotIn("private", json.dumps(result))
        data = _dimm(16384)
        data[26] = data[24]
        self.entry(data, "DIMM A", "Bank A", "80CE", "private")
        result = inventory.read()
        self.assertEqual(result["total_mib"], 16384)
        self.assertEqual(result["modules"][0]["source"], "dmi")
        self.assertNotIn("private", json.dumps(result))

    def test_jedec(self):
        for raw, expected in [
            ("80CE000080CE", "Samsung"),
            ("80ce", "Samsung"),
            ("0x802C", "Micron"),
            ("80AD", "SK hynix"),
            ("0198000080CE", "Kingston"),
            ("029E", "Corsair"),
            ("04CD", "G.Skill"),
            ("859B", "Crucial"),
            ("04CB", "ADATA"),
            ("804E", None),
            ("80CE123", None),
            ("FFFF", None),
            ("Vendor", None),
        ]:
            with self.subTest(raw=raw):
                self.assertEqual(inventory._manufacturer_name(raw), expected)
        self.assertEqual(inventory._manufacturer_name("80CE", 0x9801), "Kingston")
        self.assertEqual(inventory._manufacturer_name(None, "Bank 1, Hex 0xCE"), "Samsung")
        self.assertIsNone(inventory._manufacturer_name("80CE", "Bank 9, Hex 0xCE"))
        self.assertIsNone(inventory._manufacturer_name(None, "Bank 1, Hex 0x4E"))

    def test_pci_names_and_classes(self):
        for index, code, vendor in [
            (0, "060000", "abcd"),
            (1, "060100", "8086"),
            (2, "0c0500", "abcd"),
            (3, "030000", "abcd"),
        ]:
            path = inventory._PCI / f"0000:00:0{index}.0"
            for key, value in dict(
                vendor=vendor, device="1234", revision="0A", **{"class": code}
            ).items():
                _write(path / key, "0x" + value)
        _write(
            self.root / "pci.ids",
            "abcd  Vendor\n\t1234  Example\n\t\tabcd 1234  Subsystem\nabce  Other\n\t1234  Wrong\n",
        )
        chips = inventory.read()["chipsets"]
        self.assertEqual([c["role"] for c in chips], ["host_bridge", "isa_bridge", "smbus"])
        self.assertEqual(
            chips[0],
            dict(
                role="host_bridge",
                vendor="Vendor",
                model="Example",
                vendor_id="abcd",
                device_id="1234",
                revision="0a",
            ),
        )
        self.assertEqual(chips[1]["vendor"], "Intel")
        self.assertNotIn("model", chips[1])

    def test_oversize_and_symlinks(self):
        _write(inventory._UDEV, b"E:MEMORY_DEVICE_0_SIZE=1048576\n" + bytes(256 * 1024))
        _write(inventory._DMI / "board_name", "a" * 4097)
        _write(inventory._DMI / "board_serial", "private")
        (inventory._DMI / "board_vendor").symlink_to(inventory._DMI / "board_serial")
        _write(self.root / "other" / "raw", _dimm())
        inventory._ENTRIES.mkdir()
        (inventory._ENTRIES / "17-0").symlink_to(self.root / "other")
        result = inventory.read()
        self.assertEqual(result["board"], {})
        self.assertEqual(result["modules"], [])
