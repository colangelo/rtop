// Replay fixtures (rtop, Apache-2.0; original, not ported). A patched btop reads the same files, for the comparisons.
// Copyright 2026 Alfredo Colangelo.

//! Deterministic screens: with `RTOP_REPLAY=FILE` the collectors are replaced by the values of a fixture, one JSON
//! object per update, and the clock and uptime stand still. `RTOP_RECORD=FILE` writes such a fixture from the live
//! collectors.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::io::Write as _;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::gpu::{GpuData, GpuInfo};
use super::mem::{DiskInfo, MemCollector};
use super::net::{self, NetCollector};
use super::proc::{ProcInfo, Replayed};
use super::{Battery, CPU_FIELDS, CpuCollector, CpuInfo, ProcCollector, push};
use crate::shared::{GpuInfoSupported, Shared, system_uptime};
use crate::tools::{from_bytes, to_bytes};

pub const REPLAY_ENV: &str = "RTOP_REPLAY";
/// How many lines are there before the first frame; the rest come one per update. Unset: all of them
pub const PRELOAD_ENV: &str = "RTOP_REPLAY_PRELOAD";
/// Set: say whether this program would signal a process, and end. The verifiers ask before they press such keys
pub const CHECK_ENV: &str = "RTOP_REPLAY_CHECK";
pub const RECORD_ENV: &str = "RTOP_RECORD";

/// btop keeps this many values of a core, a cpu temperature and a gpu temperature, whatever the box sizes
const CORE_HISTORY: usize = 40;
const TEMP_HISTORY: usize = 20;
const GPU_TEMP_HISTORY: usize = 18;
/// For the histories btop trims to a box's width: more than any graph shows
const MAX_HISTORY: usize = 4096;
/// A fixture with more cores than this is broken: every core costs a history and a row
const MAX_CORES: f64 = 4096.0;
/// btop's `mem_info::stats`
const MEM_STATS: [&str; 7] = [
    "used",
    "available",
    "cached",
    "free",
    "swap_total",
    "swap_used",
    "swap_free",
];
/// How many updates the recorder waits for the first temperature before it records without
const SENSOR_WAIT: u32 = 10;

const LIVE: i64 = i64::MIN;
static TIME: AtomicI64 = AtomicI64::new(LIVE);
static UPTIME: AtomicI64 = AtomicI64::new(LIVE);

/// The time the clock shows while replaying
pub fn frozen_time() -> Option<i64> {
    Some(TIME.load(Ordering::Relaxed)).filter(|&t| t != LIVE)
}

/// `system_uptime()` for what the screen shows
pub fn uptime() -> f64 {
    match UPTIME.load(Ordering::Relaxed) {
        LIVE => system_uptime(),
        seconds => seconds as f64,
    }
}

//? ------------------------------------------------- JSON ------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut p = Parser {
            text: text.as_bytes(),
            at: 0,
            depth: 0,
        };
        let value = p.value()?;
        p.blanks();
        if p.at != p.text.len() {
            return Err(p.error("text after the value"));
        }
        Ok(value)
    }

    /// The member <key> of an object; Null for anything else
    pub fn get(&self, key: &str) -> &Json {
        match self {
            Json::Obj(m) => m
                .iter()
                .find(|(k, _)| k == key)
                .map_or(&Json::Null, |m| &m.1),
            _ => &Json::Null,
        }
    }

    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    pub fn num(&self) -> Option<f64> {
        match *self {
            Json::Num(n) => Some(n),
            _ => None,
        }
    }

    pub fn int(&self) -> i64 {
        self.num().unwrap_or(0.0) as i64
    }

    pub fn flag(&self) -> bool {
        *self == Json::Bool(true)
    }

    pub fn str(&self) -> &str {
        match self {
            Json::Str(s) => s,
            _ => "",
        }
    }
}

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
    depth: u32,
}

impl Parser<'_> {
    fn error(&self, what: &str) -> String {
        format!("{what} at byte {}", self.at)
    }

    fn blanks(&mut self) {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.blanks();
        let found = self.text.get(self.at) == Some(&c);
        self.at += usize::from(found);
        found
    }

    fn value(&mut self) -> Result<Json, String> {
        self.blanks();
        self.depth += 1;
        if self.depth > 16 {
            return Err(self.error("too deeply nested"));
        }
        let value = match self.text.get(self.at) {
            Some(b'{') => {
                self.at += 1;
                let mut members = Vec::new();
                while !self.eat(b'}') {
                    if !members.is_empty() && !self.eat(b',') {
                        return Err(self.error("expected ','"));
                    }
                    self.blanks();
                    let key = self.string()?;
                    if !self.eat(b':') {
                        return Err(self.error("expected ':'"));
                    }
                    members.push((key, self.value()?));
                }
                Json::Obj(members)
            }
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                while !self.eat(b']') {
                    if !items.is_empty() && !self.eat(b',') {
                        return Err(self.error("expected ','"));
                    }
                    items.push(self.value()?);
                }
                Json::Arr(items)
            }
            Some(b'"') => Json::Str(self.string()?),
            _ => self.word()?,
        };
        self.depth -= 1;
        Ok(value)
    }

    /// Only the escapes the recorder writes: '\"' and '\\'
    fn string(&mut self) -> Result<String, String> {
        if self.text.get(self.at) != Some(&b'"') {
            return Err(self.error("expected a string"));
        }
        self.at += 1;
        let mut out = Vec::new();
        loop {
            match self.text.get(self.at) {
                None => return Err(self.error("unterminated string")),
                Some(b'"') => break,
                Some(b'\\') => {
                    self.at += 1;
                    match self.text.get(self.at) {
                        Some(&c @ (b'"' | b'\\' | b'/')) => out.push(c),
                        _ => return Err(self.error("unsupported escape")),
                    }
                }
                Some(&c) => out.push(c),
            }
            self.at += 1;
        }
        self.at += 1;
        String::from_utf8(out).map_err(|_| self.error("not UTF-8"))
    }

    fn word(&mut self) -> Result<Json, String> {
        let start = self.at;
        while self
            .text
            .get(self.at)
            .is_some_and(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c))
        {
            self.at += 1;
        }
        match std::str::from_utf8(&self.text[start..self.at]).unwrap_or("") {
            "null" => Ok(Json::Null),
            "true" => Ok(Json::Bool(true)),
            "false" => Ok(Json::Bool(false)),
            word => word
                .parse()
                .map(Json::Num)
                .map_err(|_| self.error("expected a value")),
        }
    }
}

//? ------------------------------------------------- replay ----------------------------------------------------------

#[derive(Debug)]
pub struct Replay {
    updates: Vec<Json>,
    /// The next line to apply
    next: usize,
    preload: usize,
    /// What a fixture says once of each process, by pid
    processes: HashMap<u32, ProcInfo>,
}

/// The collectors a fixture stands in for
pub struct Collectors<'a> {
    pub cpu: &'a mut CpuCollector,
    pub gpu: &'a mut GpuData,
    pub mem: &'a mut MemCollector,
    pub net: &'a mut NetCollector,
    pub procs: &'a mut ProcCollector,
}

impl Replay {
    /// None without `RTOP_REPLAY`
    pub fn from_env() -> Option<Result<Self, String>> {
        let path = std::env::var_os(REPLAY_ENV)?;
        let preload = match std::env::var_os(PRELOAD_ENV).map(|v| lines_of(&v.to_string_lossy())) {
            None => None,
            Some(Ok(n)) => Some(n),
            Some(Err(e)) => return Some(Err(e)),
        };
        Some(
            std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| Self::parse(&from_bytes(&text), preload))
                .map_err(|e| format!("{REPLAY_ENV}={}: {e}", path.to_string_lossy())),
        )
    }

    pub fn parse(text: &str, preload: Option<usize>) -> Result<Self, String> {
        let mut updates = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if !line.trim().is_empty() {
                updates.push(Json::parse(line).map_err(|e| format!("line {}: {e}", n + 1))?);
            }
        }
        if updates.first().is_none_or(|u| {
            let machine = u.get("machine");
            let count = |key, most| {
                let value = machine.get(key).num();
                value.is_some_and(|v| (1.0..=most).contains(&v))
            };
            !count("core_count", MAX_CORES)
                || !count("mem_total", f64::MAX)
                || u.get("cpu") == &Json::Null
        }) {
            return Err(
                "the first line needs \"machine\" with a core_count of 1 to 4096 and a mem_total, \
                 and \"cpu\""
                    .into(),
            );
        }
        let preload = preload.unwrap_or(updates.len()).clamp(1, updates.len());
        Ok(Self {
            updates,
            next: 0,
            preload,
            processes: HashMap::new(),
        })
    }

    /// Take over the machine of the first line, then apply the preloaded lines. Call it after `Shared::init`
    pub fn init(&mut self, to: &mut Collectors, shared: &mut Shared) {
        let Collectors {
            cpu,
            gpu,
            mem,
            net,
            procs,
        } = to;
        let machine = self.updates[0].get("machine").clone();
        let cores = machine.get("core_count").int() as usize;

        cpu.cpu = CpuInfo::new(cores);
        cpu.cpu_hz = machine.get("cpu_hz").str().to_string();
        cpu.got_sensors = machine.get("got_sensors").flag();
        cpu.cpu_temp_only = machine.get("cpu_temp_only").flag();
        cpu.has_battery = machine.get("has_battery").flag();

        **gpu = GpuData {
            pwr_total_max: machine.get("gpu_pwr_total_max").int(),
            ..GpuData::default()
        };
        for g in machine.get("gpus").arr() {
            let mut info = GpuInfo::new(supported_from(g.get("supported")));
            info.temp_max = g.get("temp_max").int();
            info.pwr_max_usage = g.get("pwr_max_usage").int();
            gpu.gpus.push(info);
            gpu.names.push(g.get("name").str().to_string());
        }

        // first: on Linux it takes what follows from the collector, and the fixture's must stand
        shared.update_cpu(cpu);
        shared.core_count = cores as i32;
        shared.cpu_name = machine.get("cpu_name").str().to_string();
        shared.has_cpu_hz = !cpu.cpu_hz.is_empty();
        shared.supports_watts = machine.get("supports_watts").flag();
        shared.available_fields.retain(|f| !f.starts_with("gpu-"));
        shared.update_gpus(gpu);

        // nothing of this Mac stays
        mem.mem = Default::default();
        (mem.has_swap, mem.disk_ios, mem.redraw) = (false, 0, false);
        mem.total_mem = machine.get("mem_total").int() as u64;
        shared.total_mem = mem.total_mem;
        **net = NetCollector::new();
        procs.list.procs.clear();
        procs.list.replayed = Some(Replayed {
            core_count: cores as i32,
            new_line: false,
            new_list: false,
        });

        for _ in 0..self.preload {
            self.step(to);
        }
    }

    /// Apply the next line. With none left false: only the processes are put in place again, and the screen stands still
    pub fn step(&mut self, to: &mut Collectors) -> bool {
        let list = &mut to.procs.list;
        let Some(update) = self.updates.get(self.next) else {
            // the values are read again, as in every collect: a tree adds those of its closed branches up in the list
            if let Some(update) = self.updates.last() {
                apply_proc(update.get("proc"), &mut self.processes, &mut list.procs);
            }
            if let Some(replayed) = list.replayed.as_mut() {
                replayed.new_list = true;
            }
            return false;
        };
        self.next += 1;
        if let Some(t) = update.get("time").num() {
            TIME.store(t as i64, Ordering::Relaxed);
        }
        if let Some(t) = update.get("uptime").num() {
            UPTIME.store(t as i64, Ordering::Relaxed);
        }
        apply_cpu(update.get("cpu"), to.cpu);
        apply_gpu(update, to.gpu);
        apply_mem(update.get("mem"), to.mem);
        apply_net(update.get("net"), to.net);
        apply_proc(update.get("proc"), &mut self.processes, &mut list.procs);
        if let Some(replayed) = list.replayed.as_mut() {
            (replayed.new_line, replayed.new_list) = (true, true);
        }
        true
    }
}

/// `RTOP_REPLAY_PRELOAD`: digits only, as replay.cpp takes them
fn lines_of(value: &str) -> Result<usize, String> {
    Some(value)
        .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{PRELOAD_ENV}={value}: not a number of lines"))
}

fn apply_mem(u: &Json, m: &mut MemCollector) {
    if *u == Json::Null {
        return;
    }
    for (name, value) in &mut m.mem.stats {
        *value = u.get("stats").get(name).int() as u64;
    }
    for (name, history) in &mut m.mem.percent {
        add(history, u.get("percent").get(name), MAX_HISTORY);
    }
    m.has_swap = u.get("has_swap").flag();
    m.disk_ios = u.get("disk_ios").int() as i32;

    let disks = u.get("disks").arr();
    let listed = |mount: &str| disks.iter().any(|d| d.get("mount").str() == mount);
    let before = m.mem.disks.len();
    m.mem.disks.retain(|mount, _| listed(mount));
    let mut changed = m.mem.disks.len() != before;
    for d in disks {
        let mount = d.get("mount").str();
        let disk = m.mem.disks.entry(mount.to_string()).or_insert_with(|| {
            changed = true;
            DiskInfo::default()
        });
        disk.name = d.get("name").str().to_string();
        disk.total = d.get("total").int();
        disk.used = d.get("used").int();
        disk.free = d.get("free").int();
        disk.used_percent = d.get("used_percent").int() as i32;
        disk.free_percent = d.get("free_percent").int() as i32;
        add(&mut disk.io_read, d.get("io_read"), MAX_HISTORY);
        add(&mut disk.io_write, d.get("io_write"), MAX_HISTORY);
        add(&mut disk.io_activity, d.get("io_activity"), MAX_HISTORY);
    }
    m.redraw |= changed;
    m.mem.disks_order = u
        .get("order")
        .arr()
        .iter()
        .map(|v| v.str().to_string())
        .collect();
}

fn apply_net(u: &Json, n: &mut NetCollector) {
    if *u == Json::Null {
        return;
    }
    let iface = u.get("iface").str();
    if iface != n.selected_iface {
        n.selected_iface = iface.to_string();
        n.redraw = true;
    }
    n.show_empty = iface.is_empty();
    if iface.is_empty() {
        return;
    }
    if !n.interfaces.iter().any(|i| i == iface) {
        n.interfaces.push(iface.to_string());
    }
    for (max, value) in n.graph_max.iter_mut().zip(u.get("graph_max").arr()) {
        let value = value.int() as u64;
        n.redraw |= *max != value;
        *max = value;
    }
    let info = n.current_net.entry(iface.to_string()).or_default();
    info.ipv4 = u.get("ipv4").str().to_string();
    info.ipv6 = u.get("ipv6").str().to_string();
    info.connected = u.get("connected").flag();
    for (dir, name) in net::DIRS.iter().enumerate() {
        let d = u.get(name);
        let stat = &mut info.stat[dir];
        stat.speed = d.get("speed").int() as u64;
        stat.top = d.get("top").int() as u64;
        stat.total = d.get("total").int() as u64;
        stat.offset = d.get("offset").int() as u64;
        add(&mut info.bandwidth[dir], d.get("speed"), MAX_HISTORY);
    }
}

/// The list of the line, in its order. A process that stays keeps what the program set on it
fn apply_proc(u: &Json, known: &mut HashMap<u32, ProcInfo>, procs: &mut Vec<ProcInfo>) {
    if *u == Json::Null {
        return;
    }
    for new in u.get("new").arr() {
        let [pid, ppid, cpu_s, name, cmd, user] = new.arr() else {
            continue;
        };
        let pid = pid.int() as u32;
        let process = ProcInfo {
            pid,
            ppid: ppid.int() as u32,
            cpu_s: cpu_s.int() as u64,
            name: name.str().to_string(),
            cmd: cmd.str().to_string(),
            user: Rc::from(user.str()),
            ..Default::default()
        };
        known.insert(pid, process);
    }
    let mut old: HashMap<u32, ProcInfo> = procs.drain(..).map(|p| (p.pid, p)).collect();
    for row in u.get("list").arr() {
        let [pid, threads, mem, cpu_p, cpu_c, state, nice] = row.arr() else {
            continue;
        };
        let pid = pid.int() as u32;
        let Some(said) = known.get(&pid) else {
            continue;
        };
        // a pid that another process took starts afresh
        let mut process = old
            .remove(&pid)
            .filter(|p| p.cpu_s == said.cpu_s)
            .unwrap_or_else(|| said.clone());
        process.threads = threads.int() as u64;
        process.mem = mem.int() as u64;
        process.cpu_p = cpu_p.num().unwrap_or(0.0);
        process.cpu_c = cpu_c.num().unwrap_or(0.0);
        process.state = state.int() as u8;
        process.p_nice = nice.int();
        procs.push(process);
    }
}

/// A key that is absent or null adds nothing
fn add(history: &mut VecDeque<i64>, value: &Json, max: usize) {
    if let Some(v) = value.num() {
        push(history, v as i64, max);
    }
}

fn apply_cpu(u: &Json, c: &mut CpuCollector) {
    let percent = u.get("cpu_percent");
    for field in CPU_FIELDS {
        if let Some(history) = c.cpu.cpu_percent.get_mut(field) {
            add(history, percent.get(field), MAX_HISTORY);
        }
    }
    for (history, value) in c
        .cpu
        .core_percent
        .iter_mut()
        .zip(u.get("core_percent").arr())
    {
        add(history, value, CORE_HISTORY);
    }
    for (history, value) in c.cpu.temp.iter_mut().zip(u.get("temp").arr()) {
        add(history, value, TEMP_HISTORY);
    }
    if let Some(v) = u.get("temp_max").num() {
        c.cpu.temp_max = v as i64;
    }
    for (load, value) in c.cpu.load_avg.iter_mut().zip(u.get("load_avg").arr()) {
        *load = value.num().unwrap_or(0.0);
    }
    if let Some(v) = u.get("usage_watts").num() {
        c.cpu.usage_watts = v as f32;
    }
    let b = u.get("battery");
    if *b != Json::Null {
        c.current_bat = Battery {
            percent: b.get("percent").int() as i32,
            watts: b.get("watts").num().unwrap_or(-1.0) as f32,
            seconds: b.get("seconds").int(),
            status: match b.get("status").str() {
                "charging" => "charging",
                "full" => "full",
                _ => "discharging",
            },
        };
    }
}

fn apply_gpu(update: &Json, data: &mut GpuData) {
    for (g, u) in data.gpus.iter_mut().zip(update.get("gpus").arr()) {
        add(&mut g.totals, u.get("gpu-totals"), MAX_HISTORY);
        add(&mut g.vram_totals, u.get("gpu-vram-totals"), MAX_HISTORY);
        add(&mut g.pwr_totals, u.get("gpu-pwr-totals"), MAX_HISTORY);
        add(&mut g.temp, u.get("temp"), GPU_TEMP_HISTORY);
        add(
            &mut g.mem_utilization_percent,
            u.get("mem_utilization_percent"),
            MAX_HISTORY,
        );
        g.gpu_clock_speed = u.get("gpu_clock_speed").int() as u32;
        g.pwr_usage = u.get("pwr_usage").int();
        g.pwr_state = u.get("pwr_state").int();
        g.mem_total = u.get("mem_total").int();
        g.mem_used = u.get("mem_used").int();
        g.mem_clock_speed = u.get("mem_clock_speed").int();
        g.pcie_tx = u.get("pcie_tx").int();
        g.pcie_rx = u.get("pcie_rx").int();
        g.encoder_utilization = u.get("encoder_utilization").int();
        g.decoder_utilization = u.get("decoder_utilization").int();
    }
    add(&mut data.average, update.get("gpu-average"), MAX_HISTORY);
    add(
        &mut data.vram_total,
        update.get("gpu-vram-total"),
        MAX_HISTORY,
    );
    add(
        &mut data.pwr_total,
        update.get("gpu-pwr-total"),
        MAX_HISTORY,
    );
}

/// The names of the supported functions that are true
fn supported_from(list: &Json) -> GpuInfoSupported {
    let has = |name: &str| list.arr().iter().any(|v| v.str() == name);
    GpuInfoSupported {
        gpu_utilization: has("gpu_utilization"),
        mem_utilization: has("mem_utilization"),
        gpu_clock: has("gpu_clock"),
        mem_clock: has("mem_clock"),
        pwr_usage: has("pwr_usage"),
        pwr_state: has("pwr_state"),
        temp_info: has("temp_info"),
        mem_total: has("mem_total"),
        mem_used: has("mem_used"),
        pcie_txrx: has("pcie_txrx"),
        encoder_utilization: has("encoder_utilization"),
        decoder_utilization: has("decoder_utilization"),
    }
}

fn supported_names(s: &GpuInfoSupported) -> Vec<&'static str> {
    [
        ("gpu_utilization", s.gpu_utilization),
        ("mem_utilization", s.mem_utilization),
        ("gpu_clock", s.gpu_clock),
        ("mem_clock", s.mem_clock),
        ("pwr_usage", s.pwr_usage),
        ("pwr_state", s.pwr_state),
        ("temp_info", s.temp_info),
        ("mem_total", s.mem_total),
        ("mem_used", s.mem_used),
        ("pcie_txrx", s.pcie_txrx),
        ("encoder_utilization", s.encoder_utilization),
        ("decoder_utilization", s.decoder_utilization),
    ]
    .iter()
    .filter_map(|&(name, on)| on.then_some(name))
    .collect()
}

//? ------------------------------------------------- record ----------------------------------------------------------

/// Writes one fixture line for each update of the live collectors
pub struct Recorder {
    file: std::fs::File,
    path: String,
    lines: usize,
    /// Updates passed over while the first temperature was not there
    waited: u32,
    failed: Option<String>,
    /// pid and start time of each process already named in the file
    named: HashMap<u32, u64>,
}

/// What a line of a fixture holds
#[derive(Clone, Copy)]
pub struct Recorded<'a> {
    pub cpu: &'a CpuCollector,
    pub gpu: &'a GpuData,
    pub mem: &'a MemCollector,
    pub net: &'a NetCollector,
    pub procs: &'a [ProcInfo],
    pub shared: &'a Shared,
}

impl Recorder {
    /// None without `RTOP_RECORD`
    pub fn from_env() -> Option<Result<Self, String>> {
        let path = std::env::var_os(RECORD_ENV)?;
        let name = path.to_string_lossy().into_owned();
        Some(
            std::fs::File::create(&path)
                .map(|file| Self::new(file, name.clone()))
                .map_err(|e| format!("{RECORD_ENV}={name}: {e}")),
        )
    }

    fn new(file: std::fs::File, path: String) -> Self {
        Self {
            file,
            path,
            lines: 0,
            waited: 0,
            failed: None,
            named: HashMap::new(),
        }
    }

    pub fn write(&mut self, from: Recorded) {
        // the sensor thread has not answered yet: a replay of this line would show a temperature of nothing
        if self.lines == 0
            && self.waited < SENSOR_WAIT
            && from.shared.got_sensors
            && from.cpu.cpu.temp[0].is_empty()
        {
            self.waited += 1;
            return;
        }
        if self.failed.is_some() {
            return;
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let line = update_line(
            self.lines == 0,
            time,
            system_uptime() as u64,
            from,
            &mut self.named,
        );
        // one write per line, so a reader never sees half of one for long
        match self.file.write_all(&to_bytes(&line)) {
            Ok(()) => self.lines += 1,
            Err(e) => self.failed = Some(e.to_string()),
        }
    }

    /// What to say at the end if the file is not what was asked for
    pub fn problem(&self) -> Option<String> {
        let what = match &self.failed {
            Some(e) => format!("cannot write: {e} ({} lines recorded)", self.lines),
            None if self.lines == 0 => "nothing was recorded: no update ran".to_string(),
            None => return None,
        };
        Some(format!("{RECORD_ENV}={}: {what}", self.path))
    }
}

fn quoted(s: &str) -> String {
    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
    format!("\"{}\"", clean.replace('\\', "\\\\").replace('"', "\\\""))
}

fn list<T>(items: impl IntoIterator<Item = T>, show: impl Fn(T) -> String) -> String {
    let items: Vec<String> = items.into_iter().map(show).collect();
    format!("[{}]", items.join(","))
}

fn newest(history: &VecDeque<i64>) -> String {
    history.back().map_or_else(|| "null".into(), i64::to_string)
}

/// A number that JSON can hold
fn number(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// One line of a fixture, with its newline. <named> remembers the processes whose names the file has
pub fn update_line(
    machine: bool,
    time: u64,
    uptime: u64,
    from: Recorded,
    named: &mut HashMap<u32, u64>,
) -> String {
    let Recorded {
        cpu,
        gpu,
        mem,
        net,
        procs,
        shared,
    } = from;
    let mut out = format!("{{\"time\":{time},\"uptime\":{uptime}");
    if machine {
        let gpus = list(gpu.gpus.iter().zip(&gpu.names), |(g, name)| {
            format!(
                "{{\"name\":{},\"supported\":{},\"temp_max\":{},\"pwr_max_usage\":{}}}",
                quoted(name),
                list(supported_names(&g.supported), quoted),
                g.temp_max,
                g.pwr_max_usage
            )
        });
        let _ = write!(
            out,
            ",\"machine\":{{\"mem_total\":{},\"core_count\":{},\"cpu_name\":{},\"cpu_hz\":{},\"got_sensors\":{},\
             \"cpu_temp_only\":{},\"has_battery\":{},\"supports_watts\":{},\"gpu_pwr_total_max\":{},\"gpus\":{gpus}}}",
            mem.total_mem,
            shared.core_count,
            quoted(&shared.cpu_name),
            quoted(&cpu.cpu_hz),
            cpu.got_sensors,
            cpu.cpu_temp_only,
            cpu.has_battery,
            shared.supports_watts,
            gpu.pwr_total_max
        );
    }
    let c = &cpu.cpu;
    let percent: Vec<String> = CPU_FIELDS
        .iter()
        .filter_map(|f| {
            let v = c.cpu_percent.get(f)?.back()?;
            Some(format!("\"{f}\":{v}"))
        })
        .collect();
    let [a, b, d] = c.load_avg;
    let _ = write!(
        out,
        ",\"cpu\":{{\"cpu_percent\":{{{}}},\"core_percent\":{},\"temp\":{},\"temp_max\":{},\
         \"load_avg\":[{a},{b},{d}],\"usage_watts\":{}",
        percent.join(","),
        list(&c.core_percent, newest),
        list(&c.temp, newest),
        c.temp_max,
        c.usage_watts
    );
    if cpu.has_battery {
        let bat = &cpu.current_bat;
        let _ = write!(
            out,
            ",\"battery\":{{\"percent\":{},\"watts\":{},\"seconds\":{},\"status\":{}}}",
            bat.percent,
            bat.watts,
            bat.seconds,
            quoted(bat.status)
        );
    }
    let gpus = list(&gpu.gpus, |g| {
        format!(
            "{{\"gpu-totals\":{},\"gpu-vram-totals\":{},\"gpu-pwr-totals\":{},\"temp\":{},\
             \"mem_utilization_percent\":{},\"gpu_clock_speed\":{},\"pwr_usage\":{},\"pwr_state\":{},\
             \"mem_total\":{},\"mem_used\":{},\"mem_clock_speed\":{},\"pcie_tx\":{},\"pcie_rx\":{},\
             \"encoder_utilization\":{},\"decoder_utilization\":{}}}",
            newest(&g.totals),
            newest(&g.vram_totals),
            newest(&g.pwr_totals),
            newest(&g.temp),
            newest(&g.mem_utilization_percent),
            g.gpu_clock_speed,
            g.pwr_usage,
            g.pwr_state,
            g.mem_total,
            g.mem_used,
            g.mem_clock_speed,
            g.pcie_tx,
            g.pcie_rx,
            g.encoder_utilization,
            g.decoder_utilization
        )
    });
    let _ = write!(
        out,
        "}},\"gpus\":{gpus},\"gpu-average\":{},\"gpu-vram-total\":{},\"gpu-pwr-total\":{}",
        newest(&gpu.average),
        newest(&gpu.vram_total),
        newest(&gpu.pwr_total)
    );
    record_mem(&mut out, mem);
    record_net(&mut out, net);
    record_proc(&mut out, procs, named);
    out.push_str("}\n");
    out
}

/// `{"name":value,...}` of the names that have one
fn object<'a>(items: impl IntoIterator<Item = (&'a str, Option<String>)>) -> String {
    let items: Vec<String> = items
        .into_iter()
        .filter_map(|(name, value)| Some(format!("{}:{}", quoted(name), value?)))
        .collect();
    format!("{{{}}}", items.join(","))
}

fn record_mem(out: &mut String, m: &MemCollector) {
    let mem = &m.mem;
    let stats = object(MEM_STATS.map(|n| (n, mem.stats.get(n).map(u64::to_string))));
    // without swap its histories stand still: nothing to add
    let percent = object(MEM_STATS.map(|n| {
        let value = mem.percent.get(n).and_then(VecDeque::back);
        let shown = m.has_swap || !n.starts_with("swap");
        (n, value.filter(|_| shown).map(i64::to_string))
    }));
    let mut mounts: Vec<&String> = mem.disks.keys().collect();
    mounts.sort();
    let disks = list(mounts, |mount| {
        let d = &mem.disks[mount];
        format!(
            "{{\"mount\":{},\"name\":{},\"total\":{},\"used\":{},\"free\":{},\"used_percent\":{},\
             \"free_percent\":{},\"io_read\":{},\"io_write\":{},\"io_activity\":{}}}",
            quoted(mount),
            quoted(&d.name),
            d.total,
            d.used,
            d.free,
            d.used_percent,
            d.free_percent,
            newest(&d.io_read),
            newest(&d.io_write),
            newest(&d.io_activity)
        )
    });
    let _ = write!(
        out,
        ",\"mem\":{{\"stats\":{stats},\"percent\":{percent},\"has_swap\":{},\"disk_ios\":{},\
         \"order\":{},\"disks\":{disks}}}",
        m.has_swap,
        m.disk_ios,
        list(&mem.disks_order, |mount| quoted(mount))
    );
}

fn record_net(out: &mut String, n: &NetCollector) {
    let info = n.info();
    let iface = if n.show_empty { "" } else { &n.selected_iface };
    let _ = write!(
        out,
        ",\"net\":{{\"iface\":{},\"ipv4\":{},\"ipv6\":{},\"connected\":{},\"graph_max\":[{},{}]",
        quoted(iface),
        quoted(&info.ipv4),
        quoted(&info.ipv6),
        info.connected,
        n.graph_max[0],
        n.graph_max[1]
    );
    for (name, stat) in net::DIRS.iter().zip(&info.stat) {
        let _ = write!(
            out,
            ",\"{name}\":{{\"speed\":{},\"top\":{},\"total\":{},\"offset\":{}}}",
            stat.speed, stat.top, stat.total, stat.offset
        );
    }
    out.push('}');
}

fn record_proc(out: &mut String, procs: &[ProcInfo], named: &mut HashMap<u32, u64>) {
    let new = procs
        .iter()
        .filter(|p| named.insert(p.pid, p.cpu_s) != Some(p.cpu_s));
    let new = list(new, |p| {
        format!(
            "[{},{},{},{},{},{}]",
            p.pid,
            p.ppid,
            p.cpu_s,
            quoted(&p.name),
            quoted(&p.cmd),
            quoted(&p.user)
        )
    });
    let rows = list(procs, |p| {
        format!(
            "[{},{},{},{},{},{},{}]",
            p.pid,
            p.threads,
            p.mem,
            number(p.cpu_p),
            number(p.cpu_c),
            p.state,
            p.p_nice
        )
    });
    let _ = write!(out, ",\"proc\":{{\"new\":{new},\"list\":{rows}}}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    const FIXTURE: &str = r#"{"time":1000,"uptime":90061,"machine":{"mem_total":17179869184,"core_count":2,"cpu_name":"Te\"st","cpu_hz":"","got_sensors":true,"cpu_temp_only":true,"has_battery":true,"supports_watts":false,"gpu_pwr_total_max":20,"gpus":[{"name":"G","supported":["gpu_utilization","mem_used"],"temp_max":110,"pwr_max_usage":20}]},"cpu":{"cpu_percent":{"total":7,"idle":93},"core_percent":[1,2],"temp":[45,null,null],"temp_max":95,"load_avg":[1.5,2,3],"usage_watts":0,"battery":{"percent":50,"watts":-1,"seconds":60,"status":"charging"}},"gpus":[{"gpu-totals":9,"temp":40,"mem_used":5}],"gpu-average":9,"mem":{"stats":{"used":100,"available":200,"cached":3,"free":4,"swap_total":8,"swap_used":2,"swap_free":6},"percent":{"used":1,"available":99,"cached":0,"free":0,"swap_used":25,"swap_free":75},"has_swap":true,"disk_ios":1,"order":["/","swap"],"disks":[{"mount":"/","name":"root","total":10,"used":4,"free":6,"used_percent":40,"free_percent":60,"io_read":0,"io_write":0,"io_activity":0},{"mount":"swap","name":"swap","total":8,"used":2,"free":6,"used_percent":25,"free_percent":75,"io_read":null,"io_write":null,"io_activity":null}]},"net":{"iface":"en0","ipv4":"192.0.2.1","ipv6":"","connected":true,"graph_max":[10240,20480],"download":{"speed":5,"top":6,"total":7,"offset":0},"upload":{"speed":8,"top":9,"total":10,"offset":0}},"proc":{"new":[[1,0,5,"launchd","/sbin/launchd","root"],[42,1,6,"Te st","/bin/test -x","me"]],"list":[[42,3,1000,1.5,0.25,2,0],[1,4,2000,0,0.001,1,-5]]}}
{"time":1001,"cpu":{"cpu_percent":{"total":8},"core_percent":[3,4],"temp":[46]},"gpus":[{"gpu-totals":10}],"mem":{"stats":{},"percent":{"used":2},"has_swap":false,"disk_ios":1,"order":["/"],"disks":[{"mount":"/","name":"root","io_read":11}]},"net":{"iface":"en0","graph_max":[10240,20480],"download":{"speed":12},"upload":{}},"proc":{"new":[],"list":[[1,4,2000,0,0.001,1,-5],[99,1,1,1,1,1,0]]}}
"#;

    struct State {
        cpu: CpuCollector,
        gpu: GpuData,
        mem: MemCollector,
        net: NetCollector,
        procs: ProcCollector,
        shared: Shared,
    }

    impl State {
        fn new() -> Self {
            Self {
                cpu: CpuCollector::new(&Config::new(), 20),
                gpu: GpuData::default(),
                mem: MemCollector::empty(1, 4096),
                net: NetCollector::new(),
                procs: ProcCollector::default(),
                shared: Shared::default(),
            }
        }

        fn parts(&mut self) -> (Collectors<'_>, &mut Shared) {
            let to = Collectors {
                cpu: &mut self.cpu,
                gpu: &mut self.gpu,
                mem: &mut self.mem,
                net: &mut self.net,
                procs: &mut self.procs,
            };
            (to, &mut self.shared)
        }

        fn init(&mut self, replay: &mut Replay) {
            let (mut to, shared) = self.parts();
            replay.init(&mut to, shared);
        }

        fn step(&mut self, replay: &mut Replay) -> bool {
            replay.step(&mut self.parts().0)
        }

        fn recorded(&self) -> Recorded<'_> {
            Recorded {
                cpu: &self.cpu,
                gpu: &self.gpu,
                mem: &self.mem,
                net: &self.net,
                procs: &self.procs.list.procs,
                shared: &self.shared,
            }
        }

        fn line(&self) -> String {
            update_line(true, 1001, 90061, self.recorded(), &mut HashMap::new())
        }
    }

    // one test: the frozen clock and uptime are global
    #[test]
    fn a_fixture_replaces_the_collectors_and_a_recording_reads_back() {
        let mut s = State::new();
        let mut replay = Replay::parse(FIXTURE, Some(1)).unwrap();
        s.init(&mut replay);
        assert_eq!((frozen_time(), uptime()), (Some(1000), 90061.0));
        assert_eq!((s.shared.core_count, s.shared.gpu_count), (2, 1));
        assert_eq!(s.shared.cpu_name, "Te\"st");
        assert_eq!(s.cpu.cpu.cpu_percent["total"], [7]);
        assert_eq!(s.cpu.cpu.temp[1], [] as [i64; 0]);
        assert_eq!(s.cpu.current_bat.status, "charging");
        assert_eq!(
            s.gpu.gpus[0].temp,
            [0, 40],
            "btop's histories start with a 0"
        );
        assert!(s.gpu.gpus[0].supported.mem_used && !s.gpu.gpus[0].supported.pwr_usage);
        assert_eq!((s.shared.total_mem, s.mem.total_mem), (16 << 30, 16 << 30));
        assert_eq!(s.mem.mem.stats["available"], 200);
        assert_eq!(s.mem.mem.disks_order, ["/", "swap"]);
        assert!(s.mem.mem.disks["swap"].io_read.is_empty() && s.mem.redraw && s.mem.has_swap);
        assert_eq!(s.net.info().ipv4, "192.0.2.1");
        assert_eq!((s.net.graph_max, s.net.redraw), ([10240, 20480], true));
        assert!(s.procs.list.replayed.is_some());
        let pids = |s: &State| s.procs.list.procs.iter().map(|p| p.pid).collect::<Vec<_>>();
        assert_eq!(pids(&s), [42, 1]);
        assert_eq!(
            (&*s.procs.list.procs[0].user, s.procs.list.procs[1].p_nice),
            ("me", -5)
        );

        (s.mem.redraw, s.net.redraw) = (false, false);
        assert!(s.step(&mut replay));
        assert_eq!((frozen_time(), uptime()), (Some(1001), 90061.0));
        assert_eq!(s.cpu.cpu.cpu_percent["total"], [7, 8]);
        assert_eq!(s.cpu.cpu.core_percent[1], [2, 4]);
        assert_eq!(s.mem.mem.percent["used"], [1, 2]);
        assert_eq!(s.mem.mem.disks["/"].io_read, [0, 11]);
        assert!(s.mem.redraw && !s.net.redraw, "swap left the list");
        assert_eq!(s.net.info().bandwidth[0], [5, 12]);
        assert_eq!(s.net.info().bandwidth[1], [8], "no speed, nothing added");
        assert_eq!(pids(&s), [1], "99 was never named");
        assert!(!s.step(&mut replay), "no line left");
        assert_eq!(s.cpu.cpu.cpu_percent["total"], [7, 8]);

        // record the state, and the replay of the recording shows the same newest values
        let mut replay = Replay::parse(FIXTURE, Some(1)).unwrap();
        s.init(&mut replay);
        let line = s.line();
        let mut other = State::new();
        other.init(&mut Replay::parse(&line, None).unwrap());
        assert_eq!(other.line(), line);
        TIME.store(LIVE, Ordering::Relaxed);
        UPTIME.store(LIVE, Ordering::Relaxed);
    }

    #[test]
    fn a_bad_fixture_is_an_error() {
        assert!(Replay::parse("", None).is_err());
        assert!(Replay::parse("{\"cpu\":{}}", None).is_err());
        for cores in ["0", "1e18", "-1", "\"2\""] {
            let line =
                format!("{{\"machine\":{{\"mem_total\":1,\"core_count\":{cores}}},\"cpu\":{{}}}}");
            let e = Replay::parse(&line, None).unwrap_err();
            assert!(e.contains("core_count"), "{cores}: {e}");
        }
        let e = Replay::parse("{\"a\":1}\n{\"a\":}\n", None).unwrap_err();
        assert!(e.starts_with("line 2:"), "{e}");
        assert!(Json::parse("[1] x").is_err());
    }

    #[test]
    fn preload_is_digits_only() {
        assert_eq!((lines_of("0"), lines_of("12")), (Ok(0), Ok(12)));
        for bad in ["", "abc", "-1", "+1", " 1", "1x", "99999999999999999999999"] {
            assert!(lines_of(bad).unwrap_err().contains(PRELOAD_ENV), "{bad:?}");
        }
    }

    #[test]
    fn a_recorder_that_writes_nothing_says_so() {
        let readonly = std::fs::File::open("/dev/null").unwrap();
        let mut record = Recorder::new(readonly, "x".into());
        assert!(record.problem().unwrap().contains("nothing was recorded"));
        let mut s = State::new();
        // a Mac whose sensors never answer is recorded all the same
        s.shared.got_sensors = true;
        for _ in 0..SENSOR_WAIT {
            record.write(s.recorded());
            assert!(record.failed.is_none(), "still waiting");
        }
        record.write(s.recorded());
        assert!(record.problem().unwrap().contains("cannot write"));
    }
}
