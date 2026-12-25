"""Driver state, GPU readback and release of the platform override."""

import ctypes as ct
import tempfile
import unittest
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import patch

import gpu_target as target


class Device(target._Target):
    def __init__(self):
        self.state = (85, 2)
        self.actual = 85
        self.fail_release = False
        self.reject = False
        self.writes = []

    def _control(self, action, value):
        if action == 2:
            return 0, self.state
        assert action == 3
        self.writes.append(value)
        if not value:
            if not self.fail_release:
                self.state = (85, 2)
            return 0x56, ()
        if self.state[1] == 2:
            self.state = (value, 1)
        if not self.reject:
            self.actual = value
        return 0, ()

    def gpu_temp_target(self):
        return self.actual


class TargetTests(unittest.TestCase):
    def setUp(self):
        self.device = Device()
        self.marker = Path(self.enterContext(tempfile.TemporaryDirectory())) / "target"
        self.enterContext(patch.object(target, "_MARK", self.marker))
        self.connect = self.enterContext(
            patch.object(target, "_connect", return_value=nullcontext(self.device))
        )

    def test_bios_game_and_restore(self):
        self.assertEqual(target.read(), 0)
        target.apply(87)
        self.assertTrue(self.marker.exists())
        target.apply(87)
        self.assertEqual(target.read(), 87)
        target.apply(0)
        target.restore()
        self.assertEqual(target.read(), 0)
        self.assertEqual(self.device.writes, [87, 85, 0])
        self.assertEqual(self.device.state, (85, 2))
        self.assertFalse(self.marker.exists())

    def test_release_retry_on_driver_error(self):
        target.apply(87)
        self.device.fail_release = True
        with self.assertRaises(RuntimeError):
            target.restore()
        self.assertIsNone(target.read())
        self.assertTrue(self.marker.exists())
        self.device.fail_release = False
        target.restore()
        self.assertEqual(self.device.writes, [87, 85, 0, 0])
        self.assertEqual(target.read(), 0)

    def test_host_cache_alone_is_insufficient(self):
        self.device.reject = True
        with self.assertRaises(RuntimeError):
            target.apply(87)
        self.assertFalse(self.marker.exists())
        self.assertEqual(self.device.writes, [87, 0])
        self.assertEqual(target.read(), 0)

    def test_do_not_release_override_without_ownership(self):
        self.device.state = (87, 1)
        self.device.actual = 87
        self.assertIsNone(target.read())
        target.restore()
        for setting in (0, 87):
            with self.assertRaises(RuntimeError):
                target.apply(setting)
        self.assertEqual(self.device.writes, [])

    def test_external_change_is_preserved(self):
        target.apply(87)
        self.device.actual = 81
        self.assertIsNone(target.read())
        with self.assertRaises(RuntimeError):
            target.restore()
        self.assertEqual(self.device.writes, [87])

    def test_firmware_already_restored(self):
        self.marker.touch()
        target.restore()
        self.assertFalse(self.marker.exists())
        self.assertEqual(self.device.writes, [])

    def test_unavailable_is_hidden(self):
        self.connect.side_effect = OSError("offline")
        self.assertIsNone(target.read())
        target.restore()
        self.connect.assert_called_once()

    def test_invalid_values_never_open_device(self):
        for value in [True, False, 87.0, 0.0, 86, 85, 100, 102, 105, "87", None]:
            with self.assertRaises(ValueError):
                target.apply(value)
        self.connect.assert_not_called()

    def test_only_platform_temperature_counter_is_addressed(self):
        def request(fd, ioctl, client, obj, method, flags, address, length, reserved):
            self.assertEqual(
                (fd, ioctl, client, obj, method, flags, length, reserved),
                (10, 0x2A, 30, 30, 0x142, 0, 28, 0),
            )
            params = (ct.c_int32 * 7).from_address(address)
            self.assertEqual(list(params)[:3], [2, 11, 0])
            params[3], params[4], params[5], params[6] = 85, 1, 100, 2
            return (0,)

        with patch.object(target, "_request", side_effect=request):
            device = target._Target(10, 30, None, None)
            self.assertEqual(device.platform(), (85, 2))
            with self.assertRaises(ValueError):
                device.write(100)
