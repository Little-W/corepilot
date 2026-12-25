"""Exercise telemetry against in-memory Linux sensor and counter readings."""

import json
import unittest
from pathlib import Path
from unittest.mock import patch

import telemetry as tm


class TelemetryTests(unittest.TestCase):
    def setUp(self):
        self.files = {}
        self.registers = {}
        self.now = 100.0
        self.add(
            "/proc",
            cpuinfo="vendor_id: GenuineIntel\ncpu family: 6\nmodel: 141\n"
            "model name: Test CPU\nflags: msr aperfmperf pln",
            stat="cpu0 10 0 0 90\ncpu8 10 0 0 90",
        )
        for cpu in (0, 8):
            root = f"/sys/devices/system/cpu/cpu{cpu}"
            self.add(root + "/topology", core_id=0, physical_package_id=0)
            self.add(root + "/cpufreq", scaling_cur_freq=2000000 if cpu else 4000000)
        self.add(
            "/sys/class/hwmon/hwmon0",
            name="coretemp",
            temp1_label="Package id 0",
            temp1_input=71000,
            temp2_label="Core 0",
            temp2_input=68500,
        )
        self.add(
            "/sys/class/hwmon/hwmon1",
            name="alienware_wmi",
            fan1_label="GPU Fan",
            fan1_input=4100,
            fan2_label="CPU Fan",
            fan2_input=3100,
        )
        self.add("/sys/class/power_supply/AC", type="Mains", online=1)
        self.add("/sys/class/power_supply/BAT0", type="Battery", capacity=55)
        self.add("/sys/class/power_supply/controller", type="Battery", scope="Device", capacity=4)

        def read(path, **kwargs):
            if path not in self.files:
                raise FileNotFoundError
            return self.files[path]

        def glob(root, pattern):
            return {
                p
                for path in self.files
                for p in (path, path.parent)
                if p.parent == root and p.match(pattern)
            }

        def open_msr(path, flags):
            self.assertEqual(flags, tm.os.O_RDONLY)
            if not self.registers:
                raise PermissionError
            return int(Path(path).parent.name) + 100

        def pread(fd, size, offset):
            self.assertEqual(size, 8)
            value = self.registers.get((fd - 100, offset))
            if value is None:
                raise OSError
            return value.to_bytes(size, "little")

        for target, replacement in (
            ("telemetry.Path.read_text", read),
            ("telemetry.Path.glob", glob),
            ("telemetry.os.open", open_msr),
            ("telemetry.os.pread", pread),
            ("telemetry.os.close", lambda fd: None),
            ("telemetry.time.monotonic", lambda: self.now),
        ):
            context = patch(target, replacement)
            context.start()
            self.addCleanup(context.stop)

    def add(self, directory, **values):
        for name, value in values.items():
            self.files[Path(directory) / name] = str(value)

    def advance(self):
        self.now += 1
        self.add("/proc", stat="cpu0 85 0 0 105 10 0 0 0 60 0\ncpu8 35 0 0 165")

    def test_unprivileged(self):
        meter = tm.Telemetry()
        first = meter.sample()
        self.assertIsNone(first["load"])
        self.assertIsNone(first["watts"])
        self.advance()
        s = meter.sample()
        self.assertEqual(json.loads(json.dumps(s, allow_nan=False)), s)
        self.assertEqual(s["model"], "Test CPU")
        self.assertEqual(s["load"], 50)
        self.assertEqual(s["mhz"], 3500)
        self.assertEqual(len(s["cores"]), 1)
        core = s["cores"][0]
        self.assertEqual((core["id"], core["temp"], core["load"], core["mhz"]), (0, 68.5, 50, 3500))
        self.assertEqual([t["id"] for t in s["threads"]], [0, 8])
        for t in s["threads"]:
            for k in ("c0", "multiplier", "mod", "chip_mod", "vid"):
                self.assertIsNone(t[k])
        self.assertTrue(all(v is None for v in core["cstates"].values()))
        self.assertTrue(all(v is None for v in s["package_cstates"].values()))
        self.assertIsNone(s["limit_reasons"]["CORE"]["raw"])
        self.assertEqual((s["temp"], s["fan"], s["battery"]), (71, 3100, 55))
        self.assertIs(s["ac"], True)
        self.assertFalse(s["precise"])
        self.assertFalse(s["limits_available"])
        self.assertEqual(s["limits"], [])
        self.assertIsNone(s["watts"])

    def test_aperf_mperf_and_msr_energy_wrap(self):
        for cpu in (0, 8):
            self.registers[cpu, 0xCE] = 20 << 8
            self.registers[cpu, 0xE8] = 100
            self.registers[cpu, 0xE7] = 100
        self.registers[0, 0x606] = 14 << 8
        self.registers[0, 0x611] = (1 << 32) - 16384
        self.registers[0, 0x64F] = 1 << 26
        meter = tm.Telemetry()
        self.assertFalse(meter.sample()["precise"])
        self.advance()
        self.registers[0, 0xE8] += 2700000000
        self.registers[0, 0xE7] += 1500000000
        self.registers[8, 0xE8] += 500000000
        self.registers[8, 0xE7] += 500000000
        self.registers[0, 0x611] = 9 * 16384
        self.registers[8, 0x19C] = 1 << 12
        s = meter.sample()
        self.assertTrue(s["precise"])
        self.assertEqual(s["mhz"], 3200)
        self.assertEqual(s["cores"][0]["mhz"], 3200)
        self.assertEqual(s["watts"], 10)
        self.assertTrue(s["limits_available"])
        self.assertEqual(s["limits"], ["电流限制"])
        self.registers.clear()
        self.advance()
        s = meter.sample()
        self.assertFalse(s["precise"])
        self.assertIsNone(s["watts"])
        self.assertEqual(s["limits"], [])

    def test_powercap_uses_one_zone_per_package(self):
        zone = "/sys/class/powercap/intel-rapl:0"
        self.add(zone, name="package-0", energy_uj=99000000, max_energy_range_uj=100000000)
        self.add(zone + ":0", name="core", energy_uj=5000000)
        self.add("/sys/class/powercap/intel-rapl-mmio:0", name="package-0", energy_uj=1000)
        meter = tm.Telemetry()
        meter.sample()
        self.now += 0.5
        self.add(zone, energy_uj=3000000)
        self.assertEqual(meter.sample()["watts"], 8)
        self.now += 1
        self.add(zone, energy_uj=0)
        self.assertIsNone(meter.sample()["watts"])

    def test_current_status_only(self):
        self.assertEqual(tm._limits(0xAA82, 0xFFFF0000), [])
        self.assertEqual(tm._limits(0, 1 << 8), ["电气或其他限制"])
        self.assertEqual(tm._limits(0, 1), ["外部 PROCHOT 信号"])
        self.assertEqual(tm._limits(1 | (1 << 10), 0), ["处理器温度限制", "功耗限制"])
        self.assertEqual(
            tm._limits(0, 0xC82),
            [
                "处理器温度限制",
                "稳压器电流限制",
                "封装或平台功耗限制（PL1）",
                "封装或平台功耗限制（PL2/PL3）",
            ],
        )

    def test_unsupported_status_bits(self):
        self.add("/proc", cpuinfo="vendor_id: GenuineIntel\ncpu family: 6\nmodel: 1")
        self.registers[0, 0x19C] = 0x1400
        self.registers[0, 0x64F] = 0xFFFF
        self.assertEqual(tm.Telemetry().sample()["limits"], [])

    def test_status_clears_and_counters_restart(self):
        self.registers[0, 0x64F] = 1 << 10
        meter = tm.Telemetry()
        self.assertEqual(meter.sample()["limits"], ["封装或平台功耗限制（PL1）"])
        self.registers[0, 0x64F] = 1 << 26
        self.add("/proc", stat="cpu0 0 0 0 0")
        self.now += 1
        s = meter.sample()
        self.assertIsNone(s["load"])
        self.assertTrue(s["limits_available"])
        self.assertEqual(s["limits"], [])
        self.advance()
        self.assertEqual(meter.sample()["load"], 42.5)

    def test_thread_busy_time_and_shared_residency(self):
        for cpu in (0, 8):
            self.registers[cpu, 0xE7] = 100
            self.registers[cpu, 0xE8] = 200
        self.registers[0, 0xCE] = 20 << 8
        for addr in (0x10, 0x660, 0x3FC, 0x3FD, 0x3FE, 0x60D, 0x632):
            self.registers[0, addr] = 123
        meter = tm.Telemetry()
        first = meter.sample()
        self.assertIsNone(first["bclk"])
        self.assertIsNone(first["threads"][0]["c0"])
        self.assertIsNone(first["cores"][0]["cstates"]["C6"])
        self.advance()
        for addr, increment in (
            (0x10, 2000),
            (0x660, 100),
            (0x3FD, 200),
            (0x3FE, 50),
            (0x60D, 20),
            (0x632, 10),
        ):
            self.registers[0, addr] += increment * 1000000
        self.registers[0, 0xE7] += 1000000000
        self.registers[0, 0xE8] += 1500000000
        self.registers[8, 0xE7] += 500000000
        self.registers[8, 0xE8] += 500000000
        s = meter.sample()
        self.assertEqual([t["c0"] for t in s["threads"]], [50, 25])
        self.assertEqual([t["core"] for t in s["threads"]], [0, 0])
        self.assertEqual(s["cores"][0]["cstates"], dict(C1=5, C3=None, C6=10, C7=2.5))
        self.assertEqual(s["package_cstates"]["C2"], 1)
        self.assertEqual(s["package_cstates"]["C10"], 0.5)
        self.assertEqual(s["bclk"], 100)
        self.assertEqual(s["multiplier"], 26.667)
        self.registers[0, 0x10] = 0
        self.registers[0, 0xE7] = 0
        self.advance()
        s = meter.sample()
        self.assertIsNone(s["threads"][0]["c0"])
        self.assertIsNone(s["bclk"])
        self.assertIsNone(s["cores"][0]["cstates"]["C6"])

    def test_mperf_without_aperf(self):
        self.registers[0, 0xCE] = 20 << 8
        self.registers[0, 0xE7] = 7
        meter = tm.Telemetry()
        meter.sample()
        self.advance()
        self.registers[0, 0xE7] += 1000000000
        s = meter.sample()
        self.assertEqual(s["threads"][0]["c0"], 50)
        self.assertIsNone(s["threads"][1]["c0"])
        self.assertFalse(s["precise"])
        self.assertIsNone(s["multiplier"])

    def test_limit_domains_and_history(self):
        self.registers[0, 0x64F] = (1 << 26) | (1 << 12)
        self.registers[0, 0x6B0] = (1 << 23) | (1 << 12) | (1 << 13)
        self.registers[0, 0x6B1] = (1 << 28) | (1 << 12) | (1 << 11)
        meter = tm.Telemetry()
        s = meter.sample()
        r = s["limit_reasons"]
        self.assertEqual(r["CORE"]["logged"], ["封装或平台功耗限制（PL1）"])
        self.assertEqual(r["GPU"]["active"], ["核显频率低于目标频率"])
        self.assertEqual(r["GPU"]["logged"], ["稳压器电流限制"])
        self.assertEqual(r["RING"]["active"], ["封装或平台功耗限制（PL2/PL3）"])
        self.assertEqual(r["RING"]["logged"], [])
        self.assertEqual(r["RING"]["raw"], self.registers[0, 0x6B1])
        self.assertEqual(s["limits"], ["多核睿频上限"])
        self.registers[0, 0x6B0] = 0
        self.assertEqual(meter.sample()["limit_reasons"]["GPU"], dict(active=[], logged=[], raw=0))

    def test_thermal_vid_and_clock_modulation(self):
        self.registers[0, 0x198] = (9216 << 32) | (43 << 8)
        self.registers[0, 0x19A] = 0x1B
        self.registers[8, 0x19A] = 0
        self.registers[0, 0x1A2] = (100 << 16) | (5 << 24)
        self.registers[0, 0x19C] = (1 << 31) | (22 << 16)
        self.registers[0, 0x1B1] = (1 << 31) | (18 << 16)
        self.add("/sys/devices/system/cpu/cpu0/thermal_throttle", core_throttle_count=17)
        s = tm.Telemetry().sample()
        self.assertEqual((s["tjmax"], s["temp"], s["tcc"], s["dts"]), (100, 82, 95, 18))
        self.assertEqual(s["cores"][0]["temp"], 78)
        self.assertEqual(s["cores"][0]["throttle"]["count"], 17)
        self.assertEqual(s["threads"][0]["multiplier"], 43)
        self.assertEqual(s["threads"][1]["mod"], 100)
        self.assertEqual((s["vid"], s["mod"], s["chip_mod"]), (1.125, 68.75, None))
        self.assertEqual(s["limits"], [])
        self.assertIsNone(tm._performance(0, 0x10)["mod"])
        self.assertIsNone(tm._performance(0, 0)["vid"])

    def test_hwmon_tjmax_and_invalid_dts(self):
        self.add("/sys/class/hwmon/hwmon0", temp1_crit=100000)
        self.registers[0, 0x19C] = 4 << 16
        s = tm.Telemetry().sample()
        self.assertEqual(s["cores"][0]["dts"], 31.5)
        self.assertEqual(s["dts"], 29)
        self.assertIsNone(s["tcc"])

    def test_power_domains_and_limits(self):
        zone = "/sys/class/powercap/intel-rapl:0"
        self.add(
            zone,
            name="package-0",
            energy_uj=1000,
            constraint_0_name="long_term",
            constraint_0_power_limit_uw=45000000,
            constraint_0_time_window_us=28000000,
        )
        self.add(zone + ":0", name="core", energy_uj=2000)
        self.add(zone + ":1", name="uncore", energy_uj=3000)
        self.add("/sys/class/powercap/intel-rapl:1", name="psys", energy_uj=0)
        meter = tm.Telemetry()
        meter.sample()
        self.advance()
        self.add(zone, energy_uj=10001000)
        self.add(zone + ":0", energy_uj=8002000)
        self.add(zone + ":1", energy_uj=1003000)
        self.add("/sys/class/powercap/intel-rapl:1", energy_uj=35000000)
        s = meter.sample()
        self.assertEqual(s["power"], dict(package=10, core=8, uncore=1, psys=35, dram=None))
        self.assertEqual(s["watts"], 10)
        self.assertEqual(s["power_limits"][0]["watts"], 45)
        self.assertEqual(s["power_limits"][0]["seconds"], 28)
        self.assertEqual(s["limits"], [])

    def test_no_sensors(self):
        self.files.clear()
        s = tm.Telemetry().sample()
        for field in ("model", "load", "mhz", "temp", "watts", "fan", "ac", "battery"):
            self.assertIsNone(s[field])
        self.assertEqual(s["cores"], [])
        self.assertFalse(s["precise"])
        self.assertEqual(s["limits"], [])

    def test_separate_packages(self):
        self.add("/sys/devices/system/cpu/cpu8/topology", physical_package_id=1)
        self.add(
            "/sys/class/hwmon/hwmon2",
            name="coretemp",
            temp1_label="Package id 1",
            temp1_input=78000,
            temp2_label="Core 0",
            temp2_input=77000,
        )
        s = tm.Telemetry().sample()
        self.assertEqual(s["temp"], 78)
        self.assertEqual([(c["id"], c["temp"]) for c in s["cores"]], [("0:0", 68.5), ("1:0", 77)])

    def test_missing_and_invalid_inputs(self):
        self.add("/sys/class/power_supply/AC", online=0)
        self.add("/sys/class/power_supply/BAT0", capacity=0)
        self.add("/sys/class/hwmon/hwmon1", fan2_input="unavailable")
        self.add("/proc", stat="cpu0 1 0 0 99\ncpu8 bad 0 0 3")
        meter = tm.Telemetry()
        meter.sample()
        self.add("/proc", stat="cpu0 1 0 0 199")
        s = meter.sample()
        self.assertIs(s["ac"], False)
        self.assertEqual(s["battery"], 0)
        self.assertIsNone(s["fan"])
        self.assertEqual(s["load"], 0)
        self.assertIsNone(s["mhz"])


if __name__ == "__main__":
    unittest.main()
