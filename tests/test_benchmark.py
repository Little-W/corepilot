"""模拟传感器与工作进程，运行测试时只实际计算一次平方和。"""

import io
import subprocess
import unittest
from unittest.mock import MagicMock, Mock, call, patch

import benchmark as bm


class CalculationTests(unittest.TestCase):
    def test_reference(self):
        n = 50_000
        self.assertEqual(bm._REFERENCE, n * (n + 1) * (2 * n + 1) // 6)
        self.assertEqual(bm._calculate(), bm._REFERENCE)

    def test_worker_reports_mismatch_and_exits(self):
        with (
            patch.object(bm.os, "nice") as nice,
            patch.object(bm.os, "write") as write,
            patch.object(bm.sys, "stdin") as stdin,
            patch.object(bm.select, "poll") as control,
            patch.object(bm, "_calculate", return_value=-1),
        ):
            stdin.buffer.readline.return_value = b"0 inf 0 -1\n"
            control.return_value.poll.side_effect = [[]]
            bm._worker()
            nice.assert_called_once_with(10)
            self.assertEqual(write.call_args_list, [call(1, b"R"), call(1, b"!")])

    def test_worker_exits_on_closed_control_pipe(self):
        with (
            patch.object(bm.os, "nice"),
            patch.object(bm.os, "write") as write,
            patch.object(bm.sys, "stdin") as stdin,
            patch.object(bm.select, "poll") as control,
            patch.object(bm, "_calculate") as calculate,
        ):
            stdin.buffer.readline.return_value = b"0 inf 0 -1\n"
            control.return_value.poll.return_value = [(0, bm.select.POLLHUP)]
            bm._worker()
            calculate.assert_not_called()
            write.assert_called_once_with(1, b"R")

    def test_exact_integer_count_for_every_thread_count(self):
        for millions in (120, 960, 7680):
            for threads in range(1, 17):
                with self.subTest(millions=millions, threads=threads):
                    quotas = bm._quotas(threads, millions)
                    self.assertEqual(len(quotas), threads)
                    self.assertEqual(sum(quotas) * 50_000, millions * 1_000_000)
                    self.assertLessEqual(max(quotas) - min(quotas), 1)

    def worker(self, command, times, events):
        self.enterContext(patch.object(bm.os, "nice"))
        write = self.enterContext(patch.object(bm.os, "write"))
        stdin = self.enterContext(patch.object(bm.sys, "stdin"))
        stdin.buffer.readline.return_value = command
        control = self.enterContext(patch.object(bm.select, "poll")).return_value
        control.poll.side_effect = events
        calculate = self.enterContext(patch.object(bm, "_calculate", return_value=bm._REFERENCE))
        clock = self.enterContext(patch.object(bm, "time"))
        clock.monotonic.side_effect = times
        bm._worker()
        return calculate, write, control.poll

    def test_worker_stops_at_exact_quota(self):
        calculate, write, _ = self.worker(b"10 20 2 -1\n", [10, 10.1, 10.1, 10.25], [[], []])
        self.assertEqual(calculate.call_count, 2)
        self.assertEqual(write.call_args_list, [call(1, b"R"), call(1, b"."), call(1, b".10250000000")])

    def test_calculation_crossing_deadline_is_not_counted(self):
        calculate, write, _ = self.worker(b"10 11 1 -1\n", [10.9, 11.01], [[], []])
        calculate.assert_called_once()
        write.assert_called_once_with(1, b"R")

    def test_variable_duty_changes_and_waits_between_periods(self):
        with patch.object(bm.random, "Random") as rng:
            rng.return_value.uniform.side_effect = [0.2, 0.8]
            calculate, _, poll = self.worker(b"0 1 1 73\n", [0.1, 0.3, 0.31], [[], [], []])
            self.assertEqual(rng.call_args_list, [call(73), call(74)])
            self.assertEqual(poll.call_args_list, [call(0), call(100), call(0)])
            calculate.assert_called_once()

    def test_variable_wait_is_interruptible_and_bounded_by_deadline(self):
        with patch.object(bm.random, "Random") as rng:
            rng.return_value.uniform.return_value = 0.1
            calculate, write, poll = self.worker(
                b"0 0.125 0 9\n", [0.0625], [[], [(0, bm.select.POLLHUP)]]
            )
            poll.assert_called_with(63)
            calculate.assert_not_called()
            write.assert_called_once_with(1, b"R")

    def test_only_coretemp_inputs(self):
        cpu, disk = MagicMock(), MagicMock()
        (cpu / "name").read_text.return_value = "coretemp\n"
        (disk / "name").read_text.return_value = "nvme\n"
        a, b = Mock(), Mock()
        a.read_text.return_value, b.read_text.return_value = "61000", "73250"
        cpu.glob.return_value = [a, b]
        with patch.object(bm, "_HWMON") as root:
            root.glob.return_value = [disk, cpu]
            self.assertEqual(bm._temperature(bm._sensors()), 73.25)
            disk.glob.assert_not_called()


class BenchmarkTests(unittest.TestCase):
    def setUp(self):
        self.sensor = Mock()
        self.sensor.read_text.return_value = "62000"
        self.sensors = self.enterContext(patch.object(bm, "_sensors", return_value=[self.sensor]))
        self.spawn = self.enterContext(patch.object(bm, "_spawn"))
        self.enterContext(patch.object(bm.os, "set_blocking"))
        self.process = self.spawn.return_value
        self.process.stdout.read.side_effect = io.BytesIO(b"R....").read
        self.process.poll.return_value = None
        self.process.returncode = 0
        self.bench = bm.Benchmark()
        self.addCleanup(self.bench.stop)

    def run_once(self, seconds=0.02, threads=1, **options):
        self.bench.start(threads, seconds, **options)
        self.bench._thread.join(timeout=1)
        result = self.bench.poll()
        self.assertNotEqual(result["state"], "running")
        return result

    def assert_closed(self):
        self.process.stdin.close.assert_called_once()
        self.process.stdout.close.assert_called_once()
        self.assertTrue(self.process.wait.called)

    def test_idle_snapshot(self):
        result = self.bench.poll()
        self.assertEqual(
            set(result), {"state", "elapsed", "score", "errors", "message", "peak_temp", "progress"}
        )
        self.assertEqual(result["progress"], 0.0)
        result["state"] = "error"
        self.bench.stop()
        self.assertEqual(self.bench.poll()["state"], "idle")

    def test_invalid_arguments(self):
        for threads in (0, -1, 17, True, 1.5):
            with self.assertRaises(ValueError):
                self.bench.start(threads, 1)
        for seconds in (0, -1, False, "2", float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                self.bench.start(1, seconds)
        self.spawn.assert_not_called()

    def test_invalid_workload_options(self):
        for value in (0, -1, 121, 120.0, "120", True):
            with self.subTest(millions=value), self.assertRaises(ValueError):
                self.bench.start(1, 1, millions=value)
        for value in (0, 1, None, "False"):
            with self.subTest(variable=value), self.assertRaises(ValueError):
                self.bench.start(1, 1, variable=value)
        with self.assertRaises(TypeError):
            self.bench.start(1, 1, 120, True)
        self.spawn.assert_not_called()

    def test_fixed_workload_finishes_before_deadline(self):
        for millions in (120, 960, 7680):
            with self.subTest(millions=millions), patch.object(bm, "time") as clock:
                clock.monotonic.return_value = 100.0
                count = millions * 20
                self.process.stdout.read.side_effect = [b"R", b"." * count + b"1025", b"00000000"]
                self.process.poll.return_value = 0
                result = self.run_once(10, millions=millions)
                self.assertEqual(result["state"], "finished")
                self.assertEqual(result["progress"], 1.0)
                self.assertEqual(result["elapsed"], 2.5)
                self.assertEqual(result["score"], count / 2.5)
                self.assertEqual(result["errors"], 0)

    def test_parallel_workers_finish_independently(self):
        workers = [Mock(returncode=0) for _ in range(7)]
        self.spawn.side_effect = workers
        for i, worker in enumerate(workers):
            quota = 342 if i == 6 else 343
            data = b"." * quota + str((101 + i) * 10**9).encode()
            if i == 6:
                worker.stdout.read.side_effect = [b"R", None, data, None]
                worker.poll.side_effect = [None, 0]
            else:
                worker.stdout.read.side_effect = [b"R", data, None, None]
                worker.poll.return_value = 0
        with (
            patch.object(bm.os, "sched_getaffinity", return_value=set(range(16))),
            patch.object(bm.random, "getrandbits", return_value=123),
            patch.object(bm, "time") as clock,
        ):
            clock.monotonic.return_value = 100.0
            result = self.run_once(20, threads=7, millions=120, variable=True)
        self.assertEqual(result["state"], "finished")
        self.assertEqual(result["elapsed"], 7)
        self.assertAlmostEqual(result["score"], 2400 / 7)
        for i, worker in enumerate(workers):
            command = worker.stdin.write.call_args.args[0].split()
            self.assertEqual(command, [b"100.0", b"120.0", b"342" if i == 6 else b"343", b"123"])
            worker.wait.assert_called_once()

    def test_fixed_workload_timeout_keeps_partial_score(self):
        self.process.stdout.read.side_effect = [b"R", b"." * 1100, None, b"." * 100]
        result = self.run_once(millions=120)
        self.assertEqual(result["state"], "error")
        self.assertIn("超时", result["message"])
        self.assertEqual(result["progress"], 0.5)
        self.assertEqual(result["score"], 1200 / 0.02)
        self.assertEqual(result["errors"], 0)
        self.assert_closed()

    def test_final_pipe_read_completes_target_before_deadline(self):
        self.process.stdout.read.side_effect = [b"R", b"." * 2399, None, b".100019000000"]
        with patch.object(bm, "time") as clock:
            clock.monotonic.side_effect = [100, 100, 100, 100.03, 100.03, 100.03, 100.03]
            result = self.run_once(millions=120)
        self.assertEqual(result["state"], "finished")
        self.assertAlmostEqual(result["elapsed"], 0.019)
        self.assertEqual(result["progress"], 1.0)

    def test_incomplete_or_late_finish_time_is_rejected(self):
        for stamp in (b"", b"102x", b"99000000000", b"111000000000"):
            with self.subTest(stamp=stamp), patch.object(bm, "time") as clock:
                clock.monotonic.return_value = 100.0
                self.process.stdout.read.side_effect = io.BytesIO(b"R" + b"." * 2400 + stamp).read
                result = self.run_once(10, millions=120)
                self.assertEqual(result["state"], "error")
                self.assertGreaterEqual(result["score"], 0)

    def test_fixed_workload_validation_failure(self):
        self.process.stdout.read.side_effect = io.BytesIO(b"R...!").read
        result = self.run_once(millions=120)
        self.assertEqual(result["state"], "error")
        self.assertEqual(result["errors"], 1)
        self.assertIn("校验失败", result["message"])
        self.assertAlmostEqual(result["progress"], 3 / 2400)

    def test_fixed_workload_progress_and_cancellation(self):
        self.process.stdout.read.side_effect = io.BytesIO(b"R" + b"." * 600).read
        samples = []

        def sample():
            samples.append(self.bench.poll())
            if len(samples) == 3:
                self.bench._cancel.set()
            return "61000"

        self.sensor.read_text.side_effect = sample
        result = self.run_once(2, millions=120, variable=True)
        self.assertEqual(samples[2]["state"], "running")
        self.assertEqual(samples[2]["progress"], 0.25)
        self.assertEqual(result["state"], "stopped")
        self.assertEqual(result["progress"], 0.25)
        self.assert_closed()

    def test_fixed_workload_temperature_stop(self):
        self.sensor.read_text.side_effect = ["65000", "68000", "93000"]
        result = self.run_once(2, millions=960, variable=True)
        self.assertEqual(result["state"], "stopped")
        self.assertEqual(result["peak_temp"], 93)
        self.assertAlmostEqual(result["progress"], 4 / 19200)
        self.assert_closed()

    def test_fixed_workload_rejects_excess_calculations(self):
        self.process.stdout.read.side_effect = io.BytesIO(b"R" + b"." * 2401).read
        result = self.run_once(millions=120)
        self.assertEqual(result["state"], "error")
        self.assertLessEqual(result["progress"], 1)

    def test_finished_without_polling(self):
        self.sensor.read_text.side_effect = ["61000", "83500", "67000"]
        result = self.run_once()
        self.assertEqual(result["state"], "finished")
        self.assertEqual(result["peak_temp"], 83.5)
        self.assertEqual(result["elapsed"], 0.02)
        self.assertEqual(result["progress"], 1.0)
        self.assertAlmostEqual(result["score"], 4 / 0.02)
        self.assertEqual(result["errors"], 0)
        self.assert_closed()

    def test_stop_and_restart(self):
        self.bench.start(1, 2)
        self.assertEqual(self.bench.poll()["state"], "running")
        with self.assertRaises(RuntimeError):
            self.bench.start(1, 1)
        self.bench.stop()
        self.bench.stop()
        self.assertEqual(self.bench.poll()["state"], "stopped")
        self.sensor.read_text.return_value = "94000"
        result = self.run_once()
        self.assertEqual(result["peak_temp"], 94)
        self.assertEqual(result["score"], 0)

    def test_hot_at_start(self):
        self.sensor.read_text.return_value = "93000"
        result = self.run_once()
        self.assertEqual(result["state"], "stopped")
        self.assertEqual(result["peak_temp"], 93)
        self.spawn.assert_not_called()

    def test_hot_while_running(self):
        self.sensor.read_text.side_effect = ["65000", "92999", "93000"]
        result = self.run_once(2)
        self.assertEqual(result["state"], "stopped")
        self.assertEqual(result["peak_temp"], 93)
        self.assertLess(result["elapsed"], 2)
        self.assert_closed()

    def test_missing_sensor(self):
        self.sensors.return_value = []
        self.assertEqual(self.run_once()["state"], "error")
        self.spawn.assert_not_called()

    def test_unreadable_sensor_during_run(self):
        self.sensor.read_text.side_effect = ["67000", "69000", OSError()]
        result = self.run_once(2)
        self.assertEqual(result["state"], "error")
        self.assertEqual(result["peak_temp"], 69)
        self.assert_closed()

    def test_sensor_data_invalid(self):
        self.sensor.read_text.return_value = "N/A"
        self.assertEqual(self.run_once()["state"], "error")
        self.spawn.assert_not_called()

    def test_no_complete_calculation(self):
        self.process.stdout.read.side_effect = io.BytesIO(b"R").read
        result = self.run_once()
        self.assertEqual(result["state"], "error")
        self.assertEqual(result["score"], 0)
        self.assert_closed()

    def test_wrong_result(self):
        self.process.stdout.read.side_effect = io.BytesIO(b"R!").read
        result = self.run_once()
        self.assertEqual(result["state"], "error")
        self.assertEqual(result["errors"], 1)
        self.assertEqual(result["score"], 0)
        self.assert_closed()

    def test_spawn_failure(self):
        self.spawn.side_effect = OSError()
        self.assertEqual(self.run_once()["state"], "error")

    def test_worker_exited_early(self):
        self.process.poll.return_value = 1
        self.process.returncode = 1
        self.assertEqual(self.run_once(2)["state"], "error")
        self.assert_closed()

    def test_unresponsive_worker(self):
        self.process.wait.side_effect = [subprocess.TimeoutExpired("worker", 0.5), -9]
        self.process.returncode = -9
        self.assertEqual(self.run_once()["state"], "error")
        self.process.kill.assert_called_once()
        self.assert_closed()


if __name__ == "__main__":
    unittest.main()
