# SPDX-License-Identifier: GPL-3.0-only
"""Dell G15 5511 AWCC, keyboard backlight and volatile AlienFX controls.

References for this implementation:
Linux alienware-wmi (GPL-2.0-or-later)
https://docs.kernel.org/admin-guide/laptops/alienware-wmi.html
Dell G15 zone IDs and AW-ELC v4 report sequences (GPL-3.0-or-later)
https://github.com/Zeecka/alienfx-leds/blob/main/data/models/dell-g15-5511.json
https://github.com/Zeecka/alienfx-leds/blob/main/src/alienfix/protocol.py
G15 platform 0x0E03, action format and completion status:
https://github.com/CalcProgrammer1/OpenRGB/tree/master/Controllers/AlienwareController
https://github.com/T-Troll/alienfx-tools/tree/master/AlienRGB-SDK
G15 5511 compatibility and ELC commands (GPL-3.0)
https://github.com/cemkaya-mpi/Dell-G-Series-Controller

Only the current animation slot is used. RGB state denotes the last complete
program acknowledged by the controller for the current boot and USB device instance.
The controller does not report live colors or changes by other software.
"""

import fcntl
import json
import os
import re
import stat
import struct
import tempfile
import threading
import time
from copy import deepcopy
from dataclasses import dataclass
from pathlib import Path

from i18n import is_english, tr

NAMES = {
    "dell_profile": tr("风扇控制策略", "Fan mode"),
    "dell_thermal": tr("机身温控策略", "Cooling mode"),
    "dell_fan_cpu": tr("处理器风扇增量", "Processor fan boost"),
    "dell_fan_gpu": tr("显卡风扇增量", "Graphics fan boost"),
    "dell_brightness": tr("键盘背光", "Keyboard backlight"),
    "dell_timeout": tr("背光超时", "Backlight timeout"),
    "dell_trigger_keyboard": tr("键盘唤醒背光", "Wake on key press"),
    "dell_trigger_touchpad": tr("触控板唤醒背光", "Wake on touchpad use"),
    "dell_rgb": tr("AlienFX 四区灯效", "Four-zone lighting"),
}
FIELDS = frozenset(NAMES)
PROFILES = {
    "cool": tr("清凉", "Cool"),
    "quiet": tr("安静", "Quiet"),
    "balanced": tr("均衡", "Balanced"),
    "balanced-performance": tr("均衡性能", "Balanced performance"),
    "performance": tr("G 模式", "G mode"),
    "custom": tr("自定义", "Custom"),
}
PROFILE_THERMAL = {
    "cool": "cool",
    "quiet": "quiet",
    "balanced": "balanced",
    "balanced-performance": "performance",
    "performance": "performance",
    "custom": "balanced",
}
THERMAL = {
    "cool": tr("清凉", "Cool"),
    "quiet": tr("安静", "Quiet"),
    "balanced": tr("优化", "Optimized"),
    "performance": tr("高性能", "Performance"),
}
TIMEOUTS = {5: "5s", 10: "10s", 15: "15s", 30: "30s", 60: "1m", 300: "5m", 900: "15m"}
EFFECTS = {
    "static": tr("常亮", "Steady"),
    "pulse": tr("呼吸", "Pulse"),
    "morph": tr("渐变", "Fade"),
    "spectrum": tr("光谱循环", "Color cycle"),
    "wave": tr("波浪", "Wave"),
    "flash": tr("闪烁", "Flash"),
    "off": tr("关闭", "Off"),
}
_RGB = "dell_rgb"
_PROFILES = ("dell_thermal", "dell_profile")
_FANS = ("dell_fan_cpu", "dell_fan_gpu")
_TRIGGERS = ("dell_trigger_keyboard", "dell_trigger_touchpad")
_LED = Path("/sys/class/leds/dell::kbd_backlight")
_AC = Path("/sys/class/power_supply/AC/online")
_CACHE = Path("/var/lib/corepilot/dell_rgb.json")
_LOCK = threading.RLock()
_DESC = bytes.fromhex("0600ff0901a101150026ff00750895210901810009019100c0")
_RAINBOW = ("#ff1840", "#ff9d00", "#42ed66", "#00ccff", "#4850ff", "#d034ff")


def coupled(data, patch):
    if not data.get("dell_linked"):
        return patch
    result = patch.copy()
    if "dell_profile" in patch and "dell_thermal" not in patch:
        result["dell_thermal"] = PROFILE_THERMAL[patch["dell_profile"]]
    if "dell_thermal" in patch and "dell_profile" not in patch:
        mode = patch["dell_thermal"]
        if PROFILE_THERMAL.get(data.get("dell_profile")) != mode:
            result["dell_profile"] = "balanced-performance" if mode == "performance" else mode
    return result


def describe(key, value):
    if key == "dell_profile":
        return PROFILES.get(value, str(value))
    if key == "dell_thermal":
        return THERMAL.get(value, str(value))
    if key in _TRIGGERS:
        return tr("开启", "On") if value else tr("关闭", "Off")
    if key == "dell_brightness":
        return (tr("关闭", "Off"), tr("低亮度", "Low"), tr("高亮度", "High"))[value]
    if key == "dell_timeout":
        return (
            (f"{value // 60} min" if is_english() else f"{value // 60} 分钟")
            if value >= 60
            else (f"{value} s" if is_english() else f"{value} 秒")
        )
    if key == _RGB:
        return " / ".join(EFFECTS[z["effect"]] for z in value["zones"]) + f" · {value['brightness']}%"
    return str(value)


def _integer(value, low, high):
    return type(value) is int and low <= value <= high


def _validate_rgb(rgb):
    if (
        type(rgb) is not dict
        or rgb.keys() != {"brightness", "zones"}
        or not _integer(rgb["brightness"], 0, 100)
        or type(rgb["zones"]) is not list
        or len(rgb["zones"]) != 4
    ):
        raise ValueError(
            tr(
                "请指定四个灯区和 0 至 100 的灯效亮度",
                "Set all four zones and a brightness from 0 to 100",
            )
        )
    for zone in rgb["zones"]:
        if (
            type(zone) is not dict
            or zone.keys() != {"effect", "duration", "color", "color2"}
            or type(zone["effect"]) is not str
            or zone["effect"] not in EFFECTS
            or not _integer(zone["duration"], 150, 10000)
            or any(
                type(zone[k]) is not str or not re.fullmatch(r"#[0-9a-fA-F]{6}", zone[k])
                for k in ("color", "color2")
            )
        ):
            raise ValueError(
                tr(
                    "灯区需要支持的效果、两种 #RRGGBB 颜色和 150 至 10000 毫秒时长",
                    "Choose an effect, two colors in #RRGGBB format and a duration from 150 to 10000 milliseconds",
                )
            )


def validate(patch):
    """Validate only the Dell fields submitted by the service."""
    if type(patch) is not dict or patch.keys() - FIELDS:
        raise ValueError(tr("Dell 设置字段无效", "Invalid Dell setting"))
    for key, value in patch.items():
        if key == _RGB:
            _validate_rgb(value)
            continue
        if key in _PROFILES:
            valid = type(value) is str and value in (PROFILES if key == "dell_profile" else THERMAL)
        elif key in _FANS:
            valid = _integer(value, 0, 255)
        elif key in _TRIGGERS:
            valid = type(value) is bool
        elif key == "dell_brightness":
            valid = _integer(value, 0, 2)
        else:
            valid = type(value) is int and value in TIMEOUTS
        if not valid:
            raise ValueError(
                (f"Invalid value for {NAMES[key]}" if is_english() else f"{NAMES[key]}的设置值无效")
            )


def _read(path):
    return path.read_text(encoding="utf-8").strip()


def _write(path, value):
    payload = (value + "\n").encode("ascii")
    fd = os.open(path, os.O_WRONLY | os.O_NOFOLLOW)
    try:
        if os.write(fd, payload) != len(payload):
            raise OSError(
                (f"Could not finish writing {path.name}" if is_english() else f"{path.name} 写入不完整")
            )
    finally:
        os.close(fd)


def _supported():
    dmi = Path("/sys/class/dmi/id")
    return _read(dmi / "sys_vendor") == "Dell Inc." and _read(dmi / "product_name") == "Dell G15 5511"


def _named(root, pattern, name):
    found = []
    for p in root.iterdir():
        if re.fullmatch(pattern, p.name):
            try:
                if _read(p / "name") == name:
                    found.append(p)
            except OSError:
                continue
    if len(found) != 1:
        raise OSError(
            (f"Cannot identify a unique {name} device" if is_english() else f"无法唯一确定 {name} 设备")
        )
    return found[0]


def _discover():
    """Return only kernel-owned bindings, never any path supplied by a client."""
    paths = {}
    meta = {}
    errors = []
    for key, name, options in (
        ("dell_profile", "alienware-wmi", PROFILES),
        ("dell_thermal", "dell-pc", THERMAL),
    ):
        try:
            p = _named(Path("/sys/class/platform-profile"), r"platform-profile-[0-9]+", name)
            choices = _read(p / "choices").split()
            meta[key + "_choices"] = [k for k in options if k in choices]
            paths[key] = p / "profile"
        except OSError as e:
            errors.append(str(e))
    try:
        hw = _named(Path("/sys/class/hwmon"), r"hwmon[0-9]+", "alienware_wmi")
        for index in (1, 2):
            fan = hw / f"fan{index}_label"
            role = {"CPU Fan": "cpu", "GPU Fan": "gpu"}.get(_read(fan))
            if not role:
                continue
            key = "dell_fan_" + role
            if key in paths:
                raise OSError(tr("风扇名称重复", "Duplicate fan name"))
            paths[key] = hw / f"fan{index}_boost"
            for suffix, field in (("input", "rpm"), ("max", "max")):
                try:
                    meta[key + "_" + field] = int(_read(hw / f"fan{index}_{suffix}"))
                except (OSError, ValueError):
                    pass
            try:
                sensor = _read(hw / f"temp{index}_label").lower()
                if sensor in ("cpu", "gpu"):
                    meta["dell_temp_" + sensor] = int(_read(hw / f"temp{index}_input")) / 1000
            except (OSError, ValueError):
                pass
    except OSError as e:
        errors.append(str(e))
    try:
        maximum = int(_read(_LED / "max_brightness"))
        if 1 <= maximum <= 2:
            meta["dell_brightness_max"] = maximum
            paths["dell_brightness"] = _LED / "brightness"
        paths["dell_timeout"] = _LED / "stop_timeout"
        for key in _TRIGGERS:
            paths[key] = _LED / "start_triggers"
    except (OSError, ValueError) as e:
        errors.append(str(e))
    return paths, meta, errors


def _get(key, path):
    raw = _read(path)
    if key in _TRIGGERS:
        trigger = key.removeprefix("dell_trigger_")
        flags = raw.split()
        if ("+" + trigger in flags) == ("-" + trigger in flags):
            raise ValueError(
                (
                    f"Cannot read the {trigger} setting"
                    if is_english()
                    else f"无法读取 {trigger} 触发状态"
                )
            )
        return "+" + trigger in flags
    if key == "dell_timeout":
        match = re.fullmatch(r"([0-9]+)([smhd])", raw)
        if not match:
            raise ValueError(tr("无法读取背光超时", "Cannot read the backlight timeout"))
        return int(match[1]) * {"s": 1, "m": 60, "h": 3600, "d": 86400}[match[2]]
    return raw if key in _PROFILES else int(raw)


def _put(key, path, value):
    if key in _TRIGGERS:
        text = ("+" if value else "-") + key.removeprefix("dell_trigger_")
    elif key == "dell_timeout":
        text = TIMEOUTS[value]
    else:
        text = str(value)
    _write(path, text)
    # The LED class and embedded controller may process writes asynchronously.
    for delay in (0, 0.015, 0.03, 0.06, 0.12, 0.18, 0.25):
        if delay:
            time.sleep(delay)
        actual = _get(key, path)
        if actual == value:
            return
    raise RuntimeError(
        (
            f"{NAMES[key]} expected {value}, found {actual}"
            if is_english()
            else f"{NAMES[key]}回读不符，预期 {value}，实际 {actual}"
        )
    )


def _check_value(key, value, meta):
    validate({key: value})
    if key in _PROFILES and value not in meta.get(key + "_choices", ()):
        raise ValueError(
            (
                f"{NAMES[key]} does not support {value} on this device"
                if is_english()
                else f"本机不支持 {NAMES[key]} 的选项 {value}"
            )
        )
    if key == "dell_brightness" and value > meta["dell_brightness_max"]:
        raise ValueError(tr("背光亮度超出设备范围", "Backlight brightness is out of range"))


@dataclass(frozen=True)
class _Controller:
    node: Path
    device: str
    identity: str


def _controller():
    matches = []
    for entry in Path("/sys/class/hidraw").glob("hidraw*"):
        if not re.fullmatch(r"hidraw[0-9]+", entry.name):
            continue
        device = entry / "device"
        try:
            hid = device.resolve(strict=True).name
            if not re.fullmatch(r"0003:187C:0550\.[0-9A-Fa-f]+", hid):
                continue
            if (device / "report_descriptor").read_bytes() != _DESC:
                continue
            boot = _read(Path("/proc/sys/kernel/random/boot_id"))
            matches.append(
                _Controller(Path("/dev") / entry.name, _read(entry / "dev"), boot + "/" + hid)
            )
        except OSError:
            continue
    if len(matches) > 1:
        raise RuntimeError(tr("检测到多个 AlienFX 控制器", "Multiple AlienFX controllers found"))
    return matches[0] if matches else None


# Linux hidraw includes the unnumbered report ID in the transfer length.
_REPORT_SIZE = 34
_SET_OUTPUT = 0xC022480B
_GET_INPUT = 0xC022480A
_PLATFORM = 0x0E03
_ZONES = (0, 1, 2, 3)  # Left, middle, right, numeric keypad.
_RGB_PROTOCOL = "aw-elc-ffff-v1"


def _report(op, *data):
    return bytes((0, 3, op, *data)).ljust(_REPORT_SIZE, b"\0")


def _reports(rgb):
    """Program a volatile four-zone animation, then set the hardware dimmer."""
    _validate_rgb(rgb)
    yield _report(0x21, 0, 1, 0xFF, 0xFF)
    palette = [zone["color"] for zone in rgb["zones"]]
    if len({color.lower() for color in palette}) == 1:
        palette[1:] = ["#000000"] * 3
    for index, zone in zip(_ZONES, rgb["zones"], strict=True):
        name = zone["effect"]
        colors = [zone["color"]]
        kind = 2
        ms = zone["duration"]
        if name in ("static", "off"):
            kind = 0
            ms = 2000
            if name == "off":
                colors = ["#000000"]
        elif name == "pulse":
            ms //= 2
            colors.append("#000000")
        elif name == "flash":
            kind = 1
        elif name == "morph":
            colors.append(zone["color2"])
        elif name == "spectrum":
            colors = _RAINBOW
        elif name == "wave":
            colors = [palette[(index - step) % 4] for step in range(4)]
        tempo = 250 if kind == 0 else min(250, max(15, round(ms / 10)))
        yield _report(0x23, 1, 0, 1, index)
        for start in range(0, len(colors), 3):
            data = bytearray()
            for color in colors[start : start + 3]:
                data.extend(struct.pack(">BHH", kind, ms, tempo))
                data.extend(bytes.fromhex(color[1:]))
            yield _report(0x24, *data)
    yield _report(0x21, 0, 3, 0xFF, 0xFF)
    yield _report(0x26, 100 - rgb["brightness"], 0, len(_ZONES), *_ZONES)


def _exchange(fd, packet):
    """Read the latest response via GET_REPORT. Never append an action twice."""
    op = packet[2]
    finish = op == 0x21 and packet[4] == 3
    # G15 firmware 1.1.7 echoes the complete animation selector (including
    # the volatile slot). Other revisions return a zero completion code.
    header = 4 if op == 0x20 else 3
    command = packet[2 : 5 if op == 0x21 else header].hex(" ")
    try:
        count = fcntl.ioctl(fd, _SET_OUTPUT, bytearray(packet), True)
        if count != _REPORT_SIZE:
            raise OSError(
                (
                    f"Only {count} of {_REPORT_SIZE} bytes sent"
                    if is_english()
                    else f"只发送了 {count}/{_REPORT_SIZE} 字节"
                )
            )
        for delay in (0.12, 0.2, 0.3, 0.4) if finish else (0.065, 0.065, 0.1):
            time.sleep(delay)
            reply = bytearray(_REPORT_SIZE)
            count = fcntl.ioctl(fd, _GET_INPUT, reply, True)
            if count != _REPORT_SIZE or reply[:header] != packet[:header]:
                continue
            if op == 0x21 and reply == packet and packet[5:7] == b"\xff\xff":
                return bytes(reply)
            if op in (0x23, 0x24, 0x26) and reply == packet:
                continue
            if finish and reply[5]:
                continue
            return bytes(reply)
    except OSError as exc:
        raise OSError(
            (
                f"AlienFX command {command} failed. {exc}. Try again."
                if is_english()
                else f"AlienFX 命令 {command} 通信失败，{exc}。请重试。"
            )
        ) from exc
    if finish and count == _REPORT_SIZE and reply[:header] == packet[:header]:
        raise RuntimeError(
            (
                f"AlienFX playback was not confirmed (0x{reply[5]:02X}). Try again."
                if is_english()
                else f"AlienFX 播放未确认，状态码 0x{reply[5]:02X}，请重试。"
            )
        )
    raise RuntimeError(
        (
            f"Invalid response to AlienFX command {command}. Received {count} bytes starting with {reply[:10].hex(' ')}. Try again."
            if is_english()
            else f"AlienFX 命令 {command} 应答无效，收到 {count} 字节，开头为 {reply[:10].hex(' ')}。请重试。"
        )
    )


def _check_platform(fd):
    # G15 5511 reports 16 positions, of which only IDs 0 through 3 drive the keyboard.
    info = _exchange(fd, _report(0x20, 2))
    platform = int.from_bytes(info[4:6], "big")
    if platform != _PLATFORM:
        raise RuntimeError(
            (
                f"AlienFX platform 0x{platform:04X} does not match the Dell G15 5511"
                if is_english()
                else f"AlienFX 平台编号 0x{platform:04X} 与 Dell G15 5511 不符"
            )
        )


class _NotSent(RuntimeError):
    """The transaction stopped before the first lighting command."""


def _open_controller(device):
    fd = os.open(device.node, os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        st = os.fstat(fd)
        if (
            not stat.S_ISCHR(st.st_mode)
            or f"{os.major(st.st_rdev)}:{os.minor(st.st_rdev)}" != device.device
        ):
            raise RuntimeError(tr("AlienFX 设备编号已改变", "AlienFX device number changed"))
        # HIDIOCGRAWINFO, HIDIOCGRDESCSIZE, HIDIOCGRDESC on Linux x86-64.
        info = fcntl.ioctl(fd, 0x80084803, bytes(8))
        if struct.unpack("=IHH", info) != (3, 0x187C, 0x0550):
            raise RuntimeError(tr("AlienFX USB 标识不符", "AlienFX device identifier does not match"))
        if struct.unpack("=I", fcntl.ioctl(fd, 0x80044801, bytes(4)))[0] != len(_DESC):
            raise RuntimeError(tr("AlienFX 描述符长度不符", "Unexpected AlienFX descriptor length"))
        descriptor = bytearray(4100)
        struct.pack_into("=I", descriptor, 0, len(_DESC))
        fcntl.ioctl(fd, 0x90044802, descriptor, True)
        if descriptor[4 : 4 + len(_DESC)] != _DESC or _controller() != device:
            raise RuntimeError(tr("AlienFX 设备已改变", "AlienFX device changed"))
        _check_platform(fd)
        return fd
    except BaseException:
        os.close(fd)
        raise


def _send(device, rgb):
    try:
        path = _LED / "brightness"
        level = _get("dell_brightness", path)
        if level not in (1, 2):
            raise RuntimeError(tr("请先开启键盘背光", "Turn on the keyboard backlight first"))
        # The EC retains the selected level through its idle timeout. Reassert
        # that level to wake the lighting processor without changing the timeout.
        _put("dell_brightness", path, level)
        time.sleep(0.35)
        fd = _open_controller(device)
    except (RuntimeError, OSError) as exc:
        raise _NotSent(
            (
                f"Cannot connect to the AlienFX controller. {exc}. Reload devices and try again."
                if is_english()
                else f"无法连接 AlienFX 控制器，{exc}。请重新读取设备后重试。"
            )
        ) from exc
    try:
        _exchange(fd, _report(0x21, 0, 4, 0xFF, 0xFF))
        for packet in _reports(rgb):
            _exchange(fd, packet)
        status = _exchange(fd, _report(0x20, 1))
        if status[4]:
            raise RuntimeError(
                (
                    f"AlienFX controller is not ready (0x{status[4]:02X})"
                    if is_english()
                    else f"AlienFX 控制器尚未就绪，状态 0x{status[4]:02X}"
                )
            )
        if _get("dell_brightness", path) != level:
            raise RuntimeError(
                tr("键盘背光档位已改变，请重新读取", "Backlight level changed. Reload the settings.")
            )
        if _controller() != device:
            raise RuntimeError(
                tr(
                    "AlienFX 设备已断开，请重新读取后重试",
                    "AlienFX device disconnected. Reload devices and try again.",
                )
            )
    finally:
        os.close(fd)


def _load_rgb(device):
    try:
        fd = os.open(_CACHE, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    except PermissionError:
        if os.geteuid() != 0:
            return None
        raise
    with os.fdopen(fd, "rb") as stream:
        st = os.fstat(stream.fileno())
        if (
            not stat.S_ISREG(st.st_mode)
            or st.st_uid != os.geteuid()
            or st.st_mode & 0o077
            or st.st_size > 4096
        ):
            raise ValueError(
                tr(
                    "灯效记录文件的权限或大小无效",
                    "Invalid permissions or file size for lighting settings",
                )
            )
        try:
            data = json.loads(stream.read(4097))
            if (
                type(data) is not dict
                or data.get("device") != device.identity
                or data.get("protocol") != _RGB_PROTOCOL
            ):
                return None
            rgb = data.get("rgb")
            if rgb is not None:
                _validate_rgb(rgb)
            return rgb
        except (ValueError, RecursionError):
            return None


def _store_rgb(device, rgb):
    # The service owns StateDirectory=corepilot. The client supplies no paths.
    directory = _CACHE.parent
    st = directory.lstat()
    if not stat.S_ISDIR(st.st_mode) or st.st_uid != os.geteuid() or st.st_mode & 0o022:
        raise PermissionError(
            tr("CorePilot 服务状态目录权限无效", "Invalid permissions on the CorePilot service folder")
        )
    fd, name = tempfile.mkstemp(prefix=".dell_rgb-", dir=directory)
    try:
        with os.fdopen(fd, "w", encoding="ascii") as stream:
            json.dump(
                {"device": device.identity, "protocol": _RGB_PROTOCOL, "rgb": rgb},
                stream,
                allow_nan=False,
            )
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(name, _CACHE)
    finally:
        Path(name).unlink(missing_ok=True)


def _set_rgb(device, rgb, previous):
    # A partial transfer or a service crash must leave the color state unknown.
    _store_rgb(device, None)
    try:
        _send(device, rgb)
        _store_rgb(device, rgb)
    except _NotSent:
        if previous is not None:
            _store_rgb(device, previous)
        raise
    except BaseException as error:
        if previous is not None:
            try:
                _send(device, previous)
                _store_rgb(device, previous)
            except Exception as restore:
                raise RuntimeError(
                    (
                        f"Lighting change failed. {error}. Could not restore the previous effect. {restore}"
                        if is_english()
                        else f"灯效调整失败，{error}。恢复灯效失败，{restore}"
                    )
                ) from error
        raise


def initialize_rgb(rgb, *, confirmed=False):
    """Confirm the initial program or resend the exact recorded program."""
    if confirmed is not True:
        raise ValueError(tr("首次设置灯效需要单独确认", "Confirm the initial effect separately"))
    _validate_rgb(rgb)
    with _LOCK:
        if not _supported():
            raise RuntimeError(tr("只支持 Dell G15 5511", "Only available on the Dell G15 5511"))
        device = _controller()
        if device is None:
            raise RuntimeError(tr("没有可用的 AlienFX 控制器", "No AlienFX controller available"))
        previous = _load_rgb(device)
        if previous is not None and previous != rgb:
            raise RuntimeError(
                tr(
                    "灯效已有记录，请重新读取并通过常规设置应用",
                    "Lighting settings already exist. Reload and apply your changes.",
                )
            )
        _set_rgb(device, deepcopy(rgb), previous)


def read_settings():
    """Return flat Dell settings. Unavailable or invalid values are omitted."""
    warnings = []
    result = {
        "dell_warnings": warnings,
        "dell_rgb_available": False,
        "dell_rgb_known": False,
        "dell_locked": [],
    }
    with _LOCK:
        try:
            if not _supported():
                warnings.append(tr("本模块仅支持 Dell G15 5511", "Only available on the Dell G15 5511"))
                return result
            paths, meta, issues = _discover()
            warnings.extend(issues)
            result.update(meta)
            for key, path in paths.items():
                try:
                    value = _get(key, path)
                    _check_value(key, value, meta)
                    result[key] = value
                except (OSError, ValueError) as e:
                    warnings.append(
                        (
                            f"Could not read {NAMES[key]}. {e}"
                            if is_english()
                            else f"{NAMES[key]}读取失败，{e}"
                        )
                    )
            if "dell_profile" in result and "dell_thermal" in result:
                result["dell_linked"] = True
            if "dell_profile" in result:
                result["dell_gmode"] = result["dell_profile"] == "performance"
            if any(k not in result for k in _FANS):
                result["dell_locked"].extend(k for k in _PROFILES if k in result)
            device = _controller()
            if device is not None:
                result["dell_rgb_available"] = True
                if result.get("dell_brightness") == 0:
                    warnings.append(
                        tr(
                            "系统键盘背光当前为零，若灯效不可见，请调高背光亮度。",
                            "Backlight is off. Increase brightness to see the effects.",
                        )
                    )
                rgb = _load_rgb(device)
                if rgb is not None:
                    result[_RGB] = rgb
                    result["dell_rgb_known"] = True
        except (OSError, RuntimeError, ValueError) as e:
            warnings.append(str(e))
    return result


def _plan(patch):
    paths, meta, _ = _discover()
    requested = patch.keys() - {_RGB}
    needed = set(requested)
    if requested.intersection(_PROFILES):
        # The EC may reset both boost registers on a profile transition.
        needed.update(_FANS)
        needed.update(k for k in _PROFILES if k in paths)
    if requested.intersection(_TRIGGERS):
        needed.update(_TRIGGERS)
        needed.add("dell_brightness")
    if "dell_brightness" in requested:
        for key in _TRIGGERS:
            if key in paths:
                try:
                    _get(key, paths[key])
                except (FileNotFoundError, ValueError):
                    continue
                needed.add(key)
    if needed - paths.keys():
        raise RuntimeError(
            tr("缺少可恢复的设置 ", "Missing original settings for ")
            + "、".join(NAMES[k] for k in sorted(needed - paths.keys()))
        )
    power = _read(_AC) if "dell_timeout" in needed else None
    before = {}
    for key in sorted(needed):
        try:
            value = _get(key, paths[key])
            _check_value(key, value, meta)
        except (OSError, ValueError) as e:
            raise RuntimeError(
                (
                    f"Cannot read or restore {NAMES[key]}. {e}"
                    if is_english()
                    else f"无法读取或恢复{NAMES[key]}，{e}"
                )
            ) from e
        before[key] = value
        if key in requested:
            _check_value(key, patch[key], meta)
    target = before | {k: patch[k] for k in requested}
    if (
        requested.intersection(_TRIGGERS)
        and target["dell_brightness"]
        and not any(target[k] for k in _TRIGGERS)
    ):
        raise ValueError(
            tr(
                "请保留至少一种背光唤醒方式，需要关闭背光时可将亮度设为零",
                "Keep a way to wake the backlight or set brightness to zero to turn it off",
            )
        )
    return paths, before, target, power


def _order(values):
    # dell-laptop may ignore a disabled trigger while the keyboard is off.
    # Turn on the requested brightness first and turn it off last. Enable a
    # replacement trigger before removing the previous one.
    triggers = sorted((k for k in _TRIGGERS if k in values), key=lambda k: not values[k])
    if "dell_brightness" in values:
        triggers.insert(0 if values["dell_brightness"] else len(triggers), "dell_brightness")
    return [k for k in (*_PROFILES, *_FANS, "dell_timeout", *triggers) if k in values]


def _sync(paths, values, power, *, restore=False):
    errors = []
    thermal_written = False
    for key in _order(values):
        try:
            if key == "dell_timeout" and _read(_AC) != power:
                raise RuntimeError(
                    tr(
                        "供电方式已改变，停止调整背光超时",
                        "The power source changed. Backlight timeout was left unchanged.",
                    )
                )
            try:
                changed = _get(key, paths[key]) != values[key]
            except (OSError, ValueError):
                if not restore:
                    raise
                changed = True
            # The Dell and AWCC performance profiles share a display name.
            # Only the AWCC setter also updates Game Shift on a G15.
            if changed or (key == "dell_profile" and (thermal_written or values[key] == "performance")):
                if key == "dell_thermal":
                    thermal_written = True
                _put(key, paths[key], values[key])
        except Exception as e:
            if not restore:
                raise
            errors.append(f"{NAMES[key]} {e}")
    for key, value in values.items():
        try:
            actual = _get(key, paths[key])
            if actual != value:
                errors.append(
                    (
                        f"{NAMES[key]} expected {value}, found {actual}"
                        if is_english()
                        else f"{NAMES[key]}最终回读不符，预期 {value}，实际 {actual}"
                    )
                )
        except Exception as e:
            errors.append(f"{NAMES[key]} {e}")
    if errors:
        raise RuntimeError("，".join(errors))


def apply_settings(patch):
    """Apply a validated subset and restore profiles before boost on failure."""
    validate(patch)
    if not patch:
        return
    with _LOCK:
        if not _supported():
            raise RuntimeError(tr("只支持 Dell G15 5511", "Only available on the Dell G15 5511"))
        patch = deepcopy(patch)
        if _RGB in patch:
            device = _controller()
            old_rgb = _load_rgb(device) if device is not None else None
            if old_rgb is None:
                raise RuntimeError(
                    tr(
                        "首次灯效必须单独确认，不能随方案应用",
                        "Confirm the initial effect separately before using profiles",
                    )
                )
        paths, before, target, power = _plan(patch) if patch.keys() - {_RGB} else ({}, {}, {}, None)
        try:
            _sync(paths, target, power)
            if _RGB in patch:
                _set_rgb(device, patch[_RGB], old_rgb)
        except BaseException as e:
            try:
                _sync(paths, before, power, restore=True)
            except Exception as restore:
                raise RuntimeError(
                    (
                        f"Dell settings failed. {e}. Could not restore previous values. {restore}"
                        if is_english()
                        else f"Dell 设置失败，{e}，恢复失败，{restore}"
                    )
                ) from e
            raise
