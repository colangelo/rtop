// Port of Cpu::cpu_info from btop_shared.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! What the collectors gather, and one collector module per system.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};

#[cfg(target_os = "linux")]
pub use linux_cpu::CpuCollector;
#[cfg(target_os = "macos")]
pub use macos::CpuCollector;
pub use mem::MemCollector;
pub use net::NetCollector;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub use none::CpuCollector;

#[cfg(target_os = "linux")]
pub use linux_proc::ProcCollector;
#[cfg(target_os = "macos")]
pub use macos_proc::ProcCollector;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub use proc::ProcCollector;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use apple_gpu::GpuCollector;
#[cfg(not(any(
    target_os = "macos",
    all(target_os = "linux", any(target_arch = "x86_64", rtop_gpu))
)))]
pub use gpu::GpuCollector;
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", rtop_gpu)))]
pub use linux_gpu::GpuCollector;
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub use mac_gpu::GpuCollector;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod apple_gpu;
#[cfg(target_os = "macos")]
mod cf;
pub mod gpu;
/// Built on macOS too when testing: it only reads files
#[cfg(any(target_os = "linux", test))]
pub mod linux_cpu;
#[cfg(any(target_os = "linux", test))]
mod linux_files;
/// The gpus of Linux: built on every system when testing, where the test answers for the libraries
#[cfg(any(all(target_os = "linux", any(target_arch = "x86_64", rtop_gpu)), test))]
mod linux_gpu;
#[cfg(any(target_os = "linux", test))]
pub mod linux_mem;
#[cfg(any(target_os = "linux", test))]
pub mod linux_net;
#[cfg(any(target_os = "linux", test))]
pub mod linux_proc;
/// The gpus of Intel Macs: built on every Mac when testing
#[cfg(all(target_os = "macos", any(target_arch = "x86_64", test)))]
mod mac_gpu;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub mod macos_proc;
pub mod mem;
pub mod net;
pub mod proc;
pub mod replay;
#[cfg(target_os = "macos")]
pub mod sensors;
#[cfg(target_os = "macos")]
pub mod smc;

/// The keys of `CpuInfo::cpu_percent`. macOS fills the first five.
pub const CPU_FIELDS: [&str; 11] = [
    "total",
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
];

/// btop's `Cpu::cpu_info`: histories, newest value last
#[derive(Clone, Debug)]
pub struct CpuInfo {
    pub cpu_percent: HashMap<&'static str, VecDeque<i64>>,
    pub core_percent: Vec<VecDeque<i64>>,
    /// The package first, then every core; celsius
    pub temp: Vec<VecDeque<i64>>,
    pub temp_max: i64,
    pub load_avg: [f64; 3],
    pub usage_watts: f32,
    pub active_cpus: Option<Vec<i32>>,
    /// btop's `Cpu::container_engine`, found on Linux only
    pub container_engine: Option<String>,
}

impl CpuInfo {
    pub fn new(core_count: usize) -> Self {
        Self {
            cpu_percent: CPU_FIELDS.map(|f| (f, VecDeque::new())).into(),
            core_percent: vec![VecDeque::new(); core_count],
            temp: vec![VecDeque::new(); core_count + 1],
            temp_max: 0,
            load_avg: [0.0; 3],
            usage_watts: 0.0,
            active_cpus: None,
            container_engine: None,
        }
    }
}

/// btop's `Cpu::current_bat`
#[derive(Clone, Debug, PartialEq)]
pub struct Battery {
    pub percent: i32,
    pub watts: f32,
    pub seconds: i64,
    pub status: &'static str,
}

/// Add <value> to a history that keeps at most <max> values
fn push(history: &mut VecDeque<i64>, value: i64, max: usize) {
    history.push_back(value);
    while history.len() > max {
        history.pop_front();
    }
}

/// Systems without a collector: no values, for which btop draws no cpu box
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod none {
    use super::{Battery, CpuInfo};
    use crate::config::Config;

    pub struct CpuCollector {
        pub cpu: CpuInfo,
        pub cpu_hz: String,
        pub got_sensors: bool,
        pub cpu_temp_only: bool,
        pub has_battery: bool,
        pub current_bat: Battery,
    }

    impl CpuCollector {
        pub fn new(_cfg: &Config, _width: i32) -> Self {
            Self {
                cpu: CpuInfo::new(1),
                cpu_hz: String::new(),
                got_sensors: false,
                cpu_temp_only: false,
                has_battery: false,
                current_bat: Battery {
                    percent: 0,
                    watts: 0.0,
                    seconds: 0,
                    status: "",
                },
            }
        }

        pub fn collect(&mut self, _cfg: &Config, _width: i32, _no_update: bool) -> &CpuInfo {
            &self.cpu
        }
    }
}
