// Port of Gpu::AppleSilicon from osx/btop_collect.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The gpu of Apple silicon, checked against btop's own code on scripted readings (tests/golden/gpu.tsv).
//! btop samples every energy channel of the Mac (hundreds) and uses one; this subscribes to the two channels that count.

use std::ffi::{c_char, c_int, c_void};

use super::cf::{self, CFTypeRef, Owned, to_string};
use super::gpu::{GpuData, GpuInfo};
use super::macos::{Timebase, timebase};
use super::sensors::GpuSensors;
use crate::config::Config;
use crate::shared::{GpuInfoSupported, get_chip_name};

const HOST_VM_INFO64: c_int = 4;
/// Integers in `vm_statistics64`, as the kernel counts them (HOST_VM_INFO64_REV1)
const VM_COUNT: usize = 38;

#[link(name = "IOReport")]
unsafe extern "C" {
    fn IOReportCopyChannelsInGroup(
        group: CFTypeRef,
        subgroup: CFTypeRef,
        a: u64,
        b: u64,
        c: u64,
    ) -> CFTypeRef;
    fn IOReportMergeChannels(a: CFTypeRef, b: CFTypeRef, null: CFTypeRef);
    fn IOReportCreateSubscription(
        a: *const c_void,
        channels: CFTypeRef,
        subscribed: *mut CFTypeRef,
        id: u64,
        null: CFTypeRef,
    ) -> CFTypeRef;
    fn IOReportCreateSamples(
        subscription: CFTypeRef,
        channels: CFTypeRef,
        null: CFTypeRef,
    ) -> CFTypeRef;
    fn IOReportCreateSamplesDelta(a: CFTypeRef, b: CFTypeRef, null: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetGroup(item: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetSubGroup(item: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetChannelName(item: CFTypeRef) -> CFTypeRef;
    fn IOReportChannelGetUnitLabel(item: CFTypeRef) -> CFTypeRef;
    fn IOReportSimpleGetIntegerValue(item: CFTypeRef, index: i32) -> i64;
    fn IOReportStateGetCount(item: CFTypeRef) -> i32;
    fn IOReportStateGetNameForIndex(item: CFTypeRef, index: i32) -> CFTypeRef;
    fn IOReportStateGetResidency(item: CFTypeRef, index: i32) -> i64;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: *const c_void,
        iterator: *mut u32,
    ) -> c_int;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> c_int;
    fn IORegistryEntryGetName(entry: u32, name: *mut c_char) -> c_int;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CFTypeRef,
        allocator: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
}

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_absolute_time() -> u64;
    fn mach_host_self() -> u32;
    fn mach_port_deallocate(task: u32, name: u32) -> c_int;
    fn host_page_size(host: u32, size: *mut usize) -> c_int;
    fn host_statistics64(host: u32, flavor: c_int, info: *mut u32, count: *mut u32) -> c_int;
}

/// The two IOReport channels btop reads
#[derive(Clone, Copy, Debug, PartialEq)]
enum Channel {
    Utilization,
    Power,
}

impl Channel {
    fn of(group: &str, subgroup: &str, name: &str) -> Option<Self> {
        match (group, subgroup, name) {
            ("GPU Stats", "GPU Performance States", "GPUPH") => Some(Self::Utilization),
            ("Energy Model", _, "GPU Energy") => Some(Self::Power),
            _ => None,
        }
    }

    /// # Safety
    /// <item> is an IOReport channel.
    unsafe fn of_item(item: CFTypeRef) -> Option<Self> {
        // SAFETY: the getters return strings the item owns, or null.
        let text = |s: CFTypeRef| {
            if s.is_null() {
                String::new()
            } else {
                unsafe { to_string(s) }.unwrap_or_default()
            }
        };
        unsafe {
            Self::of(
                &text(IOReportChannelGetGroup(item)),
                &text(IOReportChannelGetSubGroup(item)),
                &text(IOReportChannelGetChannelName(item)),
            )
        }
    }
}

/// The first state that is not idle: after the last "IDLE", "OFF" or "DOWN"
fn first_active<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names
        .enumerate()
        .filter(|(_, n)| matches!(*n, "IDLE" | "OFF" | "DOWN"))
        .map(|(i, _)| i + 1)
        .last()
        .unwrap_or(0)
}

/// Percent busy, and the average clock in MHz while busy
fn utilization(
    residencies: &[i64],
    first_active: usize,
    freqs: &[u32],
) -> Option<(i64, Option<u32>)> {
    let total: i64 = residencies.iter().sum();
    let (mut active, mut weighted) = (0i64, 0f64);
    for (i, &residency) in residencies.iter().skip(first_active).enumerate() {
        active += residency;
        if let Some(&freq) = freqs.get(i).filter(|_| active > 0) {
            weighted += residency as f64 * f64::from(freq);
        }
    }
    if total <= 0 {
        return None;
    }
    let percent = ((active as f64 / total as f64 * 100.0).round() as i64).clamp(0, 100);
    let clock =
        (active > 0 && !freqs.is_empty()).then(|| (weighted / active as f64).round() as u32);
    Some((percent, clock))
}

/// With two channels btop shows the last percentage, and the last clock there was
fn merge(
    before: Option<(i64, Option<u32>)>,
    now: Option<(i64, Option<u32>)>,
) -> Option<(i64, Option<u32>)> {
    match (before, now) {
        (Some((_, clock)), Some((percent, now))) => Some((percent, now.or(clock))),
        _ => now.or(before),
    }
}

/// Watts from the energy used in <ms> milliseconds
fn power(value: i64, unit: &str, ms: u64) -> f64 {
    let mut energy = value as f64;
    if unit.contains("nJ") {
        energy /= 1e9;
    } else if unit.contains("uJ") || unit.contains("µJ") {
        energy /= 1e6;
    } else if unit.contains("mJ") {
        energy /= 1e3;
    }
    energy / (ms as f64 / 1000.0)
}

/// The frequency table in MHz: pairs of frequency and voltage, 4 bytes each
fn parse_freqs(table: &[u8]) -> Vec<u32> {
    let (pairs, _) = table.as_chunks::<8>();
    pairs
        .iter()
        .map(|p| u32::from_ne_bytes([p[0], p[1], p[2], p[3]]))
        .filter(|&freq| freq > 0)
        .map(|freq| freq / 1_000_000)
        .collect()
}

/// Bytes in use, from `vm_statistics64`
fn memory_used(vm: &[u32; VM_COUNT], page_size: i64) -> i64 {
    let [
        active,
        inactive,
        wire,
        purgeable,
        speculative,
        compressor,
        external,
    ] = [1, 2, 3, 22, 23, 32, 34].map(|i: usize| i64::from(vm[i]));
    ((active + inactive + wire + speculative + compressor - purgeable - external) * page_size)
        .max(0)
}

/// What one update reads
#[derive(Default)]
struct Reading {
    /// None when IOReport gave no sample: then btop stops before temperature and memory
    channels: Option<Channels>,
    /// Celsius, when a sensor answers
    temp: Option<i64>,
    memory_used: Option<i64>,
}

#[derive(Default)]
struct Channels {
    utilization: Option<(i64, Option<u32>)>,
    watts: Option<f64>,
}

/// The part of `AppleSilicon::collect` after the reading
fn store(gpu: &mut GpuInfo, reading: &Reading) {
    let Some(channels) = &reading.channels else {
        return;
    };
    if let Some((percent, clock)) = channels.utilization {
        if let Some(clock) = clock {
            gpu.gpu_clock_speed = clock;
        }
        gpu.totals.push_back(percent);
        gpu.mem_utilization_percent.push_back(percent);
    }
    let percent =
        |part: i64, whole: i64| ((part as f64 * 100.0 / whole as f64).round() as i64).clamp(0, 100);
    if let Some(watts) = channels.watts {
        gpu.pwr_usage = (watts * 1000.0).round() as i64;
        gpu.pwr_max_usage = gpu.pwr_max_usage.max(gpu.pwr_usage);
        gpu.pwr_totals
            .push_back(percent(gpu.pwr_usage, gpu.pwr_max_usage));
    }
    if let Some(temp) = reading.temp.filter(|&t| t > 0) {
        gpu.temp.push_back(temp);
    }
    if let Some(used) = reading.memory_used {
        gpu.mem_used = used;
        if gpu.mem_total > 0 {
            gpu.vram_totals.push_back(percent(used, gpu.mem_total));
        }
    }
}

fn new_gpu(has_freqs: bool, mem_total: i64) -> GpuInfo {
    let mut gpu = GpuInfo::new(GpuInfoSupported {
        gpu_clock: has_freqs,
        ..GpuInfoSupported::APPLE_SILICON
    });
    gpu.pwr_max_usage = 20_000; // 20W in mW
    gpu.mem_total = mem_total;
    gpu
}

fn read_freqs() -> Vec<u32> {
    let mut freqs = Vec::new();
    let Some(key) = Owned::string("voltage-states9") else {
        return freqs;
    };
    // SAFETY: IOServiceGetMatchingServices consumes the dictionary; the iterator and each entry are released; a name
    // takes at most 128 bytes; the property is owned, and checked to be data.
    unsafe {
        let mut iterator = 0;
        if IOServiceGetMatchingServices(
            0,
            IOServiceMatching(c"AppleARMIODevice".as_ptr()),
            &mut iterator,
        ) != 0
        {
            return freqs;
        }
        loop {
            let entry = IOIteratorNext(iterator);
            if entry == 0 {
                break;
            }
            let mut name = [0 as c_char; 128];
            if IORegistryEntryGetName(entry, name.as_mut_ptr()) == 0
                && std::ffi::CStr::from_ptr(name.as_ptr()) == c"pmgr"
                && let Some(table) = Owned::new(IORegistryEntryCreateCFProperty(
                    entry,
                    key.as_ref(),
                    std::ptr::null(),
                    0,
                ))
            {
                freqs.extend(parse_freqs(cf::bytes(&table)));
            }
            IOObjectRelease(entry);
        }
        IOObjectRelease(iterator);
    }
    freqs
}

/// btop's IOReport subscription state
struct IoReport {
    subscription: Owned,
    channels: Owned,
    previous: Option<Owned>,
    previous_ms: u64,
    timebase: Timebase,
    /// `first_active` of each utilization channel, whose states never change
    first_active: Vec<usize>,
}

impl IoReport {
    fn subscribe() -> Option<Self> {
        let (stats, states) = (
            Owned::string("GPU Stats")?,
            Owned::string("GPU Performance States")?,
        );
        let energy = Owned::string("Energy Model")?;
        // SAFETY: Copy and Create results are owned and checked for null; the lists hold channels.
        unsafe {
            let copy = |group: &Owned, subgroup| {
                Owned::new(IOReportCopyChannelsInGroup(
                    group.as_ref(),
                    subgroup,
                    0,
                    0,
                    0,
                ))
            };
            let (gpu, energy) = (
                copy(&stats, states.as_ref()),
                copy(&energy, std::ptr::null()),
            );
            if let (Some(gpu), Some(energy)) = (&gpu, &energy) {
                IOReportMergeChannels(gpu.as_ref(), energy.as_ref(), std::ptr::null());
            }
            let all = gpu.or(energy)?;
            let channels = cf::copy_with_list(&all, "IOReportChannels", |item| {
                Channel::of_item(item).is_some()
            })?;
            let mut subscribed = std::ptr::null();
            let subscription = Owned::new(IOReportCreateSubscription(
                std::ptr::null(),
                channels.as_ref(),
                &mut subscribed,
                0,
                std::ptr::null(),
            ))?;
            drop(Owned::new(subscribed));
            let mut report = Self {
                subscription,
                channels,
                previous: None,
                previous_ms: 0,
                timebase: timebase().unwrap_or_default(),
                first_active: Vec::new(),
            };
            report.previous = report.sample();
            report.previous_ms = report.now_ms();
            Some(report)
        }
    }

    fn sample(&self) -> Option<Owned> {
        // SAFETY: both are alive; Create hands the sample over.
        unsafe {
            Owned::new(IOReportCreateSamples(
                self.subscription.as_ref(),
                self.channels.as_ref(),
                std::ptr::null(),
            ))
        }
    }

    fn now_ms(&self) -> u64 {
        // SAFETY: reads a clock.
        let ticks = unsafe { mach_absolute_time() };
        ticks * u64::from(self.timebase.numer) / u64::from(self.timebase.denom.max(1)) / 1_000_000
    }

    fn read(&mut self, freqs: &[u32]) -> Option<Channels> {
        let current = self.sample()?;
        let now = self.now_ms();
        let ms = (now - self.previous_ms).max(1);
        let delta = self.previous.as_ref().and_then(|previous| {
            // SAFETY: two samples of one subscription; Create hands the result over.
            unsafe {
                Owned::new(IOReportCreateSamplesDelta(
                    previous.as_ref(),
                    current.as_ref(),
                    std::ptr::null(),
                ))
            }
        });
        self.previous = Some(current);
        self.previous_ms = now;
        let (mut out, mut seen) = (Channels::default(), 0);
        // SAFETY: the delta is a dictionary, and its list holds channels, which it keeps alive.
        unsafe {
            for item in cf::list(delta.as_ref()?, "IOReportChannels")? {
                match Channel::of_item(item) {
                    Some(Channel::Utilization) => {
                        let count = IOReportStateGetCount(item).max(0);
                        if count == 0 {
                            continue;
                        }
                        if self.first_active.len() == seen {
                            let name = |i| IOReportStateGetNameForIndex(item, i);
                            let text = |s: CFTypeRef| if s.is_null() { None } else { to_string(s) };
                            let names: Vec<String> = (0..count)
                                .map(|i| text(name(i)).unwrap_or_default())
                                .collect();
                            self.first_active
                                .push(first_active(names.iter().map(String::as_str)));
                        }
                        let first = self.first_active[seen];
                        seen += 1;
                        let residencies: Vec<i64> = (0..count)
                            .map(|i| IOReportStateGetResidency(item, i))
                            .collect();
                        let busy = utilization(&residencies, first, freqs);
                        out.utilization = merge(out.utilization, busy);
                    }
                    Some(Channel::Power) => {
                        let unit = IOReportChannelGetUnitLabel(item);
                        let unit = if unit.is_null() {
                            None
                        } else {
                            to_string(unit)
                        }
                        .unwrap_or_default();
                        out.watts = Some(power(IOReportSimpleGetIntegerValue(item, 0), &unit, ms));
                    }
                    None => {}
                }
            }
        }
        Some(out)
    }
}

fn read_memory_used() -> Option<i64> {
    let (mut vm, mut count, mut page_size) = ([0u32; VM_COUNT], VM_COUNT as u32, 0usize);
    // SAFETY: the kernel writes at most <count> integers; the host port's reference is given back.
    let error = unsafe {
        let host = mach_host_self();
        host_page_size(host, &mut page_size);
        let error = host_statistics64(host, HOST_VM_INFO64, vm.as_mut_ptr(), &mut count);
        mach_port_deallocate(mach_task_self_, host);
        error
    };
    (error == 0).then(|| memory_used(&vm, page_size as i64))
}

/// btop's `Gpu` collector state on Apple silicon: one gpu, or none when IOReport has nothing to offer
#[derive(Default)]
pub struct GpuCollector {
    pub data: GpuData,
    report: Option<IoReport>,
    freqs: Vec<u32>,
    sensors: GpuSensors,
}

impl GpuCollector {
    /// The gpu part of btop's `Shared::init`, first collect included
    pub fn new(cfg: &Config) -> Self {
        let mut collector = Self::default();
        if !cfg.get_s("shown_gpus").contains("apple") {
            return collector;
        }
        collector.freqs = read_freqs();
        collector.report = IoReport::subscribe();
        if collector.report.is_some() {
            let gpu = new_gpu(!collector.freqs.is_empty(), crate::shared::get_mem_size());
            collector.data.pwr_total_max += gpu.pwr_max_usage;
            collector.data.gpus.push(gpu);
            collector
                .data
                .names
                .push(format!("{} GPU", get_chip_name()));
            collector.read(cfg);
        }
        collector
    }

    fn read(&mut self, cfg: &Config) {
        let (Some(report), Some(gpu)) = (&mut self.report, self.data.gpus.first_mut()) else {
            return;
        };
        let channels = report.read(&self.freqs);
        let reading = if channels.is_some() {
            let temp = if cfg.get_b("check_temp") {
                self.sensors.read()
            } else {
                None
            };
            Reading {
                channels,
                temp,
                memory_used: read_memory_used(),
            }
        } else {
            Reading::default()
        };
        store(gpu, &reading);
    }

    /// btop's `Gpu::collect`. <width> is `Gpu::width`
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) {
        if no_update && !self.data.gpus.is_empty() {
            return;
        }
        self.read(cfg);
        self.data.finish(width);
    }

    pub fn shutdown(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One update of a golden row: "state=residency;|energy|unit|ms|sensor=temp;|vm counts"
    fn reading(text: &str, freqs: &[u32], check_temp: bool) -> Reading {
        let parts: Vec<&str> = text.split('|').collect();
        let states: Vec<(&str, i64)> = parts[0]
            .split_terminator(';')
            .map(|p| p.split_once('=').unwrap())
            .map(|(name, residency)| (name, residency.parse().unwrap()))
            .collect();
        let residencies: Vec<i64> = states.iter().map(|s| s.1).collect();
        let first = first_active(states.iter().map(|s| s.0));
        let counts: Vec<u32> = parts[5].split(',').map(|v| v.parse().unwrap()).collect();
        let mut vm = [0; VM_COUNT];
        for (at, count) in [1, 2, 3, 22, 23, 32, 34].into_iter().zip(counts) {
            vm[at] = count;
        }
        let ms: u64 = parts[3].parse().unwrap();
        Reading {
            channels: Some(Channels {
                utilization: utilization(&residencies, first, freqs),
                watts: Some(power(parts[1].parse().unwrap(), parts[2], ms.max(1))),
            }),
            temp: check_temp
                .then(|| crate::collect::sensors::tests::golden_gpu(parts[4]))
                .flatten(),
            memory_used: Some(memory_used(&vm, 16384)),
        }
    }

    fn replay(call: &[&str]) -> String {
        let (check_temp, width) = (call[0] == "1", call[1].parse().unwrap());
        let table = call[2]
            .split_terminator(',')
            .flat_map(|v| v.parse::<u32>().unwrap().to_ne_bytes());
        let freqs = parse_freqs(&table.collect::<Vec<u8>>());
        let mut data = GpuData {
            names: vec!["Apple M9 GPU".into()],
            ..Default::default()
        };
        data.gpus
            .push(new_gpu(!freqs.is_empty(), call[3].parse().unwrap()));
        data.pwr_total_max = data.gpus[0].pwr_max_usage;
        for (n, update) in call[4].split('/').enumerate() {
            store(&mut data.gpus[0], &reading(update, &freqs, check_temp));
            if n > 0 {
                data.finish(width);
            }
        }
        let g = &data.gpus[0];
        let join = |h: &std::collections::VecDeque<i64>| {
            h.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        };
        format!(
            "{};clock={},{};pwr={},{};mem={},{};totals={};vram={};power={};util={};temp={};average={};vram_total={};pwr_total={}",
            data.names[0],
            i32::from(g.supported.gpu_clock),
            g.gpu_clock_speed,
            g.pwr_usage,
            g.pwr_max_usage,
            g.mem_total,
            g.mem_used,
            join(&g.totals),
            join(&g.vram_totals),
            join(&g.pwr_totals),
            join(&g.mem_utilization_percent),
            join(&g.temp),
            join(&data.average),
            join(&data.vram_total),
            join(&data.pwr_total)
        )
    }

    /// Every row of tests/golden/gpu.tsv is what btop v1.4.8's own collector made of those readings
    #[test]
    fn matches_btops_own_output() {
        let (mut rows, mut wrong) = (0, Vec::new());
        for line in include_str!("../../tests/golden/gpu.tsv").lines() {
            let (call, expected) = line.rsplit_once('\t').unwrap();
            let got = replay(&call.split('\t').collect::<Vec<_>>());
            rows += 1;
            if got != expected {
                wrong.push(format!("{call}\n  btop {expected}\n  rtop {got}"));
            }
        }
        assert_eq!(rows, 250);
        assert!(
            wrong.is_empty(),
            "{} of {rows} differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(3)].join("\n")
        );
    }

    #[test]
    fn two_utilization_channels_give_the_last_percentage_and_the_last_clock() {
        assert_eq!(
            merge(Some((40, Some(900))), Some((0, None))),
            Some((0, Some(900)))
        );
        assert_eq!(
            merge(Some((40, Some(900))), Some((7, Some(338)))),
            Some((7, Some(338)))
        );
        assert_eq!(merge(Some((40, Some(900))), None), Some((40, Some(900))));
        assert_eq!(merge(None, Some((7, None))), Some((7, None)));
    }

    #[test]
    fn only_the_two_channels_btop_uses_are_read() {
        assert_eq!(
            Channel::of("GPU Stats", "GPU Performance States", "GPUPH"),
            Some(Channel::Utilization)
        );
        assert_eq!(
            Channel::of("Energy Model", "", "GPU Energy"),
            Some(Channel::Power)
        );
        for (group, subgroup, name) in [
            ("GPU Stats", "GPU Performance States", "BSTGPUPH"),
            ("GPU Stats", "", "GPUPH"),
            ("Energy Model", "", "GPU SRAM Energy"),
        ] {
            assert_eq!(Channel::of(group, subgroup, name), None);
        }
    }

    /// Print what the collector sees, for tools/golden/live_gpu.sh
    #[test]
    #[ignore = "reads this Mac: tools/golden/live_gpu.sh compares it with btop's own collector"]
    fn live() {
        let cfg = Config::new();
        let mut gpu = GpuCollector::new(&cfg);
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            gpu.collect(&cfg, 100, false);
        }
        let g = &gpu.data.gpus[0];
        let list = |h: &std::collections::VecDeque<i64>| {
            h.iter()
                .skip(1)
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",")
        };
        println!("LIVE name {}", gpu.data.names[0]);
        println!(
            "LIVE freqs {}",
            gpu.freqs
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        println!("LIVE supported {:?}", g.supported.b_height_offset());
        println!(
            "LIVE sizes {},{},{},{}",
            g.totals.len(),
            g.vram_totals.len(),
            g.pwr_totals.len(),
            g.temp.len()
        );
        println!("LIVE memory_total {}", g.mem_total);
        println!("LIVE memory_used {}", g.mem_used);
        println!("LIVE temp {}", super::super::gpu::last(&g.temp));
        println!("LIVE totals {}", list(&g.totals));
        println!("LIVE milliwatts {}", g.pwr_usage);
    }
}
