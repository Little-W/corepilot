"""Dell G15 5511 的 BIOS 内存表单。读取 EFI 变量并校验 RU 指引草稿。"""

import fcntl
import os
import stat
import struct
from dataclasses import dataclass
from pathlib import Path

from i18n import tr

_EFI = Path("/sys/firmware/efi/efivars")
_CPU = Path("/proc/cpuinfo")
# Dell G15 5511 Setup IFR，表单 0x1028 与 0x101C。长度和偏移均不含 efivarfs 属性头。
STORES = {
    "Setup": ("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9", 0xAEC),
    "SaSetup": ("72c5e28c-7783-43a1-8767-fad73fccafa4", 0x44C),
    "CpuSetup": ("b08f97ff-e6e8-4193-a997-5e9e9b0adb32", 0x28E),
    "PchSetup": ("4570b7f1-ade8-4943-8dc3-406472842384", 0x7EC),
    "MeSetup": ("5432122d-d034-49d2-a6de-65a829eb4c74", 0x8F),
    "SiSetup": ("aaf8e719-48f8-4099-a6f7-645fbd694c3d", 7),
}
_BOARD = ("Dell Inc.", "Dell G15 5511", "0A70", "0YC2KJ")
_BIOS = {("1.29.0", "04/11/2024")}
RATES = {
    0: (
        0,
        1067,
        1200,
        1333,
        1467,
        1600,
        1733,
        1867,
        2000,
        2133,
        2267,
        2400,
        2533,
        2667,
        2800,
        2933,
        3067,
        3200,
    ),
    1: (0, *range(1400, 3201, 100)),
}


@dataclass(frozen=True)
class Field:
    title: str
    offset: int
    size: int
    values: tuple[int, ...] | range


FIELDS = {
    "profile": Field(tr("内存配置", "Memory profile"), 0x13B, 1, range(4)),
    "ref": Field(tr("参考时钟", "Reference clock"), 0xC, 1, range(2)),
    "rate": Field(
        tr("传输速率上限", "Data rate limit"), 0x139, 2, tuple(sorted(set(RATES[0] + RATES[1])))
    ),
    "ratio": Field(tr("内存倍率", "Memory multiplier"), 0xE, 1, range(85)),
    "sagv": Field(tr("系统代理调节 · SA GV", "System Agent scaling · SA GV"), 0x17D, 1, range(6)),
    "gear": Field(tr("控制器比例 · Gear", "Controller ratio · Gear"), 0x18A, 1, range(3)),
    "voltage": Field(
        tr("内存电压", "Memory voltage"), 0x3, 2, (0, 500, 600, 1100, *range(1200, 1651, 50))
    ),
    "tcl": Field(tr("CAS 延迟 · tCL", "CAS latency · tCL"), 0x10, 1, range(41)),
    "trcd_rp": Field(
        tr("行列与预充电延迟 · tRCD/tRP", "RAS to CAS delay and precharge · tRCD/tRP"),
        0x16,
        1,
        range(64),
    ),
    "tras": Field(tr("行激活时间 · tRAS", "Row active time · tRAS"), 0x14, 2, range(101)),
    "nmode": Field(tr("命令速率 · NMode", "Command rate · NMode"), 0x1F, 1, range(3)),
    "tcwl": Field(tr("写入延迟 · tCWL", "CAS write latency · tCWL"), 0x11, 1, range(36)),
    "tfaw": Field(tr("四行激活窗口 · tFAW", "Four activate window · tFAW"), 0x12, 2, range(128)),
    "trefi": Field(tr("刷新间隔 · tREFI", "Refresh interval · tREFI"), 0x17, 2, range(65536)),
    "trfc": Field(tr("刷新周期 · tRFC", "Refresh cycle time · tRFC"), 0x19, 2, range(1024)),
    "trrd": Field(tr("行激活间隔 · tRRD", "Row activation delay · tRRD"), 0x1B, 1, range(32)),
    "trtp": Field(tr("读取至预充电 · tRTP", "Read to precharge · tRTP"), 0x1C, 1, range(17)),
    "twr": Field(
        tr("写入恢复时间 · tWR", "Write recovery time · tWR"),
        0x1D,
        1,
        (
            0,
            3,
            5,
            6,
            7,
            8,
            10,
            12,
            13,
            14,
            15,
            16,
            17,
            18,
            19,
            20,
            21,
            22,
            24,
            25,
            26,
            28,
            29,
            30,
            32,
            34,
            38,
            40,
            44,
        ),
    ),
    "twtr": Field(tr("写入至读取 · tWTR", "Write to read · tWTR"), 0x1E, 1, range(29)),
    "dynamic": Field(tr("动态内存时序", "Dynamic memory timings"), 0x427, 1, range(2)),
    "realtime": Field(tr("实时内存超频", "Real-time memory overclocking"), 0x430, 1, range(2)),
    "fast_boot": Field(tr("内存快速启动", "Memory fast boot"), 0x13D, 1, range(2)),
    "warm_test": Field(tr("重启时测试内存", "Test memory on restart"), 0x14E, 1, range(2)),
    "safe_mode": Field(tr("内存安全模式", "Memory safe mode"), 0x14B, 1, range(2)),
}
PRIMARY = ("tcl", "trcd_rp", "tras", "nmode")
SECONDARY = ("tcwl", "tfaw", "trefi", "trfc", "trrd", "trtp", "twr", "twtr")
MANUAL = ("ratio", *PRIMARY, *SECONDARY)
_TOGGLES = ("dynamic", "realtime", "fast_boot", "warm_test", "safe_mode")


def describe(key, value):
    if key == "profile":
        return (tr("默认", "Default"), tr("自定义", "Custom"), "XMP 1", "XMP 2")[value]
    if key == "ref":
        return ("133 MHz", "100 MHz")[value]
    if key == "sagv":
        if value in range(1, 5):
            return tr("固定点 {}", "Fixed point {}").format(value)
        return tr("动态切换", "Dynamic") if value else tr("关闭", "Off")
    if key in _TOGGLES:
        return (tr("关闭", "Off"), tr("开启", "On"))[value]
    if not value:
        return tr("自动", "Auto")
    if key == "rate":
        return f"{value} MT/s"
    if key == "voltage":
        return f"{value / 1000:g} V"
    if key == "ratio":
        return f"×{value}"
    if key == "gear":
        return f"Gear {value}"
    if key == "nmode":
        return f"{value}N"
    return tr("{} 周期", "{} cycle" if value == 1 else "{} cycles").format(value)


# 系统服务默认返回中文，客户端按界面语言显示相同的读取结果。
_READ_MESSAGES = {
    "无法读取整机型号。": "Could not read the system model.",
    "暂不支持读取此机型的 BIOS 内存设置。": "CorePilot cannot read BIOS memory settings on this model yet.",
    "主板或 BIOS 版本信息不完整。": "Motherboard or BIOS version details are missing.",
    "尚未核实此主板或 BIOS 版本的内存设置。": "Memory settings have not been verified for this board or BIOS version.",
    "处理器与内存设置表不匹配。": "The CPU does not match the memory settings table.",
    "缺少必要的 EFI 变量。": "Required EFI variables are missing.",
    "系统服务没有读取 EFI 变量的权限。": "The system service needs permission to read EFI variables.",
    "无法读取内存设置，请重试。": "Could not read memory settings. Try again.",
    "变量长度不匹配。": "Unexpected EFI variable size.",
    "变量属性不匹配。": "Unexpected EFI variable attributes.",
    "SaSetup 长度不匹配。": "Unexpected SaSetup size.",
    "内存设置超出有效范围。": "A memory setting is out of range.",
    "传输速率与参考时钟不匹配。": "The data rate does not match the reference clock.",
    "性能点的控制器比例无效。": "Invalid controller ratio for a performance point.",
}


def read_message(message):
    return tr(message, _READ_MESSAGES.get(message, message))


def _variable(name):
    guid, size = STORES[name]
    fd = os.open(_EFI / f"{name}-{guid}", os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_size != size + 4:
            raise ValueError(read_message("变量长度不匹配。"))
        # Linux efivarfs 用小端序的四个字节表示 UEFI 属性。
        data = os.read(fd, size + 4 if name == "SaSetup" else 4)
        if data[:4] != b"\x07\x00\x00\x00":
            raise ValueError(read_message("变量属性不匹配。"))
        if name != "SaSetup":
            return None
        if len(data) != size + 4:
            raise OSError(tr("内存设置读取不完整", "Incomplete memory settings"))
        try:
            flags = fcntl.ioctl(fd, 0x80086601, bytes(8))  # x86-64 FS_IOC_GETFLAGS
            protected = bool(struct.unpack_from("<I", flags)[0] & 0x10)
        except OSError:
            protected = None
        return data[4:], protected
    finally:
        os.close(fd)


def decode(data):
    """解码经过结构检查的 SaSetup 有效数据。只返回内存字段。"""
    if len(data) != STORES["SaSetup"][1]:
        raise ValueError(read_message("SaSetup 长度不匹配。"))

    def number(offset, size):
        return int.from_bytes(data[offset : offset + size], "little")

    values = {k: number(f.offset, f.size) for k, f in FIELDS.items()}
    if values["sagv"]:
        del values["gear"]
    if values["profile"] != 2:
        del values["realtime"]
    if any(v not in FIELDS[k].values for k, v in values.items()):
        raise ValueError(read_message("内存设置超出有效范围。"))
    if values["rate"] not in RATES[values["ref"]]:
        raise ValueError(read_message("传输速率与参考时钟不匹配。"))
    points = []
    if values["sagv"]:
        for n in range(4):
            gear = data[0x186 + n]
            if gear > 2:
                raise ValueError(read_message("性能点的控制器比例无效。"))
            points.append(dict(rate=number(0x17E + 2 * n, 2), gear=gear))
    return dict(values=values, points=points, xmp=bool(data[2]))


def _tiger_lake():
    with _CPU.open(encoding="ascii", errors="replace") as file:
        cpu = dict(
            line.split(":", 1)
            for line in file.read(4096).split("\n\n", 1)[0].splitlines()
            if ":" in line
        )
    cpu = {k.strip(): v.strip() for k, v in cpu.items()}
    return (cpu.get("vendor_id"), cpu.get("cpu family"), cpu.get("model")) == (
        "GenuineIntel",
        "6",
        "141",
    )


def read(info, sku, board):
    """设备信息缺失、访问失败和布局不匹配分别报告，不将它们视为零值。"""
    identity = (info.get("vendor"), info.get("product"), sku, board)
    version = (info.get("bios"), info.get("date"))
    if not all(identity[:2]):
        return dict(status="unavailable", message=read_message("无法读取整机型号。"))
    if identity[:2] != _BOARD[:2]:
        return dict(status="unsupported", message=read_message("暂不支持读取此机型的 BIOS 内存设置。"))
    if not all((*identity, *version)):
        return dict(status="unavailable", message=read_message("主板或 BIOS 版本信息不完整。"))
    if identity != _BOARD or version not in _BIOS:
        return dict(status="unverified", message=read_message("尚未核实此主板或 BIOS 版本的内存设置。"))
    try:
        if not _tiger_lake():
            return dict(status="unverified", message=read_message("处理器与内存设置表不匹配。"))
        for name in STORES:
            if name != "SaSetup":
                _variable(name)
        data, protected = _variable("SaSetup")
        return dict(status="matched", protected=protected, **decode(data))
    except ValueError as exc:
        return dict(status="unverified", message=str(exc))
    except FileNotFoundError:
        return dict(status="unavailable", message=read_message("缺少必要的 EFI 变量。"))
    except PermissionError:
        return dict(status="unavailable", message=read_message("系统服务没有读取 EFI 变量的权限。"))
    except OSError:
        return dict(status="unavailable", message=read_message("无法读取内存设置，请重试。"))


# 手动时序取 BIOS 帮助与 Intel Tiger Lake 内存配置范围的交集。
# https://github.com/intel/FSP/blob/master/TigerLakeFspBinPkg/Client/Include/FspmUpd.h
_LIMITS = {
    "tcl": range(32),
    "tcwl": range(21),
    "tfaw": range(64),
    "tras": range(65),
    "trrd": range(16),
    "trtp": (0, 5, 6, 7, 8, 9, 10, 12),
    "twr": (0, 5, 6, 7, 8, 10, 12, 14, 16, 18, 20, 24),
}


def multiplier_rate(ref, ratio):
    """Dell 1.29.0 的 133 MHz 选项使用 400/3 MHz。按速率表取整。"""
    return (400 * ratio + 1) // 3 if ref == 0 else 100 * ratio


def rate_summary(values):
    if values["profile"] != 1:
        return tr("速率由所选内存配置决定。", "The selected memory profile sets the speed.")
    if not values["ratio"]:
        return tr(
            "倍率为自动时，速率上限只限制最高速率。",
            "With an automatic multiplier, the limit sets only the maximum speed.",
        )
    ref, ratio = values["ref"], values["ratio"]
    clock = "133⅓" if ref == 0 else "100"
    return tr("目标速率 {} MT/s（{} MHz × {}）。", "Target speed {} MT/s ({} MHz × {}).").format(
        multiplier_rate(ref, ratio), clock, ratio
    )


def rate_difference(values, modules):
    """比较 BIOS 保存的倍率与本次启动时所有已装内存条的配置速率。"""
    if values["profile"] != 1 or values["ratio"] <= 0 or len(modules) < 2:
        return ""
    reported = modules[0].get("mt")
    if type(reported) is not int or reported <= 0:
        return ""
    if any(type(m.get("mt")) is not int or m["mt"] != reported for m in modules[1:]):
        return ""
    target = multiplier_rate(values["ref"], values["ratio"])
    if target == reported:
        return ""
    message = tr(
        "按 BIOS 保存的倍率推算，目标速率为 {} MT/s，本次启动报告的配置速率为 {} MT/s。",
        "The saved BIOS multiplier gives a target of {} MT/s. "
        "The system reported {} MT/s on this boot.",
    ).format(target, reported)
    if (
        target == 3200
        and reported == 2933
        and values["sagv"] == 0
        and values.get("gear") == 1
        and values["rate"] in (0, 3200)
        and all(
            m.get("type") == "DDR4" and type(m.get("rated_mt")) is int and m["rated_mt"] >= 3200
            for m in modules
        )
    ):
        message += tr(
            "Intel 的动态调频表列出 DDR4-2933 配 Gear 1、DDR4-3200 配 Gear 2。"
            "手动选择 DDR4-3200 和 Gear 1 后，请在重启时核对配置速率。",
            " Intel’s dynamic frequency table lists DDR4-2933 with Gear 1 and DDR4-3200 with Gear 2. "
            "If you set DDR4-3200 with Gear 1 manually, check the configured speed after restarting.",
        )
    return message


def choices(snapshot, modules, values):
    """根据内存配置和内存条额定速率计算草稿的可选值。"""
    available = {"profile": (0, 1, 2, 3) if snapshot["xmp"] else (0, 1), "ref": (0, 1)}
    if not values["sagv"]:
        available["gear"] = (0, 1, 2)
    limit = min((m.get("rated_mt") or 3200 for m in modules), default=3200)
    available["rate"] = tuple(n for n in RATES[values["ref"]] if n <= limit)
    if values["profile"] == 1:
        for key in MANUAL:
            available[key] = _LIMITS.get(key, FIELDS[key].values)
        # SaSetup 的倍率字段范围为 0 至 84。导出范围按参考时钟和内存条额定速率计算。
        available["ratio"] = (
            0,
            *(
                n
                for n in FIELDS["ratio"].values
                if n >= 4 and multiplier_rate(values["ref"], n) <= min(limit, 3200)
            ),
        )
    return available


def validate_draft(snapshot, modules, changes):
    if not snapshot or snapshot.get("status", "matched") != "matched" or not snapshot.get("values"):
        raise ValueError(tr("无法读取内存设置。", "Memory settings are unavailable."))
    if type(changes) is not dict or any(type(v) is not int for v in changes.values()):
        raise ValueError(tr("草稿中的设置必须是整数。", "Draft values must be integers."))
    current = snapshot["values"]
    if changes.keys() - current.keys() or changes.get("ref", current["ref"]) not in RATES:
        raise ValueError(
            tr("草稿与当前内存设置不匹配。", "The draft does not match the current memory settings.")
        )
    values = current | changes
    allowed = choices(snapshot, modules, values)
    for key, value in changes.items():
        if value not in allowed.get(key, ()):
            raise ValueError(
                tr("当前配置不支持此选项（{}）。", "This option is unavailable for {}.").format(
                    FIELDS[key].title
                )
            )
    if values["rate"] not in RATES[values["ref"]]:
        raise ValueError(
            tr(
                "请根据参考时钟选择速率上限。",
                "Choose a data rate limit that matches the reference clock.",
            )
        )
    patch = {key: value for key, value in changes.items() if value != current[key]}
    if values["profile"] == 1 and patch.keys() & {"ref", "rate", "ratio", "profile"}:
        if values["ratio"] not in allowed["ratio"]:
            raise ValueError(
                tr(
                    "请根据参考时钟和内存条额定速率选择倍率。",
                    "Choose a multiplier that fits the reference clock and rated speed.",
                )
            )
        if values["rate"] and multiplier_rate(values["ref"], values["ratio"]) > values["rate"]:
            raise ValueError(
                tr(
                    "目标速率超过速率上限。请降低倍率或调整速率上限。",
                    "The target speed exceeds the limit. Lower the multiplier or change the limit.",
                )
            )
    return patch
