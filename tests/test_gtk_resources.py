# SPDX-License-Identifier: GPL-3.0-only
"""用 GTK 控件模拟原生资源页面、可替换的详情栏和多显卡切换。"""

import unittest
from unittest.mock import Mock, call

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("Adw", "1")
    from gi.repository import Adw, Gdk, Gtk
except (ImportError, ValueError) as exc:
    raise unittest.SkipTest(str(exc)) from exc

from gtk_host import children
from gtk_resources import Resources


@Gtk.Template(
    string="""
<interface>
  <template class="CorePilotTestResourcesPage" parent="GtkBox">
    <child><object class="GtkStack" id="page_stack"/></child>
    <child><object class="AdwBin" id="info_bar"/></child>
  </template>
</interface>
"""
)
class Page(Gtk.Box):
    __gtype_name__ = "CorePilotTestResourcesPage"
    page_stack = Gtk.Template.Child()
    info_bar = Gtk.Template.Child()


def widget(kind, name):
    xml = f'<interface><object class="{kind}" id="{name}"/></interface>'
    return Gtk.Builder.new_from_string(xml, -1).get_object(name)


def graph(kind, anchor):
    panel = widget("GtkBox", "PerformancePage" + kind)
    header = Gtk.Box()
    heading = widget("GtkLabel", anchor)
    heading.set_text("Test")
    header.append(heading)
    panel.append(header)
    chart = widget("GtkDrawingArea", "usage_graph")
    panel.append(chart)
    return panel, heading, chart


def details(*fields):
    grid = Gtk.Grid()
    rows = {}
    for index, name in enumerate(fields):
        value = widget("GtkLabel", name)
        title = Gtk.Label(label="Test")
        row = 2 * index + 1
        grid.attach(value, 3, row, 1, 1)
        grid.attach(title, 1, row, 1, 1)
        rows[name] = title, value
    return grid, rows


@unittest.skipUnless(Gdk.Display.get_default(), "需要图形显示环境")
class ResourcesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        Adw.init()

    def setUp(self):
        self.page = Page()
        self.stack = self.page.page_stack
        self.bar = self.page.info_bar
        self.open = Mock()

    def button(self, heading):
        buttons = [w for w in children(heading.get_parent()) if isinstance(w, Gtk.Button)]
        self.assertEqual(len(buttons), 1)
        self.assertEqual(buttons[0].get_label(), "设备信息")
        return buttons[0]

    def check_rows(self, rows, hidden):
        for name, pair in rows.items():
            for cell in pair:
                self.assertEqual(cell.get_visible(), name not in hidden, name)

    def test_existing_cpu_preserves_virtualization_graph_and_controls(self):
        cpu, heading, chart = graph("Cpu", "cpu_name")
        menu = Gtk.MenuButton()
        cpu.append(menu)
        self.stack.add_named(cpu, "cpu")
        hidden = (
            "base_speed",
            "sockets",
            "virt_proc",
            "l1_cache",
            "l2_cache",
            "l3_cache",
            "cpufreq_driver",
            "cpufreq_governor",
            "energy_performance_preference",
        )
        grid, rows = details(
            "virtualization",
            *hidden,
            "virt_machine",
            "temperature",
            "utilization",
        )
        self.bar.set_child(grid)
        Resources(self.page, self.open)
        self.check_rows(rows, hidden)
        self.assertFalse(heading.get_visible())
        for child in (chart, menu):
            self.assertTrue(child.get_visible())
            self.assertIs(child.get_parent(), cpu)
        self.button(heading).emit("clicked")
        self.open.assert_called_once_with("cpu")

    def test_late_memory_page_and_replaced_details(self):
        Resources(self.page, self.open)
        memory, heading, _ = graph("Memory", "total_ram")
        self.stack.add_named(memory, "memory")
        hidden = ("speed", "slots_used", "form_factor", "ram_type")
        for _ in range(2):
            grid, rows = details(
                "in_use", *hidden, "temperature", "available", "swap_used", "compressed"
            )
            self.bar.set_child(grid)
            rows["speed"][1].set_visible(True)
            rows["in_use"][1].set_text("8 GiB")
            self.check_rows(rows, hidden)
            self.assertEqual(rows["in_use"][1].get_text(), "8 GiB")
            self.bar.set_child(None)
        self.button(heading).emit("clicked")
        self.open.assert_called_once_with("memory")

    def test_identical_gpu_models_use_complete_pci_addresses(self):
        Resources(self.page, self.open)
        cards = {}
        for pci in ("000A:03:1F.7", "0000:03:1f.7", "0000:03:1f.0"):
            gpu, heading, _ = graph("Gpu", "device_name")
            self.stack.add_named(gpu, "gpu-" + pci)
            cards[pci] = (gpu, heading)
        for pci, (gpu, heading) in list(cards.items()) * 2:
            self.stack.set_visible_child(gpu)
            grid, rows = details(
                "pci_addr",
                "opengl_version",
                "vulkan_version",
                "pcie_speed",
                "max_pcie_speed",
                "clock_speed_current",
                "memory_usage_current",
            )
            rows["pci_addr"][1].set_text(pci)
            self.bar.set_child(grid)
            self.check_rows(rows, ("pci_addr", "max_pcie_speed", "vulkan_version"))
            self.button(heading).emit("clicked")
        self.assertEqual(self.open.call_args_list, [call("graphics", k.lower()) for k in cards] * 2)

    def test_invalid_pci_and_removed_gpu_do_not_open_another_card(self):
        Resources(self.page, self.open)
        gpu, label, _ = graph("Gpu", "device_name")
        self.stack.add_named(gpu, "gpu-0000:01:00.0")
        stale = self.button(label)
        self.stack.remove(gpu)
        for address in ("", "0", "01:00.0", "0000:01:20.0", "0000:01:00.8", "0000:01:00.0-extra"):
            panel, heading, _ = graph("Gpu", "device_name")
            self.stack.add_named(panel, "gpu-" + address)
            self.assertTrue(heading.get_visible())
            self.assertFalse(any(isinstance(w, Gtk.Button) for w in children(heading.get_parent())))
            self.stack.remove(panel)
        stale.emit("clicked")
        self.open.assert_not_called()

    def test_fans_and_batteries_keep_dynamic_and_peripheral_readings(self):
        Resources(self.page, self.open)
        fan, heading, _ = graph("Fan", "title_temp_name")
        self.stack.add_named(fan, "fan-6-1")
        grid, rows = details("speed", "pwm", "temp")
        self.bar.set_child(grid)
        self.check_rows(rows, ())
        self.assertTrue(heading.get_visible())
        self.button(heading).emit("clicked")
        for name, hidden in (("BAT0", ("energy_full", "energy_full_design")), ("gamepad", ())):
            panel, heading, _ = graph("Battery", "title_battery_model")
            self.stack.add_named(panel, "battery-2-" + name)
            self.stack.set_visible_child(panel)
            grid, rows = details(
                "percentage",
                "power",
                "time_to",
                "state",
                "charge_cycles",
                "technology",
                "energy_full",
                "energy_full_design",
            )
            self.bar.set_child(grid)
            self.check_rows(rows, hidden)
            self.assertTrue(heading.get_visible())
            self.button(heading).emit("clicked")
        self.assertEqual(self.open.call_args_list, [call("power")] * 3)

    def test_other_pages_and_missing_header_are_untouched(self):
        Resources(self.page, self.open)
        for kind in ("Disk", "Network", "Npu", "Unknown", "Cpu"):
            panel, heading, chart = graph(kind, "device_name")
            self.stack.add_named(panel, kind.lower())
            self.stack.set_visible_child(panel)
            grid, rows = details("pci_addr", "speed", "temperature")
            self.bar.set_child(grid)
            self.check_rows(rows, ())
            self.assertEqual(list(children(heading.get_parent())), [heading])
            self.assertTrue(heading.get_visible())
            self.assertTrue(chart.get_visible())
        self.open.assert_not_called()
