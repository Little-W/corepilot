"""使用独立的 SaSetup 字节样本核对 RU 导出与只读请求。"""

import io
import json
import re
import socket
import struct
import unittest
from copy import deepcopy
from unittest.mock import patch

import memory_ifr as mem
import memory_rom as rom
import ru_guide as ru
from i18n import is_english, tr


def fixture():
    raw = bytearray(0x44C)
    raw[0x13B] = raw[0x18A] = 1
    snapshot = dict(status="matched", protected=True, **mem.decode(raw))
    return dict(
        fw_ifr=snapshot,
        fw_info=dict(vendor="Dell Inc.", product="Dell G15 5511", bios="1.29.0", date="04/11/2024"),
        fw_memory=[dict(type="DDR4", mib=8192, mt=2933, rated_mt=3200)] * 2,
        fw_pending_reboot=False,
    )


def plan(text):
    return text.split(tr("## 草稿修改表", "## Draft changes"))[1].split("\n## ")[0]


def rows(text):
    return re.findall(
        r"\| `0x([0-9A-F]{3})` \| `([0-9A-F]{3})` \| `([0-9A-F]{3})` \| `([0-9A-F])` \| `([0-9A-F]{2})` \| `([0-9A-F]{2})` \|",
        plan(text),
    )


class GuideTests(unittest.TestCase):
    def setUp(self):
        self.data = fixture()
        self.values = self.data["fw_ifr"]["values"]

    def render(self, **changes):
        return ru.render(self.data, changes, rom.manifest())

    def test_3200_only_two_bytes(self):
        text = self.render(rate=3200)
        self.assertIn("2933 MT/s", text)
        self.assertIn("3200 MT/s", plan(text))
        self.assertIn("`00 00` → `80 0C`", plan(text))
        self.assertEqual(
            rows(text), [("139", "100", "130", "9", "00", "80"), ("13A", "100", "130", "A", "00", "0C")]
        )
        self.assertIn("72C5E28C-7783-43A1-8767-FAD73FCCAFA4", text)
        self.assertIn("0x44C", text)
        self.assertIn("Ctrl+W", text)
        self.assertIn(tr("还原字节", "Restore original bytes"), text)
        self.assertIn(tr("手动操作", "Manual steps"), text)
        self.assertIn(tr("核对完整字段", "Check the full fields"), text)
        if is_english():
            self.assertNotRegex(text, r"[一-鿿]")
        else:
            self.assertIn("速率上限", text)
        self.assertEqual(self.data, fixture())

    def test_gear_one_3200_keeps_automatic_limit(self):
        text = self.render(ratio=24, gear=1)
        self.assertEqual(rows(text), [("00E", "000", "000", "E", "00", "18")])
        self.assertIn("3200 MT/s", text.split("## ")[0])
        self.assertIn("Gear 1", text.split("## ")[0])
        self.assertIn("133⅓ MHz × 24", text)
        self.assertNotIn(tr("本次启动", "this boot"), text.split("## ")[0])
        self.assertIn("100 MHz × 32", self.render(ref=1, ratio=32))
        self.assertRaises(ValueError, self.render, ratio=24, rate=2933)

    def test_custom_gear_one_3200_primary_timings(self):
        self.values.update(ratio=24)
        for rate in (0, 3200):
            with self.subTest(rate=rate):
                text = self.render(rate=rate, tcl=22, trcd_rp=22, tras=52, nmode=2)
                preview = text.split("## ")[0].split(tr("**草稿预览**", "**Draft preview**"))[1]
                for item in (tr("自定义", "Custom"), "3200 MT/s", "Gear 1", "22-22-22-52", "2N"):
                    self.assertIn(item, preview)
                self.assertNotIn("Gear 2", preview)
                expected = {"010": "16", "014": "34", "016": "16", "01F": "02"}
                if rate:
                    expected.update({"139": "80", "13A": "0C"})
                self.assertEqual({r[0]: r[-1] for r in rows(text)}, expected)

    def test_boot_difference_precedes_draft_without_changing_the_plan(self):
        self.values.update(ratio=24)
        before = deepcopy(self.data)
        current = self.render()
        note = mem.rate_difference(self.values, self.data["fw_memory"])
        self.assertIn("Gear 2", note)
        self.assertIn(note, current.split("## ")[0])
        self.assertFalse(rows(current))
        self.assertNotIn("Ctrl+W", current)
        text = self.render(gear=2)
        self.assertEqual(rows(text), [("18A", "100", "180", "A", "01", "02")])
        header = self.render(ratio=20).split("## ")[0]
        saved, draft = header.split(tr("**草稿预览**", "**Draft preview**"))
        self.assertIn(note, saved)
        self.assertNotIn("2667 MT/s", saved)
        self.assertIn("2667 MT/s", draft)
        self.assertNotIn("2933 MT/s", draft)
        self.assertEqual(self.data, before)

    def test_original_bytes_are_not_configured_rate(self):
        self.values.update(rate=2933)
        self.assertIn("`75 0B` → `80 0C`", plan(self.render(rate=3200)))
        self.assertIn("`75 0B` → `00 00`", plan(self.render(rate=0)))

    def test_entire_field_with_only_one_changed_byte(self):
        self.values.update(trefi=127)
        text = self.render(trefi=32895)
        self.assertEqual(rows(text), [("018", "000", "010", "8", "00", "80")])
        self.assertIn("`7F 00` → `7F 80`", plan(text))

    def test_timing_and_gear_addresses(self):
        result = self.render(tcl=22, trcd_rp=23, tras=46, nmode=2, gear=0, trfc=560)
        self.assertEqual(
            {a: (u, v) for a, _, _, _, u, v in rows(result)},
            {
                "010": ("00", "16"),
                "016": ("00", "17"),
                "014": ("00", "2E"),
                "01F": ("00", "02"),
                "18A": ("01", "00"),
                "019": ("00", "30"),
                "01A": ("00", "02"),
            },
        )
        self.assertNotIn("0x008", result)
        self.assertIn("tRCD/tRP", plan(result))

    def test_first_location_follows_the_first_changed_byte(self):
        first = self.render(trefi=32768)
        self.assertIn(tr("首个修改位置 `0x018`", "first change is at `0x018`"), first)
        self.assertNotIn("Ctrl+PgDn", first)
        both = self.render(gear=0, tcl=22)
        self.assertIn(tr("首个修改位置 `0x010`", "first change is at `0x010`"), both)
        self.assertIn("Ctrl+PgDn", both)
        self.assertEqual([row[0] for row in rows(both)], ["010", "18A"])

    def test_no_changes_no_submission(self):
        for text in [self.render(), self.render(gear=1, rate=0)]:
            self.assertFalse(rows(text))
            self.assertNotIn("Ctrl+W", text)
            self.assertIn("0x0C80", text)
            self.assertIn(tr("核对读数后退出", "Check the readings and exit"), text)

    def test_rate_switch_and_module_limit(self):
        self.data["fw_memory"][0]["rated_mt"] = 3000
        self.assertRaises(ValueError, self.render, rate=3200)
        self.assertRaises(ValueError, self.render, rate=3000)
        text = self.render(ref=1, rate=3000)
        self.assertNotIn("0x0C80", text)
        self.assertNotIn("0x0B75", text)
        self.assertIn("0x0BB8", text)
        self.assertIn("100 MHz", text)
        self.assertIn(("00C", "000", "000", "C", "00", "01"), rows(text))

    def test_disabled_and_out_of_range(self):
        for changes in (
            dict(profile=2),
            dict(twr=34),
            dict(tcwl=21),
            dict(tcl=True),
            dict(sagv=1),
            dict(realtime=1),
            dict(voltage=1200),
            dict(profile=0, tcl=18),
            dict(other=1),
        ):
            with self.subTest(changes=changes):
                self.assertRaises(ValueError, self.render, **changes)

    def test_sagv_uses_points(self):
        self.values["sagv"] = 5
        del self.values["gear"]
        self.data["fw_ifr"]["points"] = [dict(rate=2933, gear=1)] * 4
        self.assertRaises(ValueError, self.render, gear=2)
        text = self.render()
        self.assertNotIn("0x18A", text)
        self.assertIn(tr("性能点 4", "performance point 4"), text)

    def test_changed_or_incomplete_identity(self):
        for name, value in [
            ("fw_memory", []),
            ("fw_pending_reboot", True),
            ("fw_pending_reboot", None),
            ("fw_info", {}),
            ("fw_ifr", dict(status="unverified")),
        ]:
            with self.subTest(name=name, value=value), patch.dict(self.data, {name: value}):
                self.assertRaises(ValueError, self.render, rate=3200)
        self.data["fw_memory"][0].pop("rated_mt")
        self.assertRaises(ValueError, self.render, rate=3200)

    def test_manifest_must_match(self):
        for proof in (
            None,
            {},
            rom.manifest() | dict(version="1.29.1"),
            rom.manifest() | dict(forms={}),
        ):
            self.assertRaises(ValueError, ru.render, self.data, {}, proof)

    def test_detect_changed_settings_during_export(self):
        for group, name, value in (
            ("fw_ifr", "xmp", True),
            ("fw_info", "date", "01/01/2026"),
            ("fw_ifr", "values", {}),
        ):
            fresh = deepcopy(self.data)
            fresh[group][name] = value
            with patch.object(ru, "_request", return_value=dict(settings=fresh, rom=rom.manifest())):
                self.assertRaises(ValueError, ru.request_guide, self.data, {"rate": 3200})

    def test_request_does_not_send_the_draft(self):
        answer = dict(op="ru_guide", settings=self.data, rom=rom.manifest())
        data = b'{"op":"hello","protocol":2}\n' + json.dumps(answer).encode() + b"\n"
        with patch.object(socket, "socket") as connect:
            sock = connect.return_value.__enter__.return_value
            sock.getsockopt.return_value = struct.pack("3i", 7, 0, 0)
            sock.makefile.return_value = io.BytesIO(data)
            self.data["fw_info"]["battery_mode"] = "Extra"
            text = ru.request_guide(self.data, {"rate": 3200})
            self.assertEqual(len(rows(text)), 2)
            self.assertNotIn("Extra", text)
            sock.sendall.assert_called_once_with(b'{"op":"ru_guide"}\n')

    def test_identity_check_before_request(self):
        with patch.object(socket, "socket") as connect:
            sock = connect.return_value.__enter__.return_value
            sock.getsockopt.return_value = struct.pack("3i", 7, 1000, 0)
            self.assertRaises(PermissionError, ru.request_guide, self.data, {})
            sock.sendall.assert_not_called()

    def test_service_error_uses_client_language(self):
        for message, expected in (
            ("正在核对 BIOS，请稍后再试。", tr("正在核对 BIOS", "BIOS verification")),
            ("自定义错误", "自定义错误"),
        ):
            response = json.dumps(dict(op="ru_guide", error=message)).encode() + b"\n"
            with self.assertRaisesRegex(RuntimeError, expected):
                ru._receive(io.BytesIO(response), "ru_guide")

    def test_incomplete_and_failed_replies(self):
        for raw in (
            b"",
            b"{}\n",
            b'{"op":"read"}\n',
            b'{"op":"ru_guide","error":"ROM"}\n',
            b"a" * ru._LIMIT + b"\n",
        ):
            with self.assertRaises((ValueError, RuntimeError, ConnectionError)):
                ru._receive(io.BytesIO(raw), "ru_guide")
