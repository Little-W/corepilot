"""统一设备页的显卡专用资料。仅在用户选择具体类别后读取。"""

from concurrent.futures import ThreadPoolExecutor

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GLib, Gtk  # noqa: E402

import gpu_inventory as inventory  # noqa: E402
from gtk_gpu_info import DeviceInfo  # noqa: E402
from gtk_gpu_widgets import _Choice, _label  # noqa: E402
from i18n import tr  # noqa: E402
from lact_client import LactClient, LactError  # noqa: E402

_COMMANDS = {
    "info": "device_info",
    "states": "get_power_states",
    "clocks": "device_clocks_info",
    "config": "get_gpu_config",
}


def pci_address(device_id):
    """从显卡服务的设备标识中提取 PCI 地址，保留域号。"""
    if isinstance(device_id, str):
        return inventory._address(device_id.rsplit("-", 1)[-1])


def _fan_channels(dev, stats):
    """补充当前 PCI 设备的各路转速。单路转速优先使用显卡服务的读数。"""
    try:
        inputs = sorted((dev / "hwmon").glob("hwmon*/fan[0-9]*_input"))
    except OSError:
        return stats
    if not inputs or (len(inputs) == 1 and (stats.get("fan") or {}).get("speed_current") is not None):
        return stats
    channels = []
    for path in inputs:
        prefix = path.name.removesuffix("_input")
        rpm = inventory._active_read(dev, path.relative_to(dev))
        if rpm and rpm.isdecimal():
            label = inventory._active_read(dev, path.with_name(prefix + "_label").relative_to(dev))
            channels.append(
                (label or tr("风扇 {}", "Fan {}").format(prefix.removeprefix("fan")), int(rpm))
            )
    return stats | {"fan_channels": channels} if channels else stats


class Diagnostics(Gtk.Box):
    """嵌入已有滚动页面。query_api 在后台按 PCI 地址读取完整的图形接口资料。"""

    def __init__(self, gpu_page, query_api=None):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=12, visible=False)
        self._page = gpu_page
        self._query_api = query_api
        self._client = LactClient()
        self._client.set_monitor_only(True)
        self._pool = ThreadPoolExecutor(max_workers=1, thread_name_prefix="gpu-details")
        self._closed = False
        self._job = self._pci = self._snapshot = None
        self._overrides = {}
        self.category = _Choice(
            [
                (tr("硬件参数", "Hardware specifications"), None),
                (tr("传感器详情", "Sensor details"), "stats"),
                (tr("芯片与显存细节", "GPU and VRAM details"), "info"),
                (tr("性能状态", "Performance states"), "states"),
                (tr("频率与电压表", "Clocks and voltages"), "clocks"),
                (tr("当前方案的显卡配置", "Active GPU profile settings"), "config"),
                (tr("图形与计算接口", "Graphics and compute APIs"), "device_api_info"),
                (tr("显示设备", "Displays"), "displays_info"),
                (tr("显卡进程", "GPU processes"), "process_list"),
                (tr("功耗模式", "Power mode"), "device_power_profile_modes"),
            ]
        )
        self.category.connect("notify::selected", self._changed)
        self.refresh = Gtk.Button(
            icon_name="view-refresh-symbolic",
            tooltip_text=tr("重新读取当前详情", "Refresh these details"),
            valign=Gtk.Align.CENTER,
            css_classes=["flat"],
            sensitive=False,
        )
        self.refresh.connect("clicked", lambda *_: self._show(refresh=True))
        self.spinner = Adw.Spinner(visible=False)
        row = Adw.ActionRow(title=tr("显示内容", "Show"), activatable_widget=self.category)
        row.add_suffix(self.spinner)
        row.add_suffix(self.category)
        row.add_suffix(self.refresh)
        section = Adw.PreferencesGroup()
        section.add(row)
        self.append(section)
        self.message = _label("", "dim-label")
        self.message.set_visible(False)
        self.append(self.message)
        self.viewer = DeviceInfo()
        self.viewer.set_visible(False)
        self.append(self.viewer)

    def text(self):
        """返回当前专用详情的复制文本。硬件参数由统一设备页提供。"""
        if self.get_visible() and self.viewer.get_visible() and self.category.value is not None:
            return self.viewer.text()
        return ""

    def select(self, pci):
        address = inventory._address(pci)
        if self._closed:
            return
        if address == self._pci:
            # 跟随设备页的采样周期，隐藏时停止读取，其他分类保留搜索和分页。
            if address and self.category.value == "stats" and self.get_mapped():
                if not self._job and self.viewer.get_visible():
                    self._sensors()
            elif address and self.category.value in _COMMANDS:
                snapshot = self._page.diagnostics_snapshot(address)
                if snapshot and snapshot is not self._snapshot and self.category.value in snapshot:
                    self._show(refresh=False)
            return
        self._pci = address
        self._snapshot = None
        self._overrides.clear()
        self._clear()
        self.category.choose(None)
        self.set_visible(bool(address))

    def _clear(self):
        if self._job:
            self._job.cancel()
            self._job = None
        self.spinner.set_visible(False)
        self.refresh.set_sensitive(False)
        self.message.set_visible(False)
        self.viewer.clear()
        self.viewer.set_visible(False)

    def _changed(self, *_):
        self._show(refresh=False)

    def _show(self, *, refresh):
        if refresh and self._job:
            return
        key = self.category.value
        if self._closed or not self._pci or not key:
            self._clear()
            return
        if key == "stats":
            if not refresh:
                self._clear()
            self._sensors()
            return
        self._clear()
        snapshot = self._page.diagnostics_snapshot(self._pci)
        if snapshot is not self._snapshot:
            self._snapshot = snapshot
            self._overrides.clear()
        if not refresh and key in _COMMANDS:
            if key in self._overrides:
                self._display(key, self._overrides[key])
                return
            if snapshot and key in snapshot:
                self._display(key, snapshot[key])
                return
        self._submit(key)

    def _sensors(self):
        snapshot = self._page.diagnostics_snapshot(self._pci)
        if snapshot and self._page.get_mapped() and snapshot.get("stats") is not None:
            self._display("stats", snapshot["stats"])
        else:
            self._submit("stats")

    def _submit(self, key):
        self.refresh.set_sensitive(False)
        self.spinner.set_visible(not self.viewer.get_visible())
        future = self._pool.submit(self._read, self._pci, key)
        self._job = future
        future.add_done_callback(lambda done: GLib.idle_add(self._complete, done, key))

    def _read(self, pci, key):
        if key == "device_api_info" and self._query_api is not None:
            return self._query_api(pci)
        dev = inventory._PCI / pci
        device_id = inventory._device_id(pci, inventory._identity(dev, {}))
        if not device_id:
            raise LactError(
                tr(
                    "显卡已不可用，请重新读取设备列表。",
                    "This GPU is no longer available. Reload the device list.",
                )
            )
        if not inventory._awake(dev):
            raise LactError(
                tr(
                    "显卡未处于活动状态，请在显卡唤醒后重新读取。",
                    "This GPU is asleep. Try again when it wakes up.",
                )
            )
        try:
            if key == "stats":
                stats = self._client._request("device_stats", id=device_id)
                return _fan_channels(dev, stats) if isinstance(stats, dict) else None
            if key in _COMMANDS:
                options = {"include_api_info": False} if key == "info" else {}
                return self._client._request(_COMMANDS[key], id=device_id, **options)
            return self._client.details(device_id, key)
        except LactError as exc:
            if "not supported" in str(exc).casefold():
                return None
            raise

    def _display(self, key, data):
        self.message.set_visible(False)
        if key == "stats" and self.viewer.get_visible():
            self.viewer.update_stats(data)
        else:
            self.viewer.show_data(key, data)
        self.viewer.set_visible(True)
        self.refresh.set_sensitive(True)

    def _complete(self, future, key):
        if self._closed or future is not self._job:
            return
        self._job = None
        self.spinner.set_visible(False)
        try:
            data = future.result()
            self._display(key, data)
            if key in _COMMANDS:
                # 调校试用需要原始配置，详情刷新只更新本组件。
                self._overrides[key] = data
        except Exception as exc:
            self.viewer.set_visible(False)
            self.message.set_text(tr("无法读取显卡详情。{}", "Cannot read GPU details. {}").format(exc))
            self.message.set_visible(True)
            self.refresh.set_sensitive(True)

    def shutdown(self):
        if self._closed:
            return
        self.select("")
        self._closed = True
        self._client.close()
        self._pool.shutdown(wait=False, cancel_futures=True)
