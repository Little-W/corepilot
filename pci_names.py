# SPDX-License-Identifier: GPL-3.0-only
"""Read vendor, device and subsystem names from the system PCI ID database."""

import os
import re
import stat
from functools import lru_cache
from io import BytesIO
from pathlib import Path
from threading import Lock

_DATABASES = (Path("/usr/share/hwdata/pci.ids"), Path("/usr/share/misc/pci.ids"))
_MAX_BYTES = 4 * 1024 * 1024
_MAX_VENDORS = 16384
_PAIR = re.compile(r"[0-9a-fA-F]{4}:[0-9a-fA-F]{4}")
_LOCK = Lock()


def _name(raw):
    value = raw.strip().decode("utf-8", errors="replace")
    return value[:160] if value and value.isprintable() else None


def _index(data):
    # Separate top-level sections, keeping individual device lists as bytes.
    vendors = {}
    blocks = re.split(rb"(?m)^(?=[^#\t\r\n])", data, maxsplit=_MAX_VENDORS + 1)
    for block in blocks[1 : _MAX_VENDORS + 1]:
        header, _, devices = block.partition(b"\n")
        parts = header.split(None, 1)
        if len(parts) == 2 and re.fullmatch(rb"[0-9a-fA-F]{4}", parts[0]):
            vendors[parts[0].lower()] = (_name(parts[1]), devices)

    @lru_cache(maxsize=128)
    def find(pci_id, subsystem_id):
        vendor, device = pci_id.split(b":")
        subvendor, _, subdevice = subsystem_id.partition(b":")
        name, devices = vendors.get(vendor, (None, b""))
        subname = vendors.get(subvendor, (None,))[0]
        names = {"vendor": name, "subvendor": subname}
        selected = False
        for line in BytesIO(devices):
            if line.startswith(b"\t\t"):
                if selected:
                    fields = line[2:].split(None, 2)
                    if (
                        len(fields) == 3
                        and fields[0].lower() == subvendor
                        and fields[1].lower() == subdevice
                    ):
                        names["subsystem"] = _name(fields[2])
                        break
            elif line.startswith(b"\t"):
                if selected:
                    break
                fields = line[1:].split(None, 1)
                if len(fields) == 2 and fields[0].lower() == device:
                    names["model"] = _name(fields[1])
                    if not subsystem_id:
                        break
                    selected = True
        return {k: v for k, v in names.items() if v}

    return find


def _trusted(info):
    return info.st_uid == 0 and not info.st_mode & 0o022


def _version(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


@lru_cache(maxsize=2)
def _load(path, version):
    fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        if _version(os.fstat(fd)) != version:
            raise OSError("PCI ID database changed before opening")
        data = stream.read(_MAX_BYTES + 1)
        if len(data) != version[2] or _version(os.fstat(fd)) != version:
            raise OSError("PCI ID database changed while reading")
    return _index(data)


def lookup(pci_id: str, subsystem_id: str | None = None) -> dict[str, str]:
    """Look up hhhh:hhhh pairs. Missing vendor, model, subvendor or subsystem names are omitted."""
    if not isinstance(pci_id, str) or not _PAIR.fullmatch(pci_id):
        return {}
    if not isinstance(subsystem_id, str) or not _PAIR.fullmatch(subsystem_id):
        subsystem_id = ""
    result = {}
    for path in _DATABASES:
        try:
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= _MAX_BYTES:
                continue
            if os.geteuid() == 0:
                parent = path.parent.lstat()
                if not stat.S_ISDIR(parent.st_mode) or not _trusted(parent) or not _trusted(info):
                    continue
            with _LOCK:
                find = _load(path, _version(info))
            names = find(pci_id.lower().encode("ascii"), subsystem_id.lower().encode("ascii"))
            if names.get("model"):
                return names.copy()
            if not result or "vendor" in names:
                result = names
        except OSError:
            continue
    return result.copy()
