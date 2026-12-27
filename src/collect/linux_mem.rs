// Port of the Mem namespace of linux/btop_collect.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The memory, swap and disks collector of Linux, on the state of `mem.rs`. Every file is read below `root`, "/" in
//! the program, so the tests can write their own `/proc`, `/sys` and `/etc`. It is built on macOS for the tests only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::linux_files::{Kept, read};
use super::mem::{DiskInfo, MemCollector, Reading, StatsWorker, Statvfs, filename, push, set_slot};
use crate::config::Config;
use crate::tools::ssplit;

/// What a C++ `ifstream` does with the few operations btop reads these files with: its eof and fail bits decide what
/// a truncated line leaves in btop's variables, which outlive the line
struct Stream {
    data: Vec<u8>,
    pos: usize,
    eof: bool,
    fail: bool,
}

impl Stream {
    /// None where the file cannot be opened. A directory opens and then reads as empty, as with `ifstream`
    fn open(path: &Path) -> Option<Self> {
        let mut data = Vec::new();
        read(path, &mut data)?;
        Some(Self::of(data))
    }

    fn of(data: Vec<u8>) -> Self {
        Self {
            data,
            pos: 0,
            eof: false,
            fail: false,
        }
    }

    fn good(&self) -> bool {
        !self.eof && !self.fail
    }

    /// The start of every read: a stream that is not good fails and reads nothing
    fn sentry(&mut self) -> bool {
        if !self.good() {
            self.fail = true;
        }
        !self.fail
    }

    fn peek(&mut self) -> Option<u8> {
        if !self.sentry() {
            return None;
        }
        let next = self.data.get(self.pos).copied();
        self.eof |= next.is_none();
        next
    }

    /// `stream >> std::ws`
    fn ws(&mut self) {
        if !self.sentry() {
            return;
        }
        while self
            .data
            .get(self.pos)
            .is_some_and(|c| c.is_ascii_whitespace())
        {
            self.pos += 1;
        }
        self.eof |= self.pos >= self.data.len();
    }

    /// The start of a `>>`: blanks skipped; false where nothing is left
    fn skip_to_value(&mut self) -> bool {
        if !self.sentry() {
            return false;
        }
        self.ws();
        if self.eof {
            self.fail = true;
        }
        !self.fail
    }

    /// `stream >> string`: <into> is left as it was where nothing is left to read
    fn word(&mut self, into: &mut String) -> bool {
        if !self.skip_to_value() {
            return false;
        }
        let start = self.pos;
        while self
            .data
            .get(self.pos)
            .is_some_and(|c| !c.is_ascii_whitespace())
        {
            self.pos += 1;
        }
        self.eof |= self.pos >= self.data.len();
        into.clear();
        into.push_str(&String::from_utf8_lossy(&self.data[start..self.pos]));
        true
    }

    /// `stream >> integer`: 0 where there is no number, untouched where nothing is left
    fn number(&mut self, into: &mut i64) {
        if !self.skip_to_value() {
            return;
        }
        let start = self.pos;
        if matches!(self.data.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        while self.data.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        self.eof |= self.pos >= self.data.len();
        match std::str::from_utf8(&self.data[start..self.pos]).map(str::parse) {
            Ok(Ok(value)) => *into = value,
            _ => {
                *into = 0;
                self.fail = true;
            }
        }
    }

    /// `ignore(SSmax, <delim>)`
    fn ignore(&mut self, delim: u8) {
        if !self.sentry() {
            return;
        }
        match self.data[self.pos..].iter().position(|&c| c == delim) {
            Some(at) => self.pos += at + 1,
            None => {
                self.pos = self.data.len();
                self.eof = true;
            }
        }
    }
}

/// btop's `convert_ascii_escapes`: a backslash and three digits become the byte they name in octal. Any digit passes,
/// 8 and 9 too
fn convert_ascii_escapes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
        {
            let digit = |n: usize| i32::from(bytes[i + n] - b'0');
            out.push((digit(1) * 64 + digit(2) * 8 + digit(3)) as u8);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What btop keeps in a disk_info for Linux only
#[derive(Clone, Debug, Default)]
struct DiskFiles {
    fstype: String,
    /// The file (a directory for a ZFS pool) of the IO counters; empty where there is none
    stat: PathBuf,
}

/// What btop keeps between two collects on Linux only
#[derive(Default)]
pub struct State {
    pub(super) root: PathBuf,
    pub(super) meminfo: Kept,
    fstab: Vec<String>,
    fstab_time: Option<SystemTime>,
    /// Mounts statvfs failed on: never looked at again
    ignore_list: Vec<String>,
    old_uptime: f64,
    files: HashMap<String, DiskFiles>,
    /// Which free blocks each disk's statvfs thread counts: `disk_free_priv` when it started
    free_priv: HashMap<String, bool>,
}

impl State {
    /// The machine this program runs on
    pub fn system() -> Self {
        Self::with_root("/".into())
    }

    pub fn with_root(root: PathBuf) -> Self {
        let mut state = Self {
            root,
            ..Self::default()
        };
        state.old_uptime = state.uptime();
        state
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    /// btop's `system_uptime`
    fn uptime(&self) -> f64 {
        if self.root == Path::new("/") {
            return crate::shared::system_uptime();
        }
        std::fs::read_to_string(self.path("proc/uptime"))
            .ok()
            .and_then(|s| s.split(' ').next().and_then(|v| v.trim().parse().ok()))
            .unwrap_or(0.0)
    }

    /// /proc/meminfo, and btop's `get_totalMem`; None where btop would throw. btop reads the file twice
    fn meminfo(&mut self) -> Option<(Stream, u64)> {
        let (path, mut data) = (self.path("proc/meminfo"), Vec::new());
        self.meminfo.read(&path, &mut data)?;
        let mut meminfo = Stream::of(data);
        let total = Self::total_mem(&mut meminfo)?;
        Some((Stream::of(meminfo.data), total))
    }

    fn total_mem(meminfo: &mut Stream) -> Option<u64> {
        meminfo.ignore(b':');
        let mut total = 0;
        meminfo.number(&mut total);
        (!meminfo.fail && total != 0).then_some((total as u64) << 10)
    }

    /// `arc_size` and `arc_min_size`
    fn arc_stats(&self) -> (u64, u64) {
        let (mut size, mut min) = (0, 0);
        if let Some(mut arcstats) = Stream::open(&self.path("proc/spl/kstat/zfs/arcstats")) {
            let mut label = String::new();
            while arcstats.word(&mut label) {
                if label == "c_min" {
                    arcstats.number(&mut min); // double read skips type column
                    arcstats.number(&mut min);
                } else if label == "size" {
                    arcstats.number(&mut size);
                    arcstats.number(&mut size);
                    break;
                }
            }
        }
        (size as u64, min as u64)
    }

    /// btop's `get_zfs_stat_file`
    fn zfs_stat_file(
        &self,
        device: &str,
        dataset_start: Option<usize>,
        hide_datasets: bool,
    ) -> PathBuf {
        let zfs = self.path("proc/spl/kstat/zfs");
        if hide_datasets {
            let pool = zfs.join(device);
            return if std::fs::File::open(&pool).is_ok() {
                pool
            } else {
                PathBuf::new()
            };
        }
        let pool = zfs.join(dataset_start.map_or(device, |at| &device[..at]));
        // looking through all files that start with 'objset' to find the one of this device
        let mut name = String::new();
        for file in std::fs::read_dir(pool).into_iter().flatten().flatten() {
            if !file.file_name().to_string_lossy().starts_with("objset") {
                continue;
            }
            if let Some(mut stream) = Stream::open(&file.path()) {
                for _ in 0..2 {
                    stream.ignore(b'\n');
                }
                stream.ignore(b'7');
                stream.word(&mut name);
                if name == device {
                    return file.path();
                }
            }
        }
        PathBuf::new()
    }

    /// The IO counters of the block device of <dev>: the partition's where there is one, else the disk's. btop drops
    /// letters from the end of the device's name until /sys/block knows it
    fn stat_file(&self, dev: &str, fstype: &str, device: &str, hide_datasets: bool) -> PathBuf {
        let full = filename(dev);
        let mut devname = full.to_string();
        let mut cut = 0;
        while devname.len() >= 2 {
            let stat = self.path(&format!("sys/block/{devname}/stat"));
            if std::fs::File::open(&stat).is_ok() {
                let part = self.path(&format!("sys/block/{devname}/{full}/stat"));
                return if cut > 0 && part.exists() { part } else { stat };
            } else if fstype == "zfs" {
                return self.zfs_stat_file(device, device.find('/'), hide_datasets);
            }
            devname.pop();
            cut += 1;
        }
        PathBuf::new()
    }
}

/// The variables btop reads the counters into, which keep their values from disk to disk
#[derive(Default)]
struct Counters {
    sectors_read: i64,
    sectors_write: i64,
    io_ticks: i64,
    io_ticks_temp: i64,
}

/// Add <value> less the last reading (never less than 0) to a history; the first is 0
fn add_delta(
    history: &mut std::collections::VecDeque<i64>,
    old: &mut i64,
    value: i64,
    scale: i64,
    max: usize,
) {
    let delta = if history.is_empty() {
        0
    } else {
        value.wrapping_sub(*old).wrapping_mul(scale).max(0)
    };
    push(history, delta, max);
    *old = value;
}

/// btop's `zfs_collect_pool_total_stats`: the sum of every dataset's counters. Ok(false) where there is none, Err
/// where the directory cannot be listed, which btop throws
fn zfs_pool_total(disk: &mut DiskInfo, dir: &Path, max: usize) -> Result<bool, ()> {
    let (mut read, mut write, mut ticks, mut objects) = (0i64, 0i64, 0i64, 0);
    let (mut bytes_read, mut bytes_write, mut io_ticks) = (0, 0, 0);
    for file in std::fs::read_dir(dir).map_err(|_| ())?.flatten() {
        if !file.file_name().to_string_lossy().starts_with("objset") {
            continue;
        }
        let Some(mut stream) = Stream::open(&file.path()) else {
            continue;
        };
        for _ in 0..3 {
            stream.ignore(b'\n');
        }
        for (into, total) in [(&mut io_ticks, &mut ticks), (&mut bytes_write, &mut write)] {
            stream.ignore(b'4');
            stream.number(into);
            *total = total.wrapping_add(*into);
        }
        for (into, total) in [(&mut io_ticks, &mut ticks), (&mut bytes_read, &mut read)] {
            stream.ignore(b'4');
            stream.number(into);
            *total = total.wrapping_add(*into);
        }
        objects += 1;
    }
    if objects == 0 {
        return Ok(false);
    }
    add_delta(&mut disk.io_write, &mut disk.old_io[1], write, 1, max);
    add_delta(&mut disk.io_read, &mut disk.old_io[0], read, 1, max);
    add_delta(&mut disk.io_activity, &mut disk.old_io[2], ticks, 1, max);
    Ok(true)
}

impl MemCollector {
    /// btop's `Mem::collect` of Linux. <statvfs> reads a mount: what an unprivileged user may use, and with
    /// `disk_free_priv` everything that is free
    pub fn collect_linux(
        &mut self,
        cfg: &Config,
        width: i32,
        no_update: bool,
        statvfs: [Statvfs; 2],
    ) {
        if no_update && !self.mem.percent["used"].is_empty() {
            return;
        }
        // btop throws where /proc/meminfo cannot be read, and quits; rtop keeps what it showed
        if !self.read_meminfo(cfg) {
            return;
        }
        self.add_percents(cfg, width);
        if cfg.get_b("show_disks") {
            let uptime = self.linux.uptime();
            // None is btop's exception: the disks stay as they are
            if self.collect_disks(cfg, statvfs).is_some()
                && self.collect_io(cfg, width, uptime).is_some()
            {
                self.linux.old_uptime = uptime;
            }
        }
    }

    /// /proc/meminfo, and the ZFS ARC
    fn read_meminfo(&mut self, cfg: &Config) -> bool {
        let show_swap = cfg.get_b("show_swap");
        let swap_disk = cfg.get_b("swap_disk");
        let zfs_arc_cached = cfg.get_b("zfs_arc_cached");
        let Some((mut meminfo, total_mem)) = self.linux.meminfo() else {
            return false;
        };
        self.total_mem = total_mem;
        let (arc_size, arc_min_size) = if zfs_arc_cached {
            self.linux.arc_stats()
        } else {
            (0, 0)
        };
        let stats = &mut self.mem.stats;
        stats.insert("swap_total", 0);
        let mut got_avail = false;
        let mut label = String::new();
        // btop stops at the first line that starts with D (Dirty, on a real kernel)
        while meminfo.peek() != Some(b'D') && meminfo.word(&mut label) {
            let name = match label.as_str() {
                "MemFree:" => Some("free"),
                "MemAvailable:" => Some("available"),
                "Cached:" => Some("cached"),
                "SwapTotal:" => Some("swap_total"),
                "SwapFree:" => Some("swap_free"),
                _ => None,
            };
            if let Some(name) = name {
                let mut value = stats[name] as i64;
                meminfo.number(&mut value);
                stats.insert(name, (value as u64) << 10);
                got_avail |= name == "available";
                if (name == "cached" && !show_swap && !swap_disk) || name == "swap_free" {
                    break;
                }
            }
            meminfo.ignore(b'\n');
        }
        if !got_avail {
            stats.insert("available", stats["free"].wrapping_add(stats["cached"]));
        }
        if zfs_arc_cached {
            stats.insert("cached", stats["cached"].wrapping_add(arc_size));
            // The ARC will not shrink below arc_min_size, so that memory is not available
            if arc_size > arc_min_size {
                let available = stats["available"].wrapping_add(arc_size - arc_min_size);
                stats.insert("available", available);
            }
        }
        let available = stats["available"];
        let taken = if available <= total_mem {
            available
        } else {
            stats["free"]
        };
        stats.insert("used", total_mem.wrapping_sub(taken));
        if stats["swap_total"] > 0 {
            stats.insert(
                "swap_used",
                stats["swap_total"].wrapping_sub(stats["swap_free"]),
            );
        }
        true
    }

    /// The disks: which mounts count, their sizes, and the order of the list
    fn collect_disks(&mut self, cfg: &Config, statvfs: [Statvfs; 2]) -> Option<()> {
        let free_priv = cfg.get_b("disk_free_priv");
        let use_fstab = cfg.get_b("use_fstab");
        let only_physical = cfg.get_b("only_physical");
        let hide_datasets = cfg.get_b("zfs_hide_datasets");

        let disks_filter = cfg.get_s("disks_filter");
        let mut filter_exclude = false;
        let mut filter = Vec::new();
        if !disks_filter.is_empty() {
            filter = ssplit(disks_filter, ' ');
            // btop takes filter.at(0), which throws on a filter of blanks only
            let first = filter.first_mut()?;
            if let Some(rest) = first.strip_prefix("exclude=") {
                filter_exclude = true;
                *first = rest.to_string();
            }
        }

        //? Get list of "real" filesystems from /proc/filesystems
        let mut fstypes: Vec<String> = Vec::new();
        if only_physical && !use_fstab {
            fstypes = ["zfs", "wslfs", "drvfs"].map(String::from).into();
            let mut file = Stream::open(&self.linux.path("proc/filesystems"))?;
            let mut fstype = String::new();
            while file.word(&mut fstype) {
                if !matches!(fstype.as_str(), "nodev" | "squashfs" | "nullfs") {
                    fstypes.push(fstype.clone());
                }
                file.ignore(b'\n');
            }
        }

        //? Get disk list to use from fstab if enabled
        if use_fstab {
            let path = self.linux.path("etc/fstab");
            // btop's last_write_time throws where there is no fstab
            let time = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
            if self.linux.fstab_time != Some(time) {
                self.linux.fstab.clear();
                self.linux.fstab_time = Some(time);
                let mut file = Stream::open(&path)?;
                let mut instr = String::new();
                while file.word(&mut instr) {
                    if !instr.starts_with('#') {
                        file.word(&mut instr);
                        if instr != "none" && instr != "swap" {
                            self.linux.fstab.push(instr.clone());
                        }
                    }
                    file.ignore(b'\n');
                }
            }
        }

        //? Get mounts from /etc/mtab or /proc/self/mounts
        let mtab = self.linux.path("etc/mtab");
        let mtab = if mtab.exists() {
            mtab
        } else {
            self.linux.path("proc/self/mounts")
        };
        let mut file = Stream::open(&mtab)?;
        let mut found = std::mem::take(&mut self.found);
        let mut n = 0;
        let (mut dev, mut mountpoint, mut fstype) = (String::new(), String::new(), String::new());
        while !file.eof {
            file.word(&mut dev);
            file.word(&mut mountpoint);
            file.word(&mut fstype);
            file.ignore(b'\n');

            // A mountpoint can ascii escape codes, which will not work with `statvfs`. At the end of the file btop
            // goes through the last line once more, and undoes its escapes a second time
            mountpoint = convert_ascii_escapes(&mountpoint);
            // (a mounts file that fails to read would loop for ever without this)
            if file.fail && !file.eof {
                break;
            }

            if self.linux.ignore_list.contains(&mountpoint) || found[..n].contains(&mountpoint) {
                continue;
            }
            //? Match filter if not empty
            if !filter.is_empty() && filter_exclude == filter.contains(&mountpoint) {
                continue;
            }
            //? Skip ZFS datasets if zfs_hide_datasets option is enabled
            if fstype == "zfs" && hide_datasets && dev.contains('/') {
                continue;
            }
            let counts = if use_fstab {
                self.linux.fstab.contains(&mountpoint)
            } else {
                !only_physical || fstypes.contains(&fstype)
            };
            if !counts {
                continue;
            }
            set_slot(&mut found, &mut n, &mountpoint);
            if !self.last_found.contains(&mountpoint) {
                self.redraw = true;
            }

            //? Save mountpoint, name, fstype, dev path and path to /sys/block stat file
            if !self.mem.disks.contains_key(&mountpoint) {
                let real = std::fs::canonicalize(&dev)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let path = if real.is_empty() { &dev } else { &real };
                let name = filename(&mountpoint);
                let disk = DiskInfo {
                    dev: path.clone(),
                    name: match name {
                        "" if mountpoint == "/" => "root".into(),
                        "" => mountpoint.clone(),
                        _ => name.into(),
                    },
                    ..Default::default()
                };
                let files = DiskFiles {
                    fstype: fstype.clone(),
                    stat: self.linux.stat_file(path, &fstype, &dev, hide_datasets),
                };
                self.linux.files.insert(mountpoint.clone(), files);
                self.mem.disks.insert(mountpoint.clone(), disk);
            }

            //? If zfs_hide_datasets option was switched, refresh stat filepath
            if fstype == "zfs"
                && let Some(files) = self.linux.files.get(&mountpoint)
                && hide_datasets != files.stat.is_dir()
            {
                let stat = self.linux.zfs_stat_file(&dev, dev.find('/'), hide_datasets);
                if let Some(files) = self.linux.files.get_mut(&mountpoint) {
                    files.stat = stat;
                }
            }
        }

        //? Remove disks no longer mounted or filtered out
        if cfg.get_b("swap_disk") && self.has_swap {
            set_slot(&mut found, &mut n, "swap");
        }
        found.truncate(n);
        self.mem.disks.retain(|name, _| found.contains(name));
        if found.len() != self.last_found.len() {
            self.redraw = true;
        }
        std::mem::swap(&mut self.last_found, &mut found);
        self.found = found;

        self.statvfs_disks(statvfs, free_priv);
        self.order_linux_disks(cfg);
        Some(())
    }

    /// Get disk/partition stats: each disk's reading of the last collect, and the start of its next one
    fn statvfs_disks(&mut self, statvfs: [Statvfs; 2], free_priv: bool) {
        let names: Vec<String> = self.mem.disks.keys().cloned().collect();
        for mountpoint in names {
            // btop also drops every disk that is called "swap", a mounted one too
            if self.linux.ignore_list.contains(&mountpoint)
                || self.mem.disks[&mountpoint].name == "swap"
            {
                self.mem.disks.remove(&mountpoint);
                continue;
            }
            if !self.workers.contains_key(&mountpoint) {
                self.workers.insert(mountpoint.clone(), StatsWorker::new());
            }
            let worker = self.workers.get_mut(&mountpoint).expect("inserted above");
            worker.poll();
            match std::mem::replace(&mut worker.reading, Reading::Idle) {
                Reading::Asked => {
                    worker.reading = Reading::Asked;
                    continue;
                }
                Reading::Done(None) => {
                    self.workers.remove(&mountpoint);
                    self.mem.disks.remove(&mountpoint);
                    self.linux.ignore_list.push(mountpoint);
                    continue;
                }
                Reading::Done(Some(updated)) => {
                    if let Some(disk) = self.mem.disks.get_mut(&mountpoint) {
                        disk.total = updated.total;
                        disk.free = updated.free;
                        disk.used = updated.used;
                        disk.used_percent = updated.used_percent;
                        disk.free_percent = updated.free_percent;
                    }
                }
                Reading::Idle => {}
            }
            // the thread counts what it was started for: a new one when disk_free_priv was switched
            if self.linux.free_priv.get(&mountpoint) != Some(&free_priv) {
                worker.rest();
                self.linux.free_priv.insert(mountpoint.clone(), free_priv);
            }
            worker.ask(&mountpoint, statvfs[usize::from(free_priv)]);
        }
        self.rest_gone_workers();
        let (disks, workers, linux) = (&self.mem.disks, &self.workers, &mut self.linux);
        linux.files.retain(|name, _| disks.contains_key(name));
        linux.free_priv.retain(|name, _| workers.contains_key(name));
    }

    /// Setup disks order in UI and add swap if enabled
    fn order_linux_disks(&mut self, cfg: &Config) {
        let mem = &mut self.mem;
        let order = &mut mem.disks_order;
        let mut n = 0;
        if mem.disks.contains_key("/") {
            set_slot(order, &mut n, "/");
        }
        if cfg.get_b("swap_disk") && self.has_swap {
            set_slot(order, &mut n, "swap");
            let swap = mem.disks.entry("swap".into()).or_insert_with(|| {
                self.linux.files.remove("swap");
                DiskInfo {
                    name: "swap".into(),
                    ..Default::default()
                }
            });
            swap.total = mem.stats["swap_total"] as i64;
            swap.used = mem.stats["swap_used"] as i64;
            swap.free = mem.stats["swap_free"] as i64;
            swap.used_percent = mem.percent["swap_used"].back().copied().unwrap_or(0) as i32;
            swap.free_percent = mem.percent["swap_free"].back().copied().unwrap_or(0) as i32;
        }
        for name in &self.last_found {
            if !matches!(name.as_str(), "/" | "swap") {
                set_slot(order, &mut n, name);
            }
        }
        order.truncate(n);
    }

    /// Get disks IO
    fn collect_io(&mut self, cfg: &Config, width: i32, uptime: f64) -> Option<()> {
        let hide_datasets = cfg.get_b("zfs_hide_datasets");
        let max = (width * 2).max(0) as usize;
        let mut c = Counters::default();
        self.disk_ios = 0;
        for (mountpoint, disk) in &mut self.mem.disks {
            let Some(files) = self.linux.files.get(mountpoint) else {
                continue;
            };
            if files.stat.as_os_str().is_empty() || std::fs::File::open(&files.stat).is_err() {
                continue;
            }
            let zfs = files.fstype == "zfs";
            if zfs && hide_datasets && zfs_pool_total(disk, &files.stat, max).ok()? {
                self.disk_ios += 1;
                continue;
            }
            let Some(mut diskread) = Stream::open(&files.stat) else {
                continue;
            };
            self.disk_ios += 1;
            if zfs {
                // skip first three lines
                for _ in 0..3 {
                    diskread.ignore(b'\n');
                }
                // each value stands after the next '4', the type of a number
                diskread.ignore(b'4');
                diskread.number(&mut c.io_ticks);
                diskread.ignore(b'4');
                diskread.number(&mut c.sectors_write);
                add_delta(
                    &mut disk.io_write,
                    &mut disk.old_io[1],
                    c.sectors_write,
                    1,
                    max,
                );
                diskread.ignore(b'4');
                diskread.number(&mut c.io_ticks_temp);
                c.io_ticks = c.io_ticks.wrapping_add(c.io_ticks_temp);
                diskread.ignore(b'4');
                diskread.number(&mut c.sectors_read);
                add_delta(
                    &mut disk.io_read,
                    &mut disk.old_io[0],
                    c.sectors_read,
                    1,
                    max,
                );
                // for ZFS btop shows a count of operations as the activity
                add_delta(
                    &mut disk.io_activity,
                    &mut disk.old_io[2],
                    c.io_ticks,
                    1,
                    max,
                );
            } else {
                let skip = |stream: &mut Stream, fields: i32| {
                    for _ in 0..fields {
                        stream.ws();
                        stream.ignore(b' ');
                    }
                };
                skip(&mut diskread, 2);
                diskread.number(&mut c.sectors_read);
                add_delta(
                    &mut disk.io_read,
                    &mut disk.old_io[0],
                    c.sectors_read,
                    512,
                    max,
                );
                skip(&mut diskread, 3);
                diskread.number(&mut c.sectors_write);
                add_delta(
                    &mut disk.io_write,
                    &mut disk.old_io[1],
                    c.sectors_write,
                    512,
                    max,
                );
                skip(&mut diskread, 2);
                diskread.number(&mut c.io_ticks);
                let activity = if uptime == self.linux.old_uptime || disk.io_activity.is_empty() {
                    0
                } else {
                    let ms = c.io_ticks.wrapping_sub(disk.old_io[2]) as f64;
                    ((ms / (uptime - self.linux.old_uptime) / 10.0).round() as i64).clamp(0, 100)
                };
                push(&mut disk.io_activity, activity, max);
                disk.old_io[2] = c.io_ticks;
            }
        }
        Some(())
    }
}

#[cfg(target_os = "linux")]
pub mod sys {
    //! statvfs; the rest is files
    use std::ffi::{CString, c_char, c_int, c_ulong};

    use super::super::mem::DiskStats;

    /// `struct statvfs` of 64-bit Linux
    #[repr(C)]
    #[derive(Default)]
    struct StatVfs {
        f_bsize: c_ulong,
        f_frsize: c_ulong,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_favail: u64,
        f_fsid: c_ulong,
        f_flag: c_ulong,
        f_namemax: c_ulong,
        f_spare: [c_int; 6],
    }

    unsafe extern "C" {
        fn statvfs(path: *const c_char, buf: *mut StatVfs) -> c_int;
    }

    fn read(mountpoint: &str, free_priv: bool) -> Option<DiskStats> {
        let path = CString::new(mountpoint).ok()?;
        let mut vfs = StatVfs::default();
        // SAFETY: a NUL-terminated path and a statvfs to fill.
        let ok = unsafe { statvfs(path.as_ptr(), &mut vfs) } >= 0;
        let free = if free_priv { vfs.f_bfree } else { vfs.f_bavail };
        ok.then(|| DiskStats::from_statvfs(vfs.f_blocks, free, vfs.f_frsize))
    }

    /// What an unprivileged user may use
    pub fn statvfs_avail(mountpoint: &str) -> Option<DiskStats> {
        read(mountpoint, false)
    }

    /// Everything that is free (`disk_free_priv`)
    pub fn statvfs_free(mountpoint: &str) -> Option<DiskStats> {
        read(mountpoint, true)
    }
}

#[cfg(test)]
#[path = "linux_memnet_tests.rs"]
mod tests;
