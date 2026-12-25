# SPDX-License-Identifier: GPL-3.0-only
"""Read CPU identity, topology and cache geometry from Linux procfs and sysfs.

read() returns JSON-compatible data. CPU numbers are kernel logical IDs.
Thread and core totals include present offline CPUs when identifiable. A
missing value means that the corresponding property could not be established.
"""

import os
import re
from collections import defaultdict
from pathlib import Path

_CPUINFO = Path("/proc/cpuinfo")
_CPU = Path("/sys/devices/system/cpu")
_PMU = Path("/sys/bus/event_source/devices")

_VENDORS = {
    "GenuineIntel": "Intel",
    "AuthenticAMD": "AMD",
    "HygonGenuine": "Hygon",
    "CentaurHauls": "VIA",
    "Shanghai": "Zhaoxin",
}
# ARM MIDR implementer and part numbers. Only Arm's own parts use this table.
# https://github.com/torvalds/linux/blob/master/arch/arm64/include/asm/cputype.h
_IMPLEMENTERS = {
    0x41: "Arm",
    0x42: "Broadcom",
    0x43: "Cavium",
    0x46: "Fujitsu",
    0x48: "HiSilicon",
    0x4E: "NVIDIA",
    0x51: "Qualcomm",
    0x53: "Samsung",
    0x56: "Marvell",
    0x61: "Apple",
    0x69: "Intel",
    0x6D: "Microsoft",
    0x70: "Phytium",
    0xC0: "Ampere",
}
_ARM_PARTS = {
    0xC07: "Cortex-A7",
    0xC08: "Cortex-A8",
    0xC09: "Cortex-A9",
    0xC0F: "Cortex-A15",
    0xD03: "Cortex-A53",
    0xD04: "Cortex-A35",
    0xD05: "Cortex-A55",
    0xD07: "Cortex-A57",
    0xD08: "Cortex-A72",
    0xD09: "Cortex-A73",
    0xD0A: "Cortex-A75",
    0xD0B: "Cortex-A76",
    0xD0C: "Neoverse-N1",
    0xD0D: "Cortex-A77",
    0xD40: "Neoverse-V1",
    0xD41: "Cortex-A78",
    0xD44: "Cortex-X1",
    0xD46: "Cortex-A510",
    0xD47: "Cortex-A710",
    0xD48: "Cortex-X2",
    0xD49: "Neoverse-N2",
    0xD4D: "Cortex-A715",
    0xD4E: "Cortex-X3",
    0xD4F: "Neoverse-V2",
    0xD80: "Cortex-A520",
    0xD81: "Cortex-A720",
    0xD82: "Cortex-X4",
    0xD84: "Neoverse-V3",
    0xD85: "Cortex-X925",
    0xD87: "Cortex-A725",
}


def _text(path):
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return ""


def _paths(path, pattern):
    try:
        return sorted(path.glob(pattern))
    except OSError:
        return []


def _int(text):
    try:
        n = int(text, 16 if text.lower().startswith("0x") else 10)
        return n if n >= 0 else None
    except ValueError:
        return None


def _cpus(text):
    """Parse kernel CPU lists and the whitespace lists used by CPUFreq."""
    result = set()
    for token in re.split(r"[,\s]+", text):
        first, dash, last = token.partition("-")
        a = _int(first)
        b = _int(last) if dash else a
        if a is None or b is None or not a <= b < 1_048_576:
            return set()
        result.update(range(a, b + 1))
    return result


def _bitmap(text):
    if not re.fullmatch(r"[a-fA-F\d]{1,8}(?:,[a-fA-F\d]{8})*", text):
        return set()
    return {
        4 * i + j
        for i, c in enumerate(reversed(text.replace(",", "")))
        for j in range(4)
        if int(c, 16) & (1 << j)
    }


def _records(text):
    records = {}
    header = record = {}
    for line in text.splitlines():
        key, sep, value = line.partition(":")
        if not sep:
            continue
        key, value = key.strip().lower(), value.strip()
        if key == "processor" and value.isdecimal():
            cpu = _int(value)
            if cpu is not None:
                record = {}
                records[cpu] = record
        elif value:
            record[key] = value
    legacy = header.get("processor")
    if not records and (legacy or header.get("model name")):
        records[0] = header
    if legacy:
        for record in records.values():
            record.setdefault("model name", legacy)
    return records


def _identity(cpu, info, arch):
    vendor_id = info.get("vendor_id")
    model = info.get("model name") or info.get("uarch") or info.get("cpu")
    model_id = _int(info.get("model", ""))
    vendor = _VENDORS.get(vendor_id, vendor_id)
    implementer = _int(info.get("cpu implementer", ""))
    part = _int(info.get("cpu part", ""))
    variant = _int(info.get("cpu variant", ""))
    revision = _int(info.get("cpu revision", ""))
    if arch.startswith(("arm", "aarch")):
        midr = _int(_text(cpu / "regs/identification/midr_el1"))
        if midr:
            manufacturer, kind = (midr >> 24) & 255, (midr >> 4) & 4095
            if implementer in (None, manufacturer) and part in (None, kind):
                implementer, part = manufacturer, kind
                if variant is None:
                    variant = (midr >> 20) & 15
                if revision is None:
                    revision = midr & 15
    if implementer is not None:
        vendor_id = f"0x{implementer:02x}"
        vendor = _IMPLEMENTERS.get(implementer, vendor_id)
    if part is not None:
        model_id = part
        name = _ARM_PARTS.get(part) if implementer == 0x41 else None
        model = name or model or f"CPU part 0x{part:03x}"
    return dict(
        arch=arch,
        vendor=vendor,
        vendor_id=vendor_id,
        model=model,
        model_id=model_id,
        family=_int(info.get("cpu family", "")),
        stepping=_int(info.get("stepping", "")),
        variant=variant,
        revision=revision,
        arm_arch=info.get("cpu architecture"),
        codename=None,
        process_nm=None,
    )


_PREFIXES = {
    "加密与校验": "aes vaes sha pclmul vpclmul pmull sm3 sm4 gfni crc32 rdrand rdseed rng",
    "SIMD": "pni sse ssse avx mmx 3dnow fma f16c xop amx asimd neon sve vfp i8mm bf16",
    "虚拟化": "vmx svm ept vpid npt hypervisor vme vnmi",
    "整数与位操作": "bmi adx abm popcnt lzcnt movbe cx8 cx16 atomics lse",
    "安全": "sgx smap smep pku ospke nx ibt ssbd ibrs ibpb stibp bti pac mte user_shstk sev",
    "内存与缓存": "clflush clwb clzero pat pse pae pge pdpe pcid invpcid la57 dcpop dcpodp",
}


def _instructions(flags, arch):
    groups = defaultdict(list)
    prefixes = [(key, tuple(names.split())) for key, names in _PREFIXES.items()]
    arm = arch.startswith(("arm", "aarch"))
    for flag in flags:
        if flag == "3dnowprefetch":
            category = "内存与缓存"
        elif flag.startswith("sme") and flag != "smep":
            category = "SIMD" if arm else "安全"
        else:
            category = next((key for key, names in prefixes if flag.startswith(names)), "其他")
        groups[category].append(flag)
    return dict(groups)


def _frequencies():
    result = {}
    for directory in _paths(_CPU / "cpufreq", "policy[0-9]*"):
        cpus = _cpus(_text(directory / "related_cpus") or _text(directory / "affected_cpus"))
        for cpu in cpus:
            result[cpu] = directory
    return result


def _mhz(path):
    khz = _int(_text(path))
    return khz / 1000 if khz else None


def _row(cpu, info, online, arch, policies, types):
    root = _CPU / f"cpu{cpu}"
    topo = root / "topology"

    def number(name, fallback=""):
        n = _int(_text(topo / name))
        return n if n is not None else _int(info.get(fallback, ""))

    def members(name, legacy):
        ids = _cpus(_text(topo / (name + "_list")) or _text(topo / (legacy + "_list")))
        if cpu not in ids:
            ids = _bitmap(_text(topo / name) or _text(topo / legacy))
        return sorted(ids) if cpu in ids else []

    siblings = members("core_cpus", "thread_siblings")
    package = number("physical_package_id", "physical id")
    package_mask = (
        None if package is not None else tuple(members("package_cpus", "core_siblings")) or None
    )
    nodes = _paths(root, "node[0-9]*")
    freq = policies.get(cpu, root / "cpufreq")
    kind = types.get(cpu)
    if kind is None:
        kind = {"performance": "P", "efficiency": "E", "low_power": "LP"}.get(
            (info.get("cpu type") or _text(topo / "core_type")).lower()
        )
    flags = info.get("flags") or info.get("features") or info.get("isa")
    return dict(
        cpu=cpu,
        online=online,
        package=package,
        package_mask=package_mask,
        die=number("die_id", "die id"),
        cluster=number("cluster_id"),
        core=number("core_id", "core id"),
        node=_int(nodes[0].name[4:]) if nodes else None,
        siblings=siblings,
        core_type=kind,
        capacity=_int(_text(root / "cpu_capacity")),
        identity=_identity(root, info, arch),
        flags=set(flags.split()) if flags else set(),
        min_mhz=_mhz(freq / "cpuinfo_min_freq"),
        max_mhz=_mhz(freq / "cpuinfo_max_freq"),
        base_mhz=_mhz(freq / "base_frequency"),
        policy_min_mhz=_mhz(freq / "scaling_min_freq"),
        policy_max_mhz=_mhz(freq / "scaling_max_freq"),
        driver=_text(freq / "scaling_driver") or None,
        microcode=_text(root / "microcode/version") or info.get("microcode"),
        address_sizes=info.get("address sizes"),
        reported_cache_bytes=_size(info.get("cache size", "")),
        cpu_cores=_int(info.get("cpu cores", "")),
        package_threads=_int(info.get("siblings", "")),
    )


def _socket(row):
    # Keep mask-only packages distinct without inventing physical package numbers.
    return row["package"] if row["package"] is not None else row["package_mask"]


def _link_cores(rows):
    """Only inherit identity from another logical thread on the same physical core."""
    peers = defaultdict(list)
    for cpu, row in rows.items():
        for other in row["siblings"]:
            if other in rows and other != cpu:
                target = rows[other]
                for k in ("package", "package_mask", "die", "cluster", "core", "node", "core_type"):
                    if target[k] is None:
                        target[k] = row[k]
                if not target["siblings"]:
                    target["siblings"] = row["siblings"]
    for cpu, row in rows.items():
        if row["core"] is not None and _socket(row) is not None:
            peers[_socket(row), row["die"], row["cluster"], row["core"]].append(cpu)
    for members in peers.values():
        if not any(rows[cpu]["siblings"] for cpu in members):
            for cpu in members:
                rows[cpu]["siblings"] = members
    for row in rows.values():
        for cpu in row["siblings"]:
            if cpu not in rows:
                continue
            peer = rows[cpu]
            if (
                not any(row["identity"][key] is not None for key in ("model", "vendor_id", "model_id"))
                and peer["identity"]["model"]
            ):
                row["identity"] = peer["identity"]
            if row["core_type"] is None:
                row["core_type"] = peer["core_type"]


def _core_count(rows):
    if not rows:
        return None
    if all(r["siblings"] for r in rows):
        return len({tuple(r["siblings"]) for r in rows})
    # procfs may only provide socket-wide counts; never apply them to a subset of a socket.
    packages = defaultdict(list)
    for r in rows:
        packages[_socket(r)].append(r)
    total = 0
    for package, members in packages.items():
        counts = {r["cpu_cores"] for r in members}
        if (
            package is None
            or len(counts) != 1
            or not members[0]["cpu_cores"]
            or not all(r["package_threads"] == len(members) for r in members)
            or members[0]["cpu_cores"] > len(members)
        ):
            return None
        total += members[0]["cpu_cores"]
    return total


def _counts(rows):
    active = [r for r in rows if r["online"]]
    return dict(
        cores=_core_count(rows),
        online_cores=_core_count(active),
        threads=len(rows) or None,
        online=[r["cpu"] for r in active],
        offline=[r["cpu"] for r in rows if r["online"] is False],
    )


def _common(rows, key):
    values = {r[key] for r in rows if r[key] is not None}
    return next(iter(values)) if len(values) == 1 else None


def _groups(rows):
    grouped = defaultdict(list)
    for row in rows:
        identity = tuple(row["identity"].items())
        grouped[_socket(row), row["core_type"], identity].append(row)
    result = []
    for group_id, members in enumerate(grouped.values()):
        first = members[0]
        for row in members:
            row["group"] = group_id
        reported = [row for row in members if row["flags"] and row["online"] is not False]
        flags = set.intersection(*(r["flags"] for r in reported)) if reported else set()
        extra = {str(r["cpu"]): sorted(r["flags"] - flags) for r in reported if r["flags"] != flags}
        group = dict(
            id=group_id,
            package=first["package"],
            core_type=first["core_type"],
            cpus=[r["cpu"] for r in members],
            **first["identity"],
            **_counts(members),
            flags=sorted(flags),
            instructions=_instructions(sorted(flags), first["identity"]["arch"]),
            extra_flags=extra,
            flag_cpus=[r["cpu"] for r in reported],
            microcodes=sorted({r["microcode"] for r in members if r["microcode"]}),
        )
        for key in (
            "driver",
            "microcode",
            "base_mhz",
            "address_sizes",
            "capacity",
            "reported_cache_bytes",
        ):
            group[key] = _common(members, key)
        for key, fn in (
            ("min_mhz", min),
            ("max_mhz", max),
            ("policy_min_mhz", min),
            ("policy_max_mhz", max),
        ):
            group[key] = fn((r[key] for r in members if r[key] is not None), default=None)
        result.append(group)
    return result


def _size(text):
    match = re.fullmatch(r"(\d+)\s*([KMG]?)(?:i?B)?", text, re.I)
    if not match:
        return None
    # sysfs uses KiB for cache size, with a K suffix on current kernels.
    unit = match[2].upper()
    factor = 1024 ** {"": 0 if text.upper().endswith("B") else 1, "K": 1, "M": 2, "G": 3}[unit]
    return (_int(match[1]) or 0) * factor or None


def _geometry(path, level, kind):
    result = dict(level=level, type=kind, size_bytes=_size(_text(path / "size")))
    for key, filename in (
        ("line_bytes", "coherency_line_size"),
        ("ways", "ways_of_associativity"),
        ("sets", "number_of_sets"),
        ("partitions", "physical_line_partition"),
    ):
        result[key] = _int(_text(path / filename)) or None
    for key in ("write_policy", "allocation_policy"):
        result[key] = _text(path / key) or None
    return result


def _caches(rows):
    # The index number is local to a CPU. Match on sharing sets or cache IDs,
    # keeping data, instruction and unified caches at each level independent.
    instances = {}
    by_cpu = {}
    pending = []
    for cpu in rows:
        for path in _paths(_CPU / f"cpu{cpu}" / "cache", "index[0-9]*"):
            level = _int(_text(path / "level"))
            kind = _text(path / "type")
            if not level or not kind:
                continue
            scope = (level, kind)
            shared = _cpus(_text(path / "shared_cpu_list"))
            if cpu not in shared:
                shared = _bitmap(_text(path / "shared_cpu_map"))
            if cpu not in shared:
                pending.append((cpu, scope, path))
                continue
            key = (scope, frozenset(shared))
            if key not in instances:
                instances[key] = (path, shared, True)
                for other in shared:
                    by_cpu[scope, other] = key
            elif not _text(instances[key][0] / "size") and _text(path / "size"):
                instances[key] = (path, shared, True)

    # A sibling's sharing list can identify a cache even if the earlier
    # directory was unreadable. Only fall back to IDs after visiting all CPUs.
    for cpu, scope, path in pending:
        if (scope, cpu) in by_cpu:
            key = by_cpu[scope, cpu]
            previous, shared, complete = instances[key]
            if not _text(previous / "size") and _text(path / "size"):
                instances[key] = (path, shared, complete)
            continue
        index = _int(_text(path / "id"))
        identity = (_socket(rows[cpu]), index) if index is not None else path
        key = (scope, identity)
        _, owners, _ = instances.setdefault(key, (path, set(), False))
        owners.add(cpu)

    groups = {}
    for (scope, identity), (path, shared, complete) in instances.items():
        geo = _geometry(path, *scope)
        key = tuple(geo.items())
        entry = groups.setdefault(key, dict(**geo, instances=0, shared_cpus=[], sharing_complete=True))
        if not complete:
            entry["sharing_complete"] = False
            if isinstance(identity, Path):
                entry["instances"] = None
        if entry["instances"] is not None:
            entry["instances"] += 1
        entry["shared_cpus"].append(sorted(shared))
    for group in groups.values():
        group["shared_cpus"].sort()
        n, size = group["instances"], group["size_bytes"]
        group["total_bytes"] = n * size if n and size else None
    return sorted(groups.values(), key=lambda g: (g["level"], g["type"], g["size_bytes"] or 0))


def read():
    """Return an unprivileged, one-shot Linux CPU inventory with frequencies in MHz.

    groups contains the flags common to reporting threads, with extra_flags
    keyed by decimal CPU ID. caches groups instances of identical geometry.
    If sharing_complete is false, shared_cpus includes only observed owners
    for caches missing their sharing mask. No device probes or commands run.
    """
    arch = os.uname().machine
    info = _records(_text(_CPUINFO))
    online = _cpus(_text(_CPU / "online"))
    present = _cpus(_text(_CPU / "present"))
    offline = _cpus(_text(_CPU / "offline"))
    if not present:
        present = set(info) | online
        for path in _paths(_CPU, "cpu[0-9]*"):
            if path.name[3:].isdecimal():
                present.add(int(path.name[3:]))
    types = {}
    for pmu, kind in (("cpu_core", "P"), ("cpu_atom", "E")):
        for cpu in _cpus(_text(_PMU / pmu / "cpus")):
            types[cpu] = kind
    policies = _frequencies()
    rows = {}
    for cpu in sorted(present):
        if online:
            active = cpu in online
        else:
            status = _text(_CPU / f"cpu{cpu}" / "online")
            if status in ("0", "1"):
                active = status == "1"
            elif cpu in offline:
                active = False
            else:
                active = True if cpu in info else None
        rows[cpu] = _row(cpu, info.get(cpu, {}), active, arch, policies, types)
    _link_cores(rows)
    groups = _groups(rows.values())
    packages = {_socket(r) for r in rows.values()}
    columns = (
        "cpu",
        "online",
        "group",
        "package",
        "die",
        "cluster",
        "core",
        "node",
        "siblings",
        "core_type",
        "capacity",
        "min_mhz",
        "max_mhz",
        "base_mhz",
        "microcode",
    )
    topology = [{key: r[key] for key in columns} for r in rows.values()]
    return dict(
        arch=arch,
        packages=len(packages) if packages and None not in packages else None,
        **_counts(rows.values()),
        groups=groups,
        topology=topology,
        caches=_caches(rows),
    )
