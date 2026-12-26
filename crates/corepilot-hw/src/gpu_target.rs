// SPDX-License-Identifier: GPL-3.0-only
//! GPU target temperature on the Dell G15 5511 with NVIDIA 615.71.10.

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::OnceLock;

const PCI_ID: &str = "0000:01:00.0";
const DRIVER: &str = "615.71.10";
const VBIOS: &str = "94.06.22.00.47";
const MARK_PATH: &str = "/run/corepilot/gpu-target";
const DEFAULT_STATE: (i32, i32) = (85, 2);
const GAME_STATE: (i32, i32) = (87, 1);
const UNSUPPORTED_STATUS: u32 = 0x56;
const UNAVAILABLE: &str = "当前显卡无法调整目标温度";
const CHANGED: &str = "显卡目标温度已在其他位置更改";
const MISMATCH: &str = "显卡目标温度回读与请求不一致";

#[repr(C)]
struct NvosRequest {
    h_root: u32,
    h_object_parent: u32,
    h_object_new: u32,
    h_class_or_flags: u32,
    params: u64,
    params_size: u32,
    status: u32,
}

#[repr(C)]
struct NvosFree {
    h_root: u32,
    h_object_parent: u32,
    h_object_old: u32,
    status: u32,
}

fn read_trim(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn supported() -> bool {
    if unsafe { libc::geteuid() != 0 } {
        return false;
    }
    #[cfg(not(target_arch = "x86_64"))]
    return false;
    read_trim("/sys/class/dmi/id/product_name").as_deref() == Some("Dell G15 5511")
        && read_trim("/sys/class/dmi/id/board_name").as_deref() == Some("0YC2KJ")
        && read_trim("/sys/class/dmi/id/bios_version").as_deref() == Some("1.29.0")
        && read_trim("/sys/module/nvidia/version").as_deref() == Some(DRIVER)
        && read_trim("/sys/bus/pci/devices/0000:01:00.0/vendor").as_deref() == Some("0x10de")
        && read_trim("/sys/bus/pci/devices/0000:01:00.0/device").as_deref() == Some("0x2560")
        && read_trim("/sys/bus/pci/devices/0000:01:00.0/subsystem_vendor").as_deref() == Some("0x1028")
        && read_trim("/sys/bus/pci/devices/0000:01:00.0/subsystem_device").as_deref() == Some("0x0a70")
        && read_trim("/sys/bus/pci/devices/0000:01:00.0/power/runtime_status").as_deref() == Some("active")
}

struct TargetSession {
    file: fs::File,
    client: u32,
    gpu: *mut c_void,
    get_threshold: unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int,
    shutdown: unsafe extern "C" fn() -> c_int,
}

impl Drop for TargetSession {
    fn drop(&mut self) {
        let mut free = NvosFree {
            h_root: self.client,
            h_object_parent: 0,
            h_object_old: self.client,
            status: 0,
        };
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), 0xC0104629u64 as libc::c_ulong, &mut free);
            (self.shutdown)();
        }
    }
}

// Keep the library loaded across queries. Each session still pairs nvmlInit_v2
// with nvmlShutdown so an idle GPU can return to runtime suspend.
fn nvml_library() -> Result<&'static Library, String> {
    static NVML: OnceLock<Library> = OnceLock::new();
    if let Some(lib) = NVML.get() {
        return Ok(lib);
    }
    let lib = unsafe { Library::new(format!("/usr/lib64/libnvidia-ml.so.{DRIVER}")) }
        .map_err(|_| UNAVAILABLE.to_string())?;
    Ok(NVML.get_or_init(|| lib))
}

impl TargetSession {
    fn connect() -> Result<Self, String> {
        if !supported() {
            return Err(UNAVAILABLE.into());
        }
        let lib = nvml_library()?;
        unsafe {
            let init: libloading::Symbol<unsafe extern "C" fn() -> c_int> =
                lib.get(b"nvmlInit_v2\0").map_err(|_| UNAVAILABLE.to_string())?;
            let shutdown_sym: libloading::Symbol<unsafe extern "C" fn() -> c_int> =
                lib.get(b"nvmlShutdown\0").map_err(|_| UNAVAILABLE.to_string())?;
            let get_handle: libloading::Symbol<
                unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> c_int,
            > = lib.get(b"nvmlDeviceGetHandleByPciBusId_v2\0").map_err(|_| UNAVAILABLE.to_string())?;
            let get_vbios: libloading::Symbol<
                unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int,
            > = lib.get(b"nvmlDeviceGetVbiosVersion\0").map_err(|_| UNAVAILABLE.to_string())?;
            let get_threshold_sym: libloading::Symbol<
                unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int,
            > = lib.get(b"nvmlDeviceGetTemperatureThreshold\0").map_err(|_| UNAVAILABLE.to_string())?;
            let shutdown = *shutdown_sym;
            let get_threshold = *get_threshold_sym;

            if init() != 0 {
                return Err(UNAVAILABLE.into());
            }
            let mut gpu: *mut c_void = std::ptr::null_mut();
            let pci_c = CString::new(PCI_ID).unwrap();
            if get_handle(pci_c.as_ptr(), &mut gpu) != 0 {
                shutdown();
                return Err(UNAVAILABLE.into());
            }
            let mut buf = [0i8; 80];
            if get_vbios(gpu, buf.as_mut_ptr(), 80) != 0
                || CStr::from_ptr(buf.as_ptr()).to_str().ok() != Some(VBIOS)
            {
                shutdown();
                return Err(UNAVAILABLE.into());
            }
            let file = match OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
                .open("/dev/nvidiactl")
            {
                Ok(f) => f,
                Err(_) => {
                    shutdown();
                    return Err(UNAVAILABLE.into());
                }
            };
            let mut alloc = NvosRequest {
                h_root: 0,
                h_object_parent: 0,
                h_object_new: 0,
                h_class_or_flags: 0x41,
                params: 0,
                params_size: 0,
                status: 0,
            };
            if libc::ioctl(file.as_raw_fd(), (0xC0204600u64 | 0x2B) as libc::c_ulong, &mut alloc) != 0
                || alloc.status != 0
                || alloc.h_object_new == 0
            {
                shutdown();
                return Err(UNAVAILABLE.into());
            }
            Ok(Self {
                file,
                client: alloc.h_object_new,
                gpu,
                get_threshold,
                shutdown,
            })
        }
    }

    fn control(&self, action: i32, value: i32) -> Result<(u32, (i32, i32)), String> {
        let mut args = [action, 11, value, 0, 0, 0, 0];
        let mut req = NvosRequest {
            h_root: self.client,
            h_object_parent: self.client,
            h_object_new: 0x142,
            h_class_or_flags: 0,
            params: args.as_mut_ptr() as u64,
            params_size: std::mem::size_of_val(&args) as u32,
            status: 0,
        };
        let rc = unsafe {
            libc::ioctl(self.file.as_raw_fd(), (0xC0204600u64 | 0x2A) as libc::c_ulong, &mut req)
        };
        if rc != 0 {
            return Err(UNAVAILABLE.into());
        }
        Ok((req.status, (args[3], args[6])))
    }

    fn platform(&self) -> Result<(i32, i32), String> {
        let (status, state) = self.control(2, 0)?;
        if status != 0 {
            return Err(UNAVAILABLE.into());
        }
        Ok(state)
    }

    fn gpu_temp_target(&self) -> Result<i32, String> {
        let mut val: c_uint = 0;
        let rc = unsafe { (self.get_threshold)(self.gpu, 7, &mut val) };
        if rc != 0 {
            return Err(UNAVAILABLE.into());
        }
        Ok(val as i32)
    }

    fn write(&self, value: i32) -> Result<(), String> {
        if !matches!(value, 0 | 85 | 87) {
            return Err(UNAVAILABLE.into());
        }
        let (status, _) = self.control(3, value)?;
        if status != 0 && (value != 0 || status != UNSUPPORTED_STATUS) {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }

    fn verify(&self, expected: (i32, i32)) -> Result<(), String> {
        if self.platform()? != expected || self.gpu_temp_target()? != expected.0 {
            return Err(MISMATCH.into());
        }
        Ok(())
    }
}

pub fn read() -> Option<i64> {
    let dev = TargetSession::connect().ok()?;
    let state = dev.platform().ok()?;
    let target = dev.gpu_temp_target().ok()?;
    if state == DEFAULT_STATE && target == 85 {
        return Some(0);
    }
    if state == GAME_STATE && Path::new(MARK_PATH).exists() && target == 87 {
        return Some(87);
    }
    None
}

fn restore_device(dev: &TargetSession) -> Result<(), String> {
    let mark = Path::new(MARK_PATH);
    if !mark.exists() {
        dev.verify(DEFAULT_STATE)?;
        return Ok(());
    }
    let state = dev.platform()?;
    let current = dev.gpu_temp_target()?;
    if state == DEFAULT_STATE && current == 85 {
        let _ = fs::remove_file(mark);
        return Ok(());
    }
    if !(state == GAME_STATE || state == (85, 1)) || !matches!(current, 85 | 87) {
        return Err(CHANGED.into());
    }
    if current != 85 {
        dev.write(85)?;
        if dev.gpu_temp_target()? != 85 {
            return Err(MISMATCH.into());
        }
    }
    dev.write(0)?;
    dev.verify(DEFAULT_STATE)?;
    let _ = fs::remove_file(mark);
    Ok(())
}

pub fn restore() -> Result<(), String> {
    if Path::new(MARK_PATH).exists() {
        let dev = TargetSession::connect()?;
        restore_device(&dev)?;
    }
    Ok(())
}

pub fn apply(value: i64) -> Result<(), String> {
    if !matches!(value, 0 | 87) {
        return Err(UNAVAILABLE.into());
    }
    let dev = TargetSession::connect()?;
    if value == 0 {
        return restore_device(&dev);
    }
    let mark = Path::new(MARK_PATH);
    if mark.exists() && dev.platform()? == GAME_STATE {
        dev.verify(GAME_STATE)?;
        return Ok(());
    }
    dev.verify(DEFAULT_STATE)?;
    let f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(mark)
        .map_err(|_| UNAVAILABLE.to_string())?;
    let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
    drop(f);
    if let Err(e) = (|| {
        dev.write(87)?;
        dev.verify(GAME_STATE)?;
        Ok::<(), String>(())
    })() {
        let _ = restore_device(&dev);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the supported Dell GPU and driver, with the GPU already active"]
    fn repeated_temperature_queries_keep_eventfd_count_stable() {
        fn eventfds() -> usize {
            fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|fd| fs::read_link(fd.path()).ok())
                .filter(|link| link == Path::new("anon_inode:[eventfd]"))
                .count()
        }

        assert!(supported());
        let query = || TargetSession::connect().unwrap().gpu_temp_target().unwrap();
        query();
        let before = eventfds();
        for _ in 0..64 {
            query();
        }
        assert_eq!(eventfds(), before);
    }
}
