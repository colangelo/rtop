// Port of the Mem namespace of osx/btop_collect.cpp (Linux's is in linux_mem.rs), and of Mem::disk_info and Mem::mem_info from btop_shared.hpp
// (btop v1.4.8). Contains code from btop-rust src/collect/macos.rs (the statfs, statvfs, xsw_usage and IOKit
// declarations).
// Copyright 2021 Aristocratos, 2026 Ēriks Remess, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The memory, swap and disks collector. The system readings are in `sys`; what btop makes of them is here, so the
//! tests can feed it scripted readings.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use crate::config::Config;
use crate::shared::{MEM_NAMES, SWAP_NAMES};
use crate::tools::ssplit;

/// btop's `Mem::disk_info`. `fstype` and `stat`, which are Linux only, are in `linux_mem::State`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskInfo {
    pub dev: String,
    pub name: String,
    pub total: i64,
    pub used: i64,
    pub free: i64,
    pub used_percent: i32,
    pub free_percent: i32,
    pub old_io: [i64; 3],
    pub io_read: VecDeque<i64>,
    pub io_write: VecDeque<i64>,
    pub io_activity: VecDeque<i64>,
}

/// btop's `Mem::mem_info`
#[derive(Clone, Debug)]
pub struct MemInfo {
    pub stats: HashMap<&'static str, u64>,
    pub percent: HashMap<&'static str, VecDeque<i64>>,
    pub disks: HashMap<String, DiskInfo>,
    pub disks_order: Vec<String>,
}

const STAT_NAMES: [&str; 7] = [
    "used",
    "available",
    "cached",
    "free",
    "swap_total",
    "swap_used",
    "swap_free",
];

impl Default for MemInfo {
    fn default() -> Self {
        Self {
            stats: STAT_NAMES.map(|n| (n, 0)).into(),
            percent: STAT_NAMES.map(|n| (n, VecDeque::new())).into(),
            disks: HashMap::new(),
            disks_order: Vec::new(),
        }
    }
}

/// One entry of `getmntinfo`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mount {
    pub mountpoint: String,
    pub dev: String,
    pub fstype: String,
    pub bfree: u64,
    pub iosize: i32,
}

/// What btop's statvfs task returns for a disk
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DiskStats {
    pub total: i64,
    pub free: i64,
    pub used: i64,
    pub used_percent: i32,
    pub free_percent: i32,
}

impl DiskStats {
    /// The lambda btop hands to `std::async`, from statvfs's block count, free blocks and block size
    pub fn from_statvfs(blocks: u64, bfree: u64, frsize: u64) -> Self {
        let total = blocks.wrapping_mul(frsize) as i64;
        let free = bfree.wrapping_mul(frsize) as i64;
        let used = total.wrapping_sub(free);
        let used_percent = if total != 0 {
            (used as f64 * 100.0 / total as f64).round() as i32
        } else {
            0
        };
        Self {
            total,
            free,
            used,
            used_percent,
            free_percent: if total != 0 { 100 - used_percent } else { 0 },
        }
    }
}

/// round(part * 100 / total), as btop stores it in a `deque<long long>`. 0 / 0 is NaN, which becomes 0 here as on arm64
fn percent_of(part: u64, total: u64) -> i64 {
    (part as f64 * 100.0 / total as f64).round() as i64
}

pub(super) fn push(history: &mut VecDeque<i64>, value: i64, max: usize) {
    history.push_back(value);
    while history.len() > max {
        history.pop_front();
    }
}

/// Put <text> at <n> of a list whose strings are reused from collect to collect, and count it
pub(super) fn set_slot(list: &mut Vec<String>, n: &mut usize, text: &str) {
    if let Some(slot) = list.get_mut(*n) {
        slot.clear();
        slot.push_str(text);
    } else {
        list.push(text.to_string());
    }
    *n += 1;
}

/// `fs::path(mountpoint).filename()`: what follows the last slash
pub(super) fn filename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Add the counters of one IOKit volume to its disk: bytes read and written since the last collect, and the activity
/// btop makes of them ("IOKit does not give us IO times": 1 MiB read or written is 100 %)
pub fn add_io(disk: &mut DiskInfo, read_bytes: i64, write_bytes: i64, width: i32) {
    let max = (width * 2).max(0) as usize;
    let read = if disk.io_read.is_empty() {
        0
    } else {
        (read_bytes - disk.old_io[0]).max(0)
    };
    push(&mut disk.io_read, read, max);
    disk.old_io[0] = read_bytes;

    let write = if disk.io_write.is_empty() {
        0
    } else {
        (write_bytes - disk.old_io[1]).max(0)
    };
    push(&mut disk.io_write, write, max);
    disk.old_io[1] = write_bytes;

    let activity = if disk.io_activity.is_empty() {
        0
    } else {
        let (w, r) = (
            disk.io_write.back().copied().unwrap_or(0),
            disk.io_read.back().copied().unwrap_or(0),
        );
        (((w + r) as f64 / f64::from(1 << 20)).round() as i64).clamp(0, 100)
    };
    push(&mut disk.io_activity, activity, max);
}

/// The mountpoint of an IOKit volume: btop maps each mount's device to its mountpoint (the last mount of a device
/// wins) and tries the volume's `VolGroupMntFromName` first, then "/dev/" and its BSD name
pub fn mount_of<'a>(mounts: &'a [Mount], vol_group: &str, bsd_name: &str) -> Option<&'a str> {
    let find = |dev: &str| {
        mounts
            .iter()
            .rev()
            .find(|m| m.dev == dev)
            .map(|m| m.mountpoint.as_str())
    };
    find(vol_group).or_else(|| {
        let mut device = String::with_capacity(5 + bsd_name.len());
        device.push_str("/dev/");
        device.push_str(bsd_name);
        find(&device)
    })
}

/// One IOKit volume that is not a whole disk, in btop's `collect_disk`: the disk it belongs to takes its counters,
/// which <stats> reads (None when the volume has no "Statistics")
pub fn add_volume(
    disks: &mut HashMap<String, DiskInfo>,
    disk_ios: &mut i32,
    (mounts, width): (&[Mount], i32),
    (vol_group, bsd_name): (&str, &str),
    stats: impl FnOnce() -> Option<(i64, i64)>,
) {
    let Some(disk) = mount_of(mounts, vol_group, bsd_name).and_then(|m| disks.get_mut(m)) else {
        return;
    };
    // btop copies all the volume's properties to read this one
    if let Some((read_bytes, write_bytes)) = stats() {
        *disk_ios += 1;
        add_io(disk, read_bytes, write_bytes, width);
    }
}

/// What `collect` reads of the system: `sys::Mac`, or scripted readings in the tests
pub trait Readings {
    /// The page counts of `host_statistics64`: free, external, active and wired
    fn vm_counts(&mut self) -> Option<[u64; 4]>;
    /// `vm.swapusage`: total, available and used bytes
    fn swap_usage(&mut self) -> Option<[u64; 3]>;
    /// `getmntinfo` into <out>
    fn mounts(&mut self, out: &mut Vec<Mount>);
    /// What reads statvfs, in a thread of its own
    fn statvfs(&self) -> Statvfs;
    /// `add_volume` for each IOKit volume that is not a whole disk
    fn volumes(
        &mut self,
        disks: &mut HashMap<String, DiskInfo>,
        disk_ios: &mut i32,
        mounts: (&[Mount], i32),
    );
}

/// statvfs of one mountpoint; None where it fails
pub type Statvfs = fn(&str) -> Option<DiskStats>;

/// Where a disk's statvfs reading is
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Reading {
    Idle,
    Asked,
    Done(Option<DiskStats>),
}

/// btop's future for one disk in `disks_stats_promises`: a thread of its own reads the mountpoint when asked, so a mount
/// that hangs holds back only its own disk. btop starts a new `std::async` for every disk at every collect; this thread
/// lives as long as its disk and sleeps in between. The reading may outlive it, as a future's value does.
pub(super) struct StatsWorker {
    thread: Option<StatsThread>,
    pub(super) reading: Reading,
}

/// It ends when this is dropped, or as soon as the statvfs under way comes back
struct StatsThread {
    ask: Sender<()>,
    answer: Receiver<Option<DiskStats>>,
}

impl StatsThread {
    fn spawn(mountpoint: &str, statvfs: Statvfs) -> Option<Self> {
        let (ask, asks) = channel::<()>();
        let (answers, answer) = channel();
        let path = mountpoint.to_string();
        std::thread::Builder::new()
            .name("statvfs".into())
            .stack_size(64 << 10)
            .spawn(move || {
                while asks.recv().is_ok() {
                    if answers.send(statvfs(&path)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { ask, answer })
    }
}

impl StatsWorker {
    pub(super) const fn new() -> Self {
        Self {
            thread: None,
            reading: Reading::Idle,
        }
    }

    /// Start a reading, and the thread if there is none
    pub(super) fn ask(&mut self, mountpoint: &str, statvfs: Statvfs) {
        if self.thread.is_none() {
            self.thread = StatsThread::spawn(mountpoint, statvfs);
        }
        if let Some(thread) = &self.thread
            && thread.ask.send(()).is_ok()
        {
            self.reading = Reading::Asked;
        }
    }

    /// End the thread unless its statvfs is still under way. Whether there is a reading, taken or to come
    pub(super) fn rest(&mut self) -> bool {
        self.poll();
        if self.reading != Reading::Asked {
            self.thread = None;
        }
        self.reading != Reading::Idle
    }

    /// btop's `wait_for(0)`: take the answer if it is there
    pub(super) fn poll(&mut self) {
        if self.reading == Reading::Asked
            && let Some(thread) = &self.thread
        {
            match thread.answer.try_recv() {
                Ok(stats) => self.reading = Reading::Done(stats),
                Err(TryRecvError::Disconnected) => self.reading = Reading::Done(None),
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    /// Wait for the answer (tests)
    fn wait(&mut self) {
        if self.reading == Reading::Asked
            && let Some(thread) = &self.thread
        {
            self.reading = Reading::Done(thread.answer.recv().unwrap_or(None));
        }
    }
}

/// btop's `Mem` namespace: what it keeps between two collects
pub struct MemCollector {
    /// btop's `current_mem`
    pub mem: MemInfo,
    pub has_swap: bool,
    pub disk_ios: i32,
    /// Set when the disk list changed: btop's `Mem::redraw = true` in `collect`
    pub redraw: bool,
    /// `Shared::totalMem`, `Shared::pageSize`
    pub total_mem: u64,
    page_size: u64,
    pub(super) last_found: Vec<String>,
    /// The list `update_disks` builds, kept for its strings
    pub(super) found: Vec<String>,
    /// One statvfs reader per mountpoint: btop's `disks_stats_promises`
    pub(super) workers: HashMap<String, StatsWorker>,
    snapped: bool,
    mounts: Vec<Mount>,
    mac: sys::Mac,
    /// What only the Linux collector keeps
    #[cfg(any(target_os = "linux", test))]
    pub(crate) linux: super::linux_mem::State,
}

impl MemCollector {
    /// The mem part of btop's `Shared::init`, first collect included (with `Mem::width` at its default of 20)
    pub fn new(cfg: &Config) -> Self {
        let mut collector = Self::empty(sys::total_mem(), sys::page_size());
        collector.collect(cfg, 20, false);
        collector
    }

    /// A collector that has read nothing yet, for a Mac with <total_mem> bytes of memory
    pub fn empty(total_mem: u64, page_size: u64) -> Self {
        Self {
            mem: MemInfo::default(),
            has_swap: false,
            disk_ios: 0,
            redraw: false,
            total_mem,
            page_size,
            last_found: Vec::new(),
            found: Vec::new(),
            workers: HashMap::new(),
            snapped: std::env::var_os("BTOP_SNAPPED").is_some(),
            mounts: Vec::new(),
            mac: sys::Mac::default(),
            #[cfg(any(target_os = "linux", test))]
            linux: super::linux_mem::State::system(),
        }
    }

    /// btop's `Mem::collect`. <width> is the mem box's
    #[cfg(target_os = "linux")]
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) -> &MemInfo {
        use super::linux_mem::sys::{statvfs_avail, statvfs_free};
        self.collect_linux(cfg, width, no_update, [statvfs_avail, statvfs_free]);
        &self.mem
    }

    /// btop's `Mem::collect`. <width> is the mem box's
    #[cfg(not(target_os = "linux"))]
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) -> &MemInfo {
        let mut mac = std::mem::take(&mut self.mac);
        self.collect_from(cfg, width, no_update, &mut mac);
        self.mac = mac;
        &self.mem
    }

    /// `collect` from <readings>
    pub fn collect_from(
        &mut self,
        cfg: &Config,
        width: i32,
        no_update: bool,
        readings: &mut impl Readings,
    ) {
        if no_update && !self.mem.percent["used"].is_empty() {
            return;
        }
        if let Some(vm) = readings.vm_counts() {
            self.add_vm(vm);
        }
        if let Some(swap) = readings.swap_usage() {
            self.add_swap(swap);
        }
        self.add_percents(cfg, width);

        if cfg.get_b("show_disks") {
            let mut mounts = std::mem::take(&mut self.mounts);
            readings.mounts(&mut mounts);
            self.update_disks(cfg, &mounts);
            self.update_disk_stats(readings.statvfs());
            self.order_disks(cfg);
            self.disk_ios = 0;
            readings.volumes(&mut self.mem.disks, &mut self.disk_ios, (&mounts, width));
            self.mounts = mounts;
        }
    }

    /// The page counts of `host_statistics64`: free, external, active and wired
    pub fn add_vm(&mut self, [free, external, active, wire]: [u64; 4]) {
        let page = self.page_size;
        let stats = &mut self.mem.stats;
        stats.insert("free", free * page);
        stats.insert("cached", external * page);
        let used = (active + wire) * page;
        stats.insert("used", used);
        stats.insert("available", self.total_mem.wrapping_sub(used));
    }

    /// `vm.swapusage`: total, available and used bytes
    pub fn add_swap(&mut self, [total, avail, used]: [u64; 3]) {
        let stats = &mut self.mem.stats;
        stats.insert("swap_total", total);
        stats.insert("swap_free", avail);
        stats.insert("swap_used", used);
    }

    /// The percentages, and whether there is swap to show
    pub fn add_percents(&mut self, cfg: &Config, width: i32) {
        let max = (width * 2).max(0) as usize;
        let stats = &self.mem.stats;
        let swap_total = stats["swap_total"];
        if cfg.get_b("show_swap") && swap_total > 0 {
            for name in SWAP_NAMES {
                let value = percent_of(stats[name], swap_total);
                if let Some(history) = self.mem.percent.get_mut(name) {
                    push(history, value, max);
                }
            }
            self.has_swap = true;
        } else {
            self.has_swap = false;
        }
        //? Calculate percentages
        for name in MEM_NAMES {
            let value = percent_of(self.mem.stats[name], self.total_mem);
            if let Some(history) = self.mem.percent.get_mut(name) {
                push(history, value, max);
            }
        }
    }

    /// The mounts that count, filtered by `disks_filter`; new ones are added and gone ones removed
    pub fn update_disks(&mut self, cfg: &Config, mounts: &[Mount]) {
        let disks_filter = cfg.get_s("disks_filter");
        let mut filter_exclude = false;
        let mut filter = Vec::new();
        if !disks_filter.is_empty() {
            filter = ssplit(disks_filter, ' ');
            // btop takes filter.at(0), which throws on a filter of blanks only; rtop keeps no filter then
            if let Some(first) = filter.first_mut()
                && let Some(rest) = first.strip_prefix("exclude=")
            {
                filter_exclude = true;
                *first = rest.to_string();
            }
        }

        let disks = &mut self.mem.disks;
        let mut found = std::mem::take(&mut self.found);
        let mut n = 0;
        for mount in mounts {
            let mountpoint = mount.mountpoint.as_str();
            if mount.fstype == "autofs" {
                continue;
            }
            //? Match filter if not empty
            if !filter.is_empty() {
                let matched = filter.iter().any(|f| f == mountpoint);
                if filter_exclude == matched {
                    continue;
                }
            }

            set_slot(&mut found, &mut n, mountpoint);
            if !disks.contains_key(mountpoint) {
                let dev = std::fs::canonicalize(&mount.dev)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let name = filename(mountpoint);
                let disk = DiskInfo {
                    dev: if dev.is_empty() {
                        mount.dev.clone()
                    } else {
                        dev
                    },
                    name: if name.is_empty() {
                        if mountpoint == "/" {
                            "root".into()
                        } else {
                            mountpoint.into()
                        }
                    } else {
                        name.into()
                    },
                    ..Default::default()
                };
                disks.insert(mountpoint.to_string(), disk);
            }
            let disk = disks.get_mut(mountpoint).expect("inserted above");
            if !self.last_found.iter().any(|f| f == mountpoint) {
                self.redraw = true;
            }
            disk.free = mount.bfree as i64;
            disk.total = i64::from(mount.iosize);
        }

        //? Remove disks no longer mounted or filtered out
        if cfg.get_b("swap_disk") && self.has_swap {
            set_slot(&mut found, &mut n, "swap");
        }
        found.truncate(n);
        disks.retain(|name, _| found.contains(name));
        if found.len() != self.last_found.len() {
            self.redraw = true;
        }
        std::mem::swap(&mut self.last_found, &mut found);
        self.found = found;
    }

    /// Take each disk's statvfs reading of the last collect and start its next one, as btop's futures do. A disk whose
    /// reading is still under way is skipped and shows getmntinfo's stand-ins (`update_disks`), as in btop; the others
    /// are not held back.
    pub fn update_disk_stats(&mut self, statvfs: Statvfs) {
        for (mountpoint, disk) in &mut self.mem.disks {
            if mountpoint == "swap" {
                continue;
            }
            if !self.workers.contains_key(mountpoint) {
                self.workers.insert(mountpoint.clone(), StatsWorker::new());
            }
            let worker = self.workers.get_mut(mountpoint).expect("inserted above");
            worker.poll();
            match std::mem::replace(&mut worker.reading, Reading::Idle) {
                Reading::Asked => {
                    worker.reading = Reading::Asked;
                    continue;
                }
                // btop: "Failed to get disk/partition stats", and no new reading for this disk until the next collect
                Reading::Done(None) => continue,
                Reading::Done(Some(updated)) => {
                    disk.total = updated.total;
                    disk.free = updated.free;
                    disk.used = updated.used;
                    disk.used_percent = updated.used_percent;
                    disk.free_percent = updated.free_percent;
                }
                Reading::Idle => {}
            }
            worker.ask(mountpoint, statvfs);
        }
        self.rest_gone_workers();
    }

    /// btop keeps a reading until its disk takes it, also while the disk is gone: so does this, without the thread
    pub(super) fn rest_gone_workers(&mut self) {
        let disks = &self.mem.disks;
        self.workers
            .retain(|mountpoint, worker| disks.contains_key(mountpoint) || worker.rest());
    }

    /// Wait for the statvfs readings under way (tests)
    pub fn wait_disk_stats(&mut self) {
        for worker in self.workers.values_mut() {
            worker.wait();
        }
    }

    /// The order of the disks list: root first, then swap, then the others as `getmntinfo` lists them
    pub fn order_disks(&mut self, cfg: &Config) {
        let mem = &mut self.mem;
        let order = &mut mem.disks_order;
        let mut n = 0;
        if self.snapped && mem.disks.contains_key("/mnt") {
            set_slot(order, &mut n, "/mnt");
        } else if mem.disks.contains_key("/") {
            set_slot(order, &mut n, "/");
        }
        if cfg.get_b("swap_disk") && self.has_swap {
            set_slot(order, &mut n, "swap");
            if !mem.disks.contains_key("swap") {
                let swap = DiskInfo {
                    name: "swap".into(),
                    ..Default::default()
                };
                mem.disks.insert("swap".into(), swap);
            }
            let swap = mem.disks.get_mut("swap").expect("inserted above");
            swap.total = mem.stats["swap_total"] as i64;
            swap.used = mem.stats["swap_used"] as i64;
            swap.free = mem.stats["swap_free"] as i64;
            swap.used_percent = mem.percent["swap_used"].back().copied().unwrap_or(0) as i32;
            swap.free_percent = mem.percent["swap_free"].back().copied().unwrap_or(0) as i32;
        }
        for name in &self.last_found {
            if !matches!(name.as_str(), "/" | "swap" | "/dev") {
                set_slot(order, &mut n, name);
            }
        }
        order.truncate(n);
    }
}

#[cfg(target_os = "macos")]
mod sys {
    //! The readings of macOS: host_statistics64, vm.swapusage, getmntinfo, statvfs and IOKit's block device counters.
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

    use super::super::cf::{CFTypeRef, Owned, ascii_into, boolean, get_i64};
    use super::{DiskInfo, DiskStats, Mount, Readings, Statvfs, add_volume};

    const HOST_VM_INFO64: c_int = 4;
    /// `HOST_VM_INFO64_COUNT` of the macOS 27 SDK: the struct is 416 bytes; older kernels fill less
    const HOST_VM_INFO64_COUNT: usize = 104;
    const CTL_VM: c_int = 2;
    const VM_SWAPUSAGE: c_int = 5;
    const MNT_NOWAIT: c_int = 2;
    const SC_PAGESIZE: c_int = 29;

    /// `struct statfs` (64-bit inodes)
    #[repr(C)]
    struct StatFs {
        f_bsize: u32,
        f_iosize: i32,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_fsid: [i32; 2],
        f_owner: u32,
        f_type: u32,
        f_flags: u32,
        f_fssubtype: u32,
        f_fstypename: [c_char; 16],
        f_mntonname: [c_char; 1024],
        f_mntfromname: [c_char; 1024],
        f_flags_ext: u32,
        f_reserved: [u32; 7],
    }

    /// `struct statvfs`: its block counts are 32 bits on macOS
    #[repr(C)]
    #[derive(Default)]
    struct StatVfs {
        f_bsize: u64,
        f_frsize: u64,
        f_blocks: u32,
        f_bfree: u32,
        f_bavail: u32,
        f_files: u32,
        f_ffree: u32,
        f_favail: u32,
        f_fsid: u64,
        f_flag: u64,
        f_namemax: u64,
    }

    unsafe extern "C" {
        static mach_task_self_: c_uint;
        fn mach_host_self() -> c_uint;
        fn mach_port_deallocate(task: c_uint, name: c_uint) -> c_int;
        fn host_statistics64(host: c_uint, flavor: c_int, info: *mut u32, count: *mut u32)
        -> c_int;
        fn sysconf(name: c_int) -> std::ffi::c_long;
        fn sysctl(
            name: *const c_int,
            namelen: c_uint,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
        #[cfg_attr(target_arch = "x86_64", link_name = "getmntinfo$INODE64")]
        fn getmntinfo(mounts: *mut *mut StatFs, flags: c_int) -> c_int;
        fn statvfs(path: *const c_char, buf: *mut StatVfs) -> c_int;
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
        fn IOServiceGetMatchingServices(
            main_port: c_uint,
            matching: CFTypeRef,
            iterator: *mut c_uint,
        ) -> c_int;
        fn IOIteratorNext(iterator: c_uint) -> c_uint;
        fn IOObjectRelease(object: c_uint) -> c_int;
        fn IORegistryEntryGetRegistryEntryID(entry: c_uint, id: *mut u64) -> c_int;
        fn IORegistryEntryGetParentEntry(
            entry: c_uint,
            plane: *const c_char,
            parent: *mut c_uint,
        ) -> c_int;
        fn IORegistryEntryCreateCFProperty(
            entry: c_uint,
            key: CFTypeRef,
            allocator: CFTypeRef,
            options: c_uint,
        ) -> CFTypeRef;
    }

    /// `Shared::totalMem`
    pub fn total_mem() -> u64 {
        let (mut memsize, mut size) = (0i64, size_of::<i64>());
        // SAFETY: <memsize> is an int64 and <size> says so.
        unsafe {
            sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut memsize).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        memsize as u64
    }

    /// `Shared::pageSize`
    pub fn page_size() -> u64 {
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { sysconf(SC_PAGESIZE) };
        if page <= 0 { 4096 } else { page as u64 }
    }

    /// free, external, active and wired pages
    pub fn vm_counts() -> Option<[u64; 4]> {
        #[repr(C, align(8))]
        struct Info([u32; HOST_VM_INFO64_COUNT]);
        let mut info = Info([0; HOST_VM_INFO64_COUNT]);
        let mut count = HOST_VM_INFO64_COUNT as u32;
        // SAFETY: <info> holds <count> integers; the host port's reference is given back.
        let ok = unsafe {
            let host = mach_host_self();
            let error = host_statistics64(host, HOST_VM_INFO64, info.0.as_mut_ptr(), &mut count);
            mach_port_deallocate(mach_task_self_, host);
            error == 0
        };
        // vm_statistics64: free_count at 0, active_count 1, wire_count 3, external_page_count 34 (in integers)
        let page = |i: usize| u64::from(info.0[i]);
        ok.then(|| [page(0), page(34), page(1), page(3)])
    }

    /// `vm.swapusage`: total, available, used
    pub fn swap_usage() -> Option<[u64; 3]> {
        let mut swap = [0u64; 4];
        let mut len = size_of_val(&swap);
        let mib = [CTL_VM, VM_SWAPUSAGE];
        // SAFETY: <swap> is the 32 bytes of struct xsw_usage and <len> says so.
        let ok = unsafe {
            sysctl(
                mib.as_ptr(),
                2,
                swap.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            ) == 0
        };
        ok.then(|| [swap[0], swap[1], swap[2]])
    }

    fn text(field: &[c_char]) -> &str {
        // SAFETY: the kernel ends each name with a NUL inside its array.
        unsafe { CStr::from_ptr(field.as_ptr()) }
            .to_str()
            .unwrap_or("")
    }

    /// `getmntinfo(MNT_NOWAIT)` into <out>, reusing its strings
    pub fn mounts(out: &mut Vec<Mount>) {
        let mut stfs: *mut StatFs = std::ptr::null_mut();
        // SAFETY: on success <stfs> points to <count> entries that libc owns, valid until the next call.
        let list = unsafe {
            let count = getmntinfo(&mut stfs, MNT_NOWAIT);
            if count <= 0 || stfs.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts(stfs, count as usize)
            }
        };
        out.resize_with(list.len(), Mount::default);
        for (mount, st) in out.iter_mut().zip(list) {
            for (to, from) in [
                (&mut mount.mountpoint, &st.f_mntonname[..]),
                (&mut mount.dev, &st.f_mntfromname[..]),
                (&mut mount.fstype, &st.f_fstypename[..]),
            ] {
                to.clear();
                to.push_str(text(from));
            }
            mount.bfree = st.f_bfree;
            mount.iosize = st.f_iosize;
        }
    }

    /// statvfs of a mountpoint; None where it fails
    pub fn statvfs_one(mountpoint: &str) -> Option<DiskStats> {
        let path = std::ffi::CString::new(mountpoint).ok()?;
        let mut vfs = StatVfs::default();
        // SAFETY: a NUL-terminated path and a statvfs to fill.
        let ok = unsafe { statvfs(path.as_ptr(), &mut vfs) } >= 0;
        ok.then(|| {
            DiskStats::from_statvfs(
                u64::from(vfs.f_blocks),
                u64::from(vfs.f_bfree),
                vfs.f_frsize,
            )
        })
    }

    /// An IOKit object, released on drop
    struct IoObject(c_uint);

    impl Drop for IoObject {
        fn drop(&mut self) {
            // SAFETY: an object this program got from IOKit and holds one reference to.
            unsafe { IOObjectRelease(self.0) };
        }
    }

    /// This Mac
    #[derive(Default)]
    pub struct Mac {
        io: IoReader,
    }

    impl Readings for Mac {
        fn vm_counts(&mut self) -> Option<[u64; 4]> {
            vm_counts()
        }
        fn swap_usage(&mut self) -> Option<[u64; 3]> {
            swap_usage()
        }
        fn mounts(&mut self, out: &mut Vec<Mount>) {
            mounts(out);
        }
        fn statvfs(&self) -> Statvfs {
            statvfs_one
        }
        fn volumes(
            &mut self,
            disks: &mut HashMap<String, DiskInfo>,
            disk_ios: &mut i32,
            (mounts, width): (&[Mount], i32),
        ) {
            self.io.collect_disk(disks, disk_ios, mounts, width);
        }
    }

    /// The CFString keys of `collect_disk`, made once, and what never changes of a volume
    struct IoReader {
        keys: Option<[Owned; 6]>,
        /// The BSD name by the registry's number, which no other entry ever gets; None for a whole disk
        names: HashMap<u64, Option<String>>,
        buffers: [[u8; 200]; 2],
    }

    impl Default for IoReader {
        fn default() -> Self {
            Self {
                keys: None,
                names: HashMap::new(),
                buffers: [[0; 200]; 2],
            }
        }
    }

    impl IoReader {
        /// btop's `collect_disk`: the IO counters of every volume that has a disk
        fn collect_disk(
            &mut self,
            disks: &mut HashMap<String, DiskInfo>,
            disk_ios: &mut i32,
            mounts: &[Mount],
            width: i32,
        ) {
            if self.keys.is_none() {
                let names = [
                    "Whole",
                    "BSD Name",
                    "VolGroupMntFromName",
                    "Statistics",
                    "Bytes read from block device",
                    "Bytes written to block device",
                ];
                let keys: Option<Vec<Owned>> = names.iter().map(|n| Owned::string(n)).collect();
                self.keys = keys.and_then(|k| k.try_into().ok());
            }
            let Some([whole, bsd_name, vol_group, statistics, read, written]) = &self.keys else {
                return;
            };
            let [bsd_buffer, vol_buffer] = &mut self.buffers;
            let mut drive_list = 0;
            // SAFETY: IOServiceMatching's dictionary is consumed by IOServiceGetMatchingServices; every object taken
            // from the iterator is released by IoObject; the properties are owned and checked for null, and have the
            // types IOKit gives them (Whole a CFBoolean, the names CFStrings, Statistics a dictionary of numbers).
            unsafe {
                /* Get the list of all drive objects. */
                if IOServiceGetMatchingServices(
                    0,
                    IOServiceMatching(c"IOMediaBSDClient".as_ptr()),
                    &mut drive_list,
                ) != 0
                {
                    return;
                }
                let _drive_list = IoObject(drive_list);
                let mut listed = 0;
                loop {
                    let drive = IOIteratorNext(drive_list);
                    if drive == 0 {
                        break;
                    }
                    let drive = IoObject(drive);
                    listed += 1;
                    let mut id = 0;
                    if IORegistryEntryGetRegistryEntryID(drive.0, &mut id) != 0 {
                        // no number: nothing is known about it, also not from the last time
                        id = 0;
                        self.names.remove(&id);
                    }
                    if let Some(None) = self.names.get(&id) {
                        continue;
                    }
                    let mut volume = 0;
                    IORegistryEntryGetParentEntry(drive.0, c"IOService".as_ptr(), &mut volume);
                    if volume == 0 {
                        continue;
                    }
                    let volume = IoObject(volume);
                    let property = |key: &Owned| {
                        Owned::new(IORegistryEntryCreateCFProperty(
                            volume.0,
                            key.as_ref(),
                            std::ptr::null(),
                            0,
                        ))
                    };
                    if !self.names.contains_key(&id) {
                        // btop reads Whole unchecked: every IOMedia has it
                        let Some(is_whole) = property(whole).map(|w| boolean(w.as_ref())) else {
                            continue;
                        };
                        if is_whole {
                            self.names.insert(id, None);
                            continue;
                        }
                        // one without a name may still get it
                        if let Some(name) = property(bsd_name) {
                            let name = ascii_into(name.as_ref(), bsd_buffer).to_owned();
                            self.names.insert(id, Some(name));
                        }
                    }
                    let bsd = self.names.get(&id).and_then(Option::as_deref);
                    let bsd = bsd.unwrap_or("");
                    let group =
                        property(vol_group).map_or("", |s| ascii_into(s.as_ref(), vol_buffer));
                    let counters = || {
                        let stats = property(statistics)?;
                        Some((
                            get_i64(stats.as_ref(), read),
                            get_i64(stats.as_ref(), written),
                        ))
                    };
                    add_volume(disks, disk_ios, (mounts, width), (group, bsd), counters);
                }
                // some have gone: the next update asks for all names again
                if self.names.len() > listed {
                    self.names.clear();
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    //! No readings here: Linux collects in linux_mem.rs
    use std::collections::HashMap;

    use super::{DiskInfo, Mount, Readings, Statvfs};

    pub fn total_mem() -> u64 {
        0
    }
    pub fn page_size() -> u64 {
        4096
    }
    #[derive(Default)]
    pub struct Mac {}
    impl Readings for Mac {
        fn vm_counts(&mut self) -> Option<[u64; 4]> {
            None
        }
        fn swap_usage(&mut self) -> Option<[u64; 3]> {
            None
        }
        fn mounts(&mut self, out: &mut Vec<Mount>) {
            out.clear();
        }
        fn statvfs(&self) -> Statvfs {
            |_| None
        }
        fn volumes(&mut self, _: &mut HashMap<String, DiskInfo>, _: &mut i32, _: (&[Mount], i32)) {}
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn cfg(sets: &[(&str, bool)]) -> Config {
        let mut cfg = Config::new();
        for (key, value) in sets {
            cfg.set_b(key, *value);
        }
        cfg
    }

    pub fn mount(mountpoint: &str, dev: &str, fstype: &str) -> Mount {
        Mount {
            mountpoint: mountpoint.into(),
            dev: dev.into(),
            fstype: fstype.into(),
            bfree: 7,
            iosize: 4096,
        }
    }

    fn macos_mounts() -> Vec<Mount> {
        vec![
            mount("/", "/dev/disk3s1s1", "apfs"),
            mount("/dev", "devfs", "devfs"),
            mount("/System/Volumes/VM", "/dev/disk3s6", "apfs"),
            mount("/System/Volumes/Data", "/dev/disk3s5", "apfs"),
            mount("/System/Volumes/Data/home", "map auto_home", "autofs"),
            mount("/Volumes/Photos", "/dev/disk7s1", "apfs"),
        ]
    }

    fn collector(cfg: &Config, swap: bool) -> MemCollector {
        let mut c = MemCollector::empty(64 << 30, 16384);
        c.add_vm([1000, 2000, 300_000, 200_000]);
        c.add_swap(if swap {
            [1 << 30, 3 << 28, 1 << 28]
        } else {
            [0; 3]
        });
        c.add_percents(cfg, 20);
        c
    }

    #[test]
    fn stats_and_percents() {
        let c = collector(&cfg(&[("show_swap", true)]), true);
        let stats = &c.mem.stats;
        assert_eq!(stats["used"], 500_000 * 16384);
        assert_eq!(stats["available"], (64 << 30) - 500_000 * 16384);
        assert_eq!(stats["cached"], 2000 * 16384);
        assert_eq!(stats["free"], 1000 * 16384);
        assert!(c.has_swap);
        assert_eq!(c.mem.percent["used"], [12]); // 8.19 GB of 68.7
        assert_eq!(c.mem.percent["available"], [88]);
        assert_eq!(c.mem.percent["swap_used"], [25]);
        assert_eq!(c.mem.percent["swap_free"], [75]);
        // no swap, or show_swap off: no swap percentages, and has_swap false
        for (show, swap) in [(true, false), (false, true)] {
            let c = collector(&cfg(&[("show_swap", show)]), swap);
            assert!(!c.has_swap);
            assert!(c.mem.percent["swap_used"].is_empty());
        }
    }

    #[test]
    fn histories_keep_twice_the_width() {
        let cfg = cfg(&[("show_swap", true)]);
        let mut c = collector(&cfg, true);
        for _ in 0..50 {
            c.add_percents(&cfg, 7);
        }
        assert_eq!(c.mem.percent["used"].len(), 14);
        assert_eq!(c.mem.percent["swap_free"].len(), 14);
    }

    #[test]
    fn disks_list_and_order() {
        let cfg = cfg(&[("show_swap", true), ("swap_disk", true)]);
        let mut c = collector(&cfg, true);
        c.update_disks(&cfg, &macos_mounts());
        assert!(c.redraw);
        c.order_disks(&cfg);
        // autofs is skipped; /dev counts as a disk but is not listed
        let mut names: Vec<_> = c.mem.disks.keys().cloned().collect();
        names.sort();
        assert_eq!(
            names,
            [
                "/",
                "/System/Volumes/Data",
                "/System/Volumes/VM",
                "/Volumes/Photos",
                "/dev",
                "swap"
            ]
        );
        assert_eq!(
            c.mem.disks_order,
            [
                "/",
                "swap",
                "/System/Volumes/VM",
                "/System/Volumes/Data",
                "/Volumes/Photos"
            ]
        );
        let name = |m: &str| c.mem.disks[m].name.clone();
        assert_eq!(
            [
                name("/"),
                name("/System/Volumes/VM"),
                name("swap"),
                name("/dev")
            ],
            ["root", "VM", "swap", "dev"]
        );
        assert_eq!(c.mem.disks["/dev"].dev, "devfs");
        assert_eq!(c.mem.disks["swap"].total, 1 << 30);
        assert_eq!(c.mem.disks["swap"].used_percent, 25);
        // getmntinfo's iosize and free blocks stand in until statvfs answers, as in btop
        assert_eq!((c.mem.disks["/"].total, c.mem.disks["/"].free), (4096, 7));

        // the same list again: no redraw; one gone: redraw, and it is removed
        c.redraw = false;
        c.update_disks(&cfg, &macos_mounts());
        assert!(!c.redraw);
        let mut fewer = macos_mounts();
        fewer.pop();
        c.update_disks(&cfg, &fewer);
        assert!(c.redraw && !c.mem.disks.contains_key("/Volumes/Photos"));
    }

    #[test]
    fn disks_filter() {
        let mut cfg = cfg(&[("show_swap", true), ("swap_disk", false)]);
        let names = |c: &MemCollector| {
            let mut n: Vec<_> = c.mem.disks.keys().cloned().collect();
            n.sort();
            n
        };
        cfg.set_s("disks_filter", "/ /Volumes/Photos");
        let mut c = collector(&cfg, true);
        c.update_disks(&cfg, &macos_mounts());
        assert_eq!(names(&c), ["/", "/Volumes/Photos"]);
        cfg.set_s("disks_filter", "exclude=/System/Volumes/VM /dev");
        let mut c = collector(&cfg, true);
        c.update_disks(&cfg, &macos_mounts());
        assert_eq!(names(&c), ["/", "/System/Volumes/Data", "/Volumes/Photos"]);
        // a name btop's ssplit never yields (blanks only): no filter
        cfg.set_s("disks_filter", "  ");
        let mut c = collector(&cfg, true);
        c.update_disks(&cfg, &macos_mounts());
        assert_eq!(names(&c).len(), 5);
    }

    fn fake_statvfs(mountpoint: &str) -> Option<DiskStats> {
        (mountpoint != "/dev").then(|| DiskStats::from_statvfs(1000, 250, 4096))
    }

    #[test]
    fn statvfs_shows_one_collect_late() {
        let cfg = cfg(&[("show_swap", true), ("swap_disk", true)]);
        let mut c = collector(&cfg, true);
        c.update_disks(&cfg, &macos_mounts());
        c.update_disk_stats(fake_statvfs);
        assert_eq!(c.mem.disks["/"].used_percent, 0);
        c.wait_disk_stats();
        c.update_disks(&cfg, &macos_mounts());
        c.update_disk_stats(fake_statvfs);
        let root = &c.mem.disks["/"];
        assert_eq!(
            (
                root.total,
                root.free,
                root.used,
                root.used_percent,
                root.free_percent
            ),
            (4_096_000, 1_024_000, 3_072_000, 75, 25)
        );
        // a failed statvfs keeps getmntinfo's numbers, and starts no reading until the next collect
        assert_eq!(c.mem.disks["/dev"].total, 4096);
        assert_eq!(c.workers["/dev"].reading, Reading::Idle);
        assert!(!c.workers.contains_key("swap"));
    }

    #[test]
    fn a_gone_disk_leaves_its_reading_and_no_thread() {
        let cfg = cfg(&[("show_swap", true), ("swap_disk", true)]);
        let mut c = collector(&cfg, true);
        let step = |c: &mut MemCollector, mounts: &[Mount]| {
            c.update_disks(&cfg, mounts);
            c.update_disk_stats(fake_statvfs);
            c.wait_disk_stats();
        };
        step(&mut c, &macos_mounts());
        assert!(c.workers["/Volumes/Photos"].thread.is_some());
        let mut fewer = macos_mounts();
        fewer.pop();
        step(&mut c, &fewer);
        let gone = &c.workers["/Volumes/Photos"];
        assert!(gone.thread.is_none());
        assert!(matches!(gone.reading, Reading::Done(Some(_))));
        // it comes back: the kept reading shows at once, and a new thread reads the next one
        step(&mut c, &macos_mounts());
        assert_eq!(c.mem.disks["/Volumes/Photos"].used_percent, 75);
        assert!(c.workers["/Volumes/Photos"].thread.is_some());
    }

    /// Held while the test below wants its mount to hang
    static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

    fn hanging_statvfs(mountpoint: &str) -> Option<DiskStats> {
        while mountpoint == "/Volumes/Hung" && HOLD.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Some(DiskStats::from_statvfs(1000, 250, 4096))
    }

    /// Wait until every reading but the hung one's has come
    fn wait_but_hung(c: &mut MemCollector) {
        let start = std::time::Instant::now();
        loop {
            let waiting = c.workers.iter_mut().any(|(m, w)| {
                w.poll();
                m != "/Volumes/Hung" && w.reading == Reading::Asked
            });
            if !waiting {
                return;
            }
            assert!(start.elapsed().as_secs() < 10, "readings did not come");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn a_hung_mount_holds_back_only_its_own_disk() {
        let cfg = cfg(&[("show_swap", true), ("swap_disk", true)]);
        let mut c = collector(&cfg, true);
        let mut mounts = macos_mounts();
        mounts.push(mount("/Volumes/Hung", "//server/share", "smbfs"));
        let step = |c: &mut MemCollector, mounts: &[Mount]| {
            c.update_disks(&cfg, mounts);
            c.update_disk_stats(hanging_statvfs);
            wait_but_hung(c);
        };
        step(&mut c, &mounts);
        step(&mut c, &mounts);
        let values = |d: &DiskInfo| (d.total, d.free, d.used, d.used_percent);
        let good = (4_096_000, 1_024_000, 3_072_000, 75);
        assert_eq!(values(&c.mem.disks["/"]), good);
        assert_eq!(values(&c.mem.disks["/Volumes/Photos"]), good);
        // the hung disk shows getmntinfo's stand-ins, as in btop, whose future for it is not ready
        assert_eq!(values(&c.mem.disks["/Volumes/Hung"]), (4096, 7, 0, 0));
        // a disk mounted meanwhile gets its readings too
        mounts.push(mount("/Volumes/New", "/dev/disk12s1", "apfs"));
        step(&mut c, &mounts);
        step(&mut c, &mounts);
        assert_eq!(values(&c.mem.disks["/Volumes/New"]), good);
        assert_eq!(values(&c.mem.disks["/Volumes/Hung"]), (4096, 7, 0, 0));
        // unmounted while it hangs, it keeps its thread, and takes up the same reading when it is back
        let hung = mounts.remove(mounts.len() - 2);
        step(&mut c, &mounts);
        assert!(!c.mem.disks.contains_key("/Volumes/Hung"));
        assert!(c.workers["/Volumes/Hung"].thread.is_some());
        mounts.push(hung);
        step(&mut c, &mounts);
        assert_eq!(values(&c.mem.disks["/Volumes/Hung"]), (4096, 7, 0, 0));
        // once the mount answers, its disk takes the reading at the next collect
        HOLD.store(false, std::sync::atomic::Ordering::SeqCst);
        c.wait_disk_stats();
        step(&mut c, &mounts);
        assert_eq!(values(&c.mem.disks["/Volumes/Hung"]), good);
    }

    #[test]
    fn disk_stats_from_statvfs() {
        assert_eq!(DiskStats::from_statvfs(0, 0, 4096), DiskStats::default());
        let s = DiskStats::from_statvfs(200, 101, 512);
        assert_eq!((s.used_percent, s.free_percent), (50, 50)); // 49.5 rounds away from zero
    }

    #[test]
    fn io_counters() {
        let mut disk = DiskInfo::default();
        add_io(&mut disk, 5 << 20, 1 << 20, 3);
        add_io(&mut disk, (5 << 20) + 300_000, (1 << 20) + 400_000, 3);
        add_io(&mut disk, 1, 1, 3); // a counter that fell
        add_io(&mut disk, 1 + (300 << 20), 1, 3);
        assert_eq!(disk.io_read, [0, 300_000, 0, 300 << 20]);
        assert_eq!(disk.io_write, [0, 400_000, 0, 0]);
        assert_eq!(disk.io_activity, [0, 1, 0, 100]);
        assert_eq!(disk.old_io[0], 1 + (300 << 20));
    }

    #[test]
    fn volumes_find_their_mount() {
        let mut mounts = macos_mounts();
        mounts.push(mount("/Volumes/again", "/dev/disk7s1", "apfs"));
        assert_eq!(
            mount_of(&mounts, "/dev/disk3s5", "disk3s1"),
            Some("/System/Volumes/Data")
        );
        assert_eq!(mount_of(&mounts, "", "disk3s6"), Some("/System/Volumes/VM"));
        assert_eq!(mount_of(&mounts, "", "disk7s1"), Some("/Volumes/again"));
        assert_eq!(mount_of(&mounts, "/dev/nothing", "disk9"), None);
    }

    /// The statvfs readings of the step under way, for the thread `update_disk_stats` starts
    static TABLE: std::sync::Mutex<Vec<(String, Option<DiskStats>)>> =
        std::sync::Mutex::new(Vec::new());

    fn table_statvfs(mountpoint: &str) -> Option<DiskStats> {
        let table = TABLE.lock().unwrap();
        table
            .iter()
            .find(|(n, _)| n == mountpoint)
            .and_then(|(_, s)| *s)
    }

    /// An IOKit volume: parent, whole, BSD name, VolGroupMntFromName, statistics
    type Volume = (bool, bool, String, String, Option<(i64, i64)>);

    /// The readings of one step of a tests/golden/memnet.tsv row
    struct Script {
        vm: [u64; 4],
        swap: [u64; 3],
        mounts: Vec<Mount>,
        vols: Vec<Volume>,
    }

    impl Readings for Script {
        fn vm_counts(&mut self) -> Option<[u64; 4]> {
            Some(self.vm)
        }
        fn swap_usage(&mut self) -> Option<[u64; 3]> {
            Some(self.swap)
        }
        fn mounts(&mut self, out: &mut Vec<Mount>) {
            out.clone_from(&self.mounts);
        }
        fn statvfs(&self) -> Statvfs {
            table_statvfs
        }
        fn volumes(
            &mut self,
            disks: &mut HashMap<String, DiskInfo>,
            disk_ios: &mut i32,
            mounts: (&[Mount], i32),
        ) {
            for (parent, whole, bsd, group, stats) in &self.vols {
                if *parent && !*whole {
                    add_volume(disks, disk_ios, mounts, (group, bsd), || *stats);
                }
            }
        }
    }

    fn join(values: impl IntoIterator<Item = impl ToString>) -> String {
        values
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// One step of a row: its readings into the statvfs table and a Script
    fn script(step: &str) -> Script {
        let part: Vec<&str> = step.split('#').collect();
        let nums = |t: &str| -> Vec<u64> { t.split(',').map(|v| v.parse().unwrap()).collect() };
        let items = |t: &str| -> Vec<Vec<String>> {
            t.split(';')
                .filter(|i| !i.is_empty())
                .map(|i| i.split('>').map(str::to_string).collect())
                .collect()
        };
        let vm = nums(part[0]);
        let swap = nums(part[1]);
        let mounts = items(part[2])
            .into_iter()
            .map(|m| Mount {
                mountpoint: m[0].clone(),
                dev: m[1].clone(),
                fstype: m[2].clone(),
                bfree: m[3].parse().unwrap(),
                iosize: m[4].parse().unwrap(),
            })
            .collect();
        *TABLE.lock().unwrap() = items(part[3])
            .into_iter()
            .map(|v| {
                let n = nums(&v[2]);
                let stats = (v[1] == "1").then(|| DiskStats::from_statvfs(n[0], n[1], n[2]));
                (v[0].clone(), stats)
            })
            .collect();
        let vols = items(part[4])
            .into_iter()
            .map(|v| {
                let stats = (v[5] == "1").then(|| (v[6].parse().unwrap(), v[7].parse().unwrap()));
                (v[0] == "1", v[1] == "1", v[2].clone(), v[4].clone(), stats)
            })
            .collect();
        Script {
            vm: vm.try_into().unwrap(),
            swap: swap.try_into().unwrap(),
            mounts,
            vols,
        }
    }

    fn show(c: &MemCollector) -> String {
        let m = &c.mem;
        let mut out = format!(
            "{} {} {} ",
            i32::from(c.has_swap),
            c.disk_ios,
            i32::from(c.redraw)
        );
        for name in [
            "used",
            "available",
            "cached",
            "free",
            "swap_used",
            "swap_free",
        ] {
            out += &format!("{name}={};", join(&m.percent[name]));
        }
        out += &format!(" {} ", m.disks_order.join(","));
        let sorted: std::collections::BTreeMap<_, _> = m.disks.iter().collect();
        let disks: Vec<String> = sorted
            .iter()
            .map(|(mp, d)| {
                format!(
                    "{mp}>{}>{}>{}>{}>{}>{}>{}",
                    d.name,
                    d.dev,
                    join([d.total, d.used, d.free]),
                    join([d.used_percent, d.free_percent]),
                    join(&d.io_read),
                    join(&d.io_write),
                    join(&d.io_activity)
                )
            })
            .collect();
        out + &disks.join(";")
    }

    /// Every mem row of tests/golden/memnet.tsv is what btop v1.4.8's own Mem::collect made of its readings
    /// (tools/golden/memnet_probe.cpp)
    #[test]
    fn matches_btops_own_collector() {
        let (mut rows, mut wrong) = (0, Vec::new());
        let mut carried = HashMap::new();
        for line in include_str!("../../tests/golden/memnet.tsv").lines() {
            let row: Vec<&str> = line.split('\t').collect();
            if row[0] != "mem" {
                continue;
            }
            let flags: Vec<u64> = row[1].split(' ').map(|v| v.parse().unwrap()).collect();
            let mut cfg = Config::new();
            cfg.set_b("show_swap", flags[0] == 1);
            cfg.set_b("swap_disk", flags[1] == 1);
            cfg.set_b("show_disks", flags[2] == 1);
            cfg.set_s("disks_filter", row[2]);
            let width = flags[3] as i32;
            let mut c = MemCollector {
                snapped: false,
                ..MemCollector::empty(flags[4], flags[5])
            };
            // btop's statvfs futures outlive a case; so do these
            c.workers = std::mem::take(&mut carried);
            for (n, (step, expected)) in row[3].split('|').zip(row[4].split('|')).enumerate() {
                let cleanup = step.strip_prefix('C');
                if cleanup.is_some() {
                    cfg.set_b("show_disks", true);
                    cfg.set_s("disks_filter", "");
                }
                let mut readings = script(cleanup.unwrap_or(step));
                c.redraw = false;
                c.collect_from(&cfg, width, false, &mut readings);
                c.wait_disk_stats();
                let got = show(&c);
                if cleanup.is_none() && got != expected {
                    wrong.push(format!(
                        "row {rows} step {n}: {}\n  btop {expected}\n  rtop {got}",
                        row[1..3].join(" ")
                    ));
                }
            }
            carried = std::mem::take(&mut c.workers);
            rows += 1;
        }
        assert!(rows >= 80, "only {rows} golden rows");
        assert!(
            wrong.is_empty(),
            "{} steps differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(4)].join("\n")
        );
    }

    /// Print what the collectors see, in the format of live_memnet_probe.cpp, for tools/golden/live_memnet.sh
    #[test]
    #[ignore = "reads this Mac: tools/golden/live_memnet.sh compares it with btop's own collectors"]
    fn live() {
        let seconds: u64 = std::env::var("RTOP_LIVE_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(2);
        let mut cfg = Config::new();
        for key in [
            "show_swap",
            "show_disks",
            "swap_disk",
            "net_auto",
            "net_sync",
        ] {
            cfg.set_b(key, true);
        }
        cfg.set_s("disks_filter", "");
        cfg.set_s("net_iface", "");
        let mut mem = MemCollector::new(&cfg);
        let mut net = crate::collect::NetCollector::new();
        net.collect(&cfg, 100, false);
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        mem.collect(&cfg, 100, false);
        net.collect(&cfg, 100, false);
        let m = &mem.mem;
        println!("LIVE total_mem {}", mem.total_mem);
        println!("LIVE used {}", m.stats["used"]);
        println!("LIVE swap {} {}", mem.has_swap, m.stats["swap_total"]);
        let order: String = m
            .disks_order
            .iter()
            .map(|d| format!("{d}={};", m.disks[d].name))
            .collect();
        println!("LIVE disks_order {order}");
        println!("LIVE disks {}", m.disks.len());
        let used: String = m
            .disks_order
            .iter()
            .map(|d| format!("{} ", m.disks[d].used))
            .collect();
        println!("LIVE disk_used {used}");
        println!("LIVE disk_ios {}", mem.disk_ios);
        let n = net.info();
        println!("LIVE iface {}", net.selected_iface);
        println!(
            "LIVE ip [{}] [{}] {}",
            n.ipv4,
            n.ipv6,
            if n.connected { "connected" } else { "down" }
        );
        println!("LIVE totals {} {}", n.stat[0].total, n.stat[1].total);
        println!(
            "LIVE speeds {} {} {seconds}",
            n.stat[0].speed, n.stat[1].speed
        );
    }
}
