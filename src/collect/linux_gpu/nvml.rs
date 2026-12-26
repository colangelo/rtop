// Port of Gpu::Nvml from linux/btop_collect.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! NVIDIA's gpus, by the library of their driver. The driver answers through `Calls`, so that a test can answer for it.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use super::dynlib::Library;
use crate::collect::gpu::{GpuData, GpuInfo};
use crate::config::Config;
use crate::shared::GpuInfoSupported;
use crate::tools::{from_bytes, long_x86_64, s_replace, trim};

const LIBRARIES: [&CStr; 2] = [c"libnvidia-ml.so", c"libnvidia-ml.so.1"];

/// `nvmlDevice_t`: a pointer that only the driver looks into. It is null for a card that gave no handle, and btop asks on
type Device = usize;

/// What the driver answers with one number
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Number {
    PowerLimit,
    ShutdownTemperature,
    GraphicsClock,
    MemoryClock,
    Power,
    PowerState,
    Temperature,
    PcieTx,
    PcieRx,
    Encoder,
    Decoder,
}

/// The driver's functions. None is any answer but NVML_SUCCESS
pub trait Calls: Send + Sync + 'static {
    fn device_count(&self) -> Option<u32>;
    fn handle(&self, index: u32) -> Option<Device>;
    fn name(&self, device: Device) -> Option<String>;
    fn number(&self, what: Number, device: Device) -> Option<u32>;
    /// Of the gpu and of its memory, in percent
    fn utilization(&self, device: Device) -> Option<(u32, u32)>;
    /// Total and used bytes
    fn memory(&self, device: Device) -> Option<(u64, u64)>;
    fn shutdown(self) -> bool;
}

/// btop's `gpu_info` before a collector looks: everything is supported
pub const ALL: GpuInfoSupported = GpuInfoSupported {
    gpu_utilization: true,
    mem_utilization: true,
    gpu_clock: true,
    mem_clock: true,
    pwr_usage: true,
    pwr_state: true,
    temp_info: true,
    mem_total: true,
    mem_used: true,
    pcie_txrx: true,
    encoder_utilization: true,
    decoder_utilization: true,
};

/// A thread that asks the driver for one PCIe speed at a time. btop starts one for each speed of each card in every
/// round; two that stay cost less than half of that
struct Asker {
    device: mpsc::Sender<Device>,
    speed: mpsc::Receiver<Option<u32>>,
    thread: JoinHandle<()>,
}

impl Asker {
    fn new<C: Calls>(calls: &Arc<C>, what: Number) -> Self {
        let (device, devices) = mpsc::channel();
        let (speeds, speed) = mpsc::channel();
        let calls = Arc::clone(calls);
        let thread = std::thread::spawn(move || {
            for device in devices {
                if speeds.send(calls.number(what, device)).is_err() {
                    break;
                }
            }
        });
        Self {
            device,
            speed,
            thread,
        }
    }

    fn end(self) {
        drop(self.device);
        let _ = self.thread.join();
    }
}

pub struct Nvml<C: Calls> {
    calls: Arc<C>,
    devices: Vec<Device>,
    /// Of the sent and of the received bytes, from the first round that wants them
    pcie: Option<[Asker; 2]>,
}

impl<C: Calls> Nvml<C> {
    /// `Nvml::init` once the library is there: the cards go to the end of <data>
    pub fn init(calls: C, data: &mut GpuData, cfg: &Config) -> Option<Self> {
        let count = calls.device_count()?;
        if count == 0 {
            calls.shutdown();
            return None;
        }
        let mut nvml = Self {
            calls: Arc::new(calls),
            devices: vec![0; count as usize],
            pcie: None,
        };
        let first = data.gpus.len();
        for _ in 0..count {
            data.gpus.push(GpuInfo::new(ALL));
            data.names.push(String::new());
        }
        for i in 0..count as usize {
            if nvml.first_look(i, data, first + i) {
                nvml.read::<true>(i, &mut data.gpus[first + i], cfg);
            }
        }
        Some(nvml)
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    pub fn shutdown(self) {
        self.pcie.into_iter().flatten().for_each(Asker::end);
        Arc::into_inner(self.calls).map(C::shutdown);
    }

    /// The handle, the name and the limits of a card; false when there is no handle
    fn first_look(&mut self, i: usize, data: &mut GpuData, at: usize) -> bool {
        let gpu = &mut data.gpus[at];
        let Some(device) = self.calls.handle(i as u32) else {
            // btop lists ten of the twelve here, so the last two stay on
            gpu.supported = GpuInfoSupported {
                encoder_utilization: true,
                decoder_utilization: true,
                ..GpuInfoSupported::default()
            };
            return false;
        };
        self.devices[i] = device;
        if let Some(mut name) = self.calls.name(device) {
            for brand in ["NVIDIA", "Nvidia", "(R)", "(TM)"] {
                name = s_replace(&name, brand, "");
            }
            data.names[at] = trim(&name, " ").to_string();
        }
        if let Some(max_power) = self.calls.number(Number::PowerLimit, device) {
            gpu.pwr_max_usage = max_power.into();
            data.pwr_total_max += i64::from(max_power);
        }
        if let Some(temp_max) = self.calls.number(Number::ShutdownTemperature, device) {
            gpu.temp_max = temp_max.into();
        }
        true
    }

    /// `Nvml::collect<0>`. <gpus> are this collector's own
    pub fn collect(&mut self, gpus: &mut [GpuInfo], cfg: &Config) {
        for (i, gpu) in gpus.iter_mut().enumerate() {
            self.read::<false>(i, gpu, cfg);
        }
    }

    /// The readings of one card. In the first round (<IS_INIT>) what fails is not asked again; later it keeps its value
    fn read<const IS_INIT: bool>(&mut self, i: usize, gpu: &mut GpuInfo, cfg: &Config) {
        let device = self.devices[i];
        let measure = gpu.supported.pcie_txrx && (IS_INIT || cfg.get_b("nvml_measure_pcie_speeds"));
        if !measure {
            (gpu.pcie_tx, gpu.pcie_rx) = (-1, -1);
        }
        //? PCIe link speeds, the data collection takes >=20ms each call so they run on separate threads
        let askers = measure.then(|| {
            let new = || [Number::PcieTx, Number::PcieRx].map(|what| Asker::new(&self.calls, what));
            &*self.pcie.get_or_insert_with(new)
        });
        for asker in askers.into_iter().flatten() {
            let _ = asker.device.send(device);
        }
        read_quick::<IS_INIT, C>(&self.calls, device, gpu, cfg);
        if let Some(askers) = askers {
            let [tx, rx] = askers.each_ref().map(|a| a.speed.recv().ok().flatten());
            match tx {
                Some(tx) => gpu.pcie_tx = tx.into(),
                None if IS_INIT => gpu.supported.pcie_txrx = false,
                None => {}
            }
            if let Some(rx) = rx {
                gpu.pcie_rx = rx.into();
            }
        }
    }
}

/// Everything but the PCIe speeds
fn read_quick<const IS_INIT: bool, C: Calls>(
    calls: &C,
    device: Device,
    gpu: &mut GpuInfo,
    cfg: &Config,
) {
    let number = |supported: &mut bool, what| {
        let value = supported.then(|| calls.number(what, device)).flatten();
        *supported &= value.is_some() || !IS_INIT;
        value
    };
    let on = &mut gpu.supported;

    //? GPU & memory utilization
    if on.gpu_utilization {
        if let Some((of_gpu, of_memory)) = calls.utilization(device) {
            gpu.totals.push_back(of_gpu.into());
            gpu.mem_utilization_percent.push_back(of_memory.into());
        } else if IS_INIT {
            (on.gpu_utilization, on.mem_utilization) = (false, false);
        }
    }

    //? Clock speeds
    if let Some(clock) = number(&mut on.gpu_clock, Number::GraphicsClock) {
        gpu.gpu_clock_speed = clock;
    }
    if let Some(clock) = number(&mut on.mem_clock, Number::MemoryClock) {
        gpu.mem_clock_speed = clock.into();
    }

    //? Power usage & state
    if let Some(power) = number(&mut on.pwr_usage, Number::Power) {
        gpu.pwr_usage = power.into();
        gpu.pwr_max_usage = gpu.pwr_max_usage.max(gpu.pwr_usage);
        gpu.pwr_totals
            .push_back(percent(gpu.pwr_usage, gpu.pwr_max_usage).clamp(0, 100));
    }
    if let Some(state) = number(&mut on.pwr_state, Number::PowerState) {
        gpu.pwr_state = i64::from(state as i32);
    }

    //? GPU temperature
    if cfg.get_b("check_temp")
        && let Some(temp) = number(&mut on.temp_info, Number::Temperature)
    {
        gpu.temp.push_back(temp.into());
    }

    //? Memory info
    if on.mem_total {
        if let Some((total, used)) = calls.memory(device) {
            (gpu.mem_total, gpu.mem_used) = (total as i64, used as i64);
            gpu.vram_totals
                .push_back(long_x86_64((used as f64 * 100.0 / total as f64).round()));
        } else if IS_INIT {
            (on.mem_total, on.mem_used) = (false, false);
        }
    }

    //? Encoder and decoder info
    if let Some(utilization) = number(&mut on.encoder_utilization, Number::Encoder) {
        gpu.encoder_utilization = utilization.into();
    }
    if let Some(utilization) = number(&mut on.decoder_utilization, Number::Decoder) {
        gpu.decoder_utilization = utilization.into();
    }
}

/// round(part * 100 / total), as this machine stores it when <total> is 0
pub fn percent(part: i64, total: i64) -> i64 {
    long_x86_64((part as f64 * 100.0 / total as f64).round())
}

type Return = c_int;
type Handle = *mut c_void;
type Get = unsafe extern "C" fn(Handle, *mut c_uint) -> Return;
type GetOf = unsafe extern "C" fn(Handle, c_int, *mut c_uint) -> Return;
type GetSampled = unsafe extern "C" fn(Handle, *mut c_uint, *mut c_uint) -> Return;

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

/// The driver's own library
pub struct Driver {
    library: Library,
    shutdown: unsafe extern "C" fn() -> Return,
    count: unsafe extern "C" fn(*mut c_uint) -> Return,
    handle: unsafe extern "C" fn(c_uint, *mut Handle) -> Return,
    name: unsafe extern "C" fn(Handle, *mut c_char, c_uint) -> Return,
    power_limit: Get,
    temperature_threshold: GetOf,
    utilization: unsafe extern "C" fn(Handle, *mut Utilization) -> Return,
    clock: GetOf,
    power: Get,
    power_state: unsafe extern "C" fn(Handle, *mut c_int) -> Return,
    temperature: GetOf,
    memory: unsafe extern "C" fn(Handle, *mut Memory) -> Return,
    pcie: GetOf,
    encoder: GetSampled,
    decoder: GetSampled,
}

const NVML_SUCCESS: Return = 0;
const NVML_DEVICE_NAME_BUFFER_SIZE: usize = 64;

impl Driver {
    /// The library with all of the functions that btop wants, started; None where one is missing
    pub fn load() -> Option<Self> {
        let library = Library::open(&LIBRARIES)?;
        // SAFETY: the types are those of nvml.h, as btop declares them
        unsafe {
            library.function::<unsafe extern "C" fn(Return) -> *const c_char>("nvmlErrorString")?;
            let init: unsafe extern "C" fn() -> Return = library.function("nvmlInit")?;
            let driver = Self {
                shutdown: library.function("nvmlShutdown")?,
                count: library.function("nvmlDeviceGetCount")?,
                handle: library.function("nvmlDeviceGetHandleByIndex")?,
                name: library.function("nvmlDeviceGetName")?,
                power_limit: library.function("nvmlDeviceGetPowerManagementLimit")?,
                temperature_threshold: library.function("nvmlDeviceGetTemperatureThreshold")?,
                utilization: library.function("nvmlDeviceGetUtilizationRates")?,
                clock: library.function("nvmlDeviceGetClockInfo")?,
                power: library.function("nvmlDeviceGetPowerUsage")?,
                power_state: library.function("nvmlDeviceGetPowerState")?,
                temperature: library.function("nvmlDeviceGetTemperature")?,
                memory: library.function("nvmlDeviceGetMemoryInfo")?,
                pcie: library.function("nvmlDeviceGetPcieThroughput")?,
                encoder: library.function("nvmlDeviceGetEncoderUtilization")?,
                decoder: library.function("nvmlDeviceGetDecoderUtilization")?,
                library,
            };
            (init() == NVML_SUCCESS).then_some(driver)
        }
    }
}

impl Calls for Driver {
    fn device_count(&self) -> Option<u32> {
        let mut count = 0;
        // SAFETY: the driver writes one number
        (unsafe { (self.count)(&mut count) } == NVML_SUCCESS).then_some(count)
    }

    fn handle(&self, index: u32) -> Option<Device> {
        let mut handle = std::ptr::null_mut();
        // SAFETY: the driver writes one pointer
        (unsafe { (self.handle)(index, &mut handle) } == NVML_SUCCESS).then_some(handle as Device)
    }

    fn name(&self, device: Device) -> Option<String> {
        let mut name = [0u8; NVML_DEVICE_NAME_BUFFER_SIZE + 1]; // one more than the driver knows of: always ends in 0
        let size = NVML_DEVICE_NAME_BUFFER_SIZE as c_uint;
        // SAFETY: the driver writes at most <size> bytes
        let result = unsafe { (self.name)(device as Handle, name.as_mut_ptr().cast(), size) };
        let end = name.iter().position(|&b| b == 0)?;
        (result == NVML_SUCCESS).then(|| from_bytes(&name[..end]))
    }

    fn number(&self, what: Number, device: Device) -> Option<u32> {
        let (device, mut value, mut period) = (device as Handle, 0, 0);
        let mut state: c_int = 0;
        // SAFETY: the driver writes the one number, or the two, whose place it gets
        let result = unsafe {
            match what {
                Number::PowerLimit => (self.power_limit)(device, &mut value),
                Number::ShutdownTemperature => (self.temperature_threshold)(device, 0, &mut value),
                Number::GraphicsClock => (self.clock)(device, 0, &mut value),
                Number::MemoryClock => (self.clock)(device, 2, &mut value),
                Number::Power => (self.power)(device, &mut value),
                Number::PowerState => (self.power_state)(device, &mut state),
                Number::Temperature => (self.temperature)(device, 0, &mut value),
                Number::PcieTx => (self.pcie)(device, 0, &mut value),
                Number::PcieRx => (self.pcie)(device, 1, &mut value),
                Number::Encoder => (self.encoder)(device, &mut value, &mut period),
                Number::Decoder => (self.decoder)(device, &mut value, &mut period),
            }
        };
        if what == Number::PowerState {
            value = state as u32;
        }
        (result == NVML_SUCCESS).then_some(value)
    }

    fn utilization(&self, device: Device) -> Option<(u32, u32)> {
        let mut u = Utilization::default();
        // SAFETY: the driver writes the two numbers of its nvmlUtilization_t
        let result = unsafe { (self.utilization)(device as Handle, &mut u) };
        (result == NVML_SUCCESS).then_some((u.gpu, u.memory))
    }

    fn memory(&self, device: Device) -> Option<(u64, u64)> {
        let mut m = Memory::default();
        // SAFETY: the driver writes the three numbers of its nvmlMemory_t
        let result = unsafe { (self.memory)(device as Handle, &mut m) };
        (result == NVML_SUCCESS).then_some((m.total, m.used))
    }

    fn shutdown(self) -> bool {
        // SAFETY: started by `load`; nobody asks it anything after this
        let is_down = unsafe { (self.shutdown)() } == NVML_SUCCESS;
        if is_down {
            self.library.close();
        }
        is_down
    }
}
