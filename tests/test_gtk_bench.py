"""Test the benchmark UI with an in-memory worker."""

import unittest
from unittest.mock import Mock, patch

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_bench import Bench

RUNNING = dict(
    state="running",
    message="正在测试，分数单位为次/秒。",
    score=5440.52,
    elapsed=12.46,
    progress=0.42,
    peak_temp=77.2,
    errors=0,
)
FINISHED = RUNNING | dict(state="finished", message="测试完成，计算校验通过。", elapsed=30, progress=1)
STOPPED = RUNNING | dict(state="stopped", message="测试已停止。")
ERROR = RUNNING | dict(state="error", message="无法读取 coretemp 温度。", peak_temp=None)
RECORD = FINISHED | dict(time="12-25  14:53", size="120 M", threads=8, variable=False)


def render():
    loop = GLib.MainLoop()
    GLib.timeout_add(100, loop.quit)
    loop.run()


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class BenchTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.job = self.enterContext(patch("gtk_bench.Benchmark", autospec=True)).return_value
        self.affinity = self.enterContext(
            patch("gtk_bench.os.sched_getaffinity", return_value=set(range(24)))
        )
        self.job.poll.return_value = RUNNING
        self.job.stop.side_effect = self.stop_worker
        self.records = []
        self.saved = Mock()
        self.notify = Mock()
        self.b = Bench(self.records, self.saved, self.notify)
        self.addCleanup(self.b.stop)

    def stop_worker(self):
        self.job.poll.return_value = STOPPED

    def test_modes_and_single_thread(self):
        b = self.b
        self.assertEqual(b.threads.get_value_as_int(), 16)
        self.assertEqual(b.seconds.get_value_as_int(), 30)
        self.assertIsNone(b.size_box.value)
        for size, seconds in ((120, 60), (960, 300), (7680, 1800), (None, 30)):
            b.size_box.select(size)
            self.assertEqual(b.seconds.get_value_as_int(), seconds)
        self.affinity.return_value = {0}
        single = Bench([], self.saved, self.notify)
        self.assertEqual(single.threads.get_range(), (1, 1))
        self.assertEqual(single.threads.get_value_as_int(), 1)
        self.job.start.assert_not_called()

    def test_completion_and_recent_runs(self):
        self.records.extend([RECORD] * 4)
        b = self.b
        b.size_box.select(120)
        b.seconds.set_value(90)
        b.threads.set_value(5)
        b.variable.set_active(True)
        b.action.emit("clicked")
        self.job.start.assert_called_once_with(5, 90, millions=120, variable=True)
        self.assertTrue(b.running)
        self.assertFalse(b.threads.get_sensitive())
        self.assertFalse(b.variable.get_sensitive())
        self.assertEqual([w.get_label() for w in b.metrics], ["5441", "12.5", "77", "0"])
        self.assertAlmostEqual(b.bar.get_fraction(), 0.42)
        self.saved.assert_not_called()
        self.job.poll.return_value = FINISHED
        b.poll()
        b.poll()
        self.assertFalse(b.running)
        self.assertTrue(b.size_box.get_sensitive())
        self.assertEqual(len(self.records), 4)
        self.assertEqual(self.records[0]["threads"], 5)
        self.assertEqual(self.records[0]["size"], "120 M")
        self.assertTrue(self.records[0]["variable"])
        self.assertIn("随机负载", b.lines[0].get_title())
        self.assertIn("30.00 秒", b.lines[0].get_subtitle())
        self.saved.assert_called_once_with()
        self.notify.assert_called_once_with(FINISHED["message"])

    def test_monitor_and_manual_stop(self):
        b = self.b
        b.set_monitor_only(True)
        self.assertFalse(b.action.get_sensitive())
        b.toggle()
        self.job.start.assert_not_called()
        b.set_monitor_only(False)
        b.action.emit("clicked")
        self.job.start.assert_called_once_with(16, 30, millions=None, variable=False)
        b.set_monitor_only(True)
        self.assertTrue(b.action.get_sensitive())
        b.action.emit("clicked")
        b.stop()
        self.job.stop.assert_called_once_with()
        self.assertFalse(b.running)
        self.assertFalse(b.action.get_sensitive())
        self.assertEqual(self.records[0]["state"], "stopped")
        self.saved.assert_called_once_with()

    def test_failure_and_temperature_stop(self):
        b = self.b
        self.job.start.side_effect = ValueError("无效的计算规模")
        b.toggle()
        self.notify.assert_called_once_with("无效的计算规模")
        self.assertFalse(b.running)
        self.assertFalse(self.records)
        self.job.start.side_effect = None
        self.job.poll.return_value = ERROR
        b.toggle()
        self.assertEqual(b.metrics[2].get_label(), "—")
        self.assertEqual(self.records[0]["state"], "error")
        self.job.poll.return_value = STOPPED | dict(peak_temp=93, message="已达到停止温度")
        b.toggle()
        self.assertFalse(b.running)
        self.assertEqual(b.metrics[2].get_label(), "93")
        self.assertEqual(self.records[0]["peak_temp"], 93)
        self.notify.assert_called_with("已达到停止温度")

    def test_render_and_cleanup(self):
        win = Gtk.Window(default_width=610, default_height=500, child=self.b)
        win.present()
        render()
        self.assertLessEqual(self.b.get_hadjustment().get_upper(), 610)
        self.assertEqual(self.b.lines[0].get_title(), "暂无测试记录")
        self.b.toggle()
        render()
        self.assertEqual(self.b.percent.get_label(), "42%")
        win.destroy()
        render()
        self.job.stop.assert_called_once_with()
        self.assertFalse(self.b.running)
