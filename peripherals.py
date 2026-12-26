"""普通用户的 Linux 只读监测。请在后台线程中复用 Peripherals 实例。

sample() 返回可用 JSON 表示的数据，缺少的读数为 None。
GPU 温度以 °C 表示，频率以 MHz 表示，显存以 MiB 表示，功率以 W 表示。
load 为驱动报告的负载百分比，active_pct 为 Intel GPU 在两次采样之间
未处于 RC6 休眠状态的时间百分比。风扇转速以 RPM 表示。
电池电流与功率取绝对值，方向由 status 表示。seconds 表示至充满或耗尽
的秒数。仅提供电荷量的电池按设计电压或当前电压估算能量。
"""

import csv
import math
import re
import subprocess
import time
from pathlib import Path

import pci_names

_SYS = Path("/sys")
_VENDORS = {"0x10de": "NVIDIA", "0x1002": "AMD", "0x8086": "Intel"}
_MIB = 1024 * 1024
_SMI = "/usr/bin/nvidia-smi"
_POWER_LIMITS = {
    "enforced.power.limit": "power_limit_enforced",
    "power.default_limit": "power_limit_default",
    "power.max_limit": "power_limit_max",
}
_NVIDIA_CLOCK_REASONS = {
    0x001: "idle",
    0x002: "application_clock",
    0x004: "power",
    0x008: "hardware",
    0x010: "sync_boost",
    0x020: "temperature",
    0x040: "hardware_temperature",
    0x080: "power_brake",
    0x100: "display_clock",
    0x200: "board",
    0x400: "reliability",
}


def nvidia_clock_reasons(raw):
    """Return stable names for the active NVML clock event bits."""
    if type(raw) is not int or not 0 <= raw < 1 << 64:
        return []
    names = [name for bit, name in _NVIDIA_CLOCK_REASONS.items() if raw & bit]
    unknown = raw & ~sum(_NVIDIA_CLOCK_REASONS)
    if unknown:
        names.append(f"0x{unknown:X}")
    return names


def _paths(root, pattern):
    try:
        return sorted(root.glob(pattern))
    except OSError:
        return []


def _text(path):
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip() or None
    except OSError:
        return None


def _number(path, divisor=1):
    try:
        value = int(_text(path))
        return value / divisor if divisor != 1 else value
    except (ValueError, TypeError, OverflowError):
        return None


def _first(root, names, divisor=1):
    for name in names:
        value = _number(root / name, divisor)
        if value is not None:
            return value
    return None


def _percent(value, total):
    if value is not None and total and total > 0:
        return round(max(0, min(100, 100 * value / total)), 2)
    return None


def _battery(path):
    status = _text(path / "status")
    volts = _number(path / "voltage_now", 1e6)
    nominal = _number(path / "voltage_min_design", 1e6) or volts
    amps = _first(path, ("current_now", "current_avg"), 1e6)
    watts = _first(path, ("power_now", "power_avg"), 1e6)
    if amps is not None:
        amps = abs(amps)
        if watts is None and volts:
            watts = amps * volts
    if watts is not None:
        watts = abs(watts)
        if amps is None and volts:
            amps = watts / volts

    keys = ("now", "full", "full_design")
    energy = [_number(path / ("energy_" + k), 1e6) for k in keys]
    charge = [_number(path / ("charge_" + k), 1e6) for k in keys]
    for i, ah in enumerate(charge):
        if energy[i] is None and ah is not None and nominal:
            energy[i] = ah * nominal
    wh, full_wh, design_wh = energy
    now, full, design = charge if charge[0] is not None and charge[1] else energy
    percent = _number(path / "capacity")
    if percent is None or not 0 <= percent <= 100:
        percent = _percent(now, full)
    health = _percent(full, design)
    if health is None:
        health = _percent(full_wh, design_wh)

    seconds = None
    if status in ("Charging", "Discharging"):
        charging = status == "Charging"
        prefix = "time_to_full_" if charging else "time_to_empty_"
        seconds = _first(path, (prefix + "now", prefix + "avg"))
        if not seconds or seconds < 0:
            seconds = None
            for (level, maximum, _), rate in ((charge, amps), (energy, watts)):
                if rate and level is not None and (not charging or maximum):
                    remaining = maximum - level if charging else level
                    seconds = round(max(0, remaining) * 3600 / rate)
                    break

    return dict(
        name=path.name,
        status=status,
        percent=percent,
        volts=volts,
        amps=amps,
        watts=watts,
        wh=wh,
        full_wh=full_wh,
        design_wh=design_wh,
        cycles=_number(path / "cycle_count"),
        seconds=seconds,
        health=health,
        wear=None if health is None else round(100 - health, 2),
        charge_start=_number(path / "charge_control_start_threshold"),
        charge_end=_number(path / "charge_control_end_threshold"),
    )


def _supplies():
    batteries, online = [], []
    for path in _paths(_SYS / "class/power_supply", "*"):
        if _text(path / "scope") == "Device":
            continue
        kind = _text(path / "type") or ""
        if kind == "Battery" and _number(path / "present") != 0:
            batteries.append(_battery(path))
        elif kind in ("Mains", "Wireless") or kind.startswith("USB"):
            value = _number(path / "online")
            if value in (0, 1):
                online.append(bool(value))
    return batteries, any(online) if online else None


def _cpu():
    cpu = _SYS / "devices/system/cpu"
    policies = _paths(cpu / "cpufreq", "policy[0-9]*")

    def values(name):
        return sorted({v for p in policies if (v := _text(p / name))})

    def choices(name):
        return sorted({word for line in values(name) for word in line.split()})

    def limit(name, fn):
        return fn((v for p in policies if (v := _number(p / name, 1000)) is not None), default=None)

    disabled = _number(cpu / "intel_pstate/no_turbo")
    boost = _number(cpu / "cpufreq/boost")
    turbo = not disabled if disabled in (0, 1) else bool(boost) if boost in (0, 1) else None
    acpi = _SYS / "firmware/acpi"
    return dict(
        driver=", ".join(values("scaling_driver")) or None,
        governor=", ".join(values("scaling_governor")) or None,
        epp=", ".join(values("energy_performance_preference")) or None,
        platform_profile=_text(acpi / "platform_profile"),
        min_mhz=limit("scaling_min_freq", min),
        max_mhz=limit("scaling_max_freq", max),
        turbo=turbo,
        governors=choices("scaling_available_governors"),
        epp_choices=choices("energy_performance_available_preferences"),
        platform_profiles=(_text(acpi / "platform_profile_choices") or "").split(),
    )


def _model(vendor, device):
    pci_id = vendor.removeprefix("0x") + ":" + device.removeprefix("0x")
    return pci_names.lookup(pci_id).get("model", device)


def _devices():
    devices = {}
    for dev in _paths(_SYS / "bus/pci/devices", "*"):
        if not (_text(dev / "class") or "").startswith("0x03"):
            continue
        vendor = _text(dev / "vendor")
        if not vendor or not re.fullmatch("0x[0-9a-fA-F]{4}", vendor):
            continue
        try:
            driver = (dev / "driver").readlink().name
        except OSError:
            driver = None
        device = _text(dev / "device") or ""
        company = _VENDORS.get(vendor)
        if not company:
            company = pci_names.lookup(f"{vendor[2:]}:{device[2:]}").get("vendor", vendor)
        model = _model(vendor, device) if device else ""
        gpu = dict.fromkeys(
            (
                "temp",
                "load",
                "mhz",
                "memory_mhz",
                "memory_used",
                "memory_total",
                "watts",
                *_POWER_LIMITS.values(),
                "fan_pct",
                "active_pct",
                "memory_load",
                "pstate",
                "clock_reasons",
            )
        )
        gpu.update(
            pci=dev.name,
            vendor=company,
            driver=driver,
            name=f"{company} {model}".strip(),
            state=_text(dev / "power/runtime_status") or "unknown",
        )
        devices[dev.name] = gpu
    return devices


def _smi_value(raw):
    try:
        value = float(raw)
        return value if math.isfinite(value) and value >= 0 else None
    except ValueError:
        return None


def _active(gpu):
    if gpu["state"] != "active":
        return False
    status = _SYS / "bus/pci/devices" / gpu["pci"] / "power/runtime_status"
    gpu["state"] = _text(status) or "unknown"
    return gpu["state"] == "active"


def _smi_query(limits, reasons):
    fields = (
        "pci.bus_id,name,temperature.gpu,utilization.gpu,clocks.current.graphics,"
        "clocks.current.memory,memory.used,memory.total,power.draw,fan.speed,"
        "utilization.memory,pstate"
    )
    if limits:
        fields += "," + ",".join(_POWER_LIMITS)
    if reasons:
        fields += ",clocks_throttle_reasons.active"
    return subprocess.run(
        [_SMI, "--query-gpu=" + fields, "--format=csv,noheader,nounits"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=1,
        check=True,
        encoding="utf-8",
        errors="replace",
    ).stdout


def _nvidia_rows(devices, output):
    keys = (
        "temp",
        "load",
        "mhz",
        "memory_mhz",
        "memory_used",
        "memory_total",
        "watts",
        "fan_pct",
        "memory_load",
    )
    for row in csv.reader(output.splitlines(), skipinitialspace=True):
        if len(row) not in (12, 13, 12 + len(_POWER_LIMITS), 13 + len(_POWER_LIMITS)):
            continue
        gpu = devices.get(row[0].strip().lower()[-12:])
        if not gpu or gpu["vendor"] != "NVIDIA":
            continue
        gpu["name"] = row[1].strip() or gpu["name"]
        gpu["pstate"] = row[11] if row[11].startswith("P") else None
        for key, raw in zip(keys, row[2:11]):
            value = _smi_value(raw)
            if value is not None:
                gpu[key] = value
        for key, raw in zip(_POWER_LIMITS.values(), row[12:15] if len(row) >= 15 else ()):
            gpu[key] = _smi_value(raw)
        if len(row) in (13, 16):
            try:
                raw = int(row[-1].strip(), 0)
                if 0 <= raw < 1 << 64:
                    gpu["clock_reasons"] = raw
            except ValueError:
                pass


def _dpm(path):
    for line in (_text(path) or "").splitlines():
        if "*" in line:
            match = re.search(r"(?<![.\d-])(\d+(?:\.\d+)?)\s*MHz", line, re.I)
            if match:
                return _smi_value(match.group(1))
    return None


def _fans(hw):
    result = []
    for path in _paths(hw, "fan[0-9]*_input"):
        number = path.name.split("_")[0]
        rpm = _number(path)
        if rpm is None or rpm < 0:
            continue
        label = _text(hw / (number + "_label"))
        result.append(
            (
                number,
                dict(
                    name=label or number,
                    rpm=rpm,
                    source=_text(hw / "name") or hw.name,
                    max_rpm=_number(hw / (number + "_max")),
                ),
            )
        )
    return result


class Peripherals:
    """sample() 是同步调用，供后台线程定期执行，无须管理员权限。"""

    def __init__(self):
        self._counters = {}
        self._retry = 0
        self._limits_retry = 0
        self._reasons_retry = 0
        self._previous = {}

    def _nvidia(self, devices):
        targets = [g for g in devices.values() if g["vendor"] == "NVIDIA"]
        if not any(g["driver"] == "nvidia" for g in targets):
            return
        # nvidia-smi 可能枚举所有显卡，降级查询前也要重新检查休眠状态。
        if not all(_active(gpu) for gpu in targets):
            return
        now = time.monotonic()
        limits = now >= self._limits_retry
        reasons = now >= self._reasons_retry
        attempts = [(limits, reasons)]
        if reasons:
            attempts.append((limits, False))
        if limits:
            attempts.append((False, reasons))
        if limits and reasons:
            attempts.append((False, False))
        for index, (try_limits, try_reasons) in enumerate(attempts):
            if index and not all(_active(gpu) for gpu in targets):
                return
            try:
                output = _smi_query(try_limits, try_reasons)
                if limits and not try_limits:
                    self._limits_retry = now + 300
                if reasons and not try_reasons:
                    self._reasons_retry = now + 300
                break
            except subprocess.CalledProcessError:
                if index == len(attempts) - 1:
                    raise
        _nvidia_rows(devices, output)

    def _rate(self, path):
        value = _number(path)
        now = time.monotonic()
        last = self._previous.get(path)
        self._counters[path] = now, value
        if last and value is not None:
            start, old = last
            if old is not None and value >= old and now > start:
                return (value - old) / (now - start)
        return None

    def _gpu_hwmon(self, gpu, hw):
        temp = _number(hw / "temp1_input", 1000)
        if temp is not None and -50 <= temp <= 150:
            gpu["temp"] = temp
        power = _first(hw, ("power1_average", "power1_input"), 1e6)
        if power is None:
            rate = self._rate(hw / "energy1_input")
            if rate is not None:
                power = rate / 1e6
        if power is not None and power >= 0:
            gpu["watts"] = power
        for key, name in (("mhz", "freq1_input"), ("memory_mhz", "freq2_input")):
            freq = _number(hw / name, 1e6)
            if freq is not None:
                gpu[key] = freq

    def _gpu_stats(self, gpu, dev):
        gpu["load"] = _number(dev / "gpu_busy_percent")
        gpu["memory_load"] = _number(dev / "mem_busy_percent")
        gpu["memory_used"] = _number(dev / "mem_info_vram_used", _MIB)
        gpu["memory_total"] = _number(dev / "mem_info_vram_total", _MIB)
        if gpu["vendor"] == "AMD":
            for key, name in (("mhz", "pp_dpm_sclk"), ("memory_mhz", "pp_dpm_mclk")):
                if gpu[key] is None:
                    gpu[key] = _dpm(dev / name)
        if gpu["vendor"] == "Intel":
            for card in _paths(dev / "drm", "card[0-9]*"):
                freq = _first(card, ("gt_act_freq_mhz", "gt/gt0/rps_act_freq_mhz", "gt_cur_freq_mhz"))
                if freq is not None:
                    gpu["mhz"] = freq
                gt = card / "gt/gt0"
                if _number(gt / "rc6_enable"):
                    rate = self._rate(gt / "rc6_residency_ms")
                    if rate is not None:
                        gpu["active_pct"] = round(max(0, min(100, 100 - rate / 10)), 2)
            if gpu["mhz"] is None:
                gpu["mhz"] = _first(dev, ("tile0/gt0/freq0/act_freq", "tile0/gt0/freq0/cur_freq"))

    def sample(self):
        """返回 gpus、battery、batteries、ac、fans 和 cpu。"""
        self._previous, self._counters = self._counters, {}
        devices = _devices()
        fans = []
        for hw in _paths(_SYS / "class/hwmon", "hwmon*"):
            try:
                parts = hw.resolve().parts
            except (OSError, RuntimeError):
                continue
            gpu = next((devices[p] for p in reversed(parts) if p in devices), None)
            if gpu:
                if not _active(gpu):
                    continue
                self._gpu_hwmon(gpu, hw)
            fans.extend(_fans(hw))

        for pci, gpu in devices.items():
            if _active(gpu):
                self._gpu_stats(gpu, _SYS / "bus/pci/devices" / pci)
        if time.monotonic() >= self._retry:
            try:
                self._nvidia(devices)
            except (OSError, subprocess.SubprocessError, csv.Error):
                self._retry = time.monotonic() + 15

        # 同一台 Dell 设备可同时通过两个驱动提供相同的风扇通道。
        channels = {ch for ch, f in fans if f["source"] == "alienware_wmi"}
        fans = [f for ch, f in fans if f["source"] != "dell_smm" or ch not in channels]
        batteries, ac = _supplies()
        return dict(
            gpus=list(devices.values()),
            fans=fans,
            ac=ac,
            cpu=_cpu(),
            batteries=batteries,
            battery=batteries[0] if batteries else None,
        )
