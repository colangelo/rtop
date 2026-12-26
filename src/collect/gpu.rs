// Port of Gpu::gpu_info from btop_shared.hpp and Gpu::collect from osx/ and linux/btop_collect.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! What the gpu collectors gather, on every system, and the averages over all gpus.

use crate::shared::GPU_SUPPORT;
use std::collections::VecDeque;

use super::push;
use crate::config::Config;
use crate::shared::GpuInfoSupported;
use crate::tools::long_x86_64;

/// The keys of btop's `gpu_info::gpu_percent`, then those of `shared_gpu_percent`: graph fields of the cpu box, in the
/// order of a hash map, which each system's C++ library has its own way with
pub const GPU_FIELDS: [&str; 6] = if cfg!(target_os = "linux") {
    FIELDS_ON_LINUX
} else {
    FIELDS_ON_MACOS
};
pub const FIELDS_ON_LINUX: [&str; 6] = [
    "gpu-vram-totals",
    "gpu-pwr-totals",
    "gpu-totals",
    "gpu-pwr-total",
    "gpu-vram-total",
    "gpu-average",
];
const FIELDS_ON_MACOS: [&str; 6] = [
    "gpu-pwr-totals",
    "gpu-vram-totals",
    "gpu-totals",
    "gpu-vram-total",
    "gpu-pwr-total",
    "gpu-average",
];

/// btop never shortens the histories while no gpu box is shown. This many are more than any graph shows
const MAX_HISTORY: usize = 4096;

/// btop's `Gpu::gpu_info`: histories, newest value last
#[derive(Clone, Debug)]
pub struct GpuInfo {
    /// `gpu_percent` "gpu-totals", "gpu-vram-totals" and "gpu-pwr-totals"
    pub totals: VecDeque<i64>,
    pub vram_totals: VecDeque<i64>,
    pub pwr_totals: VecDeque<i64>,
    /// MHz
    pub gpu_clock_speed: u32,
    /// mW
    pub pwr_usage: i64,
    pub pwr_max_usage: i64,
    pub pwr_state: i64,
    /// Celsius
    pub temp: VecDeque<i64>,
    pub temp_max: i64,
    pub mem_total: i64,
    pub mem_used: i64,
    pub mem_utilization_percent: VecDeque<i64>,
    /// MHz
    pub mem_clock_speed: i64,
    /// KB/s, negative when switched off
    pub pcie_tx: i64,
    pub pcie_rx: i64,
    pub encoder_utilization: i64,
    pub decoder_utilization: i64,
    pub supported: GpuInfoSupported,
}

impl GpuInfo {
    pub fn new(supported: GpuInfoSupported) -> Self {
        Self {
            totals: VecDeque::new(),
            vram_totals: VecDeque::new(),
            pwr_totals: VecDeque::new(),
            gpu_clock_speed: 0,
            pwr_usage: 0,
            pwr_max_usage: 255_000,
            pwr_state: 0,
            temp: [0].into(),
            temp_max: 110,
            mem_total: 0,
            mem_used: 0,
            mem_utilization_percent: [0].into(),
            mem_clock_speed: 0,
            pcie_tx: 0,
            pcie_rx: 0,
            encoder_utilization: 0,
            decoder_utilization: 0,
            supported,
        }
    }

    /// `gpu_percent[field]`, for the graphs of the cpu box
    pub fn percent(&self, field: &str) -> &VecDeque<i64> {
        match field {
            "gpu-vram-totals" => &self.vram_totals,
            "gpu-pwr-totals" => &self.pwr_totals,
            _ => &self.totals,
        }
    }
}

/// The newest value of a history; btop reads past the end of an empty one
pub fn last(history: &VecDeque<i64>) -> i64 {
    history.back().copied().unwrap_or(0)
}

/// btop's `Gpu::gpus`, `gpu_names`, `shared_gpu_percent` and `gpu_pwr_total_max`
#[derive(Clone, Debug, Default)]
pub struct GpuData {
    pub gpus: Vec<GpuInfo>,
    pub names: Vec<String>,
    pub average: VecDeque<i64>,
    pub vram_total: VecDeque<i64>,
    pub pwr_total: VecDeque<i64>,
    pub pwr_total_max: i64,
    /// The averages of btop's Linux collector: rounded, and as long as those of the utilization
    pub linux: bool,
}

impl GpuData {
    /// `shared_gpu_percent[field]`
    pub fn shared_percent(&self, field: &str) -> &VecDeque<i64> {
        match field {
            "gpu-vram-total" => &self.vram_total,
            "gpu-pwr-total" => &self.pwr_total,
            _ => &self.average,
        }
    }

    /// The part of `Gpu::collect` after the readings: averages, and histories no longer than the graphs.
    /// <width> is `Gpu::width`, 0 when no gpu box is shown
    pub fn finish(&mut self, width: i32) {
        let (mut avg, mut mem_used, mut mem_total, mut pwr) = (0, 0, 0, 0);
        let width = width.max(0) as usize;
        let keep = |history: &mut VecDeque<i64>, max: usize| {
            let max = if width == 0 { MAX_HISTORY } else { max };
            history.drain(..history.len().saturating_sub(max));
        };
        for gpu in &mut self.gpus {
            if gpu.supported.gpu_utilization {
                avg += last(&gpu.totals);
            }
            if gpu.supported.mem_used {
                mem_used += gpu.mem_used;
            }
            if gpu.supported.mem_total {
                mem_total += gpu.mem_total;
            }
            if gpu.supported.pwr_usage {
                pwr += gpu.pwr_usage;
            }
            keep(&mut gpu.totals, width * 2);
            keep(&mut gpu.mem_utilization_percent, width);
            keep(&mut gpu.pwr_totals, width);
            keep(&mut gpu.temp, 18);
            keep(&mut gpu.vram_totals, width / 2);
        }
        let max = |max| if width == 0 { MAX_HISTORY } else { max };
        let shared = if self.linux { width * 2 } else { width };
        let share = |part: i64, total: i64| match self.linux {
            true => long_x86_64((part as f64 * 100.0 / total as f64).round()),
            false => part * 100 / total,
        };
        if !self.gpus.is_empty() {
            push(
                &mut self.average,
                avg / self.gpus.len() as i64,
                max(width * 2),
            );
            if mem_total != 0 {
                push(
                    &mut self.vram_total,
                    share(mem_used, mem_total),
                    max(shared),
                );
            }
            if self.pwr_total_max != 0 {
                let percent = share(pwr, self.pwr_total_max);
                let percent = if self.linux {
                    percent.clamp(0, 100)
                } else {
                    percent
                };
                push(&mut self.pwr_total, percent, max(shared));
            }
        }
    }
}

/// When btop's runner collects gpu data to draw <which> (a box, "all" or "clock"): the cpu box may show some
/// (`gpu_in_cpu_panel`), or a gpu box is drawn. <gpu_boxes> is `Gpu::shown`.
/// Never for the clock, which is drawn every second: that would cut the next update's measurement short.
pub fn is_shown(cfg: &Config, gpu_boxes: i32, which: &str) -> bool {
    // without GPU support btop has no gpu code, and its config has no gpu keys
    if !GPU_SUPPORT || which == "clock" {
        return false;
    }
    let (upper, lower) = (cfg.get_s("cpu_graph_upper"), cfg.get_s("cpu_graph_lower"));
    lower.starts_with("gpu-")
        || lower == "Auto"
        || upper.starts_with("gpu-")
        || (gpu_boxes == 0 && cfg.get_s("show_gpu_info") != "Off")
        || which.starts_with("gpu")
        || (which == "all" && cfg.current_boxes.iter().any(|b| b.starts_with("gpu")))
}

/// Where btop is built without gpus: Intel Macs and Linux on ARM
#[derive(Default)]
pub struct GpuCollector {
    pub data: GpuData,
}

impl GpuCollector {
    pub fn new(_cfg: &Config) -> Self {
        Self::default()
    }

    pub fn collect(&mut self, _cfg: &Config, _width: i32, _no_update: bool) {}

    pub fn shutdown(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_data_is_collected_when_btop_does() {
        if !GPU_SUPPORT {
            return;
        }
        let mut cfg = Config::new();
        cfg.current_boxes = vec!["cpu".into()];
        assert!(is_shown(&cfg, 0, "all"), "the default lower graph is Auto");
        assert!(
            !is_shown(&cfg, 0, "clock"),
            "between two updates: the measurement would restart"
        );
        cfg.set_s("cpu_graph_lower", "total");
        assert!(is_shown(&cfg, 0, "all"), "the gpu line of the cpu box");
        assert!(!is_shown(&cfg, 1, "cpu"));
        cfg.set_s("show_gpu_info", "Off");
        assert!(!is_shown(&cfg, 0, "all"));
        assert!(is_shown(&cfg, 1, "gpu0"));
        cfg.current_boxes.push("gpu0".into());
        assert!(
            is_shown(&cfg, 1, "all") && !is_shown(&cfg, 1, "mem") && !is_shown(&cfg, 1, "clock")
        );
        cfg.set_s("cpu_graph_upper", "gpu-average");
        assert!(is_shown(&cfg, 1, "mem"), "btop asks whatever the box");
    }
}
