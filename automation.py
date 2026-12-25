"""Ordered performance rules shared by the editor and system service."""

import math
import os
import time
from pathlib import Path

from i18n import is_english, tr

METRICS = {
    "load": (tr("CPU 负载", "Processor load"), "%", 100),
    "temp": (tr("CPU 温度", "Processor temperature"), "°C", 110),
    "gpu": (tr("GPU 温度", "Graphics temperature"), "°C", 110),
    "gpu_load": (tr("GPU 负载", "Graphics load"), "%", 100),
    "battery": (tr("剩余电量", "Battery level"), "%", 100),
    "watts": (tr("CPU 功耗", "Processor power"), "W", 250),
}
POWER = {
    "any": tr("所有供电方式", "Any power source"),
    "ac": tr("接通电源", "Plugged in"),
    "dc": tr("使用电池", "On battery"),
}
MAX_RULES = 128
MAX_SERVICE_RULES = MAX_RULES + 5
IDLE = {"enabled": False, "rules": [], "profiles": {}, "fallback": ""}


def string(value, limit=64, optional=False):
    if (
        not isinstance(value, str)
        or (not optional and not value.strip())
        or len(value) > limit
        or not value.isprintable()
    ):
        raise ValueError(tr("请检查规则或方案名称", "Check the rule or profile name"))
    return value


def integer(value, low, high):
    if type(value) is not int or not low <= value <= high:
        raise ValueError(
            (
                f"Enter a whole number from {low} to {high}"
                if is_english()
                else f"请填写 {low} 至 {high} 的整数"
            )
        )
    return value


def check_rule(rule):
    if type(rule) is not dict or rule.keys() - {
        "name",
        "power",
        "program",
        "start",
        "end",
        "metric",
        "high",
        "threshold",
        "margin",
        "delay",
        "profile",
        "enabled",
    }:
        raise ValueError(tr("规则格式不正确", "Invalid rule format"))
    string(rule.get("profile"), 24)
    string(rule.get("name", ""), 48, True)
    app = string(rule.get("program", ""), 128, True)
    if "/" in app or app in (".", ".."):
        raise ValueError(tr("请使用程序文件名", "Enter the program file name"))
    if rule.get("power", "any") not in POWER:
        raise ValueError(tr("供电方式不可用", "Power source unavailable"))
    if "start" in rule or "end" in rule:
        integer(rule.get("start"), 0, 1439)
        integer(rule.get("end"), 0, 1439)
        if rule["start"] == rule["end"]:
            raise ValueError(tr("起止时间应不同", "The start and end times must differ"))
    key = rule.get("metric", "")
    if key:
        if key not in METRICS:
            raise ValueError(tr("监测指标不可用", "Reading unavailable"))
        integer(rule.get("threshold"), 0, METRICS[key][2])
    if not (key or app or "start" in rule or rule.get("power", "any") != "any"):
        raise ValueError(tr("请为规则指定至少一个触发条件", "Add at least one condition to the rule"))
    if type(rule.get("enabled", True)) is not bool or type(rule.get("high", True)) is not bool:
        raise ValueError(tr("规则开关无效", "Invalid rule status"))
    integer(rule.get("delay", 0), 0, 600)
    integer(rule.get("margin", 0), 0, 50)


def check_policy(policy, validate):
    if (
        type(policy) is not dict
        or policy.keys() - {"restore_on_exit"} != IDLE.keys()
        or type(policy["enabled"]) is not bool
        or type(policy.get("restore_on_exit", False)) is not bool
        or (policy.get("restore_on_exit") and policy["fallback"])
    ):
        raise ValueError(tr("自动切换配置格式无效", "Invalid switching settings"))
    rules = policy["rules"]
    profiles = policy["profiles"]
    if (
        type(rules) is not list
        or len(rules) > MAX_SERVICE_RULES
        or type(profiles) is not dict
        or len(profiles) > MAX_SERVICE_RULES + 1
    ):
        raise ValueError(tr("最多可设置 128 条自定义规则", "You can add up to 128 rules"))
    for name, patch in profiles.items():
        string(name, 24)
        validate(patch)
    fallback = string(policy["fallback"], 24, True)
    if fallback and fallback not in profiles:
        raise ValueError(tr("默认方案不存在", "Default profile not found"))
    for r in rules:
        check_rule(r)
        if r["profile"] not in profiles:
            raise ValueError(tr("规则指向的方案不存在", "A rule refers to a missing profile"))


def clock_text(minutes):
    return f"{minutes // 60:02d}:{minutes % 60:02d}"


def describe_rule(rule):
    parts = []
    if rule.get("power", "any") != "any":
        parts.append(POWER[rule["power"]])
    if rule.get("program"):
        parts.append(tr("运行 ", "Running ") + rule["program"])
    if rule.get("metric"):
        title, unit, _ = METRICS[rule["metric"]]
        parts.append(f"{title} {'≥' if rule.get('high', True) else '≤'} {rule['threshold']} {unit}")
    if "start" in rule:
        parts.append(clock_text(rule["start"]) + tr(" 至 ", " to ") + clock_text(rule["end"]))
    if rule.get("delay"):
        parts.append((f"For {rule['delay']} seconds" if is_english() else f"持续 {rule['delay']} 秒"))
    return " · ".join(parts)


_PROC = Path("/proc")
_WINE = {"wine", "wine64", "wine-preloader", "wine64-preloader"}


def _wine_image(process):
    """Wine keeps the Windows image in argv even after a game renames its main thread."""
    with (process / "cmdline").open("rb") as stream:
        command = stream.read(8192)
    image, end, rest = command.partition(b"\0")
    if os.path.basename(image).decode(errors="replace") in _WINE:
        image, end, _ = rest.partition(b"\0")
    if not end:
        return ""
    name = image.decode(errors="replace").strip('"').replace("\\", "/").rsplit("/", 1)[-1]
    return name if name.casefold().endswith(".exe") else ""


def process_names(uid):
    """Yield task, native executable and Wine image names for this user's processes."""
    with os.scandir(_PROC) as entries:
        for entry in entries:
            if not entry.name.isdecimal():
                continue
            try:
                if entry.stat(follow_symlinks=False).st_uid != uid:
                    continue
                process = Path(entry.path)
                yield (process / "comm").read_text(errors="replace").rstrip("\n")
                name = (process / "exe").readlink().name.removesuffix(" (deleted)")
                yield name
                if name in _WINE and (image := _wine_image(process)):
                    yield image
            except OSError:
                continue


def running(uid, targets):
    found = set()
    if not targets:
        return found
    windows = {}
    for target in targets:
        if target.casefold().endswith(".exe"):
            windows.setdefault(target.casefold(), set()).add(target)
    for name in process_names(uid):
        if name in targets:
            found.add(name)
        if name.casefold().endswith(".exe"):
            found.update(windows.get(name.casefold(), ()))
            # Older rules may contain only the first 15 bytes of a Linux task name.
            prefix = name.encode()[:15].decode(errors="ignore")
            if prefix in targets and len(prefix.encode()) == 15:
                found.add(prefix)
        if found == targets:
            break
    return found


def matches(rule, values, programs, minute, latched=False):
    if not rule.get("enabled", True):
        return False
    if rule.get("program") and rule["program"] not in programs:
        return False
    if rule.get("power", "any") != "any" and values.get("ac") is not (rule["power"] == "ac"):
        return False
    if "start" in rule:
        start, end = rule["start"], rule["end"]
        if not (start <= minute < end if start < end else minute >= start or minute < end):
            return False
    key = rule.get("metric")
    if key:
        v = values.get(key)
        if v is None or not math.isfinite(v):
            return False
        excess = (v - rule["threshold"]) * (1 if rule.get("high", True) else -1)
        return excess >= 0 or (latched and excess > -rule.get("margin", 0))
    return True


class Engine:
    def __init__(self, policy, *, resuming=False):
        self.policy = policy
        self.resuming = resuming
        self.since = {}
        self.latched = set()
        self.active = None

    def evaluate(self, values, programs, minute, now=None):
        now = time.monotonic() if now is None else now
        chosen = None
        for i, rule in enumerate(self.policy["rules"]):
            if not matches(rule, values, programs, minute, i in self.latched):
                self.since.pop(i, None)
                self.latched.discard(i)
                continue
            started = self.since.setdefault(i, now)
            if now - started >= rule.get("delay", 0):
                self.latched.add(i)
                if chosen is None:
                    chosen = (i, rule["profile"])
        # Keep a running program's profile until a matching successor finishes its delay.
        rules = self.policy["rules"]
        prior = self.active[0] if self.active else -1
        continuing = self.policy.get("restore_on_exit") and prior >= 0 and rules[prior].get("program")
        if (self.resuming and self.active is None and chosen is None) or continuing:
            if chosen is None or not rules[chosen[0]].get("program"):
                limit = chosen[0] if chosen else len(rules)
                if any(i < limit and rules[i].get("program") for i in self.since):
                    return None
        selected = chosen or (-1, self.policy["fallback"])
        if selected == self.active:
            return None
        self.active = selected
        return selected


def compile_policy(config, saved):
    """Combine explicit, supply and alarm rules in decreasing priority."""
    rules = []
    alarm = config.get("alarm", "")
    if alarm in saved:
        for key, default in (("temp", 90), ("gpu", 85), ("battery", 15)):
            if config.get(key + "_enabled"):
                rules.append(
                    dict(
                        name={"temp": "CPU 温度提醒", "gpu": "GPU 温度提醒", "battery": "剩余电量提醒"}[
                            key
                        ],
                        profile=alarm,
                        metric=key,
                        threshold=config.get(key + "_threshold", default),
                        high=key != "battery",
                        power="dc" if key == "battery" else "any",
                        margin=3,
                    )
                )
    custom = (
        [r for r in config.get("rules", []) if r.get("enabled", True)]
        if config.get("rules_enabled")
        else []
    )
    rules.extend(custom)
    if config.get("switch"):
        for mode in ("ac", "dc"):
            name = config.get(mode)
            if name in saved:
                rules.append(
                    dict(name={"ac": "接通电源", "dc": "使用电池"}[mode], power=mode, profile=name)
                )
    fallback = config.get("fallback", "") if custom else ""
    names = {r["profile"] for r in rules} | ({fallback} if fallback else set())
    policy = dict(
        enabled=bool(names)
        and not config.get("monitor", False)
        and not config.get("auto_paused", False),
        profiles={name: saved[name] for name in sorted(names) if name in saved},
        rules=rules,
        fallback=fallback,
    )
    if not fallback and config.get("restore_on_exit") and any(r.get("program") for r in custom):
        policy["restore_on_exit"] = True
    return policy
