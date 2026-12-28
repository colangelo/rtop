// Port of the Proc namespace of linux/btop_collect.cpp (btop v1.4.8); what is the same on every system is in proc.rs
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The process collector of Linux, checked against btop's own code on made-up /proc trees (tests/golden/proc_linux.tsv).
//! It is built on macOS too when testing: it only reads files.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::proc::{DEAD, DetailSource, ProcInfo, ProcList};
#[cfg(target_os = "linux")]
use super::replay::frozen_time;
use crate::config::Config;
use crate::shared::get_core_count;
use crate::tools::from_bytes;

const KTHREADD: u32 = 2;
/// Updates until the pids of the kernel's threads are read anew
const KERNEL_PIDS_UPDATES: u32 = 256;
/// Bytes of a command line that are kept
const MAX_CMD: usize = 1000;

/// A file's text, read as btop reads it from a `std::ifstream`: at the end of the text it is no longer good, and what
/// is asked of it then changes nothing
struct Text<'a> {
    left: &'a [u8],
    good: bool,
}

impl<'a> Text<'a> {
    fn new(text: &'a [u8]) -> Self {
        Self {
            left: text,
            good: true,
        }
    }

    /// `std::getline`: up to <end>, which is taken off. None where C++ leaves the string as it was
    fn getline(&mut self, end: u8) -> Option<&'a [u8]> {
        if !self.good {
            return None;
        }
        let at = self.left.iter().position(|&b| b == end);
        self.good = at.is_some();
        let line = &self.left[..at.unwrap_or(self.left.len())];
        self.left = at.map_or(&[], |at| &self.left[at + 1..]);
        Some(line)
    }

    /// `ignore(SSmax, end)`
    fn ignore(&mut self, end: u8) {
        self.getline(end);
    }

    fn peek(&mut self) -> Option<u8> {
        self.good &= !self.left.is_empty();
        self.left.first().copied().filter(|_| self.good)
    }

    /// `>>` for a `uint64_t`: None where the stream was at its end, 0 where there is no number
    fn number(&mut self) -> Option<u64> {
        let blanks = self.left.iter().take_while(|&&b| is_space(b)).count();
        self.left = &self.left[blanks..];
        self.peek()?;
        let digits = |text: &[u8]| text.iter().take_while(|b| b.is_ascii_digit()).count();
        let sign = usize::from(matches!(self.left[0], b'+' | b'-'));
        let end = sign + digits(&self.left[sign..]);
        let value = stoull(&self.left[..end]);
        self.left = &self.left[end..];
        self.good = value.is_some() && !self.left.is_empty();
        Some(value.unwrap_or(if end > sign { u64::MAX } else { 0 }))
    }
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

/// The sign and the digits at the start of a text, as `strtoull` reads them. None where `std::sto…` throws
fn integer(text: &[u8]) -> Option<(bool, u64)> {
    let blanks = text.iter().take_while(|&&b| is_space(b)).count();
    let text = &text[blanks..];
    let negative = text.first() == Some(&b'-');
    let text = &text[usize::from(matches!(text.first(), Some(b'+' | b'-')))..];
    let digits = text.iter().take_while(|b| b.is_ascii_digit());
    let mut value = None;
    for digit in digits {
        let tens = value.unwrap_or(0u64).checked_mul(10)?;
        value = Some(tens.checked_add(u64::from(digit - b'0'))?);
    }
    Some((negative, value?))
}

fn stoull(text: &[u8]) -> Option<u64> {
    integer(text).map(|(negative, n)| if negative { n.wrapping_neg() } else { n })
}

fn stoll(text: &[u8]) -> Option<i64> {
    let (negative, n) = integer(text)?;
    let value = i128::from(n) * if negative { -1 } else { 1 };
    value.try_into().ok()
}

/// btop's `proc_states`
fn get_status(state: u8) -> &'static str {
    match state {
        b'R' => "Running",
        b'S' => "Sleeping",
        b'D' => "Waiting",
        b'Z' => "Zombie",
        b'T' => "Stopped",
        b't' => "Tracing",
        b'X' | b'x' => "Dead",
        b'K' => "Wakekill",
        b'P' => "Parked",
        _ => "Unknown",
    }
}

/// The first line of comm
fn name(comm: &[u8]) -> &[u8] {
    Text::new(comm).getline(b'\n').unwrap_or_default()
}

/// The arguments of cmdline with a space between them
fn command(cmdline: &[u8]) -> Vec<u8> {
    let mut cmd: Vec<u8> = cmdline
        .iter()
        .take(MAX_CMD + 1)
        .map(|&b| if b == 0 { b' ' } else { b })
        .collect();
    if cmdline.last().is_some_and(|&b| b != 0) && cmdline.len() <= MAX_CMD {
        cmd.push(b' ');
    }
    cmd.truncate(MAX_CMD);
    cmd.pop();
    cmd
}

/// The first number of the line "Uid:" of status
fn uid(status: &[u8]) -> &[u8] {
    let mut text = Text::new(status);
    while text.good {
        if text.getline(b':') == Some(b"Uid") {
            if text.peek().is_some() {
                text.left = &text.left[1..];
            }
            return text.getline(b'\t').unwrap_or_default();
        }
        text.ignore(b'\n');
    }
    b""
}

/// KiB of memory in smaps. None where btop finds no number after an "Rs…:"
fn smaps_rss(smaps: &[u8]) -> Option<u64> {
    let mut text = Text::new(smaps);
    let (mut rss, mut number) = (0u64, &b""[..]);
    while text.good {
        text.ignore(b'R');
        if text.peek() == Some(b's') {
            text.ignore(b':');
            number = text.getline(b'k').unwrap_or(number);
            rss = rss.wrapping_add(stoull(number)?);
        }
    }
    Some(rss)
}

/// Bytes read from and written to disks in io, each when it is there
fn disk_io(io: &[u8]) -> (Option<u64>, Option<u64>) {
    let mut text = Text::new(io);
    let mut read = None;
    while let Some(name) = text.getline(b':') {
        if name.ends_with(b"read_bytes") {
            read = text.getline(b'\n').and_then(stoull);
            if read.is_none() {
                break;
            }
        } else if name.ends_with(b"write_bytes") {
            return (read, text.getline(b'\n').and_then(stoull));
        } else {
            text.ignore(b'\n');
        }
    }
    (read, None)
}

/// Ticks of all cores since boot, up to the guest's, which are in the user's
fn total_ticks(stat: &[u8]) -> u64 {
    let mut text = Text::new(stat);
    text.ignore(b' ');
    let mut sum = 0u64;
    for _ in 0..8 {
        let left = text.left;
        match text.number() {
            // a number that is none ends the reading and is not counted
            Some(ticks) if stoull(left).is_some() => sum = sum.wrapping_add(ticks),
            _ => break,
        }
    }
    sum
}

/// Read /proc/[pid]/stat into <process>, whose name has <spaces>. Gives its cpu time when all of it was there.
/// <total_mem>: the machine's memory, and how many digits its KiB have
fn read_stat(
    stat: &[u8],
    spaces: usize,
    process: &mut ProcInfo,
    (total_mem, total_mem_len): (u64, usize),
    page_size: u64,
) -> StatRead {
    let mut text = Text::new(stat);
    let (mut field, mut next) = (0, 3);
    let mut cpu_t = 0u64;
    loop {
        while text.good {
            field += 1;
            if field >= next + spaces {
                break;
            }
            text.ignore(b' ');
        }
        let Some(word) = text.getline(b' ') else {
            return StatRead::Short;
        };
        let number = stoull(word);
        match (field - spaces, number) {
            //? Process state
            (3, _) => {
                let Some(&state) = word.first() else {
                    return StatRead::Broken;
                };
                process.state = state;
                if process.ppid != 0 {
                    next = 14;
                }
            }
            //? Nice value
            (19, _) => match stoll(word) {
                Some(nice) => process.p_nice = nice,
                None => return StatRead::Broken,
            },
            //? RSS memory (can be inaccurate, but parsing smaps increases total cpu usage by ~20x)
            (24, _) if word.len() > total_mem_len => {
                process.mem = total_mem;
                return StatRead::Whole(cpu_t);
            }
            (_, None) => return StatRead::Broken,
            //? Parent pid
            (4, Some(ppid)) => {
                process.ppid = ppid as u32;
                next = 14;
            }
            //? Process utime and stime
            (14, Some(ticks)) => cpu_t = ticks,
            (15, Some(ticks)) => {
                cpu_t = cpu_t.wrapping_add(ticks);
                next = 19;
            }
            //? Number of threads
            (20, Some(threads)) => {
                process.threads = threads;
                if process.cpu_s == 0 {
                    next = 22;
                    process.cpu_t = cpu_t;
                } else {
                    next = 24;
                }
            }
            //? Get cpu seconds if missing
            (22, Some(started)) => {
                process.cpu_s = started;
                next = 24;
            }
            (24, Some(pages)) => {
                process.mem = pages.wrapping_mul(page_size);
                return StatRead::Whole(cpu_t);
            }
            (_, Some(_)) => {}
        }
    }
}

#[derive(Debug, PartialEq)]
enum StatRead {
    /// All of it, with the cpu time used
    Whole(u64),
    /// It ends before the memory
    Short,
    /// Something that is no number, where btop goes on with the next process at once
    Broken,
}

/// Where the collector reads from: this machine, or a test's script
pub(crate) trait Source {
    /// The numbered folders of /proc, in its order
    fn pids(&mut self, out: &mut Vec<u32>);
    /// A file of /proc, or of a process in it. None when it cannot be opened
    fn read(&mut self, pid: Option<u32>, file: &str) -> Option<&[u8]>;
    fn exists(&self, pid: u32, file: &str) -> bool;
    /// /etc/passwd when it changed since the last call; the text is None when it cannot be opened
    fn passwd(&mut self) -> Option<Option<&[u8]>>;
    /// getpwuid's name
    fn user(&mut self, uid: i32) -> Option<String>;
    /// Seconds since the system started
    fn uptime(&mut self) -> Option<f64> {
        let seconds = Text::new(self.read(None, "uptime")?).getline(b' ')?;
        std::str::from_utf8(seconds).ok()?.trim().parse().ok()
    }
}

/// What is known of a pid beside its ProcInfo
struct Known {
    /// Place in the list. None for a new process while the list is paused
    at: Option<usize>,
    /// The last update that found it
    update: u64,
    /// Spaces in the name, which stat's fields are counted without
    spaces: usize,
    /// It died while the list was paused
    dead: bool,
}

/// btop's `Proc::collect` state
pub struct ProcCollector {
    pub list: ProcList,
    known: HashMap<u32, Known>,
    pids: Vec<u32>,
    /// btop's `uid_user`: the users of /etc/passwd by their number's text
    users: HashMap<Vec<u8>, Rc<str>>,
    passwd_refused: bool,
    /// Kernel threads that `proc_filter_kernel` leaves out, and the updates since they were read
    kernel_pids: HashSet<u32>,
    kernel_updates: u32,
    #[cfg(target_os = "linux")]
    procfs: system::Procfs,
    old_ticks: u64,
    update: u64,
    skip_smaps: bool,
    core_count: i32,
    clock_ticks: u64,
    page_size: u64,
}

impl Default for ProcCollector {
    fn default() -> Self {
        #[cfg(target_os = "linux")]
        let (clock_ticks, page_size) = system::units();
        #[cfg(not(target_os = "linux"))]
        let (clock_ticks, page_size) = (100, 4096);
        Self {
            list: ProcList::default(),
            known: HashMap::new(),
            pids: Vec::new(),
            users: HashMap::new(),
            passwd_refused: false,
            kernel_pids: HashSet::from([KTHREADD]),
            kernel_updates: 0,
            #[cfg(target_os = "linux")]
            procfs: system::Procfs::default(),
            old_ticks: 0,
            update: 0,
            skip_smaps: false,
            core_count: get_core_count(),
            clock_ticks,
            page_size,
        }
    }
}

/// One collect's numbers of the machine, and the box's width
#[derive(Clone, Copy)]
struct Machine {
    width: i32,
    total_mem: u64,
    uptime: f64,
}

impl ProcCollector {
    /// btop's `Proc::collect`. <width> is the box's
    #[cfg(target_os = "linux")]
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
        let mut procfs = std::mem::take(&mut self.procfs);
        self.collect_from(&mut procfs, cfg, no_update, width, total_mem);
        self.procfs = procfs;
    }

    pub(crate) fn collect_from(
        &mut self,
        source: &mut impl Source,
        cfg: &Config,
        no_update: bool,
        width: i32,
        total_mem: u64,
    ) {
        let uptime = source.uptime();
        let total = source.read(None, "meminfo").and_then(|text| {
            let mut text = Text::new(text);
            text.ignore(b':');
            text.number().filter(|&kib| kib > 0).map(|kib| kib << 10)
        });
        let machine = Machine {
            width,
            total_mem: total.unwrap_or(total_mem),
            uptime: uptime.unwrap_or(0.0),
        };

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
            let got_detailed = self.read(source, cfg, machine, detailed_pid);
            match detailed_pid {
                Some(pid) if got_detailed => self.details(source, cfg, pid, machine),
                Some(_) => self.list.details_dead(),
                None => {}
            }
        }
        let (known, update) = (&self.known, self.update);
        let is_found = |pid| known.get(&pid).is_some_and(|k| k.update == update);
        self.list.arrange(cfg, changes, no_update, is_found);
    }

    /// The part of btop's `_collect_details` that only Linux has: the memory of smaps, and io
    fn details(&mut self, source: &mut impl Source, cfg: &Config, pid: u32, machine: Machine) {
        if pid != self.list.detailed.last_pid {
            self.skip_smaps = !cfg.get_b("proc_info_smaps");
        }
        let mut smaps = None;
        if !self.skip_smaps && source.exists(pid, "smaps") {
            // btop reads nothing from a file that it cannot open: 0
            smaps = smaps_rss(source.read(Some(pid), "smaps").unwrap_or_default());
            let entry = self.list.procs.iter().find(|p| p.pid == pid);
            if smaps.is_some() && smaps == entry.map(|p| p.mem >> 10) {
                (self.skip_smaps, smaps) = (true, None);
            }
        }
        let detail = DetailSource {
            core_count: self.core_count,
            total_mem: machine.total_mem,
            width: machine.width,
            now_seconds: machine.uptime.round() as u64,
            units_per_second: self.clock_ticks,
            status: get_status,
            smaps,
            io: source.read(Some(pid), "io").map_or((None, None), disk_io),
        };
        self.list.collect_details(cfg, pid, &detail);
    }

    /// Update uid_user map if /etc/passwd changed since last run
    fn read_passwd(&mut self, source: &mut impl Source) {
        if self.passwd_refused {
            return;
        }
        let Some(passwd) = source.passwd() else {
            return;
        };
        self.users.clear();
        self.passwd_refused = passwd.is_none();
        let mut text = Text::new(passwd.unwrap_or_default());
        let (mut user, mut uid) = (&b""[..], &b""[..]);
        while passwd.is_some() && text.good {
            user = text.getline(b':').unwrap_or(user);
            text.ignore(b':');
            uid = text.getline(b':').unwrap_or(uid);
            if self.users.contains_key(uid) {
                break;
            }
            self.users.insert(uid.to_vec(), from_bytes(user).into());
            text.ignore(b'\n');
        }
    }

    /// Get program name, command and username. None when a file is gone: the process stays without the rest
    fn read_program(
        &self,
        source: &mut impl Source,
        process: &mut ProcInfo,
        known: &mut Known,
    ) -> Option<()> {
        let pid = Some(process.pid);
        let comm = name(source.read(pid, "comm")?);
        process.name = from_bytes(comm);
        known.spaces = comm.iter().filter(|&&b| b == b' ').count();
        process.cmd = from_bytes(&command(source.read(pid, "cmdline")?));
        let uid = uid(source.read(pid, "status")?);
        process.user = if let Some(user) = self.users.get(uid) {
            user.clone()
        } else {
            let text = from_bytes(uid);
            let id = stoll(uid).and_then(|id| i32::try_from(id).ok());
            id.and_then(|id| source.user(id)).unwrap_or(text).into()
        };
        Some(())
    }

    /// Update the list. True when it read the process of the detail view
    fn read(
        &mut self,
        source: &mut impl Source,
        cfg: &Config,
        machine: Machine,
        detailed_pid: Option<u32>,
    ) -> bool {
        let (per_core, pause) = (cfg.get_b("proc_per_core"), cfg.get_b("pause_proc_list"));
        let filter_kernel = cfg.get_b("proc_filter_kernel");
        let mut got_detailed = false;
        self.update += 1;
        // the list was sorted since the last update
        for (at, process) in self.list.procs.iter().enumerate() {
            if let Some(known) = self.known.get_mut(&process.pid) {
                known.at = Some(at);
            }
        }

        //? First make sure kernel proc cache is cleared: a pid of it may be another process by now
        if filter_kernel {
            self.kernel_updates += 1;
            if self.kernel_updates >= KERNEL_PIDS_UPDATES {
                self.kernel_pids = HashSet::from([KTHREADD]);
                self.kernel_updates = 0;
            }
        }
        self.read_passwd(source);
        let ticks = source.read(None, "stat").map_or(0, total_ticks);
        let elapsed = ticks.wrapping_sub(self.old_ticks).max(1);
        let cores = if per_core { self.core_count as u64 } else { 1 };
        let most = 100.0 * f64::from(self.core_count);
        let mut procs = std::mem::take(&mut self.list.procs);
        let mut pids = std::mem::take(&mut self.pids);
        let mut known_pids = std::mem::take(&mut self.known);
        pids.clear();
        source.pids(&mut pids);
        let total = machine.total_mem;
        let total = (total, (total >> 10).to_string().len());

        for &pid in &pids {
            if filter_kernel && self.kernel_pids.contains(&pid) {
                continue;
            }
            let known = known_pids.entry(pid).or_insert(Known {
                at: None,
                update: 0,
                spaces: 0,
                dead: false,
            });
            known.update = self.update;
            //? Only add new processes if not paused
            if known.dead || (known.at.is_none() && pause) {
                continue;
            }
            let is_new = known.at.is_none();
            let at = *known.at.get_or_insert(procs.len());
            if is_new {
                procs.push(ProcInfo {
                    pid,
                    state: b'0',
                    ..Default::default()
                });
            }
            let process = &mut procs[at];
            if is_new && self.read_program(source, process, known).is_none() {
                continue;
            }

            //? Parse /proc/[pid]/stat
            let Some(stat) = source.read(Some(pid), "stat") else {
                continue;
            };
            let stat = read_stat(stat, known.spaces, process, total, self.page_size);
            if stat == StatRead::Broken {
                continue;
            }
            if filter_kernel && process.ppid == KTHREADD {
                self.kernel_pids.insert(pid);
                known.update = 0;
            }
            let StatRead::Whole(cpu_t) = stat else {
                continue;
            };

            //? Get RSS memory from /proc/[pid]/statm if value from /proc/[pid]/stat looks wrong
            if process.mem >= machine.total_mem {
                let Some(statm) = source.read(Some(pid), "statm") else {
                    continue;
                };
                let mut text = Text::new(statm);
                text.ignore(b' ');
                let pages = text.number().unwrap_or(process.mem);
                process.mem = pages.wrapping_mul(self.page_size);
            }

            //? Process cpu usage since last update, in whole tenths of a percent, and since process start
            let used = (cores * 1000).wrapping_mul(cpu_t.wrapping_sub(process.cpu_t));
            process.cpu_p = ((used / elapsed) as f64 / 10.0).clamp(0.0, most);
            let lived = machine.uptime * self.clock_ticks as f64 - process.cpu_s as f64;
            process.cpu_c = cpu_t as f64 / lived.max(1.0);
            process.cpu_t = cpu_t;
            got_detailed |= detailed_pid == Some(pid);
        }

        let update = self.update;
        if pause {
            //? Set correct state of dead processes if paused
            let keep_usage = cfg.get_b("keep_dead_proc_usage");
            for p in &mut procs {
                let Some(known) = known_pids.get_mut(&p.pid).filter(|k| k.update != update) else {
                    continue;
                };
                if p.state != DEAD {
                    let started = (p.cpu_s / self.clock_ticks) as f64;
                    p.death_time = (machine.uptime.round() - started) as u64;
                }
                p.state = DEAD;
                known.dead = true;
                if !keep_usage {
                    p.cpu_p = 0.0;
                    p.mem = 0;
                }
            }
            known_pids.retain(|_, k| k.update == update || k.at.is_some());
        } else {
            //? Clear dead processes. A pid that came back is the old process until the next update
            known_pids.retain(|_, k| {
                k.dead = false;
                k.update == update
            });
            procs.retain(|p| known_pids.contains_key(&p.pid));
        }
        (self.list.procs, self.pids, self.known) = (procs, pids, known_pids);
        self.old_ticks = ticks;
        got_detailed
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char, c_int, c_long};
    use std::fmt::Write as _;
    use std::fs::File;
    use std::os::unix::fs::FileExt as _;
    use std::path::Path;
    use std::time::SystemTime;

    use super::Source;
    use crate::collect::linux_files::{Kept, read};
    use crate::shared::system_uptime;
    use crate::tools::from_bytes;

    const SC_CLK_TCK: c_int = 2;
    const SC_PAGE_SIZE: c_int = 30;
    const RLIMIT_NOFILE: c_int = 7;
    const PASSWD: &str = "/etc/passwd";
    const STAT_ROOM: usize = 4096;
    /// Bytes that the kernel may keep for files that stay open: it has up to a page for each. With it rtop still uses less
    /// memory than btop
    const MOST_KEPT: u64 = 2 << 20;

    /// The first field of `struct passwd` is all that is read here
    #[repr(C)]
    struct Passwd {
        pw_name: *const c_char,
    }

    unsafe extern "C" {
        fn sysconf(name: c_int) -> c_long;
        fn getpwuid(uid: u32) -> *const Passwd;
        fn getrlimit(resource: c_int, limits: *mut [u64; 2]) -> c_int;
    }

    /// btop's `clkTck` and `pageSize`
    pub fn units() -> (u64, u64) {
        let ask = |name, fallback| {
            // SAFETY: sysconf has no preconditions.
            let value = unsafe { sysconf(name) };
            u64::try_from(value)
                .ok()
                .filter(|&v| v > 0)
                .unwrap_or(fallback)
        };
        (ask(SC_CLK_TCK, 100), ask(SC_PAGE_SIZE, 4096))
    }

    /// How many processes' files may stay open: half of what this program may open at most
    fn most_kept() -> usize {
        let mut limits = [0; 2];
        // SAFETY: struct rlimit is two unsigned longs, the first is the limit that counts.
        let ok = unsafe { getrlimit(RLIMIT_NOFILE, &mut limits) } == 0;
        let files = if ok { limits[0] / 2 } else { 0 };
        files.min(MOST_KEPT / units().1) as usize
    }

    /// An open /proc/[pid]/stat. It never shows another process: when its own has gone it cannot be read any more, also
    /// where a new one has the number
    struct Stat {
        file: File,
        /// The last list of pids after which it was read
        used: u64,
    }

    pub struct Procfs {
        path: String,
        text: Vec<u8>,
        passwd_time: Option<SystemTime>,
        /// Lists of pids so far
        lists: u64,
        stats: HashMap<u32, Stat>,
        most_kept: usize,
        total_stat: Kept,
        meminfo: Kept,
    }

    impl Default for Procfs {
        fn default() -> Self {
            Self {
                path: String::new(),
                text: Vec::new(),
                passwd_time: None,
                lists: 0,
                stats: HashMap::new(),
                most_kept: most_kept(),
                total_stat: Kept::default(),
                meminfo: Kept::default(),
            }
        }
    }

    impl Procfs {
        fn stat(&mut self, pid: u32) -> Option<&[u8]> {
            if self.text.len() < STAT_ROOM {
                self.text.resize(STAT_ROOM, 0);
            }
            // the kernel gives it in one piece; a process that has gone has none
            let text = &mut self.text;
            let mut read = |file: &File| file.read_at(text, 0).unwrap_or(0);
            if let Some(stat) = self.stats.get_mut(&pid) {
                let size = read(&stat.file);
                if size > 0 {
                    stat.used = self.lists;
                    return Some(&self.text[..size]);
                }
                self.stats.remove(&pid);
            }
            self.path.clear();
            let _ = write!(self.path, "/proc/{pid}/stat");
            let file = File::open(&self.path).ok()?;
            let size = read(&file);
            if self.stats.len() < self.most_kept {
                let used = self.lists;
                self.stats.insert(pid, Stat { file, used });
            }
            Some(&self.text[..size])
        }

        fn set_path(&mut self, pid: Option<u32>, file: &str) {
            self.path.clear();
            let _ = match pid {
                Some(pid) => write!(self.path, "/proc/{pid}/{file}"),
                None => write!(self.path, "/proc/{file}"),
            };
        }
    }

    impl Source for Procfs {
        fn pids(&mut self, out: &mut Vec<u32>) {
            let last = self.lists;
            self.stats.retain(|_, stat| stat.used == last);
            self.lists += 1;
            let Ok(entries) = std::fs::read_dir("/proc") else {
                return;
            };
            let pid = |entry: std::fs::DirEntry| entry.file_name().to_str()?.parse::<u32>().ok();
            out.extend(entries.flatten().filter_map(pid));
        }

        fn read(&mut self, pid: Option<u32>, file: &str) -> Option<&[u8]> {
            if let (Some(pid), "stat") = (pid, file) {
                return self.stat(pid);
            }
            self.set_path(pid, file);
            let path = Path::new(&self.path);
            match file {
                "stat" => self.total_stat.read(path, &mut self.text)?,
                "meminfo" => self.meminfo.read(path, &mut self.text)?,
                _ => read(path, &mut self.text)?,
            }
            Some(&self.text)
        }

        fn uptime(&mut self) -> Option<f64> {
            Some(system_uptime())
        }

        fn exists(&self, pid: u32, file: &str) -> bool {
            std::path::Path::new(&format!("/proc/{pid}/{file}")).exists()
        }

        fn passwd(&mut self) -> Option<Option<&[u8]>> {
            let time = std::fs::metadata(PASSWD).and_then(|m| m.modified()).ok();
            if time.is_none() || time == self.passwd_time {
                return None;
            }
            self.passwd_time = time;
            Some(read(Path::new(PASSWD), &mut self.text).map(|()| self.text.as_slice()))
        }

        fn user(&mut self, uid: i32) -> Option<String> {
            // SAFETY: getpwuid gives null or an entry that is valid until the next call; its name is copied before.
            unsafe {
                let entry = getpwuid(uid as u32).as_ref()?;
                (!entry.pw_name.is_null())
                    .then(|| from_bytes(CStr::from_ptr(entry.pw_name).to_bytes()))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::{Child, Command};

        fn sleep() -> Child {
            Command::new("sleep").arg("60").spawn().unwrap()
        }

        #[test]
        fn a_stat_that_stays_open_never_shows_a_process_that_has_gone() {
            let mut procfs = Procfs::default();
            assert!(procfs.most_kept > 0);
            let (mut gone, mut other, mut pids) = (sleep(), sleep(), Vec::new());
            let (old, new) = (gone.id(), other.id());
            for _ in 0..2 {
                procfs.pids(&mut pids);
                let stat = procfs.read(Some(old), "stat").unwrap();
                assert!(stat.starts_with(format!("{old} (").as_bytes()));
                assert!(procfs.stats.contains_key(&old));
            }
            gone.kill().unwrap();
            gone.wait().unwrap();
            // the number of the one that has gone, as if another process had it now
            let stat = procfs.stats.remove(&old).unwrap();
            procfs.stats.insert(new, stat);
            let stat = procfs.read(Some(new), "stat").unwrap();
            assert!(stat.starts_with(format!("{new} (").as_bytes()));
            other.kill().unwrap();
            other.wait().unwrap();
            assert_eq!(procfs.read(Some(new), "stat"), None);
            assert!(procfs.stats.is_empty());
        }

        #[test]
        fn files_of_processes_that_nobody_reads_are_closed() {
            let mut procfs = Procfs {
                most_kept: 1,
                ..Default::default()
            };
            let (own, mut pids) = (std::process::id(), Vec::new());
            procfs.pids(&mut pids);
            assert!(procfs.read(Some(own), "stat").is_some());
            assert!(procfs.read(Some(1), "stat").is_some());
            assert_eq!(procfs.stats.len(), 1, "no more than most_kept");
            procfs.pids(&mut pids);
            assert_eq!(procfs.stats.len(), 1);
            procfs.pids(&mut pids);
            assert!(procfs.stats.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    //! Every row "collect" of tests/golden/proc_linux.tsv is what btop v1.4.8's own Linux collector made of these files
    //! (tools/golden/proc_linux_probe.cpp)
    use super::*;
    use crate::collect::proc::tests::{LINUX, LINUX_ROWS, equal, golden, num, show, show_details};
    use crate::tools::to_bytes;

    /// The probe's `esc`
    fn esc(text: &str) -> String {
        let mut out = String::new();
        for &b in to_bytes(text).iter() {
            if b.is_ascii_graphic() && !b"\\:;|=/".contains(&b) {
                out.push(b as char);
            } else {
                out += &format!("\\{b:02x}");
            }
        }
        out
    }

    fn unesc(text: &str) -> Vec<u8> {
        let mut parts = text.split('\\');
        let mut out = parts.next().unwrap().as_bytes().to_vec();
        for part in parts {
            out.push(u8::from_str_radix(&part[..2], 16).unwrap());
            out.extend(&part.as_bytes()[2..]);
        }
        out
    }

    /// The files as the probe wrote them
    #[derive(Default)]
    struct Script {
        users: HashMap<i32, String>,
        /// By path below /proc. None: the file is there and cannot be opened
        files: HashMap<String, Option<Vec<u8>>>,
        pids: Vec<u32>,
        passwd_changed: bool,
    }

    impl Source for Script {
        fn pids(&mut self, out: &mut Vec<u32>) {
            out.extend(&self.pids);
        }

        fn read(&mut self, pid: Option<u32>, file: &str) -> Option<&[u8]> {
            let path = pid.map_or(file.to_string(), |pid| format!("{pid}/{file}"));
            self.files.get(&path)?.as_deref()
        }

        fn exists(&self, pid: u32, file: &str) -> bool {
            self.files.contains_key(&format!("{pid}/{file}"))
        }

        fn passwd(&mut self) -> Option<Option<&[u8]>> {
            std::mem::take(&mut self.passwd_changed).then(|| self.files["passwd"].as_deref())
        }

        fn user(&mut self, uid: i32) -> Option<String> {
            self.users.get(&uid).cloned()
        }
    }

    impl Script {
        /// Take over an update of the row, with what the keys ask for; returns its no_update
        fn step(&mut self, step: &str, cfg: &mut Config, list: &mut ProcList) -> bool {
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
                "proc_filter_kernel",
                "proc_info_smaps",
            ];
            assert_eq!(switches.len(), head[4].len());
            for (name, on) in switches.iter().zip(head[4].bytes()) {
                cfg.set_b(name, on == b'1');
            }
            cfg.set_i("proc_tree_auto_collapse", num(head[5]));
            cfg.set_i("detailed_pid", num(head[6]));
            let pid = |text: &str| u32::try_from(num::<i32>(text)).ok();
            let requests = &mut list.requests;
            requests.collapse = pid(head[7]).or(requests.collapse);
            requests.expand = pid(head[8]).or(requests.expand);
            requests.toggle_children = pid(head[9]).or(requests.toggle_children);
            requests.collapse_all |= pid(head[10]).is_some();
            cfg.set_i("proc_start", num(head[11]));
            cfg.set_i("proc_selected", num(head[12]));
            cfg.set_i("selected_pid", num(head[13]));
            cfg.set_s("proc_filter", &from_bytes(&unesc(head[14])));

            let pids = parts.next().unwrap().split(',').filter(|p| !p.is_empty());
            self.pids = pids.map(num).collect();
            for change in parts {
                let (path, text) = change.split_once('=').unwrap();
                let path = String::from_utf8(unesc(path)).unwrap();
                self.passwd_changed |= path == "passwd";
                match text.split_at(1) {
                    ("-", _) => drop(self.files.remove(&path)),
                    ("!", _) => drop(self.files.insert(path, None)),
                    (_, text) => drop(self.files.insert(path, Some(unesc(text)))),
                }
            }
            head[3] == "1"
        }
    }

    fn collect(row: &[&str], expected: &str) -> Result<(), String> {
        let units: Vec<u64> = row[2].split(':').map(num).collect();
        let user = |entry: &str| {
            let (id, name) = entry.split_once(':').unwrap();
            (num::<u32>(id) as i32, from_bytes(&unesc(name)))
        };
        let mut script = Script {
            users: row[3].split(';').map(user).collect(),
            ..Default::default()
        };
        let mut collector = ProcCollector {
            core_count: units[0] as i32,
            clock_ticks: units[1],
            page_size: units[2],
            ..Default::default()
        };
        collector.list.grammar = LINUX;
        let mut cfg = Config::new();
        let (steps, lists) = (row[4].split('|'), expected.split('|'));
        assert_eq!(steps.clone().count(), lists.clone().count());
        for (at, (step, btop)) in steps.zip(lists).enumerate() {
            let no_update = script.step(step, &mut cfg, &mut collector.list);
            collector.list.redraw = false;
            let width = num(step.split([':', ';']).nth(15).unwrap());
            collector.collect_from(&mut script, &cfg, no_update, width, 0);
            let list = &mut collector.list;
            if std::mem::take(&mut list.locate_selection) {
                let mut box_ = crate::draw::Proc::default();
                (box_.select_max, box_.selected_pid) = (7, cfg.get_i("selected_pid"));
                box_.locate_selection(&mut cfg, list);
            }
            let mut rtop: Vec<String> = list.procs.iter().map(|p| show(p, esc)).collect();
            rtop.push(show_details(list, &cfg, esc));
            if rtop.join(";") != btop {
                let btop: Vec<&str> = btop.split(';').collect();
                let place = (0..btop.len().max(rtop.len()))
                    .find(|&i| btop.get(i).copied() != rtop.get(i).map(String::as_str))
                    .unwrap();
                let settings = step.split(';').next().unwrap();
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
        let rows = golden(LINUX_ROWS, |row, expected| {
            (row[0] == "collect").then(|| collect(row, expected))
        });
        assert!(rows > 70, "only {rows} golden rows");
    }
}
