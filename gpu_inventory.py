"""供后台线程复用的显卡资料。键为 PCI 地址，缺失的字段省略，显存容量以 MiB 表示。"""

import math
import re
import time
from dataclasses import dataclass, field
from pathlib import Path

import pci_names
from lact_client import LactClient, LactError

_PCI = Path("/sys/bus/pci/devices")
_ADDRESS = re.compile(r"(?:(?:0000)?([0-9a-f]{4}):)?([0-9a-f]{2}:[01][0-9a-f]\.[0-7])")
_SPEEDS = (2.5, 5, 8, 16, 32, 64, 128)
_RETRY = 30


def _address(value):
    if isinstance(value, str) and (m := _ADDRESS.fullmatch(value.lower())):
        return (m[1] or "0000") + ":" + m[2]


def _text(value):
    if isinstance(value, str) and value.strip().lower() not in ("", "unknown", "n/a", "none"):
        return value.strip()


def _read(path):
    try:
        return _text(path.read_text(encoding="utf-8", errors="replace"))
    except OSError:
        return None


def _dict(value):
    return value if isinstance(value, dict) else {}


def _positive(n):
    return type(n) in (int, float) and 0 < n < 2**63 and math.isfinite(n)


def _id(dev, name, width=4):
    value = (_read(dev / name) or "").lower().removeprefix("0x")
    if len(value) == width and re.fullmatch("[0-9a-f]+", value):
        return value


def _pair(dev, prefix=""):
    vendor, device = _id(dev, prefix + "vendor"), _id(dev, prefix + "device")
    return f"{vendor}:{device}" if vendor and device else None


def _identity(dev, gpu):
    try:
        driver = (dev / "driver").readlink().name
    except OSError:
        driver = _text(gpu.get("driver"))
    pci_id, subsystem_id = _pair(dev), _pair(dev, "subsystem_")
    return pci_id, subsystem_id, driver, _id(dev, "revision", 2)


def _device_id(pci, identity):
    pci_id, subsystem_id = identity[:2]
    if pci_id and subsystem_id:
        return f"{pci_id.upper()}-{subsystem_id.upper()}-{pci}"


def _awake(dev):
    # 部分内核未提供 power_state，此时仍必须有明确的运行时活动状态。
    return (
        _read(dev / "power_state") in (None, "D0") and _read(dev / "power/runtime_status") == "active"
    )


def _active_read(dev, name):
    # PCIe 链路属性会访问配置空间，每次读取前重新检查运行时电源状态。
    return _read(dev / name) if _awake(dev) else None


def _link(speed, width):
    m = re.fullmatch(r"(\d+(?:\.\d+)?) GT/s(?: PCIe| Gen [1-7])?", _text(speed) or "")
    if not m or str(width) not in ("1", "2", "4", "8", "12", "16", "32"):
        return None
    rate = float(m[1])
    if rate == 2 and speed.endswith("Gen 1"):
        rate = 2.5
    if rate in _SPEEDS:
        return f"PCIe {_SPEEDS.index(rate) + 1}.0 ×{width} ({rate:g} GT/s)"


def _sys_link(dev, kind):
    speed = _active_read(dev, f"{kind}_link_speed")
    if speed:
        return _link(speed, _active_read(dev, f"{kind}_link_width"))


def _details(info):
    drm = _dict(info.get("drm_info"))
    pci = _dict(info.get("pci_info"))
    device = _dict(pci.get("device_pci_info"))
    board = _dict(pci.get("subsystem_pci_info"))
    link = _dict(info.get("link_info"))
    result = dict(
        vendor=_text(device.get("vendor")),
        model=_text(device.get("model")),
        subvendor=_text(board.get("vendor")),
        subsystem=_text(board.get("model")),
        vbios=_text(info.get("vbios_version")),
        architecture=_text(drm.get("chip_class")) or _text(drm.get("family_name")),
        pcie_max=_link(link.get("max_speed"), link.get("max_width")),
    )
    for key in ("device_name", "asic_name", "family_name", "vram_type", "vram_vendor", "isa"):
        result[key] = _text(drm.get(key))
    for key in (
        "compute_units",
        "execution_units",
        "cuda_cores",
        "streaming_multiprocessors",
        "subslices",
        "vram_bit_width",
    ):
        if type(drm.get(key)) is int and _positive(drm[key]):
            result[key] = drm[key]
    memory = _dict(drm.get("memory_info"))
    if type(memory.get("resizeable_bar")) is bool and _positive(memory.get("cpu_accessible_total")):
        result["resizable_bar"] = memory["resizeable_bar"]
    driver = (_text(info.get("driver")) or "").split(maxsplit=1)
    if len(driver) == 2 and driver[1][0].isdigit():
        result["driver_version"] = driver[1]
    return {k: v for k, v in result.items() if v is not None}


def _apis(data):
    def first(key):
        items = data.get(key)
        if isinstance(items, list):
            return next((item for item in items if isinstance(item, dict) and item), {})
        return {}

    vk, cl = first("vulkan_instances"), first("opencl_instances")
    driver = _dict(vk.get("driver"))
    result = dict(
        vulkan_version=_text(vk.get("api_version")),
        vulkan_driver=_text(driver.get("name")),
        vulkan_driver_version=_text(driver.get("driver_version")) or _text(driver.get("info")),
        opencl_version=_text(cl.get("version")),
    )
    rt = _dict(vk.get("features")).get("rayTracingPipeline")
    if not isinstance(rt, bool):
        rt = _dict(vk.get("extensions")).get("VK_KHR_ray_tracing_pipeline")
    if isinstance(rt, bool):
        result["ray_tracing"] = rt
    units = cl.get("compute_units")
    if type(units) is int and _positive(units):
        result["opencl_compute_units"] = units
    return {k: v for k, v in result.items() if v is not None}


@dataclass
class _Card:
    identity: tuple
    static: dict = field(default_factory=dict)
    apis: dict = field(default_factory=dict)
    retry_at: float = 0.0

    def update(self, dev, gpu):
        pci_id, subsystem_id, driver, revision = self.identity
        result = dict(
            pci_id=pci_id,
            subsystem_id=subsystem_id,
            revision=revision,
            driver=driver,
            model=_text(gpu.get("name")),
            vendor=_text(gpu.get("vendor")),
        )
        if pci_id:
            result.update(pci_names.lookup(pci_id, subsystem_id))
        if "driver_version" not in self.static:
            self.static["driver_version"] = _read(dev / "driver/module/version")
        if _positive(gpu.get("memory_total")):
            self.static["vram_mib"] = gpu["memory_total"]

        if gpu.get("state") == "active" and _awake(dev):
            service_link = self._refresh(dev) if time.monotonic() >= self.retry_at else None
            current = _sys_link(dev, "current")
            if _awake(dev):
                result["pcie_current"] = current or service_link
        result.update(self.static)
        result.update(self.apis)
        return {k: v for k, v in result.items() if v is not None}

    def _refresh(self, dev):
        static = self.static
        static["pcie_max"] = static.get("pcie_max") or _sys_link(dev, "max")
        static["vbios"] = static.get("vbios") or _active_read(dev, "vbios_version")
        if not static.get("vram_mib"):
            size = _active_read(dev, "mem_info_vram_total")
            if size and re.fullmatch("[0-9]{1,18}", size) and int(size) >= 2**20:
                static["vram_mib"] = int(size) / 2**20

        device_id = _device_id(dev.name, self.identity)
        if not _awake(dev):
            return
        self.retry_at = time.monotonic() + _RETRY
        if not device_id:
            return
        client = LactClient(timeout=0.25)
        client.set_monitor_only(True)
        try:
            # snapshot 还会读取时钟、电源状态和配置，此处只请求指定设备的资料。
            info = client._request("device_info", id=device_id, include_api_info=False)
        except (LactError, OSError, RecursionError):
            return
        if isinstance(info, dict) and info:
            self.static = _details(info) | {k: v for k, v in static.items() if v is not None}
            self.retry_at = math.inf
            # 服务返回的当前协商速率只属于这一次采样。
            link = _dict(info.get("link_info"))
            return _link(link.get("current_speed"), link.get("current_width"))


class GPUInventory:
    """为每个采样线程创建一个实例，图形 API 另由用户按需查询。"""

    def __init__(self):
        self._cards = {}

    def invalidate(self):
        for card in self._cards.values():
            card.retry_at = 0

    def _card(self, pci, identity):
        card = self._cards.get(pci)
        if not card or card.identity != identity:
            card = self._cards[pci] = _Card(identity)
        return card

    def read(self, gpus):
        """按小写 PCI 地址返回设备资料。只在设备活动时刷新当前 PCIe 规格。"""
        result = {}
        for gpu in gpus:
            pci = _address(_dict(gpu).get("pci"))
            if not pci:
                continue
            dev = _PCI / pci
            card = self._card(pci, _identity(dev, gpu))
            result[pci] = card.update(dev, gpu)
        for pci in self._cards.keys() - result.keys():
            del self._cards[pci]
        return result

    def probe_apis(self, gpus, pci, *, full=False):
        """仅由用户点击后在后台调用。服务可能枚举所有显卡，任一显卡休眠时跳过。"""
        pci = _address(pci)
        cards = {_address(_dict(g).get("pci")): g for g in gpus}
        if not pci or pci not in cards or None in cards:
            return {}
        if any(g.get("state") != "active" for g in cards.values()):
            return {}
        dev = _PCI / pci
        identity = _identity(dev, cards[pci])
        device_id = _device_id(pci, identity)
        if not device_id:
            return {}
        try:
            for other in _PCI.iterdir():
                if other.name in cards:
                    continue
                kind = _read(other / "class")
                if not kind or kind.startswith("0x03"):
                    return {}
                if kind.startswith(("0x1200", "0x0b40")) and not _awake(other):
                    return {}
        except OSError:
            return {}
        if not all(_awake(_PCI / addr) for addr in cards):
            return {}
        client = LactClient(timeout=4)
        client.set_monitor_only(True)
        try:
            response = _dict(client.details(device_id, "device_api_info"))
        except (LactError, OSError, RecursionError):
            return {}
        if not response or identity != _identity(dev, cards[pci]):
            return {}
        if full:
            return response
        data = _apis(response)
        self._card(pci, identity).apis = data.copy()
        return data
