// Port of Gpu::Asysfs from linux/btop_collect.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! AMD's gpus without a library, from the files of the amdgpu driver: for a card that ROCm does not list, or a system
//! without ROCm.

use std::path::{Path, PathBuf};

use super::nvml::percent;
use crate::collect::gpu::{GpuData, GpuInfo};
use crate::collect::linux_cpu::{readfile, stol};
use crate::shared::GpuInfoSupported;

/// `device_paths`
struct Card {
    device: PathBuf,
    hwmon: PathBuf,
    /// Empty if no power sensor
    power: Option<PathBuf>,
    pci_device_id: u32,
    has_temp: bool,
    has_freq: bool,
    has_busy: bool,
    has_vram: bool,
}

pub struct AmdSysfs {
    cards: Vec<Card>,
}

/// Read a file with a single number, 0 where there is none
fn read_ll(path: &Path) -> i64 {
    stol(&readfile(path, "0")).unwrap_or(0)
}

/// `std::stoul` with base 0, which knows 0x and a leading 0; None where that throws
fn stoul(text: &str) -> Option<u64> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_hexdigit()));
    let (digits, radix) = match hex {
        Some(hex) => (hex, 16),
        None if text.starts_with('0') => (text, 8),
        None => (text, 10),
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let value = u64::from_str_radix(&digits[..end], radix).ok()?;
    Some(if negative {
        value.wrapping_neg()
    } else {
        value
    })
}

/// Match cardN (no '-', all digits after "card"). Skips card1-DP-1, renderD*, etc.
fn is_card_node(name: &str) -> bool {
    name.strip_prefix("card")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Pick the first directory under <device>/hwmon, or an empty path if none
fn find_hwmon(device: &Path) -> PathBuf {
    std::fs::read_dir(device.join("hwmon"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .unwrap_or_default()
}

impl Card {
    /// The card at <node> of /sys/class/drm, if amdgpu drives it and it has something to read
    fn find(node: &Path) -> Option<Self> {
        let device = node.join("device");
        //? Vendor must be exactly 0x1002 (AMD)
        if !device.exists()
            || readfile(&device.join("vendor"), "").trim_end_matches(' ') != "0x1002"
        {
            return None;
        }
        //? Driver must be amdgpu (rules out radeon-driver-only legacy GPUs)
        let driver = std::fs::read_link(device.join("driver")).ok()?;
        if driver.file_name()? != "amdgpu" {
            return None;
        }
        let hwmon = find_hwmon(&device);
        let sensor = |name: &str| {
            let path = hwmon.join(name);
            (hwmon != Path::new("") && path.exists()).then_some(path)
        };
        let card = Self {
            pci_device_id: stoul(&readfile(&device.join("device"), "0")).unwrap_or(0) as u32,
            has_busy: device.join("gpu_busy_percent").exists(),
            has_vram: device.join("mem_info_vram_total").exists(),
            has_temp: sensor("temp1_input").is_some(),
            has_freq: sensor("freq1_input").is_some(),
            //? Prefer power1_average (filtered, EMA) over power1_input (instantaneous)
            power: sensor("power1_average").or_else(|| sensor("power1_input")),
            hwmon,
            device,
        };
        //? Skip cards with no readable signals: virtual GPUs, fresh-bound devices
        let is_readable = card.has_busy
            || card.has_vram
            || card.has_temp
            || card.has_freq
            || card.power.is_some();
        is_readable.then_some(card)
    }

    fn supported(&self) -> GpuInfoSupported {
        GpuInfoSupported {
            gpu_utilization: self.has_busy,
            gpu_clock: self.has_freq,
            pwr_usage: self.power.is_some(),
            temp_info: self.has_temp,
            mem_total: self.has_vram,
            mem_used: self.has_vram,
            ..GpuInfoSupported::default()
        }
    }

    fn read(&self, gpu: &mut GpuInfo) {
        if self.has_busy {
            gpu.totals
                .push_back(read_ll(&self.device.join("gpu_busy_percent")).clamp(0, 100));
        }
        if self.has_temp {
            gpu.temp
                .push_back(read_ll(&self.hwmon.join("temp1_input")) / 1000);
        }
        if let Some(power) = &self.power {
            gpu.pwr_usage = read_ll(power) / 1000;
            gpu.pwr_max_usage = gpu.pwr_max_usage.max(gpu.pwr_usage);
            if gpu.pwr_max_usage > 0 {
                gpu.pwr_totals
                    .push_back(percent(gpu.pwr_usage, gpu.pwr_max_usage).clamp(0, 100));
            }
        }
        if self.has_freq {
            gpu.gpu_clock_speed = (read_ll(&self.hwmon.join("freq1_input")) / 1_000_000) as u32;
        }
        if self.has_vram {
            gpu.mem_total = read_ll(&self.device.join("mem_info_vram_total"));
            gpu.mem_used = read_ll(&self.device.join("mem_info_vram_used"));
            if gpu.mem_total > 0 {
                gpu.vram_totals
                    .push_back(percent(gpu.mem_used, gpu.mem_total).clamp(0, 100));
            }
        }
    }
}

impl AmdSysfs {
    /// `Asysfs::init`: the cards among <nodes> go to the end of <data>
    pub fn init(nodes: &[PathBuf], data: &mut GpuData) -> Option<Self> {
        let is_card = |node: &&PathBuf| {
            let name = node.file_name().and_then(|name| name.to_str());
            name.is_some_and(is_card_node)
        };
        let nodes = nodes.iter().filter(is_card);
        let cards: Vec<Card> = nodes.filter_map(|node| Card::find(node)).collect();
        for card in &cards {
            let mut gpu = GpuInfo::new(card.supported());
            gpu.pwr_max_usage = 0; // the highest value seen sets the scale
            card.read(&mut gpu);
            data.gpus.push(gpu);
            data.names
                .push(format!("AMD GPU (1002:{:04x})", card.pci_device_id));
        }
        (!cards.is_empty()).then_some(Self { cards })
    }

    pub fn device_count(&self) -> usize {
        self.cards.len()
    }

    /// `Asysfs::collect<0>`. <gpus> are this collector's own
    pub fn collect(&self, gpus: &mut [GpuInfo]) {
        for (card, gpu) in self.cards.iter().zip(gpus) {
            card.read(gpu);
        }
    }
}
