//! Minimal NVIDIA NVML binding, loaded at runtime with `dlopen` so the
//! daemon neither links against nor requires the NVIDIA driver. Calling NVML
//! directly is ~1000× cheaper than spawning `nvidia-smi` every second.

use libloading::Library;
use std::ffi::{c_char, c_uint, c_void};

type Dev = *mut c_void;
type Ret = i32;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

pub struct GpuSample {
    pub temp: Option<f64>,
    pub usage: Option<f64>,
    pub mem_used: Option<f64>,
    pub mem_total: Option<f64>,
    pub power_w: Option<f64>,
    pub clock_mhz: Option<f64>,
    pub mem_clock_mhz: Option<f64>,
    pub fan_pct: Option<f64>,
}

pub struct Nvml {
    _lib: Library,
    dev: Dev,
    pub name: String,
    temp: unsafe extern "C" fn(Dev, c_uint, *mut c_uint) -> Ret,
    util: unsafe extern "C" fn(Dev, *mut Utilization) -> Ret,
    mem: unsafe extern "C" fn(Dev, *mut Memory) -> Ret,
    power: unsafe extern "C" fn(Dev, *mut c_uint) -> Ret,
    clock: unsafe extern "C" fn(Dev, c_uint, *mut c_uint) -> Ret,
    fan: unsafe extern "C" fn(Dev, *mut c_uint) -> Ret,
    shutdown: unsafe extern "C" fn() -> Ret,
}

// The device handle is an opaque pointer owned by NVML; we only use it from
// the thread that owns `Sensors`.
unsafe impl Send for Nvml {}

impl Nvml {
    pub fn load() -> Option<Nvml> {
        unsafe {
            let lib = Library::new("libnvidia-ml.so.1").or_else(|_| Library::new("libnvidia-ml.so")).ok()?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes()).ok()?
                };
            }
            let init: unsafe extern "C" fn() -> Ret = sym!("nvmlInit_v2");
            if init() != 0 {
                return None;
            }
            let by_index: unsafe extern "C" fn(c_uint, *mut Dev) -> Ret = sym!("nvmlDeviceGetHandleByIndex_v2");
            let get_name: unsafe extern "C" fn(Dev, *mut c_char, c_uint) -> Ret = sym!("nvmlDeviceGetName");
            let shutdown: unsafe extern "C" fn() -> Ret = sym!("nvmlShutdown");
            let mut dev: Dev = std::ptr::null_mut();
            if by_index(0, &mut dev) != 0 || dev.is_null() {
                shutdown();
                return None;
            }
            let mut buf = [0 as c_char; 96];
            let name = if get_name(dev, buf.as_mut_ptr(), buf.len() as c_uint) == 0 {
                std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
            } else {
                "NVIDIA GPU".into()
            };
            Some(Nvml {
                dev,
                name,
                temp: sym!("nvmlDeviceGetTemperature"),
                util: sym!("nvmlDeviceGetUtilizationRates"),
                mem: sym!("nvmlDeviceGetMemoryInfo"),
                power: sym!("nvmlDeviceGetPowerUsage"),
                clock: sym!("nvmlDeviceGetClockInfo"),
                fan: sym!("nvmlDeviceGetFanSpeed"),
                shutdown,
                _lib: lib,
            })
        }
    }

    pub fn sample(&self) -> GpuSample {
        unsafe {
            let mut v: c_uint = 0;
            let temp = ((self.temp)(self.dev, 0, &mut v) == 0).then_some(v as f64);
            let mut u = Utilization::default();
            let usage = ((self.util)(self.dev, &mut u) == 0).then_some(u.gpu as f64);
            let mut m = Memory::default();
            let mem_ok = (self.mem)(self.dev, &mut m) == 0;
            let power_w = ((self.power)(self.dev, &mut v) == 0).then_some(v as f64 / 1000.0);
            let clock_mhz = ((self.clock)(self.dev, 0, &mut v) == 0).then_some(v as f64);
            let mem_clock_mhz = ((self.clock)(self.dev, 2, &mut v) == 0).then_some(v as f64);
            let fan_pct = ((self.fan)(self.dev, &mut v) == 0).then_some(v as f64);
            GpuSample {
                temp,
                usage,
                mem_used: mem_ok.then_some(m.used as f64),
                mem_total: mem_ok.then_some(m.total as f64),
                power_w,
                clock_mhz,
                mem_clock_mhz,
                fan_pct,
            }
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
        }
    }
}
