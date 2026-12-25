"""Linux CPU 性能测试。score 为每秒通过校验的平方和计算次数。

每次计算从 1 到 50,000 的整数平方和。多个进程的完成次数相加，
计时从所有进程准备完成时开始。GUI 可每 250 ms 调用一次 poll()。
progress 在定量模式下按已校验的整数个数计算，在定时模式下按已用时间计算。
errors 仅统计计算结果与参考值不符的次数。温度达到 93 °C 时停止测试，
无法读取温度时返回 error 状态。
"""

import atexit
import math
import os
import random
import select
import subprocess
import sys
import threading
import time
from pathlib import Path

_HWMON = Path("/sys/class/hwmon")
_LIMIT = 93.0
_TERMS = 50_000
_PERIOD = 0.2
_REFERENCE = 41_667_916_675_000  # n(n+1)(2n+1)/6


def _sensors():
    paths = []
    for device in _HWMON.glob("hwmon*"):
        try:
            name = (device / "name").read_text().strip()
        except OSError:
            continue
        if name == "coretemp":
            paths.extend(device.glob("temp*_input"))
    return paths


def _temperature(paths):
    if not paths:
        raise RuntimeError("未找到 coretemp 温度传感器。")
    try:
        return max(int(path.read_text()) for path in paths) / 1000
    except (OSError, ValueError, OverflowError) as exc:
        raise RuntimeError("无法读取 coretemp 温度。") from exc


def _calculate():
    total = 0
    for i in range(1, _TERMS + 1):
        total += i * i
    return total


def _quotas(threads, millions):
    """按完整的平方和计算次数分配工作。零表示仅按时长运行。"""
    total = (millions or 0) * 1_000_000 // _TERMS
    base, extra = divmod(total, threads)
    return [base + (i < extra) for i in range(threads)]


def _worker():
    os.nice(10)
    control = select.poll()
    control.register(0, select.POLLIN)
    os.write(1, b"R")
    line = sys.stdin.buffer.readline()
    if not line:
        return
    start, end, limit, seed = line.split()
    started, deadline = float(start), float(end)
    quota, seed = int(limit), int(seed)
    count = 0
    period = -1
    while not control.poll(0):
        now = time.monotonic()
        if now >= deadline:
            return
        if seed >= 0:
            # 各进程共享起点和随机种子，使总负载按相同的节奏变化。
            index = int((now - started) / _PERIOD)
            if index != period:
                period = index
                duty = random.Random(seed + index).uniform(0.1, 0.9)
                busy_until = started + (index + duty) * _PERIOD
                next_period = started + (index + 1) * _PERIOD
            if now >= busy_until:
                # 管道关闭会立即结束等待，包括父进程意外退出的情况。
                wait = min(deadline, next_period) - now
                if control.poll(max(1, math.ceil(wait * 1000))):
                    return
                continue
        if _calculate() != _REFERENCE:
            os.write(1, b"!")
            return
        completed = time.monotonic()
        if completed > deadline:
            return
        count += 1
        if count == quota:
            # 最后一个完成标记后附加单调时钟读数（纳秒），供主进程计时。
            os.write(1, f".{round(completed * 1e9)}".encode())
            return
        os.write(1, b".")


def _spawn():
    # 独立启动此文件，避免子进程再次执行 GUI 入口。
    return subprocess.Popen(
        [sys.executable, "-I", "-B", "-S", os.path.abspath(__file__), "--worker"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    )


def _prepare(processes, threads, cancel):
    for _ in range(threads):
        if cancel.is_set():
            return
        process = _spawn()
        processes.append(process)
        os.set_blocking(process.stdout.fileno(), False)

    # 每个工作进程发送 R 后等待统一的截止时间，启动耗时不计入分数。
    timeout = time.monotonic() + 10
    for process in processes:
        while process.stdout.read(1) != b"R":
            if process.poll() is not None:
                raise RuntimeError("工作进程启动失败。")
            if time.monotonic() >= timeout:
                raise RuntimeError("工作进程启动超时。")
            if cancel.wait(0.01):
                return


def _shutdown(processes):
    for process in processes:
        process.stdin.close()
    deadline = time.monotonic() + 0.5
    for process in processes:
        try:
            process.wait(timeout=max(0, deadline - time.monotonic()))
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def _snapshot(state, message, elapsed=0.0, count=0, errors=0, peak=None, progress=0.0):
    return dict(
        state=state,
        message=message,
        elapsed=elapsed,
        score=count / elapsed if elapsed else 0.0,
        errors=errors,
        peak_temp=peak,
        progress=min(1.0, max(0.0, progress)),
    )


class Benchmark:
    """从 GUI 线程调用。peak_temp 在取得首次读数前为 None，单位为 °C。"""

    def __init__(self):
        self._result = _snapshot("idle", "等待开始测试。")
        self._thread = None
        self._cancel = threading.Event()

    def start(self, threads, seconds, *, millions=None, variable=False):
        """seconds 为最长运行秒数。millions 为所有进程合计的百万整数数目。

        millions 可选 120、960、7680，省略时按时长运行。
        variable 为 True 时每 200 ms 随机
        选择 10% 至 90% 的占空比，等待时间也计入测试用时。
        """
        if self._result["state"] == "running":
            raise RuntimeError("测试正在运行。")
        limit = min(16, len(os.sched_getaffinity(0)))
        if type(threads) is not int or not 1 <= threads <= limit:
            raise ValueError(f"线程数应为 1 至 {limit} 的整数。")
        if (
            type(seconds) not in (int, float)
            or seconds <= 0
            or seconds > sys.float_info.max
            or not math.isfinite(seconds)
        ):
            raise ValueError("测试时长应为有限的正数，单位为秒。")

        if millions is not None and (type(millions) is not int or millions not in (120, 960, 7680)):
            raise ValueError("定量测试仅支持 120、960 或 7680 百万个整数。")
        if type(variable) is not bool:
            raise ValueError("variable 必须为布尔值。")

        self._cancel.clear()
        self._result = _snapshot("running", "正在检查温度并准备工作进程。")
        self._thread = threading.Thread(
            target=self._run, args=(threads, float(seconds), millions, variable), daemon=True
        )
        atexit.register(self.stop)
        try:
            self._thread.start()
        except RuntimeError:
            atexit.unregister(self.stop)
            self._thread = None
            self._result = _snapshot("error", "无法启动测试线程。")

    def poll(self):
        """返回最近一次测量结果。停止和温度保护独立于 GUI 的轮询。"""
        return self._result.copy()

    def stop(self):
        """请求停止，等待工作进程退出并回收资源。可重复调用。"""
        self._cancel.set()
        if self._thread is not None:
            self._thread.join()

    def _run(self, threads, seconds, millions, variable):
        processes = []
        quotas = _quotas(threads, millions)
        target = sum(quotas)
        counts = [0] * threads
        timestamps = [bytearray() for _ in quotas]
        peak = started = None
        errors = 0
        state, message = "stopped", "测试已停止。"

        def collect():
            nonlocal errors
            for i, process in enumerate(processes):
                data = process.stdout.read() or b""
                counts[i] += data.count(b".")
                errors += data.count(b"!")
                timestamps[i].extend(data.lstrip(b".!"))

        def publish(status, text, elapsed):
            count = sum(counts)
            progress = count / target if target else elapsed / seconds
            self._result = _snapshot(status, text, elapsed, count, errors, peak, progress)

        def should_stop():
            nonlocal peak, message
            if self._cancel.is_set():
                return True
            current = _temperature(paths)
            peak = current if peak is None else max(peak, current)
            if current >= _LIMIT:
                message = f"处理器温度达到 {current:.1f} °C，已停止测试。"
                return True
            return False

        try:
            paths = _sensors()
            if should_stop():
                return
            _prepare(processes, threads, self._cancel)
            if should_stop():
                return

            seed = random.getrandbits(32) if variable else -1
            started = time.monotonic()
            deadline = started + seconds
            for process, quota in zip(processes, quotas):
                process.stdin.write(f"{started} {deadline} {quota} {seed}\n".encode())

            while True:
                # 先获取退出状态，再读取输出，确保已退出进程的最后一次计算被统计。
                codes = [p.poll() for p in processes]
                collect()
                if errors:
                    break
                now = time.monotonic()
                if target and any(c > q for c, q in zip(counts, quotas)):
                    raise RuntimeError("工作进程超过指定计算次数。")
                if now >= deadline or (target and counts == quotas):
                    state, message = "finished", "测试完成，计算校验通过。"
                    break
                if any(
                    code is not None and (code or not target or counts[i] != quotas[i])
                    for i, code in enumerate(codes)
                ):
                    raise RuntimeError("工作进程提前退出。")
                publish("running", "正在测试，分数单位为次/秒。", now - started)
                self._cancel.wait(min(0.1, deadline - now))
                if should_stop():
                    break
        except RuntimeError as exc:
            state, message = "error", str(exc)
        except OSError:
            state, message = "error", "无法启动工作进程或与其通信。"
        finally:
            elapsed = min(seconds, time.monotonic() - started) if started is not None else 0.0
            _shutdown(processes)
            try:
                collect()
            except OSError:
                state, message = "error", "无法读取工作进程的计算结果。"
            for process in processes:
                process.stdout.close()
            if errors:
                state, message = "error", f"平方和计算校验失败 {errors} 次。"
            elif any(p.returncode for p in processes):
                state, message = "error", "工作进程异常退出。"
            elif state == "finished" and target:
                if counts != quotas:
                    state = "error"
                    message = f"测试超时，已校验 {sum(counts) * _TERMS:,} 个整数，未完成指定计算量。"
                elif not all(t.isdigit() and len(t) <= 20 for t in timestamps):
                    state, message = "error", "无法读取定量测试的完成时间。"
                else:
                    times = [int(t) / 1e9 for t in timestamps]
                    if min(times) <= started or max(times) > deadline + 1e-9:
                        state, message = "error", "工作进程的完成时间超出测试范围。"
                    else:
                        elapsed = min(seconds, max(times) - started)
            elif state == "finished":
                elapsed = seconds
                if not sum(counts):
                    state, message = "error", "未完成一次计算，请延长测试时间。"
            atexit.unregister(self.stop)
            publish(state, message, elapsed)


if __name__ == "__main__" and sys.argv[1:] == ["--worker"]:
    _worker()
