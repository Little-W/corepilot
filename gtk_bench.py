# ruff: noqa: E402
# SPDX-License-Identifier: GPL-3.0-only
"""CPU benchmark controls, live results and recent runs."""

import os
import re
from datetime import datetime

import gi

from i18n import is_english, tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango

from benchmark import Benchmark
from gtk_controls import Choice, button, group, note, number_row, page_body

_SIZES = {None: "按时长", 120: "120 M", 960: "960 M", 7680: "7680 M"}
_DURATIONS = {None: 30, 120: 60, 960: 300, 7680: 1800}
_STATES = {
    "finished": tr("完成", "Finished"),
    "stopped": tr("已停止", "Stopped"),
    "error": tr("异常", "Error"),
}
_METRICS = (
    ("score", tr("计算速度", "Speed"), 0, tr("次/秒", "runs/s")),
    ("elapsed", tr("用时", "Elapsed"), 1, tr("秒", "s")),
    ("peak_temp", tr("峰值温度", "Peak temperature"), 0, "°C"),
    ("errors", tr("校验错误", "Errors"), 0, tr("次", "count")),
)


# The worker and saved history use the same messages across client languages.
_MESSAGES = {
    "未找到 coretemp 温度传感器。": "No coretemp sensor found.",
    "无法读取 coretemp 温度。": "Could not read the coretemp sensor.",
    "工作进程启动失败。": "Could not start a worker.",
    "工作进程启动超时。": "A worker took too long to start.",
    "等待开始测试。": "Ready to start.",
    "测试正在运行。": "A test is already running.",
    "测试时长应为有限的正数，单位为秒。": "Enter a positive, finite duration in seconds.",
    "定量测试仅支持 120、960 或 7680 百万个整数。": "Choose 120 M, 960 M or 7680 M integers.",
    "variable 必须为布尔值。": "The variable option must be a boolean.",
    "正在检查温度并准备工作进程。": "Checking temperature and starting workers.",
    "无法启动测试线程。": "Could not start the test thread.",
    "测试已停止。": "Test stopped.",
    "工作进程超过指定计算次数。": "A worker exceeded its assigned run count.",
    "测试完成，计算校验通过。": "Test complete. All results verified.",
    "工作进程提前退出。": "A worker exited early.",
    "正在测试，分数单位为次/秒。": "Testing. The score is measured in runs per second.",
    "无法启动工作进程或与其通信。": "Could not start or contact a worker.",
    "无法读取工作进程的计算结果。": "Could not read the worker results.",
    "工作进程异常退出。": "A worker exited unexpectedly.",
    "无法读取定量测试的完成时间。": "Could not read the completion time.",
    "工作进程的完成时间超出测试范围。": "A worker finished outside the test period.",
    "未完成一次计算，请延长测试时间。": "No runs completed. Increase the time limit.",
}
_PATTERNS = (
    (r"线程数应为 1 至 (\d+) 的整数。", "Enter a thread count from 1 to {}."),
    (r"处理器温度达到 ([\d.]+) °C，已停止测试。", "Test stopped when the CPU reached {} °C."),
    (r"平方和计算校验失败 (\d+) 次。", "Sum of squares verification failures: {}."),
    (
        r"测试超时，已校验 ([\d,]+) 个整数，未完成指定计算量。",
        "Time limit reached after checking {} integers.",
    ),
)


def _message(text):
    if not text or not is_english():
        return text
    if text in _MESSAGES:
        return _MESSAGES[text]
    for pattern, template in _PATTERNS:
        match = re.fullmatch(pattern, text)
        if match:
            return template.format(match[1])
    return text


def _size(value):
    return tr(value, "Timed") if value == _SIZES[None] else value


def _number(value, digits=0):
    return "—" if value is None else f"{value:.{digits}f}"


class Bench(Gtk.ScrolledWindow):
    def __init__(self, records, on_change, notify):
        super().__init__()
        self.records = records
        self._on_change = on_change
        self._notify = notify
        self.job = Benchmark()
        self.running = False
        self._disabled = False
        body = page_body(self)
        self.action = button(tr("开始测试", "Start test"), self.toggle)
        self.action.add_css_class("suggested-action")
        self.options = group(body, tr("整数计算与校验", "Integer benchmark"), suffix=self.action)
        n = min(16, len(os.sched_getaffinity(0)))
        _, self.thread_scale, self.threads = number_row(
            self.options, tr("并行线程", "Threads"), 1, max(n, 2)
        )
        if n == 1:
            self.threads.set_range(1, 1)
            self.thread_scale.set_visible(False)
        self.threads.set_value(n)
        self.size_box = Choice(tr("计算规模", "Workload"))
        self.size_box.populate({key: _size(value) for key, value in _SIZES.items()}, None)
        self.options.add(self.size_box)
        _, self.time_scale, self.seconds = number_row(
            self.options, tr("时间上限", "Time limit"), 1, 3600, tr("秒", "s")
        )
        self.seconds.set_value(_DURATIONS[None])
        self.size_box.connect("notify::selected", self._size_changed)
        self.variable = Adw.SwitchRow(
            title=tr("随机改变负载", "Vary the load"),
            subtitle=tr(
                "每 200 毫秒改变计算与休息的时间比例",
                "Randomly adjust the ratio of work to rest every 200 ms",
            ),
        )
        self.options.add(self.variable)
        note(
            self.options,
            tr(
                "反复计算并核对 1 至 50,000 的整数平方和。1 M 表示一百万个整数。达到时间上限时测试会停止。",
                "Each run checks the sum of squares from 1 to 50,000. 1 M means one million integers. The test stops at the time limit.",
            ),
        )
        self.message = Gtk.Label(
            label=tr("等待开始测试。", "Ready to start."),
            wrap=True,
            wrap_mode=Pango.WrapMode.WORD_CHAR,
            xalign=0,
            hexpand=True,
        )
        self.percent = Gtk.Label(label="0%", css_classes=["numeric", "accent", "heading"])
        status = Gtk.Box(spacing=10)
        status.append(self.message)
        status.append(self.percent)
        live = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        live.append(status)
        self.bar = Gtk.ProgressBar()
        self.bar.update_property([Gtk.AccessibleProperty.LABEL], [tr("测试进度", "Test progress")])
        live.append(self.bar)
        self._animation = Adw.TimedAnimation.new(
            self.bar, 0, 1, 260, Adw.CallbackAnimationTarget.new(self.bar.set_fraction)
        )
        cards = Gtk.Box(homogeneous=True, spacing=8)
        self.metrics = []
        for _, title, _, unit in _METRICS:
            card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, css_classes=["card"])
            card.append(Gtk.Label(label=title, margin_top=12, css_classes=["caption", "dim-label"]))
            value = Gtk.Label(label="—", css_classes=["title-2", "numeric"])
            card.append(value)
            card.append(Gtk.Label(label=unit, margin_bottom=12, css_classes=["caption", "dim-label"]))
            self.metrics.append(value)
            cards.append(card)
        live.append(cards)
        live.append(
            Gtk.Label(
                label=tr(
                    "处理器温度达到 93 °C 时自动停止测试。请在相同的软件环境中比较成绩。",
                    "The test stops at 93 °C. Compare scores using the same software setup.",
                ),
                xalign=0,
                wrap=True,
                css_classes=["caption", "warning"],
            )
        )
        body.append(live)
        history = group(body, tr("最近的测试", "Recent tests"))
        self.lines = []
        for _ in range(4):
            row = Adw.ActionRow(use_markup=False)
            history.add(row)
            self.lines.append(row)
        self._show_records()
        self.connect("unrealize", lambda _: self.stop())

    def _size_changed(self, *_):
        self.seconds.set_value(_DURATIONS[self.size_box.value])

    def set_monitor_only(self, disabled):
        self._disabled = bool(disabled)
        self.action.set_sensitive(self.running or not self._disabled)

    def _set_running(self, running):
        self.running = running
        for field in (
            self.size_box,
            self.threads,
            self.seconds,
            self.variable,
            self.thread_scale,
            self.time_scale,
        ):
            field.set_sensitive(not running)
        self.action.set_label(tr("停止测试", "Stop test") if running else tr("开始测试", "Start test"))
        self.action.set_css_classes(["destructive-action" if running else "suggested-action"])
        self.action.set_sensitive(running or not self._disabled)

    def toggle(self):
        if self.running:
            self.stop()
            return
        if self._disabled:
            return
        threads = self.threads.get_value_as_int()
        variable = self.variable.get_active()
        size = self.size_box.value
        try:
            self.job.start(threads, self.seconds.get_value_as_int(), millions=size, variable=variable)
        except (ValueError, RuntimeError, OSError) as error:
            message = _message(str(error))
            self.message.set_label(message)
            self._notify(message)
            return
        self._run_options = dict(threads=threads, variable=variable, size=_SIZES[size])
        self._set_running(True)
        self.poll()

    def _progress(self, value):
        self.percent.set_label(f"{value:.0%}")
        if value <= self.bar.get_fraction() or not self.bar.get_mapped():
            self._animation.reset()
            self.bar.set_fraction(value)
        else:
            self._animation.set_value_from(self.bar.get_fraction())
            self._animation.set_value_to(value)
            self._animation.play()

    def poll(self):
        if not self.running:
            return
        result = self.job.poll()
        message = _message(result["message"])
        self.message.set_label(message)
        self._progress(result["progress"])
        for widget, (key, _, digits, _) in zip(self.metrics, _METRICS):
            widget.set_label(_number(result[key], digits))
        if result["state"] == "running":
            return
        self._set_running(False)
        record = dict(result, **self._run_options, time=datetime.now().strftime("%m-%d  %H:%M"))
        self.records.insert(0, record)
        del self.records[4:]
        self._show_records()
        self._on_change()
        self._notify(message)

    def stop(self):
        if self.running:
            self.job.stop()
            self.poll()

    def _show_records(self):
        for index, row in enumerate(self.lines):
            row.set_visible(index == 0 or index < len(self.records))
            if index >= len(self.records):
                row.set_title(tr("暂无测试记录", "No tests yet"))
                row.set_subtitle("")
                continue
            record = self.records[index]
            mode = (
                tr("随机负载", "Variable load")
                if record.get("variable")
                else tr("持续负载", "Steady load")
            )
            status = _STATES.get(record.get("state"), "—")
            threads = record.get("threads", "—")
            count = tr("{} 线程", "{} thread" if threads == 1 else "{} threads").format(threads)
            size = _size(record.get("size", _SIZES[None]))
            row.set_title(f"{record.get('time', '—')}    {mode}    {count}    {size}    {status}")
            row.set_subtitle(
                tr(
                    "{} 秒    {} 次/秒    峰值温度 {} °C    校验错误 {} 次",
                    "{} s    {} runs/s    Peak {} °C    Errors {}",
                ).format(
                    _number(record.get("elapsed"), 2),
                    _number(record.get("score")),
                    _number(record.get("peak_temp")),
                    record.get("errors", 0),
                )
            )
            row.set_tooltip_text(_message(record.get("message")))
