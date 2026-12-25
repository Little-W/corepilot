# SPDX-License-Identifier: GPL-3.0-only
"""在 Mission Center 的资源图表上提供统一的设备资料入口。"""

import re

import gi

from i18n import tr

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402

from gtk_host import children, widgets  # noqa: E402

# 使用原生页面的标识和标题控件。风扇和电池的名称用于区分同类设备。
_HEADERS = {
    "PerformancePageCpu": ("cpu_name", "cpu"),
    "PerformancePageMemory": ("total_ram", "memory"),
    "PerformancePageGpu": ("device_name", "graphics"),
    "PerformancePageBattery": ("title_battery_model", "power"),
    "PerformancePageFan": ("title_temp_name", "power"),
}
_GPU = re.compile(r"gpu-([0-9a-f]{4}:[0-9a-f]{2}:[01][0-9a-f]\.[0-7])", re.I)


def _hide(widget, *_):
    if widget.get_visible():
        widget.set_visible(False)


def _hide_rows(fields, names):
    """根据数值控件所在的网格行找到对应标题，保留其他行和原生数据绑定。"""
    for name in names:
        value = fields.get(name)
        if not isinstance(value, Gtk.Label):
            continue
        grid = value.get_parent()
        if not isinstance(grid, Gtk.Grid):
            continue
        row = grid.query_child(value).row
        for cell in children(grid):
            if isinstance(cell, Gtk.Label) and grid.query_child(cell).row == row:
                if not hasattr(cell, "_resources_hidden"):
                    cell._resources_hidden = cell.connect("notify::visible", _hide)
                _hide(cell)


def _details(bar, _prop, stack):
    root = bar.get_child()
    current = stack.get_visible_child()
    if root is None or current is None:
        return
    page_id = Gtk.Buildable.get_buildable_id(current)
    if page_id not in _HEADERS:
        return
    fields = widgets(root)
    if page_id == "PerformancePageCpu" and "virt_proc" in fields:
        _hide_rows(
            fields,
            (
                "base_speed",
                "sockets",
                "virt_proc",
                "l1_cache",
                "l2_cache",
                "l3_cache",
                "cpufreq_driver",
                "cpufreq_governor",
                "energy_performance_preference",
            ),
        )
    elif page_id == "PerformancePageMemory" and "slots_used" in fields:
        _hide_rows(fields, ("speed", "slots_used", "form_factor", "ram_type"))
    elif page_id == "PerformancePageGpu" and _GPU.fullmatch(stack.get_visible_child_name() or ""):
        _hide_rows(fields, ("pci_addr", "max_pcie_speed", "vulkan_version"))
    elif page_id == "PerformancePageBattery":
        # 外设电池由监测组件单独提供，保留它们的容量资料。
        if not re.fullmatch(r"battery-\d+-BAT\d+", stack.get_visible_child_name() or "", re.I):
            return
        _hide_rows(fields, ("energy_full", "energy_full_design"))


class Resources:
    """随资源页面和原生详情控件的切换更新入口，不改变监测组件的数据采集。"""

    def __init__(self, page, on_device):
        self._open = on_device
        self._button = None
        stack = page.get_template_child(page.__gtype__, "page_stack")
        bar = page.get_template_child(page.__gtype__, "info_bar")
        if stack is None or bar is None:
            return
        stack.connect("notify::visible-child", self._header)
        bar.connect("notify::child", _details, stack)
        self._header(stack)
        _details(bar, None, stack)

    def _header(self, stack, *_):
        if self._button is not None:
            parent = self._button.get_parent()
            if parent is not None:
                parent.remove(self._button)
            self._button = None

        current = stack.get_visible_child()
        if current is None:
            return
        spec = _HEADERS.get(Gtk.Buildable.get_buildable_id(current))
        if spec is None:
            return
        anchor, target = spec
        label = widgets(current).get(anchor)
        if not isinstance(label, Gtk.Label) or not isinstance(label.get_parent(), Gtk.Box):
            return
        args = (target,)
        if target == "graphics":
            match = _GPU.fullmatch(stack.get_visible_child_name() or "")
            if not match:
                return
            args += (match[1].lower(),)
        if target != "power":
            label.set_visible(False)
        button = Gtk.Button(
            label=tr("设备信息", "Device information"), valign=Gtk.Align.CENTER, margin_start=8
        )
        if target == "graphics":
            button.set_tooltip_text(args[1])
        button.connect("clicked", self._clicked, args)
        label.get_parent().append(button)
        self._button = button

    def _clicked(self, button, args):
        if button is self._button:
            self._open(*args)
