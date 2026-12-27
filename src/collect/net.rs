// Port of the Net namespace of osx/btop_collect.cpp (what linux/btop_collect.cpp reads is in linux_net.rs), and of Net::net_stat and Net::net_info from btop_shared.hpp
// (btop v1.4.8). Contains code from btop-rust src/collect/macos.rs (the ifaddrs, sockaddr and if_msghdr2 declarations).
// Copyright 2021 Aristocratos, 2026 Ēriks Remess, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The network collector. The system readings are in `sys`; what btop makes of them is here, so the tests can feed it
//! scripted readings.

use std::collections::{HashMap, VecDeque};

use crate::config::Config;
use crate::tools::to_ulong;

/// The two directions, in btop's order; `NetInfo::bandwidth` and `NetInfo::stat` are indexed by them
pub const DIRS: [&str; 2] = ["download", "upload"];
pub const DOWNLOAD: usize = 0;
pub const UPLOAD: usize = 1;

/// btop's `Net::net_stat`
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetStat {
    pub speed: u64,
    pub top: u64,
    pub total: u64,
    pub last: u64,
    pub offset: u64,
    pub rollover: u64,
}

/// btop's `Net::net_info`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetInfo {
    pub bandwidth: [VecDeque<i64>; 2],
    pub stat: [NetStat; 2],
    pub ipv4: String,
    pub ipv6: String,
    pub connected: bool,
}

/// An address family of `getifaddrs`
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Family {
    Inet,
    Inet6,
    Other,
}

/// Update a counter with the reading <val>, <millis> ms after the last. Returns the speed
pub fn update_stat(saved_stat: &mut NetStat, val: u64, millis: u64) -> u64 {
    //? Update speed, total and top values
    if val < saved_stat.last {
        saved_stat.rollover = saved_stat.rollover.wrapping_add(saved_stat.last);
        saved_stat.last = 0;
    }
    // btop then resets rollover and last when rollover + val passes u64's maximum; its sum wraps first, so that never
    // happens
    saved_stat.speed =
        to_ulong(((val - saved_stat.last) as f64 / (millis as f64 / 1000.0)).round());
    if saved_stat.speed > saved_stat.top {
        saved_stat.top = saved_stat.speed;
    }
    if saved_stat.offset > val.wrapping_add(saved_stat.rollover) {
        saved_stat.offset = 0;
    }
    saved_stat.total = val
        .wrapping_add(saved_stat.rollover)
        .wrapping_sub(saved_stat.offset);
    saved_stat.last = val;
    saved_stat.speed
}

/// btop's `Net` namespace: what it keeps between two collects
pub struct NetCollector {
    pub current_net: HashMap<String, NetInfo>,
    pub empty_net: NetInfo,
    pub interfaces: Vec<String>,
    pub selected_iface: String,
    pub errors: i32,
    pub graph_max: [u64; 2],
    pub max_count: [[i32; 2]; 2],
    pub rescale: bool,
    pub timestamp: u64,
    /// btop's `Net::redraw = true` in `collect`
    pub redraw: bool,
    /// The last collect returned `empty_net`
    pub show_empty: bool,
    /// Follow the Linux collector where it differs from the macOS one
    pub linux: bool,
    /// Interfaces found by the collect under way
    found: usize,
    reader: sys::Reader,
}

impl Default for NetCollector {
    fn default() -> Self {
        Self {
            current_net: HashMap::new(),
            empty_net: NetInfo::default(),
            interfaces: Vec::new(),
            selected_iface: String::new(),
            errors: 0,
            graph_max: [0; 2],
            max_count: [[0; 2]; 2],
            rescale: true,
            timestamp: 0,
            redraw: false,
            show_empty: true,
            linux: cfg!(target_os = "linux"),
            found: 0,
            reader: sys::Reader::default(),
        }
    }
}

/// What `collect` reads of the system: `sys::Reader`, or scripted readings in the tests
pub trait Readings {
    /// `getifaddrs` into `begin`, `add_address` for each entry, `end`; false when it fails
    fn read(&mut self, net: &mut NetCollector) -> bool;
    /// btop's `ifstats[iface]`: bytes in and out, 0 for an interface `NET_RT_IFLIST2` does not list
    fn ifstats(&mut self, iface: &str) -> [u64; 2];
}

fn time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl NetCollector {
    pub fn new() -> Self {
        Self::default()
    }

    /// btop's `Net::collect`. <width> is the net box's
    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) -> &NetInfo {
        let mut reader = std::mem::take(&mut self.reader);
        self.collect_from(cfg, width, no_update, time_ms(), &mut reader);
        self.reader = reader;
        self.info()
    }

    /// `collect` from <readings>, at <new_timestamp> ms
    pub fn collect_from(
        &mut self,
        cfg: &Config,
        width: i32,
        no_update: bool,
        new_timestamp: u64,
        readings: &mut impl Readings,
    ) {
        self.show_empty = true;
        if !no_update && self.errors < 3 {
            if !readings.read(self) {
                self.errors += 1;
                self.redraw = true;
                return;
            }
            self.add_stats(cfg, width, new_timestamp, |iface| readings.ifstats(iface));
        }
        self.show_empty = !self.select(cfg);
    }

    /// What the last collect returned
    pub fn info(&self) -> &NetInfo {
        if self.show_empty {
            &self.empty_net
        } else {
            self.current_net
                .get(&self.selected_iface)
                .unwrap_or(&self.empty_net)
        }
    }

    /// The net box's part of `Input::process`. Returns `no_update` for the run that <key> asks for, None for no key of
    /// this box
    pub fn process(&mut self, key: &str, cfg: &mut Config) -> Option<bool> {
        match key {
            "b" | "n" => {
                let count = self.interfaces.len();
                let selected = |i: &String| *i == self.selected_iface;
                if let Some(c_index) = self.interfaces.iter().position(selected) {
                    let step = if key == "n" { 1 } else { count - 1 };
                    self.selected_iface
                        .clone_from(&self.interfaces[(c_index + step) % count]);
                    self.rescale = true;
                }
            }
            "y" => {
                cfg.flip("net_sync");
                self.rescale = true;
            }
            "a" => {
                cfg.flip("net_auto");
                self.rescale = true;
            }
            "z" => {
                // btop ends with an error when there is no interface (`current_net.at`); rtop goes on
                if let Some(ndev) = self.current_net.get_mut(&self.selected_iface) {
                    let [down, up] = &mut ndev.stat;
                    if down.offset.wrapping_add(up.offset) > 0 {
                        (down.offset, up.offset) = (0, 0);
                    } else {
                        down.offset = down.last.wrapping_add(down.rollover);
                        up.offset = up.last.wrapping_add(up.rollover);
                    }
                }
                return Some(false);
            }
            _ => return None,
        }
        Some(true)
    }

    /// Start a new list of interfaces (`interfaces.clear()`)
    pub fn begin(&mut self) {
        self.found = 0;
    }

    /// One entry of `getifaddrs`: <name>, whether IFF_RUNNING is set, and the address if it is IPv4 or IPv6
    pub fn add_address(&mut self, name: &str, running: bool, family: Family, ip: Option<&str>) {
        //? Update available interfaces vector and get status of interface
        if !self.interfaces[..self.found].iter().any(|i| i == name) {
            if self.found < self.interfaces.len() {
                let slot = &mut self.interfaces[self.found];
                slot.clear();
                slot.push_str(name);
            } else {
                self.interfaces.push(name.to_string());
            }
            self.found += 1;
            let net = self.net_mut(name);
            net.connected = running;
            net.ipv4.clear();
            net.ipv6.clear();
        }
        let net = self.net_mut(name);
        let field = match family {
            Family::Inet => &mut net.ipv4,
            Family::Inet6 => &mut net.ipv6,
            Family::Other => return,
        };
        if field.is_empty()
            && let Some(ip) = ip
        {
            field.push_str(ip);
        }
    }

    fn net_mut(&mut self, name: &str) -> &mut NetInfo {
        if !self.current_net.contains_key(name) {
            self.current_net
                .insert(name.to_string(), NetInfo::default());
        }
        self.current_net.get_mut(name).expect("inserted above")
    }

    /// The end of the list
    pub fn end(&mut self) {
        self.interfaces.truncate(self.found);
    }

    /// The counters of every interface (<ibytes>, <obytes> from <ifstats>, 0 where it has none), the speeds since the
    /// last collect, and the counts for auto scaling
    pub fn add_stats(
        &mut self,
        cfg: &Config,
        width: i32,
        new_timestamp: u64,
        mut ifstats: impl FnMut(&str) -> [u64; 2],
    ) {
        let net_auto = cfg.get_b("net_auto");
        let max = (width * 2).max(0) as usize;
        let millis = new_timestamp.wrapping_sub(self.timestamp);
        for iface in &self.interfaces {
            let counters = ifstats(iface);
            let Some(net) = self.current_net.get_mut(iface) else {
                continue;
            };
            for dir in [DOWNLOAD, UPLOAD] {
                let val = counters[dir];
                let speed = update_stat(&mut net.stat[dir], val, millis);
                //? Add values to graph
                let bandwidth = &mut net.bandwidth[dir];
                bandwidth.push_back(speed as i64);
                while bandwidth.len() > max {
                    bandwidth.pop_front();
                }
                //? Set counters for auto scaling
                if net_auto && self.selected_iface == *iface {
                    // Linux does not count a direction that is slower than the other when they are synced (the
                    // other's speed is this collect's for upload, the last one's for download)
                    if self.linux && cfg.get_b("net_sync") && speed < net.stat[1 - dir].speed {
                        continue;
                    }
                    let (graph_max, count) = (self.graph_max[dir], &mut self.max_count[dir]);
                    if speed > graph_max {
                        count[0] += 1;
                        if count[1] > 0 {
                            count[1] -= 1;
                        }
                    } else if graph_max > 10 << 10 && speed < graph_max / 10 {
                        count[1] += 1;
                        if count[0] > 0 {
                            count[0] -= 1;
                        }
                    }
                }
            }
        }
        //? Clean up net map if needed
        if self.current_net.len() > self.interfaces.len() {
            let interfaces = &self.interfaces;
            self.current_net
                .retain(|name, _| interfaces.iter().any(|i| i == name));
        }
        self.timestamp = new_timestamp;
    }

    /// Pick the interface to show if none is or it is gone, and scale the graphs. False when there is nothing to show
    pub fn select(&mut self, cfg: &Config) -> bool {
        //? Return empty net_info struct if no interfaces was found
        if self.current_net.is_empty() {
            return false;
        }
        let net_auto = cfg.get_b("net_auto");
        //? Find an interface to display if selected isn't set or valid
        if self.selected_iface.is_empty() || !self.interfaces.contains(&self.selected_iface) {
            self.max_count = [[0; 2]; 2];
            self.redraw = true;
            if net_auto {
                self.rescale = true;
            }
            let config_iface = cfg.get_s("net_iface");
            if !config_iface.is_empty() && self.interfaces.iter().any(|i| i == config_iface) {
                self.selected_iface = config_iface.to_string();
            } else {
                //? Sort interfaces by total upload + download bytes
                // btop's std::sort is not stable: of interfaces with the same total, rtop takes the first listed
                let total = |iface: &String| {
                    self.current_net.get(iface).map_or(0, |n| {
                        n.stat[DOWNLOAD].total.wrapping_add(n.stat[UPLOAD].total)
                    })
                };
                // macOS btop tries "a connected interface" but leaves its loop after the first: it is the busiest in
                // any case. Linux btop takes the busiest connected one
                let connected =
                    |iface: &&String| self.current_net.get(*iface).is_some_and(|n| n.connected);
                let busiest = |list: &mut dyn Iterator<Item = &String>| {
                    // the first listed of equal totals
                    list.fold(None::<&String>, |best, i| match best {
                        Some(b) if total(b) >= total(i) => best,
                        _ => Some(i),
                    })
                    .cloned()
                };
                let up = self
                    .linux
                    .then(|| busiest(&mut self.interfaces.iter().filter(connected)));
                let Some(busiest) = up
                    .flatten()
                    .or_else(|| busiest(&mut self.interfaces.iter()))
                else {
                    return false;
                };
                self.selected_iface = busiest;
            }
        }
        if !self.current_net.contains_key(&self.selected_iface) {
            return false;
        }

        //? Calculate max scale for graphs if needed
        if net_auto {
            let net_sync = cfg.get_b("net_sync");
            let mut sync = false;
            let net = &self.current_net[&self.selected_iface];
            for dir in [DOWNLOAD, UPLOAD] {
                for sel in [0, 1] {
                    if self.rescale || self.max_count[dir][sel] >= 5 {
                        let bandwidth = &net.bandwidth[dir];
                        let avg_speed: i64 = if bandwidth.len() > 5 {
                            bandwidth.iter().rev().take(5).sum::<i64>() / 5
                        } else {
                            net.stat[dir].speed as i64
                        };
                        let factor = if sel == 0 { 1.3 } else { 3.0 };
                        self.graph_max[dir] = to_ulong(avg_speed as f64 * factor).max(10 << 10);
                        self.max_count[dir] = [0, 0];
                        self.redraw = true;
                        if net_sync {
                            sync = true;
                        }
                        break;
                    }
                }
                //? Sync download/upload graphs if enabled
                if sync {
                    let other = 1 - dir;
                    self.graph_max[other] = self.graph_max[dir];
                    self.max_count[other] = [0, 0];
                    break;
                }
            }
        }
        self.rescale = false;
        true
    }
}

#[cfg(target_os = "macos")]
mod sys {
    //! The readings of macOS: getifaddrs, and the counters of `sysctl(NET_RT_IFLIST2)`
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

    use super::{Family, NetCollector, Readings};

    const AF_INET: u8 = 2;
    const AF_INET6: u8 = 30;
    const IFF_RUNNING: c_uint = 0x40;
    const CTL_NET: c_int = 4;
    const PF_ROUTE: c_int = 17;
    const NET_RT_IFLIST2: c_int = 6;
    const RTM_IFINFO2: u8 = 18;
    /// `sizeof(struct if_msghdr2)`, and where its `ifm_data.ifi_ibytes` and `ifi_obytes` are
    const IF_MSGHDR2: usize = 160;
    const IBYTES: usize = 96;
    const OBYTES: usize = 104;
    const INET6_ADDRSTRLEN: usize = 46;

    #[repr(C)]
    struct IfAddrs {
        ifa_next: *mut IfAddrs,
        ifa_name: *const c_char,
        ifa_flags: c_uint,
        ifa_addr: *const SockAddr,
        ifa_netmask: *const SockAddr,
        ifa_dstaddr: *const SockAddr,
        ifa_data: *mut c_void,
    }

    #[repr(C)]
    struct SockAddr {
        sa_len: u8,
        sa_family: u8,
        sa_data: [u8; 14],
    }

    unsafe extern "C" {
        fn getifaddrs(ifap: *mut *mut IfAddrs) -> c_int;
        fn freeifaddrs(ifp: *mut IfAddrs);
        fn inet_ntop(af: c_int, src: *const c_void, dst: *mut c_char, size: u32) -> *const c_char;
        fn sysctl(
            name: *const c_int,
            namelen: c_uint,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }

    /// The buffers of the readings, kept between collects
    #[derive(Default)]
    pub struct Reader {
        buffer: Vec<u8>,
        /// Name, bytes in, bytes out of each interface in `NET_RT_IFLIST2`
        stats: Vec<([u8; 32], usize, [u64; 2])>,
    }

    impl Readings for Reader {
        /// The interfaces and their addresses into <net>, then the counters. False when getifaddrs fails
        fn read(&mut self, net: &mut NetCollector) -> bool {
            let mut list: *mut IfAddrs = std::ptr::null_mut();
            // SAFETY: on success getifaddrs hands over a list, which is walked while it lives and freed once.
            unsafe {
                if getifaddrs(&mut list) != 0 {
                    return false;
                }
                net.begin();
                let mut ip = [0 as c_char; INET6_ADDRSTRLEN];
                let mut ifa = list;
                while !ifa.is_null() {
                    let entry = &*ifa;
                    ifa = entry.ifa_next;
                    if entry.ifa_addr.is_null() {
                        continue;
                    }
                    let addr = &*entry.ifa_addr;
                    let name = CStr::from_ptr(entry.ifa_name).to_str().unwrap_or("");
                    let (family, offset) = match addr.sa_family {
                        AF_INET => (Family::Inet, 4),   // sockaddr_in.sin_addr
                        AF_INET6 => (Family::Inet6, 8), // sockaddr_in6.sin6_addr
                        _ => (Family::Other, 0),
                    };
                    let text = (family != Family::Other)
                        .then(|| {
                            let src = entry.ifa_addr.cast::<u8>().add(offset).cast();
                            let out = inet_ntop(
                                c_int::from(addr.sa_family),
                                src,
                                ip.as_mut_ptr(),
                                INET6_ADDRSTRLEN as u32,
                            );
                            (!out.is_null()).then(|| CStr::from_ptr(ip.as_ptr()))
                        })
                        .flatten()
                        .and_then(|t| t.to_str().ok());
                    net.add_address(name, entry.ifa_flags & IFF_RUNNING != 0, family, text);
                }
                freeifaddrs(list);
            }
            net.end();
            self.read_stats();
            true
        }

        /// btop's `ifstats[iface]`: the last entry of that name, or zeros
        fn ifstats(&mut self, iface: &str) -> [u64; 2] {
            self.stats
                .iter()
                .rev()
                .find(|(name, len, _)| &name[..*len] == iface.as_bytes())
                .map_or([0, 0], |s| s.2)
        }
    }

    impl Reader {
        /// `sysctl(NET_RT_IFLIST2)`: the byte counters of every interface
        fn read_stats(&mut self) {
            self.stats.clear();
            let mib = [CTL_NET, PF_ROUTE, 0, 0, NET_RT_IFLIST2, 0];
            let mut len = 0;
            // SAFETY: a size query, then a read of at most <len> bytes into a buffer of that size.
            unsafe {
                if sysctl(
                    mib.as_ptr(),
                    6,
                    std::ptr::null_mut(),
                    &mut len,
                    std::ptr::null_mut(),
                    0,
                ) < 0
                {
                    return;
                }
                self.buffer.resize(len, 0);
                if sysctl(
                    mib.as_ptr(),
                    6,
                    self.buffer.as_mut_ptr().cast(),
                    &mut len,
                    std::ptr::null_mut(),
                    0,
                ) < 0
                {
                    return;
                }
            }
            let buf = &self.buffer[..len.min(self.buffer.len())];
            let mut next = 0;
            while next + 4 <= buf.len() {
                let msglen = usize::from(u16::from_ne_bytes([buf[next], buf[next + 1]]));
                let msg = &buf[next..];
                if msglen == 0 {
                    break;
                }
                next += msglen;
                if msg[3] != RTM_IFINFO2 || msg.len() < IF_MSGHDR2 + 20 {
                    continue;
                }
                let u64_at =
                    |at: usize| u64::from_ne_bytes(msg[at..at + 8].try_into().unwrap_or([0; 8]));
                // the sockaddr_dl after the header: sdl_nlen at 5, sdl_data at 8
                let sdl = &msg[IF_MSGHDR2..];
                let nlen = usize::from(sdl[5]).min(31).min(sdl.len().saturating_sub(8));
                let mut name = [0u8; 32];
                name[..nlen].copy_from_slice(&sdl[8..8 + nlen]);
                // strncpy stops at a NUL
                let nlen = name[..nlen].iter().position(|&b| b == 0).unwrap_or(nlen);
                self.stats
                    .push((name, nlen, [u64_at(IBYTES), u64_at(OBYTES)]));
            }
        }
    }
}

#[cfg(target_os = "linux")]
use super::linux_net as sys;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod sys {
    //! No readings here: Linux's are in linux_net.rs
    use super::{NetCollector, Readings};

    #[derive(Default)]
    pub struct Reader {}
    impl Readings for Reader {
        fn read(&mut self, _: &mut NetCollector) -> bool {
            false
        }
        fn ifstats(&mut self, _: &str) -> [u64; 2] {
            [0, 0]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These tests are of the macOS collector, also where they run on Linux
    fn macos() -> NetCollector {
        NetCollector {
            linux: false,
            ..NetCollector::new()
        }
    }

    fn cfg(auto: bool, sync: bool, iface: &str) -> Config {
        let mut cfg = Config::new();
        cfg.set_b("net_auto", auto);
        cfg.set_b("net_sync", sync);
        cfg.set_s("net_iface", iface);
        cfg
    }

    #[test]
    fn counters_speed_total_and_rollover() {
        let mut s = NetStat::default();
        assert_eq!(update_stat(&mut s, 1000, 2000), 500);
        assert_eq!(update_stat(&mut s, 1999, 2000), 500); // 499.5 rounds up
        assert_eq!((s.total, s.top), (1999, 500));
        // the counter starts again from 0: what it had is kept in rollover
        assert_eq!(update_stat(&mut s, 100, 1000), 100);
        assert_eq!((s.rollover, s.total, s.last), (1999, 2099, 100));
        // the zero button's offset, and an offset past the total, which btop drops
        s.offset = 99;
        update_stat(&mut s, 100, 1000);
        assert_eq!(s.total, 2000);
        s.offset = 5000;
        update_stat(&mut s, 100, 1000);
        assert_eq!((s.offset, s.total), (0, 2099));
        // no time between two readings: 0 / 0 is 0 and more / 0 the largest speed on arm64; x86_64 has its own answers
        let (nothing, endless) = match cfg!(target_arch = "x86_64") {
            true => (1 << 63, 0),
            false => (0, u64::MAX),
        };
        assert_eq!(update_stat(&mut s, 100, 0), nothing);
        assert_eq!(update_stat(&mut s, 101, 0), endless);
    }

    fn add(n: &mut NetCollector, list: &[(&str, bool, Family, Option<&str>)]) {
        n.begin();
        for &(name, running, family, ip) in list {
            n.add_address(name, running, family, ip);
        }
        n.end();
    }

    #[test]
    fn interfaces_and_their_first_addresses() {
        let mut n = macos();
        use Family::*;
        add(
            &mut n,
            &[
                ("lo0", true, Other, None),
                ("lo0", false, Inet, Some("127.0.0.1")),
                ("en0", false, Other, None),
                ("en0", true, Inet6, Some("fe80::1")),
                ("en0", true, Inet6, Some("fe80::2")),
                ("en0", true, Inet, Some("192.168.1.2")),
                ("en0", true, Inet, Some("10.0.0.1")),
            ],
        );
        assert_eq!(n.interfaces, ["lo0", "en0"]);
        let en0 = &n.current_net["en0"];
        assert_eq!(
            (en0.ipv4.as_str(), en0.ipv6.as_str()),
            ("192.168.1.2", "fe80::1")
        );
        // connected is what the first entry of the interface says
        assert!(!en0.connected && n.current_net["lo0"].connected);
        // the next list starts afresh, and a gone interface leaves at add_stats
        add(&mut n, &[("en0", true, Inet, Some("10.0.0.9"))]);
        assert_eq!(n.interfaces, ["en0"]);
        assert_eq!(n.current_net["en0"].ipv4, "10.0.0.9");
        assert!(n.current_net["en0"].ipv6.is_empty());
        n.add_stats(&cfg(true, false, ""), 10, 1000, |_| [0, 0]);
        assert!(!n.current_net.contains_key("lo0"));
    }

    fn with_totals(totals: &[(&str, u64)]) -> NetCollector {
        let mut n = macos();
        n.begin();
        for (name, total) in totals {
            n.add_address(name, true, Family::Other, None);
            n.current_net.get_mut(*name).unwrap().stat[DOWNLOAD].total = *total;
        }
        n.end();
        n
    }

    #[test]
    fn the_busiest_interface_or_the_configured_one() {
        let mut n = with_totals(&[("lo0", 10), ("en0", 500), ("utun3", 70)]);
        assert!(n.select(&cfg(true, true, "")));
        assert_eq!(n.selected_iface, "en0");
        assert!(n.redraw && !n.rescale);
        // a configured interface that exists wins; one that does not is ignored
        let mut n = with_totals(&[("lo0", 10), ("en0", 500), ("utun3", 70)]);
        assert!(n.select(&cfg(true, true, "utun3")));
        assert_eq!(n.selected_iface, "utun3");
        let mut n = with_totals(&[("lo0", 10), ("en0", 500)]);
        assert!(n.select(&cfg(true, true, "en9")));
        assert_eq!(n.selected_iface, "en0");
        // ties: the first listed
        let mut n = with_totals(&[("a", 5), ("b", 9), ("c", 9)]);
        n.select(&cfg(true, true, ""));
        assert_eq!(n.selected_iface, "b");
        // the selection stays while the interface is there
        n.current_net.get_mut("c").unwrap().stat[UPLOAD].total = 100;
        n.redraw = false;
        n.select(&cfg(true, true, ""));
        assert_eq!(n.selected_iface, "b");
        assert!(!n.redraw);
        // nothing at all
        assert!(!macos().select(&cfg(true, true, "")));
    }

    fn speeds(n: &mut NetCollector, dir: usize, values: &[i64]) {
        let net = n.current_net.get_mut("en0").unwrap();
        for &v in values {
            net.bandwidth[dir].push_back(v);
            net.stat[dir].speed = v as u64;
        }
    }

    #[test]
    fn auto_scaling() {
        // the first scale: the last speed (5 values or fewer) times 1.3, at least 10 KiB; sync copies download's
        let mut n = with_totals(&[("en0", 1)]);
        speeds(&mut n, DOWNLOAD, &[100_000]);
        speeds(&mut n, UPLOAD, &[900_000]);
        n.select(&cfg(true, true, ""));
        assert_eq!(n.graph_max, [130_000, 130_000]);
        // without sync each has its own; the 10 KiB floor
        let mut n = with_totals(&[("en0", 1)]);
        speeds(&mut n, DOWNLOAD, &[10]);
        speeds(&mut n, UPLOAD, &[900_000]);
        n.select(&cfg(true, false, ""));
        assert_eq!(n.graph_max, [10 << 10, 1_170_000]);
        // more than 5 values: the average of the last 5. Five counts down (sel 1): times 3
        speeds(&mut n, UPLOAD, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        n.max_count[UPLOAD] = [0, 5];
        n.redraw = false;
        n.select(&cfg(true, false, ""));
        assert_eq!(n.graph_max[UPLOAD], 10 << 10); // (6+7+8+9+10)/5 * 3 = 24, under the floor
        assert!(n.redraw && n.max_count[UPLOAD] == [0, 0]);
        n.max_count[DOWNLOAD] = [5, 0];
        speeds(&mut n, DOWNLOAD, &[50_000; 6]);
        n.select(&cfg(true, false, ""));
        assert_eq!(n.graph_max[DOWNLOAD], 65_000);
        // sync from upload when only upload rescales
        n.max_count[UPLOAD] = [5, 0];
        speeds(&mut n, UPLOAD, &[200_000; 6]);
        n.select(&cfg(true, true, ""));
        assert_eq!(n.graph_max, [260_000, 260_000]);
    }

    #[test]
    fn auto_scaling_counts() {
        let mut n = with_totals(&[("en0", 1)]);
        n.selected_iface = "en0".into();
        n.graph_max = [100 << 10, 100 << 10];
        let cfg = cfg(true, false, "en0");
        // faster than the scale counts up; under a tenth of it counts down; each undoes one of the other
        let mut val = 0;
        let mut step = |n: &mut NetCollector, bytes: u64, ms: u64| {
            val += bytes;
            n.add_stats(&cfg, 10, n.timestamp + ms, |_| [val, 0]);
        };
        n.timestamp = 1000;
        step(&mut n, 0, 1000);
        step(&mut n, 300 << 10, 1000);
        assert_eq!(n.max_count[DOWNLOAD], [1, 0]);
        step(&mut n, 1 << 10, 1000);
        step(&mut n, 1 << 10, 1000);
        assert_eq!(n.max_count[DOWNLOAD], [0, 2]);
        // the upload counter stood still at 0: under a tenth too
        assert_eq!(n.max_count[UPLOAD], [0, 4]);
    }

    /// The readings of one step of a tests/golden/memnet.tsv row
    #[derive(Default)]
    struct Script {
        fail: bool,
        /// name, flags, family, address
        ents: Vec<(String, u32, i32, String)>,
        ifstat: Vec<(String, [u64; 2])>,
    }

    impl Readings for Script {
        fn read(&mut self, net: &mut NetCollector) -> bool {
            if self.fail {
                return false;
            }
            net.begin();
            for (name, flags, family, ip) in &self.ents {
                let family = match family {
                    0 => continue, // no address: btop skips the entry
                    2 => Family::Inet,
                    30 => Family::Inet6,
                    _ => Family::Other,
                };
                let ip = (family != Family::Other).then_some(ip.as_str());
                net.add_address(name, flags & 0x40 != 0, family, ip);
            }
            net.end();
            true
        }
        fn ifstats(&mut self, iface: &str) -> [u64; 2] {
            self.ifstat
                .iter()
                .rev()
                .find(|(n, _)| n == iface)
                .map_or([0, 0], |s| s.1)
        }
    }

    fn join(values: impl IntoIterator<Item = impl ToString>) -> String {
        values
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn show(n: &NetCollector) -> String {
        let mut out = format!(
            "{} {} {} [{}] {} {} {}",
            i32::from(n.redraw),
            i32::from(n.rescale),
            n.errors,
            n.selected_iface,
            join(n.graph_max),
            join(n.max_count.iter().flatten()),
            n.interfaces.join(",")
        );
        if n.show_empty {
            return out + " empty";
        }
        let net = n.info();
        out += &format!(
            " [{}] [{}] {}",
            net.ipv4,
            net.ipv6,
            i32::from(net.connected)
        );
        for dir in [DOWNLOAD, UPLOAD] {
            let st = &net.stat[dir];
            out += &format!(
                " {}={}>{}",
                DIRS[dir],
                join(&net.bandwidth[dir]),
                join([st.speed, st.top, st.total, st.last, st.offset, st.rollover])
            );
        }
        out
    }

    /// Every net row of tests/golden/memnet.tsv is what btop v1.4.8's own Net::collect made of its readings
    /// (tools/golden/memnet_probe.cpp)
    #[test]
    fn matches_btops_own_collector() {
        if cfg!(target_arch = "x86_64") {
            return; // recorded on ARM: a speed above 2^64 is another number here, see NET in linux_memnet_tests.rs
        }
        let (mut rows, mut keys, mut wrong) = (0, 0, Vec::new());
        for line in include_str!("../../tests/golden/memnet.tsv").lines() {
            let row: Vec<&str> = line.split('\t').collect();
            if row[0] != "net" {
                continue;
            }
            let flags: Vec<&str> = row[1].split(' ').collect();
            let mut cfg = cfg(flags[0] == "1", flags[1] == "1", row[2]);
            let width: i32 = flags[2].parse().unwrap();
            let mut n = macos();
            let mut script = Script::default();
            for (k, (step, expected)) in row[3].split('|').zip(row[4].split('|')).enumerate() {
                let part: Vec<&str> = step.split('#').collect();
                let items = |t: &str| -> Vec<Vec<String>> {
                    t.split(';')
                        .filter(|i| !i.is_empty())
                        .map(|i| i.split('>').map(str::to_string).collect())
                        .collect()
                };
                // A key, and the collect it asks for on the readings of the step before
                if part[0] == "K" {
                    keys += 1;
                    let no_update = n.process(part[1], &mut cfg).expect("a key of the box");
                    n.redraw = false;
                    n.collect_from(
                        &cfg,
                        width,
                        no_update,
                        part[2].parse().unwrap(),
                        &mut script,
                    );
                    let got = show(&n);
                    if got != expected {
                        wrong.push(format!(
                            "row {rows} step {k}: key {}\n  btop {expected}\n  rtop {got}",
                            part[1]
                        ));
                    }
                    continue;
                }
                script = Script {
                    fail: part[0] == "F",
                    ents: items(part[1])
                        .into_iter()
                        .map(|e| {
                            (
                                e[0].clone(),
                                e[1].parse().unwrap(),
                                e[2].parse().unwrap(),
                                e[3].clone(),
                            )
                        })
                        .collect(),
                    ifstat: items(part[2])
                        .into_iter()
                        .map(|e| (e[0].clone(), [e[1].parse().unwrap(), e[2].parse().unwrap()]))
                        .collect(),
                };
                if let Some((iface, offset)) = part[3].split_once('>') {
                    n.current_net.get_mut(iface).unwrap().stat[DOWNLOAD].offset =
                        offset.parse().unwrap();
                }
                n.redraw = false;
                n.collect_from(&cfg, width, false, part[4].parse().unwrap(), &mut script);
                let got = show(&n);
                if got != expected {
                    wrong.push(format!(
                        "row {rows} step {k}: {}\n  btop {expected}\n  rtop {got}",
                        row[1..3].join(" ")
                    ));
                }
            }
            rows += 1;
        }
        assert!(rows >= 120, "only {rows} golden rows");
        assert!(keys >= 500, "only {keys} keys");
        assert!(
            wrong.is_empty(),
            "{} steps differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(4)].join("\n")
        );
    }
}
