"""Stored user profiles and conversion between device readings and edits."""

import json
import os
import tempfile
from copy import deepcopy
from decimal import Decimal
from pathlib import Path

from i18n import is_english, tr

CPU_FIELDS = (
    "min_perf_pct",
    "max_perf_pct",
    "hwp_dynamic_boost",
    "turbo",
    "epp",
    "ratios",
    "pl1",
    "pl2",
    "tau",
    "temp_limit",
    "offsets",
    "pl1_clamp",
    "pl2_clamp",
    "tau2",
    "ring_min",
    "ring_max",
    "epp_value",
    "energy_perf_bias",
    "c1e",
    "clock_modulation",
    "mmio_pl1",
    "mmio_pl2",
    "mmio_tau",
    "mmio_tau2",
    "idle_limit",
    "power_balance_core",
    "power_balance_gpu",
)
DELL_FIELDS = (
    "dell_profile",
    "dell_thermal",
    "dell_fan_cpu",
    "dell_fan_gpu",
    "dell_brightness",
    "dell_timeout",
    "dell_trigger_keyboard",
    "dell_trigger_touchpad",
    "dell_rgb",
)
FIELDS = CPU_FIELDS + DELL_FIELDS + ("lact_profile", "gpu_temp_target", "gpu_dynamic_boost")
COOLING_MODES = frozenset({"dell_profile", "dell_thermal"})
FAN_BOOSTS = frozenset({"dell_fan_cpu", "dell_fan_gpu"})
MODE_CONTROLS = (
    COOLING_MODES
    | FAN_BOOSTS
    | {
        "pl1",
        "pl2",
        "mmio_pl1",
        "mmio_pl2",
        "turbo",
        "ratios",
        "epp",
        "epp_value",
        "min_perf_pct",
        "max_perf_pct",
        "temp_limit",
        "gpu_temp_target",
        "offsets",
    }
)
EPP = {
    "performance": tr("最高性能", "Maximum performance"),
    "balance_performance": tr("均衡优先性能", "Balanced (speed)"),
    "balance_power": tr("均衡优先节能", "Balanced (efficiency)"),
    "power": tr("最低功耗", "Lowest power"),
    "default": tr("系统默认", "System default"),
}
DOMAINS = {
    "core": tr("处理器核心", "Processor cores"),
    "cache": tr("高速缓存", "Cache"),
    "gpu": tr("集成显卡", "Integrated graphics"),
    "uncore": tr("系统代理", "System agent"),
    "analogio": tr("模拟 I/O", "Analog input and output"),
}
NAMES = {
    "gpu_dynamic_boost": tr("NVIDIA 动态加速", "NVIDIA Dynamic Boost"),
    "gpu_temp_target": tr("显卡目标温度", "GPU temperature target"),
    "lact_profile": tr("显卡方案", "Graphics profile"),
    "dell_profile": tr("G 模式", "G mode"),
    "dell_thermal": tr("机身温控策略", "Cooling mode"),
    "dell_fan_cpu": tr("CPU 风扇增强", "Processor fan boost"),
    "dell_fan_gpu": tr("GPU 风扇增强", "Graphics fan boost"),
    "dell_brightness": tr("键盘背光", "Keyboard backlight"),
    "dell_timeout": tr("背光超时", "Backlight timeout"),
    "dell_trigger_keyboard": tr("键盘触发", "Wake on key press"),
    "dell_trigger_touchpad": tr("触摸板触发", "Wake on touchpad use"),
    "dell_rgb": tr("四区灯效", "Four-zone lighting"),
    "min_perf_pct": tr("最低性能", "Minimum performance"),
    "max_perf_pct": tr("最高性能", "Maximum performance"),
    "hwp_dynamic_boost": tr("动态性能提升", "Dynamic boost"),
    "turbo": tr("睿频", "Turbo boost"),
    "epp": tr("能效偏好", "Energy preference"),
    "ratios": tr("睿频倍率", "Turbo ratios"),
    "pl1": tr("持续功耗 PL1", "Long-term power (PL1)"),
    "pl2": tr("短时功耗 PL2", "Short-term power (PL2)"),
    "tau": tr("功耗时间窗口", "Power time window"),
    "temp_limit": tr("温度上限", "Temperature limit"),
    "offsets": tr("电压偏移", "Voltage offset"),
    "pl1_clamp": tr("PL1 强制限制", "Enforce PL1"),
    "pl2_clamp": tr("PL2 强制限制", "Enforce PL2"),
    "tau2": tr("PL2 时间窗口", "PL2 time window"),
    "ring_min": tr("缓存最低倍率", "Minimum cache ratio"),
    "ring_max": tr("缓存最高倍率", "Maximum cache ratio"),
    "epp_value": "Speed Shift EPP",
    "energy_perf_bias": tr("能效偏置 EPB", "Energy bias"),
    "c1e": tr("增强型空闲状态 C1E", "Enhanced idle (C1E)"),
    "clock_modulation": tr("时钟调制占空比", "Clock modulation duty cycle"),
    "mmio_pl1": tr("MMIO 持续功耗", "Second long-term limit"),
    "mmio_pl2": tr("MMIO 短时功耗", "Second short-term limit"),
    "mmio_tau": tr("MMIO PL1 时间", "Second PL1 window"),
    "mmio_tau2": tr("MMIO PL2 时间", "Second PL2 window"),
    "idle_limit": tr("最深空闲状态", "Deepest idle state"),
    "power_balance_core": tr("核心功耗权重", "Processor power priority"),
    "power_balance_gpu": tr("核显功耗权重", "Graphics power priority"),
}
STOCK = [46, 46, 45, 45, 45, 44, 43, 42]


def selected(data):
    return {k: deepcopy(data[k]) for k in FIELDS if k in data}


def visible_settings(data):
    values = selected(data)
    if "dell_profile" in values:
        values.pop("dell_thermal", None)
    return values


def snapshot(data):
    saved = {k: v for k, v in selected(data).items() if k not in data.get("locked", [])}
    if "offsets" in saved and data.get("voltage_locked"):
        for domain in data["voltage_locked"]:
            saved["offsets"].pop(domain, None)
        if not saved["offsets"]:
            del saved["offsets"]
    if "epp_value" in saved:
        saved.pop("epp", None)
    return saved


def matches_context(current, desired, reference):
    """Compare settings outside a partial profile without adding them to its writes."""
    if current.get("dell_linked"):
        from dell import coupled

        desired = coupled(current, desired)
    sampled = snapshot(current)
    included = set(desired)
    # The request belongs to the selected profile and is released when switching away.
    included.add("gpu_dynamic_boost")
    if "epp" in included or "epp_value" in included:
        included.update(("epp", "epp_value"))
    if sampled.keys() - included != reference.keys() - included:
        return False
    remaining = {k: v for k, v in reference.items() if k not in included}
    if "offsets" in included:
        domains = desired["offsets"].keys()
        others = {k: v for k, v in reference.get("offsets", {}).items() if k not in domains}
        if sampled.get("offsets", {}).keys() - domains != others.keys():
            return False
        if others:
            remaining["offsets"] = others
    return not diff(current, remaining)


def diff(current, desired):
    if current.get("dell_linked"):
        from dell import coupled

        desired = coupled(current, desired)
    patch = {}
    for k, v in selected(desired).items():
        if k not in current:
            raise ValueError(
                (f"Cannot adjust {NAMES[k]} right now" if is_english() else f"当前无法调整{NAMES[k]}")
            )
        if k == "offsets":
            if not isinstance(v, dict) or v.keys() - current[k].keys():
                raise ValueError(
                    tr("当前电压域与方案不一致", "Voltage controls differ from this profile")
                )
            changed = {
                domain: value
                for domain, value in v.items()
                if abs(Decimal(str(current[k][domain])) - Decimal(str(value))) > Decimal("0.48")
            }
            if changed:
                patch[k] = changed
        elif v != current[k]:
            patch[k] = v
    return patch


def mode_diff(current, desired):
    changes = diff(current, desired)
    if current.get("gpu_dynamic_boost") is True and "gpu_dynamic_boost" not in desired:
        changes["gpu_dynamic_boost"] = False
    return changes


def mode_patch(current, desired, changes):
    """Recheck requested settings after the firmware switches cooling mode."""
    if not changes.keys() & COOLING_MODES and not (
        changes and desired.get("dell_profile") == "performance"
    ):
        return changes
    keys = (MODE_CONTROLS & desired.keys()) - set(current.get("locked", ()))
    return changes | {k: deepcopy(v) for k, v in desired.items() if k in keys}


def expected(settings, patch):
    return {
        k: ({d: settings[k][d] for d in v} if k == "offsets" else settings[k]) for k, v in patch.items()
    }


def describe(key, value):
    if key == "gpu_dynamic_boost":
        return tr("请求动态加速", "Request boost") if value else tr("由系统管理", "System managed")
    if key == "dell_profile":
        return tr("开启", "On") if value == "performance" else tr("关闭", "Off")
    if key == "gpu_temp_target":
        return tr("跟随 BIOS（85 °C）", "BIOS default (85 °C)") if value == 0 else f"{value} °C"
    if key == "lact_profile":
        return {
            "auto": tr("显卡自动切换", "Automatic graphics switching"),
            "default": tr("默认显卡方案", "Default graphics profile"),
        }.get(value, value.removeprefix("name:"))
    if key.startswith("dell_"):
        import dell

        return dell.describe(key, value)
    if key in ("min_perf_pct", "max_perf_pct"):
        return f"{value}%"
    if key == "idle_limit":
        return f"state{value}"
    if key in ("epp_value", "energy_perf_bias", "power_balance_core", "power_balance_gpu"):
        return str(value)
    if key in ("ring_min", "ring_max"):
        return f"{value} ×"
    if key == "clock_modulation":
        return f"{value:g}%"
    if key in ("c1e", "turbo", "hwp_dynamic_boost", "pl1_clamp", "pl2_clamp"):
        return tr("开启", "On") if value else tr("关闭", "Off")
    if key == "epp":
        return EPP.get(value, value)
    if key == "ratios":
        return "  ".join(map(str, value))
    if key == "offsets":
        return tr("、", ", ").join(
            f"{DOMAINS[d]} {'+' if v > 0 else ''}{v:.1f} mV" for d, v in value.items()
        )
    return f"{value:g} " + {
        "mmio_tau": tr("秒", "s"),
        "mmio_tau2": tr("秒", "s"),
        "tau": tr("秒", "s"),
        "tau2": tr("秒", "s"),
        "temp_limit": "°C",
    }.get(key, "W")


def store(path, data):
    path = Path(path)
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", encoding="utf8", dir=path.parent, delete=False) as tmp:
        json.dump(data, tmp, indent=2, ensure_ascii=False, allow_nan=False)
    os.replace(tmp.name, path)


def validate_gpu_target(value):
    if type(value) is not int or value not in (0, 87):
        raise ValueError(tr("显卡目标温度无效", "Invalid GPU temperature target"))


def validate_boost(value):
    if type(value) is not bool:
        raise ValueError(tr("NVIDIA 动态加速选项无效", "Invalid NVIDIA Dynamic Boost setting"))


def validate_saved(values):
    """Validate stored controls before loading them into the editor."""
    import dell
    import hardware

    if not isinstance(values, dict) or not values or values.keys() - NAMES.keys():
        raise ValueError(tr("方案包含不支持的参数", "Unsupported profile setting"))
    if cpu := {k: values[k] for k in CPU_FIELDS if k in values}:
        hardware._validate(cpu)
    dell.validate({k: values[k] for k in DELL_FIELDS if k in values})
    if "gpu_temp_target" in values:
        validate_gpu_target(values["gpu_temp_target"])
    if "gpu_dynamic_boost" in values:
        validate_boost(values["gpu_dynamic_boost"])
    if "lact_profile" in values:
        key = values["lact_profile"]
        if (
            type(key) is not str
            or not key.isprintable()
            or (
                key not in ("auto", "default")
                and (not key.startswith("name:") or not key[5:].strip() or len(key) > 200)
            )
        ):
            raise ValueError(tr("显卡方案标识无效", "Invalid graphics profile identifier"))


def checked_config(data):
    """Keep readable profiles and records. Disable automation for invalid profile data."""
    if not isinstance(data, dict):
        return {}
    result = {k: v for k, v in data.items() if type(v) in (bool, int, str)}
    if result.get("language") not in ("zh", "en"):
        result.pop("language", None)
    for key in (
        "safe",
        "switch",
        "tray",
        "power_tray",
        "unclean",
        "monitor",
        "rules_enabled",
        "restore_on_exit",
        "auto_paused",
    ):
        if key in result and type(result[key]) is not bool:
            result.pop(key)
    for key in ("alarm", "ac", "dc", "icon", "fallback", "selected_profile"):
        if key in result and type(result[key]) is not str:
            result.pop(key)
    for key in ("profile_reference", "selected_context"):
        result.pop(key, None)
        if key in data:
            try:
                validate_saved(data[key])
            except (TypeError, ValueError, KeyError, OverflowError):
                continue
            result[key] = data[key]
    profiles = data.get("profiles")
    if isinstance(profiles, dict):
        valid = {}
        for name, values in profiles.items():
            if (
                not isinstance(name, str)
                or not name.strip()
                or not name.isprintable()
                or len(name) > 24
                or not isinstance(values, dict)
            ):
                continue
            if not values or values.keys() - NAMES.keys() or {"epp", "epp_value"} <= values.keys():
                continue
            try:
                validate_saved(values)
                for key, value in values.items():
                    describe(key, value)
                if "ratios" in values and (
                    type(values["ratios"]) is not list or len(values["ratios"]) != 8
                ):
                    continue
                json.dumps(values, allow_nan=False)
            except (AttributeError, TypeError, ValueError, KeyError, IndexError, OverflowError):
                continue
            valid[name] = values
        result["profiles"] = valid
        if len(valid) != len(profiles):
            result.update(switch=False, alarm="", rules_enabled=False)
    elif "profiles" in data:
        result.update(switch=False, alarm="", rules_enabled=False)
    result.pop("awake_profiles", None)
    if isinstance(data.get("awake_profiles"), list):
        awake = {name for name in data["awake_profiles"] if isinstance(name, str)}
        result["awake_profiles"] = [name for name in result.get("profiles", {}) if name in awake]
    if "rules" in data or "fallback" in data:
        from automation import check_rule

        rules = data.get("rules", [])
        valid_rules = []
        saved = result.get("profiles", {})
        if type(rules) is not list or len(rules) > 128:
            rules = []
            result["rules_enabled"] = False
        for rule in rules:
            try:
                check_rule(rule)
                if rule["profile"] not in saved:
                    raise ValueError
                valid_rules.append(deepcopy(rule))
            except (TypeError, ValueError, KeyError):
                result["rules_enabled"] = False
        if result.get("fallback") and result["fallback"] not in saved:
            result.update(fallback="", rules_enabled=False)
        result["rules"] = valid_rules
    records = data.get("records")
    if isinstance(records, list):
        result["records"] = [
            r
            for r in records
            if isinstance(r, dict)
            and r.get("state") in ("finished", "stopped", "error")
            and type(r.get("time")) is str
            and type(r.get("threads")) is int
            and "peak_temp" in r
            and type(r.get("peak_temp")) in (int, float, type(None))
            and all(type(r.get(k)) in (int, float) for k in ("elapsed", "score"))
        ][:4]
    return result
