// Port of Gpu::Rsmi from linux/btop_collect.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! AMD's gpus, by the library of ROCm. It answers through `Calls`, so that a test can answer for it.

use std::ffi::{CStr, c_char, c_int};

use super::dynlib::Library;
use super::nvml::{ALL, percent};
use crate::collect::gpu::{GpuData, GpuInfo};
use crate::config::Config;
use crate::tools::{from_bytes, long_x86_64};

const LIBRARIES: [&CStr; 6] = [
    c"/opt/rocm/lib/librocm_smi64.so",
    c"librocm_smi64.so",
    c"librocm_smi64.so.5",   // fedora
    c"librocm_smi64.so.1.0", // debian
    c"librocm_smi64.so.6",
    c"librocm_smi64.so.7", // rocm 7 support / Ubuntu 26.04
];

/// What the library answers with one number
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Number {
    /// Microwatts
    PowerCap,
    Power,
    /// Thousandths of a degree
    MaxTemperature,
    Temperature,
    Busy,
    MemoryBusy,
    MemoryTotal,
    MemoryUsed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Clock {
    Gpu,
    Memory,
}

/// The library's functions. None is any answer but RSMI_STATUS_SUCCESS
pub trait Calls {
    fn device_count(&self) -> Option<u32>;
    fn name(&self, index: u32) -> Option<String>;
    /// (a temperature is signed: its bits)
    fn number(&self, what: Number, index: u32) -> Option<u64>;
    /// The current one of the card's frequencies in Hz; None also where the list makes no sense
    fn frequency(&self, clock: Clock, index: u32) -> Option<u64>;
    /// Sent and received
    fn pcie(&self, index: u32) -> Option<(u64, u64)>;
    fn shutdown(self) -> bool;
}

pub struct Rsmi<C: Calls> {
    calls: C,
    count: usize,
}

impl<C: Calls> Rsmi<C> {
    /// `Rsmi::init` once the library is there: the cards go to the end of <data>
    pub fn init(calls: C, data: &mut GpuData, cfg: &Config) -> Option<Self> {
        let count = calls.device_count()? as usize;
        if count == 0 {
            calls.shutdown();
            return None;
        }
        let rsmi = Self { calls, count };
        for i in 0..count {
            let mut gpu = GpuInfo::new(ALL);
            data.names
                .push(rsmi.calls.name(i as u32).unwrap_or_default());
            if let Some(max_power) = rsmi.calls.number(Number::PowerCap, i as u32) {
                gpu.pwr_max_usage = (max_power / 1000) as i64;
                data.pwr_total_max += gpu.pwr_max_usage;
            }
            // btop stores thousandths of a degree here
            if let Some(max) = rsmi.calls.number(Number::MaxTemperature, i as u32) {
                gpu.temp_max = max as i64;
            }
            //? Disable encoder and decoder utilisation on AMD
            gpu.supported.encoder_utilization = false;
            gpu.supported.decoder_utilization = false;
            rsmi.read::<true>(i as u32, &mut gpu, cfg);
            data.gpus.push(gpu);
        }
        Some(rsmi)
    }

    pub fn device_count(&self) -> usize {
        self.count
    }

    pub fn shutdown(self) {
        self.calls.shutdown();
    }

    /// `Rsmi::collect<0>`. <gpus> are this collector's own
    pub fn collect(&self, gpus: &mut [GpuInfo], cfg: &Config) {
        for (i, gpu) in gpus.iter_mut().enumerate() {
            self.read::<false>(i as u32, gpu, cfg);
        }
    }

    /// The readings of one card. In the first round (<IS_INIT>) what fails is not asked again; later it keeps its value
    fn read<const IS_INIT: bool>(&self, i: u32, gpu: &mut GpuInfo, cfg: &Config) {
        let calls = &self.calls;
        let number = |supported: &mut bool, what| {
            let value = supported.then(|| calls.number(what, i)).flatten();
            *supported &= value.is_some() || !IS_INIT;
            value
        };
        let megahertz = |supported: &mut bool, clock| {
            let hertz = supported.then(|| calls.frequency(clock, i)).flatten();
            *supported &= hertz.is_some() || !IS_INIT;
            hertz.map(|hertz| hertz as i64 / 1_000_000)
        };
        let on = &mut gpu.supported;

        //? GPU and memory utilization
        if let Some(utilization) = number(&mut on.gpu_utilization, Number::Busy) {
            gpu.totals.push_back(utilization as i64);
        }
        if let Some(utilization) = number(&mut on.mem_utilization, Number::MemoryBusy) {
            gpu.mem_utilization_percent.push_back(utilization as i64);
        }

        //? Clock speeds
        if let Some(clock) = megahertz(&mut on.gpu_clock, Clock::Gpu) {
            gpu.gpu_clock_speed = clock as u32;
        }
        if let Some(clock) = megahertz(&mut on.mem_clock, Clock::Memory) {
            gpu.mem_clock_speed = clock;
        }

        //? Power usage & state
        if let Some(power) = number(&mut on.pwr_usage, Number::Power) {
            gpu.pwr_usage = power as i64 / 1000;
            gpu.pwr_max_usage = gpu.pwr_max_usage.max(gpu.pwr_usage);
            gpu.pwr_totals
                .push_back(percent(gpu.pwr_usage, gpu.pwr_max_usage).clamp(0, 100));
        }
        on.pwr_state &= !IS_INIT;

        //? GPU temperature
        if (cfg.get_b("check_temp") || IS_INIT)
            && let Some(temp) = number(&mut on.temp_info, Number::Temperature)
        {
            gpu.temp.push_back(temp as i64 / 1000);
        }

        //? Memory info
        if let Some(total) = number(&mut on.mem_total, Number::MemoryTotal) {
            gpu.mem_total = total as i64;
        }
        if let Some(used) = number(&mut on.mem_used, Number::MemoryUsed) {
            gpu.mem_used = used as i64;
            if on.mem_total {
                gpu.vram_totals.push_back(long_x86_64(
                    (used as f64 * 100.0 / gpu.mem_total as f64).round(),
                ));
            }
        }

        //? PCIe link speeds
        if (on.pcie_txrx && cfg.get_b("rsmi_measure_pcie_speeds")) || IS_INIT {
            if let Some((tx, rx)) = calls.pcie(i) {
                (gpu.pcie_tx, gpu.pcie_rx) = (tx as i64, rx as i64);
            } else if IS_INIT {
                on.pcie_txrx = false;
            }
        } else {
            (gpu.pcie_tx, gpu.pcie_rx) = (-1, -1);
        }
    }
}

type Status = c_int;
const RSMI_STATUS_SUCCESS: Status = 0;
const RSMI_DEVICE_NAME_BUFFER_SIZE: usize = 128;

#[repr(C)]
struct Version {
    major: u32,
    minor: u32,
    patch: u32,
    build: *const c_char,
}

/// `rsmi_frequencies_t` up to version 5, and since version 6
#[repr(C)]
struct Frequencies5 {
    num_supported: u32,
    current: u32,
    frequency: [u64; 32],
}

#[repr(C)]
struct Frequencies6 {
    has_deep_sleep: bool,
    num_supported: u32,
    current: u32,
    frequency: [u64; 33],
}

type GetFrequencies<F> = unsafe extern "C" fn(u32, c_int, *mut F) -> Status;

enum FrequencyCall {
    V5(GetFrequencies<Frequencies5>),
    V6(GetFrequencies<Frequencies6>),
}

type GetOf<T> = unsafe extern "C" fn(u32, u32, *mut T) -> Status;

/// ROCm's own library
pub struct Driver {
    library: Library,
    shutdown: unsafe extern "C" fn() -> Status,
    count: unsafe extern "C" fn(*mut u32) -> Status,
    name: unsafe extern "C" fn(u32, *mut c_char, usize) -> Status,
    power_cap: GetOf<u64>,
    temperature: unsafe extern "C" fn(u32, u32, c_int, *mut i64) -> Status,
    busy: unsafe extern "C" fn(u32, *mut u32) -> Status,
    memory_busy: unsafe extern "C" fn(u32, *mut u32) -> Status,
    power: GetOf<u64>,
    memory_total: unsafe extern "C" fn(u32, c_int, *mut u64) -> Status,
    memory_usage: unsafe extern "C" fn(u32, c_int, *mut u64) -> Status,
    pcie: unsafe extern "C" fn(u32, *mut u64, *mut u64, *mut u64) -> Status,
    frequencies: FrequencyCall,
}

impl Driver {
    /// The library with all of the functions that btop wants, started, in a version that btop knows
    pub fn load() -> Option<Self> {
        let library = Library::open(&LIBRARIES)?;
        // SAFETY: the types are those of rocm_smi.h, as btop declares them; the version decides between the two lists
        unsafe {
            let init: unsafe extern "C" fn(u64) -> Status = library.function("rsmi_init")?;
            let shutdown = library.function("rsmi_shut_down")?;
            let version: unsafe extern "C" fn(*mut Version) -> Status =
                library.function("rsmi_version_get")?;
            let count = library.function("rsmi_num_monitor_devices")?;
            let name = library.function("rsmi_dev_name_get")?;
            let power_cap = library.function("rsmi_dev_power_cap_get")?;
            let temperature = library.function("rsmi_dev_temp_metric_get")?;
            let busy = library.function("rsmi_dev_busy_percent_get")?;
            let memory_busy = library.function("rsmi_dev_memory_busy_percent_get")?;
            let power = library.function("rsmi_dev_power_ave_get")?;
            let memory_total = library.function("rsmi_dev_memory_total_get")?;
            let memory_usage = library.function("rsmi_dev_memory_usage_get")?;
            let pcie = library.function("rsmi_dev_pci_throughput_get")?;
            if init(0) != RSMI_STATUS_SUCCESS {
                return None;
            }
            let mut v = Version {
                major: 0,
                minor: 0,
                patch: 0,
                build: std::ptr::null(),
            };
            if version(&mut v) != RSMI_STATUS_SUCCESS {
                return None;
            }
            let is_v6 = library.has("rsmi_dev_activity_metric_get");
            let frequencies = match list_version(v.major, is_v6)? {
                5 => FrequencyCall::V5(library.function("rsmi_dev_gpu_clk_freq_get")?),
                _ => FrequencyCall::V6(library.function("rsmi_dev_gpu_clk_freq_get")?),
            };
            Some(Self {
                library,
                shutdown,
                count,
                name,
                power_cap,
                temperature,
                busy,
                memory_busy,
                power,
                memory_total,
                memory_usage,
                pcie,
                frequencies,
            })
        }
    }
}

/// Which list of frequencies a library of version <major> fills: 5 or 6, None for one that btop does not know.
/// Two libraries say 1: Debian's, which is a 5, and that of ROCm 7.2, a 6. Only the second <has_v6_symbol>.
pub fn list_version(major: u32, has_v6_symbol: bool) -> Option<u32> {
    match major {
        1 if has_v6_symbol => Some(6),
        1 | 5 => Some(5),
        // the releases 6.0.0 and 6.0.2 say 7
        6 | 7 => Some(6),
        _ => None,
    }
}

/// The current frequency. Some cards answer without filling the list: btop then takes the clock for missing
pub fn current(num_supported: u32, current: u32, frequency: &[u64]) -> Option<u64> {
    let is_valid = current < num_supported && num_supported as usize <= frequency.len();
    is_valid.then(|| frequency[current as usize])
}

impl Calls for Driver {
    fn device_count(&self) -> Option<u32> {
        let mut count = 0;
        // SAFETY: the library writes one number
        (unsafe { (self.count)(&mut count) } == RSMI_STATUS_SUCCESS).then_some(count)
    }

    fn name(&self, index: u32) -> Option<String> {
        let mut name = [0u8; RSMI_DEVICE_NAME_BUFFER_SIZE + 1]; // one more than the library knows of: always ends in 0
        // SAFETY: the library writes at most the size it is told
        let result = unsafe {
            (self.name)(
                index,
                name.as_mut_ptr().cast(),
                RSMI_DEVICE_NAME_BUFFER_SIZE,
            )
        };
        let end = name.iter().position(|&b| b == 0)?;
        (result == RSMI_STATUS_SUCCESS).then(|| from_bytes(&name[..end]))
    }

    fn number(&self, what: Number, index: u32) -> Option<u64> {
        let (mut small, mut value, mut signed) = (0u32, 0u64, 0i64);
        // SAFETY: the library writes the one number whose place it gets
        let result = unsafe {
            match what {
                Number::PowerCap => (self.power_cap)(index, 0, &mut value),
                Number::Power => (self.power)(index, 0, &mut value),
                Number::MaxTemperature => (self.temperature)(index, 0, 1, &mut signed),
                Number::Temperature => (self.temperature)(index, 0, 0, &mut signed),
                Number::Busy => (self.busy)(index, &mut small),
                Number::MemoryBusy => (self.memory_busy)(index, &mut small),
                Number::MemoryTotal => (self.memory_total)(index, 0, &mut value),
                Number::MemoryUsed => (self.memory_usage)(index, 0, &mut value),
            }
        };
        let value = match what {
            Number::MaxTemperature | Number::Temperature => signed as u64,
            Number::Busy | Number::MemoryBusy => small.into(),
            _ => value,
        };
        (result == RSMI_STATUS_SUCCESS).then_some(value)
    }

    fn frequency(&self, clock: Clock, index: u32) -> Option<u64> {
        let kind = match clock {
            Clock::Gpu => 0,
            Clock::Memory => 4,
        };
        // SAFETY: the library writes the list of its own version, which `load` has looked up
        unsafe {
            match self.frequencies {
                FrequencyCall::V5(get) => {
                    let mut f: Frequencies5 = std::mem::zeroed();
                    (get(index, kind, &mut f) == RSMI_STATUS_SUCCESS)
                        .then(|| current(f.num_supported, f.current, &f.frequency))?
                }
                FrequencyCall::V6(get) => {
                    let mut f: Frequencies6 = std::mem::zeroed();
                    (get(index, kind, &mut f) == RSMI_STATUS_SUCCESS)
                        .then(|| current(f.num_supported, f.current, &f.frequency))?
                }
            }
        }
    }

    fn pcie(&self, index: u32) -> Option<(u64, u64)> {
        let (mut tx, mut rx) = (0, 0);
        // SAFETY: the library writes two numbers; the third place may be null
        let result = unsafe { (self.pcie)(index, &mut tx, &mut rx, std::ptr::null_mut()) };
        (result == RSMI_STATUS_SUCCESS).then_some((tx, rx))
    }

    fn shutdown(self) -> bool {
        // SAFETY: started by `load`; nobody asks it anything after this
        let is_down = unsafe { (self.shutdown)() } == RSMI_STATUS_SUCCESS;
        if is_down {
            self.library.close();
        }
        is_down
    }
}
