"""Stream CorePilot samples to a UTF-8 CSV with a fixed header.

Legacy columns use MHz, percent (load and battery), degrees Celsius (temp),
watts and RPM (fan). New measurement columns carry their units in the name.
Raw registers are hexadecimal. Missing readings are blank. Each write flushes
one record. The recorder does not sample devices or retain previous readings.
"""

import csv
import json
import re
import unicodedata
from collections import Counter

LOG_FIELDS = ("timestamp", "mhz", "load", "temp", "watts", "fan", "battery", "ac", "precise", "limits")
_LEGACY_CORE = ("mhz", "temp", "load")


def _columns(*names, **aliases):
    """Build a CSV column to source path table."""
    return {**{k: k for k in names}, **aliases}


_CLOCK = _columns("multiplier", vid_v="vid", mod_pct="mod", chip_mod_pct="chip_mod")
_THERMAL = _columns("thermal_raw", tjmax_c="tjmax", dts_c="dts")
_THROTTLE = {"throttle_" + k: "throttle." + k for k in ("count", "total_time_ms", "max_time_ms")}
_REASONS = {
    f"limit_{d.lower()}_{k}": f"limit_reasons.{d}.{k}"
    for d in ("CORE", "GPU", "RING")
    for k in ("active", "logged", "raw")
}
_POWER = {f"power_{d}_w": "power." + d for d in ("package", "core", "uncore", "dram")}
_PACKAGE_STATES = (2, 3, 6, 7, 8, 9, 10)


def _states(levels, source="cstates", prefix=""):
    return {f"{prefix}c{n}_pct": f"{source}.C{n}" for n in levels}


_SUMMARY = {
    **_columns(
        *LOG_FIELDS,
        "time",
        "model",
        "limits_available",
        monotonic_s="monotonic",
        bclk_mhz="bclk",
        tjmax_c="tjmax",
        dts_c="dts",
        tcc_c="tcc",
        power_psys_w="power.psys",
    ),
    **_CLOCK,
    **_REASONS,
    **_POWER,
    **_states(_PACKAGE_STATES, "package_cstates", "package_"),
}
_CORE = {**_columns(*_LEGACY_CORE, "id", "package"), **_THERMAL, **_THROTTLE, **_states((1, 3, 6, 7))}
_THREAD = {
    **_columns(
        "id",
        "package",
        "core",
        "mhz",
        "perf_raw",
        "mod_raw",
        load_pct="load",
        c0_pct="c0",
        temp_c="temp",
    ),
    **_CLOCK,
    **_THERMAL,
}
_PACKAGE = {
    **_columns("id", temp_c="temp", bclk_mhz="bclk", tcc_c="tcc", tcc_offset_c="tcc_offset"),
    **_THERMAL,
    **_THROTTLE,
    **_states(_PACKAGE_STATES),
    **_POWER,
    **_REASONS,
}
_CONSTRAINT = _columns("zone", "name", "package", "domain", power_w="watts", window_s="seconds")
_GPU = _columns(
    "pci",
    "name",
    "vendor",
    "driver",
    "state",
    "pstate",
    "mhz",
    "memory_mhz",
    "fan_pct",
    "active_pct",
    temp_c="temp",
    load_pct="load",
    power_w="watts",
    memory_used_mib="memory_used",
    memory_total_mib="memory_total",
    memory_load_pct="memory_load",
)
_FAN = _columns("name", "source", "rpm", "max_rpm")
_BATTERY = _columns(
    "name",
    "status",
    "wh",
    "full_wh",
    "design_wh",
    "cycles",
    charge_pct="percent",
    voltage_v="volts",
    current_a="amps",
    power_w="watts",
    remaining_s="seconds",
    health_pct="health",
    wear_pct="wear",
    charge_start_pct="charge_start",
    charge_end_pct="charge_end",
)
_DEVICE = _columns("ac", "primary_battery_name")
_CPU = _columns(
    "driver",
    "governor",
    "epp",
    "platform_profile",
    "min_mhz",
    "max_mhz",
    "turbo",
    "governors",
    "epp_choices",
    "platform_profiles",
)


def _json(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def _cell(key, value):
    if value is None:
        return ""
    if isinstance(value, int) and key.endswith("_raw"):
        return f"0x{value:08X}"
    if isinstance(value, (list, tuple)) and key.endswith(("limits", "_active", "_logged")):
        value = " | ".join(map(str, value))
    if isinstance(value, (dict, list, tuple)):
        return _json(value)
    if not isinstance(value, str):
        return value
    # Check untrusted text after whitespace, format characters and controls.
    # Numeric readings, including negative temperatures, stay numeric.
    for char in value:
        if char.isspace() or unicodedata.category(char) in ("Cc", "Cf"):
            continue
        if unicodedata.normalize("NFKC", char) in "=+-@":
            value = "'" + value
        break
    return value.replace("\r", "\\r").replace("\n", "\\n").replace("\t", "\\t").replace("\x00", "\\0")


def _flatten(record, prefix=""):
    for key, value in record.items():
        if isinstance(value, dict):
            yield from _flatten(value, prefix + key + ".")
        else:
            yield prefix + key, value


def _put(row, extra, prefix, record, columns):
    fields = dict(_flatten(record))
    for column, source in columns.items():
        row[prefix + column] = fields.pop(source, None)
    if fields:
        extra[prefix.rstrip("_") or "telemetry"] = fields


def _identity(kind, record):
    if kind in ("cores", "threads", "packages"):
        ident = str(record.get("id"))
        if not re.fullmatch(r"[0-9]+(?::[0-9]+)?", ident):
            return None
        if kind == "cores" and ":" not in ident and record.get("package") is not None:
            return f"{record['package']}:{ident}"
        return ident
    if kind == "gpus":
        return (record.get("pci") or "").lower() or None
    if kind == "fans":
        return (record.get("source"), record["name"]) if record.get("name") else None
    if kind == "batteries":
        return record.get("name") or None
    if record.get("zone") and record.get("name"):
        return record["zone"], record.get("package"), record.get("domain"), record["name"]
    return None


class _Group:
    """Bind slots once. Never assign an absent device's columns to a replacement."""

    def __init__(self, kind, prefix, columns, initial, reserve=0):
        self.kind = kind
        self.columns = columns
        self.slots = {}
        self.prefixes = []
        if reserve:
            self.prefixes = [f"{prefix}{i}_" for i in range(max(len(initial), reserve))]
            self._bind(initial)
        else:
            for item in initial:
                identity = _identity(kind, item)
                label = f"{prefix}{item.get('id')}_"
                if identity is not None and identity not in self.slots and label not in self.prefixes:
                    self.slots[identity] = label
                    self.prefixes.append(label)

    def _bind(self, items):
        identities = [_identity(self.kind, item) for item in items]
        counts = Counter(identities)
        for identity in identities:
            if (
                identity is not None
                and counts[identity] == 1
                and identity not in self.slots
                and len(self.slots) < len(self.prefixes)
            ):
                self.slots[identity] = self.prefixes[len(self.slots)]
        return identities, counts

    def put(self, row, extra, items):
        identities, counts = self._bind(items)
        for item, identity in zip(items, identities):
            if identity not in self.slots or counts[identity] != 1:
                extra.setdefault(self.kind, []).append(item)
            else:
                _put(row, extra, self.slots[identity], item, self.columns)


def _devices(devices):
    result = dict(devices or {})
    primary = result.pop("battery", None)
    if primary:
        result["primary_battery_name"] = primary.get("name")
        if not result.get("batteries"):
            result["batteries"] = [primary]
        elif primary not in result["batteries"]:
            result["primary_battery"] = primary
    return result


class Recorder:
    """Create a new CSV and write only its header until write() is called.

    CPU columns are keyed by initial hardware IDs. Peripheral columns bind to
    PCI addresses, battery names or fan source/name pairs. Reserved columns
    allow sampling to start before device discovery. Additional or ambiguous
    items and unrecognized fields are retained in the extra_json column.
    """

    def __init__(self, path, r, devices):
        devices = _devices(devices)
        self._processors = (
            _Group("cores", "core", _CORE, r.get("cores") or []),
            _Group("threads", "thread", _THREAD, r.get("threads") or []),
            _Group("packages", "package", _PACKAGE, r.get("packages") or []),
            _Group("power_limits", "power_limit", _CONSTRAINT, r.get("power_limits") or [], 2),
        )
        self._peripherals = (
            _Group("gpus", "gpu", _GPU, devices.get("gpus") or [], 2),
            _Group("batteries", "battery", _BATTERY, devices.get("batteries") or [], 1),
            _Group("fans", "fan", _FAN, devices.get("fans") or [], 2),
        )
        names = list(LOG_FIELDS)
        for prefix in self._processors[0].prefixes:
            names.extend(prefix + k for k in _LEGACY_CORE)
        names.extend(k for k in _SUMMARY if k not in LOG_FIELDS)
        for group in self._processors + self._peripherals:
            for prefix in group.prefixes:
                names.extend(
                    prefix + k for k in group.columns if group.kind != "cores" or k not in _LEGACY_CORE
                )
        names.extend("cpu_" + k for k in _CPU)
        names.extend("device_" + k for k in _DEVICE)
        names.append("extra_json")
        self.fieldnames = tuple(names)
        self._file = open(path, "w", encoding="utf-8-sig", newline="")
        try:
            self._writer = csv.writer(self._file)
            self._writer.writerow(self.fieldnames)
            self._file.flush()
        except BaseException:
            self.close()
            raise

    def write(self, r, devices):
        """Append and flush one complete sample using the original header."""
        row, extra = {}, {}
        telemetry, devices = dict(r), _devices(devices)
        for group in self._processors:
            group.put(row, extra, telemetry.pop(group.kind, None) or [])
        for group in self._peripherals:
            group.put(row, extra, devices.pop(group.kind, None) or [])
        _put(row, extra, "", telemetry, _SUMMARY)
        _put(row, extra, "cpu_", devices.pop("cpu", None) or {}, _CPU)
        _put(row, extra, "device_", devices, _DEVICE)
        row["extra_json"] = extra or None
        self._writer.writerow(_cell(k, row.get(k)) for k in self.fieldnames)
        self._file.flush()

    def close(self):
        """Close the stream. Repeated calls are safe."""
        self._file.close()
