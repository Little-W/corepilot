"""Measure presented frames during continuous scrolling and animated previews."""

import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from unittest.mock import Mock

ROOT = Path(__file__).resolve().parents[1]
PAGES = ("services-page", "apps-page", "power", "preferences")
PREVIEWS = ("dell", "cooling", "dashboard")
INTERVAL_MS = 85
DURATION = 6


def cadence(times, hz):
    """Count complete display periods between distinct presentations."""
    intervals = [b - a for a, b in zip(times, times[1:])]
    periods = [max(1, round(dt * hz / 1_000_000)) for dt in intervals]
    longest = run = 0
    for count in periods:
        run = (run + 1) if count == 1 else 0
        longest = max(longest, run)
    return dict(
        single_refresh_pct=round(100 * periods.count(1) / len(periods), 2),
        missed_refreshes=sum(periods) - len(periods),
        longest_run=longest,
        p99_ms=round(sorted(intervals)[math.ceil(0.99 * len(intervals)) - 1] / 1000, 2),
    )


def motion(samples):
    """Summarize steady movement, excluding acceleration after direction changes."""
    speeds = []
    reversals = 0
    stops = 0
    for (t0, (p0, d0, start0)), (t1, (p1, d1, start1)) in zip(samples, samples[1:]):
        if start1 != start0 or d1 != d0 or t0 - start1 < 200_000:
            continue
        distance = d1 * (p1 - p0)
        reversals += distance < 0
        stops += distance == 0
        speeds.append(distance * 1_000_000 / (t1 - t0))
    if not speeds:
        return {}
    speeds.sort()
    return dict(
        steady_intervals=len(speeds),
        reversed_frames=reversals,
        stationary_frames=stops,
        speed_p10_px_s=round(speeds[len(speeds) // 10], 1),
        speed_p90_px_s=round(speeds[len(speeds) * 9 // 10], 1),
    )


def scenarios(pages, compare):
    for page in pages:
        if page in PREVIEWS:
            yield page, "animation"
        else:
            yield page, "wheel"
            if compare:
                yield page, "scrollbar"


def measure(selected=PAGES, compare=False):
    sys.path.insert(0, str(ROOT))
    import gtk_runtime

    gtk_runtime.select()
    from gi.repository import GLib

    import app

    transport = Mock(ready=True)
    desktop = app.setup(
        app.gtk_host.application(),
        factory=lambda a, w, cmd: app.Window(a, w, transport=lambda *_: transport),
    )
    runs = list(scenarios(selected, compare))
    pages = iter(runs)
    results = []

    def setup():
        c = desktop.client
        c.win.set_default_size(1120, 660)
        c.receive({"op": "hello"})
        c.receive({"op": "take_power", "power_owner": {"active": True}})
        settings = dict(turbo=True, epp="balance_performance", epp_value=128, pl1=45, pl2=70)
        if any(p in ("dell", "cooling") for p in selected):
            from gtk_dell import _default_rgb

            rgb = _default_rgb()
            for zone in rgb["zones"]:
                zone.update(effect="wave", duration=420)
            settings.update(
                dell_rgb=rgb,
                dell_rgb_known=True,
                dell_rgb_available=True,
                dell_brightness=2,
                dell_fan_cpu=0,
                dell_fan_gpu=0,
                dell_fan_cpu_rpm=2400,
                dell_fan_gpu_rpm=2800,
            )
            c.hardware["fans"] = [{"name": "CPU", "rpm": 2400}, {"name": "GPU", "rpm": 2800}]
        c.receive(dict(op="read", settings=settings))

        def sample():
            phase = time.monotonic()
            c.receive(
                dict(
                    op="sample",
                    sample={
                        "load": 45 + 40 * math.sin(phase),
                        "mhz": 2800 + 1200 * math.sin(phase * 2),
                        "temp": 55 + 10 * math.cos(phase),
                        "watts": 35 + 25 * math.sin(phase * 1.5),
                    },
                )
            )
            return True

        GLib.timeout_add(250, sample)
        next_page()

    def next_page():
        run = next(pages, None)
        if run is None:
            desktop.quit()
            return
        page, mode = run
        desktop.client.open(page)
        GLib.timeout_add(1600, start, page, mode)

    def lists(widget):
        if isinstance(widget, app.Gtk.ScrolledWindow):
            yield widget
        else:
            for child in widget:
                yield from lists(child)

    def start(page, mode, positioned=False):
        c = desktop.client
        win = c.win
        area = next(lists(c.shell.stack.get_child_by_name(page)))
        adj = area.get_vscrollbar().get_adjustment()
        preview = page in PREVIEWS
        if not area.get_mapped() or (not preview and not 0 < adj.get_page_size() < adj.get_upper()):
            return True
        if page == "dell" and not c.dell.preview.get_mapped():
            raise RuntimeError("键盘预览未显示")
        # Exercise row recycling, including the middle of long lists.
        if not positioned and isinstance(area.get_child(), app.Gtk.ColumnView):
            adj.set_value(int((adj.get_upper() - adj.get_page_size()) * 0.35))
            GLib.timeout_add(300, start, page, mode, True)
            return False
        display = win.get_display().get_monitor_at_surface(win.get_surface())
        clock = win.get_frame_clock()
        size = (win.get_width(), win.get_height())
        frames = []
        direction = 1
        origin = time.monotonic()
        started = clock.get_frame_time()

        def presented(cl):
            frames.append((cl.get_current_timings(), adj.get_value(), direction, started))

        handler = clock.connect("after-paint", presented)

        def report():
            positions = {f.get_presentation_time(): (p, d, t) for f, p, d, t in frames}
            positions.pop(0, None)
            times = sorted(positions)
            if len(times) < 2:
                raise RuntimeError("当前显示环境未提供帧呈现时间")
            intervals = sorted((b - a) / 1000 for a, b in zip(times, times[1:]))
            hz = display.get_refresh_rate() / 1000
            result = dict(
                page=page,
                mode=mode,
                display=type(win.get_display()).__name__,
                size=size,
                resized=size != (win.get_width(), win.get_height()),
                hz=hz,
                renderer=type(win.get_renderer()).__name__,
                frames=len(times),
                duration_s=round((times[-1] - times[0]) / 1_000_000, 3),
                fps=round(1_000_000 * len(intervals) / (times[-1] - times[0]), 1),
                p95_ms=round(intervals[math.ceil(0.95 * len(intervals)) - 1], 2),
                max_ms=round(intervals[-1], 2),
                **(cadence(times, hz) if hz else {}),
                **({} if preview else motion(sorted(positions.items()))),
            )
            print(json.dumps(result), flush=True)
            results.append(result)
            next_page()

        previous_time = started
        position = adj.get_value()

        def scroll(*_):
            nonlocal direction, started, previous_time, position
            if time.monotonic() - origin >= DURATION:
                clock.disconnect(handler)
                # Allow the compositor to report the last presentation timestamps.
                GLib.timeout_add(300, report)
                return False
            if preview:
                return True
            distance = adj.get_page_size() ** (2 / 3)
            previous = direction
            if mode == "scrollbar":
                # Move the actual scrollbar adjustment at one notch per interval.
                now = clock.get_frame_time()
                movement = distance * max(0, now - previous_time) / (INTERVAL_MS * 1000)
                previous_time = now
                end = adj.get_upper() - adj.get_page_size()
                position = min(end, max(adj.get_lower(), position + direction * movement))
                adj.set_value(round(position))
                if position <= adj.get_lower() or position >= end:
                    direction = 1 if position <= adj.get_lower() else -1
                    started = now
                return True
            if adj.get_value() + distance >= adj.get_upper() - adj.get_page_size():
                direction = -1
            if adj.get_value() < distance:
                direction = 1
            if direction != previous:
                started = clock.get_frame_time()
            c.scroll.wheel_input(
                win, area, adj, direction, (GLib.get_monotonic_time() // 1000) & 0xFFFFFFFF
            )
            return True

        if mode == "scrollbar":
            win.add_tick_callback(scroll)
        else:
            scroll()
            GLib.timeout_add(INTERVAL_MS, scroll)
        return False

    GLib.timeout_add(3000, setup)
    GLib.timeout_add_seconds(10 + (DURATION + 4) * len(runs), desktop.quit)
    desktop.register(None)
    desktop.run(["corepilot"])
    return int(
        len(results) != len(runs)
        or any(r["duration_s"] < DURATION * 0.95 or r["resized"] for r in results)
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--child", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--pages", nargs="+", choices=(*PAGES, *PREVIEWS), default=PAGES)
    parser.add_argument("--intel", action="store_true", help="仅使用 Intel 核显的 Vulkan 驱动")
    parser.add_argument("--compare", action="store_true", help="在同一列表上比较滚轮和匀速移动滚动条")
    args = parser.parse_args()
    if args.child:
        sys.exit(measure(args.pages, args.compare))
    if not os.environ.get("WAYLAND_DISPLAY"):
        sys.exit("需要 Wayland 显示环境")
    with tempfile.TemporaryDirectory() as temp:
        env = os.environ.copy()
        if args.intel:
            driver = Path("/usr/share/vulkan/icd.d/intel_icd.x86_64.json")
            if not driver.is_file():
                sys.exit("未找到 Intel Vulkan 驱动")
            env.update(VK_DRIVER_FILES=str(driver), GSK_RENDERER="vulkan", GDK_DEBUG="vulkan")
        env.update(
            XDG_CONFIG_HOME=temp,
            XDG_CACHE_HOME=temp,
            GSETTINGS_BACKEND="memory",
            GDK_BACKEND="wayland",
            GTK_A11Y="none",
        )
        sys.exit(
            subprocess.call(
                ["dbus-run-session", "--", sys.executable, __file__, "--child", *sys.argv[1:]],
                env=env,
                cwd=ROOT,
            )
        )
