# SPDX-License-Identifier: GPL-3.0-only
"""PCI names from temporary databases, including simulated service permissions."""

import os
import stat
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import pci_names
import peripherals

_SAMPLE = (
    "# PCI IDs\n"
    "1028  Dell\n"
    "10DE  NVIDIA Corporation\n"
    "\t2560  Laptop model\n"
    "\t\t1028 0A71  Other laptop\n"
    "# A comment between subsystem entries\n"
    "\t\t1028 0a70  Notebook\n"
    "\t2561  Desktop model\n"
    "\t\t1028 0a70  Desktop\n"
    "\t2562  Discrete GPU\n"
    "\t\t8086 0001  Evaluation board\n"
    "8086  Intel Corporation\n"
    "\t2560  Chipset\n"
    "C 03  Display controller\n"
    "\t1234  Class entry\n"
)


class PciNameTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.db = self.root / "pci.ids"
        self.db.write_text(_SAMPLE, encoding="utf-8")
        self.enterContext(patch.object(pci_names, "_DATABASES", (self.db,)))
        self.addCleanup(pci_names._load.cache_clear)

    def test_hierarchy_and_case(self):
        self.assertEqual(
            pci_names.lookup("10DE:2560", "1028:0A70"),
            dict(
                vendor="NVIDIA Corporation",
                model="Laptop model",
                subvendor="Dell",
                subsystem="Notebook",
            ),
        )
        self.assertEqual(pci_names.lookup("10de:2561", "1028:0a70")["subsystem"], "Desktop")
        self.assertEqual(pci_names.lookup("10de:2562", "8086:0001")["subvendor"], "Intel Corporation")
        self.assertEqual(pci_names.lookup("8086:2560")["model"], "Chipset")
        self.assertNotIn("subsystem", pci_names.lookup("10de:2562", "1028:0a70"))
        self.assertNotIn("subsystem", pci_names.lookup("10de:2560", "1028:0a72"))
        self.assertEqual(pci_names.lookup("8086:1234"), dict(vendor="Intel Corporation"))
        self.assertEqual(pci_names.lookup("ffff:0000"), {})

    def test_invalid_input(self):
        with patch.object(Path, "lstat", side_effect=AssertionError("unexpected read")):
            for invalid in ("0x10de:2560", "10de:256", "10de:xxxx", "10de:2560\n", "../test", None, []):
                self.assertEqual(pci_names.lookup(invalid), {})
        self.assertEqual(pci_names.lookup("10de:2560", "bad"), pci_names.lookup("10de:2560"))

    def test_malformed_names_and_boundaries(self):
        self.db.write_bytes(
            b"1234  Vendor\r\n\t1111  " + b"x" * 1000 + b"\r\n\t2222  unsafe\0name\n"
            b"ZZZZ  malformed vendor\n\t3333  wrong\n"
        )
        self.assertEqual(len(pci_names.lookup("1234:1111")["model"]), 160)
        self.assertEqual(pci_names.lookup("1234:2222"), {"vendor": "Vendor"})
        self.assertEqual(pci_names.lookup("1234:3333"), {"vendor": "Vendor"})

    def test_shared_cache_and_isolated_results(self):
        with patch.object(pci_names, "_index", wraps=pci_names._index) as index:
            names = pci_names.lookup("10de:2560", "1028:0a70")
            names["subsystem"] = "modified"
            self.assertEqual(pci_names.lookup("10de:2560", "1028:0a70")["subsystem"], "Notebook")
            self.assertEqual(peripherals._model("0x10de", "0x2560"), "Laptop model")
            self.assertEqual(peripherals._model("0x8086", "0x2560"), "Chipset")
            self.assertEqual(peripherals._model("0x8086", "0x0000"), "0x0000")
            self.assertEqual(index.call_count, 1)

    def test_concurrent_requests(self):
        with patch.object(pci_names, "_index", wraps=pci_names._index) as index:
            with ThreadPoolExecutor(max_workers=4) as pool:
                results = list(pool.map(pci_names.lookup, ["10de:2560", "8086:2560"] * 10))
            self.assertEqual([r["model"] for r in results], ["Laptop model", "Chipset"] * 10)
            self.assertEqual(index.call_count, 1)

    def test_replacement_and_removal(self):
        self.assertEqual(pci_names.lookup("10de:2560")["model"], "Laptop model")
        replacement = self.root / "new.ids"
        replacement.write_text(_SAMPLE.replace("Laptop", "Mobile"), encoding="utf-8")
        replacement.replace(self.db)
        self.assertEqual(peripherals._model("0x10de", "0x2560"), "Mobile model")
        self.db.unlink()
        self.assertEqual(pci_names.lookup("10de:2560"), {})

    def test_fallback_and_read_only_flags(self):
        first = self.root / "first.ids"
        first.write_text("10de  Vendor only\n", encoding="utf-8")
        with (
            patch.object(pci_names, "_DATABASES", (first, self.db)),
            patch.object(os, "open", wraps=os.open) as opened,
        ):
            self.assertEqual(pci_names.lookup("10de:2560")["model"], "Laptop model")
            self.assertEqual(opened.call_count, 2)
            for call in opened.call_args_list:
                flags = call.args[1]
                self.assertEqual(flags & os.O_ACCMODE, os.O_RDONLY)
                self.assertTrue(flags & os.O_NOFOLLOW)
                self.assertTrue(flags & os.O_NONBLOCK)

    def test_reject_symlink_oversize_and_directory(self):
        link = self.root / "alias"
        link.symlink_to(self.db)
        with (
            patch.object(pci_names, "_MAX_BYTES", 32),
            patch.object(pci_names, "_DATABASES", (link, self.root, self.db)),
            patch.object(os, "open", side_effect=AssertionError("unexpected open")),
        ):
            self.assertEqual(pci_names.lookup("10de:2560"), {})

    def test_access_denied_and_racing_replacement(self):
        with patch.object(os, "open", side_effect=PermissionError):
            self.assertEqual(pci_names.lookup("10de:2560"), {})
        with patch.object(pci_names, "_version", side_effect=[(1,), (2,)]):
            self.assertEqual(pci_names.lookup("10de:2560"), {})
        self.assertEqual(pci_names.lookup("10de:2560")["model"], "Laptop model")

    def test_service_rechecks_file_and_directory_permissions(self):
        original = self.db.lstat()

        def info(mode, uid=0):
            return SimpleNamespace(
                st_uid=uid,
                st_mode=mode,
                st_size=original.st_size,
                st_ino=original.st_ino,
                st_dev=original.st_dev,
                st_ctime_ns=original.st_ctime_ns,
                st_mtime_ns=original.st_mtime_ns,
            )

        directory = info(stat.S_IFDIR | 0o755)
        file = info(stat.S_IFREG | 0o644)
        with patch.object(os, "geteuid", return_value=0):
            with patch.object(Path, "lstat", side_effect=[file, directory]):
                self.assertEqual(pci_names.lookup("10de:2560")["model"], "Laptop model")
            for database, parent in [
                (info(stat.S_IFREG | 0o664), directory),
                (info(stat.S_IFREG | 0o644, 1000), directory),
                (file, info(stat.S_IFDIR | 0o777)),
                (file, info(stat.S_IFDIR | 0o755, 1000)),
            ]:
                with patch.object(Path, "lstat", side_effect=[database, parent]):
                    self.assertEqual(pci_names.lookup("10de:2560"), {})
