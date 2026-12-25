"""Dell G15 固件接口。由服务在用户单独确认后调用 apply_settings。"""

import fcntl
import os
import re
import stat
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType

import board_inventory
import memory_ifr
from i18n import is_english, tr

_DMI = Path("/sys/class/dmi/id")
_ATTR = Path("/sys/class/firmware-attributes/dell-wmi-sysman/attributes")
_BAT = Path("/sys/class/power_supply/BAT0")
_PROFILES = Path("/sys/class/platform-profile")
_TIMEOUTS = ("5s", "10s", "15s", "30s", "1m", "5m", "15m", "Never")
_CHARGE = ("fw_charge_mode", "fw_charge_start", "fw_charge_stop")
NAMES = {
    "fw_charge_mode": tr("充电策略", "Charging mode"),
    "fw_charge_start": tr("开始充电", "Start charging"),
    "fw_charge_stop": tr("停止充电", "Stop charging"),
    "fw_thermal": tr("散热策略", "Cooling mode"),
    "fw_keyboard": tr("键盘背光", "Keyboard backlight"),
    "fw_timeout_ac": tr("接入电源时关闭背光", "Backlight timeout when plugged in"),
    "fw_timeout_battery": tr("使用电池时关闭背光", "Backlight timeout on battery"),
}


MEMORY_NAMES = {
    "fw_mem_profile": tr("内存配置方案", "Memory profile"),
    "fw_mem_rate": tr("内存传输速率", "Memory data rate"),
    "fw_mem_max_rate": tr("内存传输速率上限", "Data rate limit"),
    "fw_mem_gear": tr("控制器 Gear", "Controller ratio"),
    "fw_mem_tcl": tr("CAS 延迟 tCL", "CAS latency (tCL)"),
    "fw_mem_trcd": tr("行列延迟 tRCD", "Row to column delay (tRCD)"),
    "fw_mem_trp": tr("行预充电 tRP", "Row precharge (tRP)"),
    "fw_mem_trcd_rp": tr("行列延迟与预充电 tRCD/tRP", "Row delay and precharge (tRCD/tRP)"),
    "fw_mem_tras": tr("行激活时间 tRAS", "Row active time (tRAS)"),
    "fw_mem_tcwl": tr("CAS 写入延迟 tCWL", "Write latency (tCWL)"),
    "fw_mem_tfaw": tr("四次激活窗口 tFAW", "Four activation window (tFAW)"),
    "fw_mem_trfc": tr("刷新恢复时间 tRFC", "Refresh recovery time (tRFC)"),
    "fw_mem_trrd": tr("行激活间隔 tRRD", "Row activation delay (tRRD)"),
    "fw_mem_trtp": tr("读取至预充电延迟 tRTP", "Read to precharge (tRTP)"),
    "fw_mem_twr": tr("写入恢复时间 tWR", "Write recovery (tWR)"),
    "fw_mem_twtr": tr("写入至读取延迟 tWTR", "Write to read delay (tWTR)"),
    "fw_mem_nmode": tr("命令速率 NMode", "Command rate (NMode)"),
}
NAMES.update(MEMORY_NAMES)
MEMORY_FIELDS = {
    ("fw_mem_max_rate" if key == "rate" else f"fw_mem_{key}"): key
    for key in ("profile", "rate", "gear", *memory_ifr.PRIMARY, *memory_ifr.SECONDARY)
}


@dataclass(frozen=True)
class _Rule:
    attribute: str
    values: tuple | range
    label: str
    detected: bool = False


_BASE = {
    "fw_charge_mode": _Rule(
        "PrimaryBattChargeCfg",
        ("Adaptive", "Standard", "Express", "PrimAcUse", "Custom"),
        "Battery Configuration",
    ),
    "fw_charge_start": _Rule("CustomChargeStart", range(50, 96), "Custom Charge Start"),
    "fw_charge_stop": _Rule("CustomChargeStop", range(55, 101), "Custom Charge Stop"),
    "fw_thermal": _Rule(
        "ThermalManagement", ("Optimized", "Cool", "Quiet", "UltraPerformance"), "Thermal Management"
    ),
    "fw_keyboard": _Rule("KeyboardIllumination", ("Disabled", "Bright"), "Keyboard Illumination"),
    "fw_timeout_ac": _Rule("KbdBacklightTimeoutAc", _TIMEOUTS, "Keyboard Backlight Timeout on AC"),
    "fw_timeout_battery": _Rule(
        "KbdBacklightTimeoutBatt", _TIMEOUTS, "Keyboard Backlight Timeout on Battery"
    ),
}


@dataclass(frozen=True)
class _MemorySpec:
    attributes: tuple[str, ...]
    labels: tuple[str, ...]
    numbers: tuple[int, ...] | range


def _timing(symbol, title, alias, cycles=range(10, 33)):
    names = (symbol,)
    if symbol == "tRCD/tRP":
        names = ("tRCDtRP", "tRCDRP", "tRCD_tRP", "tRCD_RP")
    elif symbol == "NMode":
        names = ("NMode", "NModeSupport")
    return _MemorySpec(
        tuple(prefix + name for name in names for prefix in ("", "Memory", "Mem", "Dram"))
        + (alias, "Memory" + alias),
        (
            symbol,
            "Memory " + symbol,
            title,
            f"{title} ({symbol})",
            f"{symbol} ({title})",
            "Memory " + title,
        )
        + (("tRCD / tRP", "Memory tRCD / tRP") if symbol == "tRCD/tRP" else ()),
        cycles,
    )


# 候选名称仅用于识别固件实际导出的属性。MemorySpeed 为信息项。
# https://github.com/torvalds/linux/blob/master/Documentation/ABI/testing/sysfs-class-firmware-attributes
# https://github.com/intel/FSP/blob/master/TigerLakeFspBinPkg/Client/Include/FspmUpd.h
# 时序选项取本机 DDR4 允许范围与固件声明的交集。零仅用于明确支持自动选择的字段。
_PROFILE_PAIRS = (
    ("Default", "Custom"),
    ("Default Profile", "Custom Profile"),
    ("Default profile", "Custom profile"),
    ("DefaultProfile", "CustomProfile"),
    ("0", "1"),
)
_G15_MEMORY = {
    "fw_mem_profile": _MemorySpec(
        ("MemoryProfile", "MemProfile", "DramProfile", "SpdProfileSelected"),
        ("Memory Profile", "Memory profile", "DRAM Profile", "SPD Profile"),
        (0, 1),
    ),
    "fw_mem_max_rate": _MemorySpec(
        (
            "MaximumMemoryFrequency",
            "MaxMemoryFrequency",
            "MaxMemFrequency",
            "MaxMemFreq",
            "DdrFreqLimit",
        ),
        ("Maximum Memory Frequency", "Max Memory Frequency", "DDR Frequency Limit"),
        memory_ifr.FIELDS["rate"].values,
    ),
    "fw_mem_rate": _MemorySpec(
        (
            "MemoryFrequency",
            "MemFrequency",
            "MemFreq",
            "DramFrequency",
            "MemoryDataRate",
            "MemoryTransferRate",
        ),
        ("Memory Frequency", "DRAM Frequency", "Memory Data Rate", "Memory Transfer Rate"),
        (2133, 2400, 2666, 2667, 2933, 3200),
    ),
    "fw_mem_gear": _MemorySpec(
        (
            "MemoryGear",
            "MemoryGearMode",
            "MemGear",
            "MemGearMode",
            "MemoryControllerGearMode",
            "MemoryControllerGear",
            "GearMode",
        ),
        (
            "Memory Gear",
            "Memory Gear Mode",
            "Memory Controller Gear",
            "Memory Controller Gear Mode",
            "DRAM Gear Mode",
        ),
        (1, 2),
    ),
    "fw_mem_tcl": _timing("tCL", "CAS Latency", "CasLatency", (0, *range(10, 32))),
    "fw_mem_trcd": _timing("tRCD", "RAS to CAS Delay", "RasToCasDelay"),
    "fw_mem_trp": _timing("tRP", "Row Precharge Time", "RowPrechargeTime"),
    "fw_mem_trcd_rp": _timing(
        "tRCD/tRP",
        "RAS to CAS Delay and Row Precharge Time",
        "RasToCasDelayAndRowPrechargeTime",
        (0, *range(10, 64)),
    ),
    "fw_mem_tras": _timing("tRAS", "Row Active Time", "RowActiveTime", (0, *range(20, 65))),
    "fw_mem_tcwl": _timing("tCWL", "CAS Write Latency", "CasWriteLatency", (0, *range(9, 35))),
    "fw_mem_tfaw": _timing("tFAW", "Four Activate Window", "FourActivateWindow", (0, *range(16, 64))),
    "fw_mem_trfc": _timing(
        "tRFC", "Refresh Recovery Time", "RefreshRecoveryTime", (0, *range(128, 1024))
    ),
    "fw_mem_trrd": _timing("tRRD", "Row to Row Delay", "RowToRowDelay", (0, *range(4, 16))),
    "fw_mem_trtp": _timing(
        "tRTP", "Read to Precharge Delay", "ReadToPrechargeDelay", (0, 5, 6, 7, 8, 9, 10, 12)
    ),
    "fw_mem_twr": _timing(
        "tWR",
        "Write Recovery Time",
        "WriteRecoveryTime",
        (0, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 24, 30, 34, 40),
    ),
    "fw_mem_twtr": _timing("tWTR", "Write to Read Delay", "WriteToReadDelay", (0, *range(2, 29))),
    "fw_mem_nmode": _timing("NMode", "Command Rate", "CommandRate", (0, 1, 2)),
}
# 版本号为 None 时仅使用 WMI 自述的值域。精确版本的规则优先。
_MEMORY_RULES = MappingProxyType({("Dell Inc.", "Dell G15 5511", None): _G15_MEMORY})
FIELDS = frozenset(_BASE)


_LABELS = {
    "Adaptive": tr("自适应", "Adaptive"),
    "Standard": tr("标准充电", "Standard"),
    "Express": tr("快速充电", "Fast charging"),
    "PrimAcUse": tr("主要使用交流电源", "Primarily plugged in"),
    "Custom": tr("自定义", "Custom"),
    "Optimized": tr("优化", "Optimized"),
    "Cool": tr("清凉", "Cool"),
    "Quiet": tr("安静", "Quiet"),
    "UltraPerformance": tr("超高性能", "Maximum performance"),
    "Disabled": tr("关闭", "Off"),
    "Bright": tr("明亮", "Bright"),
    "Never": tr("始终开启", "Always on"),
}


def describe(key, value):
    """显示固件选项名称。"""
    if value is None:
        return tr("无法读取", "Unavailable")
    if key in MEMORY_NAMES:
        if key == "fw_mem_profile":
            for default, custom in _PROFILE_PAIRS:
                if str(value) in (default, custom):
                    return tr("默认", "Default") if str(value) == default else tr("自定义", "Custom")
            return str(value)
        if value in ("Auto", "0", 0):
            return tr("自动", "Auto")
        if key in ("fw_mem_rate", "fw_mem_max_rate") and str(value).isdecimal():
            return f"{value} MT/s"
        if key == "fw_mem_nmode" and str(value).isdecimal():
            return f"{value}N"
        if key == "fw_mem_gear" and str(value).isdecimal():
            return f"Gear {value}"
        return (
            (f"{value} cycles" if is_english() else f"{value} 周期")
            if str(value).isdecimal()
            else str(value)
        )
    if key in _CHARGE[1:]:
        return f"{value}%"
    if value == "1m":
        return tr("1 分钟", "1 minute")
    if value in _TIMEOUTS[:-1]:
        return value[:-1] + (tr(" 秒", " seconds") if value.endswith("s") else tr(" 分钟", " minutes"))
    return _LABELS.get(value, str(value))


def _text(path):
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return None


def _integer(value):
    if value and len(value) <= 15 and value.isascii() and value.isdecimal():
        return int(value)
    return None


def _memory():
    return board_inventory.memory_modules()


def _platform_info():
    profiles = {}
    for path in sorted(_PROFILES.glob("platform-profile-*")):
        name = _text(path / "name")
        if name in ("alienware-wmi", "dell-pc"):
            profiles[name] = {
                "profile": _text(path / "profile"),
                "choices": (_text(path / "choices") or "").split(),
            }
    active = re.search(r"\[([A-Za-z]+)\]", _text(_BAT / "charge_types") or "")
    return dict(
        vendor=_text(_DMI / "sys_vendor"),
        product=_text(_DMI / "product_name"),
        bios=_text(_DMI / "bios_version"),
        date=_text(_DMI / "bios_date"),
        profiles=profiles,
        battery_mode=active.group(1) if active else None,
        battery_start=_integer(_text(_BAT / "charge_control_start_threshold")),
        battery_stop=_integer(_text(_BAT / "charge_control_end_threshold")),
    )


def _memory_choices(path, key, spec, *, verified=False):
    """只接受固件声明的原始表示，避免把整数与枚举字符串混用。"""
    # 只遍历本地的有限选项，避免按固件提供的上限展开整数区间。
    if key not in _G15_MEMORY or not spec.numbers or len(spec.numbers) > 1024:
        return ()
    kind = _text(path / "type")
    if kind == "integer":
        lo, hi, step = (
            _integer(_text(path / field)) for field in ("min_value", "max_value", "scalar_increment")
        )
        if lo is None or hi is None or not step or lo > hi:
            return ()
        lower, upper = {
            "fw_mem_rate": (1600, 3200),
            "fw_mem_max_rate": (0, 3200),
            "fw_mem_profile": (0, 1),
            "fw_mem_gear": (1, 2),
            "fw_mem_nmode": (0, 2),
            "fw_mem_tcl": (0 if verified else 1, 40),
            "fw_mem_tras": (0 if verified else 1, 100),
            "fw_mem_trcd_rp": (0, 63),
            "fw_mem_tcwl": (0, 35),
            "fw_mem_tfaw": (0, 127),
            "fw_mem_trfc": (0, 1023),
            "fw_mem_trrd": (0, 31),
            "fw_mem_trtp": (0, 16),
            "fw_mem_twr": (0, 44),
            "fw_mem_twtr": (0, 28),
        }.get(key, (0 if 0 in spec.numbers else 1, 255))
        if lo < lower or hi > upper:
            return ()
        return tuple(v for v in spec.numbers if lo <= v <= hi and (v - lo) % step == 0)
    if kind != "enumeration":
        return ()
    raw = _text(path / "possible_values")
    if not raw or len(raw) >= 4095:
        return ()
    raw = raw.removesuffix(";")
    if raw.count(";") >= 1024:
        return ()
    values = raw.split(";")
    if not all(values) or len(values) != len(set(values)):
        return ()
    if key == "fw_mem_profile":
        return tuple(values) if any(set(values) <= set(pair) for pair in _PROFILE_PAIRS) else ()
    if "0" in values and "Auto" in values:
        return ()
    formats = ["{}"]
    if key in ("fw_mem_rate", "fw_mem_max_rate"):
        formats += ["{} MT/s", "{}MT/s", "DDR4-{}"]
    elif key == "fw_mem_gear":
        formats += ["Gear {}", "Gear{}"]
    elif key == "fw_mem_nmode":
        formats += ["{}N", "{}T"]
    for pattern in formats:
        allowed = {pattern.format(v) for v in spec.numbers if v or pattern == "{}"}
        if all(v == "Auto" or v in allowed for v in values):
            return tuple(values)
    return ()


def memory_number(key, value):
    """将已验证的 Dell 选项转换为用于比较的内存表单数值。"""
    if key == "fw_mem_profile":
        for pair in _PROFILE_PAIRS:
            if str(value) in pair:
                return pair.index(str(value))
        return None
    if value == "Auto":
        return 0
    text = str(value)
    if key in ("fw_mem_max_rate", "fw_mem_rate"):
        text = text.removeprefix("DDR4-").removesuffix("MT/s").rstrip()
    elif key == "fw_mem_gear":
        text = text.removeprefix("Gear").lstrip()
    elif key == "fw_mem_nmode":
        text = text.removesuffix("N").removesuffix("T")
    return _integer(text)


def _memory_snapshot(info):
    return memory_ifr.read(info, _text(_DMI / "product_sku"), _text(_DMI / "board_name"))


def _filter_layout(snapshot, found, readonly, modules=None):
    if not found or snapshot["status"] != "matched":
        return
    # 此表单只允许一个 tRCD/tRP。速率上限与系统报告的传输速率是不同的设置。
    readonly.update(("fw_mem_trcd", "fw_mem_trp"))
    if modules is None:
        modules = _memory()
    choices = memory_ifr.choices(snapshot, modules, snapshot["values"])
    for key, rule in found.items():
        if key not in MEMORY_FIELDS:
            continue
        allowed = choices.get(MEMORY_FIELDS[key], ())
        values = tuple(v for v in rule.values if memory_number(key, v) in allowed)
        if _current(rule) not in values:
            readonly.add(key)
        elif values != rule.values:
            found[key] = _Rule(rule.attribute, values, rule.label, detected=True)


def _discover_memory(specs, snapshot=None, modules=None):
    """检查内核提供的目录名和英文显示名称。重复属性不参与设置。"""
    try:
        paths = [p for p in _ATTR.iterdir() if p.name.isascii()]
    except OSError:
        return {}
    found = {}
    present = set()
    for key, spec in specs.items():
        names = {name.lower() for name in spec.attributes}
        candidates = [p for p in paths if p.name.lower() in names]
        if candidates:
            present.add(key)
        if len(candidates) != 1:
            continue
        path = candidates[0]
        try:
            if (
                path.is_symlink()
                or not path.is_dir()
                or any(not stat.S_ISREG(p.lstat().st_mode) for p in path.iterdir())
            ):
                continue
        except OSError:
            continue
        label = _text(path / "display_name")
        labels = spec.labels
        if key in ("fw_mem_rate", "fw_mem_max_rate"):
            labels += tuple(f"{name} (MT/s)" for name in labels)
        elif key == "fw_mem_gear" and path.name.lower() != "gearmode":
            labels += ("Gear Mode",)
        if label not in labels or _text(path / "display_name_language_code") not in (
            None,
            "en-US",
            "en",
        ):
            continue
        if snapshot is None:
            snapshot = _memory_snapshot(_platform_info())
        choices = _memory_choices(path, key, spec, verified=snapshot["status"] == "matched")
        if choices:
            found[key] = _Rule(path.name, choices, label, detected=True)
    # 属性记载相互矛盾时保留可识别的原值，禁止分别改写同一个时序。
    readonly = set()
    split = {"fw_mem_trcd", "fw_mem_trp"}
    if "fw_mem_trcd_rp" in present and present & split:
        readonly.update(split | {"fw_mem_trcd_rp"})
    timings = present - {"fw_mem_profile", "fw_mem_rate", "fw_mem_max_rate", "fw_mem_gear"}
    if "fw_mem_profile" in present and timings:
        # 配置方案可能改变已保存的手动时序。只有可核实的自定义方案才允许调整时序。
        readonly.add("fw_mem_profile")
        profile = found.get("fw_mem_profile")
        if (
            profile is None
            or not _options(profile)
            or str(_current(profile)) not in {custom for _, custom in _PROFILE_PAIRS}
        ):
            readonly.update(timings)
    _filter_layout(snapshot, found, readonly, modules)
    for key in readonly & found.keys():
        rule = found[key]
        value = _current(rule)
        if value is None:
            del found[key]
        else:
            found[key] = _Rule(rule.attribute, (value,), rule.label, detected=True)
    return found


def _rules(snapshot=None, modules=None):
    vendor = _text(_DMI / "sys_vendor")
    model = _text(_DMI / "product_name")
    version = _text(_DMI / "bios_version")
    if vendor != "Dell Inc.":
        return {}
    rules = _BASE.copy() if model == "Dell G15 5511" else {}
    if not version:
        return rules
    specs = _MEMORY_RULES.get((vendor, model, None))
    if specs and (vendor, model, version) not in _MEMORY_RULES:
        rules.update(_discover_memory(specs, snapshot, modules))
    for key, rule in _MEMORY_RULES.get((vendor, model, version), {}).items():
        if (
            key in MEMORY_NAMES
            and rule.label
            and rule.values
            and re.fullmatch(r"[A-Za-z][A-Za-z0-9_]{0,63}", rule.attribute)
            and rule.attribute not in {item.attribute for item in _BASE.values()}
        ):
            rules[key] = rule
    return rules


def _validate(patch, rules):
    if type(patch) is not dict or not patch or patch.keys() - rules.keys():
        raise ValueError(
            tr("固件参数为空或含有不支持的项目", "Missing or unsupported firmware settings")
        )
    if patch.keys() & MEMORY_NAMES.keys() and patch.keys() - MEMORY_NAMES.keys():
        raise ValueError(tr("内存设置须与其他固件设置分开确认", "Confirm memory settings separately"))
    if "fw_mem_trcd_rp" in patch and patch.keys() & {"fw_mem_trcd", "fw_mem_trp"}:
        raise ValueError(
            tr(
                "合并时序 tRCD/tRP 与独立时序不能同时设置",
                "Choose either combined or separate row timings",
            )
        )
    if "fw_mem_profile" in patch and len(patch) != 1:
        raise ValueError(tr("内存配置方案须单独确认", "Confirm the memory profile separately"))
    for key, value in patch.items():
        choices = rules[key].values
        if rules[key].detected and len(choices) < 2:
            raise ValueError(
                (f"{NAMES[key]} is read-only" if is_english() else f"{NAMES[key]}仅供查看")
            )
        if type(value) is not type(choices[0]) or value not in choices:
            raise ValueError(
                (f"Invalid value for {NAMES[key]}" if is_english() else f"{NAMES[key]}的值无效")
            )
    if "fw_charge_start" in patch and "fw_charge_stop" in patch:
        if patch["fw_charge_stop"] - patch["fw_charge_start"] < 5:
            raise ValueError(
                tr(
                    "停止充电的电量须比开始充电的电量至少高 5 个百分点",
                    "Stop charging at least 5 percentage points above the starting level",
                )
            )


def validate(patch):
    """校验机型、允许的属性和值。写入时还会检查当前值及固件声明的限制。"""
    rules = _rules()
    _validate(patch, rules)
    for key in patch:
        rule = rules[key]
        if rule.detected and _current(rule) not in _options(rule):
            raise ValueError(
                (f"Cannot restore {NAMES[key]}" if is_english() else f"{NAMES[key]}无法恢复原值")
            )


def _current(rule):
    raw = _text(_ATTR / rule.attribute / "current_value")
    value = _integer(raw) if type(rule.values[0]) is int else raw
    if rule.detected and (value not in rule.values or str(value) != raw):
        return None
    return value


def _writable(path):
    try:
        mode = path.lstat().st_mode
    except OSError:
        return False
    return stat.S_ISREG(mode) and bool(mode & stat.S_IWUSR) and os.access(path, os.W_OK)


def _options(rule):
    path = _ATTR / rule.attribute
    allowed = rule.values
    if _text(path / "dell_modifier") != "" or not _writable(path / "current_value"):
        return []
    if rule.detected and len(allowed) < 2:
        return []
    if type(allowed[0]) is int:
        if _text(path / "type") != "integer":
            return []
        minimum, maximum, step = [
            _integer(_text(path / field)) for field in ("min_value", "max_value", "scalar_increment")
        ]
        if minimum is None or maximum is None or not step:
            return []
        return [v for v in allowed if minimum <= v <= maximum and (v - minimum) % step == 0]
    if _text(path / "type") != "enumeration" or _text(path / "dell_value_modifier") != "":
        return []
    choices = (_text(path / "possible_values") or "").split(";")
    return [v for v in allowed if v in choices]


def _available(keys, rules):
    current, options = {}, {}
    for key in keys:
        rule = rules[key]
        if _text(_ATTR / rule.attribute / "display_name") != rule.label:
            continue
        value = _current(rule)
        if value is None:
            continue
        current[key] = value
        choices = _options(rule)
        if value in choices and len(choices) > 1:
            options[key] = choices
    if any(k in keys for k in _CHARGE):
        if (
            not all(k in options for k in _CHARGE)
            or current["fw_charge_stop"] - current["fw_charge_start"] < 5
        ):
            for key in _CHARGE:
                options.pop(key, None)
    return current, options


def read_settings():
    """返回固件信息及可读原值。fw_options 仅包含可修改且可恢复的项目。"""
    info = _platform_info()
    pending = _text(_ATTR / "pending_reboot")
    result = dict(
        fw_info=info,
        fw_memory=_memory(),
        fw_ifr=_memory_snapshot(info),
        fw_options={},
        fw_warnings=[],
        fw_pending_reboot=pending == "1" if pending in ("0", "1") else None,
    )
    rules = _rules(result["fw_ifr"], result["fw_memory"])
    if not rules:
        result["fw_warnings"].append(
            tr("此机型仅提供固件信息查看。", "Firmware settings are read-only on this device.")
        )
    else:
        current, options = _available(rules, rules)
        result.update(current)
        result["fw_options"] = options
        if not options:
            result["fw_warnings"].append(
                tr(
                    "未取得可恢复的 Dell BIOS 参数，请检查系统服务和固件接口。",
                    "Check the Dell firmware interface and system service.",
                )
            )
        elif len(options) != len(rules):
            result["fw_warnings"].append(
                tr(
                    "部分参数不可读取或受固件限制，仅允许修改可恢复的项目。",
                    "Some firmware settings are read-only.",
                )
            )
    saved = result["fw_ifr"].get("values", {})
    status = {}
    for key in MEMORY_NAMES:
        if key in result["fw_options"]:
            status[key] = tr("可设置", "Editable")
        elif key in result:
            status[key] = tr("只读", "Read-only")
        elif key in rules:
            status[key] = tr("无法读取", "Unavailable")
        elif MEMORY_FIELDS.get(key) in saved:
            status[key] = tr("只读", "Read-only")
        else:
            status[key] = tr("固件未公开", "Not listed")
    result["fw_memory_status"] = status
    return result


def _write(rule, value):
    path = _ATTR / rule.attribute / "current_value"
    data = (str(value) + "\n").encode("ascii")
    fd = os.open(path, os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        if os.write(fd, data) != len(data):
            raise OSError(tr("固件参数未完整写入", "Incomplete firmware change"))
    finally:
        os.close(fd)


def _verify(key, rule, value):
    if rule.detected and (_rules().get(key) != rule or value not in _options(rule)):
        raise RuntimeError(
            (
                f"Firmware property changed for {NAMES[key]}"
                if is_english()
                else f"{NAMES[key]}的固件属性已改变"
            )
        )
    if _current(rule) != value:
        raise RuntimeError(
            (f"Could not verify {NAMES[key]}" if is_english() else f"{NAMES[key]}回读不符")
        )


def _memory_changes(rules, expected):
    """核对受固件联动影响的可读参数，不向未请求的属性写入。"""
    if not expected:
        return []
    live = _rules()
    return [
        NAMES[key]
        for key, value in expected.items()
        if live.get(key) != rules[key] or _current(rules[key]) != value
    ]


def _apply(patch):
    rules = _rules()
    _validate(patch, rules)
    keys = set(patch)
    if keys.intersection(_CHARGE):
        keys.update(_CHARGE)
    before, options = _available(keys, rules)
    for key, value in patch.items():
        if value not in options.get(key, ()):
            raise ValueError(
                (
                    f"This option is unavailable for {NAMES[key]}"
                    if is_english()
                    else f"{NAMES[key]}不支持此选项或无法恢复原值"
                )
            )
    target = before | patch
    _validate(target, rules)
    watched = {}
    if any(rules[k].detected for k in patch):
        watched = {
            k: value
            for k, rule in rules.items()
            if rule.detected and k not in patch and (value := _current(rule)) is not None
        }
    order = list(rules)
    if patch.keys() & set(_CHARGE[1:]):
        if target["fw_charge_mode"] != "Custom":
            raise ValueError(tr("请先选择自定义充电策略", "Choose custom charging first"))
        # 上调开始阈值时，先提高停止阈值，确保中间状态也满足最小间距。
        if target["fw_charge_start"] > before["fw_charge_stop"] - 5:
            order.remove("fw_charge_start")
            order.insert(order.index("fw_charge_stop") + 1, "fw_charge_start")
    attempted = []
    try:
        for key in order:
            if key not in patch or before[key] == patch[key]:
                continue
            _verify(key, rules[key], before[key])
            allowed = _options(rules[key])
            if before[key] not in allowed or patch[key] not in allowed:
                raise RuntimeError(
                    (
                        f"The options for {NAMES[key]} changed"
                        if is_english()
                        else f"{NAMES[key]}的可用选项已改变"
                    )
                )
            attempted.append(key)
            _write(rules[key], patch[key])
            _verify(key, rules[key], patch[key])
        for key in keys:
            _verify(key, rules[key], target[key])
        changed = _memory_changes(rules, watched)
        if changed:
            raise RuntimeError(
                tr("其他内存参数已改变，", "Other memory settings changed. ") + "、".join(changed)
            )
    except BaseException as error:
        failures = []
        for key in reversed(attempted):
            try:
                if _current(rules[key]) != before[key]:
                    if rules[key].detected and (
                        _rules().get(key) != rules[key] or before[key] not in _options(rules[key])
                    ):
                        raise RuntimeError(
                            (
                                f"Restore options changed for {NAMES[key]}"
                                if is_english()
                                else f"{NAMES[key]}的恢复条件已改变"
                            )
                        )
                    _write(rules[key], before[key])
                _verify(key, rules[key], before[key])
            except Exception:
                failures.append(NAMES[key])
        if attempted and rules[attempted[0]].detected:
            for name in _memory_changes(rules, watched | before):
                if name not in failures:
                    failures.append(name)
        if failures:
            raise RuntimeError(
                tr(
                    "固件写入失败，以下参数未能确认恢复原值。",
                    "Could not confirm restoration of these settings. ",
                )
                + "、".join(failures)
            ) from error
        raise


def apply_settings(patch):
    """仅用于用户已单独确认的固件请求。按写入顺序逐项验证，失败时逆序恢复。"""
    if type(patch) is not dict:
        raise ValueError(tr("固件参数必须为字典", "Firmware settings must be a dictionary"))
    patch = patch.copy()
    with open(__file__, "rb") as module:
        fcntl.flock(module, fcntl.LOCK_EX)
        _apply(patch)
