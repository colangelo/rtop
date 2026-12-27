// Port of btop_shared.cpp and btop_shared.hpp (btop v1.4.8), with the parts of `Shared::init()` from
// src/osx/btop_collect.cpp that the frame needs (core count, cpu name, cpu frequency probe, gpu count).
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! Facts about the machine that decide the frame's geometry. Sensors and battery come from the cpu collector, the
//! gpus from the gpu collector.

use std::ffi::c_int;
#[cfg(target_os = "macos")]
use std::ffi::{CString, c_char, c_void};
use std::sync::OnceLock;

use crate::collect::CpuCollector;
use crate::collect::gpu::{GPU_FIELDS, GpuData};

/// btop is built with `GPU_SUPPORT` on macOS arm64 and Linux x86_64 (Makefile, "GPU Support"). `rtop_gpu` is only for
/// the speed test on aarch64 Linux, against a btop that is built with it there: no release has it.
const GPU_SUPPORT: bool = cfg!(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", any(target_arch = "x86_64", rtop_gpu))
));

/// Intel Macs, where rtop shows the gpus and btop does not
const OWN_GPU_SUPPORT: bool = cfg!(all(target_os = "macos", target_arch = "x86_64"));

/// Whether there are gpus to show, with their box and settings. On Intel Macs not in a comparison with btop, which the
/// tests are too
pub fn gpu_support() -> bool {
    static OWN: OnceLock<bool> = OnceLock::new();
    GPU_SUPPORT
        || (OWN_GPU_SUPPORT && *OWN.get_or_init(|| !cfg!(test) && !crate::draw::looks_like_btop()))
}

/// btop_shared.hpp `Mem::mem_names`
pub const MEM_NAMES: [&str; 4] = ["used", "available", "cached", "free"];
/// btop_shared.hpp `Mem::swap_names`
pub const SWAP_NAMES: [&str; 2] = ["swap_used", "swap_free"];

/// btop_shared.hpp `Gpu::gpu_info_supported`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuInfoSupported {
    pub gpu_utilization: bool,
    pub mem_utilization: bool,
    pub gpu_clock: bool,
    pub mem_clock: bool,
    pub pwr_usage: bool,
    pub pwr_state: bool,
    pub temp_info: bool,
    pub mem_total: bool,
    pub mem_used: bool,
    pub pcie_txrx: bool,
    pub encoder_utilization: bool,
    pub decoder_utilization: bool,
}

impl GpuInfoSupported {
    /// What btop's Apple silicon backend reports (osx/btop_collect.cpp `AppleSilicon::collect<true>`).
    /// `gpu_clock` is "the DVFS table is not empty", which needs IORegistry; it only decides a data title.
    #[cfg_attr(
        not(all(target_os = "macos", target_arch = "aarch64")),
        allow(dead_code)
    )]
    pub const APPLE_SILICON: Self = Self {
        gpu_utilization: true,
        mem_utilization: true,
        gpu_clock: true,
        mem_clock: false,
        pwr_usage: true,
        pwr_state: false,
        temp_info: true,
        mem_total: true,
        mem_used: true,
        pcie_txrx: false,
        encoder_utilization: false,
        decoder_utilization: false,
    };

    /// `gpu_b_height_offsets[i]` from `Shared::init()`
    pub fn b_height_offset(&self) -> i32 {
        self.gpu_utilization as i32
            + self.pwr_usage as i32
            + (self.encoder_utilization || self.decoder_utilization) as i32
            + (self.mem_total || self.mem_used) as i32
                * (1 + 2 * (self.mem_total && self.mem_used) as i32
                    + 2 * self.mem_utilization as i32)
    }
}

/// The values btop keeps in `Shared::`, `Cpu::`, `Mem::` and `Gpu::` that the frame depends on.
#[derive(Clone, Debug)]
pub struct Shared {
    /// `Shared::coreCount`
    pub core_count: i32,
    /// `Cpu::cpuName`
    pub cpu_name: String,
    /// `not Cpu::get_cpuHz().empty()`
    pub has_cpu_hz: bool,
    /// `Cpu::got_sensors`, `Cpu::cpu_temp_only`
    pub got_sensors: bool,
    pub cpu_temp_only: bool,
    /// `Cpu::supports_watts`
    pub supports_watts: bool,
    /// `Cpu::has_battery`
    pub has_battery: bool,
    /// `Cpu::available_fields`
    pub available_fields: Vec<String>,
    /// `Mem::has_swap`
    pub has_swap: bool,
    /// btop's `Mem::get_totalMem()`, in bytes
    pub total_mem: u64,
    /// `Gpu::count`, `Gpu::gpu_names`, `Gpu::gpu_b_height_offsets`, and each gpu's `supported_functions`
    pub gpu_count: i32,
    pub gpu_names: Vec<String>,
    pub gpu_b_height_offsets: Vec<i32>,
    pub gpu_supported: Vec<GpuInfoSupported>,
}

impl Default for Shared {
    /// A machine with one core and nothing detected (for tests that do not care).
    fn default() -> Self {
        Self {
            core_count: 1,
            cpu_name: String::new(),
            has_cpu_hz: false,
            got_sensors: false,
            cpu_temp_only: false,
            supports_watts: false,
            has_battery: false,
            available_fields: vec!["Auto".into(), "total".into()],
            has_swap: false,
            total_mem: 0,
            gpu_count: 0,
            gpu_names: Vec::new(),
            gpu_b_height_offsets: Vec::new(),
            gpu_supported: Vec::new(),
        }
    }
}

unsafe extern "C" {
    fn sysconf(name: c_int) -> std::ffi::c_long;
    #[cfg(target_os = "macos")]
    fn sysctlbyname(
        name: *const c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> c_int;
    #[cfg(target_os = "macos")]
    fn sysctl(
        name: *const c_int,
        namelen: u32,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> c_int;
}

#[cfg(target_os = "macos")]
const SC_NPROCESSORS_ONLN: c_int = 58;
#[cfg(not(target_os = "macos"))]
const SC_NPROCESSORS_ONLN: c_int = 84;

/// sysctlbyname into a byte buffer
#[cfg(target_os = "macos")]
fn sysctl_bytes(name: &str, cap: usize) -> Option<Vec<u8>> {
    let cname = CString::new(name).ok()?;
    let mut buf = vec![0u8; cap];
    let mut size = buf.len();
    // SAFETY: the buffer is `size` bytes long; sysctlbyname writes at most that and updates size.
    let rc = unsafe {
        sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc < 0 {
        return None;
    }
    buf.truncate(size);
    Some(buf)
}

/// btop_shared.cpp `Cpu::trim_name`
pub fn trim_name(name: &str) -> String {
    use crate::tools::{s_replace, ssplit, trim};
    let mut name = name.to_string();
    let name_vec = ssplit(&name, ' ');
    let has = |s: &str| name_vec.iter().any(|n| n == s);
    let index = |s: &str| {
        name_vec
            .iter()
            .position(|n| n == s)
            .unwrap_or(name_vec.len())
    };

    if (name.contains("Xeon") || has("Duo")) && has("CPU") {
        let cpu_pos = index("CPU");
        if cpu_pos < name_vec.len() - 1 && !name_vec[cpu_pos + 1].ends_with(')') {
            name = name_vec[cpu_pos + 1].clone();
        } else {
            name.clear();
        }
    } else if has("Ryzen") {
        let ryz_pos = index("Ryzen");
        name = "Ryzen".into();
        let mut tokens = 0;
        let mut i = ryz_pos + 1;
        while i < name_vec.len() && tokens < 2 {
            let p = &name_vec[i];
            if p != "AI" && p != "PRO" && p != "H" && p != "HX" {
                tokens += 1;
            }
            name += " ";
            name += p;
            i += 1;
        }
    } else if name.contains("Intel") && has("CPU") {
        let cpu_pos = index("CPU");
        if cpu_pos < name_vec.len() - 1
            && !name_vec[cpu_pos + 1].ends_with(')')
            && name_vec[cpu_pos + 1] != "@"
        {
            name = name_vec[cpu_pos + 1].clone();
        } else {
            name.clear();
        }
    } else {
        name.clear();
    }

    if name.is_empty() && !name_vec.is_empty() {
        for n in &name_vec {
            if n == "@" {
                break;
            }
            name += n;
            name.push(' ');
        }
        name.pop();
        for replace in [
            "Processor",
            "CPU",
            "(R)",
            "(TM)",
            "Intel",
            "AMD",
            "Apple",
            "Core",
        ] {
            name = s_replace(&name, replace, "");
            name = s_replace(&name, "  ", " ");
        }
        name = trim(&name, " ").to_string();
    }
    name
}

/// osx `Cpu::get_cpuName`: `machdep.cpu.brand_string`, trimmed
pub fn get_cpu_name() -> String {
    #[cfg(target_os = "macos")]
    {
        match sysctl_bytes("machdep.cpu.brand_string", 1024) {
            Some(b) => {
                let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                trim_name(&String::from_utf8_lossy(&b[..end]))
            }
            None => String::new(),
        }
    }
    #[cfg(target_os = "linux")]
    {
        crate::collect::linux_cpu::get_cpu_name()
    }
}

/// osx `Cpu::get_cpuHz`: `HW_CPU_FREQ`, which fails on Apple silicon ("you're not allowed to know")
pub fn get_cpu_hz() -> String {
    #[cfg(target_os = "macos")]
    {
        const CTL_HW: c_int = 6;
        const HW_CPU_FREQ: c_int = 15;
        let mib = [CTL_HW, HW_CPU_FREQ];
        let mut freq: u32 = 1;
        let mut size = std::mem::size_of::<u32>();
        // SAFETY: freq is a u32 and size says so.
        let rc = unsafe {
            sysctl(
                mib.as_ptr(),
                2,
                (&mut freq as *mut u32).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc < 0 {
            return String::new();
        }
        let s = format!("{:.6}", freq as f64 / 1000.0 / 1000.0 / 1000.0);
        s.chars().take(3).collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        String::new()
    }
}

/// osx `Machine name for the Apple GPU`: `AppleSilicon::get_chip_name()` (the untrimmed brand string)
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(dead_code)
)]
pub fn get_chip_name() -> String {
    #[cfg(target_os = "macos")]
    if let Some(b) = sysctl_bytes("machdep.cpu.brand_string", 256) {
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        return String::from_utf8_lossy(&b[..end]).into_owned();
    }
    "Apple Silicon GPU".to_string()
}

/// `hw.memsize`: the bytes of memory in this Mac
#[cfg(target_os = "macos")]
pub fn get_mem_size() -> i64 {
    let bytes = sysctl_bytes("hw.memsize", 8).and_then(|b| b.try_into().ok());
    bytes.map_or(0, i64::from_ne_bytes)
}

/// Linux's `Shared::totalMem`: "MemTotal" of /proc/meminfo, in bytes
#[cfg(not(target_os = "macos"))]
pub fn get_mem_size() -> i64 {
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kib = meminfo.split_whitespace().nth(1);
    kib.and_then(|v| v.parse::<i64>().ok())
        .map_or(0, |v| v << 10)
}

/// osx `Mem::collect`'s swap check: `vm.swapusage` total > 0
fn get_has_swap() -> bool {
    #[cfg(target_os = "macos")]
    {
        // struct xsw_usage { u64 xsu_total, xsu_avail, xsu_used; u32 xsu_pagesize; bool xsu_encrypted; }
        if let Some(b) = sysctl_bytes("vm.swapusage", 32)
            && b.len() >= 8
        {
            let total = u64::from_ne_bytes(b[0..8].try_into().unwrap_or([0; 8]));
            return total > 0;
        }
        false
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::fs::read_to_string("/proc/meminfo")
            .unwrap_or_default()
            .lines()
            .find(|l| l.starts_with("SwapTotal:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|v| v > 0)
    }
}

/// btop's `Shared::coreCount`
pub fn get_core_count() -> i32 {
    // SAFETY: sysconf has no preconditions.
    unsafe { sysconf(SC_NPROCESSORS_ONLN) }.max(1) as i32
}

impl Shared {
    /// The frame-relevant part of osx `Shared::init()`.
    pub fn init(cpu: &CpuCollector, gpu: &GpuData) -> Self {
        let mut s = Self {
            core_count: get_core_count(),
            total_mem: get_mem_size().max(0) as u64,
            ..Self::default()
        };

        //? Init for namespace Cpu
        // Cpu::collect() fills the time fields it knows; available_fields gets each non-empty one. The order is
        // btop's: how its unordered_maps iterate on macOS, which the options menu shows.
        let fields: &[&str] = if cfg!(target_os = "macos") {
            &["idle", "system", "user", "nice"]
        } else {
            &[
                "user",
                "nice",
                "system",
                "idle",
                "iowait",
                "irq",
                "softirq",
                "steal",
                "guest",
                "guest_nice",
            ]
        };
        s.available_fields
            .extend(fields.iter().map(|f| f.to_string()));
        s.cpu_name = get_cpu_name();
        s.has_cpu_hz = !get_cpu_hz().is_empty();

        // osx never sets supports_watts; linux does, in update_cpu.
        s.update_cpu(cpu);

        //? Init for namespace Gpu
        s.update_gpus(gpu);

        //? Init for namespace Mem
        s.has_swap = get_has_swap();
        s
    }

    /// Take over the gpus, which are found once, at the start
    pub fn update_gpus(&mut self, data: &GpuData) {
        self.gpu_names = data.names.clone();
        self.gpu_supported = data.gpus.iter().map(|g| g.supported).collect();
        self.gpu_count = data.gpus.len() as i32;
        let heights = self.gpu_supported.iter().map(|g| g.b_height_offset());
        self.gpu_b_height_offsets = heights.collect();
        if self.gpu_count > 0 {
            self.available_fields.extend(GPU_FIELDS.map(String::from));
        }
    }

    /// Take over what the last collect found out about sensors and battery
    pub fn update_cpu(&mut self, cpu: &CpuCollector) {
        self.got_sensors = cpu.got_sensors;
        self.cpu_temp_only = cpu.cpu_temp_only;
        self.has_battery = cpu.has_battery;
        #[cfg(target_os = "linux")]
        {
            self.supports_watts = cpu.supports_watts;
            self.has_cpu_hz = !cpu.cpu_hz.is_empty();
            self.core_count = cpu.core_count() as i32;
        }
    }

    /// An Apple M4 Pro (14 cores, sensors, one GPU), for tests.
    #[cfg(test)]
    pub fn m4_pro() -> Self {
        let mut s = Self {
            core_count: 14,
            cpu_name: "M4 Pro".into(),
            got_sensors: true,
            has_swap: true,
            ..Self::default()
        };
        if GPU_SUPPORT {
            s.gpu_count = 1;
            s.gpu_names = vec!["Apple M4 Pro GPU".into()];
            s.gpu_supported = vec![GpuInfoSupported::APPLE_SILICON];
            s.gpu_b_height_offsets = vec![GpuInfoSupported::APPLE_SILICON.b_height_offset()];
        }
        s
    }
}

/// osx `system_uptime()`: seconds since `kern.boottime`
pub fn system_uptime() -> f64 {
    #[cfg(target_os = "macos")]
    {
        // struct timeval { time_t tv_sec; suseconds_t tv_usec; } (i64 + i32, padded to 16 bytes)
        if let Some(b) = sysctl_bytes("kern.boottime", 16)
            && b.len() >= 8
        {
            let boot = i64::from_ne_bytes(b[0..8].try_into().unwrap_or([0; 8]));
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            return now - boot as f64;
        }
        0.0
    }
    #[cfg(not(target_os = "macos"))]
    {
        static CLOCK_IS_IT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // The kernel sums up the idle time of every core for the file's second number, which nobody asked for. A container
        // may have a file of its own, with another time
        if *CLOCK_IS_IT.get_or_init(|| {
            let (before, file, after) = (boot_time(), uptime_file(), boot_time());
            file.is_some_and(|file| before <= file && file <= after)
        }) {
            return boot_time();
        }
        uptime_file().unwrap_or(0.0)
    }
}

#[cfg(not(target_os = "macos"))]
fn uptime_file() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    text.split_whitespace().next()?.parse().ok()
}

/// What the kernel writes into /proc/uptime: the seconds since the start, those asleep too, cut off at hundredths
#[cfg(not(target_os = "macos"))]
fn boot_time() -> f64 {
    const CLOCK_BOOTTIME: std::ffi::c_int = 7;
    (crate::usage::clock(CLOCK_BOOTTIME).as_millis() / 10) as f64 / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_name_matches_btop() {
        assert_eq!(trim_name("Apple M4 Pro"), "M4 Pro");
        assert_eq!(
            trim_name("Intel(R) Core(TM) i7-8700K CPU @ 3.70GHz"),
            "i7-8700K"
        );
        assert_eq!(
            trim_name("AMD Ryzen 9 5950X 16-Core Processor"),
            "Ryzen 9 5950X"
        );
    }

    #[test]
    fn apple_gpu_box_height_offset() {
        // 1 (utilization) + 1 (power) + 0 (enc/dec) + 1 * (1 + 2 + 2) (vram used+total, utilization) = 7
        assert_eq!(GpuInfoSupported::APPLE_SILICON.b_height_offset(), 7);
    }
}
