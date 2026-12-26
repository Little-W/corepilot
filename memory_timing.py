# SPDX-License-Identifier: GPL-3.0-only
"""Read current memory timings on supported Intel Tiger Lake-H systems."""

import mmap
import os
import struct
from pathlib import Path

_CPUINFO = Path("/proc/cpuinfo")
_PCI = Path("/sys/bus/pci/devices")
# Intel Tiger Lake-H datasheet 643524-003, sections 3.2.24 and 3.2.35.
# Read the memory controller BAR through its graphics BAR mirror.
_MIRROR = 0x140000
_LENGTH = 0x160000


def _text(path):
    return path.read_text(encoding="ascii").strip().lower()


def _supported():
    cpu = _CPUINFO.read_text(encoding="ascii", errors="replace").split("\n\n", 1)[0]
    fields = dict(line.split(":", 1) for line in cpu.splitlines() if ":" in line)
    fields = {k.strip(): v.strip() for k, v in fields.items()}
    if (
        fields.get("vendor_id") != "GenuineIntel"
        or fields.get("cpu family") != "6"
        or fields.get("model") != "141"
    ):
        return False
    host = _PCI / "0000:00:00.0"
    gpu = _PCI / "0000:00:02.0"
    return (
        _text(host / "vendor") == "0x8086"
        and _text(host / "device") == "0x9a36"
        and _text(gpu / "vendor") == "0x8086"
        and _text(gpu / "device") == "0x9a60"
        and _text(gpu / "power/runtime_status") == "active"
    )


def decode(registers):
    """Decode populated channels using Intel's Tiger Lake-H register layout."""
    channels = []
    for controller in range(2):
        base = _MIRROR + controller * 0x10000
        for channel in range(2):
            dimm = struct.unpack_from("<I", registers, base + 0xD80C + channel * 4)[0]
            capacity = ((dimm & 0x7F) + ((dimm >> 16) & 0x7F)) * 512
            if not capacity:
                continue
            offset = base + 0xE000 + channel * 0x800
            pre = struct.unpack_from("<Q", registers, offset)[0]
            odt = struct.unpack_from("<Q", registers, offset + 0x70)[0]
            values = {
                "tcl": (odt >> 16) & 0x7F,
                "trcd": (pre >> 41) & 0x7F,
                "trp": pre & 0x7F,
                "tras": (pre >> 33) & 0xFF,
                "tcwl": (odt >> 23) & 0x7F,
            }
            if all(0 < value < 128 for value in values.values()):
                channels.append(
                    dict(controller=controller, channel=channel, capacity_mib=capacity, **values)
                )
    return channels


def read():
    """Return controller readings, or None when this interface is unavailable."""
    try:
        if not _supported():
            return None
        path = _PCI / "0000:00:02.0/resource0"
        fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC)
        try:
            if os.fstat(fd).st_size < _LENGTH:
                return None
            with mmap.mmap(fd, _LENGTH, access=mmap.ACCESS_READ) as registers:
                channels = decode(registers)
        finally:
            os.close(fd)
        return {"source": "intel_memory_controller", "channels": channels} if channels else None
    except (OSError, ValueError, BufferError, struct.error):
        return None
