// Port of Proc::collect from osx/btop_collect.cpp (btop v1.4.8); what is the same on every system is in proc.rs
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The process collector of macOS, checked against btop's own code on scripted processes (tests/golden/proc.tsv).
//! It gives btop's values with fewer calls.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_long, c_void};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::macos::{timebase, total_ticks};
use super::proc::{DEAD, DetailSource, ProcInfo, ProcList};
use super::replay::frozen_time;
use crate::config::Config;
use crate::shared::get_core_count;
use crate::tools::from_bytes;

const CTL_KERN: c_int = 1;
const KERN_PROC: c_int = 14;
const KERN_PROC_ALL: c_int = 0;
const KERN_PROCARGS2: c_int = 49;
const PROC_PIDTASKINFO: c_int = 4;
const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
/// `struct rusage_info_v2`: 16 bytes of uuid, then numbers of 64 bits
const RUSAGE_INFO_V2: c_int = 2;
const RUSAGE_WORDS: usize = 20;
const DISKIO_BYTESREAD: usize = 18;
const DISKIO_BYTESWRITTEN: usize = 19;
const SC_ARG_MAX: c_int = 1;
const SC_CLK_TCK: c_int = 3;
const EPERM: i32 = 1;
/// btop keeps this much of a command line
const MAX_CMD: usize = 1000;

unsafe extern "C" {
    fn sysconf(name: c_int) -> c_long;
    fn sysctl(
        name: *const c_int,
        count: u32,
        old: *mut c_void,
        old_size: *mut usize,
        new: *mut c_void,
        new_size: usize,
    ) -> c_int;
    fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int)
    -> c_int;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn getpwuid(uid: u32) -> *const Passwd;
    fn mmap(
        at: *mut c_void,
        size: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(at: *mut c_void, size: usize) -> c_int;
}

const PROT_READ_WRITE: c_int = 1 | 2;
const MAP_PRIVATE_ANON: c_int = 0x0002 | 0x1000;

/// Zeroed memory straight from the system, which takes it back at once. The list of 3000 processes needs 2 MB for an
/// instant; malloc would keep them, and also those of every size before
struct Pages {
    at: *mut u8,
    size: usize,
}

impl Pages {
    fn new(size: usize) -> Option<Self> {
        // SAFETY: a new private mapping at an address of the system's choice touches no other memory.
        let at = unsafe {
            mmap(
                std::ptr::null_mut(),
                size,
                PROT_READ_WRITE,
                MAP_PRIVATE_ANON,
                -1,
                0,
            )
        };
        // MAP_FAILED is -1
        (at.addr() != usize::MAX).then_some(Self {
            at: at.cast(),
            size,
        })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping has <size> readable and writable bytes, zero or written since, until it is dropped.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.size) }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        // SAFETY: <at> and <size> are those of the mapping, and no slice of it outlives self.
        unsafe { munmap(self.at.cast(), self.size) };
    }
}

/// The start of `struct passwd`
#[repr(C)]
struct Passwd {
    pw_name: *const c_char,
}

/// The fields btop reads of `struct kinfo_proc`, whose layout is part of macOS's binary interface
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Kinfo {
    start_sec: i64,
    start_usec: i32,
    state: u8,
    pid: i32,
    nice: i8,
    uid: u32,
    ruid: u32,
    ppid: i32,
}

impl Kinfo {
    const SIZE: usize = 648;

    fn parse(raw: &[u8; Self::SIZE]) -> Self {
        let word = |at: usize| i32::from_ne_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
        let (low, high) = (word(0) as u32, word(4));
        Self {
            start_sec: i64::from(high) << 32 | i64::from(low),
            start_usec: word(8),
            state: raw[36],
            pid: word(40),
            nice: raw[242] as i8,
            uid: word(420) as u32,
            ruid: word(392) as u32,
            ppid: word(560),
        }
    }
}

/// `struct proc_taskinfo`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct TaskInfo {
    virtual_size: u64,
    resident_size: u64,
    total_user: u64,
    total_system: u64,
    threads_user: u64,
    threads_system: u64,
    _counts: [i32; 9],
    threadnum: i32,
    _running: [i32; 2],
}

/// rtop's own memory in bytes and the number of its threads
pub fn own_memory_and_threads() -> (u64, usize) {
    let mut info = TaskInfo::default();
    let (pid, size) = (std::process::id() as c_int, size_of::<TaskInfo>() as c_int);
    // SAFETY: the buffer has the size of the struct that this flavour fills.
    unsafe { proc_pidinfo(pid, PROC_PIDTASKINFO, 0, (&raw mut info).cast(), size) };
    (info.resident_size, info.threadnum as usize)
}

/// What macOS said about one process
#[derive(Clone, Copy, Debug)]
enum Task {
    Info(TaskInfo),
    /// Not ours to look at
    Refused,
    /// Gone, or a zombie
    Nothing,
}

/// Name and command line, read once when a process appears
struct Program {
    name: String,
    cmd: String,
}

/// The last part of <path>, the whole of it without a '/'
fn base_name(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'/').next().unwrap_or(path)
}

/// The arguments in a KERN_PROCARGS2 buffer: their number, the program's path, zeros, then each argument and a zero
fn parse_args(raw: &[u8]) -> Vec<u8> {
    let mut cmd = Vec::new();
    let Some((count, rest)) = raw.split_first_chunk::<4>() else {
        return cmd;
    };
    let mut left = i32::from_ne_bytes(*count);
    let Some(path_end) = rest.iter().position(|&c| c == 0) else {
        return cmd;
    };
    let Some(start) = rest[path_end..].iter().position(|&c| c != 0) else {
        return cmd;
    };
    let mut rest = &rest[path_end + start..];
    while left > 0 && cmd.len() < MAX_CMD {
        left -= 1;
        let end = rest.iter().position(|&c| c == 0);
        cmd.extend_from_slice(&rest[..end.unwrap_or(rest.len())]);
        cmd.push(b' ');
        match end {
            Some(end) => rest = &rest[end + 1..],
            None => break,
        }
    }
    cmd.pop();
    cmd
}

/// btop's name and command line from the program's path (None when macOS knows none) and its arguments
fn program(path: Option<&[u8]>, args: &[u8]) -> Program {
    let name = path.map_or(&b"<defunct>"[..], base_name);
    let mut cmd = parse_args(args);
    if cmd.is_empty() {
        cmd = name.to_vec();
    }
    cmd.truncate(MAX_CMD);
    Program {
        name: from_bytes(name),
        cmd: from_bytes(&cmd),
    }
}

/// btop's `get_status`. It tests the bits of a number, so a sleeping process (3) is "Running" (2) too
fn get_status(state: u8) -> &'static str {
    match state {
        s if s & 2 != 0 => "Running",
        s if s & 3 != 0 => "Sleeping",
        s if s & 1 != 0 => "Idle",
        s if s & 4 != 0 => "Stopped",
        s if s & 5 != 0 => "Zombie",
        _ => "Unknown",
    }
}

/// Where the collector reads from: this Mac, or a test's script
trait Source {
    /// Ticks of all cores since boot
    fn ticks(&mut self) -> u64;
    /// Every process; false when macOS gives no list
    fn list(&mut self, out: &mut Vec<Kinfo>) -> bool;
    fn task(&mut self, pid: i32) -> Task;
    fn program(&mut self, pid: i32) -> Program;
    fn user(&mut self, uid: u32) -> String;
    /// Bytes read from and written to disks. None for a process that is not ours
    fn disk_io(&mut self, pid: u32) -> Option<(u64, u64)>;
    fn now_micros(&mut self) -> u64;
}

/// This Mac, with the buffers its answers need
#[derive(Default)]
struct Mac {
    /// Bytes that the list of processes needs
    list: usize,
    args: Vec<u8>,
}

impl Source for Mac {
    fn ticks(&mut self) -> u64 {
        total_ticks()
    }

    fn list(&mut self, out: &mut Vec<Kinfo>) -> bool {
        out.clear();
        let mib = [CTL_KERN, KERN_PROC, KERN_PROC_ALL, 0];
        for _ in 0..4 {
            if let Some(mut pages) = (self.list > 0).then(|| Pages::new(self.list)).flatten() {
                let raw = pages.bytes();
                let mut size = raw.len();
                // SAFETY: the kernel writes at most <size> bytes, the buffer's length, and then sets it to what it wrote.
                let error = unsafe {
                    sysctl(
                        mib.as_ptr(),
                        4,
                        raw.as_mut_ptr().cast(),
                        &mut size,
                        std::ptr::null_mut(),
                        0,
                    )
                };
                if error == 0 && size > 0 && size <= raw.len() {
                    out.extend(raw[..size].as_chunks().0.iter().map(Kinfo::parse));
                    return true;
                }
            }
            // Too small, or the first time: ask for the size, and leave room for new processes
            let mut size = 0;
            // SAFETY: without a buffer the kernel only sets <size>.
            let error = unsafe {
                sysctl(
                    mib.as_ptr(),
                    4,
                    std::ptr::null_mut(),
                    &mut size,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if error != 0 || size == 0 {
                return false;
            }
            self.list = size + 64 * Kinfo::SIZE;
        }
        false
    }

    fn task(&mut self, pid: i32) -> Task {
        let mut info = TaskInfo::default();
        let size = size_of::<TaskInfo>() as c_int;
        // SAFETY: the kernel writes at most <size> bytes, the struct's size.
        if unsafe { proc_pidinfo(pid, PROC_PIDTASKINFO, 0, (&raw mut info).cast(), size) } == size {
            return Task::Info(info);
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(EPERM) => Task::Refused,
            _ => Task::Nothing,
        }
    }

    fn program(&mut self, pid: i32) -> Program {
        let mut path = [0u8; PROC_PIDPATHINFO_MAXSIZE];
        // SAFETY: at most the buffer's size is written.
        let length = unsafe { proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        let path = (length > 0).then(|| path.split(|&c| c == 0).next().unwrap_or(&[]));
        if self.args.is_empty() {
            // SAFETY: sysconf has no preconditions.
            self.args = vec![0; unsafe { sysconf(SC_ARG_MAX) }.max(0) as usize];
        }
        let (mib, mut size) = ([CTL_KERN, KERN_PROCARGS2, pid], self.args.len());
        // SAFETY: at most <size> bytes are written, the buffer's length, and <size> then says how many.
        let error = unsafe {
            sysctl(
                mib.as_ptr(),
                3,
                self.args.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        let args = if error == 0 {
            &self.args[..size.min(self.args.len())]
        } else {
            &[]
        };
        program(path, args)
    }

    fn user(&mut self, uid: u32) -> String {
        // SAFETY: getpwuid returns null or an entry that stays valid until the next call; its name is copied here.
        unsafe {
            match getpwuid(uid).as_ref() {
                Some(entry) => CStr::from_ptr(entry.pw_name).to_string_lossy().into_owned(),
                None => uid.to_string(),
            }
        }
    }

    fn disk_io(&mut self, pid: u32) -> Option<(u64, u64)> {
        let mut usage = [0u64; RUSAGE_WORDS];
        // SAFETY: the buffer has the size of the struct this flavor fills.
        let error =
            unsafe { proc_pid_rusage(pid as c_int, RUSAGE_INFO_V2, usage.as_mut_ptr().cast()) };
        (error == 0).then_some((usage[DISKIO_BYTESREAD], usage[DISKIO_BYTESWRITTEN]))
    }

    fn now_micros(&mut self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        now.map_or(0, |d| d.as_micros() as u64)
    }
}

/// What the collector keeps about a process beside btop's own data
#[derive(Clone, Copy)]
struct Known {
    /// Its place in the list. None for one that started while the list was paused
    at: Option<usize>,
    /// The update that saw it last
    update: u64,
    /// Refused while its start time and owners were these
    refused: Option<(i64, i32, u32, u32)>,
    /// It died while the list was paused. The pid may be another process's since
    dead: bool,
}

/// The arguments of a collect that are not settings
#[derive(Clone, Copy)]
struct Machine {
    /// The box's width
    width: i32,
    total_mem: u64,
}

/// btop's `Proc::collect` state
pub struct ProcCollector {
    pub list: ProcList,
    known: HashMap<u32, Known>,
    users: HashMap<u32, Rc<str>>,
    kinfos: Vec<Kinfo>,
    mac: Mac,
    old_ticks: u64,
    update: u64,
    core_count: i32,
    /// btop's `machTck` and `clkTck`
    mach_ticks: f64,
    clock_ticks: u64,
}

impl Default for ProcCollector {
    fn default() -> Self {
        // SAFETY: sysconf has no preconditions.
        let clock_ticks = unsafe { sysconf(SC_CLK_TCK) };
        Self {
            list: ProcList::default(),
            known: HashMap::new(),
            users: HashMap::new(),
            kinfos: Vec::new(),
            mac: Mac::default(),
            old_ticks: 0,
            update: 0,
            core_count: get_core_count(),
            // btop divides the two as integers: 125 / 3 is 41
            mach_ticks: timebase().map_or(100.0, |t| f64::from(t.numer / t.denom.max(1))),
            clock_ticks: if clock_ticks > 0 {
                clock_ticks as u64
            } else {
                100
            },
        }
    }
}

impl ProcCollector {
    /// btop's `Proc::collect`. <width> is the box's
    pub fn collect(&mut self, cfg: &Config, no_update: bool, width: i32, total_mem: u64) {
        if let Some(replayed) = self.list.replayed {
            let source = DetailSource {
                core_count: replayed.core_count,
                total_mem,
                width,
                now_seconds: frozen_time().unwrap_or(0) as u64,
                units_per_second: 1_000_000,
                status: get_status,
                smaps: None,
                io: (None, None),
            };
            self.list.replay(cfg, no_update, &source);
            return;
        }
        let mut mac = std::mem::take(&mut self.mac);
        self.collect_from(&mut mac, cfg, no_update, Machine { width, total_mem });
        self.mac = mac;
    }

    fn collect_from(
        &mut self,
        source: &mut impl Source,
        cfg: &Config,
        no_update: bool,
        machine: Machine,
    ) {
        let mut changes = self.list.settings(cfg);
        let detailed_pid = cfg
            .get_b("show_detailed")
            .then(|| cfg.get_i("detailed_pid") as u32);
        //* Use pids from last update if only changing filter, sorting or tree options
        if no_update && !self.list.procs.is_empty() {
            if let Some(pid) = detailed_pid.filter(|&pid| pid != self.list.detailed.last_pid) {
                self.details(source, cfg, pid, machine);
            }
        } else {
            changes.filter = true;
            if self.read(source, cfg) {
                if let Some(pid) = detailed_pid {
                    let known = self.known.get(&pid);
                    if known.is_some_and(|k| k.update == self.update && k.at.is_some() && !k.dead) {
                        self.details(source, cfg, pid, machine);
                    } else {
                        self.list.details_dead();
                    }
                }
                // a pid that came back is the old process until the next update
                if !cfg.get_b("pause_proc_list") {
                    self.known.values_mut().for_each(|k| k.dead = false);
                }
            }
        }
        let (known, update) = (&self.known, self.update);
        let is_found = |pid| known.get(&pid).is_some_and(|k| k.update == update);
        self.list.arrange(cfg, changes, no_update, is_found);
    }

    fn details(&mut self, source: &mut impl Source, cfg: &Config, pid: u32, machine: Machine) {
        let detail = DetailSource {
            core_count: self.core_count,
            total_mem: machine.total_mem,
            width: machine.width,
            now_seconds: source.now_micros() / 1_000_000,
            units_per_second: 1_000_000,
            status: get_status,
            smaps: None,
            io: source.disk_io(pid).unzip(),
        };
        self.list.collect_details(cfg, pid, &detail);
    }

    /// Update the list. False when macOS gives none
    fn read(&mut self, source: &mut impl Source, cfg: &Config) -> bool {
        let (per_core, pause) = (cfg.get_b("proc_per_core"), cfg.get_b("pause_proc_list"));
        let procs = &mut self.list.procs;
        self.update += 1;
        // the list was sorted since the last update
        for (at, process) in procs.iter().enumerate() {
            if let Some(known) = self.known.get_mut(&process.pid) {
                known.at = Some(at);
            }
        }
        let ticks = source.ticks();
        let elapsed = (ticks.wrapping_sub(self.old_ticks)).wrapping_mul(self.clock_ticks) as f64;
        let cores = f64::from(if per_core { self.core_count } else { 1 });
        let most = 100.0 * f64::from(self.core_count);
        let now = source.now_micros();
        let mut kinfos = std::mem::take(&mut self.kinfos);
        if !source.list(&mut kinfos) {
            self.kinfos = kinfos;
            return false;
        }

        for kinfo in kinfos.iter().filter(|k| k.pid >= 1) {
            let pid = kinfo.pid as u32;
            let started = (kinfo.start_sec * 1_000_000 + i64::from(kinfo.start_usec)) as u64;
            let known = self.known.entry(pid).or_insert(Known {
                at: None,
                update: 0,
                refused: None,
                dead: false,
            });
            known.update = self.update;
            //? Only add new processes if not paused
            if known.dead || (known.at.is_none() && pause) {
                continue;
            }
            let at = *known.at.get_or_insert_with(|| {
                //? Get program name, command, username and parent pid
                let Program { name, cmd } = source.program(kinfo.pid);
                let user = self.users.entry(kinfo.uid);
                procs.push(ProcInfo {
                    pid,
                    name,
                    cmd,
                    user: user
                        .or_insert_with(|| source.user(kinfo.uid).into())
                        .clone(),
                    ppid: kinfo.ppid as u32,
                    cpu_s: started,
                    ..Default::default()
                });
                procs.len() - 1
            });
            let process = &mut procs[at];
            process.p_nice = i64::from(kinfo.nice);
            process.state = kinfo.state;

            //? Get threads, mem and cpu usage. A refusal stands while the process keeps its start time and owners
            let owners = Some((kinfo.start_sec, kinfo.start_usec, kinfo.uid, kinfo.ruid));
            let task = if known.refused == owners {
                Task::Refused
            } else {
                source.task(kinfo.pid)
            };
            known.refused = owners.filter(|_| matches!(task, Task::Refused));
            let cpu_t = if let Task::Info(info) = task {
                process.threads = info.threadnum as u64;
                process.mem = info.resident_size;
                let cpu_t = info.total_user.wrapping_add(info.total_system);
                if process.cpu_t == 0 {
                    process.cpu_t = cpu_t;
                }
                cpu_t
            } else {
                process.threads = 0;
                process.mem = 0;
                process.cpu_t
            };

            //? Process cpu usage since last update, and since process start
            let used = cpu_t.wrapping_sub(process.cpu_t) as f64 * self.mach_ticks;
            process.cpu_p = ((used / elapsed).round() * cores / 1000.0).clamp(0.0, most);
            process.cpu_c = cpu_t as f64 * self.mach_ticks / now.wrapping_sub(process.cpu_s) as f64;
            process.cpu_t = cpu_t;
        }
        self.kinfos = kinfos;

        let (update, known) = (self.update, &mut self.known);
        if pause {
            //? Set correct state of dead processes if paused
            let keep_usage = cfg.get_b("keep_dead_proc_usage");
            for p in procs.iter_mut() {
                let Some(known) = known.get_mut(&p.pid).filter(|k| k.update != update) else {
                    continue;
                };
                if p.state != DEAD {
                    p.death_time =
                        (source.now_micros() / 1_000_000).wrapping_sub(p.cpu_s / 1_000_000);
                }
                p.state = DEAD;
                known.dead = true;
                if !keep_usage {
                    p.cpu_p = 0.0;
                    p.mem = 0;
                }
            }
            known.retain(|_, k| k.update == update || k.at.is_some());
        } else {
            //? Clear dead processes
            known.retain(|_, k| k.update == update);
            procs.retain(|p| known.contains_key(&p.pid));
        }
        self.old_ticks = ticks;
        true
    }
}

#[cfg(test)]
mod tests {
    //! The rows of tests/golden/proc.tsv (tools/golden/proc_probe.cpp) that btop's macOS collector made
    use super::super::macos::{Ticks, sum_ticks};
    use super::super::proc::Requests;
    use super::super::proc::tests::{MACOS_ROWS, equal, golden, num, show, show_details};
    use super::*;

    fn unhex(text: &str) -> Bytes {
        let byte = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
        (text != "-").then(|| (0..text.len()).step_by(2).map(byte).collect())
    }

    type Bytes = Option<Vec<u8>>;

    /// What the kernel answers during one update
    struct Script {
        users: HashMap<u32, String>,
        /// Path and KERN_PROCARGS2 buffer
        programs: Vec<(Bytes, Bytes)>,
        ticks: Vec<Ticks>,
        now: u64,
        list: Option<Vec<Kinfo>>,
        /// Task, and place in <programs>
        tasks: HashMap<i32, (Task, usize)>,
    }

    impl Script {
        /// Take over an update of the row, with what the keys ask for; returns its no_update
        fn step(&mut self, step: &str, cfg: &mut Config, requests: &mut Requests) -> bool {
            let mut parts = step.split(';');
            let head: Vec<&str> = parts.next().unwrap().split(':').collect();
            cfg.set_s("proc_sorting", head[0]);
            cfg.set_b("proc_reversed", head[1] == "1");
            cfg.set_b("proc_per_core", head[2] == "1");
            let switches = [
                "proc_tree",
                "pause_proc_list",
                "keep_dead_proc_usage",
                "proc_aggregate",
                "show_detailed",
            ];
            for (name, on) in switches.iter().zip(head[7].bytes()) {
                cfg.set_b(name, on == b'1');
            }
            cfg.set_i("proc_tree_auto_collapse", num(head[8]));
            cfg.set_i("detailed_pid", num(head[9]));
            let pid = |text: &str| u32::try_from(num::<i32>(text)).ok();
            requests.collapse = pid(head[10]).or(requests.collapse);
            requests.expand = pid(head[11]).or(requests.expand);
            requests.toggle_children = pid(head[12]).or(requests.toggle_children);
            requests.collapse_all |= pid(head[13]).is_some();
            cfg.set_i("proc_start", num(head[14]));
            cfg.set_i("proc_selected", num(head[15]));
            cfg.set_i("selected_pid", num(head[16]));
            let filter = unhex(head[17]).unwrap_or_default();
            cfg.set_s("proc_filter", &from_bytes(&filter));
            self.now = num(head[5]);
            let core = |c: &str| Ticks::try_from(c.split(',').map(num).collect::<Vec<u32>>());
            self.ticks = head[6].split('/').map(|c| core(c).unwrap()).collect();
            self.tasks.clear();
            let mut list = Vec::new();
            for part in parts {
                let f: Vec<&str> = part.split(':').collect();
                let kinfo = Kinfo {
                    pid: num(f[0]),
                    ppid: num(f[1]),
                    uid: num(f[2]),
                    ruid: num(f[3]),
                    nice: num(f[4]),
                    state: num(f[5]),
                    start_sec: num(f[6]),
                    start_usec: num(f[7]),
                };
                let task = match f[9] {
                    "gone" => Task::Nothing,
                    "refused" => Task::Refused,
                    info => {
                        let info: Vec<u64> = info.split('/').map(num).collect();
                        Task::Info(TaskInfo {
                            threadnum: info[0] as i32,
                            resident_size: info[1],
                            total_user: info[2],
                            total_system: info[3],
                            ..Default::default()
                        })
                    }
                };
                // -1: no program
                let program = num::<i32>(f[8]) as usize;
                self.tasks.insert(kinfo.pid, (task, program));
                list.push(kinfo);
            }
            self.list = (head[4] == "1").then_some(list);
            head[3] == "1"
        }
    }

    impl Source for Script {
        fn ticks(&mut self) -> u64 {
            sum_ticks(&self.ticks)
        }

        fn list(&mut self, out: &mut Vec<Kinfo>) -> bool {
            out.clear();
            out.extend(self.list.iter().flatten());
            self.list.is_some()
        }

        fn task(&mut self, pid: i32) -> Task {
            self.tasks[&pid].0
        }

        fn program(&mut self, pid: i32) -> Program {
            match self.programs.get(self.tasks[&pid].1) {
                Some((path, args)) => program(path.as_deref(), args.as_deref().unwrap_or(&[])),
                None => program(None, &[]),
            }
        }

        fn user(&mut self, uid: u32) -> String {
            // as Mac::user does
            self.users
                .get(&uid)
                .cloned()
                .unwrap_or_else(|| uid.to_string())
        }

        fn disk_io(&mut self, pid: u32) -> Option<(u64, u64)> {
            // as the probe's proc_pid_rusage
            let ours = matches!(self.task(pid as i32), Task::Info(_));
            ours.then_some((u64::from(pid) * 1_234_567, u64::from(pid) * 7))
        }

        fn now_micros(&mut self) -> u64 {
            self.now
        }
    }

    fn collect(row: &[&str], expected: &str) -> Result<(), String> {
        let shared: Vec<i32> = row[2].split(':').map(num).collect();
        let pairs = |text: &str| -> Vec<(String, String)> {
            let pair = |p: &str| p.split_once(':').map(|(a, b)| (a.into(), b.into()));
            text.split(';').map(|p| pair(p).unwrap()).collect()
        };
        let mut script = Script {
            users: pairs(row[3])
                .into_iter()
                .map(|(id, name)| (num(&id), name))
                .collect(),
            programs: pairs(row[4])
                .iter()
                .map(|(path, args)| (unhex(path), unhex(args)))
                .collect(),
            ticks: Vec::new(),
            now: 0,
            list: None,
            tasks: HashMap::new(),
        };
        let mut collector = ProcCollector {
            core_count: shared[0],
            mach_ticks: f64::from(shared[1]),
            clock_ticks: shared[2] as u64,
            ..Default::default()
        };
        let mut cfg = Config::new();
        let (steps, lists) = (row[5].split('|'), expected.split('|'));
        assert_eq!(steps.clone().count(), lists.clone().count());
        for (at, (step, btop)) in steps.zip(lists).enumerate() {
            let no_update = script.step(step, &mut cfg, &mut collector.list.requests);
            collector.list.redraw = false;
            let machine = Machine {
                width: 100,
                total_mem: 8 << 30,
            };
            collector.collect_from(&mut script, &cfg, no_update, machine);
            let list = &mut collector.list;
            if std::mem::take(&mut list.locate_selection) {
                let mut box_ = crate::draw::Proc::default();
                (box_.select_max, box_.selected_pid) = (7, cfg.get_i("selected_pid"));
                box_.locate_selection(&mut cfg, list);
            }
            let mut rtop: Vec<String> =
                list.procs.iter().map(|p| show(p, str::to_string)).collect();
            rtop.push(show_details(list, &cfg, str::to_string));
            if rtop.join(";") != btop {
                let btop: Vec<&str> = btop.split(';').collect();
                let place = (0..btop.len().max(rtop.len()))
                    .find(|&i| btop.get(i).copied() != rtop.get(i).map(String::as_str))
                    .unwrap();
                let settings = step
                    .split(';')
                    .next()
                    .unwrap()
                    .split(':')
                    .collect::<Vec<_>>()
                    .join(":");
                return equal(
                    &format!("{} update {at} ({settings}) place {place}", row[1]),
                    btop.get(place).unwrap_or(&"none"),
                    rtop.get(place).map_or("none", String::as_str),
                );
            }
        }
        Ok(())
    }

    #[test]
    fn collects_as_btop() {
        let rows = golden(MACOS_ROWS, |row, expected| {
            (row[0] == "collect").then(|| collect(row, expected))
        });
        assert!(rows > 70, "only {rows} golden rows");
    }

    #[test]
    fn reads_programs_as_btop() {
        let rows = golden(MACOS_ROWS, |row, expected| {
            let ["program", path, args] = row else {
                return None;
            };
            let (name, cmd) = expected.split_once(':').unwrap();
            let text = |hex| from_bytes(&unhex(hex).unwrap());
            let args = unhex(args).unwrap_or_default();
            let got = program(unhex(path).as_deref(), &args);
            let result = equal(&format!("name of {row:?}"), &text(name), &got.name);
            Some(result.and_then(|()| equal(&format!("cmd of {row:?}"), &text(cmd), &got.cmd)))
        });
        assert!(rows > 100, "only {rows} golden rows");
    }

    #[test]
    fn reads_the_kernels_structs() {
        let rows = golden(MACOS_ROWS, |row, expected| {
            let got = match row[0] {
                "kinfo" => {
                    let k = Kinfo::parse(unhex(row[1]).unwrap().as_slice().try_into().unwrap());
                    let start = format!("{}:{}", k.start_sec, k.start_usec);
                    let ids = format!("{}:{}:{}", k.uid, k.ruid, k.ppid);
                    format!("{start}:{}:{}:{}:{ids}", k.state, k.pid, k.nice)
                }
                "task" => {
                    let raw = unhex(row[1]).unwrap();
                    assert_eq!(raw.len(), size_of::<TaskInfo>());
                    // SAFETY: <raw> has the struct's size, and every byte pattern is a TaskInfo.
                    let t: TaskInfo = unsafe { raw.as_ptr().cast::<TaskInfo>().read_unaligned() };
                    let times = format!("{}:{}", t.total_user, t.total_system);
                    format!("{}:{}:{times}", t.threadnum, t.resident_size)
                }
                _ => return None,
            };
            Some(equal(row[0], expected, &got))
        });
        assert!(rows > 20, "only {rows} golden rows");
    }

    /// Print what the collector sees, for tools/golden/live_proc.sh
    #[test]
    #[ignore = "reads this Mac: tools/golden/live_proc.sh compares it with btop's own collector"]
    fn live() {
        use std::time::Duration;
        let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
        let start = std::env::var("LIVE_START").expect("LIVE_START: see live_proc.sh");
        let start = UNIX_EPOCH + Duration::from_secs(start.parse().unwrap());
        let (cfg, mut proc) = (Config::new(), ProcCollector::default());
        println!("\nLIVE self {}", std::process::id());
        for n in 0..6 {
            let next = start + Duration::from_secs(n);
            std::thread::sleep(next.duration_since(SystemTime::now()).unwrap_or_default());
            let begin = proc.mac.now_micros();
            proc.collect(&cfg, false, 100, 1 << 34);
            println!("LIVE at {n} {begin} {}", proc.mac.now_micros());
            for p in &proc.list.procs {
                println!(
                    "LIVE proc {n} {} {} {} {} {} {} {} {:.3} {:.6} u{} n{} c{}",
                    p.pid,
                    p.cpu_s,
                    p.ppid,
                    p.p_nice,
                    p.state,
                    p.threads,
                    p.mem,
                    p.cpu_p,
                    p.cpu_c,
                    hex(&p.user),
                    hex(&p.name),
                    hex(&p.cmd)
                );
            }
        }
    }
}
