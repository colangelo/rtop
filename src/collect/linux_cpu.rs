// Port of the Cpu namespace of linux/btop_collect.cpp and of detect_container() in btop_shared.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The cpu collector of Linux. Every file is read below `root`, "/" in the program, so the tests can write their own
//! `/proc` and `/sys`. It is built on macOS for the tests only.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_int, c_long};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::linux_files::{Attributes, Kept, read as read_file};
use super::{Battery, CpuInfo, push};
use crate::config::Config;
use crate::shared::trim_name;
use crate::tools::{ssplit, to_int, to_long};

#[cfg(target_os = "macos")]
const SC_NPROCESSORS_ONLN: c_int = 58;
#[cfg(not(target_os = "macos"))]
const SC_NPROCESSORS_ONLN: c_int = 84;

unsafe extern "C" {
    fn getloadavg(load_average: *mut f64, count: c_int) -> c_int;
    fn sysconf(name: c_int) -> c_long;
}

/// btop's `time_names`, in the order of the columns of /proc/stat
const TIME_NAMES: [&str; 10] = [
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

/// No machine has more: a larger number in a file of the kernel is no core, and room for it would take all memory
const MOST_CORES: i32 = 1 << 16;

/// Where RAPL counts the energy the package used, in microjoules
const RAPL: &str = "sys/class/powercap/intel-rapl:0/energy_uj";

/// btop's `Tools::readfile`: the lines of a file joined, or <fallback> for a file that is missing or empty
pub fn readfile(path: &Path, fallback: &str) -> String {
    let mut bytes = Vec::new();
    let opened = read_file(path, &mut bytes);
    joined(opened.map(|()| &bytes[..]), fallback)
}

fn joined(bytes: Option<&[u8]>, fallback: &str) -> String {
    let mut bytes = bytes.unwrap_or_default().to_vec();
    bytes.retain(|&b| b != b'\n');
    if bytes.is_empty() {
        fallback.into()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Leading integer of <text>, as C++ `std::stoll` reads it; None where that throws
pub fn stol(text: &str) -> Option<i64> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let sign = usize::from(text.starts_with(['+', '-']));
    let digits = text[sign..].bytes().take_while(u8::is_ascii_digit).count();
    text[..sign + digits].parse().ok()
}

/// Leading number of <text>, as C++ `std::stod` reads it; None where that throws
fn stod(text: &str) -> Option<f64> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let number = |c: char| c.is_ascii_digit() || "+-.eE".contains(c);
    let end = text.find(|c| !number(c)).unwrap_or(text.len());
    (1..=end).rev().find_map(|n| text[..n].parse().ok())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The entries of a directory in the order the system lists them, as `fs::directory_iterator` gives them
fn entries(dir: &Path) -> Option<Vec<PathBuf>> {
    std::fs::read_dir(dir)
        .ok()?
        .map(|e| e.ok().map(|e| e.path()))
        .collect()
}

fn append(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_os_string();
    path.push(suffix);
    path.into()
}

/// A place in a file that is read the way C++ streams read it
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// `ignore(SSmax, <delim>)`
    fn ignore_past(&mut self, delim: u8) {
        let rest = &self.data[self.pos.min(self.data.len())..];
        self.pos += rest
            .iter()
            .position(|&c| c == delim)
            .map_or(rest.len(), |i| i + 1);
    }

    /// `getline(stream, s, <delim>)`
    fn until(&mut self, delim: u8) -> &'a [u8] {
        let data = self.data;
        let start = self.pos.min(data.len());
        self.ignore_past(delim);
        let end = self.pos;
        let found = end > start && data[end - 1] == delim;
        &data[start..end - usize::from(found)]
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }

    /// `stream >> string`
    fn word(&mut self) -> Option<&'a [u8]> {
        self.skip_space();
        let data = self.data;
        let start = self.pos;
        while self.peek().is_some_and(|c| !c.is_ascii_whitespace()) {
            self.pos += 1;
        }
        (self.pos > start).then(|| &data[start..self.pos])
    }

    /// `stream >> int` or `>> double`: the number at this place, None where the stream fails
    fn number(&mut self, decimals: bool) -> Option<f64> {
        // a caller that stepped over a byte of a truncated line stands past the end
        self.pos = self.pos.min(self.data.len());
        self.skip_space();
        let start = self.pos;
        while self.peek().is_some_and(|c| {
            c.is_ascii_digit() || c == b'-' || c == b'+' || (decimals && c == b'.')
        }) {
            self.pos += 1;
        }
        std::str::from_utf8(&self.data[start..self.pos])
            .ok()?
            .parse()
            .ok()
    }
}

/// btop's `capitalize`
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_ascii_uppercase().to_string() + chars.as_str()
    })
}

/// btop's `get_cpuName`: "model name" of /proc/cpuinfo, else the name of an arm device
fn cpu_name(root: &Path) -> String {
    let Ok(data) = std::fs::read(root.join("proc/cpuinfo")) else {
        return String::new();
    };
    let mut cpuinfo = Cursor::new(&data);
    let mut name = String::new();
    let mut found = false;
    while !cpuinfo.eof() {
        if cpuinfo.until(b':').starts_with(b"model name") {
            found = !cpuinfo.eof();
            break;
        }
        cpuinfo.ignore_past(b'\n');
    }
    if found {
        cpuinfo.pos += 1;
        name = String::from_utf8_lossy(cpuinfo.until(b'\n')).into_owned();
    } else if let Some(devices) = entries(&root.join("sys/devices")) {
        let arm = devices
            .iter()
            .map(|d| file_name(d))
            .find(|n| n.starts_with("arm"));
        if let Some(arm) = arm {
            let parts = ssplit(&arm, '_');
            return match parts.len() {
                0 | 1 => capitalize(&arm),
                2 => capitalize(&parts[1]),
                _ => format!("{} {}", capitalize(&parts[1]), capitalize(&parts[2])),
            };
        }
    }
    trim_name(&name)
}

pub fn get_cpu_name() -> String {
    cpu_name(Path::new("/"))
}

/// btop's `detect_container`: the engine whose name stands in the cpu box's title line
fn detect_container(root: &Path) -> Option<String> {
    if root.join("run/.containerenv").exists() {
        return Some("podman".into());
    }
    if root.join(".dockerenv").exists() {
        return Some("docker".into());
    }
    let systemd = std::fs::read(root.join("run/systemd/container")).ok();
    let word = |data: Vec<u8>| {
        String::from_utf8_lossy(Cursor::new(&data).word().unwrap_or_default()).into_owned()
    };
    root.join("run/systemd/container")
        .exists()
        .then(|| systemd.map(word).unwrap_or_default())
}

/// One temperature sensor
#[derive(Clone, Debug)]
struct Sensor {
    path: PathBuf,
    temp: i64,
    crit: i64,
}

/// The files of one battery
#[derive(Clone, Debug, Default)]
struct BatteryFiles {
    base_dir: PathBuf,
    energy_now: Option<PathBuf>,
    charge_now: Option<PathBuf>,
    energy_full: Option<PathBuf>,
    charge_full: Option<PathBuf>,
    power_now: Option<PathBuf>,
    current_now: Option<PathBuf>,
    voltage_now: Option<PathBuf>,
    online: Option<PathBuf>,
    is_battery: bool,
    use_energy_or_charge: bool,
    use_power: bool,
}

/// What /proc/stat said at the last collect
#[derive(Default)]
struct OldTimes {
    core_totals: Vec<i64>,
    core_idles: Vec<i64>,
    totals: i64,
    idles: i64,
    fields: [i64; 10],
}

/// round(part * 100 / total) between 0 and 100
fn percent(part: i64, total: i64) -> i64 {
    ((part as f64 * 100.0 / total as f64).round() as i64).clamp(0, 100)
}

/// Make room for core <core>, one btop had not counted
fn grow(cpu: &mut CpuInfo, old: &mut OldTimes, core: usize) {
    while cpu.core_percent.len() <= core {
        old.core_totals.push(0);
        old.core_idles.push(0);
        cpu.core_percent.push(Default::default());
    }
}

/// The part of btop's `collect` that turns /proc/stat into percentages. <cores> is btop's `coreCount`, <width> the
/// cpu box's. None where btop gives up: no cpu line, or one with less than four numbers
fn add_stat(
    cpu: &mut CpuInfo,
    old: &mut OldTimes,
    stat: &str,
    cores: usize,
    width: i32,
) -> Option<()> {
    let mut lines = stat.lines().peekable();
    let mut target = cores as i64;
    let mut i = 0i64;
    loop {
        let more = lines.peek().is_some_and(|l| l.starts_with('c'));
        if !(i <= target || more) {
            break;
        }
        //? Make sure to add zero value for missing core values if at end of file
        if !more {
            let core = usize::try_from(i - 1).ok()?;
            grow(cpu, old, core);
            push(&mut cpu.core_percent[core], 0, 40);
            i += 1;
            continue;
        }
        let mut words = lines.next()?.split_ascii_whitespace();
        let name = words.next()?;
        if i > 0 {
            let cpu_num = stol(name.get(3..)?).filter(|&n| n < i64::from(MOST_CORES))?;
            if cpu_num >= target - 1 {
                target = cpu_num + 1;
            }
            //? Add zero value for core if core number is missing from /proc/stat
            while i - 1 < cpu_num {
                let core = (i - 1) as usize;
                grow(cpu, old, core);
                push(&mut cpu.core_percent[core], 0, 40);
                i += 1;
            }
        }
        //? 0=user, 1=nice, 2=system, 3=idle, 4=iowait, 5=irq, 6=softirq, 7=steal, 8=guest, 9=guest_nice
        let times: Vec<i64> = words.map_while(|w| w.parse().ok()).collect();
        if times.len() < 4 {
            return None;
        }
        //? Subtract fields 8-9 and any future unknown fields
        let sum = |times: &[i64]| times.iter().fold(0i64, |sum, &t| sum.wrapping_add(t));
        let totals = sum(&times[..times.len().min(8)]).max(0);
        //? Add iowait field if present
        let idles = sum(&times[3..times.len().min(5)]).max(0);

        if i == 0 {
            let calc_totals = (totals - old.totals).max(1);
            let calc_idles = (idles - old.idles).max(0);
            old.totals = totals;
            old.idles = idles;
            let max = (width * 2).max(0) as usize;
            let mut add = |field: &str, value: i64| {
                if let Some(history) = cpu.cpu_percent.get_mut(field) {
                    push(history, value, max);
                }
            };
            add("total", percent(calc_totals - calc_idles, calc_totals));
            for (ii, (&val, field)) in times.iter().zip(TIME_NAMES).enumerate() {
                add(
                    field,
                    percent(val.wrapping_sub(old.fields[ii]), calc_totals),
                );
                old.fields[ii] = val;
            }
        } else {
            let core = (i - 1) as usize;
            grow(cpu, old, core);
            let calc_totals = (totals - old.core_totals[core]).max(1);
            let calc_idles = (idles - old.core_idles[core]).max(0);
            old.core_totals[core] = totals;
            old.core_idles[core] = idles;
            push(
                &mut cpu.core_percent[core],
                percent(calc_totals - calc_idles, calc_totals),
                40,
            );
        }
        i += 1;
    }
    Some(())
}

/// btop's `detect_active_cpus`: the cores the cgroup lets us use
fn active_cpus(files: &mut Attributes, root: &Path, cores: usize) -> Vec<i32> {
    let buf = files.read(&root.join("sys/fs/cgroup/cpuset.cpus.effective"));
    let buf = std::str::from_utf8(buf.unwrap_or_default()).unwrap_or_default();
    if buf.is_empty() {
        return (0..cores as i32).collect();
    }
    let to_int = |s: &str| {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        s[..digits].parse().unwrap_or(0).min(MOST_CORES)
    };
    buf.split(',')
        .flat_map(|range| match range.split_once('-') {
            Some((start, end)) => to_int(start)..to_int(end) + 1,
            None => to_int(range)..to_int(range) + 1,
        })
        .take(MOST_CORES as usize)
        .collect()
}

/// btop's `normalize_frequency`, from MHz
fn normalize_frequency(hz: f64) -> String {
    let short = |value: f64, unit: &str| {
        let mut s = format!("{value:.1}");
        s.truncate(3);
        if s.ends_with('.') {
            s.pop();
        }
        s + unit
    };
    if hz > 999_999.0 {
        short(hz / 1_000_000.0, " THz")
    } else if hz > 999.0 {
        short(hz / 1_000.0, " GHz")
    } else {
        format!("{hz:.0} MHz")
    }
}

/// The first "cpu MHz" of /proc/cpuinfo, 0 where there is none. It reads no further than that line: the kernel
/// writes the file as it is read, and on a machine without cpufreq this runs at every update
fn cpuinfo_mhz(mut input: impl BufRead) -> f64 {
    let mut line = Vec::new();
    let mut next = |line: &mut Vec<u8>| {
        line.clear();
        input.read_until(b'\n', line).is_ok_and(|read| read > 0)
    };
    // btop looks at no first line
    if !next(&mut line) {
        return 0.0;
    }
    while next(&mut line) {
        if !matches!(line.first(), Some(b'c' | b'C')) {
            continue;
        }
        // btop's `ignore(SSmax, ' ')` runs on into the next lines when this one has no space
        let space = loop {
            if let Some(space) = line.iter().position(|&c| c == b' ') {
                break space;
            }
            if !next(&mut line) {
                return 0.0;
            }
        };
        if line.get(space + 1) == Some(&b'M') {
            let mut rest = line[space + 1..].to_vec();
            loop {
                let mut value = Cursor::new(&rest);
                value.ignore_past(b':');
                value.pos += 1;
                value.skip_space();
                if !value.eof() || !next(&mut line) {
                    return value.number(true).unwrap_or(0.0);
                }
                rest.extend_from_slice(&line);
            }
        }
    }
    0.0
}

/// btop's `get_core_mapping`, once it is known that there are <num_sensors> core sensors
fn core_mapping(
    cpuinfo: &[u8],
    cores: usize,
    num_sensors: i32,
    custom_map: &str,
) -> HashMap<i32, i32> {
    let (cores, sensors) = (cores as i32, num_sensors.max(1));
    let mut core_map = HashMap::new();

    //? Try to get core mapping from /proc/cpuinfo
    let mut input = Cursor::new(cpuinfo);
    let (mut cpu, mut max_core) = (0, 0);
    let mut cpu_to_core = HashMap::new();
    while let Some(word) = input.word() {
        if word == b"processor" {
            input.ignore_past(b':');
            let Some(n) = input.number(false) else { break };
            cpu = n as i32;
        } else if word.starts_with(b"core") {
            input.ignore_past(b':');
            let Some(n) = input.number(false) else { break };
            cpu_to_core.insert(cpu, n as i32);
            max_core = max_core.max(n as i32);
        }
        input.ignore_past(b'\n');
    }
    //? Divide core ID space evenly across sensors
    for (cpu_id, core_id) in cpu_to_core {
        core_map.insert(cpu_id, core_id * num_sensors / (max_core + 1));
    }

    //? If core mapping from cpuinfo was incomplete try to guess remainder, if missing completely, map 0-0 1-1 2-2 etc.
    if (core_map.len() as i32) < cores {
        if cores % 2 == 0 && core_map.len() as i32 == cores / 2 {
            //? SMT siblings mirror their first half of cores.
            for i in 0..cores / 2 {
                let sensor = core_map.get(&i).copied().unwrap_or(i % sensors);
                core_map.insert(cores / 2 + i, sensor);
            }
        } else {
            core_map = (0..cores).map(|i| (i, (i * num_sensors) / cores)).collect();
        }
    }

    //? Apply user set custom mapping if any
    for split in ssplit(custom_map, ' ') {
        let vals = ssplit(&split, ':');
        if vals.len() != 2 {
            continue;
        }
        // btop gives up on the whole setting at the first value that is no number
        let (Some(change_id), Some(new_id)) = (stol(&vals[0]), stol(&vals[1])) else {
            break;
        };
        if new_id > i64::from(num_sensors) {
            continue;
        }
        if let Some(id) = core_map.get_mut(&(change_id as i32)) {
            *id = new_id as i32;
        }
    }
    core_map
}

/// btop's `Cpu` namespace: what it keeps between two collects
pub struct CpuCollector {
    /// btop's `current_cpu`
    pub cpu: CpuInfo,
    /// Like "2.4 GHz"; empty where the system does not tell
    pub cpu_hz: String,
    pub got_sensors: bool,
    pub cpu_temp_only: bool,
    pub has_battery: bool,
    pub supports_watts: bool,
    pub current_bat: Battery,
    pub core_mapping: HashMap<i32, i32>,
    root: PathBuf,
    /// btop's `Shared::coreCount`: grows when /proc/stat names more cores
    core_count: usize,
    old: OldTimes,
    stat: Kept,
    text: Vec<u8>,
    attributes: RefCell<Attributes>,
    core_freq: Vec<PathBuf>,
    freq_failed: u32,
    /// In the order they were found
    found_sensors: Vec<(String, Sensor)>,
    cpu_sensor: String,
    core_sensors: Vec<String>,
    batteries: BTreeMap<String, BatteryFiles>,
    auto_sel: String,
    old_energy: i64,
    old_energy_at: Instant,
}

impl CpuCollector {
    /// The cpu part of btop's `Shared::init`, first collect included. <width> is the cpu box's
    pub fn new(cfg: &Config, width: i32) -> Self {
        // SAFETY: sysconf has no preconditions.
        let cores = unsafe { sysconf(SC_NPROCESSORS_ONLN) }.max(1) as usize;
        Self::with_root("/".into(), cores, cfg, width)
    }

    pub(crate) fn with_root(root: PathBuf, cores: usize, cfg: &Config, width: i32) -> Self {
        let core_freq = (0..cores)
            .map(|i| {
                root.join(format!(
                    "sys/devices/system/cpu/cpufreq/policy{i}/scaling_cur_freq"
                ))
            })
            .filter(|p| std::fs::File::open(p).is_ok())
            .collect();
        let mut collector = Self {
            cpu: CpuInfo::new(cores),
            cpu_hz: String::new(),
            got_sensors: false,
            cpu_temp_only: false,
            has_battery: true,
            supports_watts: true,
            current_bat: Battery {
                percent: 0,
                watts: 0.0,
                seconds: 0,
                status: "",
            },
            core_mapping: HashMap::new(),
            root,
            core_count: cores,
            old: OldTimes {
                core_totals: vec![0; cores],
                core_idles: vec![0; cores],
                ..Default::default()
            },
            stat: Kept::default(),
            text: Vec::new(),
            attributes: RefCell::default(),
            core_freq,
            freq_failed: 0,
            found_sensors: Vec::new(),
            cpu_sensor: String::new(),
            core_sensors: Vec::new(),
            batteries: BTreeMap::new(),
            auto_sel: String::new(),
            old_energy: 0,
            old_energy_at: Instant::now(),
        };
        collector.collect(cfg, width, false);
        collector.get_sensors(cfg);
        collector.core_mapping = collector.get_core_mapping(cfg);
        collector.cpu.container_engine = detect_container(&collector.root);
        collector
    }

    pub fn core_count(&self) -> usize {
        self.core_count
    }

    /// btop's `available_sensors`, for the options menu
    pub fn available_sensors(&self) -> Vec<String> {
        let names = self.found_sensors.iter().map(|(name, _)| name.clone());
        std::iter::once("Auto".to_string()).chain(names).collect()
    }

    /// btop's `Config::available_batteries`, for the options menu
    pub fn available_batteries(&self) -> Vec<String> {
        let names = self.batteries.keys().cloned();
        std::iter::once("Auto".to_string()).chain(names).collect()
    }

    pub fn get_core_mapping(&self, cfg: &Config) -> HashMap<i32, i32> {
        if self.cpu_temp_only {
            return HashMap::new();
        }
        let cpuinfo = std::fs::read(self.root.join("proc/cpuinfo")).unwrap_or_default();
        core_mapping(
            &cpuinfo,
            self.core_count,
            self.core_sensors.len() as i32,
            cfg.get_s("cpu_core_map"),
        )
    }

    fn sensor(&self, name: &str) -> Option<usize> {
        self.found_sensors.iter().position(|(n, _)| n == name)
    }

    fn add_sensor(&mut self, name: String, sensor: Sensor) {
        match self.sensor(&name) {
            Some(i) => self.found_sensors[i].1 = sensor,
            None => self.found_sensors.push((name, sensor)),
        }
    }

    /// The search of btop's `get_sensors`. None where btop's throws, which ends the search
    fn scan_sensors(&mut self, got_cpu: &mut bool, got_coretemp: &mut bool) -> Option<()> {
        let is_temp = |name: &str| name.starts_with("temp") && name.ends_with("_input");
        let mut search_paths: Vec<PathBuf> = Vec::new();
        //? Setup up paths to search for sensors
        let hwmon = self.root.join("sys/class/hwmon");
        if hwmon.exists() {
            for dir in entries(&hwmon)? {
                let add_path = std::fs::canonicalize(dir).ok()?;
                if search_paths.contains(&add_path)
                    || search_paths.contains(&add_path.join("device"))
                {
                    continue;
                }
                if add_path.to_string_lossy().contains("coretemp") {
                    *got_coretemp = true;
                }
                for file in entries(&add_path)? {
                    let name = file_name(&file);
                    if name == "device" && entries(&file)?.iter().any(|f| is_temp(&file_name(f))) {
                        search_paths.push(file.clone());
                    }
                    if is_temp(&name) {
                        search_paths.push(add_path.clone());
                        break;
                    }
                }
            }
        }
        let coretemp = self.root.join("sys/devices/platform/coretemp.0/hwmon");
        if !*got_coretemp && coretemp.exists() {
            for dir in entries(&coretemp)? {
                let add_path = std::fs::canonicalize(dir).ok()?;
                for file in entries(&add_path)? {
                    if is_temp(&file_name(&file)) && !search_paths.contains(&add_path) {
                        search_paths.push(add_path.clone());
                        *got_coretemp = true;
                        break;
                    }
                }
            }
        }
        //? Scan any found directories for temperature sensors
        for path in &search_paths {
            let pname = readfile(&path.join("name"), &file_name(path));
            for file in entries(path)? {
                let name = file_name(&file);
                let file_id = stol(name.get(4..).unwrap_or("")).unwrap_or(0); // skip "temp" prefix
                let file_path = file.to_string_lossy().into_owned();
                if !file_path.contains("input") || file_path.contains("nvme") {
                    continue;
                }
                let basepath = PathBuf::from(file_path.replacen("input", "", 1));
                let label = readfile(&append(&basepath, "label"), &format!("temp{file_id}"));
                let sensor_name = format!("{pname}/{label}");
                let input = append(&basepath, "input");
                let temp = stol(&readfile(&input, "0"))? / 1000;
                let crit = stol(&readfile(&append(&basepath, "crit"), "95000"))? / 1000;
                self.add_sensor(
                    sensor_name.clone(),
                    Sensor {
                        path: input,
                        temp,
                        crit,
                    },
                );
                if !*got_cpu
                    && ["Package id", "Tdie", "SoC Temperature"]
                        .iter()
                        .any(|p| label.starts_with(p))
                {
                    *got_cpu = true;
                    self.cpu_sensor = sensor_name;
                } else if label.starts_with("Core") || label.starts_with("Tccd") {
                    *got_coretemp = true;
                    if !self.core_sensors.contains(&sensor_name) {
                        self.core_sensors.push(sensor_name);
                    }
                }
            }
        }
        //? If no good candidate for cpu temp has been found scan /sys/class/thermal
        let thermal = self.root.join("sys/class/thermal");
        if !*got_cpu && thermal.exists() {
            for i in 0.. {
                let base = thermal.join(format!("thermal_zone{i}"));
                if !base.exists() {
                    break;
                }
                if !base.join("temp").exists() {
                    continue;
                }
                let label = readfile(&base.join("type"), &format!("temp{i}"));
                let temp = stol(&readfile(&base.join("temp"), "0"))? / 1000;
                let (mut high, mut crit) = (0, 0);
                for ii in 0.. {
                    let trip = base.join(format!("trip_point_{ii}_temp"));
                    if !trip.exists() {
                        break;
                    }
                    let kind = readfile(&base.join(format!("trip_point_{ii}_type")), "");
                    let value = match kind.as_str() {
                        "high" => &mut high,
                        "critical" => &mut crit,
                        _ => continue,
                    };
                    *value = stol(&readfile(&trip, "0"))? / 1000;
                }
                if crit < 1 {
                    crit = 95;
                }
                self.add_sensor(
                    format!("thermal{i}/{label}"),
                    Sensor {
                        path: base.join("temp"),
                        temp,
                        crit,
                    },
                );
            }
        }
        Some(())
    }

    /// btop's `get_sensors`
    pub fn get_sensors(&mut self, _cfg: &Config) -> bool {
        let (mut got_cpu, mut got_coretemp) = (false, false);
        self.scan_sensors(&mut got_cpu, &mut got_coretemp);

        if !got_coretemp || self.core_sensors.is_empty() {
            self.cpu_temp_only = true;
        } else {
            self.core_sensors.sort();
            self.core_sensors.sort_by_key(String::len);
        }

        if self.cpu_sensor.is_empty() && !self.found_sensors.is_empty() {
            // The newest first, as btop's hash map lists them
            let newest = || self.found_sensors.iter().rev().map(|(name, _)| name);
            let named = newest().find(|name| {
                let name = name.to_lowercase();
                name.contains("cpu") || name.contains("k10temp")
            });
            self.cpu_sensor = named.or(newest().next()).cloned().unwrap_or_default();
        }
        self.got_sensors = !self.found_sensors.is_empty();
        self.got_sensors
    }

    /// `readfile` of a file of /sys that is read at every update
    fn attribute(&self, path: &Path, fallback: &str) -> String {
        joined(self.attributes.borrow_mut().read(path), fallback)
    }

    /// The same of a path btop may have left empty
    fn attribute_if(&self, path: &Option<PathBuf>, fallback: &str) -> String {
        path.as_deref()
            .map_or_else(|| fallback.into(), |p| self.attribute(p, fallback))
    }

    /// Read sensor <index> again
    fn refresh_sensor(&mut self, index: usize) {
        if let Some(temp) = stol(&self.attribute(&self.found_sensors[index].1.path, "0")) {
            self.found_sensors[index].1.temp = temp / 1000;
        }
    }

    /// btop's `update_sensors`
    fn update_sensors(&mut self, cfg: &Config) {
        if self.cpu_sensor.is_empty() {
            return;
        }
        let custom = self.sensor(cfg.get_s("cpu_sensor"));
        let Some(index) = custom.or_else(|| self.sensor(&self.cpu_sensor)) else {
            return;
        };
        self.refresh_sensor(index);
        let sensor = &self.found_sensors[index].1;
        push(&mut self.cpu.temp[0], sensor.temp, 20);
        self.cpu.temp_max = sensor.crit;

        if cfg.get_b("show_coretemp") && !self.cpu_temp_only {
            let cores: Vec<Option<usize>> =
                self.core_sensors.iter().map(|n| self.sensor(n)).collect();
            for &index in cores.iter().flatten() {
                self.refresh_sensor(index);
            }
            for (&core, &sensor) in &self.core_mapping {
                let (Ok(core), Ok(sensor)) = (usize::try_from(core), usize::try_from(sensor))
                else {
                    continue;
                };
                if core + 1 < self.cpu.temp.len()
                    && let Some(&Some(index)) = cores.get(sensor)
                {
                    let temp = self.found_sensors[index].1.temp;
                    push(&mut self.cpu.temp[core + 1], temp, 20);
                }
            }
        }
    }

    /// btop's `get_cpuHz`
    fn get_cpu_hz(&mut self, freq_mode: &str) -> String {
        if self.freq_failed > 4 {
            return String::new();
        }
        let mut frequencies = Vec::new();
        let mut i = 0;
        while i < self.core_freq.len() {
            // None where stod throws
            let Some(khz) = stod(&self.attribute(&self.core_freq[i], "0.0")) else {
                self.freq_failed += 1;
                return String::new();
            };
            let core_hz = khz / 1000.0;
            let failed = core_hz <= 0.0 && {
                self.freq_failed += 1;
                self.freq_failed >= 2
            };
            if failed {
                self.core_freq.remove(i);
            } else {
                frequencies.push(core_hz);
                if freq_mode == "first" {
                    break;
                }
                i += 1;
            }
        }

        let mut hz = 0.0;
        if !frequencies.is_empty() {
            let highest = frequencies.iter().copied().fold(f64::MIN, f64::max);
            let lowest = frequencies.iter().copied().fold(f64::MAX, f64::min);
            match freq_mode {
                "first" => hz = frequencies[0],
                "average" => hz = frequencies.iter().sum::<f64>() / frequencies.len() as f64,
                "highest" => hz = highest,
                "lowest" => hz = lowest,
                "range" => {
                    return format!(
                        "{} - {}",
                        normalize_frequency(lowest),
                        normalize_frequency(highest)
                    );
                }
                _ => {}
            }
        }
        //? If freq from /sys failed or is missing try to use /proc/cpuinfo
        if hz <= 0.0 {
            hz = std::fs::File::open(self.root.join("proc/cpuinfo"))
                .map_or(0.0, |file| cpuinfo_mhz(BufReader::new(file)));
        }
        if hz <= 1.0 || hz >= 999_999_999.0 {
            self.freq_failed += 1;
            return String::new();
        }
        normalize_frequency(hz)
    }

    /// Find the batteries, once
    fn find_batteries(&mut self) {
        let supplies = entries(&self.root.join("sys/class/power_supply")).unwrap_or_default();
        for dir in supplies {
            if !dir.is_dir()
                || !dir.join("type").exists()
                || !dir.join("present").exists()
                || stol(&readfile(&dir.join("present"), "")) != Some(1)
            {
                continue;
            }
            let kind = readfile(&dir.join("type"), "");
            if kind != "Battery" && kind != "UPS" {
                continue;
            }
            let file = |name: &str| Some(dir.join(name)).filter(|p| p.exists());
            let mut bat = BatteryFiles {
                base_dir: dir.clone(),
                is_battery: kind == "Battery",
                use_energy_or_charge: true,
                use_power: true,
                ..Default::default()
            };
            bat.energy_now = file("energy_now");
            if bat.energy_now.is_none() {
                bat.charge_now = file("charge_now");
                bat.use_energy_or_charge &= bat.charge_now.is_some();
            }
            bat.energy_full = file("energy_full");
            if bat.energy_full.is_none() {
                bat.charge_full = file("charge_full");
                bat.use_energy_or_charge &= bat.charge_full.is_some();
            }
            if !bat.use_energy_or_charge && file("capacity").is_none() {
                continue;
            }
            bat.power_now = file("power_now");
            if bat.power_now.is_none() {
                match (file("current_now"), file("voltage_now")) {
                    (Some(current), Some(voltage)) => {
                        bat.current_now = Some(current);
                        bat.voltage_now = Some(voltage);
                    }
                    _ => bat.use_power = false,
                }
            }
            bat.online = file("AC0/online").or_else(|| file("AC/online"));
            self.batteries.insert(file_name(&dir), bat);
        }
    }

    /// btop's `get_battery`
    fn get_battery(&mut self, selected: &str) -> Battery {
        let none = Battery {
            percent: 0,
            watts: 0.0,
            seconds: 0,
            status: "",
        };
        if self.batteries.is_empty() {
            self.find_batteries();
        }
        let Some(first) = self.batteries.keys().next() else {
            self.has_battery = false;
            return none;
        };
        if self.auto_sel.is_empty() {
            let battery = self.batteries.iter().find(|(_, b)| b.is_battery);
            self.auto_sel = battery.map_or(first, |(name, _)| name).clone();
        }
        let chosen = self.batteries.get(selected).filter(|_| selected != "Auto");
        let Some(b) = chosen.or_else(|| self.batteries.get(&self.auto_sel)) else {
            return none;
        };

        //? Try to get battery percentage
        let mut percent =
            stol(&self.attribute(&b.base_dir.join("capacity"), "-1")).map_or(-1, |p| p as i32);
        let ratio = |now: &Option<PathBuf>, full: &Option<PathBuf>| {
            let (now, full) = (self.attribute_if(now, "-1"), self.attribute_if(full, "1"));
            let (now, full) = (stod(&now)?, stod(&full)?);
            Some(to_int((100.0 * now / full).round()))
        };
        if b.use_energy_or_charge && percent < 0 {
            percent = ratio(&b.energy_now, &b.energy_full).unwrap_or(percent);
        }
        if b.use_energy_or_charge && percent < 0 {
            percent = ratio(&b.charge_now, &b.charge_full).unwrap_or(percent);
        }
        if percent < 0 {
            self.has_battery = false;
            return none;
        }

        //? Get charging/discharging status
        let mut status = self
            .attribute(&b.base_dir.join("status"), "unknown")
            .to_lowercase();
        if status == "unknown" && b.online.is_some() {
            status = match (self.attribute_if(&b.online, "0") == "1", percent < 100) {
                (true, true) => "charging",
                (true, false) => "full",
                (false, _) => "discharging",
            }
            .into();
        }

        let mut seconds = -1i64;
        let number =
            |path: &Option<PathBuf>, fallback: &str| stod(&self.attribute_if(path, fallback));
        //? Get seconds to empty
        if status != "charging" && status != "full" {
            if b.use_energy_or_charge {
                let pair = if b.power_now.is_some() {
                    Some((&b.energy_now, &b.power_now))
                } else if b.current_now.is_some() {
                    Some((&b.charge_now, &b.current_now))
                } else {
                    None
                };
                if let Some((left, rate)) = pair
                    && let (Some(left), Some(rate)) = (number(left, "0"), number(rate, "1"))
                {
                    seconds = to_long((left / rate * 3600.0).round().abs());
                }
            }
            let time_to_empty = b.base_dir.join("time_to_empty");
            if seconds < 0
                && time_to_empty.exists()
                && let Some(minutes) = stol(&self.attribute(&time_to_empty, "0"))
            {
                seconds = minutes.saturating_mul(60);
            }
        }
        //? Or get seconds to full
        else if status == "charging" && b.use_energy_or_charge {
            if b.power_now.is_some() {
                if let (Some(full), Some(now), Some(power)) = (
                    number(&b.energy_full, "0"),
                    number(&b.energy_now, "0"),
                    number(&b.power_now, "1"),
                ) {
                    seconds = to_long((full - now.round()).round() / power.abs() * 3600.0);
                }
            } else if b.current_now.is_some()
                && let (Some(full), Some(now), Some(current)) = (
                    number(&b.charge_full, "0"),
                    number(&b.charge_now, "0"),
                    number(&b.current_now, "1"),
                )
            {
                seconds = to_long((full - now).round() / current.abs() * 3600.0);
            }
        }

        //? Get power draw
        let mut watts = -1.0f32;
        let micro = |path: &Option<PathBuf>, fallback: &str| {
            stod(&self.attribute_if(path, fallback)).map(|v| v as f32 / 1_000_000.0)
        };
        if b.use_power {
            if b.power_now.is_some() {
                watts = micro(&b.power_now, "-1").unwrap_or(watts);
            } else if b.voltage_now.is_some()
                && b.current_now.is_some()
                && let (Some(current), Some(voltage)) =
                    (micro(&b.current_now, "-1"), micro(&b.voltage_now, "1"))
            {
                watts = current * voltage;
            }
        }

        Battery {
            percent,
            watts,
            seconds,
            // btop keeps the kernel's word; every word it does not know draws like "unknown"
            status: ["charging", "discharging", "full"]
                .into_iter()
                .find(|&s| s == status)
                .unwrap_or("unknown"),
        }
    }

    /// btop's `get_cpuConsumptionUJoules`
    fn energy(&self) -> i64 {
        match self.attributes.borrow_mut().read(&self.root.join(RAPL)) {
            Some(text) => std::str::from_utf8(text).ok().and_then(stol).unwrap_or(0),
            None => -1,
        }
    }

    /// btop's `get_cpuConsumptionWatts`
    fn watts(&mut self) -> f32 {
        if self.old_energy == 0 {
            self.old_energy = self.energy();
            self.old_energy_at = Instant::now();
            self.supports_watts = self.old_energy > 0;
            return 0.0;
        }
        if !self.supports_watts {
            return -1.0;
        }
        let now = Instant::now();
        let usage = self.energy();
        let micros = now.duration_since(self.old_energy_at).as_micros();
        let watts = usage.wrapping_sub(self.old_energy) as f32 / micros as f32;
        self.old_energy_at = now;
        self.old_energy = usage;
        watts
    }

    /// btop's `Cpu::collect`
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) -> &CpuInfo {
        if no_update && !self.cpu.cpu_percent["total"].is_empty() {
            return &self.cpu;
        }
        if cfg.get_b("show_cpu_freq") {
            // the config has the key on Linux only, and the macOS tests build this module too
            let mode = if cfg!(target_os = "linux") {
                cfg.get_s("freq_mode")
            } else {
                "first"
            };
            self.cpu_hz = self.get_cpu_hz(mode);
        }
        // SAFETY: the array holds the 3 values asked for.
        unsafe { getloadavg(self.cpu.load_avg.as_mut_ptr(), 3) };

        // btop quits when /proc/stat cannot be read; rtop keeps what it had
        let read = self.stat.read(&self.root.join("proc/stat"), &mut self.text);
        let stat = std::str::from_utf8(&self.text).unwrap_or_default();
        if read.is_some() && !stat.is_empty() {
            add_stat(&mut self.cpu, &mut self.old, stat, self.core_count, width);
        }
        if self.cpu.core_percent.len() > self.core_count {
            self.core_count = self.cpu.core_percent.len();
            while self.cpu.temp.len() < self.core_count + 1 {
                self.cpu.temp.push([0].into());
            }
        }

        if cfg.get_b("check_temp") && self.got_sensors {
            self.update_sensors(cfg);
        }
        if cfg.get_b("show_battery") && self.has_battery {
            self.current_bat = self.get_battery(cfg.get_s("selected_battery"));
        }
        if cfg.get_b("show_cpu_watts") && self.supports_watts {
            self.cpu.usage_watts = self.watts();
        }
        self.cpu.active_cpus = Some(active_cpus(
            self.attributes.get_mut(),
            &self.root,
            self.core_count,
        ));

        &self.cpu
    }
}

#[cfg(test)]
#[path = "linux_cpu_tests.rs"]
mod tests;
