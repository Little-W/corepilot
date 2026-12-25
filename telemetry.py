"""Read-only Linux CPU telemetry. Reuse one Telemetry instance across samples."""

import os
import re
import time
from pathlib import Path

_CPU = Path("/sys/devices/system/cpu")
_CLASS = Path("/sys/class")
# Intel SDM, volume 4, table 2-39. Only decode 0x64f on known Core models.
_CORE_MODELS = {
    0x4E,
    0x5E,
    0x8E,
    0x9E,
    0xA5,
    0xA6,
    0x7D,
    0x7E,
    0x8C,
    0x8D,
    0xA7,
    0x97,
    0x9A,
    0xB7,
    0xBA,
    0xBF,
}


def _read(path):
    try:
        return Path(path).read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return ""


def _number(path):
    try:
        return int(_read(path))
    except ValueError:
        return None


def _paths(directory, pattern):
    try:
        return sorted(directory.glob(pattern))
    except OSError:
        return []


def _ticks():
    result = {}
    for line in _read("/proc/stat").splitlines():
        fields = line.split()
        if len(fields) < 5 or not re.fullmatch(r"cpu\d+", fields[0]):
            continue
        try:
            # guest and guest_nice are already counted in user and nice.
            ticks = list(map(int, fields[1:9]))
            total = sum(ticks)
            result[int(fields[0][3:])] = total, total - sum(ticks[3:5])
        except ValueError:
            continue
    return result


def _topology(cpus):
    groups = {}
    for cpu in cpus:
        root = _CPU / f"cpu{cpu}" / "topology"
        package = _number(root / "physical_package_id")
        core = _number(root / "core_id")
        if core is None or core < 0:
            continue
        groups.setdefault((package, core), []).append(cpu)
    return groups


def _sensors():
    packages, cores, targets = {}, {}, {}
    fan = None
    for hw in _paths(_CLASS / "hwmon", "hwmon*"):
        if fan is None:
            for label in _paths(hw, "fan*_label"):
                if re.search(r"\bcpu\d*\b", _read(label).replace("_", " "), re.I):
                    rpm = _number(label.with_name(label.name.replace("label", "input")))
                    if rpm is not None and rpm >= 0:
                        fan = rpm
                        break
        driver = _read(hw / "name")
        if driver not in ("coretemp", "k10temp", "zenpower"):
            continue
        readings = {}
        for label in _paths(hw, "temp*_label"):
            name = _read(label)
            value = _number(label.with_name(label.name.replace("label", "input")))
            if driver == "coretemp" and re.fullmatch(r"Package id \d+", name):
                crit = _number(label.with_name(label.name.replace("label", "crit")))
                if crit and crit > 0:
                    targets[int(name.split()[-1])] = crit / 1000
            if name:
                readings[name] = value / 1000 if value is not None else None
        if driver != "coretemp":
            packages[hw] = readings.get("Tdie")
            continue
        package = next((name for name in readings if re.fullmatch(r"Package id \d+", name)), None)
        if package:
            index = int(package.split()[-1])
            packages[index] = readings[package]
            for name, value in readings.items():
                if re.fullmatch(r"Core \d+", name):
                    cores[index, int(name.split()[-1])] = value
    return packages, cores, targets, fan


def _supply():
    online, batteries = [], []
    for source in _paths(_CLASS / "power_supply", "*"):
        if _read(source / "scope") == "Device":
            continue
        kind = _read(source / "type")
        if kind == "Battery" and _number(source / "present") != 0:
            value = _number(source / "capacity")
            if value is not None and 0 <= value <= 100:
                batteries.append(value)
        elif kind == "Mains" or kind.startswith("USB"):
            value = _number(source / "online")
            if value in (0, 1):
                online.append(bool(value))
    return (
        any(online) if online else None,
        round(sum(batteries) / len(batteries), 1) if batteries else None,
    )


def _msr(fd, address):
    try:
        data = os.pread(fd, 8, address)
    except OSError:
        return None
    return int.from_bytes(data, "little") if len(data) == 8 else None


# Intel SDM Vol. 4, Table 2-39. The upper half contains sticky log bits.
_LIMIT_MSR = {"CORE": 0x64F, "GPU": 0x6B0, "RING": 0x6B1}
_COMMON = {
    0: "外部 PROCHOT 信号",
    1: "处理器温度限制",
    5: "平均温度限制",
    6: "稳压器温度限制",
    7: "稳压器电流限制",
    8: "电气或其他限制",
    10: "封装或平台功耗限制（PL1）",
    11: "封装或平台功耗限制（PL2/PL3）",
}
_REASONS = {
    "CORE": {**_COMMON, 4: "处理器驻留状态限制", 12: "多核睿频上限", 13: "睿频切换限制"},
    "GPU": {**_COMMON, 1: "核显温度限制", 12: "核显频率低于目标频率"},
    "RING": {**_COMMON, 1: "环形总线温度限制"},
}


def _reason(domain, raw):
    def decode(bits):
        return [label for bit, label in sorted(_REASONS[domain].items()) if bits & (1 << bit)]

    bits = raw or 0
    return dict(raw=raw, active=decode(bits), logged=decode(bits >> 16))


def _limits(thermal, reasons):
    result = _reason("CORE", reasons)["active"]
    if thermal & 1 and not reasons & 2:
        result.append("处理器温度限制")
    if thermal & (1 << 10) and not reasons & (3 << 10):
        result.append("功耗限制")
    if thermal & (1 << 12) and not reasons & (1 << 7):
        result.append("电流限制")
    return result


_DOMAINS = ("package", "core", "uncore", "dram", "psys")


def _powercap():
    """Index each RAPL energy counter by physical package and domain."""
    energy, constraints = {}, []
    parents = {}
    zones = _paths(_CLASS / "powercap", "*:*")
    for zone in sorted(zones, key=lambda z: ("mmio" in z.name, z.name.count(":"))):
        name = _read(zone / "name")
        if re.fullmatch(r"package-\d+", name):
            package = int(name.split("-")[-1])
            parents[zone.name] = package
            key = package, "package"
        elif name in ("core", "uncore", "dram"):
            parent = zone.name.rpartition(":")[0]
            if parent not in parents:
                continue
            key = parents[parent], name
        elif name == "psys":
            key = None, "psys"
        else:
            continue
        for path in _paths(zone, "constraint_*_name"):
            prefix = path.name.removesuffix("name")
            uw = _number(zone / (prefix + "power_limit_uw"))
            us = _number(zone / (prefix + "time_window_us"))
            constraints.append(
                dict(
                    zone=zone.name,
                    package=key[0],
                    domain=key[1],
                    name=_read(path),
                    watts=uw / 1e6 if uw is not None else None,
                    seconds=us / 1e6 if us is not None else None,
                )
            )
        if key in energy:
            continue
        value = _number(zone / "energy_uj")
        span = _number(zone / "max_energy_range_uj")
        if value is not None and value >= 0:
            energy[key] = (str(zone), value, span, 1e-6)
    return energy, constraints


def _watts(previous, current, elapsed):
    if not previous or not current or elapsed <= 0:
        return None
    source, value, span, unit = current
    old_source, old, old_span, old_unit = previous
    if (source, span, unit) != (old_source, old_span, old_unit):
        return None
    delta = value - old
    if delta < 0:
        if not span or not (old > span * 0.9 and value < span * 0.1):
            return None
        delta += span
    return round(delta * unit / elapsed, 3)


def _power(previous, energy, elapsed, packages):
    readings = {key: _watts(previous.get(key), value, elapsed) for key, value in energy.items()}
    total = {}
    for domain in _DOMAINS[:-1]:
        values = [readings.get((p, domain)) for p in packages]
        total[domain] = round(sum(values), 3) if values and None not in values else None
    total["psys"] = readings.get((None, "psys"))
    return total, readings


def _frequency(cpu):
    root = _CPU / f"cpu{cpu}" / "cpufreq"
    for name in ("cpuinfo_avg_freq", "scaling_cur_freq", "cpuinfo_cur_freq"):
        value = _number(root / name)
        if value and value > 0:
            return value / 1000
    return None


def _summary(cpus, ticks, cycles, fallback):
    total = sum(ticks[c][0] for c in cpus if c in ticks)
    busy = sum(ticks[c][1] for c in cpus if c in ticks)
    load = round(100 * busy / total, 1) if total else None
    if cpus and all(c in cycles for c in cpus):
        # turbostat Bzy_MHz: sum actual cycles / sum busy seconds.
        seconds = sum(cycles[c][1] for c in cpus)
        mhz = sum(cycles[c][0] for c in cpus) / seconds / 1e6 if seconds else None
        return load, round(mhz, 1) if mhz is not None else None, bool(seconds)
    weighted = [(fallback[c], ticks.get(c, (0, 0))[1]) for c in cpus if fallback.get(c) is not None]
    weight = sum(w for _, w in weighted)
    if weight:
        mhz = sum(f * w for f, w in weighted) / weight
    elif weighted and not total:
        mhz = sum(f for f, _ in weighted) / len(weighted)
    else:
        mhz = None
    return load, round(mhz, 1) if mhz is not None else None, False


# Linux tools/power/x86/turbostat and arch/x86/events/intel/cstate.c.
_CORE_STATES = {"C1": 0x660, "C3": 0x3FC, "C6": 0x3FD, "C7": 0x3FE}
_PKG_STATES = {
    "C2": 0x60D,
    "C3": 0x3F8,
    "C6": 0x3F9,
    "C7": 0x3FA,
    "C8": 0x630,
    "C9": 0x631,
    "C10": 0x632,
}
_TIGER_LAKE = {0x8C, 0x8D}


def _state_msrs(scope, model):
    table = _CORE_STATES if scope == "core" else _PKG_STATES
    if model in _TIGER_LAKE:
        # Tiger Lake exposes a core C1 counter and no core C3 counter.
        return {k: v for k, v in table.items() if scope != "core" or k != "C3"}
    events = Path("/sys/bus/event_source/devices") / ("cstate_" + scope) / "events"
    return {k: v for k, v in table.items() if _read(events / (k.lower() + "-residency"))}


def _delta(current, previous, key):
    a, b = current.get(key), previous.get(key)
    return a - b if a is not None and b is not None and a >= b else None


def _percent(value, total):
    # Separate register reads have a small time skew at full residency.
    if value is None or not total or total < 0 or value > 1.01 * total:
        return None
    return round(min(100.0, 100 * value / total), 2)


def _residency(current, previous, states):
    ticks = _delta(current, previous, "tsc")
    return {k: _percent(_delta(current, previous, k), ticks) for k in states}


def _thermal(status, target, fallback):
    # IA32_THERM_STATUS[31] indicates a valid digital temperature readout.
    dts = (status >> 16) & 0x7F if status is not None and status & (1 << 31) else None
    temp = target - dts if target is not None and dts is not None else fallback
    if dts is None and target is not None and temp is not None and temp <= target:
        dts = round(target - temp, 3)
    return dict(temp=temp, tjmax=target, dts=dts, thermal_raw=status)


def _throttle(cpu, scope):
    root = _CPU / f"cpu{cpu}" / "thermal_throttle"
    return {
        k: _number(root / f"{scope}_throttle_{k}") for k in ("count", "total_time_ms", "max_time_ms")
    }


def _performance(status, clock_mod):
    # LibreHardwareMonitor IntelCpu.cs, IA32_PERF_STATUS on Intel Core.
    # VID is a voltage request. Keep a zero/absent code unavailable.
    code = ((status or 0) >> 32) & 0xFFFF
    ratio = ((status or 0) >> 8) & 0xFF
    duty = None
    if clock_mod is not None:
        if not clock_mod & 0x10:
            duty = 100.0
        elif clock_mod & 15:
            duty = (clock_mod & 15) * 6.25
    return dict(
        vid=round(code / 8192, 6) if code else None,
        multiplier=ratio or None,
        mod=duty,
        chip_mod=None,
        perf_raw=status,
        mod_raw=clock_mod,
    )


def _extreme(rows, field, operation=max):
    return operation((r[field] for r in rows if r[field] is not None), default=None)


def _identifier(key, multiple):
    package, core = key
    return f"{package}:{core}" if multiple else core


def _base_clock(current, previous):
    ratio = current.get("ratio")
    ticks = _delta(current, previous, "tsc")
    elapsed = _delta(current, previous, "time")
    if ratio and ratio == previous.get("ratio") and ticks and elapsed and elapsed >= 0.1:
        return round(ticks / elapsed / ratio / 1e6, 3)
    return None


def _read_energy(fd, package, energy, tiger_lake):
    addresses = {"package": 0x611}
    if tiger_lake:
        addresses.update(core=0x639, uncore=0x641, psys=0x64D)
    units = None
    for name, address in addresses.items():
        key = (None if name == "psys" else package, name)
        if key in energy:
            continue
        if units is None:
            units = _msr(fd, 0x606)
            if units is None:
                break
        raw = _msr(fd, address)
        if raw is not None:
            unit = 2.0 ** -((units >> 8) & 31)
            energy[key] = ("msr", raw & 0xFFFFFFFF, 1 << 32, unit)


class Telemetry:
    """Reuse one instance, calling sample() approximately once per second.

    threads[].c0 is interval MPERF busy time in percent. cores[].cstates
    and packages[].cstates are residency percentages from hardware counters.
    mhz uses APERF/MPERF when precise, otherwise a cpufreq estimate.
    bclk (MHz) is derived from measured TSC frequency and the non-turbo ratio.
    Thread multiplier is instantaneous. The summary uses the busy average.
    vid (V) is the highest reported request, mod (%) the lowest configured
    thread duty cycle. Independent chipset modulation is unavailable.

    Temperatures and DTS distance to TjMax use degrees Celsius. Power is in
    watts. psys covers the platform and is separate from package totals.
    power_limits lists configured powercap constraints, including each source.
    throttle contains kernel event counts and cumulative/maximum milliseconds.
    limit_reasons[domain] exposes raw MSR, active bits and sticky logged bits
    since the last hardware clear. No history is cleared by this sampler.
    On multi-package systems use packages[] for package-specific fields.
    Unavailable numbers and initial interval measurements are None.
    """

    def __init__(self):
        info = {}
        for line in _read("/proc/cpuinfo").partition("\n\n")[0].splitlines():
            key, _, value = line.partition(":")
            info[key.strip()] = value.strip()
        self.model = info.get("model name") or info.get("Hardware") or None
        self._intel = info.get("vendor_id") == "GenuineIntel" and info.get("cpu family") == "6"
        model = info.get("model", "")
        model = int(model) if model.isdecimal() and self._intel else None
        self._core = model in _CORE_MODELS
        self._tiger = model in _TIGER_LAKE
        self._cc = _state_msrs("core", model) if self._core else {}
        self._pc = _state_msrs("pkg", model) if self._core else {}
        flags = info.get("flags", "").split()
        self._aperf = "aperfmperf" in flags
        self._pln = "pln" in flags
        self._ticks = {}
        self._last = {}
        self._energy = {}
        self._time = 0

    def _package(self, fd, package, energy):
        regs = {domain: _msr(fd, address) for domain, address in _LIMIT_MSR.items()}
        regs["thermal"] = _msr(fd, 0x1B1)
        regs["ratio"] = ((_msr(fd, 0xCE) or 0) >> 8) & 0xFF
        regs["target"] = _msr(fd, 0x1A2)
        before = time.monotonic()
        regs["tsc"] = _msr(fd, 0x10)
        regs["time"] = (before + time.monotonic()) / 2
        regs.update({k: _msr(fd, addr) for k, addr in self._pc.items()})
        _read_energy(fd, package, energy, self._tiger)
        return regs

    def _hardware(self, topology, energy):
        """Take each shared counter once, using the first accessible sibling."""
        snapshot = {}
        if not (self._intel or self._aperf):
            return snapshot
        for cpu, key in topology.items():
            package, _ = key
            try:
                fd = os.open(f"/dev/cpu/{cpu}/msr", os.O_RDONLY)
            except OSError:
                continue
            try:
                thread = snapshot[cpu] = {}
                if self._aperf:
                    thread["time"] = time.monotonic()
                    thread["a"] = _msr(fd, 0xE8)
                    thread["m"] = _msr(fd, 0xE7)
                if self._intel:
                    thread["thermal"] = _msr(fd, 0x19C)
                if not self._core:
                    continue
                thread["perf"] = _msr(fd, 0x198)
                thread["mod"] = _msr(fd, 0x19A)
                if key not in snapshot and key[1] is not None:
                    core = snapshot[key] = {"tsc": _msr(fd, 0x10)}
                    core.update({k: _msr(fd, addr) for k, addr in self._cc.items()})
                if package is not None and ("pkg", package) not in snapshot:
                    snapshot["pkg", package] = self._package(fd, package, energy)
            finally:
                os.close(fd)
        return snapshot

    def _interval(self, ticks, topology, snapshot):
        deltas, cycles, c0 = {}, {}, {}
        for cpu, (total, busy) in ticks.items():
            if cpu in self._ticks:
                t, b = self._ticks[cpu]
                if total > t and 0 <= busy - b <= total - t:
                    deltas[cpu] = (total - t, busy - b)
            current, previous = snapshot.get(cpu, {}), self._last.get(cpu, {})
            a = _delta(current, previous, "a")
            m = _delta(current, previous, "m")
            if m is None:
                continue
            package = topology[cpu][0]
            ratio = snapshot.get(("pkg", package), {}).get("ratio")
            base = ratio * 100000 if ratio else _number(_CPU / f"cpu{cpu}/cpufreq/base_frequency")
            if base and base > 0:
                seconds = m / (base * 1000)
                c0[cpu] = _percent(seconds, _delta(current, previous, "time"))
                if a is not None and bool(a) == bool(m) and c0[cpu] is not None:
                    cycles[cpu] = (a, seconds)
        return deltas, cycles, c0

    def _packages(self, ids, snapshot, temps, targets, watts, topology):
        rows = []
        for p in sorted(ids):
            key = ("pkg", p)
            regs, last = snapshot.get(key, {}), self._last.get(key, {})
            tjmax = ((regs.get("target") or 0) >> 16) & 0xFF
            target = tjmax or targets.get(p)
            thermal = _thermal(regs.get("thermal"), target, temps.get(p))
            offset = None
            if self._tiger and tjmax:
                offset = (regs["target"] >> 24) & 63
            cpu = next((cpu for cpu, pair in topology.items() if pair[0] == p), None)
            throttle = _throttle(cpu, "package") if cpu is not None else {}
            reasons = {d: _reason(d, regs.get(d)) for d in _LIMIT_MSR}
            power = {d: watts.get((p, d)) for d in _DOMAINS[:-1]}
            rows.append(
                dict(
                    id=p,
                    **thermal,
                    bclk=_base_clock(regs, last),
                    cstates=_residency(regs, last, _PKG_STATES),
                    throttle=throttle,
                    tcc_offset=offset,
                    tcc=target - offset if offset is not None else None,
                    limit_reasons=reasons,
                    power=power,
                )
            )
        return rows

    def sample(self):
        """Return a JSON-compatible snapshot without sleeping or changing settings."""
        ticks = _ticks()
        groups = _topology(ticks)
        topology = {cpu: key for key, siblings in groups.items() for cpu in siblings}
        topology = {cpu: topology.get(cpu, (None, None)) for cpu in ticks}
        ids = {p for p, _ in groups if p is not None}
        energy, constraints = _powercap()
        now = time.monotonic()
        snapshot = self._hardware(topology, energy)
        ids.update(p for p, name in energy if name == "package")
        power, watts = _power(self._energy, energy, now - self._time, ids)
        deltas, cycles, c0 = self._interval(ticks, topology, snapshot)
        fallback = {} if len(cycles) == len(ticks) else {c: _frequency(c) for c in ticks}
        load, mhz, precise = _summary(ticks, deltas, cycles, fallback)
        temps, core_temps, targets, fan = _sensors()
        ac, battery = _supply()
        packages = self._packages(ids, snapshot, temps, targets, watts, topology)
        targets = {p["id"]: p["tjmax"] for p in packages}
        single = packages[0] if len(packages) == 1 else {}
        threads, cores = [], []
        thermal = reasons = 0
        available = False
        for p in packages:
            raw = p["limit_reasons"]["CORE"]["raw"]
            reasons |= raw or 0
            status = p["thermal_raw"]
            thermal |= (status or 0) & (0x401 if self._pln else 1)
            available |= status is not None or raw is not None

        for cpu, key in topology.items():
            package, _ = key
            regs = snapshot.get(cpu, {})
            status = regs.get("thermal")
            available |= status is not None
            thermal |= (status or 0) & (0x1401 if self._pln else 1)
            cpu_load, cpu_mhz, _ = _summary([cpu], deltas, cycles, fallback)
            threads.append(
                dict(
                    id=cpu,
                    core=_identifier(key, len(ids) > 1),
                    package=package,
                    load=cpu_load,
                    mhz=cpu_mhz,
                    c0=c0.get(cpu),
                    **_performance(regs.get("perf"), regs.get("mod")),
                    **_thermal(status, targets.get(package), core_temps.get(key)),
                )
            )

        for key, siblings in sorted(groups.items(), key=lambda pair: min(pair[1])):
            package, _ = key
            core_load, core_mhz, _ = _summary(siblings, deltas, cycles, fallback)
            state = _residency(snapshot.get(key, {}), self._last.get(key, {}), _CORE_STATES)
            statuses = [snapshot.get(c, {}).get("thermal") for c in siblings]
            status = next((v for v in statuses if v is not None and v & (1 << 31)), None)
            cores.append(
                dict(
                    id=_identifier(key, len(ids) > 1),
                    package=package,
                    load=core_load,
                    mhz=core_mhz,
                    cstates=state,
                    throttle=_throttle(siblings[0], "core"),
                    **_thermal(status, targets.get(package), core_temps.get(key)),
                )
            )

        temp = _extreme(packages, "temp")
        if temp is None:
            temp = max((v for v in temps.values() if v is not None), default=None)
        ratio = snapshot.get(("pkg", single.get("id")), {}).get("ratio")
        multiplier = None
        if precise and ratio:
            # MPERF counts at the nominal non-turbo frequency.
            actual = sum(cycles[c][0] for c in ticks)
            reference = sum(snapshot[c]["m"] - self._last[c]["m"] for c in ticks)
            multiplier = round(ratio * actual / reference, 3) if reference else None
        self._ticks, self._last, self._energy, self._time = ticks, snapshot, energy, now
        return dict(
            model=self.model,
            load=load,
            mhz=mhz,
            temp=temp,
            watts=power["package"],
            fan=fan,
            ac=ac,
            battery=battery,
            limits=_limits(thermal, reasons),
            precise=precise,
            limits_available=available,
            cores=cores,
            threads=threads,
            packages=packages,
            power=power,
            power_limits=constraints,
            tjmax=single.get("tjmax"),
            dts=single.get("dts"),
            tcc=single.get("tcc"),
            bclk=single.get("bclk"),
            multiplier=multiplier,
            vid=_extreme(threads, "vid"),
            mod=_extreme(threads, "mod", min),
            chip_mod=None,
            package_cstates=single.get("cstates", dict.fromkeys(_PKG_STATES)),
            limit_reasons=single.get("limit_reasons", {d: _reason(d, None) for d in _LIMIT_MSR}),
        )
