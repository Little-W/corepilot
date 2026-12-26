# SPDX-License-Identifier: GPL-3.0-only
"""用合成的设备资料检查参数显示与复制文本，无需初始化图形环境。"""

import unittest
from copy import deepcopy
from unittest.mock import patch

import gtk_specs as specs


class SpecsTests(unittest.TestCase):
    def check_page(self, page, *parts):
        """核对页面中实际显示的数值均可复制，不限制分组标题。"""
        self.assertIsInstance(page, specs.Page)
        text = page.text()
        self.assertTrue(page.title)
        self.assertTrue(text.startswith(page.title))
        self.assertNotIn("None", text)
        lines = text.splitlines()
        expected = [f"{k}\t{v}" for k, v in page.metrics if v is not None and v != ""]
        for title, rows in page.sections:
            self.assertIn(title, lines)
            self.assertTrue(rows)
            for key, value in rows:
                self.assertIsInstance(value, str)
                self.assertTrue(value.strip())
                self.assertEqual(value, value.rstrip())
                expected.append(f"{key}\t{value}")
        self.assertEqual([line for line in lines if "\t" in line], expected)
        for part in parts:
            self.assertIn(part, text)
        return text

    def test_copy_preserves_zero_order_and_unabridged_plain_text(self):
        model = "处理器 <A&B> " + "性能与能效" * 120 + " 末尾"
        page = specs.Page("设备", "概览", (("空读数", None), ("利用率", "0.0%")))
        page.add("空分组", ("未知", None), ("没有名称", ""))
        page.add("主板", ("编号", 0), ("型号", model))
        page.add("显卡", ("编号", 1), ("型号", "独立显卡"))
        text = self.check_page(page, model, "编号\t0", "利用率\t0.0%")
        self.assertNotIn("空分组", text)
        self.assertNotIn("空读数", text)
        self.assertEqual(
            [line for line in text.splitlines() if "\t" in line],
            ["利用率\t0.0%", "编号\t0", "型号\t" + model, "编号\t1", "型号\t独立显卡"],
        )
        self.assertEqual(page.text(), text)

    def test_numeric_helpers_distinguish_zero_and_missing(self):
        self.assertIsNone(specs.size(None))
        self.assertIsNone(specs.mib(None))
        self.assertIsNone(specs.unit(None, " MHz"))
        self.assertIsNone(specs.yes(None))
        self.assertEqual(specs.yes(False), "已关闭")
        self.assertEqual(specs.yes(True), "已启用")
        self.assertEqual(specs.join(None, 0, ""), "0")
        self.assertEqual(specs.ids([8, 0, 1, 8, 3, 7, 2]), "0–3, 7–8")
        self.assertEqual(specs.ids(None), "")
        for value, expected in (
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1 KiB"),
            (1536, "1.5 KiB"),
            (2**40, "1 TiB"),
            (2**50, "1 PiB"),
        ):
            with self.subTest(value=value):
                self.assertEqual(specs.size(value), expected)
        self.assertEqual(specs.mib(1536), "1.5 GiB")

    def test_missing_hardware_reports_do_not_invent_measurements(self):
        pages = (
            specs.processor({}, {}, {}),
            specs.caches({}),
            specs.mainboard({}, {}),
            specs.memory({}, None, {}),
            specs.graphics({}),
            specs.operating({}, {}),
        )
        for page in pages:
            with self.subTest(page=page.title):
                text = self.check_page(page)
                self.assertNotIn("0 MHz", text)
                self.assertNotIn("0 B", text)
                self.assertNotIn("0.0%", text)
                self.assertNotIn("已关闭", text)

    def test_thread_selection_matches_cpu_id_not_list_position(self):
        cpu = dict(
            arch="x86_64",
            packages=2,
            cores=3,
            threads=5,
            online_cores=2,
            groups=[{"id": 0}, {"id": 1}],
            online=[0, 1, 8, 9],
            offline=[12],
            topology=[
                dict(cpu=8, package=1, core=4, node=3, siblings=[9, 8]),
                dict(cpu=12, package=1, core=7, node=3, siblings=[12]),
                dict(cpu=0, package=0, core=0, node=0, die=0, cluster=0, siblings=[1, 0]),
            ],
        )
        group = dict(
            model="Intel(R)  Core(TM) Example @ 2.30GHz",
            arch="x86_64",
            core_type="P",
            online=[0, 1],
            cores=1,
            threads=2,
        )
        sample = dict(
            precise=True,
            mhz=2570,
            load=41,
            temp=64,
            vid=1.125,
            watts=0,
            threads=[
                dict(id=8, mhz=4100, load=82.5, temp=75, vid=1.25, multiplier=41),
                dict(id=0, mhz=0, load=0, temp=0, vid=0, multiplier=0, c0=0, dts=0),
            ],
        )
        before = deepcopy((cpu, group, sample))
        overall = specs.processor(cpu, group, sample)
        self.assertEqual(overall.title, "Intel Core Example")
        self.check_page(overall, group["model"], "性能核心", "2570 MHz", "41.0%", "1.125 V")
        zero = specs.processor(cpu, group, sample, thread=0)
        self.assertEqual([v for _, v in zero.metrics], ["0 MHz", "0.0%", "0 °C", "0.000 V"])
        text = self.check_page(zero, "0 号封装", "0 号核心", "0–1", "0.00 W", "0.00 ×")
        self.assertGreaterEqual(text.count("\t0\n"), 3)
        self.assertNotIn("2570 MHz", text)
        other = specs.processor(cpu, dict(group, core_type="E", online=[8, 9]), sample, thread=8)
        text = self.check_page(other, "能效核心", "1 号封装", "4 号核心", "8–9", "4100 MHz", "82.5%")
        self.assertNotIn("2570 MHz", text)
        offline = specs.processor(cpu, group, sample, thread=12)
        self.check_page(offline, "7 号核心")
        self.assertFalse(any(v is not None for _, v in offline.metrics))
        self.assertEqual((cpu, group, sample), before)

    def test_low_power_core_type_and_library_purpose_agree(self):
        for group in ({"core_type": "LP"}, {"purpose": "low-power efficiency"}):
            with self.subTest(group=group):
                page = specs.processor({"arch": "x86_64"}, group, {})
                self.check_page(page, "低功耗能效核心")

    def test_x86_identity_microcodes_and_instruction_sets(self):
        chip = dict(
            vendor="Intel",
            vendor_id="GenuineIntel",
            arch="x86_64",
            codename="Tiger Lake-H",
            process="10SF",
            family=6,
            model_id=141,
            stepping=0,
            package_type="FCBGA1787",
            min_mhz=800,
            max_mhz=4600,
            microcodes=["0x41", "0x42"],
            address_sizes="39 bits physical, 48 bits virtual",
            instructions={"SIMD": ["pni", "sse4_1", "sse4_2"], "虚拟化": ["vmx"]},
            extra_flags={"3": ["avx512_test"]},
        )
        page = specs.processor({}, chip, {"model": "备用型号", "bclk": 99.75})
        self.assertEqual(page.title, "备用型号")
        self.check_page(
            page,
            "GenuineIntel",
            "Tiger Lake-H",
            "10 nm SuperFin",
            "FCBGA1787",
            "0x8D",
            "0x41",
            "0x42",
            "39 位物理地址",
            "48 位虚拟地址",
            "99.75 MHz",
            "SSE3",
            "SSE4.1",
            "SSE4.2",
            "VT-x",
            "avx512_test",
        )
        amd = dict(arch="amd64", vendor="AMD", family=25, model_id=97, process="5", flags=["svm", "lm"])
        self.check_page(specs.processor({}, amd, {}), "AMD-V", "x86-64", "0x19", "0x61", "5 nm")

    def test_arm_and_riscv_identity_and_long_extensions(self):
        arm = dict(
            arch="aarch64",
            vendor="ARM",
            vendor_id="0x41",
            model_id=0xD0B,
            variant=0,
            revision=0,
            arm_arch="8",
            process_nm=7,
            flags=["asimd", "sve"],
        )
        text = self.check_page(specs.processor({}, arm, {}), "aarch64", "0xD0B", "7 nm", "ASIMD", "SVE")
        self.assertNotIn("x86", text)
        flags = [f"zext{i:03d}" for i in range(300)]
        page = specs.processor({"arch": "riscv64"}, {"flags": flags}, {})
        text = self.check_page(page, "riscv64", "ZEXT000", "ZEXT299")
        self.assertEqual(text.count("ZEXT"), len(flags))

    def test_cache_geometry_sharing_and_incomplete_topology(self):
        entries = [
            dict(
                level=1,
                type="Data",
                size_bytes=32768,
                instances=2,
                total_bytes=65536,
                ways=8,
                line_bytes=64,
                sets=64,
                shared_cpus=[[1, 0], [4, 5]],
                write_policy="WriteBack",
                allocation_policy="ReadWriteAllocate",
            ),
            dict(level=1, type="Instruction", size_bytes=16384, total_bytes=32768, instances=2),
            dict(level=2, type="Unified", size_bytes=524288, total_bytes=1048576),
            dict(level=3, type="Unified", total_bytes=16 << 20),
            dict(
                level=4,
                type="Unified",
                size_bytes=128 << 20,
                total_bytes=None,
                instances=None,
                shared_cpus=[[0, 4]],
                sharing_complete=False,
            ),
        ]
        page = specs.caches({"caches": entries})
        self.check_page(
            page,
            "数据",
            "指令",
            "统一",
            "32 KiB",
            "64 KiB",
            "8 路",
            "64 B",
            "写回",
            "读写分配",
            "0–1",
            "4–5",
            "128 MiB",
            "0, 4",
        )
        self.assertEqual(
            [value for _, value in page.metrics][:4], ["64 KiB", "32 KiB", "1 MiB", "16 MiB"]
        )
        self.assertEqual(len(page.sections), len(entries))

    def test_mainboard_bios_chipsets_and_multiple_sockets(self):
        data = dict(
            system=dict(product="G15 5511", vendor="Dell", family="G Series"),
            board=dict(name="0YC2KJ", type="Motherboard"),
            chassis=dict(type="Notebook"),
            bios=dict(uefi=True, secure_boot=False, version="1.29.0", smbios="3.4", rom_mib=32),
            chipsets=[
                dict(role="host_bridge", vendor_id="8086", device_id="9a36", model="Host A"),
                dict(role="smbus", vendor_id="8086", device_id="43a3", revision="00"),
            ],
            processors=[
                dict(socket="CPU0", status="Enabled", current_mhz=2300, threads=16),
                dict(socket="CPU1", status="Empty", enabled_cores=0),
            ],
        )
        page = specs.mainboard(data, {"boot": "Legacy"})
        text = self.check_page(
            page,
            "G15 5511",
            "0YC2KJ",
            "笔记本电脑",
            "1.29.0",
            "32 MiB",
            "UEFI",
            "已关闭",
            "8086:9a36",
            "8086:43a3",
            "CPU0",
            "CPU1",
            "2300 MHz",
            "空置",
            "\t0",
        )
        self.assertNotIn("Legacy", text)

    def test_device_tree_and_boot_fallback(self):
        board = dict(board={"name": "开发板 A"}, system={"compatible": ["arm,board-a", "arm,soc"]})
        page = specs.mainboard(board, {"boot": "U-Boot"})
        text = self.check_page(page, "开发板 A", "arm,board-a", "arm,soc", "U-Boot")
        self.assertNotIn("已关闭", text)

    def test_memory_selection_separates_physical_modules_and_system_usage(self):
        part = "DDR4-" + "长型号" * 80
        dimm = dict(
            slot="DIMM A",
            bank="BANK 0",
            present=True,
            source="dmi",
            mib=8192,
            manufacturer_name="Micron",
            manufacturer="802C",
            part_number=part,
            type="DDR4",
            detail=["Synchronous"],
            operating_mode="Volatile memory",
            rated_mt=3200,
            mt=2933,
            mv=1200,
            rank=2,
            width=64,
            total_width=72,
        )
        empty = dict(slot="DIMM B", present=False, source="udev")
        array = dict(
            slots=2, location="System Board", use="System Memory", max_mib=65536, ecc="Single-bit ECC"
        )
        data = dict(total_mib=8192, modules=[dimm, empty], arrays=[array])
        usage = dict(total=7 << 30, used=0, available=7 << 30)
        page = specs.memory(data, dimm, usage)
        self.check_page(
            page,
            "DIMM A",
            "BANK 0",
            "Micron",
            "802C",
            part,
            "同步",
            "易失性内存",
            "3200 MT/s",
            "2933 MT/s",
            "1466.5 MHz",
            "1200 mV",
            "72 位",
            "SMBIOS",
            "64 GiB",
            "单比特 ECC",
        )
        self.assertEqual([v for _, v in page.metrics], ["8 GiB", "7 GiB", "0 B", "7 GiB"])
        vacant = self.check_page(specs.memory(data, empty, usage), "DIMM B", "空置", "udev")
        self.assertNotIn(part, vacant)
        self.assertNotIn("2933 MT/s", vacant)

    def test_slot_name_alone_does_not_establish_presence(self):
        unknown = dict(slot="DIMM A", source="udev")
        occupied = dict(slot="DIMM B", mib=4096, source="udev")
        data = dict(modules=[unknown, occupied])
        page = specs.memory(data, unknown, {})
        self.check_page(page, "DIMM A", "未知")
        self.assertIn("1 条", page.subtitle)
        self.assertNotIn("已安装", [value for _, rows in page.sections for _, value in rows])
        self.check_page(specs.memory(data, occupied, {}), "DIMM B", "\t已安装", "4 GiB")

    def test_memory_timings_distinguish_controller_readings_and_bios_settings(self):
        data = {
            "memory_timing": {
                "source": "intel_memory_controller",
                "channels": [
                    {
                        "controller": 0,
                        "channel": 0,
                        "tcl": 22,
                        "trcd": 22,
                        "trp": 22,
                        "tras": 52,
                        "tcwl": 20,
                    },
                    {
                        "controller": 1,
                        "channel": 0,
                        "tcl": 20,
                        "trcd": 21,
                        "trp": 21,
                        "tras": 48,
                        "tcwl": 18,
                    },
                ],
            },
            "firmware_memory": {
                "status": "matched",
                "values": {"tcl": 22, "trcd_rp": 22, "tras": 52, "tcwl": 0},
            },
        }
        text = self.check_page(
            specs.memory(data, {}, {}),
            "内存控制器",
            "22-22-22-52",
            "20-21-21-48",
            "BIOS 保存的时序",
            "tCWL\t自动",
        )
        self.assertIn("tCWL\t20", text)
        unavailable = self.check_page(specs.memory({}, {}, {}), "运行时序", "当前无法读取")
        self.assertNotIn("BIOS 保存的时序", unavailable)

        import i18n

        with patch.object(i18n, "_language", "en"):
            text = specs.memory(data, {}, {}).text()
            self.assertIn("Current timings", text)
            self.assertIn("Intel memory controller", text)
            self.assertIn("Timings saved in BIOS", text)
            self.assertIn("tCWL\tAutomatic", text)

    def test_system_information_keeps_optional_desktop_and_package_details(self):
        details = dict(
            name="Test OS",
            os_version="1",
            package_manager="Zypper",
            package_manager_version="zypper 1.0",
            kernel_version="build 42",
            desktop="KDE",
            desktop_version="plasmashell 6.0",
            terminal="2",
        )
        self.check_page(
            specs.operating(details, {}),
            "Test OS",
            "Zypper",
            "zypper 1.0",
            "build 42",
            "plasmashell 6.0",
            "虚拟终端\t2",
        )

    def test_system_sessions_uptime_load_and_zero_swap(self):
        for code, label in (("wayland", "Wayland"), ("x11", "X11"), ("tty", "文本终端")):
            with self.subTest(code=code):
                system = dict(
                    name="Linux 测试系统",
                    session=code,
                    machine="aarch64",
                    kernel="6.12",
                    page_size=4096,
                )
                usage = dict(
                    uptime=90061,
                    loadavg=[0, 1.25, 2.5],
                    total=12 << 30,
                    swap=0,
                    swap_used=0,
                    swap_free=0,
                    dirty=0,
                    available=1536 << 20,
                )
                text = self.check_page(
                    specs.operating(system, usage),
                    label,
                    "aarch64",
                    "6.12",
                    "1 天 01:01:01",
                    "0.00",
                    "1.25",
                    "2.50",
                    "12 GiB",
                    "1.5 GiB",
                    "4 KiB",
                )
                self.assertGreaterEqual(text.count("\t0 B"), 4)
        self.assertEqual(specs.uptime(0), "00:00:00")
        self.assertIsNone(specs.uptime(None))

    def test_graphics_live_zeroes_identifiers_memory_and_api_details(self):
        gpu = dict(
            pci="0000:01:00.0",
            name="RTX",
            state="active",
            load=0,
            watts=0,
            mhz=0,
            temp=0,
            memory_used=1536,
            memory_total=6144,
            memory_mhz=7000,
        )
        info = dict(
            device_name="GeForce RTX 3060 Laptop GPU",
            vendor="NVIDIA Corporation",
            architecture="Ampere",
            cuda_cores=3840,
            vram_type="GDDR6",
            vram_bit_width=192,
            driver="nvidia",
            driver_version="615.71.10",
            pci_id="10de:2560",
            subsystem_id="1028:0a70",
            pcie_current="PCIe 1.0 ×8",
            pcie_max="PCIe 4.0 ×16",
            resizable_bar=False,
            ray_tracing=False,
            vulkan_version="1.3.280",
            opencl_version="OpenCL 3.0",
            opencl_compute_units=30,
        )
        text = self.check_page(
            specs.graphics(gpu | info),
            "0000:01:00.0",
            "已唤醒",
            "0 MHz",
            "0.0%",
            "0 °C",
            "0.00 W",
            "GeForce RTX 3060",
            "Ampere",
            "3840",
            "GDDR6",
            "192 位",
            "6 GiB",
            "1.5 GiB",
            "25.0%",
            "615.71.10",
            "10de:2560",
            "1028:0a70",
            "PCIe 1.0 ×8",
            "PCIe 4.0 ×16",
            "已关闭",
            "未报告支持",
            "1.3.280",
            "OpenCL 3.0",
        )
        self.assertNotIn("False", text)

    def test_graphics_power_draw_and_reported_limits(self):
        gpu = dict(
            name="NVIDIA",
            watts=18.5,
            power_limit_enforced=105.25,
            power_limit_default=115,
            power_limit_max=130,
        )
        for language, draw, enforced, default, maximum in (
            ("zh", "当前功耗", "生效功率上限", "默认功率上限", "驱动报告的最高功率上限"),
            (
                "en",
                "Power draw",
                "Enforced power limit",
                "Default power limit",
                "Maximum reported power limit",
            ),
        ):
            with self.subTest(language=language), patch("i18n._language", language):
                page = specs.graphics(gpu)
                self.assertIn((draw, "18.50 W"), page.metrics)
                self.check_page(
                    page, f"{enforced}\t105.25 W", f"{default}\t115.00 W", f"{maximum}\t130.00 W"
                )
                partial = specs.graphics(
                    dict(name="NVIDIA", power_limit_enforced=0, power_limit_max=None)
                )
                text = self.check_page(partial, f"{enforced}\t0.00 W")
                for label in (draw, default, maximum):
                    self.assertNotIn(label, text)

    def test_integrated_and_suspended_graphics_without_live_metrics(self):
        intel = specs.graphics(
            dict(
                name="UHD",
                driver="i915",
                memory_used=0,
                memory_total=0,
                execution_units=32,
                subslices=2,
            ),
        )
        text = self.check_page(intel, "UHD", "i915", "\t32", "0 B")
        self.assertNotIn("%", text)
        amd = specs.graphics(
            dict(
                state="suspended",
                model="Navi 21",
                compute_units=72,
                vram_mib=16384,
                architecture="RDNA 2",
            ),
        )
        text = self.check_page(amd, "Navi 21", "休眠", "RDNA 2", "\t72", "16 GiB")
        self.assertNotIn("0 MHz", text)
        self.assertNotIn("0.0%", text)
