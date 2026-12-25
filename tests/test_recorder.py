"""Tests for the streaming CorePilot CSV format."""

import codecs
import csv
import json
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import patch

from recorder import Recorder


class RecorderTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "监测.csv"
        self.r = dict(
            timestamp="2026-12-25T12:34:56",
            time="12:34:56",
            mhz=3210.5,
            load=0,
            temp=61,
            watts=None,
            fan=3800,
            battery=97,
            ac=True,
            precise=False,
            limits=["温度限制", "功耗限制"],
            cores=[
                dict(id=2, package=0, mhz=3200, temp=58, load=16),
                dict(id=5, package=0, mhz=3221, temp=60, load=27),
            ],
        )
        self.gpu = dict(pci="0000:01:00.0", name='独显, "测试"', temp=52, memory_used=1200)
        self.other = dict(pci="0000:00:02.0", name="核显", temp=50, active_pct=22.3)

    def start(self, devices=None):
        rec = Recorder(self.path, self.r, devices or {})
        self.addCleanup(rec.close)
        return rec

    def read(self):
        with self.path.open(encoding="utf-8-sig", newline="") as stream:
            rows = list(csv.reader(stream, strict=True))
        self.assertEqual(len(rows[0]), len(set(rows[0])))
        for row in rows[1:]:
            self.assertEqual(len(row), len(rows[0]))
        return rows[0], [dict(zip(rows[0], row)) for row in rows[1:]]

    def test_header_only_flush_and_legacy_order(self):
        rec = self.start()
        self.assertTrue(self.path.read_bytes().startswith(codecs.BOM_UTF8))
        header, rows = self.read()
        self.assertEqual(rows, [])
        self.assertEqual(tuple(header), rec.fieldnames)
        self.assertEqual(
            header[:16],
            [
                "timestamp",
                "mhz",
                "load",
                "temp",
                "watts",
                "fan",
                "battery",
                "ac",
                "precise",
                "limits",
                "core2_mhz",
                "core2_temp",
                "core2_load",
                "core5_mhz",
                "core5_temp",
                "core5_load",
            ],
        )
        rec.write(self.r, {})
        self.assertEqual(
            list(self.read()[1][0].values())[:16],
            [
                self.r["timestamp"],
                "3210.5",
                "0",
                "61",
                "",
                "3800",
                "97",
                "True",
                "False",
                "温度限制 | 功耗限制",
                "3200",
                "58",
                "16",
                "3221",
                "60",
                "27",
            ],
        )
        rec.write({}, {})
        rec.close()
        rec.close()
        self.assertEqual(len(self.read()[1]), 2)
        self.assertEqual(set(self.read()[1][1].values()), {""})
        with self.assertRaises(ValueError):
            rec.write(self.r, {})

    def test_measurements_and_units(self):
        limits = {
            "CORE": dict(active=["功耗限制"], logged=["温度限制"], raw=0x20400),
            "GPU": dict(active=[], logged=[], raw=0),
            "RING": dict(active=[], logged=["电气或其他限制"], raw=None),
        }
        self.r.update(
            threads=[
                dict(
                    id=8,
                    package=0,
                    core=2,
                    c0=37.7,
                    multiplier=42,
                    temp=68,
                    vid=1.15,
                    mod=87.5,
                    perf_raw=2**60 + 9,
                )
            ],
            packages=[
                dict(
                    id=0, cstates={"C10": 2.3}, limit_reasons=limits, power={"core": 9.5}, tcc_offset=4
                )
            ],
            package_cstates={"C2": 2.9},
            limit_reasons=limits,
            power=dict(package=14.2, core=9.5, uncore=1, dram=None, psys=22),
            power_limits=[
                dict(zone="rapl:0", package=0, domain="package", name="long_term", watts=45, seconds=28)
            ],
        )
        self.r["cores"][0].update(cstates={"C6": 10.8}, throttle={"total_time_ms": 500})
        batt = dict(name="BAT0", volts=12.4, wh=77, health=91, seconds=2100)
        devices = dict(
            gpus=[self.gpu],
            fans=[dict(name="CPU", source="fan", rpm=3200)],
            batteries=[batt],
            battery=batt,
            ac=False,
            cpu=dict(epp_choices=["power", "balance_power"], min_mhz=800),
        )
        original = deepcopy((self.r, devices))
        rec = self.start(devices)
        rec.write(self.r, devices)
        self.assertEqual((self.r, devices), original)
        row = self.read()[1][0]
        expected = {
            "thread8_core": "2",
            "thread8_c0_pct": "37.7",
            "thread8_mod_pct": "87.5",
            "thread8_vid_v": "1.15",
            "thread8_perf_raw": "0x1000000000000009",
            "core2_c6_pct": "10.8",
            "core2_throttle_total_time_ms": "500",
            "package0_c10_pct": "2.3",
            "package_c2_pct": "2.9",
            "package0_tcc_offset_c": "4",
            "package0_limit_core_raw": "0x00020400",
            "limit_core_active": "功耗限制",
            "limit_core_logged": "温度限制",
            "limit_gpu_raw": "0x00000000",
            "limit_ring_raw": "",
            "limit_ring_logged": "电气或其他限制",
            "power_limit0_window_s": "28",
            "power_limit0_power_w": "45",
            "power_package_w": "14.2",
            "power_psys_w": "22",
            "power_dram_w": "",
            "battery0_voltage_v": "12.4",
            "battery0_wh": "77",
            "battery0_health_pct": "91",
            "device_ac": "False",
            "fan0_rpm": "3200",
            "gpu0_name": self.gpu["name"],
            "gpu0_memory_used_mib": "1200",
            "cpu_min_mhz": "800",
            "extra_json": "",
        }
        self.assertEqual({k: row[k] for k in expected}, expected)
        self.assertEqual(json.loads(row["cpu_epp_choices"]), devices["cpu"]["epp_choices"])

    def test_cpu_topology_and_late_fields(self):
        self.r.update(threads=[{"id": 8}, {"id": 1}], packages=[{"id": 0}])
        rec = self.start()
        rec.write(
            dict(
                cores=[dict(id=5, package=0, temp=71), dict(id=7, temp=98)],
                threads=[dict(id=1, mhz=123), dict(id=8, mhz=345)],
                packages=[dict(id=1, temp=51)],
                new_field="x",
            ),
            {},
        )
        rec.write(
            dict(cores=[dict(id="1:2", package=1, temp=83), dict(id="0:2", package=0, temp=62)]), {}
        )
        a, b = self.read()[1]
        self.assertEqual((a["core2_temp"], a["core5_temp"], a["package0_temp_c"]), ("", "71", ""))
        self.assertEqual((a["thread8_mhz"], a["thread1_mhz"]), ("345", "123"))
        extra = json.loads(a["extra_json"])
        self.assertEqual(extra["cores"][0]["id"], 7)
        self.assertEqual(extra["packages"][0]["id"], 1)
        self.assertEqual(extra["telemetry"]["new_field"], "x")
        self.assertEqual(b["core2_temp"], "62")
        self.assertEqual(json.loads(b["extra_json"])["cores"][0]["temp"], 83)

    def test_late_devices_removal_reorder_and_replacement(self):
        rec = self.start()
        rec.write(self.r, dict(gpus=[self.gpu, self.other], battery={"name": "BAT0", "wh": 49}))
        rec.write(self.r, dict(gpus=[self.other, dict(self.gpu, temp=79)]))
        rec.write(self.r, {})
        third = dict(pci="0000:02:00.0", name="新设备", temp=72)
        rec.write(self.r, dict(gpus=[third, self.other]))
        rec.write(self.r, dict(gpus=[self.gpu]))
        first, second, absent, replaced, restored = self.read()[1]
        self.assertEqual(first["battery0_wh"], "49")
        self.assertEqual((second["gpu0_temp_c"], second["gpu1_temp_c"]), ("79", "50"))
        self.assertEqual((absent["gpu0_pci"], absent["battery0_wh"]), ("", ""))
        self.assertEqual((replaced["gpu0_temp_c"], replaced["gpu1_temp_c"]), ("", "50"))
        self.assertEqual(json.loads(replaced["extra_json"])["gpus"], [third])
        self.assertEqual(restored["gpu0_temp_c"], "52")

    def test_duplicate_fans_and_changed_constraint_order(self):
        a = dict(zone="rapl:0", domain="package", name="short_term", watts=50)
        b = dict(a, name="long_term", watts=30)
        self.r["power_limits"] = [a, b]
        fan = dict(source="sensor", name="CPU", rpm=1050)
        rec = self.start({"fans": [fan]})
        fans = [fan, dict(fan, rpm=990)]
        rec.write({"power_limits": [b, a]}, {"fans": fans})
        row = self.read()[1][0]
        self.assertEqual(row["fan0_rpm"], "")
        self.assertEqual(json.loads(row["extra_json"])["fans"], fans)
        self.assertEqual((row["power_limit0_power_w"], row["power_limit1_power_w"]), ("50", "30"))

    def test_untrusted_text_stays_in_one_record(self):
        self.r["cores"].append(dict(id="=1+2", temp=1))
        rec = self.start()
        values = ["=1", "+1", "-2", "@A1", " \t=3", "\ufeff@a", "＝2", "＋1", "－3", "＠B2"]
        for value in values:
            rec.write(
                dict(self.r, timestamp=value, limits=[value], temp=-5.25),
                {"gpus": [dict(self.gpu, name=value)], "cpu": {"driver": 'x",=1\r\ny'}},
            )
        header, rows = self.read()
        self.assertFalse(any("=1+2" in name for name in header))
        self.assertEqual(len(self.path.read_text(encoding="utf-8-sig").splitlines()), len(values) + 1)
        for row in rows:
            for key in ("timestamp", "limits", "gpu0_name"):
                self.assertTrue(row[key].startswith("'"))
            self.assertEqual(row["temp"], "-5.25")
            self.assertEqual(row["cpu_driver"], 'x",=1\\r\\ny')
            self.assertEqual(json.loads(row["extra_json"])["cores"][0]["id"], "=1+2")

    def test_batteries_follow_names_and_fans_follow_sources(self):
        a, b = dict(name="BAT0", wh=48), dict(name="BAT1", wh=29)
        x, y = dict(name="Fan", source="board", rpm=800), dict(name="Fan", source="gpu", rpm=1100)
        rec = self.start(dict(batteries=[a, b], fans=[x, y]))
        rec.write(dict(self.r, monotonic=543.25), dict(battery=b, batteries=[b, a], fans=[y, x]))
        row = self.read()[1][0]
        self.assertEqual((row["battery0_wh"], row["battery1_wh"]), ("48", "29"))
        self.assertEqual(row["device_primary_battery_name"], "BAT1")
        self.assertEqual((row["fan0_rpm"], row["fan1_rpm"]), ("800", "1100"))
        self.assertEqual(row["monotonic_s"], "543.25")
        self.assertEqual(row["extra_json"], "")

    def test_header_failure_closes_stream(self):
        with patch("recorder.open") as opening:
            handle = opening.return_value
            handle.flush.side_effect = OSError("write failed")
            with self.assertRaises(OSError):
                Recorder(self.path, self.r, {})
            handle.close.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
