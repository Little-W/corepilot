# SPDX-License-Identifier: GPL-3.0-only
"""Bounded, read-only Linux board and DIMM inventory.

Field definitions follow DMTF DSP0134 3.8.0, sections 5 and 7.
https://www.dmtf.org/sites/default/files/standards/documents/DSP0134_3.8.0.pdf

Only named public properties are exported. Sizes use MiB, speeds MT/s or MHz
as indicated, widths bits and voltages mV. Missing values may be absent.
"""

import os
import re
import stat
from itertools import islice
from pathlib import Path

import pci_names

_DMI = Path("/sys/class/dmi/id")
_ENTRIES = Path("/sys/firmware/dmi/entries")
_ENTRY_POINT = Path("/sys/firmware/dmi/tables/smbios_entry_point")
_DT = Path("/sys/firmware/devicetree/base")
_EFI = Path("/sys/firmware/efi")
_UDEV = Path("/run/udev/data/+dmi:id")
_PCI = Path("/sys/bus/pci/devices")
_MIB = 1 << 20
_LIMITS = {0: 1, 1: 1, 2: 1, 3: 1, 4: 32, 16: 32, 17: 128}
_MIN_LENGTH = {0: 18, 1: 8, 2: 8, 3: 9, 4: 26, 16: 15, 17: 21}
_CHASSIS = (
    "Other",
    None,
    "Desktop",
    "Low-profile desktop",
    "Pizza box",
    "Mini tower",
    "Tower",
    "Portable",
    "Laptop",
    "Notebook",
    "Handheld",
    "Docking station",
    "All-in-one",
    "Subnotebook",
    "Space-saving",
    "Lunch box",
    "Server",
    "Expansion chassis",
    "Subchassis",
    "Bus expansion",
    "Peripheral chassis",
    "RAID",
    "Rack mount",
    "Sealed PC",
    "Multi-system",
    "CompactPCI",
    "AdvancedTCA",
    "Blade",
    "Blade enclosure",
    "Tablet",
    "Convertible",
    "Detachable",
    "IoT gateway",
    "Embedded PC",
    "Mini PC",
    "Stick PC",
)
_UPGRADES = (
    "Other",
    None,
    "Daughter board",
    "ZIF",
    "Replaceable piggyback",
    "None",
    "LIF",
    "Slot 1",
    "Slot 2",
    "Socket 370",
    "Slot A",
    "Slot M",
    "Socket 423",
    "Socket A",
    "Socket 478",
    "Socket 754",
    "Socket 940",
    "Socket 939",
    "mPGA604",
    "LGA771",
    "LGA775",
    "S1",
    "AM2",
    "Socket F",
    "LGA1366",
    "G34",
    "AM3",
    "C32",
    "LGA1156",
    "LGA1567",
    "PGA988A",
    "BGA1288",
    "rPGA988B",
    "BGA1023",
    "BGA1224",
    "BGA1155",
    "LGA1356",
    "LGA2011",
    "FS1",
    "FS2",
    "FM1",
    "FM2",
    "LGA2011-3",
    "LGA1356-3",
    "LGA1150",
    "BGA1168",
    "BGA1234",
    "BGA1364",
    "AM4",
    "LGA1151",
    "BGA1356",
    "BGA1440",
    "BGA1515",
    "LGA3647-1",
    "SP3",
    "SP3r2",
    "LGA2066",
    "BGA1392",
    "BGA1510",
    "BGA1528",
    "LGA4189",
    "LGA1200",
    "LGA4677",
    "LGA1700",
    "BGA1744",
    "BGA1781",
    "BGA1211",
    "BGA2422",
    "LGA1211",
    "LGA2422",
    "LGA5773",
    "BGA5773",
    "AM5",
    "SP5",
    "SP6",
    "BGA883",
    "BGA1190",
    "BGA4129",
    "LGA4710",
    "LGA7529",
)
_FORMS = (
    "Other",
    None,
    "SIMM",
    "SIP",
    "Chip",
    "DIP",
    "ZIP",
    "Proprietary card",
    "DIMM",
    "TSOP",
    "Row of chips",
    "RIMM",
    "SODIMM",
    "SRIMM",
    "FB-DIMM",
    "Die",
)
_TYPES = (
    "Other",
    None,
    "DRAM",
    "EDRAM",
    "VRAM",
    "SRAM",
    "RAM",
    "ROM",
    "Flash",
    "EEPROM",
    "FEPROM",
    "EPROM",
    "CDRAM",
    "3DRAM",
    "SDRAM",
    "SGRAM",
    "RDRAM",
    "DDR",
    "DDR2",
    "DDR2 FB-DIMM",
    None,
    None,
    None,
    "DDR3",
    "FBD2",
    "DDR4",
    "LPDDR",
    "LPDDR2",
    "LPDDR3",
    "LPDDR4",
    "Logical non-volatile",
    "HBM",
    "HBM2",
    "DDR5",
    "LPDDR5",
    "HBM3",
)
_DETAIL = (
    "Other",
    None,
    "Fast-paged",
    "Static column",
    "Pseudo-static",
    "RAMBus",
    "Synchronous",
    "CMOS",
    "EDO",
    "Window DRAM",
    "Cache DRAM",
    "Non-volatile",
    "Registered",
    "Unbuffered",
    "LRDIMM",
)
_TECH = ("Other", None, "DRAM", "NVDIMM-N", "NVDIMM-F", "NVDIMM-P", "Intel Optane")
_MODES = (
    "Other",
    None,
    "Volatile memory",
    "Byte-accessible persistent memory",
    "Block-accessible persistent memory",
)
_PRIVATE = {1: (7,), 2: (7, 8), 3: (7, 8), 4: (32, 33), 17: (24, 25)}
# JEDEC JEP106, Table 1. Keys are the one-based bank and manufacturer number.
_JEDEC = {
    (1, 44): "Micron",
    (1, 45): "SK hynix",
    (1, 78): "Samsung",
    (2, 24): "Kingston",
    (2, 79): "Transcend",
    (2, 122): "Apacer",
    (3, 30): "Corsair",
    (3, 126): "Elpida",
    (4, 11): "Nanya",
    (4, 37): "Kingmax",
    (5, 67): "Ramaxel",
    (5, 72): "Powerchip",
    (5, 75): "ADATA",
    (5, 77): "G.Skill",
    (5, 111): "Team Group",
    (6, 27): "Crucial",
}


def _manufacturer_name(value, module_id=None):
    # SMBIOS 7.18 stores the continuation count first. systemd uses a bank number.
    if isinstance(module_id, str):
        match = re.fullmatch(r"Bank ([1-9][0-9]{0,2}), Hex 0x([0-9a-fA-F]{2})", module_id)
        if match:
            return _jedec(int(match[1]), int(match[2], 16))
        module_id = None
    if module_id in (None, 0, 0xFFFF):
        # The last four digits in a compound ID may describe the DRAM chips.
        match = re.fullmatch(r"(?i)(?:0x)?([0-9a-f]{4})(?:[0-9a-f]{4}){0,2}", value or "")
        if not match:
            return None
        module_id = int.from_bytes(bytes.fromhex(match[1]), "little")
    return _jedec((module_id & 0x7F) + 1, module_id >> 8)


def _jedec(bank, code):
    if code.bit_count() % 2:
        return _JEDEC.get((bank, code & 0x7F))
    return None


def _read(path, limit=4096):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                return b""
            data = stream.read(limit + 1)
            return data if len(data) <= limit else b""
    except OSError:
        return b""


def _clean(value):
    if isinstance(value, bytes):
        value = value.decode("utf-8", "replace")
    if not value:
        return None
    value = " ".join(value.split())
    if not value.isprintable() or value.casefold().strip(". ") in {
        "",
        "unknown",
        "undefined",
        "none",
        "n/a",
        "not applicable",
        "default string",
        "to be filled by o.e.m",
        "not specified",
        "system manufacturer",
        "system product name",
        "system version",
        "base board product name",
        "base board manufacturer",
        "out of spec",
    }:
        return None
    if re.search(r"(?i)[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}|\b[a-f0-9]{32}\b", value):
        return None
    return value.encode("utf-8")[:96].decode("utf-8", "ignore")


def _text(path):
    return _clean(_read(path))


def _positive(value, limit=65534):
    if isinstance(value, str):
        value = int(value) if re.fullmatch(r"[0-9]{1,20}", value) else None
    return value if value and 0 < value <= limit else None


def _enum(names, code):
    return names[code - 1] if code and code <= len(names) else None


def _flags(names, flags):
    return (
        ", ".join(name for i, name in enumerate(names, 1) if name and (flags or 0) & (1 << i)) or None
    )


def _known(**fields):
    return {k: v for k, v in fields.items() if v is not None}


def _version(major, minor):
    if major not in (None, 255) and minor not in (None, 255) and (major or minor):
        return f"{major}.{minor}"
    return None


def _smbios():
    data = _read(_ENTRY_POINT, 64)
    if data.startswith(b"_SM3_") and len(data) >= 24 and 24 <= data[6] <= len(data):
        if not sum(data[: data[6]]) % 256 and data[7] >= 3:
            return f"{data[7]}.{data[8]}.{data[9]}"
    if data.startswith(b"_SM_") and len(data) >= 31 and 30 <= data[5] <= len(data):
        if data[16:21] == b"_DMI_" and not sum(data[: data[5]]) % 256 and not sum(data[16:31]) % 256:
            return _version(data[6], data[7])
    return None


def _boot():
    try:
        uefi = stat.S_ISDIR(_EFI.stat().st_mode)
    except FileNotFoundError:
        uefi = False if _EFI.parent.is_dir() else None
    except OSError:
        uefi = None
    secure = None
    if uefi:
        data = _read(_EFI / "efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c", 5)
        if len(data) == 5 and data[4] in (0, 1):
            secure = bool(data[4])
    return dict(uefi=uefi, secure_boot=secure, smbios=_smbios())


def _record(kind, data):
    if (
        kind not in _MIN_LENGTH
        or len(data) < 4
        or data[0] != kind
        or not _MIN_LENGTH[kind] <= data[1] <= len(data)
    ):
        return {}
    length = data[1]
    strings = data[length:].partition(b"\0\0")[0].split(b"\0", 255)

    def number(offset, size=1):
        if offset + size <= length:
            return int.from_bytes(data[offset : offset + size], "little")
        return None

    private = {number(i) for i in _PRIVATE.get(kind, ())}

    def text(offset):
        index = number(offset)
        if index and index <= len(strings) and index not in private:
            return _clean(strings[index - 1])
        return None

    if kind == 0:
        size = number(9)
        rom = (size + 1) / 16
        if size == 255 and length >= 26:
            extra = number(24, 2) or 0
            unit = extra >> 14
            rom = (extra & 0x3FFF) * (1 if unit == 0 else 1024) if unit <= 1 else None
        return _known(
            vendor=text(4),
            version=text(5),
            date=text(8),
            rom_mib=rom or None,
            release=_version(number(20), number(21)),
            ec_release=_version(number(22), number(23)),
            uefi_capable=bool(number(19) & 8) if length >= 20 else None,
        )
    if kind == 1:
        return _known(vendor=text(4), product=text(5), version=text(6), family=text(26))
    if kind == 2:
        board_type = _enum(
            (
                "Other",
                None,
                "Server blade",
                "Connectivity switch",
                "System module",
                "Processor module",
                "I/O module",
                "Memory module",
                "Daughterboard",
                "Motherboard",
                "Processor/memory module",
                "Processor/I/O module",
                "Interconnect",
            ),
            number(13),
        )
        return _known(vendor=text(4), name=text(5), version=text(6), type=board_type)
    if kind == 3:
        return _known(
            vendor=text(4),
            type=_enum(_CHASSIS, number(5) & 127),
            version=text(6),
            height_u=_positive(number(17), 254),
        )
    if kind == 4:
        status = number(24)
        populated = bool(status & 64)
        cpu = _known(
            socket=text(4),
            populated=populated,
            upgrade=_enum(_UPGRADES, number(25)),
            status={
                1: "Enabled",
                2: "Disabled by user",
                3: "Disabled by firmware",
                4: "Idle",
                7: "Other",
            }.get(status & 7)
            if populated
            else "Empty",
        )
        if populated:

            def count(byte, extended):
                value = number(byte)
                return _positive(number(extended, 2) if value == 255 else value)

            cpu.update(
                _known(
                    manufacturer=text(7),
                    version=text(16),
                    cores=count(35, 42),
                    enabled_cores=count(36, 44),
                    threads=count(37, 46),
                    enabled_threads=_positive(number(48, 2)),
                    max_mhz=_positive(number(20, 2)),
                    current_mhz=_positive(number(22, 2)),
                    external_mhz=_positive(number(18, 2)),
                )
            )
        return cpu
    if kind == 16:
        capacity = number(7, 4)
        maximum = (
            (_positive(number(15, 8), (1 << 64) - 2) or 0) / _MIB
            if capacity == 0x80000000
            else capacity / 1024
            if capacity < 0x80000000
            else None
        )
        location = _enum(
            (
                "Other",
                None,
                "Motherboard",
                "ISA",
                "EISA",
                "PCI",
                "MCA",
                "PCMCIA",
                "Proprietary",
                "NuBus",
            ),
            number(4),
        )
        return _known(
            handle=number(2, 2),
            location="CXL" if number(4) == 0xA4 else location,
            use=_enum(
                (
                    "Other",
                    None,
                    "System Memory",
                    "Video Memory",
                    "Flash Memory",
                    "Non-volatile RAM",
                    "Cache Memory",
                ),
                number(5),
            ),
            ecc=_enum(
                ("Other", None, "None", "Parity", "Single-bit ECC", "Multi-bit ECC", "CRC"), number(6)
            ),
            slots=_positive(number(13, 2)),
            max_mib=maximum or None,
            source="dmi",
        )

    size = number(12, 2)
    module = _known(
        slot=text(16), bank=text(17), array_handle=number(4, 2), source="dmi", present=size != 0
    )
    if not size:
        return module
    if size == 0xFFFF:
        mib = None
    elif size == 0x7FFF:
        mib = _positive(number(28, 4), 0x7FFFFFFF)
    elif size & 0x8000:
        mib = (size & 0x7FFF) / 1024 or None
    else:
        mib = size

    def speed(offset, extended):
        value = number(offset, 2)
        if value == 0xFFFF:
            value = number(extended, 4)
        return _positive(value, 0x7FFFFFFF)

    manufacturer = text(23)
    module.update(
        _known(
            mib=mib,
            width=_positive(number(10, 2)),
            rank=(number(27) or 0) & 15 or None,
            total_width=_positive(number(8, 2)),
            type=_enum(_TYPES, number(18)),
            form=_enum(_FORMS, number(14)),
            rated_mt=speed(21, 84),
            mt=speed(32, 88),
            manufacturer=manufacturer,
            manufacturer_name=_manufacturer_name(manufacturer, number(44, 2)),
            part_number=text(26),
            firmware=text(43),
            min_mv=_positive(number(34, 2)),
            max_mv=_positive(number(36, 2)),
            mv=_positive(number(38, 2)),
            detail=_flags(_DETAIL, number(19, 2)),
            technology=_enum(_TECH, number(40)),
            operating_mode=_flags(_MODES, number(41, 2)),
        )
    )
    for offset, name in (
        (52, "nonvolatile_mib"),
        (60, "volatile_mib"),
        (68, "cache_mib"),
        (76, "logical_mib"),
    ):
        value = _positive(number(offset, 8), (1 << 64) - 2)
        if value:
            module[name] = value / _MIB
    return module


def _entries(kinds=_LIMITS):
    result = {kind: {} for kind in kinds}
    try:
        with os.scandir(_ENTRIES) as entries:
            for entry in islice(entries, 4096):
                match = re.fullmatch(r"(0|1|2|3|4|16|17)-([0-9]{1,4})", entry.name)
                if not match or not entry.is_dir(follow_symlinks=False):
                    continue
                kind, index = map(int, match.groups())
                if kind not in result or index >= _LIMITS[kind]:
                    continue
                record = _record(kind, _read(_ENTRIES / entry.name / "raw", 16384))
                if record:
                    result[kind][index] = record
    except OSError:
        pass
    return result


_UDEV_FIELDS = {
    "LOCATOR": "slot",
    "BANK_LOCATOR": "bank",
    "MANUFACTURER": "manufacturer",
    "PART_NUMBER": "part_number",
    "TYPE": "type",
    "FORM_FACTOR": "form",
    "TYPE_DETAIL": "detail",
    "MEMORY_TECHNOLOGY": "technology",
    "MEMORY_OPERATING_MODE_CAPABILITY": "operating_mode",
    "FIRMWARE_VERSION": "firmware",
}
_UDEV_NUMBERS = {
    "SPEED_MTS": "rated_mt",
    "CONFIGURED_SPEED_MTS": "mt",
    "DATA_WIDTH": "width",
    "TOTAL_WIDTH": "total_width",
    "RANK": "rank",
}
_UDEV_VOLTAGES = {"MINIMUM_VOLTAGE": "min_mv", "MAXIMUM_VOLTAGE": "max_mv", "CONFIGURED_VOLTAGE": "mv"}
_UDEV_SIZES = {
    "SIZE": "mib",
    "VOLATILE_SIZE": "volatile_mib",
    "NON_VOLATILE_SIZE": "nonvolatile_mib",
    "CACHE_SIZE": "cache_mib",
    "LOGICAL_SIZE": "logical_mib",
}


def _udev():
    array = {}
    slots = {}
    manufacturer_ids = {}
    for line in _read(_UDEV, 256 * 1024).splitlines():
        if not line.startswith(b"E:MEMORY_"):
            continue
        name, _, raw = line[9:].partition(b"=")
        value = _clean(raw)
        if not value:
            continue
        if name == b"ARRAY_LOCATION":
            array["location"] = value
        elif name == b"ARRAY_EC_TYPE":
            array["ecc"] = value
        elif name == b"ARRAY_NUM_DEVICES":
            array["slots"] = _positive(value)
        elif name == b"ARRAY_MAX_CAPACITY":
            size = _positive(value, (1 << 64) - 2)
            if size:
                array["max_mib"] = size / _MIB
        else:
            match = re.fullmatch(rb"DEVICE_([0-9]{1,3})_([A-Z_]+)", name)
            if not match or int(match[1]) >= _LIMITS[17]:
                continue
            i, field = int(match[1]), match[2].decode("ascii")
            if field == "MODULE_MANUFACTURER_ID":
                manufacturer_ids[i] = value
                continue
            if field in _UDEV_FIELDS:
                key = _UDEV_FIELDS[field]
            elif field in _UDEV_NUMBERS:
                key = _UDEV_NUMBERS[field]
                value = _positive(value, 15 if key == "rank" else 65534)
            elif field in _UDEV_SIZES:
                key = _UDEV_SIZES[field]
                size = _positive(value, (1 << 64) - 2)
                if not size:
                    continue
                value = size / _MIB if size % _MIB else size // _MIB
            elif field in _UDEV_VOLTAGES:
                # Some versions of systemd round volts to one significant digit.
                if not re.fullmatch(r"[0-9]\.[0-9]{1,3}", value):
                    continue
                key = _UDEV_VOLTAGES[field]
                value = _positive(round(float(value) * 1000))
            elif field == "PRESENT" and value in ("0", "1"):
                key, value = "present", value == "1"
            else:
                continue
            if value is not None:
                slots.setdefault(i, {"source": "udev"})[key] = value
    for i, slot in slots.items():
        if slot.get("present") is False:
            slots[i] = {k: v for k, v in slot.items() if k in ("slot", "bank", "source", "present")}
        else:
            if "mib" in slot:
                slot["present"] = True
            name = _manufacturer_name(slot.get("manufacturer"), manufacturer_ids.get(i))
            if name:
                slot["manufacturer_name"] = name
    return (_known(**array, source="udev", use="System Memory") if array else {}), slots


def _chipsets():
    roles = {"0600": "host_bridge", "0601": "isa_bridge", "0c05": "smbus"}
    chips = {}
    try:
        with os.scandir(_PCI) as entries:
            for entry in islice(entries, 512):
                if not re.fullmatch(r"[0-9a-f]{4,8}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]", entry.name):
                    continue
                path = _PCI / entry.name
                code = _text(path / "class") or ""
                if not re.fullmatch(r"0x[0-9a-fA-F]{6}", code):
                    continue
                role = roles.get(code[2:6].lower())
                if not role:
                    continue
                vendor, device, revision = (
                    _text(path / k) or "" for k in ("vendor", "device", "revision")
                )
                if not all(re.fullmatch(r"0x[0-9a-fA-F]{4}", x) for x in (vendor, device)):
                    continue
                vendor, device = vendor[2:].lower(), device[2:].lower()
                rev = revision[2:].lower() if re.fullmatch(r"0x[0-9a-fA-F]{2}", revision) else None
                chips[role, vendor, device] = _known(
                    role=role, vendor_id=vendor, device_id=device, revision=rev
                )
                if len(chips) >= 16:
                    break
    except OSError:
        pass
    if not chips:
        return []
    vendors = {"8086": "Intel", "1022": "AMD", "1002": "AMD", "10de": "NVIDIA", "1106": "VIA"}
    for (_, v, d), chip in chips.items():
        names = pci_names.lookup(f"{v}:{d}")
        chip.update(
            _known(
                vendor=_clean(names.get("vendor")) or vendors.get(v), model=_clean(names.get("model"))
            )
        )
    return [chips[k] for k in sorted(chips)]


def _system_modules(board):
    excluded = {
        a["handle"]
        for a in board.get("arrays", ())
        if "handle" in a and a.get("use") not in (None, "System Memory", "Other")
    }
    for module in board.get("modules", ()):
        if module.get("present") is False or module.get("array_handle") in excluded:
            continue
        if module.get("mib"):
            yield module


def _memory_inventory(records):
    array, slots = _udev()
    arrays = [records[16][k] for k in sorted(records[16])]
    if not arrays and array:
        arrays.append(array)
    modules = []
    for i in sorted(slots.keys() | records[17].keys()):
        module = records[17].get(i) or slots[i]
        module.setdefault("slot", f"DIMM {i}")
        modules.append(module)
    result = dict(arrays=arrays, modules=modules)
    result["total_mib"] = sum(m["mib"] for m in _system_modules(result)) or None
    return result


def memory_modules(board=None) -> list[dict]:
    """Return the firmware fields for installed system memory with known capacity.

    With no snapshot, read only the memory arrays and slots for live validation.
    """
    if board is None:
        board = _memory_inventory(_entries((16, 17)))
    return [
        dict(
            slot=m.get("slot", ""),
            mib=m["mib"],
            type=m.get("type") or "RAM",
            form=m.get("form"),
            rated_mt=m.get("rated_mt"),
            mt=m.get("mt"),
            width=m.get("width"),
            rank=m.get("rank"),
            mv=m.get("mv"),
        )
        for m in _system_modules(board)
    ]


def read() -> dict:
    """Return public board properties. Each group remains available without DMI."""
    records = _entries()

    def group(kind, **names):
        fields = {k: _text(_DMI / attr) for k, attr in names.items()}
        return records[kind].get(0, {}) | _known(**fields)

    system = group(
        1,
        vendor="sys_vendor",
        product="product_name",
        version="product_version",
        family="product_family",
    )
    board = group(2, vendor="board_vendor", name="board_name", version="board_version")
    bios = (
        group(
            0,
            vendor="bios_vendor",
            version="bios_version",
            date="bios_date",
            release="bios_release",
            ec_release="ec_firmware_release",
        )
        | _boot()
    )
    chassis = group(3, vendor="chassis_vendor", version="chassis_version")
    kind = _positive(_text(_DMI / "chassis_type"), 255)
    if kind and (name := _enum(_CHASSIS, kind & 127)):
        chassis["type"] = name
    if not system.get("product") or not board.get("name"):
        model = _clean(_read(_DT / "model").split(b"\0", 1)[0])
        if model:
            board.setdefault("name", model)
            system.setdefault("product", model)
        compatible = [_clean(v) for v in _read(_DT / "compatible").split(b"\0", 8)[:8]]
        if any(compatible):
            system["compatible"] = [v for v in compatible if v]

    return dict(
        system=system,
        board=board,
        chassis=chassis,
        bios=bios,
        processors=[records[4][k] for k in sorted(records[4])],
        chipsets=_chipsets(),
        **_memory_inventory(records),
    )
