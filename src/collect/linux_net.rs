// Port of the readings of the Net namespace of linux/btop_collect.cpp (btop v1.4.8); what btop makes of them is in
// net.rs, shared with macOS.
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The network readings of Linux: getifaddrs, and the counters and addresses of /sys/class/net, read below `root`. It
//! is built on macOS for the tests only, without getifaddrs.

use std::path::PathBuf;

use super::net::NetCollector;

/// btop's `Tools::readfile`: the lines of a file joined, or <fallback> for a file that is missing or empty
fn readfile(path: &std::path::Path, fallback: &str) -> String {
    let mut bytes = std::fs::read(path).unwrap_or_default();
    bytes.retain(|&b| b != b'\n');
    if bytes.is_empty() {
        fallback.into()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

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

/// The part of btop's collect that reads /sys/class/net
pub struct Sysfs {
    pub root: PathBuf,
}

impl Default for Sysfs {
    fn default() -> Self {
        Self { root: "/".into() }
    }
}

impl Sysfs {
    fn path(&self, iface: &str, file: &str) -> PathBuf {
        self.root.join(format!("sys/class/net/{iface}/{file}"))
    }

    /// An interface without an IPv4 and an IPv6 address shows its hardware address in the IPv4 address's place
    pub fn hardware_addresses(&self, net: &mut NetCollector) {
        for iface in &net.interfaces {
            if let Some(info) = net.current_net.get_mut(iface)
                && info.ipv4.is_empty()
                && info.ipv6.is_empty()
            {
                info.ipv4 = readfile(&self.path(iface, "address"), "");
            }
        }
    }

    /// Bytes received and sent
    pub fn counters(&self, iface: &str) -> [u64; 2] {
        ["statistics/rx_bytes", "statistics/tx_bytes"]
            .map(|file| stoull(&readfile(&self.path(iface, file), "0")))
    }
}

#[cfg(target_os = "linux")]
pub use system::Reader;

#[cfg(target_os = "linux")]
mod system {
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

    use super::super::net::{Family, NetCollector, Readings};
    use super::Sysfs;

    const AF_INET: u16 = 2;
    const AF_INET6: u16 = 10;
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
            let mut list: *mut IfAddrs = std::ptr::null_mut();
            // SAFETY: on success getifaddrs hands over a list, which is walked while it lives and freed once; an
            // address of family AF_INET or AF_INET6 is a sockaddr_in or sockaddr_in6, long enough for its offset.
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
                    let family_number = (*entry.ifa_addr).sa_family;
                    let name = CStr::from_ptr(entry.ifa_name).to_str().unwrap_or("");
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
            self.sysfs.hardware_addresses(net);
            true
        }

        fn ifstats(&self, iface: &str) -> [u64; 2] {
            self.sysfs.counters(iface)
        }
    }
}
