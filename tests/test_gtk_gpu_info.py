"""验证 LACT 详情的中文显示、分页和实时更新。"""

import unittest
from copy import deepcopy

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_gpu_info import DeviceInfo, format_bytes, format_enum, format_sensor, format_unit


def descendants(widget):
    yield widget
    child = widget.get_first_child()
    while child:
        yield from descendants(child)
        child = child.get_next_sibling()


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(35, loop.quit)
    loop.run()


def curve():
    return [
        dict(
            index=index,
            voltage=450 + 6 * index,
            base_voltage=450 + 6 * index,
            freq=800 + index,
            base_freq=850 + index,
            freq_offset=-50,
        )
        for index in range(127)
    ]


def stats():
    return {
        "busy_percent": 0,
        "active_power_mizer_mode": "PreferMaximumPerformance",
        "clockspeed": {"gpu_clockspeed": 210, "sensors": {"SM": 315}},
        "voltage": {"gpu": 643, "sensors": {"soc": 712}},
        "power": {"current": 10.307, "cap_current": 75, "cap_min": 0, "cap_max": 115},
        "vram": {"total": 6 * 1024**3},
        "fan": {"control_enabled": False, "pwm_current": 128},
        "temps": {f"vram_ch_{i}": {"current": 51, "display_only": False} for i in range(25)},
    }


class FormatTests(unittest.TestCase):
    def test_format_helpers(self):
        self.assertEqual(format_enum("profile_min_sclk"), "最低核心频率")
        self.assertEqual(format_enum("FutureDriverMode"), "FutureDriverMode")
        self.assertEqual(format_sensor("GPU Hotspot"), "GPU 热点")
        self.assertEqual(format_sensor("Hotspot"), "GPU 热点")
        self.assertEqual(format_sensor("vram_ch_0"), "显存通道 0")
        self.assertEqual(format_sensor("New channel"), "New channel")
        self.assertEqual(format_unit(0.25, "%", scale=100), "25 %")
        self.assertEqual(format_unit(0, "MHz"), "0 MHz")
        self.assertEqual(format_unit(None, "MHz"), "—")
        self.assertEqual(format_bytes(2**30), "1 GiB")


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class DeviceInfoTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.info = DeviceInfo()

    def labels(self):
        return [widget.get_text() for widget in descendants(self.info) if isinstance(widget, Gtk.Label)]

    def buttons(self, title):
        return [
            widget
            for widget in descendants(self.info)
            if isinstance(widget, Gtk.Button)
            and widget.get_label() == title
            and widget.get_parent().get_visible()
        ]

    def assert_labels(self, *expected):
        labels = self.labels()
        for text in expected:
            self.assertIn(text, labels)

    def mount(self):
        scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, child=self.info)
        window = Gtk.Window(default_width=560, default_height=440, child=scroll, decorated=False)
        self.addCleanup(window.destroy)
        window.present()
        render()
        return window, scroll

    def test_hardware_and_stats(self):
        self.info.show_data(
            "info",
            {
                "driver": "nvidia 615",
                "link_info": {"current_width": "8"},
                "flags": ["ConfigurableFanControl"],
                "drm_info": {
                    "device_name": "GPU <工程样品>",
                    "family_id": 0,
                    "vram_max_bw": 512,
                    "rop_info": {"unit_count": 48},
                    "cache_info": {"Nvidia": {"l2": 3145728}},
                    "memory_info": {"resizeable_bar": False, "cpu_accessible_total": 8 * 1024**3},
                },
            },
        )
        self.assert_labels("0", "可调节风扇", "3 MiB", "8 GiB", "512 GiB/s", "48")
        self.assertTrue(
            {"nvidia 615", "GPU <工程样品>", "×8", "Resizable BAR"}.isdisjoint(self.labels())
        )
        self.info.show_data("stats", stats())
        self.assert_labels(
            "优先最高性能",
            "315 MHz",
            "643 mV",
            "712 mV",
            "0 W",
            "75 W",
            "115 W",
            "50.196 %",
            "已禁用",
            "显存通道 0",
            "否",
            "—",
        )
        self.assertTrue({"可调节风扇", "0 %", "210 MHz", "10.307 W", "6 GiB"}.isdisjoint(self.labels()))

    def test_amd_hardware_details_and_thermal_limits(self):
        self.info.show_data(
            "info",
            {
                "drm_info": {
                    "cache_info": {"Amd": [[{"level": 2, "size": 65536, "types": ["Data"]}, 4]]},
                    "amd_ip_info": [{"ip_type": "GFX", "version_major": 11, "version_minor": 0}],
                },
                "vulkan_instances": [{"device_name": "API device"}],
            },
        )
        self.assert_labels("64 KiB", "数据", "GFX", "11")
        self.assertNotIn("API device", self.labels())
        self.info.show_data(
            "stats",
            {
                "temps": {
                    "junction": {"current": 75, "crit": 105, "crit_hyst": 95, "primary": True},
                    "mem": {"current": 68},
                },
                "fan": {"speed_current": 0, "pmfw_info": {"zero_rpm_enable": True}},
                "throttle_info": {"SW_POWER_CAP": ["PPT"]},
            },
        )
        self.assert_labels(
            "核心热点",
            "75 °C",
            "105 °C",
            "95 °C",
            "显存",
            "68 °C",
            "0 rpm",
            "已启用",
            "软件功率限制",
            "PPT",
        )

    def test_readable_detail_values_at_narrow_width(self):
        values = ["Ampere", "3840", "512 GiB/s", "8 GiB"]
        self.info.show_data(
            "info",
            dict(
                drm_info=dict(
                    family_name=values[0],
                    family_id=3840,
                    vram_max_bw=512,
                    memory_info={"cpu_accessible_total": 8 * 1024**3},
                ),
            ),
        )
        self.mount()
        for value in values:
            label = next(
                w for w in descendants(self.info) if isinstance(w, Gtk.Label) and w.get_text() == value
            )
            self.assertEqual(label.get_layout().get_line_count(), 1, value)

    def test_stats_updates_reuse_widgets_and_keep_scroll_position(self):
        original = stats()
        self.info.show_data("stats", original)
        window, scroll = self.mount()
        self.buttons("下一页")[0].emit("clicked")
        render()
        self.assert_labels("显存通道 12")
        adjustment = scroll.get_vadjustment()
        adjustment.set_value(260)
        position = adjustment.get_value()
        self.assertGreater(position, 0)
        old_widgets = tuple(descendants(self.info))
        updated = deepcopy(original)
        updated["voltage"]["gpu"] = 812
        updated["clockspeed"]["sensors"]["SM"] = 900
        updated["temps"]["vram_ch_12"]["current"] = 59
        self.info.update_stats(updated)
        render()
        self.assertEqual(tuple(descendants(self.info)), old_widgets)
        self.assertEqual(adjustment.get_value(), position)
        self.assertEqual(window.get_width(), 560)
        self.assert_labels("812 mV", "900 MHz", "显存通道 12", "59 °C")
        self.assertEqual(original["voltage"]["gpu"], 643)

        self.info.update_stats({"voltage": {"gpu": 710}, "throttle_info": {}})
        self.assert_labels("710 mV", "当前未报告频率限制")
        self.assertNotIn("812 mV", self.labels())
        self.info.update_stats(None)
        self.assert_labels("此设备没有提供此类别的数据。")
        self.info.update_stats({"power": {"cap_current": 42}})
        self.assert_labels("42 W")
        self.info.show_data("info", {"drm_info": {"family_name": "xe"}})
        self.info.update_stats(updated)
        self.assert_labels("xe")
        self.assertNotIn("812 mV", self.labels())
        self.info.clear()
        self.assertIsNone(self.info.get_first_child())

    def test_power_states_and_clock_variants(self):
        self.info.show_data(
            "states",
            {
                "core": [{"id": {"Index": 8}, "value": 420, "min_value": 210, "enabled": False}],
                "vram": [{"id": "Sleep", "value": 405, "enabled": True}],
            },
        )
        self.assert_labels("状态索引", "8", "420", "210", "否", "休眠", "405", "是", "—")
        self.info.show_data(
            "clocks",
            {
                "table": {
                    "type": "amd",
                    "value": {
                        "kind": "rdna",
                        "data": {
                            "current_sclk_range": {"min": 800, "max": 2700},
                            "voltage_offset": -50,
                            "od_range": {"curve_voltage_points": [{"min": 700, "max": 1150}]},
                            "vddc_curve": [{"clockspeed": 1900, "voltage": 1102}],
                        },
                    },
                },
            },
        )
        self.assert_labels("RDNA", "800 MHz ～ 2700 MHz", "-50 mV", "700 mV ～ 1150 mV", "1900", "1102")
        self.info.show_data(
            "clocks",
            {
                "table": {
                    "type": "amd",
                    "value": {
                        "kind": "gcn",
                        "data": {
                            "mclk_levels": [{"clockspeed": 1750, "voltage": 975}],
                            "od_range": {"vddc": {"min": 750, "max": 1200}},
                        },
                    },
                },
            },
        )
        self.assert_labels("GCN", "1750", "975", "750 mV ～ 1200 mV")
        self.info.show_data(
            "clocks",
            {
                "table": {"type": "intel", "value": {"gt_freq": [350, 1450], "rpe_freq": 600}},
            },
        )
        self.assert_labels("350 MHz ～ 1450 MHz", "600 MHz")

    def test_all_curve_points_are_available_in_paged_table(self):
        points = curve()
        self.info.show_data(
            "clocks",
            {
                "table": {
                    "type": "nvidia",
                    "value": {
                        "gpu_vf_curve": points,
                        "voltage_boost": {"current": 0, "min": 0, "max": 100},
                    },
                }
            },
        )
        window, scroll = self.mount()
        self.assert_labels("第 1–12 项，共 127 项", "450", "-50", "100 %")
        next_page = self.buttons("下一页")[0]
        displayed = []
        table = next_page.get_parent().get_parent()
        while True:
            displayed.extend(row[0].get_text() for row in table.cells)
            self.assertLessEqual(len(table.cells), 12)
            if not next_page.get_sensitive():
                break
            next_page.emit("clicked")
        self.assertEqual(displayed, list(map(str, range(127))))
        self.assert_labels("第 121–127 项，共 127 项", "1206", "926")
        self.buttons("上一页")[0].emit("clicked")
        self.assert_labels("第 109–120 项，共 127 项")
        render()
        self.assertEqual(window.get_width(), 560)
        horizontal = scroll.get_hadjustment()
        self.assertLessEqual(horizontal.get_upper(), horizontal.get_page_size())

    def test_config_curve_uses_numeric_order(self):
        self.info.show_data(
            "config",
            {
                "fan_control_enabled": False,
                "min_memory_clock": 405,
                "fan_control_settings": {"mode": "curve", "curve": {"50": 0.6, "40": 0.35}},
                "nvidia_gpu_vf_curve": {
                    str(p["index"]): {"voltage": p["voltage"], "clockspeed_offset": -50}
                    for p in reversed(curve())
                },
                "extra_field": {"detail": True},
            },
        )
        self.assert_labels(
            "405 MHz",
            "已禁用",
            "温度曲线",
            "35 %",
            "60 %",
            "频率偏移（MHz）",
            "0",
            "11",
            "第 1–12 项，共 127 项",
            "extra_field / detail",
            "是",
        )
        next_page = self.buttons("下一页")[0]
        while next_page.get_sensitive():
            next_page.emit("clicked")
        self.assert_labels("126", "1206", "第 121–127 项，共 127 项")

    def test_api_capabilities_can_be_filtered(self):
        long_name = "VK_VENDOR_" + ("capability_without_breaks" * 12)
        extensions = {f"VK_EXT_sample_{i:03}": True for i in range(500)}
        extensions[long_name] = False
        self.info.show_data(
            "device_api_info",
            {
                "vulkan_instances": [
                    {"device_name": "GPU", "api_version": "1.4.351", "extensions": extensions}
                ],
                "opencl_instances": [
                    {"device_name": "Compute", "global_memory": 2**30, "local_memory": 65536}
                ],
            },
        )
        window, scroll = self.mount()
        self.assert_labels("1.4.351", "1 GiB", "64 KiB", "第 1–12 项，共 501 项", "支持")
        entry = next(widget for widget in descendants(self.info) if isinstance(widget, Gtk.SearchEntry))
        entry.set_text("vk_vendor")
        render()
        self.assert_labels(long_name, "不支持", "第 1–1 项，共 1 项")
        self.assertEqual(window.get_width(), 560)
        self.assertLessEqual(
            scroll.get_hadjustment().get_upper(), scroll.get_hadjustment().get_page_size()
        )
        entry.set_text("没找到")
        self.assert_labels("没有匹配的项目")

    def test_copy_uses_all_matching_pages_and_preserves_current_view(self):
        extensions = {f"VK_EXT_{i:03}": i != 28 for i in range(130)}
        self.info.show_data(
            "device_api_info",
            {"vulkan_instances": [{"device_name": "图形设备", "extensions": extensions}]},
        )
        search = next(w for w in descendants(self.info) if isinstance(w, Gtk.SearchEntry))
        search.set_text("VK_EXT_0")
        self.buttons("下一页")[0].emit("clicked")
        text = self.info.text()
        self.assertIn("设备名称\t图形设备", text)
        self.assertIn("VK_EXT_000\t支持", text)
        self.assertIn("VK_EXT_028\t不支持", text)
        self.assertIn("VK_EXT_099\t支持", text)
        self.assertNotIn("VK_EXT_100", text)
        self.assertEqual(text.count("VK_EXT_"), 100)
        self.assert_labels("VK_EXT_012")
        self.assertNotIn("VK_EXT_000", self.labels())
        search.set_text("无匹配")
        self.assertEqual(self.info.text(), "Vulkan 设备 1\n设备名称\t图形设备")
        self.info.clear()
        self.assertEqual(self.info.text(), "")

    def test_displays_processes_and_power_modes(self):
        self.info.show_data(
            "displays_info",
            {
                "displays": {
                    "DP-1": {
                        "model": "面板",
                        "size": [31, 17],
                        "manufacture_date": {"year": 2025, "week": 0},
                        "connector_type": {
                            "DisplayPort": {"lanes": 4, "bandwidth": 8100, "embedded": True}
                        },
                    }
                }
            },
        )
        self.assert_labels("DP-1", "31 × 17 cm", "2025", "DisplayPort", "8100 Mb/s", "是")
        self.assertNotIn("生产周次", self.labels())
        self.info.show_data("process_list", {"processes": ["游戏"]})
        self.assert_labels("进程名称", "游戏")
        self.info.show_data(
            "process_list",
            {
                "processes": {
                    "8": {
                        "name": "应用",
                        "args": "--example <value>",
                        "types": ["Graphics", "Compute"],
                        "memory_used": 2**20,
                        "util": {"Graphics": 0},
                    }
                },
                "supported_util_types": ["Graphics"],
            },
        )
        self.assert_labels("应用\nPID 8", "--example <value>", "图形、计算", "1 MiB", "图形 0 %")
        self.assertIn("应用 PID 8\t1 MiB\t图形、计算\t图形 0 %\t--example <value>", self.info.text())
        self.info.show_data(
            "device_power_profile_modes",
            {
                "active": 0,
                "value_names": ["FPS", "BoosterFreq"],
                "modes": {
                    "0": {
                        "name": "BOOTUP_DEFAULT",
                        "components": [{"clock_type": "GFXCLK", "values": [0, 800]}],
                    },
                    "1": {
                        "name": "3D_FULL_SCREEN",
                        "components": [{"clock_type": None, "values": [None]}],
                    },
                },
            },
        )
        self.assert_labels(
            "启动默认", "全屏 3D", "核心时钟", "组件 1", "帧率", "0 fps", "800 MHz", "是", "否", "—"
        )

    def test_missing_data(self):
        for key in (
            "info",
            "stats",
            "states",
            "clocks",
            "config",
            "device_api_info",
            "displays_info",
            "process_list",
            "device_power_profile_modes",
        ):
            with self.subTest(category=key):
                self.info.show_data(key, None)
                self.assert_labels("此设备没有提供此类别的数据。")
                self.assertEqual(self.info.text(), "")
        self.info.show_data("displays_info", {"displays": {}})
        self.assert_labels("未检测到连接的显示设备。")
        self.info.show_data("process_list", {"processes": []})
        self.assert_labels("当前未发现使用此显卡的进程。")
