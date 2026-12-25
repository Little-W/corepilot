#!/usr/bin/python3
"""离线核对 Intel Advanced Menu 文本与 memory_ifr 的内存字段定义。"""

import argparse
import re
import sys
from pathlib import Path

_SA_ID = 2
_CONFIG = {
    "rate": "Maximum Memory Frequency",
    "gear": "Sets the gear ratio when SAGV is disabled",
    "sagv": "SA GV",
    "safe_mode": "Safe Mode Support",
    "warm_test": "Memory Test on Warm Boot",
    "fast_boot": "Fast Boot",
}
_OC = {
    "dynamic": "Dynamic Memory Timings",
    "realtime": "Realtime Memory OverClock",
    "profile": "Memory profile",
    "ref": "Memory Reference Clock",
    "ratio": "Memory Ratio",
    "tcl": "tCL",
    "trcd_rp": "tRCD/tRP",
    "tras": "tRAS",
    "trefi": "tREFI",
    "tcwl": "tCWL",
    "tfaw": "tFAW",
    "trfc": "tRFC",
    "trrd": "tRRD",
    "trtp": "tRTP",
    "twr": "tWR",
    "twtr": "tWTR",
    "nmode": "NMode",
    "voltage": "Memory Voltage",
}
_REQUIRED = {"rate", "gear", "profile", "ref", "ratio", "tcl", "trcd_rp", "tras", "trefi"}
_SWITCHES = {"dynamic", "realtime", "safe_mode", "warm_test", "fast_boot"}
_CHOICES = {"rate", "profile", "ref", "twr", "voltage", "sagv"} | _SWITCHES
_STORE = re.compile(
    r"VarStore(?:EFI)?: VarStoreId: (0x[\da-f]+) \[([\da-f-]+)\], "
    r"(?:\w+: ([\da-fx]+), )?Size: ((?:0x)?[\da-f]+), Name: (\w+)",
    re.I,
)
_QUESTION = re.compile(
    r"(One Of|Numeric): (.+?), VarStoreInfo \(VarOffset/VarName\): (0x[\da-f]+), "
    r"VarStore: (0x[\da-f]+), QuestionId: (0x[\da-f]+), Size: (\d+), "
    r"Min: (0x[\da-f]+), Max:? (0x[\da-f]+), Step: (0x[\da-f]+)",
    re.I,
)
_OPTION = re.compile(r"One Of Option: (.*), Value \((\d+) bit\): (0x[\da-f]+)(?: \(default\))?", re.I)
_CONDITION = re.compile(r"QuestionId: (0x[\da-f]+) equals value (0x[\da-f]+)", re.I)


def _block(lines, kind, title):
    prefix = kind + ": "
    separator = " [" if kind == "Form Set" else ", FormId:"
    starts = [i for i, line in enumerate(lines) if line.startswith(prefix + title + separator)]
    if len(starts) != 1:
        raise ValueError(f"{title} 应出现一次，实际出现 {len(starts)} 次")
    start = starts[0] + 1
    for i in range(start, len(lines)):
        if lines[i] == "End " + kind:
            return lines[start:i]
        if lines[i].startswith(prefix):
            break
    raise ValueError(f"{title} 缺少结束标记")


def _stores(lines, stores):
    if "SaSetup" not in stores:
        raise ValueError("项目未定义 SaSetup")
    seen = set()
    for line in lines:
        if line.startswith("Form:"):
            break
        if not line.startswith(("VarStoreEFI:", "VarStore:")):
            continue
        match = _STORE.fullmatch(line)
        if not match:
            raise ValueError("VarStore 声明格式无效")
        identity, guid, attributes, length, name = match.groups()
        if (int(identity, 16) == _SA_ID) != (name == "SaSetup"):
            raise ValueError("SaSetup 的 VarStore ID 应唯一且等于 0x2")
        if name not in stores:
            continue
        if not line.startswith("VarStoreEFI:") or not attributes or int(attributes, 16) != 7:
            raise ValueError(f"{name} 的 EFI 属性不匹配")
        if name in seen:
            raise ValueError(f"{name} 重复声明")
        seen.add(name)
        expected_guid, size = stores[name]
        if guid.lower() != expected_guid.lower():
            raise ValueError(f"{name} GUID 不一致")
        # IFR 文本的 VarStoreEFI 长度即使没有 0x 前缀也使用十六进制。
        if int(length, 16) != size:
            raise ValueError(f"{name} 长度不一致，IFR 为 0x{int(length, 16):X}，项目为 0x{size:X}")
    if missing := stores.keys() - seen:
        raise ValueError("缺少 VarStore " + "、".join(sorted(missing)))


def _branch(lines, index, ref_id):
    # Suppress If NOT (Memory Reference Clock == branch)
    if index >= 4 and lines[index - 4] == "Suppress If" and lines[index - 2 : index] == ["Not", "End"]:
        test = _CONDITION.fullmatch(lines[index - 3])
        if test and int(test[1], 16) == ref_id:
            value = int(test[2], 16)
            if value in (0, 1):
                return value
    raise ValueError("rate 的参考时钟分支条件不一致")


def _choices(lines, index, key, size, low, high):
    options = {}
    for line in lines[index + 1 :]:
        if line == "End One Of":
            if not options:
                raise ValueError(f"{key} 缺少选项")
            return options
        if line.startswith(("One Of:", "Numeric:")):
            break
        if not line.startswith("One Of Option:"):
            continue
        option = _OPTION.fullmatch(line)
        if not option or int(option[2]) != size * 8:
            raise ValueError(f"{key} 选项格式或宽度不一致")
        value = int(option[3], 16)
        if value in options or not low <= value <= high:
            raise ValueError(f"{key} 选项 {value} 重复或越界")
        options[value] = option[1]
    raise ValueError(f"{key} 缺少 End One Of")


def _option_label(key, value):
    if key in ("rate", "twr"):
        return str(value) if value else "Auto"
    if key == "voltage":
        return f"{value / 1000:.2f} Volts" if value else "Default"
    if key in _SWITCHES:
        return {0: "Disabled", 1: "Enabled"}.get(value)
    if key == "ref":
        return {0: "133", 1: "100"}.get(value)
    if key == "profile":
        return {0: "Default profile", 1: "Custom profile", 2: "XMP profile 1", 3: "XMP profile 2"}.get(
            value
        )
    if key == "sagv":
        return {
            0: "Disabled",
            1: "Fixed to 1st Point",
            2: "Fixed to 2nd Point",
            3: "Fixed to 3rd Point",
            4: "Fixed to 4th Point",
            5: "Enabled",
        }.get(value)


def _subset(key, values, allowed, branch=None):
    title = key if branch is None else f"{key}[{branch}]"
    if not values:
        raise ValueError(f"{key} 的项目取值为空")
    for value in values:
        if type(value) is not int or value not in allowed:
            raise ValueError(f"{title} 的项目取值 {value} 不在 IFR 允许范围内")
        if key in _CHOICES and allowed[value] != _option_label(key, value):
            raise ValueError(f"{title} 选项 {value} 的名称与编码不一致")


def check_ifr(text, layout):
    """核对表单结构与项目取值，返回已检查的字段名。"""
    lines = []
    for raw in text.splitlines():
        line = re.sub(r"^0x[\da-fA-F]+\s+", "", raw.strip()).partition(" {")[0].strip()
        if line:
            lines.append(line)
    menu = _block(lines, "Form Set", "Intel Advanced Menu")
    _stores(menu, layout.STORES)
    config = _block(menu, "Form", "Memory Configuration")
    oc = _block(menu, "Form", "Memory Overclocking Menu")
    for title, number in (("Memory Configuration", "0x1028"), ("Memory Overclocking Menu", "0x101C")):
        if not any(line.lower() == f"Form: {title}, FormId: {number}".lower() for line in menu):
            raise ValueError(f"{title} 的表单编号不匹配")
    if missing := _REQUIRED - layout.FIELDS.keys():
        raise ValueError("项目缺少字段 " + "、".join(sorted(missing)))
    if set(layout.RATES) != {0, 1}:
        raise ValueError("RATES 必须包含两个参考时钟分支")
    if unknown := layout.FIELDS.keys() - _CONFIG.keys() - _OC.keys():
        raise ValueError("尚未定义 IFR 字段名称 " + "、".join(sorted(unknown)))
    labels = {title: key for key, title in (_CONFIG | _OC).items() if key in layout.FIELDS}
    found = set()
    branches = set()
    ref_id = None
    # 先解析参考时钟的问题编号，再核对引用它的两个频率分支。
    for form in (oc, config):
        for i, line in enumerate(form):
            if not line.startswith(("One Of:", "Numeric:")):
                continue
            label = line.partition(":")[2].partition(",")[0].strip()
            key = labels.get(label)
            if not key:
                continue
            if (key in _CONFIG) != (form is config):
                raise ValueError(f"{key} 所在表单不一致")
            match = _QUESTION.fullmatch(line)
            if not match or (match[1] == "One Of") != (key in _CHOICES):
                raise ValueError(f"{key} 字段格式或类型不一致")
            offset, store, qid, size, low, high, step = (int(v, 0) for v in match.groups()[2:])
            field = layout.FIELDS[key]
            if store != _SA_ID:
                raise ValueError(f"{key} 未引用 SaSetup")
            if (offset, size) != (field.offset, field.size):
                raise ValueError(
                    f"{key} 偏移或宽度不一致，IFR 为 {offset:#x}/{size}，项目为 {field.offset:#x}/{field.size}"
                )
            if (
                size not in (1, 2, 4, 8)
                or offset + size > layout.STORES["SaSetup"][1]
                or not low <= high < 1 << (8 * size)
            ):
                raise ValueError(f"{key} 存储位置或范围越界")
            if key in found and key != "rate":
                raise ValueError(f"{key} 重复定义")
            found.add(key)
            if key in _CHOICES:
                allowed = _choices(form, i, key, size, low, high)
            else:
                if step == 0:
                    raise ValueError(f"{key} 步长无效")
                allowed = range(low, high + 1, step)
            if key == "ref":
                ref_id = qid
            if key == "rate":
                branch = _branch(form, i, ref_id)
                if branch in branches:
                    raise ValueError(f"rate 分支 {branch} 重复定义")
                branches.add(branch)
                _subset(key, layout.RATES[branch], allowed, branch)
            else:
                _subset(key, field.values, allowed)
    if missing := set(labels.values()) - found:
        raise ValueError("IFR 缺少字段 " + "、".join(sorted(missing)))
    if branches != {0, 1}:
        raise ValueError("rate 缺少参考时钟分支")
    if set(layout.FIELDS["rate"].values) != set(layout.RATES[0]) | set(layout.RATES[1]):
        raise ValueError("rate 的项目取值与 RATES 不一致")
    return sorted(found)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ifr", type=Path, help="IFR 文本文件")
    args = parser.parse_args(argv)
    try:
        import memory_ifr

        keys = check_ifr(args.ifr.read_text(encoding="utf-8-sig"), memory_ifr)
    except (OSError, ValueError, ImportError) as exc:
        print(f"校验失败，{exc}", file=sys.stderr)
        return 1
    print(
        f"校验通过，{len(memory_ifr.STORES)} 个 VarStore，2 个表单，{len(keys)} 个字段，含两个 rate 分支。"
    )
    print("、".join(keys))
    return 0


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    raise SystemExit(main())
