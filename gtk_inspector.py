# ruff: noqa: E402
# SPDX-License-Identifier: GPL-3.0-only
"""Read-only telemetry views and system power profile requests."""

import gi

from i18n import tr

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk, Pango

from gtk_controls import button, group, note, page_body
from gtk_specs import limit_list, limit_name
from gtk_style import reading
from peripherals import nvidia_clock_reasons

_DOMAINS = {
    "CORE": tr("处理器核心", "CPU cores"),
    "GPU": tr("集成显卡", "Integrated GPU"),
    "RING": tr("环形总线", "Ring bus"),
}
_NVIDIA_REASONS = {
    "idle": tr("显卡空闲", "GPU idle"),
    "application_clock": tr("应用设置的频率", "Application clock setting"),
    "power": tr("功率上限", "Power limit"),
    "hardware": tr("硬件降频", "Hardware slowdown"),
    "sync_boost": tr("同步加速", "Sync boost"),
    "temperature": tr("温度限制", "Thermal limit"),
    "hardware_temperature": tr("硬件温度限制", "Hardware thermal limit"),
    "power_brake": tr("外部供电限制", "External power brake"),
    "display_clock": tr("显示频率设置", "Display clock setting"),
    "board": tr("显卡板卡限制", "GPU board limit"),
    "reliability": tr("可靠性限制", "Reliability limit"),
}


def _fmt(value, digits=0):
    return "—" if value is None else f"{value:.{digits}f}"


def stats(data, columns):
    return "    ".join(
        f"{name}  {_fmt(data.get(key), digits)}{unit}" for key, name, digits, unit in columns
    )


def _column(spacing=16):
    return Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=spacing)


def _label(*styles):
    return Gtk.Label(wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, xalign=0, css_classes=list(styles))


class Grid(Gtk.Box):
    """A selectable table with a fixed header and reusable cells."""

    def __init__(self, names):
        super().__init__(
            orientation=Gtk.Orientation.VERTICAL, css_classes=["card"], overflow=Gtk.Overflow.HIDDEN
        )
        self.names = names
        self.rows = []
        header, labels = self._line()
        for cell, title in zip(labels, names):
            cell.set_label(title)
            cell.add_css_class("heading")
        self.append(header)
        self.append(Gtk.Separator())
        self.listing = Gtk.ListBox(show_separators=True, css_classes=["background"])
        self.listing.set_placeholder(
            Gtk.Label(
                label=tr("暂无采样数据", "No samples yet"),
                margin_top=16,
                margin_bottom=16,
                css_classes=["dim-label"],
            )
        )
        self.append(self.listing)

    def _line(self):
        line = Gtk.Box(homogeneous=True, margin_top=6, margin_bottom=6)
        cells = []
        for name in self.names:
            cell = Gtk.Label(
                ellipsize=Pango.EllipsizeMode.END, hexpand=True, css_classes=["caption", "numeric"]
            )
            cell.update_property([Gtk.AccessibleProperty.LABEL], [name.replace("\n", " ")])
            line.append(cell)
            cells.append(cell)
        return line, cells

    def populate(self, rows):
        while len(self.rows) > len(rows):
            self.listing.remove(self.listing.get_row_at_index(len(self.rows) - 1))
            self.rows.pop()
        for i, values in enumerate(rows):
            if i == len(self.rows):
                line, cells = self._line()
                self.rows.append(cells)
                self.listing.append(Gtk.ListBoxRow(child=line, activatable=False))
            for cell, value in zip(self.rows[i], values):
                text = str(value)
                if cell.get_label() != text:
                    cell.set_label(text)
                    cell.set_tooltip_text(text)


class Inspector(Gtk.ScrolledWindow):
    def __init__(self):
        super().__init__()
        self.maxima = {}
        self.history = {}
        self.latest = {}
        self.gpus = []
        body = page_body(self)
        body.set_spacing(16)
        self.stack = Gtk.Stack(
            vhomogeneous=False,
            transition_type=Gtk.StackTransitionType.SLIDE_LEFT_RIGHT,
            transition_duration=200,
            interpolate_size=True,
        )
        bar = Gtk.Box(spacing=8)
        bar.append(Gtk.StackSwitcher(stack=self.stack, hexpand=True, halign=Gtk.Align.START))
        bar.append(button(tr("清除本次记录", "Clear history"), self.reset))
        body.append(bar)
        body.append(self.stack)
        self._threads()
        self._residencies()
        self._limits()
        self.stack.connect("notify::visible-child", lambda *_: self._render())
        self.connect("map", lambda *_: self._render())
        self._render()

    def _threads(self):
        page = _column()
        self.stack.add_titled(page, "threads", tr("逻辑处理器", "Threads"))
        self.summary = _label("caption", "accent", "numeric")
        page.append(self.summary)
        self.threads = Grid(
            (
                tr("线程", "Thread"),
                tr("核心", "Core"),
                tr("频率\nMHz", "Clock\nMHz"),
                tr("倍率", "Ratio"),
                tr("负载\n%", "Load\n%"),
                "C0\n%",
                "VID\nV",
                tr("调制\n%", "Mod.\n%"),
                tr("温度\n°C", "Temp.\n°C"),
                "DTS\n°C",
                tr("最高\n°C", "Peak\n°C"),
            )
        )
        page.append(self.threads)
        help_text = _label("caption", "dim-label")
        help_text.set_label(
            tr(
                "频率为处理器工作时的平均值，倍率为当前值。DTS 表示距离 TjMax 还有多少度。",
                "Clock speed is averaged over active time. The ratio is the current value. DTS shows how many degrees remain before TjMax.",
            )
        )
        page.append(help_text)

    def _residencies(self):
        page = _column()
        self.stack.add_titled(page, "states", tr("C 状态", "C-states"))
        self.tables = []
        for title, name, kind, levels in (
            (tr("物理核心驻留时间占比", "Core residency"), tr("核心", "Core"), "cores", (1, 3, 6, 7)),
            (
                tr("封装驻留时间占比", "Package residency"),
                tr("封装", "Package"),
                "packages",
                (2, 3, 6, 7, 8, 9, 10),
            ),
        ):
            section = group(page, title)
            table = Grid([name] + [f"C{n} %" for n in levels])
            section.add(table)
            self.tables.append((table, kind, levels))
        self.cores, self.pkg = (item[0] for item in self.tables)
        section = group(page, tr("封装功耗与温度限制", "Package power and thermal throttling"))
        self.power = note(section)
        self.power.set_css_classes(["accent", "numeric"])
        self.thermal = note(section)
        note(
            section,
            tr(
                "C0 表示处理器正在工作。空闲状态的编号越大，通常越省电，唤醒也越慢。",
                "C0 means the CPU is active. Higher idle states usually save more power and take longer to wake from.",
            ),
        )

    def _limits(self):
        page = _column()
        self.stack.add_titled(page, "limits", tr("限制原因", "Limits"))
        self.reasons = {}
        for domain, title in _DOMAINS.items():
            code = Gtk.Label(css_classes=["caption", "monospace", "dim-label"])
            section = group(page, f"{title} · {domain}", suffix=code)
            rows = []
            for name in (
                tr("当前", "Current"),
                tr("本次记录", "This session"),
                tr("硬件记录", "Hardware log"),
            ):
                row = Adw.ActionRow(title=name, use_markup=False)
                value = _label("caption")
                value.set_justify(Gtk.Justification.RIGHT)
                value.set_xalign(1)
                value.set_selectable(True)
                reading(value)
                value.set_hexpand(True)
                row.add_suffix(value)
                section.add(row)
                rows.append(value)
            self.reasons[domain] = (code, *rows)
        self.nvidia = _column()
        self.nvidia_rows = {}
        page.append(self.nvidia)
        explanation = _label("caption", "dim-label")
        explanation.set_label(
            tr(
                "本次记录显示各项限制最近出现的时间。硬件记录由处理器保存。",
                "This session shows when each limit last occurred. The CPU stores the hardware log.",
            )
        )
        page.append(explanation)

    def select(self, index):
        self.stack.set_visible_child_name(("threads", "states", "limits")[index])

    def reset(self):
        self.maxima.clear()
        self.history.clear()
        self.feed(self.latest)

    def feed(self, r, *, devices=None, render=True):
        self.latest = r
        if devices is not None:
            self.gpus = [g for g in devices.get("gpus", ()) if g.get("vendor") == "NVIDIA"]
        for thread in r.get("threads", ()):
            temp = thread.get("temp")
            if temp is not None:
                key = thread["id"]
                self.maxima[key] = max(temp, self.maxima.get(key, temp))
        for domain, reason in r.get("limit_reasons", {}).items():
            for active in reason.get("active", ()):
                self.history.setdefault(domain, {})[active] = r.get("time", "—")
        for gpu in self.gpus:
            if gpu.get("state") == "active":
                for reason in nvidia_clock_reasons(gpu.get("clock_reasons")):
                    key = "NVIDIA:" + (gpu.get("pci") or gpu.get("name") or "GPU")
                    self.history.setdefault(key, {})[reason] = r.get("time", "—")
        if render:
            self._render()

    def _render(self):
        page = self.stack.get_visible_child_name()
        if page == "threads":
            self._render_threads(self.latest)
        elif page == "states":
            self._render_states(self.latest)
        else:
            self._render_limits(self.latest)

    def _render_threads(self, r):
        self.summary.set_label(
            stats(
                r,
                (
                    ("bclk", "BCLK", 2, " MHz"),
                    ("multiplier", tr("平均倍率", "Average ratio"), 2, " ×"),
                    ("vid", tr("最高 VID", "Peak VID"), 3, " V"),
                    ("tjmax", "TjMax", 0, " °C"),
                ),
            )
        )
        cols = (
            ("mhz", 0),
            ("multiplier", 0),
            ("load", 1),
            ("c0", 1),
            ("vid", 3),
            ("mod", 1),
            ("temp", 0),
            ("dts", 0),
        )
        self.threads.populate(
            [
                [
                    t["id"],
                    t.get("core", "—"),
                    *(_fmt(t.get(k), n) for k, n in cols),
                    _fmt(self.maxima.get(t["id"])),
                ]
                for t in r.get("threads", ())
            ]
        )

    def _render_states(self, r):
        for table, kind, levels in self.tables:
            table.populate(
                [
                    [s["id"]] + [_fmt(s.get("cstates", {}).get(f"C{n}"), 2) for n in levels]
                    for s in r.get(kind, ())
                ]
            )
        self.power.set_label(
            stats(
                r.get("power", {}),
                (
                    ("package", tr("封装", "Package"), 2, " W"),
                    ("core", tr("核心", "Core"), 2, " W"),
                    ("uncore", tr("非核心", "Uncore"), 2, " W"),
                    ("dram", tr("内存", "DRAM"), 2, " W"),
                    ("psys", tr("平台", "Platform"), 2, " W"),
                ),
            )
        )
        packages = r.get("packages", ())
        lines = []
        for package in packages or [{}]:
            prefix = (
                tr("封装 {}", "Package {}").format(package["id"])
                if len(packages) > 1
                else tr("封装", "Package")
            )
            readings = stats(
                package.get("throttle", {}),
                (
                    ("count", tr("次数", "Count"), 0, ""),
                    ("total_time_ms", tr("累计", "Total"), 0, " ms"),
                    ("max_time_ms", tr("最长", "Longest"), 0, " ms"),
                ),
            )
            lines.append(tr("{}温度限制    {}", "{} thermal throttling    {}").format(prefix, readings))
        self.thermal.set_label("\n".join(lines))

    def _render_limits(self, r):
        for domain, (code, current, past, log) in self.reasons.items():
            reason = r.get("limit_reasons", {}).get(domain, {})
            raw = reason.get("raw")
            empty = tr("无", "None") if raw is not None else "—"
            code.set_label(f"0x{raw:08X}" if raw is not None else tr("无法读取", "Unavailable"))
            active = reason.get("active", ())
            current.set_label(limit_list(active) or empty)
            current.set_css_classes(["warning"] if active else ["dim-label"])
            past.set_label(
                "\n".join(f"{limit_name(k)}    {v}" for k, v in self.history.get(domain, {}).items())
                or tr("无", "None")
            )
            log.set_label(limit_list(reason.get("logged", ())) or empty)
        present = set()
        for gpu in self.gpus:
            key = gpu.get("pci") or gpu.get("name") or "GPU"
            present.add(key)
            if key not in self.nvidia_rows:
                code = Gtk.Label(css_classes=["caption", "monospace", "dim-label"])
                section = group(self.nvidia, gpu.get("name") or "NVIDIA GPU", suffix=code)
                labels = []
                for title in (tr("当前", "Current"), tr("本次记录", "This session")):
                    row = Adw.ActionRow(title=title, use_markup=False)
                    value = _label("caption")
                    value.set_justify(Gtk.Justification.RIGHT)
                    value.set_xalign(1)
                    value.set_selectable(True)
                    reading(value)
                    row.add_suffix(value)
                    section.add(row)
                    labels.append(value)
                self.nvidia_rows[key] = (section, code, *labels)
            section, code, current, past = self.nvidia_rows[key]
            section.set_title(gpu.get("name") or "NVIDIA GPU")
            raw = gpu.get("clock_reasons") if gpu.get("state") == "active" else None
            valid = type(raw) is int and 0 <= raw < 1 << 64
            active = nvidia_clock_reasons(raw)
            code.set_label(f"0x{raw:X}" if valid else tr("无法读取", "Unavailable"))
            current.set_label(
                "\n".join(_NVIDIA_REASONS.get(name, name) for name in active)
                or (tr("无", "None") if valid else tr("暂无数据", "No data"))
            )
            current.set_css_classes(
                ["warning"] if any(name != "idle" for name in active) else ["dim-label"]
            )
            past.set_label(
                "\n".join(
                    f"{_NVIDIA_REASONS.get(name, name)}    {when}"
                    for name, when in self.history.get("NVIDIA:" + key, {}).items()
                )
                or tr("无", "None")
            )
        for key in self.nvidia_rows.keys() - present:
            section, *_ = self.nvidia_rows.pop(key)
            self.nvidia.remove(section)
