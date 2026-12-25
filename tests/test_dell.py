# SPDX-License-Identifier: GPL-3.0-only
"""Simulated Dell sysfs and HID tests with no hardware access."""

import json
import os
import stat
import struct
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import dell


def program(effect="static"):
    return {
        "brightness": 100,
        "zones": [
            dict(effect=effect, duration=1000, color=c, color2="#00FFFF")
            for c in ("#FF0000", "#00FF00", "#0000FF", "#FF00FF")
        ],
    }


class DellTests(unittest.TestCase):
    def setUp(self):
        self.aw = Path("aw")
        self.pc = Path("pc")
        self.fan = Path("hw")
        self.led = dell._LED
        self.usb = dell._Controller(Path("/dev/hidraw2"), "244:2", "session/test")
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.cache = Path(self.folder.name) / "dell_rgb.json"
        self.files = {
            self.aw / "profile": "balanced",
            self.aw / "choices": " ".join(dell.PROFILES),
            self.pc / "profile": "balanced",
            self.pc / "choices": " ".join(dell.THERMAL),
            self.led / "max_brightness": "2",
            self.led / "brightness": "1",
            self.led / "stop_timeout": "1m",
            self.led / "start_triggers": "+keyboard +touchpad",
            dell._AC: "1",
        }
        for i, name in enumerate(("CPU", "GPU"), 1):
            self.files.update(
                {
                    self.fan / f"fan{i}_label": name + " Fan",
                    self.fan / f"fan{i}_boost": str(10 * i),
                    self.fan / f"fan{i}_input": str(i * 1800),
                    self.fan / f"fan{i}_max": "4700",
                    self.fan / f"temp{i}_label": name,
                    self.fan / f"temp{i}_input": str(60000 + i * 1000),
                }
            )
        self.log = []
        self.sent = []
        devices = {"alienware-wmi": self.aw, "dell-pc": self.pc, "alienware_wmi": self.fan}
        mocks = {
            "_CACHE": self.cache,
            "_supported": lambda: True,
            "_named": lambda root, pattern, name: devices[name],
            "_read": self.read,
            "_write": self.write,
            "_controller": lambda: self.usb,
            "_send": lambda device, rgb: self.sent.append(deepcopy(rgb)),
        }
        self.real_send = dell._send
        for name, mock in mocks.items():
            change = patch.object(dell, name, mock)
            change.start()
            self.addCleanup(change.stop)

    def read(self, path):
        if path not in self.files:
            raise FileNotFoundError(path.name)
        return self.files[path]

    def write(self, path, value):
        self.assertIn(path, self.files)
        self.log.append((path, value))
        if path.name == "profile":
            for i in (1, 2):
                self.files[self.fan / f"fan{i}_boost"] = "0"
        if path.name == "start_triggers":
            value = " ".join(value if s[1:] == value[1:] else s for s in self.files[path].split())
        self.files[path] = value

    def test_discovery_and_read_only(self):
        data = dell.read_settings()
        self.assertFalse(data["dell_warnings"])
        self.assertTrue(all(k.startswith("dell_") for k in data))
        self.assertFalse(data["dell_gmode"])
        self.assertEqual(data["dell_temp_cpu"], 61)
        self.assertEqual(data["dell_fan_gpu_rpm"], 3600)
        self.assertEqual(data["dell_timeout"], 60)
        self.assertTrue(data["dell_trigger_keyboard"])
        self.assertTrue(data["dell_rgb_available"])
        self.assertFalse(data["dell_rgb_known"])
        self.assertNotIn("dell_rgb", data)
        self.assertFalse(self.log or self.sent or self.cache.exists())

    def test_reject_unknown_and_wrong_types(self):
        for key, value in (
            ("dell_path", "/tmp"),
            ("dell_gmode", True),
            ("dell_thermal", "custom"),
            ("dell_profile", "performance\n"),
            ("dell_fan_cpu", 256),
            ("dell_fan_gpu", -1),
            ("dell_fan_cpu", True),
            ("dell_brightness", 3),
            ("dell_timeout", 60.0),
            ("dell_trigger_touchpad", 1),
            ("dell_rgb", {}),
        ):
            with self.subTest(key=key), self.assertRaises(ValueError):
                dell.apply_settings({key: value})
        with patch.object(dell, "_supported", return_value=False), self.assertRaises(RuntimeError):
            dell.apply_settings({"dell_profile": "performance"})
        self.assertFalse(self.log or self.sent)

    def test_profile_keeps_boost_and_reverts(self):
        before = self.files.copy()
        dell.apply_settings({"dell_profile": "performance"})
        self.assertTrue(dell.read_settings()["dell_gmode"])
        self.assertEqual(
            self.log,
            [
                (self.aw / "profile", "performance"),
                (self.fan / "fan1_boost", "10"),
                (self.fan / "fan2_boost", "20"),
            ],
        )
        dell.apply_settings({"dell_profile": "balanced"})
        self.assertEqual(self.files, before)
        self.log.clear()
        dell.apply_settings({"dell_profile": "balanced"})
        self.assertFalse(self.log)

    def test_awcc_game_shift_setter_runs_after_shared_thermal_label(self):
        def linked(path, value):
            self.write(path, value)
            if path == self.pc / "profile":
                self.files[self.aw / "profile"] = value

        with patch.object(dell, "_write", linked):
            for mode in ("performance", "balanced"):
                self.log.clear()
                dell.apply_settings({"dell_profile": mode, "dell_thermal": mode})
                self.assertEqual(
                    self.log[:2], [(self.pc / "profile", mode), (self.aw / "profile", mode)]
                )

    def test_profile_and_fan_rollback_order(self):
        before = self.files.copy()

        def fail(path, value):
            self.write(path, value)
            if path.name == "brightness" and value == "2":
                raise OSError("backlight")

        with patch.object(dell, "_write", fail), self.assertRaisesRegex(OSError, "backlight"):
            dell.apply_settings(
                dict(
                    dell_thermal="cool",
                    dell_profile="custom",
                    dell_fan_cpu=99,
                    dell_fan_gpu=255,
                    dell_brightness=2,
                )
            )
        self.assertEqual(self.files, before)
        self.assertEqual(
            [p.name for p, v in self.log[-5:]],
            ["profile", "profile", "fan1_boost", "fan2_boost", "brightness"],
        )

    def test_independent_patch_and_missing_fan(self):
        self.files[self.led / "stop_timeout"] = "23s"
        del self.files[self.fan / "fan1_boost"]
        data = dell.read_settings()
        dell.validate({k: data[k] for k in dell.FIELDS & data.keys()})
        self.assertNotIn("dell_timeout", data)
        self.assertIn("dell_profile", data["dell_locked"])
        dell.validate({"dell_fan_gpu": data["dell_fan_gpu"]})
        dell.apply_settings({"dell_fan_gpu": 255})
        with self.assertRaisesRegex(RuntimeError, "处理器风扇"):
            dell.apply_settings({"dell_profile": "performance"})
        self.assertEqual(self.log, [(self.fan / "fan2_boost", "255")])

    def test_timeout_triggers_and_brightness(self):
        before = self.files.copy()
        edit = dict(dell_timeout=900, dell_trigger_touchpad=False, dell_brightness=2)
        dell.apply_settings(edit)
        self.assertEqual(self.files[self.led / "stop_timeout"], "15m")
        self.assertEqual(self.files[self.led / "start_triggers"], "+keyboard -touchpad")
        dell.apply_settings(dict(dell_trigger_keyboard=False, dell_trigger_touchpad=True))
        self.assertEqual([v for p, v in self.log[-2:]], ["+touchpad", "-keyboard"])
        dell.apply_settings(dict(dell_trigger_keyboard=True, dell_timeout=60, dell_brightness=1))
        self.assertEqual(self.files, before)

    def test_ignored_write_restores_prior_changes(self):
        before = self.files.copy()

        def ignore(path, value):
            if path.name != "brightness":
                self.write(path, value)

        with patch.object(dell, "_write", ignore), self.assertRaisesRegex(RuntimeError, "回读"):
            dell.apply_settings(dict(dell_profile="performance", dell_brightness=2))
        self.assertEqual(self.files, before)

    def test_backlight_wake_before_disabling_trigger(self):
        self.files[self.led / "brightness"] = "0"
        before = self.files.copy()

        def driver(path, value):
            if (
                path.name == "start_triggers"
                and value.startswith("-")
                and self.files[self.led / "brightness"] == "0"
            ):
                return
            self.write(path, value)

        with patch.object(dell, "_write", driver):
            dell.apply_settings(dict(dell_brightness=2, dell_trigger_keyboard=False))
            dell.apply_settings(dict(dell_brightness=0, dell_trigger_keyboard=True))
        self.assertEqual([value for _, value in self.log], ["2", "-keyboard", "+keyboard", "0"])
        self.assertEqual(self.files, before)

    def test_restore_after_readback_error(self):
        path = self.fan / "fan1_boost"

        def read(item):
            if item == path and self.files[path] == "200":
                raise OSError("readback")
            return self.read(item)

        with patch.object(dell, "_read", read), self.assertRaisesRegex(OSError, "readback"):
            dell.apply_settings(dict(dell_fan_cpu=200))
        self.assertEqual(self.log, [(path, "200"), (path, "10")])

    def test_rgb_initialization_gate_and_cache(self):
        original = program()
        with self.assertRaisesRegex(RuntimeError, "首次"):
            dell.apply_settings(dict(dell_fan_cpu=22, dell_rgb=original))
        for confirmation in (False, 1, "yes"):
            with self.assertRaises(ValueError):
                dell.initialize_rgb(original, confirmed=confirmation)
        self.assertFalse(self.log or self.sent)
        dell.initialize_rgb(original, confirmed=True)
        self.assertEqual(self.cache.stat().st_mode & 0o777, 0o600)
        self.assertEqual(dell.read_settings()["dell_rgb"], original)
        other = program("morph")
        with self.assertRaises(RuntimeError):
            dell.initialize_rgb(other, confirmed=True)
        dell.apply_settings({"dell_rgb": other})
        dell.apply_settings({"dell_rgb": original})
        self.assertEqual(self.sent, [original, other, original])
        self.usb = dell._Controller(self.usb.node, self.usb.device, "different/session")
        self.assertNotIn("dell_rgb", dell.read_settings())

    def test_rgb_failure_restores_program_and_fans(self):
        previous = program()
        dell.initialize_rgb(previous, confirmed=True)
        before = self.files.copy()

        def fail(device, rgb):
            self.sent.append(rgb)
            if rgb != previous:
                raise OSError("partial transfer")

        with patch.object(dell, "_send", fail), self.assertRaisesRegex(OSError, "partial transfer"):
            dell.apply_settings(dict(dell_profile="custom", dell_fan_gpu=88, dell_rgb=program("pulse")))
        self.assertEqual(self.files, before)
        self.assertEqual(self.sent[-1], previous)
        self.assertEqual(dell.read_settings()["dell_rgb"], previous)
        with (
            patch.object(dell, "_send", side_effect=OSError("lost")),
            self.assertRaisesRegex(RuntimeError, "恢复"),
        ):
            dell.apply_settings({"dell_rgb": program("off")})
        self.assertNotIn("dell_rgb", dell.read_settings())

    def test_first_transfer_failure_unknown(self):
        with patch.object(dell, "_send", side_effect=OSError("lost")), self.assertRaises(OSError):
            dell.initialize_rgb(program(), confirmed=True)
        self.assertFalse(dell.read_settings()["dell_rgb_known"])

    def test_corrupt_rgb_cache_requires_initialization(self):
        dell.initialize_rgb(program(), confirmed=True)
        self.cache.write_bytes(b"{")
        data = dell.read_settings()
        self.assertNotIn("dell_rgb", data)
        self.assertFalse(data["dell_rgb_known"])
        with self.assertRaisesRegex(RuntimeError, "首次"):
            dell.apply_settings(dict(dell_rgb=program("morph"), dell_brightness=2))
        self.assertFalse(self.log)
        dell.initialize_rgb(program("wave"), confirmed=True)
        self.assertEqual(dell.read_settings()["dell_rgb"], program("wave"))

    def test_rgb_cache_write_fails_after_send(self):
        previous = program()
        dell.initialize_rgb(previous, confirmed=True)
        store = dell._store_rgb

        def fail(device, rgb):
            if rgb == program("off"):
                raise OSError("storage")
            store(device, rgb)

        with patch.object(dell, "_store_rgb", fail), self.assertRaisesRegex(OSError, "storage"):
            dell.apply_settings(dict(dell_rgb=program("off")))
        self.assertEqual(self.sent, [previous, program("off"), previous])
        self.assertEqual(dell.read_settings()["dell_rgb"], previous)

    def test_monochrome_wave_has_four_phases(self):
        rgb = program("wave")
        for zone in rgb["zones"]:
            zone["color"] = "#ff0000"
        actions = [p[3:] for p in dell._reports(rgb) if p[2] == 0x24]
        self.assertEqual(len(actions), 8)
        for index in range(4):
            frames = actions[index * 2][:24] + actions[index * 2 + 1][:8]
            self.assertEqual(list(frames[5::8]), [255 if i == index else 0 for i in range(4)])

    def test_rgb_format_and_reports(self):
        for effect in dell.EFFECTS:
            packets = list(dell._reports(program(effect)))
            self.assertTrue(all(len(p) == 34 and p[:2] == b"\x00\x03" for p in packets))
            self.assertTrue(all(p[2] in (0x21, 0x23, 0x24, 0x26) for p in packets))
            self.assertEqual(packets[0][:7], bytes.fromhex("00 03 21 00 01 ff ff"))
            self.assertEqual(packets[-2][:7], bytes.fromhex("00 03 21 00 03 ff ff"))
            self.assertEqual(packets[-1][:10], bytes.fromhex("00 03 26 00 00 04 00 01 02 03"))
            self.assertEqual([p[4] for p in packets if p[2] == 0x21], [1, 3])
            self.assertEqual([p[6] for p in packets if p[2] == 0x23], [0, 1, 2, 3])
        static = list(dell._reports(program()))
        self.assertEqual(static[1][:7], bytes.fromhex("00 03 23 01 00 01 00"))
        self.assertEqual(static[2][:11], bytes.fromhex("00 03 24 00 07 d0 00 fa ff 00 00"))
        self.assertEqual(static[8][8:11], bytes.fromhex("ff 00 ff"))
        pulse = list(dell._reports(program("pulse")))
        self.assertEqual(
            pulse[2][:19], bytes.fromhex("00 03 24 02 01 f4 00 32 ff 00 00 02 01 f4 00 32 00 00 00")
        )
        flash = list(dell._reports(program("flash")))
        self.assertEqual(flash[2][:11], bytes.fromhex("00 03 24 01 03 e8 00 64 ff 00 00"))
        morph = list(dell._reports(program("morph")))
        self.assertEqual(
            morph[2][3:19], bytes.fromhex("02 03 e8 00 64 ff 00 00 02 03 e8 00 64 00 ff ff")
        )
        self.assertEqual(list(dell._reports(program("off")))[2][8:11], bytes(3))
        for key, value in (("color", "#123"), ("effect", "reset"), ("duration", 1), ("zone", 5)):
            invalid = program()
            invalid["zones"][0][key] = value
            with self.assertRaises(ValueError):
                dell.initialize_rgb(invalid, confirmed=True)
        self.assertFalse(self.sent)

    def test_hardware_brightness_is_independent_of_color(self):
        for level in (0, 1, 25, 64, 99, 100):
            packets = list(dell._reports(dict(program(), brightness=level)))
            self.assertEqual(packets[-1][3], 100 - level)
            self.assertEqual(packets[2][8:11], bytes.fromhex("ff 00 00"))
        self.files[self.led / "brightness"] = "0"
        self.assertIn("背光", dell.read_settings()["dell_warnings"][0])
        self.assertFalse(self.log)

    def test_resend_program_and_reject_unconfirmed_cache(self):
        rgb = program()
        self.cache.write_text(json.dumps({"device": self.usb.identity, "rgb": rgb}))
        self.cache.chmod(0o600)
        self.assertFalse(dell.read_settings()["dell_rgb_known"])
        dell.initialize_rgb(rgb, confirmed=True)
        dell.initialize_rgb(rgb, confirmed=True)
        dell.apply_settings({"dell_rgb": rgb})
        self.assertEqual(self.sent, [rgb] * 3)
        with self.assertRaises(ValueError):
            dell.initialize_rgb(rgb, confirmed=False)

    def test_hid_identity_before_output(self):
        device = self.simulated_hid()
        with (
            patch.object(dell.fcntl, "ioctl", return_value=bytes(8)),
            self.assertRaisesRegex(RuntimeError, "USB"),
        ):
            self.real_send(self.usb, program())
        self.assertEqual(device.packets, [])
        device.platform = 0x1234
        with self.assertRaisesRegex(RuntimeError, "0x1234"):
            self.real_send(self.usb, program())
        self.assertEqual([p[2] for p in device.packets], [0x20])

    def simulated_hid(self):
        device = SimulatedHid()
        info = SimpleNamespace(st_mode=stat.S_IFCHR, st_rdev=os.makedev(244, 2))
        self.enterContext(patch.object(dell.os, "open", return_value=123))
        self.enterContext(patch.object(dell.os, "close"))
        self.enterContext(patch.object(dell.os, "fstat", return_value=info))
        self.enterContext(patch.object(dell.fcntl, "ioctl", side_effect=device.ioctl))
        self.enterContext(patch.object(dell.time, "sleep"))
        return device

    def test_full_hid_transfer(self):
        device = self.simulated_hid()
        self.real_send(self.usb, program("spectrum"))
        self.assertEqual(device.packets[0], bytes.fromhex("00 03 20 02") + bytes(30))
        self.assertEqual(device.packets[2:-1], list(dell._reports(program("spectrum"))))
        self.assertEqual(device.packets[-1], bytes.fromhex("00 03 20 01") + bytes(30))
        self.assertEqual(device.reads, len(device.packets))
        self.assertEqual(device.packets[1][:7], bytes.fromhex("00 03 21 00 04 ff ff"))
        self.assertEqual(self.log, [(self.led / "brightness", "1")])

    def test_dark_keyboard_stays_off(self):
        device = self.simulated_hid()
        self.files[self.led / "brightness"] = "0"
        with self.assertRaisesRegex(RuntimeError, "开启键盘背光"):
            self.real_send(self.usb, program())
        self.assertFalse(self.log)
        self.assertFalse(device.packets)

    def test_wait_for_reply_does_not_repeat_actions(self):
        device = self.simulated_hid()
        device.delayed = True
        self.real_send(self.usb, program())
        self.assertEqual(device.packets[2:-1], list(dell._reports(program())))
        self.assertEqual(device.reads, len(device.packets) + 1)

    def test_g15_117_slot_echo_and_status(self):
        device = self.simulated_hid()
        device.failure = "slot echo"
        self.real_send(self.usb, program("static"))
        self.assertEqual(device.packets[-2][2], 0x26)
        self.assertEqual(device.packets[-1][2:4], bytes.fromhex("20 01"))
        device.failure = "busy"
        with self.assertRaisesRegex(RuntimeError, "0x05"):
            self.real_send(self.usb, program("static"))

    def test_transfer_errors(self):
        device = self.simulated_hid()
        for failure, text in (
            ("short write", "发送"),
            ("short read", "应答"),
            ("stale", "应答"),
            ("empty", "应答"),
            ("echo", "应答"),
            ("play", "0x09"),
            ("dim", "26"),
            ("offline", "通信失败"),
            ("status", "20 01"),
        ):
            with self.subTest(failure=failure), self.assertRaisesRegex((OSError, RuntimeError), text):
                device.failure = failure
                self.real_send(self.usb, program())
        device.failure = None
        self.real_send(self.usb, program())

    def test_connection_failure_preserves_retry_and_does_not_write(self):
        rgb = program()
        dell.initialize_rgb(rgb, confirmed=True)
        with (
            patch.object(dell, "_send", self.real_send),
            patch.object(dell, "_open_controller", side_effect=PermissionError("hidraw2")) as opened,
            self.assertRaisesRegex(RuntimeError, "hidraw2"),
        ):
            dell.apply_settings({"dell_rgb": program("wave")})
        opened.assert_called_once_with(self.usb)
        self.assertEqual(dell.read_settings()["dell_rgb"], rgb)
        dell.apply_settings({"dell_rgb": program("wave")})
        self.assertEqual(dell.read_settings()["dell_rgb"], program("wave"))

    def test_failure_before_commit_can_retry(self):
        device = SimulatedHid()
        device.failure = "play"

        def send(_, rgb):
            for packet in dell._reports(rgb):
                dell._exchange(123, packet)

        with (
            patch.object(dell, "_send", send),
            patch.object(dell.time, "sleep"),
            patch.object(dell.fcntl, "ioctl", side_effect=device.ioctl),
        ):
            with self.assertRaisesRegex(RuntimeError, "播放"):
                dell.initialize_rgb(program(), confirmed=True)
            self.assertFalse(dell.read_settings()["dell_rgb_known"])
            device.failure = None
            dell.initialize_rgb(program(), confirmed=True)
            self.assertEqual(dell.read_settings()["dell_rgb"], program())


class SimulatedHid:
    """Simulate a G15 controller with a single response buffer."""

    def __init__(self):
        self.packets = []
        self.reads = 0
        self.failure = None
        self.platform = 0x0E03
        self.delayed = False

    def ioctl(self, fd, op, buf, *args):
        assert fd == 123
        if op == 0x80084803:
            return struct.pack("=IHH", 3, 0x187C, 0x0550)
        if op == 0x80044801:
            return struct.pack("=I", len(dell._DESC))
        if op == 0x90044802:
            buf[4 : 4 + len(dell._DESC)] = dell._DESC
            return 0
        assert len(buf) == 34 and args == (True,)
        if op == 0xC022480B:
            self.packets.append(bytes(buf))
            return 10 if self.failure == "short write" else 34
        assert op == 0xC022480A and not any(buf)
        self.reads += 1
        packet = self.packets[-1]
        if self.failure == "offline":
            raise OSError("disconnected")
        if self.failure == "empty":
            return 34
        if self.failure == "short read":
            return 8
        if self.failure == "stale" or self.delayed:
            buf[:3] = b"\x00\x03\x26"
            self.delayed = False
            return 34
        if packet[2] == 0x20:
            if packet[3] == 2:
                buf[:7] = bytes.fromhex("00 03 20 02") + self.platform.to_bytes(2, "big") + bytes([16])
            elif self.failure != "status":
                buf[:4] = bytes.fromhex("00 03 20 01")
                if self.failure == "busy":
                    buf[4] = 5
        elif packet[2] == 0x21 and self.failure == "slot echo":
            buf[:] = packet
        elif packet[2] == 0x21:
            buf[:5] = packet[:5]
            if self.failure == "play" and packet[4] == 3:
                buf[5] = 9
        elif self.failure == "echo" or (self.failure == "dim" and packet[2] == 0x26):
            buf[:] = packet
        else:
            buf[:3] = packet[:3]
        return 34


if __name__ == "__main__":
    unittest.main()
