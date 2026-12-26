"""Exercise monitoring pages with device and telemetry samples."""

import unittest

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_inspector import Inspector
from gtk_inventory import KEYS, Devices
from inventory import report

SAMPLE = dict(
    time="14:15:16",
    bclk=99.92,
    multiplier=44.58,
    vid=1.204,
    tjmax=100,
    threads=[
        dict(
            id=i,
            core=i // 2,
            mhz=4495,
            multiplier=45,
            load=100 - i * 4.5,
            c0=100 - i * 3.5,
            vid=1.158,
            mod=100,
            temp=85 - i,
            dts=15 + i,
        )
        for i in range(16)
    ],
    cores=[dict(id=i, cstates={"C1": 9.38, "C3": 2.3, "C6": None, "C7": 82.5 - i}) for i in range(8)],
    packages=[
        dict(
            id=0,
            cstates={"C3": 99, "C6": 1},
            throttle=dict(count=4, total_time_ms=987, max_time_ms=480),
        )
    ],
    power=dict(package=65.52, core=55.2, uncore=1, dram=4.8, psys=100.21),
    limit_reasons=dict(
        CORE=dict(
            raw=0x04000403,
            active=["封装或平台功耗限制（PL1）", "处理器温度限制"],
            logged=["封装或平台功耗限制（PL1）"],
        ),
        GPU=dict(raw=0, active=[], logged=[]),
    ),
)
DEVICES = dict(
    gpus=[
        dict(
            pci="0000:01:00.0",
            name="NVIDIA GeForce RTX 3060 Laptop GPU",
            vendor="NVIDIA",
            driver="nvidia",
            state="active",
            temp=76,
            pstate="P0",
            load=95,
            watts=94.5,
            mhz=1710,
            memory_mhz=7000,
            memory_used=3822,
            memory_total=6144,
            memory_load=34,
            fan_pct=80,
            active_pct=99.8,
        ),
        dict(pci="0000:00:02.0", name="Intel UHD Graphics", driver="i915", state="suspended"),
    ],
    ac=True,
    fans=[
        dict(name="CPU Fan", rpm=3456, max_rpm=4400, source="alienware_wmi"),
        dict(name="GPU Fan", rpm=0),
    ],
    batteries=[
        dict(
            name="BAT0",
            status="Charging",
            percent=64,
            volts=11.1,
            amps=1.4,
            watts=15.54,
            wh=41.3,
            full_wh=65.4,
            design_wh=70,
            wear=6.57,
            cycles=129,
            seconds=5460,
            charge_start=50,
            charge_end=90,
        )
    ],
    cpu=dict(
        driver="intel_pstate",
        governor="powersave",
        epp="balance_performance",
        platform_profile="balanced",
        min_mhz=800,
        max_mhz=4600,
        turbo=True,
    ),
)
MEMORY = [
    dict(slot="DIMM A", type="DDR4", form="SODIMM", mib=16384, mt=3200),
    dict(type="DDR4", mib=8192, mt=None, rated_mt=3200),
]


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(100, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class InspectorTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.view = Inspector()
        self.view.feed(SAMPLE)

    def test_threads_and_reuse(self):
        i = self.view
        self.assertEqual(len(i.threads.rows), 16)
        self.assertEqual(
            [cell.get_label() for cell in i.threads.rows[0]],
            ["0", "0", "4495", "45", "100.0", "100.0", "1.158", "100.0", "85", "15", "85"],
        )
        self.assertIn("1.204 V", i.summary.get_label())
        first = i.threads.rows[0]
        i.feed({"threads": [dict(id=0, core=0, temp=None)]})
        self.assertIs(i.threads.rows[0], first)
        self.assertEqual(len(i.threads.rows), 1)
        self.assertEqual(first[-1].get_label(), "85")
        self.assertEqual(first[-3].get_label(), "—")
        i.feed({})
        self.assertFalse(i.threads.rows)

    def test_limit_history_and_reset(self):
        i = self.view
        i.select(1)
        i.feed(
            dict(
                time="14:16:59",
                threads=[dict(id=0, temp=62)],
                limit_reasons=dict(
                    CORE=dict(raw=0x20002, active=["处理器温度限制"], logged=["处理器温度限制"])
                ),
            )
        )
        i.select(2)
        code, current, past, logged = i.reasons["CORE"]
        self.assertEqual(code.get_label(), "0x00020002")
        self.assertEqual(current.get_label(), "处理器温度限制")
        self.assertIn("14:16:59", past.get_label())
        self.assertIn("14:15:16", past.get_label())
        self.assertEqual(i.maxima[0], 85)
        i.reset()
        self.assertEqual(i.maxima, {0: 62})
        self.assertNotIn("14:15:16", past.get_label())
        self.assertIn("14:16:59", past.get_label())
        self.assertEqual(logged.get_label(), "处理器温度限制")
        i.feed({})
        self.assertEqual(code.get_label(), "无法读取")
        self.assertEqual(current.get_label(), "—")
        self.assertIn("14:16:59", past.get_label())

    def test_nvidia_clock_limits_and_session_history(self):
        i = self.view
        gpu = dict(
            pci="0000:01:00.0", name="NVIDIA RTX", vendor="NVIDIA", state="active", clock_reasons=0x44
        )
        i.feed({"time": "14:00:01"}, devices={"gpus": [gpu]})
        i.select(2)
        _, raw, current, past = i.nvidia_rows["0000:01:00.0"]
        self.assertEqual(raw.get_label(), "0x44")
        self.assertIn("功率上限", current.get_label())
        self.assertIn("硬件温度限制", current.get_label())
        self.assertIn("14:00:01", past.get_label())
        i.feed({"time": "14:00:02"}, devices={"gpus": [dict(gpu, clock_reasons=0)]})
        self.assertEqual(current.get_label(), "无")
        self.assertIn("14:00:01", past.get_label())
        i.feed({"time": "14:00:03"}, devices={"gpus": [dict(gpu, state="suspended")]})
        self.assertEqual(raw.get_label(), "无法读取")
        self.assertEqual(current.get_label(), "暂无数据")
        i.feed({}, devices={"gpus": []})
        self.assertEqual(i.nvidia_rows, {})

    def test_states(self):
        i = self.view
        i.select(1)
        self.assertEqual([w.get_label() for w in i.cores.rows[0]], ["0", "9.38", "2.30", "—", "82.50"])
        self.assertEqual(len(i.pkg.rows[0]), 8)
        self.assertIn("99.00", [w.get_label() for w in i.pkg.rows[0]])
        self.assertIn("987 ms", i.thermal.get_label())
        self.assertIn("65.52 W", i.power.get_label())
        i.feed({})
        self.assertFalse(i.pkg.rows)
        self.assertFalse(i.cores.rows)

    def test_devices(self):
        requests = []
        d = Devices(requests.append)
        d.feed(report({}, DEVICES, {"modules": MEMORY}))
        d.select("power")
        self.assertFalse(requests)
        self.assertTrue(d.change.get_visible())
        d.change.emit("clicked")
        self.assertEqual(requests, ["profiles"])
        d.set_monitor_only(True)
        d.change.emit("clicked")
        self.assertEqual(requests, ["profiles"])
        d.set_monitor_only(False)
        self.assertTrue(d.change.get_sensitive())
        text = d.page.text()
        for item in (
            "电池",
            "BAT0",
            "正在充电",
            "64%",
            "1 小时 31 分钟",
            "129 次",
            "开始充电 50%",
            "停止充电 90%",
            "处理器风扇",
            "3456 RPM",
            "最高 4400 RPM",
            "alienware_wmi",
            "显卡风扇\t0 RPM",
            "外接电源供电",
            "节能",
            "均衡优先性能",
            "intel_pstate",
            "800 MHz",
            "4600 MHz",
            "已启用",
            "均衡",
        ):
            self.assertIn(item, text)
        d.select("graphics")
        self.assertFalse(d.change.get_visible())
        self.assertEqual(d.page.title, DEVICES["gpus"][0]["name"])
        for item in (
            "已唤醒",
            "76 °C",
            "95.0%",
            "0000:01:00.0",
            "nvidia",
            "P0",
            "99.8%",
            "6 GiB",
            "3.73 GiB",
            "7000 MHz",
            "34%",
            "94.50 W",
            "80%",
        ):
            self.assertIn(item, d.page.text())
        d.picker.set_selected(1)
        self.assertIn("休眠", d.page.text())
        self.assertNotIn("nvidia", d.page.text())
        d.select("memory")
        self.assertIn("DIMM A", d.page.text())
        self.assertIn("16 GiB", d.page.text())
        self.assertIn("3200 MT/s", d.page.text())
        self.assertIn("SODIMM", d.page.text())
        d.picker.set_selected(1)
        self.assertIn("8 GiB", d.page.text())
        self.assertIn("标称速率", d.page.text())
        d.select("graphics")
        self.assertEqual(d.pci, "0000:00:02.0")
        d.feed(report({}, DEVICES | {"gpus": [DEVICES["gpus"][0] | {"temp": 42}]}))
        d.select("graphics")
        self.assertIsNone(d.pci)
        self.assertIn("暂不可用", d.page.title)
        d.picker.set_selected(0)
        self.assertEqual(d.pci, "0000:01:00.0")
        self.assertIn("42 °C", d.page.text())
        self.assertIn("本次最高温度\t76 °C", d.page.text())

    def test_devices_missing_readings_and_unknown_enums(self):
        d = Devices(None)
        self.assertFalse(d.change.get_sensitive())
        d.feed(
            report(
                {},
                dict(
                    gpus=[dict(pci="0000:01:00.0", state="future", load=0, mhz=0)],
                    fans=[dict(name="fan1", source="hwmon")],
                    batteries=[dict(name="BAT0", status="Discharging", percent=0, seconds=0), {}],
                    ac=False,
                    cpu=dict(
                        governor="schedutil, new_governor", platform_profile="new_profile", turbo=False
                    ),
                ),
                {"modules": [dict(type="DDR4", mib=512), {}]},
            )
        )
        d.select("graphics")
        for item in ("future", "0.0%", "0 MHz"):
            self.assertIn(item, d.page.text())
        self.assertNotIn("显存", d.page.text())
        d.select("power")
        for item in (
            "电池供电",
            "正在放电",
            "0%",
            "不足 1 分钟",
            "充电状态未知",
            "当前转速不可用",
            "风扇 1（fan1）",
            "随调度负载调节、new_governor",
            "new_profile",
            "已关闭",
        ):
            self.assertIn(item, d.page.text())
        d.select("memory")
        self.assertIn("512 MiB", d.page.text())
        d.picker.set_selected(1)
        self.assertNotIn("已安装\t512", d.page.text())
        d.feed(report({}, {}))
        for key in KEYS:
            d.select(key)
            self.assertFalse(d.picker.is_visible())
            self.assertNotIn("BAT0", d.page.text())

    def test_reordered_devices_live_updates_and_navigation(self):
        d = Devices(None)
        w = Gtk.Window(child=d)
        self.addCleanup(w.destroy)
        w.present()
        render()
        gpu = DEVICES["gpus"][0]
        other = DEVICES["gpus"][1]
        d.select("graphics", gpu["pci"])
        d.feed(report({}, dict(gpus=[other, gpu])))
        self.assertEqual(d.picker.get_selected(), 1)
        label = d.table.sections[0].rows[0][2]
        events = []
        label.connect("notify::label", lambda *_: events.append(True))
        d.feed(report({}, dict(gpus=[gpu, other])))
        self.assertEqual(d.picker.get_selected(), 0)
        self.assertIs(d.table.sections[0].rows[0][2], label)
        self.assertFalse(events)
        d.select("graphics", other["pci"])
        self.assertEqual(d.pci, other["pci"])
        d.feed(report({"cpu": {"groups": [{"online": [0, 9]}]}}, {}, {"modules": MEMORY}))
        d.select("memory")
        d.feed(report({}, {}, {"modules": list(reversed(MEMORY))}))
        self.assertEqual(d.picker.get_selected(), 1)
        d.select("cpu")
        d.feed(report({"cpu": {"groups": [{"online": [0, 9]}]}}, {}))
        d.thread.set_selected(2)
        d.sample(SAMPLE)
        self.assertEqual(d.thread.key(), 9)
        self.assertIn("逻辑处理器 9", d.page.text())
        self.assertIn("4495 MHz", d.page.text())

    def test_layout(self):
        d = Devices(None)
        d.feed(report({}, DEVICES, {"modules": MEMORY}))
        d.select("graphics")
        for page in (self.view, d):
            for width in (610, 1150):
                win = Gtk.Window(default_width=width, default_height=460, child=page)
                win.present()
                render()
                self.assertEqual(win.get_width(), width)
                scroll = d.scroll if page is d else page
                self.assertEqual(scroll.get_policy()[0], Gtk.PolicyType.NEVER)
                self.assertLessEqual(scroll.get_hadjustment().get_upper(), width)
                self.assertGreater(scroll.get_vadjustment().get_upper(), 460)
                win.set_child(None)
                win.destroy()
