// Port of Gpu::Intel from linux/btop_collect.cpp and of linux/intel_gpu_top/intel_name_lookup_shim.c (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.
//
// The engines and their counters are a port of tools/intel_gpu_top.c of igt-gpu-tools, commit 0f02dc17
// (https://gitlab.freedesktop.org/drm/igt-gpu-tools), as btop has it:
//
// Copyright © 2007-2023 Intel Corporation
//
// Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
// documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
// rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
// persons to whom the Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice (including the next paragraph) shall be included in all copies or
// substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
// WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE AUTHORS OR
// COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
// OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

//! Intel's gpu, by the counters of the i915 driver. How they are opened and read is written from the manual of
//! perf_event_open(2) (see perf.rs). btop also opens counters that it never shows: the frequency that was asked for, the
//! time in RC6, the waits of the engines, the energy of the whole package and the memory's traffic. They are left out.

use std::path::{Path, PathBuf};

use super::nvml::percent;
use crate::collect::gpu::{GpuData, GpuInfo};
use crate::collect::linux_cpu::readfile;
use crate::shared::GpuInfoSupported;
use crate::tools::long_x86_64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Alone,
    /// The first of a group, whose values are read at once
    Leader,
    /// In the group of this counter
    After(i32),
}

/// The kernel's counters, so that a test can answer for it
pub trait Perf {
    /// A counter of the pmu <kind>. The error is errno
    fn open(&self, kind: u64, config: u64, place: Place) -> Result<i32, i32>;
    /// The time in ns that the group <leader> has run, and its values, in the order in which they were opened
    fn read(&self, leader: i32, values: &mut [u64]) -> Option<u64>;
    fn close(&self, fd: i32);
}

// linux/i915_drm.h: an engine's counter is class << 12 | instance << 4 | sample. The others follow after those, for each
// gt (a gpu has one, or a second for its media engines) with its number in the four highest bits
const OTHER: u64 = 1 << 20;
const GT_SHIFT: u32 = 60;
const ACTUAL_FREQUENCY: u64 = OTHER;
const INTERRUPTS: u64 = OTHER + 2;
const ENOENT: i32 = 2;

fn of_gt(config: u64, gt: usize) -> u64 {
    config | (gt as u64) << GT_SHIFT
}

/// `pmu_counter`: its place in its group, None if it could not be opened
#[derive(Default)]
struct Counter {
    at: Option<usize>,
    cur: u64,
    prev: u64,
}

impl Counter {
    fn sample(&mut self, values: &[u64]) {
        if let Some(at) = self.at {
            self.prev = self.cur;
            self.cur = values[at];
        }
    }
}

/// Counters that are read at once. The first that opens leads
#[derive(Default)]
struct Group {
    leader: Option<i32>,
    values: Vec<u64>,
}

impl Group {
    fn open(&mut self, perf: &impl Perf, kind: u64, config: u64) -> Counter {
        let place = self.leader.map_or(Place::Leader, Place::After);
        let Ok(fd) = perf.open(kind, config, place) else {
            return Counter::default();
        };
        self.leader.get_or_insert(fd);
        self.values.push(0);
        Counter {
            at: Some(self.values.len() - 1),
            ..Counter::default()
        }
    }

    /// The time of the values, None where there is nothing to read
    fn read(&mut self, perf: &impl Perf) -> Option<u64> {
        perf.read(self.leader?, &mut self.values)
    }
}

/// `pmu_calc`: how fast <cur> has grown in <t> seconds
fn rate(cur: u64, prev: u64, d: f64, t: f64, s: f64) -> f64 {
    let v = cur.wrapping_sub(prev) as f64 / d / t * s;
    if s == 100.0 && v > 100.0 { 100.0 } else { v }
}

/// `strtoul` with base 0 from the first 0 on, as in "event=0x1000\n"; None where there is no 0 or no file
fn event(path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let number = &text[text.find('0')?..];
    let (digits, radix) = match number
        .strip_prefix("0x")
        .or_else(|| number.strip_prefix("0X"))
    {
        Some(hex) => (hex, 16),
        None => (number, 8),
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    Some(u64::from_str_radix(&digits[..end], radix).unwrap_or(0))
}

/// `discover_engines`: the counters of the engines' busy time, by engine. None if there is no i915, or an engine without
/// a number
fn engines(events: &Path) -> Option<Vec<u64>> {
    let mut configs = Vec::new();
    for entry in std::fs::read_dir(events).ok()?.flatten() {
        let name = entry.file_name();
        // xxxN-busy
        let is_busy = name
            .to_str()
            .is_some_and(|n| n.len() >= 9 && n.ends_with("-busy"));
        if is_busy && entry.file_type().is_ok_and(|t| t.is_file()) {
            let config = event(&entry.path())?;
            if config < OTHER {
                configs.push(config);
            }
        }
    }
    configs.sort_unstable();
    Some(configs)
}

/// `rapl_parse` of the gpu's energy: the pmu, the counter and what one count is worth in Joules
fn energy(power: &Path) -> Option<(u64, u64, f64)> {
    let read = |name: &str| std::fs::read_to_string(power.join(name)).ok();
    let kind = read("type")?.trim().parse().ok()?;
    let hex = read("events/energy-gpu")?;
    let hex = hex.trim().strip_prefix("event=")?;
    let config = u64::from_str_radix(hex.trim_start_matches("0x"), 16).ok()?;
    let scale: f64 = read("events/energy-gpu.scale")?.trim().parse().ok()?;
    let has_unit = !read("events/energy-gpu.unit")?.trim().is_empty();
    (has_unit && scale != 0.0 && !scale.is_nan()).then_some((kind, config, scale))
}

/// The first entry of /sys/class/drm with Intel's vendor number, in the order in which the system lists them
fn find_intel_gpu_dir(nodes: &[PathBuf]) -> Option<&PathBuf> {
    let is_intel = |node: &&PathBuf| readfile(&node.join("device/vendor"), "") == "0x8086";
    nodes.iter().find(is_intel)
}

/// `get_intel_device_name`: "Intel Kabylake (Gen9)"
fn device_name(id: &str) -> String {
    let digits = id.trim_start_matches("0x");
    let end = digits
        .find(|c: char| !c.is_ascii_hexdigit())
        .unwrap_or(digits.len());
    let id = u64::from_str_radix(&digits[..end], 16).unwrap_or(0) as u16;
    super::intel_names::name(id)
}

pub struct Intel<P: Perf> {
    perf: P,
    /// The interrupts lead, as in btop, where a gpu without them is none
    group: Group,
    power: Group,
    busy: Vec<Counter>,
    /// Of each gt
    frequency: Vec<Counter>,
    energy: Counter,
    scale: f64,
    ts: Counter,
}

impl<P: Perf> Intel<P> {
    /// `Intel::init`. <nodes> are the entries of /sys/class/drm, <sys> is /sys
    pub fn init(perf: P, nodes: &[PathBuf], sys: &Path, data: &mut GpuData) -> Option<Self> {
        // an empty line is an id too, that of no gpu; an empty file is none
        let id = std::fs::read(find_intel_gpu_dir(nodes)?.join("device/device")).ok()?;
        if id.is_empty() {
            return None;
        }
        let id = String::from_utf8_lossy(&id);
        let configs = engines(&sys.join("devices/i915/events"))?;

        // `pmu_init`
        let kind = readfile(&sys.join("bus/event_source/devices/i915/type"), "0");
        let kind = kind.parse().unwrap_or(0);
        let gts = num_gts(&perf, kind)?;
        let mut group = Group::default();
        group.open(&perf, kind, INTERRUPTS).at?;
        let frequency = (0..gts)
            .map(|gt| group.open(&perf, kind, of_gt(ACTUAL_FREQUENCY, gt)))
            .collect();
        let busy = configs
            .iter()
            .map(|&config| group.open(&perf, kind, config))
            .collect();
        let mut power = Group::default();
        let (energy, scale) = match energy(&sys.join("devices/power")) {
            Some((kind, config, scale)) => (power.open(&perf, kind, config), scale),
            None => (Counter::default(), 0.0),
        };
        let mut intel = Self {
            perf,
            group,
            power,
            busy,
            frequency,
            energy,
            scale,
            ts: Counter {
                at: Some(0),
                ..Counter::default()
            },
        };
        intel.sample()?;

        let mut gpu = GpuInfo::new(GpuInfoSupported {
            gpu_utilization: true,
            gpu_clock: true,
            pwr_usage: true,
            ..GpuInfoSupported::default()
        });
        gpu.pwr_max_usage = 10_000; //? 10W
        intel.collect(&mut gpu);
        data.gpus.push(gpu);
        data.names.push(device_name(&id));
        Some(intel)
    }

    /// `pmu_sample`. None where the kernel gives nothing: btop ends there
    fn sample(&mut self) -> Option<()> {
        let time = self.group.read(&self.perf)?;
        self.ts.sample(&[time]);
        for counter in self.frequency.iter_mut().chain(&mut self.busy) {
            counter.sample(&self.group.values);
        }
        if self.power.read(&self.perf).is_some() {
            self.energy.sample(&self.power.values);
        }
        Some(())
    }

    /// `Intel::collect`
    pub fn collect(&mut self, gpu: &mut GpuInfo) {
        if self.sample().is_none() {
            return;
        }
        let t = self.ts.cur.wrapping_sub(self.ts.prev) as f64 / 1e9;

        let of_engine = |busy: &Counter| rate(busy.cur, busy.prev, 1e9, t, 100.0);
        let max_util = self.busy.iter().map(of_engine).fold(0.0, |max, util| {
            if util > max { util } else { max } // not f64::max: NaN never wins here
        });
        gpu.totals.push_back(long_x86_64(f64::round(max_util)));

        let watts = rate(self.energy.cur, self.energy.prev, 1.0, t, self.scale);
        gpu.pwr_usage = long_x86_64((watts * 1000.0).round());
        gpu.pwr_max_usage = gpu.pwr_max_usage.max(gpu.pwr_usage);
        gpu.pwr_totals
            .push_back(percent(gpu.pwr_usage, gpu.pwr_max_usage).clamp(0, 100));

        let average = |of: fn(&Counter) -> u64| {
            let sum = self.frequency.iter().map(of).fold(0u64, u64::wrapping_add);
            sum / self.frequency.len() as u64
        };
        let megahertz = rate(average(|c| c.cur), average(|c| c.prev), 1.0, t, 1.0);
        gpu.gpu_clock_speed = long_x86_64(megahertz.round()) as u32;
    }

    pub fn shutdown(self) {
        for leader in [self.group.leader, self.power.leader].into_iter().flatten() {
            self.perf.close(leader);
        }
    }
}

/// `get_num_gts`: how many gts have a counter of interrupts. The first that is missing answers ENOENT; any other error, as
/// for a user without the right to such counters, means no gpu
fn num_gts(perf: &impl Perf, kind: u64) -> Option<usize> {
    for gt in 0..1 << (64 - GT_SHIFT) {
        match perf.open(kind, of_gt(INTERRUPTS, gt), Place::Alone) {
            Ok(fd) => perf.close(fd),
            Err(ENOENT) if gt > 0 => return Some(gt),
            Err(_) => return None,
        }
    }
    Some(1 << (64 - GT_SHIFT))
}
