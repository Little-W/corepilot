# SPDX-License-Identifier: GPL-3.0-only
"""Linux 系统信息与可选的 libcpuid 处理器识别。仅在客户端后台执行。"""

import math
import os
import platform
import re
import subprocess
import time
from pathlib import Path

import board_inventory
import cpu_inventory
from gpu_inventory import GPUInventory

_BASE = Path(__file__).resolve().parent
_TOOLS = (_BASE / "cpuid_tool", _BASE / "build/cpuid/cpuid_tool", Path("/usr/bin/cpuid_tool"))
_MEMINFO = Path("/proc/meminfo")
_CPU_ONLINE = Path("/sys/devices/system/cpu/online")
_KEYS = {
    "MemTotal": "total",
    "MemAvailable": "available",
    "MemFree": "free",
    "Buffers": "buffers",
    "Cached": "cached",
    "SReclaimable": "reclaimable",
    "Shmem": "shared",
    "SwapTotal": "swap",
    "SwapFree": "swap_free",
    "Dirty": "dirty",
    "Zswap": "zswap",
    "Zswapped": "zswapped",
}


def _read(path):
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return ""


def system_info():
    try:
        os_info = platform.freedesktop_os_release()
    except (OSError, ValueError):
        os_info = {}
    return dict(
        name=os_info.get("PRETTY_NAME") or os_info.get("NAME"),
        kernel=f"{platform.system()} {platform.release()}",
        machine=platform.machine(),
        desktop=os.environ.get("XDG_CURRENT_DESKTOP", "").replace(":", " · ") or None,
        session=os.environ.get("XDG_SESSION_TYPE"),
        boot="UEFI" if Path("/sys/firmware/efi").is_dir() else None,
        page_size=os.sysconf("SC_PAGE_SIZE"),
    )


def usage():
    """Linux meminfo 以 KiB 报告容量。已用量按 free(1) 的 total - available 计算。"""
    out = {}
    for line in _read(_MEMINFO).splitlines():
        key, _, raw = line.partition(":")
        if key in _KEYS and (match := re.fullmatch(r"\s*(\d{1,18})\s+kB\s*", raw)):
            out[_KEYS[key]] = int(match[1]) * 1024
    for key, total, free in (("used", "total", "available"), ("swap_used", "swap", "swap_free")):
        if total in out and free in out and out[free] <= out[total]:
            out[key] = out[total] - out[free]
    if "cached" in out:
        out["cache"] = out["cached"] + out.get("reclaimable", 0)
    try:
        out["uptime"] = int(time.clock_gettime(time.CLOCK_BOOTTIME))
    except (AttributeError, OSError):
        pass
    try:
        loads = os.getloadavg()
        if all(math.isfinite(v) and v >= 0 for v in loads):
            out["loadavg"] = list(loads)
    except OSError:
        pass
    return out


def _records(text):
    for block in re.split(r"(?m)^-{8,}[ \t]*\r?\n", text):
        cols = block.splitlines()
        if len(cols) != 8:
            continue
        vendor, family, model, mask, purpose, codename, process, level = (c.strip() for c in cols)
        if not re.fullmatch("0x[0-9a-fA-F]{1,4096}", mask):
            continue
        if not family.isdecimal() or not model.isdecimal():
            continue
        attrs = {}
        for k, v in (
            ("purpose", purpose),
            ("codename", codename),
            ("process", process),
            ("isa", level),
        ):
            if (
                v
                and len(v) <= 128
                and not v.lower().startswith(("unknown", "n/a", "unidentified", "generic"))
            ):
                attrs[k] = v
        yield (vendor, int(family), int(model), int(mask, 16), attrs)


def _identify():
    for tool in _TOOLS:
        try:
            if tool.is_file() and os.access(tool, os.X_OK):
                break
        except OSError:
            continue
    else:
        return []
    try:
        result = subprocess.run(
            [
                str(tool),
                "--vendorstr",
                "--extfamily",
                "--extmodel",
                "--affi-mask",
                "--purpose",
                "--codename",
                "--technology",
                "--feature-level",
            ],
            text=True,
            timeout=3,
            errors="replace",
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            check=True,
            env={"LC_ALL": "C", "PATH": "/usr/bin:/bin"},
        )
        return list(_records(result.stdout))
    except (OSError, subprocess.SubprocessError, ValueError):
        return []


def enrich(cpu):
    """按厂商、家族、型号和逻辑处理器集合核对每个核心类别。"""
    if (cpu.get("arch") or "").lower() not in ("x86_64", "amd64", "i386", "i486", "i586", "i686"):
        return
    records = _identify()
    for group in cpu.get("groups", ()):
        ids = group.get("online") or group.get("cpus") or []
        identity = (group.get("vendor_id"), group.get("family"), group.get("model_id"))
        matches = [
            attrs
            for v, f, m, mask, attrs in records
            if identity == (v, f, m) and ids and all(0 <= n < 16384 and mask & (1 << n) for n in ids)
        ]
        if len(matches) == 1:
            group.update(matches[0])
        # Intel ARK 213803 是该具体型号的封装资料，DMI 的 socket 文本是主板插槽名称。
        if identity == ("GenuineIntel", 6, 141) and re.search(
            r"\bi7-11800H\b", group.get("model") or ""
        ):
            group.update(package_type="FCBGA1787")
            group["codename"] = group.get("codename") or "Tiger Lake-H"
            group["process"] = group.get("process") or "10SF"


class Inventory:
    """缓存静态参数，处理器上线或离线后重新读取拓扑。"""

    def __init__(self):
        self.cpu = {}
        self.gpus = GPUInventory()
        self.system = system_info()
        self.board = None
        self.online = None
        self.expiry = 0

    def sample(self, gpus, need_board, refresh=False):
        online = _read(_CPU_ONLINE)
        now = time.monotonic()
        if refresh or now >= self.expiry or self.online != online:
            self.expiry = now + 300
            self.online = online
            try:
                self.cpu = cpu_inventory.read()
                enrich(self.cpu)
            except (OSError, ValueError, KeyError, TypeError, IndexError):
                self.cpu = {}
            self.board = None
            if refresh:
                self.system = system_info()
                self.gpus.invalidate()
        if need_board and self.board is None:
            try:
                self.board = board_inventory.read()
            except (OSError, ValueError, KeyError, TypeError, IndexError):
                self.board = {}
        try:
            graphics = self.gpus.read(gpus)
        except (OSError, ValueError, KeyError, TypeError, IndexError, subprocess.SubprocessError):
            graphics = {}
        return dict(
            cpu=self.cpu, system=self.system, board=self.board or {}, graphics=graphics, usage=usage()
        )


def report(details, devices, board=None):
    """合并同一轮采样的设备参数。原始传感器记录仍可直接用于日志和图表。"""
    cards = {}
    specs = details.get("graphics") or {}
    for gpu in devices.get("gpus", ()):
        address = (gpu.get("pci") or "").lower()
        if not address:
            continue
        card = gpu | specs.get(address, {})
        card["pci"] = address
        card["name"] = card.pop("device_name", None) or gpu.get("name") or card.get("model")
        if card.get("memory_total") is not None:
            card["vram_mib"] = card["memory_total"]
        cards[address] = card
    return {
        **details,
        "board": board or details.get("board") or {},
        "graphics": cards,
        "power": {k: v for k, v in devices.items() if k != "gpus"},
    }
