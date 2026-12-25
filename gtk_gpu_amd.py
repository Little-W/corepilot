"""AMD level editing based on LACT 30dc182, oc_page/clocks_frame.

Copyright (c) 2023 Ilya Zlobintsev. MIT license, see gpu/LICENSE.LACT.
"""

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402

from gtk_gpu_widgets import _field, _group, _spin  # noqa: E402
from i18n import tr  # noqa: E402


class AmdLevels:
    """Expose only voltage and frequency fields with ranges accepted by the driver."""

    def __init__(self, parent, table, config):
        self.fields = {}
        self.secondary = []
        self.expand = Gtk.CheckButton(label=tr("显示全部性能状态", "Show all performance states"))
        data = table.get("data") or {}
        limits = data.get("od_range") or {}
        self.config = config
        if table.get("kind") == "gcn":
            for domain, clock, title in (
                ("gpu", "sclk", tr("核心", "Core")),
                ("mem", "mclk", tr("显存", "VRAM")),
            ):
                points = data.get(clock + "_levels") or []
                self._group(
                    parent,
                    title,
                    domain,
                    points,
                    [limits.get(clock)] * len(points),
                    [limits.get("vddc")] * len(points),
                    True,
                )
        elif table.get("kind") == "rdna":
            self._group(
                parent,
                tr("核心", "Core"),
                "gpu",
                data.get("vddc_curve") or [],
                limits.get("curve_sclk_points") or [],
                limits.get("curve_voltage_points") or [],
                False,
            )
        if self.secondary:
            self.expand.connect("toggled", self._expand)
            self._expand()

    def _expand(self, *_):
        for row in self.secondary:
            row.set_visible(self.expand.get_active())

    def _group(self, parent, title, domain, points, freqs, volts, compact):
        key = domain + "_vf_curve"
        for field, caption, unit, ranges in (
            ("clockspeed", tr("频率", "Frequency"), "MHz", freqs),
            ("voltage", tr("电压", "Voltage"), "mV", volts),
        ):
            group = None
            for i in reversed(range(min(len(points), len(ranges)))):
                bounds = ranges[i] or {}
                if not isinstance(bounds, dict):
                    continue
                lo, hi = bounds.get("min"), bounds.get("max")
                config = (self.config.get(key) or {}).get(str(i)) or {}
                value = config.get(field, points[i].get(field))
                if (
                    not all(type(n) is int for n in (lo, hi, value))
                    or not lo <= value <= hi
                    or lo == hi
                ):
                    continue
                if group is None:
                    group = _group(parent, tr("{}曲线 · {}", "{} curve · {}").format(title, caption))
                enabled = Gtk.CheckButton(active=field in config)
                spin = _spin(lo, hi, value)
                slider = Gtk.Scale(
                    orientation=Gtk.Orientation.HORIZONTAL,
                    adjustment=spin.get_adjustment(),
                    hexpand=True,
                    width_request=110,
                    draw_value=False,
                )
                slider.set_round_digits(0)
                row = _field(
                    group,
                    f"P{i}" if compact else tr("第 {} 点", "Point {}").format(i + 1),
                    slider,
                    spin,
                    Gtk.Label(label=unit),
                    subtitle=tr("{} 至 {}", "{} to {}").format(lo, hi),
                    check=enabled,
                )
                if compact and 0 < i < len(points) - 1:
                    if not self.secondary:
                        group.set_header_suffix(self.expand)
                    self.secondary.append(row)
                spin.connect("value-changed", self._edited, enabled, value, field in config)
                self.fields[key, str(i), field] = (enabled, spin, enabled.get_active(), value)

    @staticmethod
    def _edited(spin, enabled, initial, configured):
        enabled.set_active(configured or spin.get_value_as_int() != initial)

    def apply_to(self, config):
        for (key, index, field), (enabled, spin, checked, value) in self.fields.items():
            current = spin.get_value_as_int()
            if enabled.get_active() == checked and current == value:
                continue
            if enabled.get_active():
                config.setdefault(key, {}).setdefault(index, {})[field] = current
            else:
                points = config.get(key, {})
                point = points.get(index, {})
                point.pop(field, None)
                if not point:
                    points.pop(index, None)
                if not points:
                    config.pop(key, None)
