// Port of the readings of the Net namespace of linux/btop_collect.cpp (btop v1.4.8); what btop makes of them is in
// net.rs, shared with macOS.
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The network readings of Linux: getifaddrs, and the counters and addresses of /sys/class/net, read below `root`. It
//! is built on macOS for the tests only, without getifaddrs.

use std::collections::HashMap;
use std::path::PathBuf;

use super::linux_files::{Kept, read};
use super::net::NetCollector;

/// The files of an interface that btop reads
const FILES: [&str; 3] = ["address", "statistics/rx_bytes", "statistics/tx_bytes"];
/// Interfaces whose files stay open at most. The processes' may take half of what the system lets a program open, often 512
const MOST_KEPT: usize = 32;

/// `std::stoull`, 0 where it throws: blanks, a sign (a minus wraps), digits
fn stoull(text: &str) -> u64 {
    let text = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let value = text[..end].parse::<u64>().unwrap_or(0);
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

/// The open files of an interface. They stay with it when it gets another name, so they count for this number only
#[derive(Default)]
struct Iface {
    index: i32,
    files: [Kept; FILES.len()],
    /// It was in the last list of interfaces
    listed: bool,
}

/// The part of btop's collect that reads /sys/class/net
pub struct Sysfs {
    pub root: PathBuf,
    ifaces: HashMap<String, Iface>,
    text: Vec<u8>,
}

impl Default for Sysfs {
    fn default() -> Self {
        Self::below("/".into())
    }
}

impl Sysfs {
    pub fn below(root: PathBuf) -> Self {
        Self {
            root,
            ifaces: HashMap::new(),
            text: Vec::new(),
        }
    }

    /// The list of interfaces has <name>, which is the kernel's number <index>
    pub fn listed(&mut self, name: &str, index: i32) {
        if let Some(iface) = self.ifaces.get_mut(name) {
            if iface.index != index {
                *iface = Iface::default();
            }
            (iface.index, iface.listed) = (index, true);
        } else if self.ifaces.len() < MOST_KEPT {
            let iface = Iface {
                index,
                listed: true,
                ..Default::default()
            };
            self.ifaces.insert(name.into(), iface);
        }
    }

    /// The list is at its end: close the files of those that it had not
    pub fn close_gone(&mut self) {
        self.ifaces
            .retain(|_, iface| std::mem::take(&mut iface.listed));
    }

    /// btop's `Tools::readfile` of one of `FILES`: the lines of a file joined, or <fallback> for a file that is missing or
    /// empty
    fn readfile(&mut self, iface: &str, file: usize, fallback: &str) -> String {
        let name = FILES[file];
        let path = self.root.join(format!("sys/class/net/{iface}/{name}"));
        let opened = match self.ifaces.get_mut(iface) {
            Some(iface) => iface.files[file].read(&path, &mut self.text),
            None => read(&path, &mut self.text),
        };
        self.text.retain(|&b| b != b'\n');
        if opened.is_none() || self.text.is_empty() {
            fallback.into()
        } else {
            String::from_utf8_lossy(&self.text).into_owned()
        }
    }

    /// An interface without an IPv4 and an IPv6 address shows its hardware address in the IPv4 address's place
    pub fn hardware_addresses(&mut self, net: &mut NetCollector) {
        for iface in &net.interfaces {
            if let Some(info) = net.current_net.get_mut(iface)
                && info.ipv4.is_empty()
                && info.ipv6.is_empty()
            {
                info.ipv4 = self.readfile(iface, 0, "");
            }
        }
    }

    /// Bytes received and sent
    pub fn counters(&mut self, iface: &str) -> [u64; 2] {
        [1, 2].map(|file| stoull(&self.readfile(iface, file, "0")))
    }
}

#[cfg(target_os = "linux")]
pub use system::Reader;

#[cfg(target_os = "linux")]
mod system {
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
    use std::mem::MaybeUninit;

    use super::super::net::{Family, NetCollector, Readings};
    use super::Sysfs;

    const AF_INET: u16 = 2;
    const AF_INET6: u16 = 10;
    const AF_PACKET: u16 = 17;
    const IFF_RUNNING: c_uint = 0x40;
    const INET6_ADDRSTRLEN: usize = 46;

    #[repr(C)]
    struct IfAddrs {
        ifa_next: *mut IfAddrs,
        ifa_name: *const c_char,
        ifa_flags: c_uint,
        ifa_addr: *const SockAddr,
        ifa_netmask: *const SockAddr,
        ifa_ifu: *const SockAddr,
        ifa_data: *mut c_void,
    }

    #[repr(C)]
    struct SockAddr {
        sa_family: u16,
        sa_data: [u8; 14],
    }

    unsafe extern "C" {
        fn getifaddrs(ifap: *mut *mut IfAddrs) -> c_int;
        fn freeifaddrs(ifp: *mut IfAddrs);
        fn inet_ntop(af: c_int, src: *const c_void, dst: *mut c_char, size: u32) -> *const c_char;
    }

    #[derive(Default)]
    pub struct Reader {
        sysfs: Sysfs,
    }

    impl Readings for Reader {
        fn read(&mut self, net: &mut NetCollector) -> bool {
            let mut list = MaybeUninit::<*mut IfAddrs>::uninit();
            // SAFETY: on success getifaddrs has written a list, which is walked while it lives and freed once; an
            // address of family AF_INET, AF_INET6 or AF_PACKET is a sockaddr_in, _in6 or _ll, long enough for its offset.
            unsafe {
                if getifaddrs(list.as_mut_ptr()) != 0 {
                    return false;
                }
                let list = list.assume_init();
                net.begin();
                let mut ip = [0 as c_char; INET6_ADDRSTRLEN];
                let mut ifa = list;
                while let Some(entry) = ifa.as_ref() {
                    ifa = entry.ifa_next;
                    if entry.ifa_addr.is_null() {
                        continue;
                    }
                    let family_number = (*entry.ifa_addr).sa_family;
                    let name = CStr::from_ptr(entry.ifa_name).to_str().unwrap_or("");
                    if family_number == AF_PACKET {
                        // sockaddr_ll.sll_ifindex
                        let index = entry.ifa_addr.cast::<u8>().add(4).cast::<i32>();
                        self.sysfs.listed(name, index.read_unaligned());
                    }
                    let (family, offset) = match family_number {
                        AF_INET => (Family::Inet, 4),   // sockaddr_in.sin_addr
                        AF_INET6 => (Family::Inet6, 8), // sockaddr_in6.sin6_addr
                        _ => (Family::Other, 0),        // AF_PACKET: every interface has one
                    };
                    let text = (family != Family::Other)
                        .then(|| {
                            let src = entry.ifa_addr.cast::<u8>().add(offset).cast();
                            let out = inet_ntop(
                                c_int::from(family_number),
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
            self.sysfs.close_gone();
            self.sysfs.hardware_addresses(net);
            true
        }

        fn ifstats(&mut self, iface: &str) -> [u64; 2] {
            self.sysfs.counters(iface)
        }
    }
}
