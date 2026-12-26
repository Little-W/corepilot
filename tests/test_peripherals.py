"""在内存中模拟 sysfs 设备和 NVIDIA 查询结果。"""

import json
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

import peripherals as per


class PeripheralTests(unittest.TestCase):
    def setUp(self):
        self.files = {}
        self.links = {}
        self.reads = []
        self.now = 10.0
        self.sampler = per.Peripherals()

        def read(path, **kwargs):
            self.reads.append(path)
            if path not in self.files:
                raise FileNotFoundError(path)
            if self.files[path] is None:
                raise PermissionError(path)
            return str(self.files[path])

        def glob(root, pattern):
            return {
                p for f in self.files for p in (f, *f.parents) if p.parent == root and p.match(pattern)
            }

        def readlink(path):
            if path not in self.links:
                raise OSError
            return self.links[path]

        self.enterContext(patch.object(Path, "read_text", read))
        self.enterContext(patch.object(Path, "glob", glob))
        self.enterContext(patch.object(Path, "resolve", lambda p: self.links.get(p, p)))
        self.enterContext(patch.object(Path, "readlink", readlink))
        self.enterContext(patch.object(per, "_model", lambda vendor, device: device))
        self.enterContext(patch.object(per, "time")).monotonic.side_effect = lambda: self.now
        self.run_command = self.enterContext(patch.object(per.subprocess, "run"))
        self.run_command.return_value.stdout = ""

    def add(self, path, **values):
        path = Path(path)
        self.files.update({path / name: value for name, value in values.items()})
        return path

    def device(self, vendor, driver, state="active", pci="0000:01:00.0"):
        dev = self.add(
            "/sys/bus/pci/devices/" + pci,
            vendor=vendor,
            device="0x1234",
            **{"class": "0x030000", "power/runtime_status": state},
        )
        self.links[dev / "driver"] = Path("/sys/bus/pci/drivers") / driver
        return dev

    def hwmon(self, dev, **values):
        hw = self.add("/sys/class/hwmon/hwmon1", **values)
        self.links[hw] = Path("/sys/devices") / dev.name / "hwmon/hwmon1"
        return hw

    def test_empty_system(self):
        data = self.sampler.sample()
        self.assertEqual(set(data), {"ac", "battery", "batteries", "cpu", "fans", "gpus"})
        self.assertIsNone(data["ac"])
        self.assertIsNone(data["battery"])
        self.assertIsNone(data["cpu"]["turbo"])
        self.assertEqual(data["gpus"], [])
        self.assertEqual(data["fans"], [])
        self.run_command.assert_not_called()
        json.dumps(data, allow_nan=False)

    def test_generic_display_controller(self):
        self.device("0x1af4", "virtio-pci")
        with patch.object(per.pci_names, "lookup", return_value={"vendor": "Virtio"}):
            gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["vendor"], "Virtio")
        self.assertEqual(gpu["driver"], "virtio-pci")
        self.assertIsNone(gpu["temp"])
        self.run_command.assert_not_called()

    def test_sleeping_device_has_no_sensor_or_driver_queries(self):
        for vendor, driver in (("0x10de", "nvidia"), ("0x1002", "amdgpu"), ("0x8086", "xe")):
            with self.subTest(driver=driver):
                dev = self.device(vendor, driver, "suspended")
                hw = self.hwmon(dev, temp1_input=66000, fan1_input=1100)
                self.reads.clear()
                result = self.sampler.sample()
                gpu = result["gpus"][0]
                self.assertEqual(gpu["state"], "suspended")
                self.assertIsNone(gpu["temp"])
                self.assertEqual(result["fans"], [])
                self.assertFalse(any(hw in p.parents for p in self.reads))
                self.assertTrue(
                    all(
                        str(p.relative_to(dev)) in {"class", "vendor", "device", "power/runtime_status"}
                        for p in self.reads
                        if dev in p.parents
                    )
                )
        self.run_command.assert_not_called()

    def test_unknown_or_transitioning_device_blocks_nvidia_enumeration(self):
        self.device("0x10de", "nvidia")
        for state in ("suspending", "suspended", "resuming", None):
            self.device("0x10de", "nvidia", state, pci="0000:02:00.0")
            result = self.sampler.sample()
            self.assertEqual(len(result["gpus"]), 2)
            self.assertEqual(result["gpus"][1]["state"], state or "unknown")
        self.run_command.assert_not_called()

    def test_device_suspends_between_enumeration_and_query(self):
        dev = self.device("0x10de", "nvidia")
        read = per._text
        statuses = iter(["active", "active", "suspended"])

        def transition(path):
            if path == dev / "power/runtime_status":
                return next(statuses)
            return read(path)

        with patch.object(per, "_text", transition):
            gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["state"], "suspended")
        self.run_command.assert_not_called()

    def test_resume_starts_new_counter_interval(self):
        dev = self.device("0x8086", "i915")
        hw = self.hwmon(dev, energy1_input=1000000)
        self.sampler.sample()
        self.add(dev / "power", runtime_status="suspended")
        self.now += 1
        self.sampler.sample()
        self.add(dev / "power", runtime_status="active")
        self.add(hw, energy1_input=3000000)
        self.now += 1
        self.assertIsNone(self.sampler.sample()["gpus"][0]["watts"])

    def test_nvidia_csv_by_bus_id(self):
        self.device("0x10de", "nvidia")
        self.run_command.return_value.stdout = (
            "00000000:03:00.0, another, 87, 95, 900, 80, 1, 2, 22, 10, 3, P1, 80, 90, 100\n"
            '00000000:01:00.0, "NVIDIA, test", 51, 0, 320, 405, 128, 6144, 12.5, [N/A], 7, P8, '
            "105.25, 115, 130\n"
        )
        gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["name"], "NVIDIA, test")
        for key, expected in dict(
            temp=51,
            load=0,
            mhz=320,
            memory_mhz=405,
            memory_used=128,
            memory_total=6144,
            watts=12.5,
            power_limit_enforced=105.25,
            power_limit_default=115,
            power_limit_max=130,
            fan_pct=None,
            memory_load=7,
            pstate="P8",
        ).items():
            self.assertEqual(gpu[key], expected)
        self.run_command.assert_called_once()
        query = self.run_command.call_args.args[0][1]
        self.assertTrue(
            query.endswith(
                "pstate,enforced.power.limit,power.default_limit,power.max_limit,clocks_throttle_reasons.active"
            )
        )
        self.assertLessEqual(self.run_command.call_args.kwargs["timeout"], 1)
        self.assertNotIn("shell", self.run_command.call_args.kwargs)

    def test_nvidia_clock_reasons_are_sampled_per_gpu(self):
        self.device("0x10de", "nvidia")
        self.device("0x10de", "nvidia", pci="0000:02:00.0")
        self.run_command.return_value.stdout = (
            "00000000:01:00.0, A, 51, 0, 320, 405, 128, 6144, 12.5, [N/A], 7, P8, 105, 115, 130, 0x65\n"
            "00000000:02:00.0, B, 40, 5, 800, 100, 0, 1024, 0, 0, 0, P5, 0, [N/A], 120, [N/A]\n"
        )
        first, second = self.sampler.sample()["gpus"]
        self.assertEqual(first["clock_reasons"], 0x65)
        self.assertEqual(
            per.nvidia_clock_reasons(first["clock_reasons"]),
            ["idle", "power", "temperature", "hardware_temperature"],
        )
        self.assertIsNone(second["clock_reasons"])
        self.assertEqual(per.nvidia_clock_reasons(0x804), ["power", "0x800"])
        self.assertEqual(per.nvidia_clock_reasons(0x600), ["board", "reliability"])

    def test_smi_partial_limits_are_per_device_and_not_cached(self):
        self.device("0x10de", "nvidia")
        other = self.device("0x10de", "nvidia", pci="0000:02:00.0")
        self.run_command.return_value.stdout = (
            "00000000:02:00.0, B, 40, 5, 800, 100, 0, 1024, 0, 0, 0, P5, 0, [N/A], 120\n"
            "00000000:01:00.0, A, 60, 3, 400, 200, 0, 2048, 17, 0, 0, P2, nan, 90, -1\n"
        )
        first, second = self.sampler.sample()["gpus"]
        self.assertIsNone(first["power_limit_enforced"])
        self.assertEqual(first["power_limit_default"], 90)
        self.assertIsNone(first["power_limit_max"])
        self.assertEqual(second["power_limit_enforced"], 0)
        self.assertIsNone(second["power_limit_default"])
        self.assertEqual(second["power_limit_max"], 120)
        self.add(other / "power", runtime_status="suspended")
        first, second = self.sampler.sample()["gpus"]
        self.assertIsNone(first["power_limit_default"])
        self.assertIsNone(second["power_limit_max"])
        self.run_command.assert_called_once()

    def test_smi_legacy_fallback_and_later_recheck(self):
        self.device("0x10de", "nvidia")
        row = "00000000:01:00.0, GPU, 46, 5, 800, 100, 0, 1024, 8.2, 0, 7, P5"
        legacy = subprocess.CompletedProcess([], 0, row)
        self.run_command.side_effect = [
            subprocess.CalledProcessError(2, "nvidia-smi"),
            subprocess.CalledProcessError(2, "nvidia-smi"),
            subprocess.CalledProcessError(2, "nvidia-smi"),
            legacy,
            legacy,
            subprocess.CompletedProcess([], 0, row + ", 100, 115, 130, 0x1"),
        ]
        for _ in range(2):
            gpu = self.sampler.sample()["gpus"][0]
            self.assertEqual(gpu["pstate"], "P5")
            self.assertEqual(gpu["watts"], 8.2)
            self.assertEqual(gpu["memory_load"], 7)
            self.assertIsNone(gpu["power_limit_enforced"])
        self.now += 301
        self.assertEqual(self.sampler.sample()["gpus"][0]["power_limit_enforced"], 100)
        extended, _, _, fallback, repeated, retried = [
            c.args[0][1] for c in self.run_command.call_args_list
        ]
        self.assertEqual(extended, retried)
        self.assertEqual(fallback, repeated)
        self.assertEqual(fallback, extended.split(",enforced.power.limit")[0])
        self.assertTrue(fallback.endswith("utilization.memory,pstate"))

    def test_optional_power_and_clock_queries_fallback_independently(self):
        self.device("0x10de", "nvidia")
        row = "00000000:01:00.0, GPU, 46, 5, 800, 100, 0, 1024, 8.2, 0, 7, P5"
        error = subprocess.CalledProcessError(2, "nvidia-smi")
        self.run_command.side_effect = [
            error,
            subprocess.CompletedProcess([], 0, row + ", 100, 115, 130"),
        ]
        gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["power_limit_enforced"], 100)
        self.assertIsNone(gpu["clock_reasons"])
        self.assertGreater(self.sampler._reasons_retry, self.now)
        self.assertEqual(self.sampler._limits_retry, 0)

        self.sampler = per.Peripherals()
        self.run_command.side_effect = [error, error, subprocess.CompletedProcess([], 0, row + ", 0x4")]
        gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["clock_reasons"], 4)
        self.assertIsNone(gpu["power_limit_enforced"])
        self.assertGreater(self.sampler._limits_retry, self.now)
        self.assertEqual(self.sampler._reasons_retry, 0)

    def test_smi_rechecks_all_devices_before_legacy_fallback(self):
        dev = self.device("0x10de", "nvidia")
        self.hwmon(dev, temp1_input=55000)
        other = self.device("0x10de", "nvidia", pci="0000:02:00.0")

        def reject(*args, **kwargs):
            self.add(other / "power", runtime_status="suspending")
            raise subprocess.CalledProcessError(2, "nvidia-smi")

        self.run_command.side_effect = reject
        first, second = self.sampler.sample()["gpus"]
        self.assertEqual(first["temp"], 55)
        self.assertEqual(second["state"], "suspending")
        self.run_command.assert_called_once()

    def test_smi_timeout_and_retry(self):
        dev = self.device("0x10de", "nvidia")
        self.hwmon(dev, temp1_input=55000)
        self.run_command.side_effect = subprocess.TimeoutExpired("nvidia-smi", 1)
        self.assertEqual(self.sampler.sample()["gpus"][0]["temp"], 55)
        self.sampler.sample()
        self.run_command.assert_called_once()
        self.now += 16
        self.run_command.side_effect = FileNotFoundError()
        self.assertIsNone(self.sampler.sample()["gpus"][0]["load"])
        self.assertEqual(self.run_command.call_count, 2)

    def test_amd_units_and_active_clock(self):
        dev = self.device("0x1002", "amdgpu")
        self.add(
            dev,
            gpu_busy_percent=77,
            mem_busy_percent=22,
            mem_info_vram_used=3 * 1024**3,
            mem_info_vram_total=8 * 1024**3,
            pp_dpm_mclk="0: 32Mhz\n1: 1200Mhz *",
        )
        self.hwmon(
            dev,
            temp1_input=62500,
            freq1_input=1550000000,
            power1_average=38250000,
            name="amdgpu",
            fan1_input=0,
        )
        data = self.sampler.sample()
        gpu = data["gpus"][0]
        for key, value in dict(
            vendor="AMD",
            temp=62.5,
            load=77,
            memory_load=22,
            mhz=1550,
            memory_mhz=1200,
            memory_total=8192,
            memory_used=3072,
            watts=38.25,
        ).items():
            self.assertEqual(gpu[key], value)
        self.assertEqual(data["fans"][0]["rpm"], 0)
        self.run_command.assert_not_called()

    def test_intel_frequency_residency_and_energy(self):
        dev = self.device("0x8086", "i915")
        card = self.add(dev / "drm/card2", gt_act_freq_mhz=600)
        gt = self.add(card / "gt/gt0", rc6_enable=1, rc6_residency_ms=1234)
        hw = self.hwmon(dev, energy1_input=3000000)
        gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["mhz"], 600)
        self.assertIsNone(gpu["active_pct"])
        self.assertIsNone(gpu["watts"])
        self.add(gt, rc6_residency_ms=2734)
        self.add(hw, energy1_input=12000000)
        self.now += 2
        gpu = self.sampler.sample()["gpus"][0]
        self.assertEqual(gpu["active_pct"], 25)
        self.assertIsNone(gpu["load"])
        self.assertEqual(gpu["watts"], 4.5)
        self.add(hw, energy1_input=0)
        self.now += 1
        self.assertIsNone(self.sampler.sample()["gpus"][0]["watts"])

    def test_xe_frequency(self):
        dev = self.device("0x8086", "xe")
        self.add(dev / "tile0/gt0/freq0", act_freq=1150)
        self.assertEqual(self.sampler.sample()["gpus"][0]["mhz"], 1150)

    def test_battery_energy_discharge(self):
        self.add(
            "/sys/class/power_supply/BAT0",
            type="Battery",
            status="Discharging",
            energy_now=24000000,
            energy_full=48000000,
            energy_full_design=60000000,
            voltage_now=12000000,
            power_now=12000000,
            cycle_count=211,
        )
        self.add("/sys/class/power_supply/AC", type="Mains", online=0)
        result = self.sampler.sample()
        self.assertIs(result["ac"], False)
        bat = result["battery"]
        for key, expected in dict(
            percent=50,
            wear=20,
            health=80,
            seconds=7200,
            volts=12,
            amps=1,
            watts=12,
            wh=24,
            full_wh=48,
            design_wh=60,
            cycles=211,
        ).items():
            self.assertEqual(bat[key], expected)

    def test_charge_conversion_and_system_supplies(self):
        self.add(
            "/sys/class/power_supply/BAT1",
            type="Battery",
            status="Charging",
            capacity=30,
            charge_now=1500000,
            charge_full=4500000,
            charge_full_design=5000000,
            current_now=-2000000,
            voltage_now=12000000,
            voltage_min_design=11000000,
            charge_control_end_threshold=90,
        )
        self.add("/sys/class/power_supply/BAT0", type="Battery", present=0)
        self.add("/sys/class/power_supply/input", type="Battery", scope="Device")
        self.add("/sys/class/power_supply/AC", type="Mains", online=0)
        self.add("/sys/class/power_supply/usb", type="USB_C", online=1)
        data = self.sampler.sample()
        self.assertTrue(data["ac"])
        self.assertEqual(len(data["batteries"]), 1)
        bat = data["battery"]
        for key, expected in dict(
            name="BAT1",
            percent=30,
            wear=10,
            health=90,
            seconds=5400,
            amps=2,
            watts=24,
            wh=16.5,
            full_wh=49.5,
            design_wh=55,
            charge_end=90,
        ).items():
            self.assertEqual(bat[key], expected)

    def test_multiple_batteries_and_kernel_time_estimate(self):
        self.add(
            "/sys/class/power_supply/BAT1",
            type="Battery",
            status="Full",
            current_now=0,
            voltage_now=None,
            capacity="invalid",
        )
        self.add(
            "/sys/class/power_supply/BAT0",
            type="Battery",
            status="Charging",
            time_to_full_now=1200,
            power_now=0,
            energy_full_design=0,
        )
        data = self.sampler.sample()
        self.assertEqual(len(data["batteries"]), 2)
        self.assertEqual(data["battery"]["seconds"], 1200)
        self.assertIsNone(data["battery"]["wear"])
        self.assertIsNone(data["batteries"][1]["seconds"])
        self.assertIsNone(data["batteries"][1]["percent"])
        json.dumps(data, allow_nan=False)

    def test_fans_and_duplicate_dell_channels(self):
        self.add(
            "/sys/class/hwmon/hwmon0",
            name="alienware_wmi",
            fan1_label="CPU Fan",
            fan1_input=3100,
            fan1_max=4400,
            fan2_label="GPU Fan",
            fan2_input=0,
        )
        self.add(
            "/sys/class/hwmon/hwmon1", name="dell_smm", fan1_input=3100, fan2_input=0, fan3_input=1950
        )
        self.add("/sys/class/hwmon/hwmon2", name="case", fan1_input=750, fan2_input=-1)
        data = self.sampler.sample()
        self.assertEqual([f["rpm"] for f in data["fans"]], [3100, 0, 1950, 750])
        self.assertEqual(
            data["fans"][0], dict(name="CPU Fan", rpm=3100, max_rpm=4400, source="alienware_wmi")
        )

    def test_cpu_power_policies(self):
        cpu = Path("/sys/devices/system/cpu")
        self.add(cpu / "intel_pstate", no_turbo=1)
        self.add(
            cpu / "cpufreq/policy0",
            scaling_driver="intel_pstate",
            scaling_governor="powersave",
            energy_performance_preference="balance_power",
            scaling_min_freq=800000,
            scaling_max_freq=4600000,
            scaling_available_governors="powersave performance",
            energy_performance_available_preferences="performance balance_power",
        )
        self.add(cpu / "cpufreq/policy1", scaling_min_freq=400000, scaling_max_freq=3600000)
        self.add(
            "/sys/firmware/acpi",
            platform_profile="balanced",
            platform_profile_choices="quiet balanced performance",
        )
        cpu = self.sampler.sample()["cpu"]
        self.assertFalse(cpu["turbo"])
        self.assertEqual((cpu["min_mhz"], cpu["max_mhz"]), (400, 4600))
        self.assertEqual(cpu["governor"], "powersave")
        self.assertEqual(cpu["epp"], "balance_power")
        self.assertEqual(cpu["platform_profile"], "balanced")
        self.assertEqual(cpu["platform_profiles"], ["quiet", "balanced", "performance"])
        self.assertIn("performance", cpu["governors"])


if __name__ == "__main__":
    unittest.main()
