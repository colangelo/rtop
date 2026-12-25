// Port of the Cpu namespace of osx/btop_collect.cpp (btop v1.4.8)
// Contains code from btop-rust src/collect/macos.rs (the host_processor_info and IOPowerSources declarations).
// Copyright 2021 Aristocratos, 2026 Ēriks Remess, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The cpu collector of macOS, checked against btop's own code on scripted readings (tests/golden/cpu.tsv).
//! btop shows no cpu watts on macOS (it never sets `supports_watts`), so there are none here.

use std::collections::HashMap;
use std::ffi::{c_int, c_uint, c_void};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

use super::cf::{CFTypeRef, Owned, get_bool, get_i32};
use super::sensors::{SensorReader, Temps};
use super::smc::SmcConnection;
use super::{Battery, CpuInfo, push};
use crate::config::Config;
use crate::shared::get_cpu_hz;
use crate::tools::ssplit;

const PROCESSOR_CPU_LOAD_INFO: c_int = 2;
const SC_NPROCESSORS_ONLN: c_int = 58;
/// btop's `time_names`, in the order of `Ticks`
const TIME_NAMES: [&str; 4] = ["user", "nice", "system", "idle"];
const IDLE: usize = 3;

/// Ticks a core spent in user, nice, system and idle since boot
pub(super) type Ticks = [u32; 4];

unsafe extern "C" {
    static mach_task_self_: c_uint;
    fn mach_host_self() -> c_uint;
    fn mach_timebase_info(info: *mut Timebase) -> c_int;
    fn mach_port_deallocate(task: c_uint, name: c_uint) -> c_int;
    fn host_processor_info(
        host: c_uint,
        flavor: c_int,
        processor_count: *mut c_uint,
        processor_info: *mut *mut c_int,
        processor_info_count: *mut c_uint,
    ) -> c_int;
    fn vm_deallocate(task: c_uint, address: usize, size: usize) -> c_int;
    fn getloadavg(load_average: *mut f64, count: c_int) -> c_int;
    fn sysconf(name: c_int) -> std::ffi::c_long;
    fn sysctlbyname(
        name: *const std::ffi::c_char,
        oldp: *mut c_void,
        oldlenp: *mut usize,
        newp: *mut c_void,
        newlen: usize,
    ) -> c_int;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
    fn IOPSCopyPowerSourcesList(info: CFTypeRef) -> CFTypeRef;
    fn IOPSGetPowerSourceDescription(info: CFTypeRef, source: CFTypeRef) -> CFTypeRef;
}

/// The load of every core the kernel knows
fn read_ticks() -> Option<Vec<Ticks>> {
    let (mut cores, mut info, mut info_count) = (0, std::ptr::null_mut(), 0);
    // SAFETY: on success the kernel hands over <info>: <info_count> integers, 4 for each of the <cores> cores, which
    // are copied out and freed here. The host port's reference is given back.
    unsafe {
        let host = mach_host_self();
        let error = host_processor_info(
            host,
            PROCESSOR_CPU_LOAD_INFO,
            &mut cores,
            &mut info,
            &mut info_count,
        );
        mach_port_deallocate(mach_task_self_, host);
        if error != 0 || info.is_null() {
            return None;
        }
        let load = std::slice::from_raw_parts(info.cast::<u32>(), info_count as usize);
        // CPU_STATE_USER 0, SYSTEM 1, IDLE 2, NICE 3
        let ticks = load
            .as_chunks::<4>()
            .0
            .iter()
            .take(cores as usize)
            .map(|c| [c[0], c[3], c[1], c[2]])
            .collect();
        vm_deallocate(
            mach_task_self_,
            info as usize,
            info_count as usize * size_of::<c_int>(),
        );
        Some(ticks)
    }
}

/// Nanoseconds per tick of `mach_absolute_time`, as a fraction
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Timebase {
    pub numer: u32,
    pub denom: u32,
}

pub fn timebase() -> Option<Timebase> {
    let mut timebase = Timebase::default();
    // SAFETY: writes the two numbers.
    (unsafe { mach_timebase_info(&mut timebase) } == 0).then_some(timebase)
}

/// btop's `cputimes`: the ticks of all cores since boot, each core's in 32 bits
pub fn total_ticks() -> u64 {
    sum_ticks(&read_ticks().unwrap_or_default())
}

pub(super) fn sum_ticks(ticks: &[Ticks]) -> u64 {
    let cores = ticks
        .iter()
        .map(|c| c.iter().fold(0, |sum: u32, t| sum.wrapping_add(*t)));
    cores.map(u64::from).sum()
}

/// What the ticks were at the last collect
#[derive(Default)]
struct OldTicks {
    core_totals: Vec<i64>,
    core_idles: Vec<i64>,
    totals: i64,
    idles: i64,
    times: [i64; 4],
}

/// round(part * 100 / total) between 0 and 100. 0 / 0 is NaN, which btop's cast on arm64 and this one turn into 0
fn percent(part: i64, total: i64) -> i64 {
    ((part as f64 * 100.0 / total as f64).round() as i64).clamp(0, 100)
}

/// Turn the ticks into percentages of the time since the last collect. <width> is the cpu box's
fn add_ticks(cpu: &mut CpuInfo, old: &mut OldTicks, ticks: &[Ticks], width: i32) {
    let (mut global_totals, mut global_idles, mut times_summed) = (0i64, 0i64, [0i64; 4]);
    for (i, core) in ticks.iter().enumerate() {
        let times = core.map(i64::from);
        for (sum, time) in times_summed.iter_mut().zip(times) {
            *sum += time;
        }
        let (totals, idles) = (times.iter().sum::<i64>(), times[IDLE]);
        global_totals += totals;
        global_idles += idles;

        //? Calculate cpu total for each core
        if i >= cpu.core_percent.len() {
            break;
        }
        let calc_totals = (totals - old.core_totals[i]).max(0);
        let calc_idles = (idles - old.core_idles[i]).max(0);
        old.core_totals[i] = totals;
        old.core_idles[i] = idles;
        push(
            &mut cpu.core_percent[i],
            percent(calc_totals - calc_idles, calc_totals),
            40,
        );
    }

    let calc_totals = (global_totals - old.totals).max(1);
    let calc_idles = (global_idles - old.idles).max(1);
    let max = (width * 2).max(0) as usize;
    let mut add = |field: &str, value: i64| {
        if let Some(history) = cpu.cpu_percent.get_mut(field) {
            push(history, value, max);
        }
    };
    //? Populate cpu.cpu_percent with all fields from syscall
    for (i, field) in TIME_NAMES.into_iter().enumerate() {
        add(field, percent(times_summed[i] - old.times[i], calc_totals));
        old.times[i] = times_summed[i];
    }
    old.totals = global_totals;
    old.idles = global_idles;
    //? Total usage of cpu
    add("total", percent(calc_totals - calc_idles, calc_totals));
}

/// Leading integer of <text>, as C++ `std::stoi` reads it; None where that throws
fn stoi(text: &str) -> Option<i32> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let sign = usize::from(text.starts_with(['+', '-']));
    let digits = text[sign..].bytes().take_while(u8::is_ascii_digit).count();
    text[..sign + digits].parse().ok()
}

/// btop's `get_core_mapping` for <reported> cores from the kernel and <online> from sysconf.
/// macOS has no `core_sensors`, so btop maps every core it has to guess to 0, and lets the user map only to 0 or below.
fn core_mapping(reported: usize, online: usize, custom_map: &str) -> HashMap<i32, i32> {
    let mut core_map: HashMap<i32, i32> = (0..reported as i32).map(|i| (i, i)).collect();
    if core_map.len() < online {
        if online.is_multiple_of(2) && core_map.len() == online / 2 {
            core_map.extend((online / 2..online).map(|i| (i as i32, 0)));
        } else {
            core_map = (0..online as i32).map(|i| (i, 0)).collect();
        }
    }
    //? Apply user set custom mapping if any
    for split in ssplit(custom_map, ' ') {
        let vals = ssplit(&split, ':');
        if vals.len() != 2 {
            continue;
        }
        // btop gives up on the whole setting at the first value that is no number
        let (Some(change_id), Some(new_id)) = (stoi(&vals[0]), stoi(&vals[1])) else {
            break;
        };
        if new_id <= 0
            && let Some(id) = core_map.get_mut(&change_id)
        {
            *id = new_id;
        }
    }
    core_map
}

/// Where the temperatures come from
#[derive(Clone, Copy, Debug, PartialEq)]
enum SensorSource {
    /// btop's `macM1`
    AppleSilicon,
    /// The SMC of an Intel Mac; some number their cores from 1
    Smc { core_offset: i32 },
}

/// btop's `collect_sensors`. None when the SMC does not answer
fn collect_sensors(
    source: SensorSource,
    reader: &mut SensorReader,
    core_count: i32,
    physical_core_count: i32,
) -> Option<Temps> {
    match source {
        SensorSource::AppleSilicon => Some(reader.read()),
        SensorSource::Smc { core_offset } => {
            let smc = SmcConnection::open()?;
            let threads_per_core = (core_count / physical_core_count.max(1)).max(1);
            let cores = (0..core_count)
                .map(|core| smc.temp(core / threads_per_core + core_offset))
                .collect();
            Some(Temps {
                package: smc.temp(-1),
                cores,
            })
        }
    }
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

/// The thread that reads the sensors, which are slow: a reading shows at the update after it. btop starts a thread for
/// each reading; one that stays costs less
struct SensorThread {
    asks: SyncSender<SensorSource>,
    results: Receiver<Option<Temps>>,
    /// Readings asked for that are not back yet
    pending: usize,
}

impl SensorThread {
    /// A late reading and the one after it; more would only wait behind them
    const MAX_PENDING: usize = 2;

    fn start(mut read: impl FnMut(SensorSource) -> Option<Temps> + Send + 'static) -> Self {
        let (asks, asked) = sync_channel(Self::MAX_PENDING);
        let (send, results) = sync_channel(Self::MAX_PENDING);
        std::thread::spawn(move || {
            // both ends close with the collector
            for source in asked {
                // btop's threads end after a reading, which frees what the system's code left for later; this one stays
                // SAFETY: a pool of this thread, popped where it was pushed, and nothing of it is used after.
                let temps = unsafe {
                    let pool = objc_autoreleasePoolPush();
                    let temps = read(source);
                    objc_autoreleasePoolPop(pool);
                    temps
                };
                if send.send(temps).is_err() {
                    break;
                }
            }
        });
        Self {
            asks,
            results,
            pending: 0,
        }
    }

    /// The reading asked for last, when it is done. A late one, with a newer one asked for, is dropped as in btop.
    /// But btop waits for it to end, and this does not: a sensor service that hangs does not stop the screen
    fn take(&mut self) -> Option<Option<Temps>> {
        let mut last = None;
        while self.pending > 0 {
            last = match self.results.try_recv() {
                Ok(temps) => Some(temps),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(None), // the reading panicked
            };
            self.pending -= 1;
        }
        last
    }

    fn ask(&mut self, source: SensorSource) {
        if self.pending < Self::MAX_PENDING && self.asks.send(source).is_ok() {
            self.pending += 1;
        }
    }
}

/// Add one reading to the histories; sensors are spread evenly over the cores
fn add_temps(cpu: &mut CpuInfo, temps: &Temps, show_cores: bool) {
    push(&mut cpu.temp[0], temps.package, 20);
    if show_cores && !temps.cores.is_empty() {
        let core_count = cpu.temp.len() - 1;
        for core in 0..core_count {
            let sensor = core * temps.cores.len() / core_count;
            push(&mut cpu.temp[core + 1], temps.cores[sensor], 20);
        }
    }
}

/// btop's `get_battery`: the first power source. None when this Mac has no battery
fn read_battery() -> Option<Battery> {
    let mut battery = Battery {
        percent: -1,
        watts: -1.0,
        seconds: -1,
        status: "discharging",
    };
    // SAFETY: the Copy results are owned and checked for null; the list is an array and the description a dictionary
    // whose values have the types IOPSKeys.h gives, valid as long as <info>.
    unsafe {
        let Some(info) = Owned::new(IOPSCopyPowerSourcesInfo()) else {
            return Some(battery);
        };
        let list = Owned::new(IOPSCopyPowerSourcesList(info.as_ref()))?;
        let source = list.elements().next()?;
        let description = IOPSGetPowerSourceDescription(info.as_ref(), source);
        if description.is_null() {
            return Some(battery);
        }
        if let Some(minutes) = get_i32(description, "Time to Empty") {
            battery.seconds = i64::from(minutes) * 60;
        }
        if let Some(percent) = get_i32(description, "Current Capacity") {
            battery.percent = percent;
        }
        if get_bool(description, "Is Charging") == Some(true) {
            battery.status = "charging";
        }
        if battery.percent == 100 {
            battery.status = "full";
        }
    }
    Some(battery)
}

/// `Shared::physicalCoreCount`
fn physical_core_count() -> i32 {
    let (mut count, mut size) = (0i32, size_of::<i32>());
    // SAFETY: <count> is an i32 and <size> says so.
    unsafe {
        sysctlbyname(
            c"hw.physicalcpu".as_ptr(),
            (&raw mut count).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    count
}

/// btop's `Cpu` namespace: what it keeps between two collects
pub struct CpuCollector {
    /// btop's `current_cpu`
    pub cpu: CpuInfo,
    /// GHz, like "2.4"; empty on Apple silicon, which does not tell
    pub cpu_hz: String,
    pub got_sensors: bool,
    pub cpu_temp_only: bool,
    pub has_battery: bool,
    pub current_bat: Battery,
    pub core_mapping: HashMap<i32, i32>,
    core_count: i32,
    physical_core_count: i32,
    old: OldTicks,
    sensor_source: SensorSource,
    /// The thread takes this one with it
    sensor_reader: SensorReader,
    sensor_thread: Option<SensorThread>,
    /// The last reading that finished
    last_temps: Option<Temps>,
}

impl CpuCollector {
    /// The cpu part of btop's `Shared::init`, first collect included. <width> is the cpu box's
    pub fn new(cfg: &Config, width: i32) -> Self {
        // SAFETY: sysconf has no preconditions.
        let core_count = (unsafe { sysconf(SC_NPROCESSORS_ONLN) } as i32).max(1);
        let cores = core_count as usize;
        let mut collector = Self {
            cpu: CpuInfo::new(cores),
            cpu_hz: String::new(),
            got_sensors: false,
            cpu_temp_only: false,
            has_battery: true,
            current_bat: Battery {
                percent: 0,
                watts: 0.0,
                seconds: 0,
                status: "",
            },
            core_mapping: HashMap::new(),
            core_count,
            physical_core_count: physical_core_count(),
            old: OldTicks {
                core_totals: vec![0; cores],
                core_idles: vec![0; cores],
                ..Default::default()
            },
            sensor_source: SensorSource::Smc { core_offset: 0 },
            sensor_reader: SensorReader::default(),
            sensor_thread: None,
            last_temps: None,
        };
        collector.collect(cfg, width, false);
        collector.get_sensors(cfg);
        if !collector.cpu_temp_only {
            let reported = read_ticks().map_or(0, |t| t.len());
            if reported > 0 {
                collector.core_mapping = core_mapping(reported, cores, cfg.get_s("cpu_core_map"));
            }
        }
        collector
    }

    /// Read the core map again, after `cpu_core_map` changed
    pub fn update_core_mapping(&mut self, cfg: &Config) {
        let reported = read_ticks().map_or(0, |t| t.len());
        if reported > 0 {
            let online = self.core_count as usize;
            self.core_mapping = core_mapping(reported, online, cfg.get_s("cpu_core_map"));
        }
    }

    /// Find out which sensors this Mac has; btop does this again when its options change
    pub fn get_sensors(&mut self, cfg: &Config) -> bool {
        self.got_sensors = false;
        if cfg.get_b("show_coretemp") && cfg.get_b("check_temp") {
            let temps = self.sensor_reader.read();
            if temps.package > 0 {
                self.got_sensors = true;
                self.cpu_temp_only = temps.cores.is_empty();
                self.sensor_source = SensorSource::AppleSilicon;
            } else if let Some(smc) = SmcConnection::open()
                && smc.temp(-1) > -1
            {
                self.got_sensors = true;
                // for some macs the core offset is 1 - check if we get a sane value with 1
                if smc.temp(0) == -1 && smc.temp(1) > -1 {
                    self.sensor_source = SensorSource::Smc { core_offset: 1 };
                }
            }
        }
        self.got_sensors
    }

    fn update_sensors(&mut self, cfg: &Config) {
        self.cpu.temp_max = 95; // we have no idea how to get the critical temp
        let thread = self.sensor_thread.get_or_insert_with(|| {
            let mut reader = std::mem::take(&mut self.sensor_reader);
            let (cores, physical) = (self.core_count, self.physical_core_count);
            SensorThread::start(move |source| collect_sensors(source, &mut reader, cores, physical))
        });
        if let Some(result) = thread.take() {
            self.got_sensors &= result.is_some();
            self.last_temps = result;
        }
        if let Some(temps) = &self.last_temps {
            let apple = self.sensor_source == SensorSource::AppleSilicon;
            if apple {
                self.cpu_temp_only = temps.cores.is_empty();
            }
            add_temps(&mut self.cpu, temps, !apple || cfg.get_b("show_coretemp"));
        }
        thread.ask(self.sensor_source);
    }

    /// btop's `Cpu::collect`
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) -> &CpuInfo {
        if no_update && !self.cpu.cpu_percent["total"].is_empty() {
            return &self.cpu;
        }
        // SAFETY: the array holds the 3 values asked for.
        unsafe { getloadavg(self.cpu.load_avg.as_mut_ptr(), 3) };
        if let Some(ticks) = read_ticks() {
            add_ticks(&mut self.cpu, &mut self.old, &ticks, width);
        }
        if cfg.get_b("show_cpu_freq") {
            let hz = get_cpu_hz();
            if !hz.is_empty() {
                self.cpu_hz = hz;
            }
        }
        if cfg.get_b("check_temp") && self.got_sensors {
            self.update_sensors(cfg);
        }
        if cfg.get_b("show_battery") && self.has_battery {
            let battery = read_battery();
            self.has_battery = battery.is_some();
            self.current_bat = battery.unwrap_or(Battery {
                percent: -1,
                watts: -1.0,
                seconds: -1,
                status: "discharging",
            });
        }
        &self.cpu
    }
}

#[cfg(test)]
mod tests {
    //! Every row of tests/golden/cpu.tsv is what btop v1.4.8's own code made of these readings
    //! (tools/golden/cpu_probe.cpp).
    use super::*;
    use crate::shared::trim_name;

    fn join<'a>(values: impl IntoIterator<Item = &'a i64>) -> String {
        values
            .into_iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    fn replay(row: &[&str]) -> String {
        let num = |i: usize| row[i].parse::<usize>().unwrap();
        match row[0] {
            "trim_name" => trim_name(row[1]),
            "load" => {
                let cores = num(1);
                let mut cpu = CpuInfo::new(cores);
                let mut old = OldTicks {
                    core_totals: vec![0; cores],
                    core_idles: vec![0; cores],
                    ..Default::default()
                };
                for sample in row[3].split('|') {
                    let core = |c: &str| {
                        let ticks: Vec<u32> = c.split(',').map(|t| t.parse().unwrap()).collect();
                        Ticks::try_from(ticks).unwrap()
                    };
                    let ticks: Vec<Ticks> = sample.split(';').map(core).collect();
                    add_ticks(&mut cpu, &mut old, &ticks, num(2) as i32);
                }
                let fields = ["total", "user", "nice", "system", "idle", "iowait"];
                let fields: String = fields
                    .iter()
                    .map(|f| format!("{f}={};", join(&cpu.cpu_percent[f])))
                    .collect();
                fields
                    + &cpu
                        .core_percent
                        .iter()
                        .map(|c| format!("core={};", join(c)))
                        .collect::<String>()
            }
            "sensors" => {
                let temps = crate::collect::sensors::tests::golden(row[1]);
                format!("{}|{}", temps.package, join(&temps.cores))
            }
            "history" => {
                let (mut cpu, temps) = (
                    CpuInfo::new(num(1)),
                    crate::collect::sensors::tests::golden(row[4]),
                );
                for _ in 0..num(2) {
                    add_temps(&mut cpu, &temps, row[3] == "1");
                }
                cpu.temp.iter().map(|t| join(t) + ";").collect()
            }
            "core_map" => {
                let mut map: Vec<_> = core_mapping(num(1), num(2), row[3]).into_iter().collect();
                map.sort_unstable();
                map.iter()
                    .map(|(core, id)| format!("{core}:{id};"))
                    .collect()
            }
            name => panic!("no such row: {name}"),
        }
    }

    #[test]
    fn matches_btops_own_output() {
        let (mut rows, mut wrong) = (0, Vec::new());
        for line in include_str!("../../tests/golden/cpu.tsv").lines() {
            let (call, expected) = line.rsplit_once('\t').unwrap();
            let got = replay(&call.split('\t').collect::<Vec<_>>());
            rows += 1;
            if got != expected {
                wrong.push(format!("{call}\n  btop {expected}\n  rtop {got}"));
            }
        }
        assert!(rows > 200, "only {rows} golden rows");
        assert!(
            wrong.is_empty(),
            "{} of {rows} differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(6)].join("\n")
        );
    }

    /// A reading shows at the next update, a late one never, and nothing waits for a sensor service that hangs
    #[test]
    fn late_sensor_readings_are_dropped_without_waiting() {
        let (finish, finished) = sync_channel::<i64>(9);
        let mut thread = SensorThread::start(move |_| {
            finished.recv().ok().map(|package| Temps {
                package,
                cores: Vec::new(),
            })
        });
        let done = |thread: &mut SensorThread| {
            (0..5000).find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(1));
                thread.take()
            })
        };
        let temps = |package| Temps {
            package,
            cores: Vec::new(),
        };
        let ask = |thread: &mut SensorThread| thread.ask(SensorSource::AppleSilicon);
        assert_eq!(thread.take(), None, "nothing was asked for");
        ask(&mut thread);
        finish.send(40).unwrap();
        assert_eq!(done(&mut thread), Some(Some(temps(40))));
        assert_eq!(thread.take(), None, "a reading shows once");

        // it hangs for 10 updates: the reading that hung is dropped, and the one asked for after it counts
        for _ in 0..10 {
            ask(&mut thread);
            assert_eq!(thread.take(), None);
        }
        finish.send(41).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(thread.take(), None, "late");
        finish.send(42).unwrap();
        assert_eq!(done(&mut thread), Some(Some(temps(42))));
        assert_eq!(thread.pending, 0);

        ask(&mut thread);
        finish.send(43).unwrap();
        assert_eq!(done(&mut thread), Some(Some(temps(43))));
        // no sensors any more
        ask(&mut thread);
        drop(finish);
        assert_eq!(done(&mut thread), Some(None));
    }

    /// Print what the collector sees, in the format of `cpu_probe live`, for tools/golden/live_cpu.sh
    #[test]
    #[ignore = "reads this Mac: tools/golden/live_cpu.sh compares it with btop's own collector"]
    fn live() {
        let mut cfg = Config::new();
        cfg.set_b("show_battery", true);
        let mut cpu = CpuCollector::new(&cfg, 100);
        let load = |cpu: &CpuCollector| {
            let l = cpu.cpu.load_avg;
            format!("{:.2} {:.2} {:.2};", l[0], l[1], l[2])
        };
        let mut loads = load(&cpu);
        for _ in 0..4 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            cpu.collect(&cfg, 100, false);
            loads += &load(&cpu);
        }
        println!("LIVE name {}", crate::shared::get_cpu_name());
        println!(
            "LIVE cores {} physical {}",
            cpu.core_count, cpu.physical_core_count
        );
        println!("LIVE hz [{}]", cpu.cpu_hz);
        println!(
            "LIVE sensors {} temp_only {} temp_max {}",
            cpu.got_sensors, cpu.cpu_temp_only, cpu.cpu.temp_max
        );
        println!(
            "LIVE battery {} {:?}",
            cpu.has_battery, cpu.current_bat.percent
        );
        println!("LIVE map {}", cpu.core_mapping.len());
        println!(
            "LIVE sizes {}",
            cpu.cpu
                .temp
                .iter()
                .map(|t| t.len().to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        println!("LIVE load {loads}");
        println!(
            "LIVE temp {}",
            cpu.cpu
                .temp
                .iter()
                .map(|t| t[t.len() - 1].to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        println!("LIVE total {}", join(&cpu.cpu.cpu_percent["total"]));
        println!(
            "LIVE core {}",
            cpu.cpu
                .core_percent
                .iter()
                .map(|t| t[t.len() - 1].to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
}
