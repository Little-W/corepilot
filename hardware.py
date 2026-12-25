# SPDX-License-Identifier: GPL-3.0-only
"""Linux controls for a single Intel Core i7-11800H package.

The voltage conversion and mailbox encoding functions below are adapted from
George Whewell's undervolt.py, GPL-2.0-or-later (see LICENSE.undervolt).
https://github.com/georgewhewell/undervolt/blob/2d825f962b3cc57cb3b24337fec69b5ab25928eb/undervolt.py
This module is distributed under GPL-3.0 (see LICENSE).

PL1, PL2, clamp and both windows control package 0 via MSR_PKG_POWER_LIMIT.
The intel-rapl package zone also provides a read-only fallback. The separate
mmio_* limits use only package-0 constraints in intel-rapl-mmio:0. Firmware
and platform limits can independently restrict power. Enable and lock bits
are read-only. PL4 is the kernel's package peak_power in W. Reference for Tiger Lake
TCC fields: Linux drivers/thermal/intel/intel_tcc.c (GPL-2.0-only).
Register definitions follow Intel SDM Vol. 4, IA32_CLOCK_MODULATION,
MSR_POWER_CTL, IA32_HWP_REQUEST and Linux drivers/powercap/intel_rapl_msr.c.
IccMax requires VR addresses unavailable in the Tiger Lake voltage table.

Import has no hardware side effects. Reading voltage offsets sends OC read
commands via WRMSR. The helper should call read_settings() after applying.
"""

import fcntl
import os
import re
import time
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

_DEFAULT = (46, 46, 45, 45, 45, 44, 43, 42)
OFFSET_MIN_MV, OFFSET_MAX_MV = -200, 50
_FLEX_RATIO = 0x194
_OC_LOCK = 1 << 20
_MAX_BINS = 4
# Tiger Lake client: 3 is reserved, 4 is System Agent. No analogio domain.
# https://github.com/psyq321/PowerMonkey/blob/main/PowerMonkeyApp/CpuDataVR.c
_PLANES = {"core": 0, "cache": 2, "gpu": 1, "uncore": 4}
_EPP = {"performance", "balance_performance", "balance_power", "power", "default"}
_CPU = Path("/sys/devices/system/cpu")
_PSTATE = _CPU / "intel_pstate"
_TURBO = _PSTATE / "no_turbo"
_MIN, _MAX = "min_perf_pct", "max_perf_pct"
_BOOST = "hwp_dynamic_boost"
_TPL = {"pl1", "pl2", "tau", "tau2", "pl1_clamp", "pl2_clamp"}
_MMIO_POWER = {"mmio_pl1", "mmio_pl2"}
_MMIO_LIMITS = _MMIO_POWER | {"mmio_tau", "mmio_tau2"}
# Intel SDM Vol. 3B §16.10.4 and Vol. 4, RAPL and MSR_CONFIG_TDP_CONTROL.
# Each plane has separate POWER_LIMIT, ENERGY_STATUS and POLICY registers.
_BALANCE = {
    "power_balance_core": ("pp0", 0x638, 0x639, 0x63A),
    "power_balance_gpu": ("pp1", 0x640, 0x641, 0x642),
}
_CONFIG_TDP = 0x64B
_PLANE_LOCK = 1 << 31
_PRIORITY = 0x1F
_FIELDS = (
    _TPL
    | _MMIO_LIMITS
    | set(_BALANCE)
    | {
        "ratios",
        "epp",
        "turbo",
        "offsets",
        "temp_limit",
        _MIN,
        _MAX,
        _BOOST,
        "ring_min",
        "ring_max",
        "epp_value",
        "energy_perf_bias",
        "c1e",
        "clock_modulation",
        "idle_limit",
    }
)
_RING = _CPU / "intel_uncore_frequency/package_00_die_00"
_DUTIES = (50, 62.5, 75, 87.5, 100)
_POWER_CTL, _CLOCK, _HWP_REQUEST = 0x1FC, 0x19A, 0x774
_RAPL = Path("/sys/class/powercap/intel-rapl:0")
_MMIO = Path("/sys/class/powercap/intel-rapl-mmio:0")
_RATIO, _TEMP, _OC, _UNITS, _POWER = 0x1AD, 0x1A2, 0x150, 0x606, 0x610
_BUSY = 1 << 63
_VMASK = 0xFFE00000


# From georgewhewell/undervolt 2d825f9, functions convert_offset through
# pack_offset. Docstrings omitted and the signed minimum decoded as -1024.
def convert_offset(mV):
    return convert_rounded_offset(int(round(mV * 1.024)))


def unconvert_offset(y):
    return unconvert_rounded_offset(y) / 1.024


def convert_rounded_offset(x):
    return 0xFFE00000 & ((x & 0xFFF) << 21)


def unconvert_rounded_offset(y):
    x = y >> 21
    return x if x < 1024 else -(2048 - x)


def pack_offset(plane_index, offset=None):
    return (1 << 63) | (plane_index << 40) | (1 << 36) | ((offset is not None) << 32) | (offset or 0)


@contextmanager
def _exclusive():
    # Serialize cooperating helper processes without creating a lock file.
    with open(__file__, "rb") as module:
        fcntl.flock(module, fcntl.LOCK_EX)
        yield


def _read(path):
    return path.read_text(encoding="ascii").strip()


def _write(path, value):
    data = (value + "\n").encode("ascii")
    fd = os.open(path, os.O_WRONLY)
    try:
        if os.write(fd, data) != len(data):
            raise OSError(f"{path} 写入不完整")
    finally:
        os.close(fd)


def _check_cpu():
    for record in _read(Path("/proc/cpuinfo")).split("\n\n"):
        fields = dict(line.split(":", 1) for line in record.splitlines() if ":" in line)
        info = {k.strip(): v.strip() for k, v in fields.items()}
        if (
            info.get("vendor_id") != "GenuineIntel"
            or info.get("cpu family") != "6"
            or info.get("model") != "141"
            or info.get("physical id") != "0"
            or not re.search(r"\bi7-11800H\b", info.get("model name", ""))
        ):
            raise RuntimeError("仅支持 Intel Core i7-11800H")


def _cpu_list(path):
    cpus = set()
    for item in _read(path).split(","):
        first, _, last = item.partition("-")
        low, high = int(first), int(last or first)
        if not 0 <= low <= high < 16:
            raise RuntimeError("逻辑处理器编号超出 i7-11800H 范围")
        cpus.update(range(low, high + 1))
    if 0 not in cpus:
        raise RuntimeError("CPU 0 未在线")
    return sorted(cpus)


def _online():
    return _cpu_list(_CPU / "online")


def _idle_dir(cpu):
    return _CPU / f"cpu{cpu}/cpuidle"


def _idle_indices(cpu):
    return sorted(
        int(p.name[5:]) for p in _idle_dir(cpu).iterdir() if re.fullmatch(r"state[0-9]+", p.name)
    )


def _idle_writable(directory):
    return os.access(directory / "disable", os.W_OK)


def _idle_snapshot():
    """Return common names, deepest enabled index, CPUs and any write restriction."""
    cpus = _online()
    names = None
    rows = []
    writable = True
    for cpu in cpus:
        indices = _idle_indices(cpu)
        if not indices or indices != list(range(len(indices))):
            raise RuntimeError(f"CPU {cpu} 的空闲状态索引缺失或不连续")
        dirs = [_idle_dir(cpu) / f"state{i}" for i in indices]
        labels = [_read(d / "name") for d in dirs]
        if not all(labels) or (names is not None and labels != names):
            raise RuntimeError("逻辑处理器的空闲状态名称或顺序不一致")
        names = labels
        flags = [_read(d / "disable") for d in dirs]
        if any(flag not in ("0", "1") for flag in flags):
            raise RuntimeError(f"CPU {cpu} 的空闲状态开关无效")
        rows.append(flags)
        if not all(_idle_writable(d) for d in dirs[2:]):
            writable = False
    if cpus != _online() or cpus != _cpu_list(_CPU / "present"):
        return names, None, cpus, "部分逻辑处理器离线或在线列表已改变"
    if any(row != rows[0] for row in rows):
        return names, None, cpus, "各逻辑处理器启用的空闲状态不一致"
    flags = rows[0]
    limit = max((i for i, flag in enumerate(flags) if flag == "0"), default=None)
    if len(names) < 2 or names[0] != "POLL" or "POLL" in names[1:] or flags[:2] != ["0", "0"]:
        return names, limit, cpus, "必须保留 POLL 和第一个非 POLL 空闲状态"
    if flags != sorted(flags):
        return names, limit, cpus, "已启用的空闲状态不连续"
    if not writable:
        return names, limit, cpus, "空闲状态开关缺少写入权限"
    return names, limit, cpus, None


def _read_idle(result, warnings, locked):
    try:
        names, limit, _, issue = _idle_snapshot()
        result["idle_states"] = names
        if limit is not None:
            result["idle_limit"] = limit
    except (OSError, ValueError, RuntimeError) as error:
        issue = str(error)
    if issue:
        locked.append("idle_limit")
        warnings.append(f"idle_limit 不可修改，{issue}")


def _rd_cpu(cpu, reg):
    fd = os.open(f"/dev/cpu/{cpu}/msr", os.O_RDONLY)
    try:
        data = os.pread(fd, 8, reg)
        if len(data) != 8:
            raise OSError(f"MSR {reg:#x} 读取不完整")
        return int.from_bytes(data, "little")
    finally:
        os.close(fd)


def _wr_cpu(cpu, reg, value):
    fd = os.open(f"/dev/cpu/{cpu}/msr", os.O_WRONLY)
    try:
        if os.pwrite(fd, value.to_bytes(8, "little"), reg) != 8:
            raise OSError(f"MSR {reg:#x} 写入不完整")
    finally:
        os.close(fd)


def _rd(reg):
    return _rd_cpu(0, reg)


def _wr(reg, value):
    _wr_cpu(0, reg, value)


def _idle():
    deadline = time.monotonic() + 0.05
    while True:
        value = _rd(_OC)
        if not value & _BUSY:
            return value
        if time.monotonic() >= deadline:
            raise TimeoutError("OC mailbox 等待超时")
        time.sleep(0.0001)


def _mailbox(plane, data=None):
    return _oc_request(plane, pack_offset(plane, data))


def _oc_request(plane, command):
    _idle()
    _wr(_OC, command)
    reply = _idle()
    status = (reply >> 32) & 0xFF
    if status or ((reply >> 40) & 0xFF) not in (0, plane):
        raise RuntimeError(f"OC mailbox 电压域 {plane} 状态码 {status}，响应 {reply:#018x}")
    return reply & 0xFFFFFFFF


def _capabilities(plane):
    # GET_OC_CAPABILITIES (0x01), data[7:0] max ratio, [8] ratio, [10] offset.
    return _oc_request(plane, _BUSY | (plane << 40) | (1 << 32))


def _ratio_limits():
    flex = _rd(_FLEX_RATIO)
    if flex & _OC_LOCK or not _rd(0xCE) & (1 << 28):
        raise RuntimeError("固件已锁定睿频倍率")
    caps = _capabilities(_PLANES["core"])
    ceiling = caps & 0xFF
    if not caps & (1 << 8) or not _DEFAULT[0] <= ceiling <= 0x7F:
        raise RuntimeError("处理器未提供可调的睿频倍率范围")
    extra = min((flex >> 17) & 7, _MAX_BINS)
    return [min(ceiling, ratio + extra) for ratio in _DEFAULT]


def _can_offset(plane, raw):
    return (
        not raw & (1 << 20)
        and OFFSET_MIN_MV <= unconvert_offset(raw & _VMASK) <= OFFSET_MAX_MV
        and not _rd(_FLEX_RATIO) & _OC_LOCK
        and bool(_capabilities(plane) & (1 << 10))
    )


def _policies():
    policies = sorted(
        p for p in (_CPU / "cpufreq").glob("policy*") if re.fullmatch(r"policy[0-9]+", p.name)
    )
    if not policies:
        raise OSError("未找到 cpufreq 策略")
    return policies


def _epp():
    values = {_read(p / "energy_performance_preference") for p in _policies()}
    if len(values) != 1:
        raise RuntimeError("各个 CPU 策略的 EPP 不一致")
    return values.pop()


def _window(code, units):
    return (1 << (code & 31)) * (1 + (code >> 5) / 4) / (1 << ((units >> 16) & 15))


def _power(raw, units):
    scale = 1 << (units & 15)
    return dict(
        pl1=(raw & 0x7FFF) / scale,
        pl2=((raw >> 32) & 0x7FFF) / scale,
        tau=_window((raw >> 17) & 127, units),
        tau2=_window((raw >> 49) & 127, units),
        pl1_enabled=bool(raw & (1 << 15)),
        pl2_enabled=bool(raw & (1 << 47)),
        pl1_clamp=bool(raw & (1 << 16)),
        pl2_clamp=bool(raw & (1 << 48)),
        pl_locked=bool(raw & (1 << 63)),
    )


def _read_power_planes(result, warnings, locked, units):
    for key, (prefix, limit_reg, energy_reg, policy_reg) in _BALANCE.items():
        try:
            limit = _rd(limit_reg)
        except OSError as error:
            locked.append(key)
            warnings.append(f"{prefix} 功率限制读取失败，{error}")
        else:
            result[prefix + "_enabled"] = bool(limit & (1 << 15))
            result[prefix + "_clamp"] = bool(limit & (1 << 16))
            result[prefix + "_locked"] = bool(limit & _PLANE_LOCK)
            if limit & _PLANE_LOCK:
                locked.append(key)
            if units is not None:
                result[prefix + "_limit"] = (limit & 0x7FFF) / (1 << (units & 15))
                result[prefix + "_tau"] = _window((limit >> 17) & 127, units)
        try:
            result[key] = _rd(policy_reg) & _PRIORITY
        except OSError as error:
            warnings.append(f"{key} 读取失败，{error}")
        if units is not None:
            try:
                count = _rd(energy_reg) & 0xFFFFFFFF
                result[prefix + "_energy_j"] = count / (1 << ((units >> 8) & 31))
            except OSError as error:
                warnings.append(f"{prefix} 能量计数读取失败，{error}")
    try:
        control = _rd(_CONFIG_TDP)
        result["tdp_level"] = control & 3
        result["tdp_locked"] = bool(control & (1 << 31))
    except OSError as error:
        warnings.append(f"TDP 级别读取失败，{error}")


def _constraint_paths(zone, prefix):
    if _read(zone / "name") != "package-0":
        raise OSError("未找到 package-0")
    paths = {}
    fields = {"long_term": ("pl1", "tau"), "short_term": ("pl2", "tau2"), "peak_power": ("pl4",)}
    for index in range(3):
        stem = f"constraint_{index}_"
        try:
            kind = _read(zone / (stem + "name"))
        except FileNotFoundError:
            continue
        for field, suffix in zip(fields.get(kind, ()), ("power_limit_uw", "time_window_us")):
            key = field if field == "pl4" else prefix + field
            if key in paths:
                raise ValueError(f"重复的功率约束 {kind}")
            paths[key] = zone / (stem + suffix)
    return paths


# Linux drivers/powercap/intel_rapl_common.c, rapl_default_compute_time_window.
# This model uses 1/8 W and 1/1024 s. The kernel truncates the time unit
# to 976 us and divides by it BEFORE encoding the fractional multiplier.
# Only integral tick counts survive a sysfs write followed by a read.
# See https://github.com/torvalds/linux/blob/master/drivers/powercap/intel_rapl_common.c
_POWER_UW = 125_000
_TICK_US = 1_000_000 >> 10
_WINDOWS_US = tuple(
    ticks4 // 4 * _TICK_US
    for y in range(18)
    for ticks4 in ((4 + f) << y for f in range(4))
    if ticks4 % 4 == 0 and ticks4 <= 4 * (1 << 17)
)


def _mmio_target(key, value):
    micro = value * 1_000_000
    if key in _MMIO_POWER:
        return round(micro / _POWER_UW) * _POWER_UW
    return min(_WINDOWS_US, key=lambda us: abs(us - micro))


def _restorable(key, micro):
    if key in _MMIO_POWER:
        return 1_000_000 <= micro <= 150_000_000 and micro % _POWER_UW == 0
    minimum = _TICK_US * (1024 if key == "mmio_tau" else 1)
    return micro >= minimum and micro in _WINDOWS_US


def _sys_power(result, warnings, zone=_RAPL, prefix="", locked=None):
    paths = _constraint_paths(zone, prefix)
    if zone == _MMIO:
        enabled = _read(zone / "enabled")
        if enabled not in ("0", "1"):
            raise ValueError("MMIO enabled 数值无效")
        result["mmio_enabled"] = enabled == "1"
    for key, path in paths.items():
        try:
            micro = int(_read(path))
            result[key] = micro / 1_000_000
            if key in _MMIO_LIMITS and locked is not None:
                if not result["mmio_enabled"] or not _restorable(key, micro):
                    locked.append(key)
        except (OSError, ValueError) as error:
            warnings.append(f"{key} 读取失败，{error}")


def _temperature(raw):
    tj = (raw >> 16) & 255
    if not tj:
        raise RuntimeError("TjMax 无效")
    return tj - ((raw >> 24) & 63)


def _power_locked(raw):
    if raw & (1 << 63):
        return sorted(_TPL)
    locked = []
    if not raw & (1 << 15):
        locked.extend(["pl1", "tau", "pl1_clamp"])
    if not raw & (1 << 47):
        locked.extend(["pl2", "tau2", "pl2_clamp"])
    return locked


def _temp_locked(raw):
    # MSR_PLATFORM_INFO[30] advertises programmable TCC offset.
    return bool(raw & (1 << 31)) or not (_rd(0xCE) & (1 << 30))


def _pstate_value(key):
    text = _read(_TURBO if key == "turbo" else _PSTATE / key)
    if key in (_MIN, _MAX):
        if text.isdecimal() and 0 <= int(text) <= 100:
            return int(text)
    elif text in ("0", "1"):
        return text == ("0" if key == "turbo" else "1")
    raise ValueError(f"{key} 的 sysfs 数值无效")


def _uniform(values, name):
    values = set(values)
    if len(values) != 1:
        raise RuntimeError(f"各个逻辑处理器的 {name} 不一致")
    return values.pop()


def _valid_epp(value):
    return value in _EPP or (re.fullmatch(r"0|[1-9][0-9]{0,2}", value) and int(value) <= 255)


def _epp_number(policy):
    # intel_pstate prints names for some values. Read the actual HWP byte
    # because firmware and driver defaults can change the named presets.
    text = _read(policy / "energy_performance_preference")
    if text.isdecimal() and int(text) <= 255:
        return int(text)
    if text not in _EPP:
        raise ValueError("EPP 数值无效")
    if text == "performance":
        return 0
    if text == "power":
        return 255
    cpu = int(policy.name[6:])
    if not 0 <= cpu < 16:
        raise ValueError("EPP 策略编号无效")
    return (_rd_cpu(cpu, _HWP_REQUEST) >> 24) & 255


def _bias_path(cpu):
    return _CPU / f"cpu{cpu}/power/energy_perf_bias"


def _bias(cpu):
    value = int(_read(_bias_path(cpu)))
    if not 0 <= value <= 15:
        raise ValueError("energy_perf_bias 数值无效")
    return value


def _ring_ratio(name):
    ratio, remainder = divmod(int(_read(_RING / f"{name}_freq_khz")), 100_000)
    if remainder or not 1 <= ratio <= 127:
        raise ValueError("Ring 频率无法转换为整数倍率")
    return ratio


def _ring_range():
    low = max(8, _ring_ratio("initial_min"))
    high = min(38, _ring_ratio("initial_max"))
    current = _ring_ratio("min"), _ring_ratio("max")
    if not low <= current[0] <= current[1] <= high:
        raise RuntimeError("当前 Ring 倍率超出可恢复范围")
    return low, high, current


def _clock_pct(raw):
    return (raw & 15) * 6.25 if raw & 16 else 100


def _clock_state():
    raw = {cpu: _rd_cpu(cpu, _CLOCK) for cpu in _online()}
    duty = _uniform((_clock_pct(v) for v in raw.values()), "clock_modulation")
    return duty, raw


def _read_optional(result, warnings, locked):
    def clock():
        duty, raw = _clock_state()
        if duty not in _DUTIES or (duty == 100 and any(v & 15 for v in raw.values())):
            locked.append("clock_modulation")
        return duty

    readers = {
        "epp_value": lambda: _uniform((_epp_number(p) for p in _policies()), "EPP"),
        "energy_perf_bias": lambda: _uniform((_bias(c) for c in _online()), "EPB"),
        "clock_modulation": clock,
        "speed_shift": lambda: bool(_rd(0x770) & 1),
        "speedstep": lambda: bool(_rd(0x1A0) & (1 << 16)),
    }
    for name, read in readers.items():
        try:
            result[name] = read()
        except FileNotFoundError:
            continue
        except (ValueError, RuntimeError, OSError) as error:
            warnings.append(f"{name} 读取失败，{error}")
    try:
        control = _rd(_POWER_CTL)
        result.update(c1e=bool(control & 2), bd_prochot=bool(control & 1))
    except OSError as error:
        warnings.append(f"POWER_CTL 读取失败，{error}")
    if result.get("speed_shift"):
        try:
            requests = [_rd_cpu(cpu, _HWP_REQUEST) for cpu in _online()]
            for key, bit in (("speed_shift_min", 0), ("speed_shift_max", 8)):
                values = {(request >> bit) & 255 for request in requests}
                if len(values) == 1:
                    result[key] = values.pop()
        except (OSError, ValueError, RuntimeError) as error:
            warnings.append(f"Speed Shift 请求读取失败，{error}")
    try:
        _, _, (result["ring_min"], result["ring_max"]) = _ring_range()
    except FileNotFoundError:
        pass
    except (ValueError, RuntimeError, OSError) as error:
        warnings.append(f"Ring 倍率读取失败，{error}")
    try:
        _sys_power(result, warnings, _MMIO, "mmio_", locked)
    except FileNotFoundError:
        pass
    except (OSError, ValueError) as error:
        warnings.append(f"MMIO 功率读取失败，{error}")


def read_settings():
    """Return available controls in W, seconds, mV and °C, plus warnings and locked fields."""
    warnings = []
    locked = []
    result = {"warnings": warnings, "locked": locked}
    errors = (OSError, ValueError, RuntimeError)
    with _exclusive():
        try:
            _check_cpu()
        except errors as error:
            warnings.append(str(error))
            return result
        readers = {
            "ratios": lambda: list(_rd(_RATIO).to_bytes(8, "little")),
            "turbo": lambda: _pstate_value("turbo"),
            "epp": _epp,
        }
        for key, read in readers.items():
            try:
                result[key] = read()
            except errors as error:
                warnings.append(f"{key} 读取失败，{error}")
        if "ratios" in result:
            try:
                limits = _ratio_limits()
                result["ratio_limits"] = limits
                _check_ratios(result["ratios"], limits)
            except errors as error:
                locked.append("ratios")
                warnings.append(str(error))
        for key in (_MIN, _MAX, _BOOST):
            try:
                result[key] = _pstate_value(key)
            except FileNotFoundError:
                continue
            except errors as error:
                warnings.append(f"{key} 读取失败，{error}")
        try:
            temp = _rd(_TEMP)
            result["temp_limit"] = _temperature(temp)
            result["temp_locked"] = bool(temp & (1 << 31))
            if _temp_locked(temp):
                locked.append("temp_limit")
        except errors as error:
            locked.append("temp_limit")
            warnings.append(f"temp_limit 读取失败，{error}")
        units = None
        try:
            units = _rd(_UNITS)
            raw = _rd(_POWER)
            result.update(_power(raw, units))
            locked.extend(_power_locked(raw))
            if raw & (1 << 63):
                warnings.append("固件已锁定封装功率限制")
            for field, bit in (("pl1", 15), ("pl2", 47)):
                if not raw & (1 << bit):
                    warnings.append(f"{field} 未启用")
        except errors as error:
            locked.extend(sorted(_TPL))
            warnings.append(f"功率 MSR 不可用，{error}")
            try:
                _sys_power(result, warnings)
            except errors as error:
                warnings.append(f"powercap 读取失败，{error}")
        _read_power_planes(result, warnings, locked, units)
        _read_optional(result, warnings, locked)
        _read_idle(result, warnings, locked)
        offsets, modes, targets, ratios = {}, {}, {}, {}
        voltage_locked = []
        for name, plane in _PLANES.items():
            try:
                data = _mailbox(plane)
                offsets[name] = unconvert_offset(data & _VMASK)
                modes[name] = "override" if data & (1 << 20) else "adaptive"
                targets[name] = ((data >> 8) & 0xFFF) * 1000 / 1024
                ratios[name] = data & 255
                if not _can_offset(plane, data):
                    voltage_locked.append(name)
            except errors as error:
                voltage_locked.append(name)
                warnings.append(f"offsets.{name} 读取失败，{error}")
                if isinstance(error, (PermissionError, FileNotFoundError, TimeoutError)):
                    break
        if offsets:
            result.update(
                offsets=offsets,
                voltage_modes=modes,
                voltage_targets=targets,
                voltage_ratios=ratios,
                voltage_locked=voltage_locked,
            )
    return result


def _number(key, value, low, high):
    if type(value) not in (int, float) or not low <= value <= high:
        raise ValueError(f"{key} 必须在 {low} 至 {high} 之间")


def _check_ratios(values, limits):
    if (
        type(values) is not list
        or len(values) != len(_DEFAULT)
        or any(type(x) is not int or not 8 <= x <= limit for x, limit in zip(values, limits))
        or values != sorted(values, reverse=True)
    ):
        raise ValueError("ratios 必须为 8 个符合倍率范围的非递增整数")


def _validate(patch):
    if type(patch) is not dict or not patch or patch.keys() - _FIELDS:
        raise ValueError("设置为空或包含未知字段")
    if "idle_limit" in patch and (type(patch["idle_limit"]) is not int or patch["idle_limit"] < 1):
        raise ValueError("idle_limit 必须为正整数")
    if "ratios" in patch:
        _check_ratios(patch["ratios"], [base + _MAX_BINS for base in _DEFAULT])
    for key, high in (("pl1", 150), ("pl2", 150), ("tau", 128)):
        if key in patch:
            _number(key, patch[key], 1, high)
    if "temp_limit" in patch:
        t = patch["temp_limit"]
        if type(t) is not int or not 70 <= t <= 100:
            raise ValueError("temp_limit 必须为 70 至 100 的整数")
    if "tau2" in patch:
        _number("tau2", patch["tau2"], 1 / 1024, 128)
    for key in patch.keys() & _MMIO_POWER:
        _number(key, patch[key], 1, 150)
    for key, minimum in (("mmio_tau", 1), ("mmio_tau2", 1 / 1024)):
        if key in patch:
            # Also accept the exact displayed minimum when restoring a profile.
            if patch[key] != _mmio_target(key, minimum) / 1_000_000:
                _number(key, patch[key], minimum, 128)
    for key in ("turbo", _BOOST, "pl1_clamp", "pl2_clamp", "c1e"):
        if key in patch and type(patch[key]) is not bool:
            raise ValueError(f"{key} 必须为布尔值")
    for key in (_MIN, _MAX):
        if key in patch and (type(patch[key]) is not int or not 0 <= patch[key] <= 100):
            raise ValueError(f"{key} 必须为 0 至 100 的整数")
    if patch.get(_MIN, 0) > patch.get(_MAX, 100):
        raise ValueError("min_perf_pct 不得高于 max_perf_pct")
    for key, low, high in (
        ("ring_min", 8, 38),
        ("ring_max", 8, 38),
        ("energy_perf_bias", 0, 15),
        ("epp_value", 0, 255),
        ("power_balance_core", 0, 31),
        ("power_balance_gpu", 0, 31),
    ):
        if key in patch and (type(patch[key]) is not int or not low <= patch[key] <= high):
            raise ValueError(f"{key} 必须为 {low} 至 {high} 的整数")
    if "clock_modulation" in patch:
        duty = patch["clock_modulation"]
        if type(duty) not in (int, float) or duty not in _DUTIES:
            raise ValueError("clock_modulation 必须为 50、62.5、75、87.5 或 100")
    if "epp" in patch:
        if "epp_value" in patch:
            raise ValueError("epp 和 epp_value 只能设置一项")
        if type(patch["epp"]) is not str or not _valid_epp(patch["epp"]):
            raise ValueError("不支持此 EPP")
    if "offsets" in patch:
        offsets = patch["offsets"]
        if type(offsets) is not dict or not offsets or offsets.keys() - _PLANES.keys():
            raise ValueError("电压域为空或无效")
        for key, value in offsets.items():
            _number(key, value, OFFSET_MIN_MV, OFFSET_MAX_MV)


@dataclass
class _Change:
    name: str
    read: Callable
    write: Callable
    old: object
    new: object

    def verify(self, expected):
        actual = self.read()
        # intel_pstate resolves "default" to a concrete preference on read.
        if expected == "default" and _valid_epp(actual):
            return
        if actual != expected:
            raise RuntimeError(f"{self.name} 回读不符，预期 {expected}，读取到 {actual}")


def _register(name, reg, raw, mask, target):
    def write(value):
        current = _rd(reg)
        _wr(reg, (current & ~mask) | (value & mask))

    return _Change(name, lambda: _rd(reg), write, raw, (raw & ~mask) | (target & mask))


def _sysfs(path, target):
    return _Change(
        str(path), lambda: _read(path), lambda value: _write(path, value), _read(path), target
    )


def _set_pstate(key, value):
    if key == "turbo":
        _write(_TURBO, "0" if value else "1")
    else:
        _write(_PSTATE / key, str(int(value)))
    actual = _pstate_value(key)
    if actual != value:
        raise RuntimeError(f"{key} 回读不符，预期 {value}，读取到 {actual}")


def _write_performance(target):
    # Linux intel_pstate.c store_no_turbo() may lower min_perf_pct.
    # Re-read after switching in both directions, including during rollback.
    if "turbo" in target and _pstate_value("turbo") != target["turbo"]:
        _set_pstate("turbo", target["turbo"])
    current = {k: _pstate_value(k) for k in (_MIN, _MAX) if k in target}
    # Moving wholly above the current range requires raising the ceiling first.
    order = (_MAX, _MIN) if target.get(_MIN, 0) > current.get(_MAX, 100) else (_MIN, _MAX)
    for key in order:
        if key in current and current[key] != target[key]:
            _set_pstate(key, target[key])


def _performance_change(patch):
    old = {}
    if "turbo" in patch:
        old["turbo"] = _pstate_value("turbo")
    limits_requested = bool(patch.keys() & {_MIN, _MAX})
    switching = old.get("turbo") != patch.get("turbo")
    if limits_requested or switching:
        for key in (_MIN, _MAX):
            try:
                old[key] = _pstate_value(key)
            except FileNotFoundError:
                # Per-policy mode can lack both global percentage controls.
                if limits_requested:
                    raise ValueError(f"无法读取 {key}，无法检查性能范围") from None
    if patch.get(_MIN, old.get(_MIN, 0)) > patch.get(_MAX, old.get(_MAX, 100)):
        raise ValueError("min_perf_pct 不得高于 max_perf_pct")
    # Without a turbo transition, the other bound is only a validation input.
    if not switching:
        old = {k: v for k, v in old.items() if k in patch}
    new = {key: patch.get(key, value) for key, value in old.items()}
    return _Change(
        "intel_pstate", lambda: {k: _pstate_value(k) for k in old}, _write_performance, old, new
    )


def _balance_change(key, priority):
    prefix, limit_reg, _, policy_reg = _BALANCE[key]

    def check_lock():
        if _rd(limit_reg) & _PLANE_LOCK:
            raise RuntimeError(f"{prefix} 功率权重已锁定")

    def write(value):
        current = _rd(policy_reg)
        check_lock()
        _wr(policy_reg, (current & ~_PRIORITY) | (value & _PRIORITY))

    check_lock()
    old = _rd(policy_reg)
    return _Change(key, lambda: _rd(policy_reg), write, old, (old & ~_PRIORITY) | priority)


def _package_change(patch):
    raw, units = _rd(_POWER), _rd(_UNITS)
    if patch.keys() & set(_power_locked(raw)):
        raise RuntimeError("所选封装功率限制已锁定或关闭")
    scale = 1 << (units & 15)
    current = _power(raw, units)
    if ("pl1" in patch or "pl2" in patch) and patch.get("pl1", current["pl1"]) > patch.get(
        "pl2", current["pl2"]
    ):
        raise ValueError("PL1 不得高于 PL2")
    target = mask = 0
    for key, shift in (("pl1", 0), ("pl2", 32)):
        if key in patch:
            code = round(patch[key] * scale)
            if not 1 <= code <= 0x7FFF:
                raise ValueError(f"{key} 超出可编码范围")
            mask |= 0x7FFF << shift
            target |= code << shift
    for key, shift in (("tau", 17), ("tau2", 49)):
        if key in patch:
            code = min(
                range(128), key=lambda v: (abs(_window(v, units) - patch[key]), _window(v, units))
            )
            mask |= 127 << shift
            target |= code << shift
    for key, bit in (("pl1_clamp", 16), ("pl2_clamp", 48)):
        if key in patch:
            mask |= 1 << bit
            target |= int(patch[key]) << bit
    return _register("PL1/PL2", _POWER, raw, mask, target)


def _mmio_changes(patch):
    """Use only named constraints. The driver owns power-limit IRQ masking."""
    paths = _constraint_paths(_MMIO, "mmio_")
    if _read(_MMIO / "enabled") != "1":
        raise RuntimeError("MMIO 封装功率限制未启用")
    keys = patch.keys() & _MMIO_LIMITS
    required = (keys | _MMIO_POWER) if keys & _MMIO_POWER else keys
    if required - paths.keys():
        raise RuntimeError("MMIO 功率约束不可用")
    old = {k: int(_read(paths[k])) for k in required}
    new = {k: _mmio_target(k, patch[k]) for k in keys}
    for key in keys:
        if not _restorable(key, old[key]):
            raise RuntimeError(f"{key} 原值无法通过 sysfs 精确恢复")
    order = ["mmio_pl1", "mmio_pl2"]
    if keys & _MMIO_POWER:
        first, second = order
        if old[first] > old[second]:
            raise RuntimeError("当前 MMIO PL1 高于 PL2，无法按顺序恢复")
        if patch.get(first, old[first] / 1e6) > patch.get(second, old[second] / 1e6):
            raise ValueError("MMIO PL1 不得高于 PL2")
        if new.get(first, old[first]) > old[second]:
            order.reverse()
    for key in order + ["mmio_tau", "mmio_tau2"]:
        if key not in keys:
            continue
        path = paths[key]

        def write(value, k=key, p=path):
            current = _constraint_paths(_MMIO, "mmio_")
            if _read(_MMIO / "enabled") != "1" or current.get(k) != p:
                raise RuntimeError(f"{k} 的 MMIO 约束已改变")
            if k in _MMIO_POWER:
                other = "mmio_pl2" if k == "mmio_pl1" else "mmio_pl1"
                if current.get(other) != paths[other]:
                    raise RuntimeError(f"{other} 的 MMIO 约束已改变")
                peer = int(_read(paths[other]))
                if (k == "mmio_pl1" and value > peer) or (k == "mmio_pl2" and value < peer):
                    raise RuntimeError("MMIO 功率限制已改变，PL1 不得高于 PL2")
            _write(p, str(value))

        yield _Change(key, lambda p=path: int(_read(p)), write, old[key], new[key])


def _ring_changes(patch):
    low, high, (old_min, old_max) = _ring_range()
    new_min = patch.get("ring_min", old_min)
    new_max = patch.get("ring_max", old_max)
    if not low <= new_min <= new_max <= high:
        raise ValueError(f"Ring 倍率必须满足 {low} ≤ 最小值 ≤ 最大值 ≤ {high}")
    bounds = [("min", old_min, new_min), ("max", old_max, new_max)]
    if new_min > old_max:
        bounds.reverse()
    for name, old, new in bounds:
        if "ring_" + name in patch:
            path = _RING / f"{name}_freq_khz"
            yield _Change(
                "ring_" + name,
                lambda n=name: _ring_ratio(n),
                lambda v, p=path: _write(p, str(v * 100_000)),
                old,
                new,
            )


def _epp_changes(patch):
    target = patch["epp"] if "epp" in patch else str(patch["epp_value"])
    policies = _policies()
    if {p.name for p in policies} != {f"policy{cpu}" for cpu in _online()}:
        raise RuntimeError("EPP 策略与在线处理器不一致")
    for policy in policies:
        path = policy / "energy_performance_preference"
        if target.isdecimal():
            if _read(policy / "scaling_driver") not in ("intel_pstate", "intel_cpufreq"):
                raise RuntimeError("数值 EPP 需要 Intel P-state 驱动")
            original = _read(path)
            old = _epp_number(policy)

            def write(value, p=path, name=original, previous=old):
                _write(p, name if value == previous and name in _EPP - {"default"} else str(value))

            yield _Change(str(path), lambda p=policy: _epp_number(p), write, old, int(target))
        else:
            choices = _read(policy / "energy_performance_available_preferences").split()
            if target not in choices:
                raise ValueError(f"{policy.name} 不支持此 EPP")
            change = _sysfs(path, target)
            if not _valid_epp(change.old):
                raise RuntimeError(f"{policy.name} 当前 EPP 无法恢复")
            yield change


def _clock_changes(duty):
    old, values = _clock_state()
    if old not in _DUTIES or (old == 100 and any(v & 15 for v in values.values())):
        raise RuntimeError("当前时钟调制设置无法通过百分比准确恢复")
    # Even codes only, leaving the extended duty-cycle bit clear.
    code = 0 if duty == 100 else 16 | int(duty / 6.25)
    for cpu, raw in values.items():

        def write(value, c=cpu):
            current = _rd_cpu(c, _CLOCK)
            _wr_cpu(c, _CLOCK, (current & ~31) | (value & 31))

        yield _Change(
            f"CPU {cpu} clock_modulation",
            lambda c=cpu: _rd_cpu(c, _CLOCK),
            write,
            raw,
            (raw & ~31) | code,
        )


def _offset_change(name, mv):
    plane = _PLANES[name]
    raw = _mailbox(plane)
    if not _can_offset(plane, raw):
        raise RuntimeError(f"{name} 当前电压模式或偏移无法安全恢复")
    # Both endpoints must remain restorable after rounding to 1/1024 V.
    steps = max(int(OFFSET_MIN_MV * 1.024), min(int(OFFSET_MAX_MV * 1.024), round(mv * 1.024)))
    encoded = convert_rounded_offset(steps)
    target = (raw & ~_VMASK) | encoded

    def write(value):
        current = _mailbox(plane)
        if (current ^ raw) & ~_VMASK:
            raise RuntimeError(f"{name} 电压控制参数已改变")
        _mailbox(plane, value)

    return _Change(name, lambda: _mailbox(plane), write, raw, target)


def _idle_changes(snapshot, target):
    names, old, cpus, issue = snapshot
    if issue:
        raise RuntimeError(issue)
    if target >= len(names):
        raise ValueError(f"idle_limit 必须在 1 至 {len(names) - 1} 之间")
    # Disable deepest states first. Re-enable shallow states first. Undoing
    # these operations in reverse order also preserves a contiguous range.
    disabling = target < old
    indices = range(old, target, -1) if disabling else range(old + 1, target + 1)
    for i in indices:
        for cpu in cpus:
            directory = _idle_dir(cpu) / f"state{i}"

            def write(value, d=directory, label=names[i]):
                if _read(d / "name") != label:
                    raise RuntimeError(f"{d} 的空闲状态名称已改变")
                _write(d / "disable", value)

            path = directory / "disable"
            yield _Change(
                str(path),
                lambda p=path: _read(p),
                write,
                "0" if disabling else "1",
                "1" if disabling else "0",
            )


def _plan(patch):
    if "ratios" in patch:
        limits = _ratio_limits()
        raw = _rd(_RATIO)
        _check_ratios(list(raw.to_bytes(8, "little")), limits)
        _check_ratios(patch["ratios"], limits)
        target = int.from_bytes(bytes(patch["ratios"]), "little")
        yield _register("ratios", _RATIO, raw, (1 << 64) - 1, target)
    if patch.keys() & _TPL:
        yield _package_change(patch)
    for key in _BALANCE:
        if key in patch:
            yield _balance_change(key, patch[key])
    if patch.keys() & _MMIO_LIMITS:
        yield from _mmio_changes(patch)
    if patch.keys() & {"ring_min", "ring_max"}:
        yield from _ring_changes(patch)
    if "c1e" in patch:
        yield _register("c1e", _POWER_CTL, _rd(_POWER_CTL), 2, int(patch["c1e"]) << 1)
    if "clock_modulation" in patch:
        yield from _clock_changes(patch["clock_modulation"])
    if "temp_limit" in patch:
        raw = _rd(_TEMP)
        _temperature(raw)
        delta = ((raw >> 16) & 255) - patch["temp_limit"]
        if not 0 <= delta <= 63:
            raise ValueError("温度上限超出 TCC 可设置范围")
        if _temp_locked(raw):
            raise RuntimeError("温度上限已锁定")
        yield _register("temp_limit", _TEMP, raw, 63 << 24, delta << 24)
    if patch.keys() & {"turbo", _MIN, _MAX}:
        yield _performance_change(patch)
    if _BOOST in patch:
        yield _Change(
            _BOOST,
            lambda: _pstate_value(_BOOST),
            lambda value: _set_pstate(_BOOST, value),
            _pstate_value(_BOOST),
            patch[_BOOST],
        )
    if patch.keys() & {"epp", "epp_value"}:
        yield from _epp_changes(patch)
    if "energy_perf_bias" in patch:
        for cpu in _online():
            path = _bias_path(cpu)
            yield _Change(
                str(path),
                lambda c=cpu: _bias(c),
                lambda v, p=path: _write(p, str(v)),
                _bias(cpu),
                patch["energy_perf_bias"],
            )
    for name, mv in patch.get("offsets", {}).items():
        yield _offset_change(name, mv)


def apply_settings(patch):
    """Apply a nonempty subset and return None. Raise on any failed operation.

    Ratios are eight nonincreasing integers from 8 to the live per-core-count limits.
    PL1 <= PL2, 1..150 W. Tau is 1..128 s. Hardware rounds power, time and
    offsets to supported steps. Offsets are -200..+50 mV, TCC is 70..100 °C
    up to TjMax, turbo is bool and EPP must be advertised by every policy.
    Optional intel_pstate limits are integer percentages, 0 <= min <= max
    <= 100. Kernel clamping fails verification. hwp_dynamic_boost is bool.
    tau2 is 1/1024..128 s. pl1_clamp, pl2_clamp and c1e are bool.
    ring_min and ring_max are ratios within the initial driver range (8..38).
    epp_value (0..255) and epp are alternatives. energy_perf_bias is 0..15.
    clock_modulation is 50..100 percent in 12.5 point steps, 100 disables
    software modulation. mmio_pl1, mmio_pl2, mmio_tau and mmio_tau2 use
    the same bounds and the nearest reversible powercap step. Power enable
    bits, BD PROCHOT, PL4, SpeedStep, Speed Shift and locks are read-only.
    idle_limit is the highest enabled Linux cpuidle index, from 1 through
    len(idle_states) - 1. The last index enables all advertised states.
    power_balance_core and power_balance_gpu are independent integer
    priorities (0..31, highest 31). PP0/PP1 limits and TDP are read-only.
    """
    _validate(patch)
    with _exclusive():
        _check_cpu()
        per_cpu = patch.keys() & {
            "epp",
            "epp_value",
            "energy_perf_bias",
            "clock_modulation",
            "idle_limit",
        }
        online = _online() if per_cpu else None
        changes = []
        if "idle_limit" in patch:
            idle = _idle_snapshot()
            changes.extend(_idle_changes(idle, patch["idle_limit"]))
        changes.extend(_plan(patch))
        attempted = []
        try:
            if per_cpu and online != _online():
                raise RuntimeError("在线处理器列表已改变")
            if "idle_limit" in patch and _idle_snapshot() != idle:
                raise RuntimeError("cpuidle 空闲状态已改变")
            for change in changes:
                if change.old == change.new:
                    continue
                change.verify(change.old)
                attempted.append(change)
                change.write(change.new)
                change.verify(change.new)
            for change in changes:
                change.verify(change.new)
            if "idle_limit" in patch and _idle_snapshot() != (
                idle[0],
                patch["idle_limit"],
                online,
                None,
            ):
                raise RuntimeError("cpuidle 空闲状态回读不符")
            if per_cpu and online != _online():
                raise RuntimeError("在线处理器列表已改变")
        except BaseException as error:
            failures = []
            for change in reversed(attempted):
                try:
                    try:
                        unchanged = change.read() == change.old
                    except Exception:
                        unchanged = False
                    if not unchanged:
                        change.write(change.old)
                    change.verify(change.old)
                except Exception as failure:
                    failures.append(f"{change.name} {failure}")
            details = "，回滚失败 " + "，".join(failures) if failures else ""
            raise RuntimeError(f"设置失败，{error}{details}") from error
