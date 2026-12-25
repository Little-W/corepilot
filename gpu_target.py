"""GPU target temperature on the Dell G15 5511 with NVIDIA 615.71.10.

The system BIOS sets TGPU to 85 °C. The matching RTX 3060 firmware's
adjustable policy ends at 87 °C. Only the two verified states are exposed.
The platform driver stores overrides independently of the GPU controller.
"""

import ctypes as ct
import fcntl
import os
import platform
import struct
from contextlib import contextmanager
from pathlib import Path

_PCI = "0000:01:00.0"
_PCI_PATH = Path("/sys/bus/pci/devices") / _PCI
_DMI = Path("/sys/class/dmi/id")
_DRIVER = "615.71.10"
_VBIOS = "94.06.22.00.47"
_MARK = Path("/run/corepilot/gpu-target")
_DEFAULT = (85, 2)  # TGPU, SBIOS_LIMITED
_GAME = (87, 1)  # TGPU, USER_LIMITED
_UNSUPPORTED = 0x56
_UNAVAILABLE = "当前显卡无法调整目标温度"
_CHANGED = "显卡目标温度已在其他位置更改"
_MISMATCH = "显卡目标温度回读与请求不一致"


def _supported():
    return (
        os.geteuid() == 0
        and platform.machine() == "x86_64"
        and ct.sizeof(ct.c_void_p) == 8
        and (_DMI / "product_name").read_text().strip() == "Dell G15 5511"
        and (_DMI / "board_name").read_text().strip() == "0YC2KJ"
        and (_DMI / "bios_version").read_text().strip() == "1.29.0"
        and Path("/sys/module/nvidia/version").read_text().strip() == _DRIVER
        and tuple(
            (_PCI_PATH / name).read_text().strip()
            for name in ("vendor", "device", "subsystem_vendor", "subsystem_device")
        )
        == ("0x10de", "0x2560", "0x1028", "0x0a70")
        and (_PCI_PATH / "power/runtime_status").read_text().strip() == "active"
    )


def _check(status):
    if status:
        raise RuntimeError(_UNAVAILABLE)


def _request(fd, code, *fields):
    # NVOS21_PARAMETERS and NVOS54_PARAMETERS on Linux x86-64.
    data = bytearray(struct.pack("=IIIIQII", *fields))
    fcntl.ioctl(fd, 0xC0204600 | code, data)
    return struct.unpack("=IIIIQII", data)


class _Target:
    def __init__(self, fd, client, lib, gpu):
        self.fd, self.client, self.lib, self.gpu = fd, client, lib, gpu

    def _control(self, action, value):
        # ctrl0000system.h: PFM_REQ_HNDLR_CTRL. Counter 11 is
        # PFM_REQ_HNDLR_LIMIT(PFM_REQ_HNDLR_TGPU_SENSOR) in this driver.
        args = (ct.c_int32 * 7)(action, 11, value)
        result = _request(
            self.fd, 0x2A, self.client, self.client, 0x142, 0, ct.addressof(args), ct.sizeof(args), 0
        )
        return result[-1], (args[3], args[6])

    def platform(self):
        status, state = self._control(2, 0)
        _check(status)
        return state

    def gpu_temp_target(self):
        value = ct.c_uint()
        # NVML_TEMPERATURE_THRESHOLD_GPS_CURR reads the firmware target.
        _check(self.lib.nvmlDeviceGetTemperatureThreshold(self.gpu, 7, ct.byref(value)))
        return value.value

    def write(self, value):
        if type(value) is not int or value not in (0, 85, 87):
            raise ValueError(_UNAVAILABLE)
        status, _ = self._control(3, value)
        # 0 releases the platform override. The firmware may reject the
        # literal zero after release. Both readings must confirm restoration.
        if value or status != _UNSUPPORTED:
            _check(status)

    def verify(self, expected):
        if self.platform() != expected or self.gpu_temp_target() != expected[0]:
            raise RuntimeError(_MISMATCH)


@contextmanager
def _connect():
    if not _supported():
        raise RuntimeError(_UNAVAILABLE)
    lib = ct.CDLL(f"/usr/lib64/libnvidia-ml.so.{_DRIVER}")
    _check(lib.nvmlInit_v2())
    try:
        gpu = ct.c_void_p()
        _check(lib.nvmlDeviceGetHandleByPciBusId_v2(_PCI.encode(), ct.byref(gpu)))
        version = ct.create_string_buffer(80)
        _check(lib.nvmlDeviceGetVbiosVersion(gpu, version, len(version)))
        if version.value != _VBIOS.encode():
            raise RuntimeError(_UNAVAILABLE)
        fd = os.open("/dev/nvidiactl", os.O_RDWR | os.O_CLOEXEC | os.O_NOFOLLOW)
        try:
            alloc = _request(fd, 0x2B, 0, 0, 0, 0x41, 0, 0, 0)
            _check(alloc[-1])
            client = alloc[2]
            if not client:
                raise RuntimeError(_UNAVAILABLE)
            try:
                yield _Target(fd, client, lib, gpu)
            finally:
                fcntl.ioctl(fd, 0xC0104629, struct.pack("=IIII", client, 0, client, 0))
        finally:
            os.close(fd)
    finally:
        lib.nvmlShutdown()


def read():
    """Return 0 for BIOS control, 87 for our override, or None if unavailable."""
    try:
        with _connect() as device:
            state = device.platform()
            if state == _DEFAULT and device.gpu_temp_target() == 85:
                return 0
            if state == _GAME and _MARK.exists() and device.gpu_temp_target() == 87:
                return 87
    except (OSError, RuntimeError, AttributeError):
        pass
    return None


def _restore(device):
    if not _MARK.exists():
        device.verify(_DEFAULT)
        return
    state = device.platform()
    current = device.gpu_temp_target()
    if state == _DEFAULT and current == 85:
        _MARK.unlink(missing_ok=True)
        return
    if state not in (_GAME, (85, 1)) or current not in (85, 87):
        raise RuntimeError(_CHANGED)
    # Updating an existing override can leave the first value in the driver
    # cache. Restore the GPU itself before releasing the platform override.
    if current != 85:
        device.write(85)
        if device.gpu_temp_target() != 85:
            raise RuntimeError(_MISMATCH)
    device.write(0)
    device.verify(_DEFAULT)
    _MARK.unlink(missing_ok=True)


def restore():
    if _MARK.exists():
        with _connect() as device:
            _restore(device)


def apply(value):
    if type(value) is not int or value not in (0, 87):
        raise ValueError(_UNAVAILABLE)
    with _connect() as device:
        if value == 0:
            _restore(device)
            return
        if _MARK.exists() and device.platform() == _GAME:
            device.verify(_GAME)
            return
        device.verify(_DEFAULT)
        _MARK.touch(mode=0o600)
        try:
            device.write(87)
            device.verify(_GAME)
        except Exception:
            _restore(device)
            raise


if __name__ == "__main__":
    restore()
