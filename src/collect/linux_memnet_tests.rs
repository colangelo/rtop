// rtop, Apache-2.0; original, not ported.

//! The Linux mem and net collectors against btop's own: every row of tests/golden/memnet_linux.tsv holds a made-up
//! machine, step by step, and what btop v1.4.8's Linux Mem::collect or Net::collect made of it
//! (tools/golden/memnet_linux_probe.cpp). Each step's files are written below a root of the test's own.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use super::State;
use crate::collect::linux_net::Sysfs;
use crate::collect::mem::{DiskStats, MemCollector};
use crate::collect::net::{Family, NetCollector, Readings};
use crate::config::Config;

const GOLDEN: &str = include_str!("../../tests/golden/memnet_linux.tsv");
/// The net rows as btop's x86-64 code answers them: a speed above 2^64, from a counter that wraps, is 0 there
#[cfg(target_arch = "x86_64")]
const NET: &str = include_str!("../../tests/golden/net_linux_x86.tsv");
#[cfg(not(target_arch = "x86_64"))]
const NET: &str = GOLDEN;

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("rtop-memnet-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn put(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Replace everything below the root with a step's files; returns its readings (the names that start with ?)
    fn world(&self, step: &str) -> HashMap<String, String> {
        let _ = std::fs::remove_dir_all(&self.0);
        std::fs::create_dir_all(&self.0).unwrap();
        let mut readings = HashMap::new();
        for item in step.split('\u{a6}') {
            let mut part = item.splitn(3, '\u{bb}');
            let (name, time, text) = (
                part.next().unwrap(),
                part.next().unwrap(),
                unescape(part.next().unwrap()),
            );
            if let Some(name) = name.strip_prefix('?') {
                readings.insert(name.to_string(), text);
                continue;
            }
            let path = self.put(name, &text);
            let time: u64 = time.parse().unwrap();
            if time != 0 {
                std::fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(UNIX_EPOCH + Duration::from_secs(time))
                    .unwrap();
            }
        }
        readings
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                other => other.unwrap_or('\\'),
            },
            c => c,
        });
    }
    out
}

fn join(values: impl IntoIterator<Item = impl ToString>) -> String {
    values
        .into_iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// The statvfs answers of the step under way, with each kind of free blocks, for the collector's threads
type Table = HashMap<String, [Option<DiskStats>; 2]>;
static TABLE: Mutex<Option<Table>> = Mutex::new(None);

fn read_table(mountpoint: &str, kind: usize) -> Option<DiskStats> {
    TABLE.lock().unwrap().as_ref()?.get(mountpoint)?[kind]
}
fn avail(mountpoint: &str) -> Option<DiskStats> {
    read_table(mountpoint, 0)
}
fn free(mountpoint: &str) -> Option<DiskStats> {
    read_table(mountpoint, 1)
}

fn show_mem(c: &MemCollector) -> String {
    let m = &c.mem;
    let mut out = format!(
        "{} {} {} {} ",
        i32::from(c.has_swap),
        c.disk_ios,
        i32::from(c.redraw),
        c.total_mem
    );
    for name in [
        "used",
        "available",
        "cached",
        "free",
        "swap_total",
        "swap_used",
        "swap_free",
    ] {
        out += &format!("{name}:{};", m.stats[name]);
    }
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
    let sorted: BTreeMap<_, _> = m.disks.iter().collect();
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

#[test]
fn mem_matches_btops_own_collector() {
    let (mut rows, mut steps, mut wrong) = (0, 0, Vec::new());
    for line in GOLDEN.lines() {
        let row: Vec<&str> = line.split('\t').collect();
        if row[0] != "mem" {
            continue;
        }
        let flags: Vec<i32> = row[1].split(' ').map(|v| v.parse().unwrap()).collect();
        let mut cfg = Config::new();
        for (key, flag) in [
            "show_swap",
            "swap_disk",
            "show_disks",
            "zfs_arc_cached",
            "use_fstab",
            "only_physical",
        ]
        .iter()
        .zip(&flags)
        {
            cfg.set_b(key, *flag == 1);
        }
        cfg.set_s("disks_filter", row[2]);
        let root = Root::new();
        let mut c = MemCollector::empty(0, 4096);
        c.linux = State::with_root(root.0.clone());
        for (n, (step, expected)) in row[3]
            .split('\u{2016}')
            .zip(row[4].split('\u{2016}'))
            .enumerate()
        {
            let readings = root.world(step);
            // every step has files of its own, and the kernel's stay the same
            c.linux.meminfo = Default::default();
            let table = readings["vfs"]
                .split(';')
                .map(|v| {
                    let part: Vec<&str> = v.split('>').collect();
                    let nums: Vec<u64> = part[2].split(',').map(|v| v.parse().unwrap()).collect();
                    // blocks, bfree, bavail, frsize
                    let stats = |free| {
                        (part[1] == "1").then(|| DiskStats::from_statvfs(nums[0], free, nums[3]))
                    };
                    (part[0].to_string(), [stats(nums[2]), stats(nums[1])])
                })
                .collect();
            *TABLE.lock().unwrap() = Some(table);
            let set: Vec<&str> = readings["set"].split(' ').collect();
            cfg.set_b("zfs_hide_datasets", set[0] == "1");
            cfg.set_b("disk_free_priv", set[1] == "1");
            c.redraw = false;
            c.collect_linux(&cfg, flags[6], false, [avail, free]);
            c.wait_disk_stats();
            let (got, expected) = (show_mem(&c), unescape(expected));
            steps += 1;
            if got != expected {
                wrong.push(format!(
                    "row {rows} step {n}: {} {:?}\n  btop {expected}\n  rtop {got}",
                    row[1], row[2]
                ));
            }
        }
        rows += 1;
    }
    assert!(rows >= 40, "only {rows} golden rows");
    assert!(
        wrong.is_empty(),
        "{} of {steps} steps differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(3)].join("\n")
    );
}

/// The readings of one step of a net row
struct Script<'a> {
    fail: bool,
    ents: &'a str,
    sysfs: Sysfs,
}

impl Readings for Script<'_> {
    fn read(&mut self, net: &mut NetCollector) -> bool {
        if self.fail {
            return false;
        }
        net.begin();
        for entry in self.ents.split(';').filter(|e| !e.is_empty()) {
            let part: Vec<&str> = entry.split('>').collect();
            let family = match part[2] {
                "0" => continue, // no address at all: btop skips the entry
                "4" => Family::Inet,
                "6" => Family::Inet6,
                _ => Family::Other,
            };
            let running = part[1].parse::<u32>().unwrap() & 0x40 != 0;
            let ip = (family != Family::Other).then_some(part[3]);
            net.add_address(part[0], running, family, ip);
        }
        net.end();
        self.sysfs.hardware_addresses(net);
        true
    }
    fn ifstats(&mut self, iface: &str) -> [u64; 2] {
        self.sysfs.counters(iface)
    }
}

fn show_net(n: &NetCollector) -> String {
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
    for (dir, name) in ["download", "upload"].iter().enumerate() {
        let s = &net.stat[dir];
        out += &format!(
            " {name}={}>{}",
            join(&net.bandwidth[dir]),
            join([s.speed, s.top, s.total, s.last, s.offset, s.rollover])
        );
    }
    out
}

#[test]
fn net_matches_btops_own_collector() {
    let (mut rows, mut steps, mut wrong) = (0, 0, Vec::new());
    for line in NET.lines() {
        let row: Vec<&str> = line.split('\t').collect();
        if row[0] != "net" {
            continue;
        }
        let flags: Vec<&str> = row[1].split(' ').collect();
        let mut cfg = Config::new();
        cfg.set_b("net_auto", flags[0] == "1");
        cfg.set_b("net_sync", flags[1] == "1");
        cfg.set_s("net_iface", row[2]);
        let width: i32 = flags[2].parse().unwrap();
        let root = Root::new();
        let mut n = NetCollector::new();
        n.linux = true;
        for (k, (step, expected)) in row[3]
            .split('\u{2016}')
            .zip(row[4].split('\u{2016}'))
            .enumerate()
        {
            let readings = root.world(step);
            if let Some((iface, offset)) = readings["zero"].split_once('>') {
                n.current_net.get_mut(iface).unwrap().stat[0].offset = offset.parse().unwrap();
            }
            let mut script = Script {
                fail: readings["fail"] == "1",
                ents: &readings["ifs"],
                sysfs: Sysfs::below(root.0.clone()),
            };
            n.redraw = false;
            // btop's timestamp stays where a collect fails
            let time = readings["time"].parse().unwrap();
            n.collect_from(&cfg, width, false, time, &mut script);
            let (got, expected) = (show_net(&n), unescape(expected));
            steps += 1;
            if got != expected {
                wrong.push(format!(
                    "row {rows} step {k}: {} {:?}\n  btop {expected}\n  rtop {got}",
                    row[1], row[2]
                ));
            }
        }
        rows += 1;
    }
    assert!(rows >= 40, "only {rows} golden rows");
    assert!(
        wrong.is_empty(),
        "{} of {steps} steps differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(3)].join("\n")
    );
}

static HOLD: AtomicBool = AtomicBool::new(true);

fn hanging(mountpoint: &str) -> Option<DiskStats> {
    while mountpoint == "/mnt/hung" && HOLD.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
    }
    Some(DiskStats::from_statvfs(1000, 250, 4096))
}

/// A mount whose statvfs never returns holds back only its own disk; on Linux it shows zeros until then
#[test]
fn a_hung_mount_holds_back_only_its_own_disk() {
    let root = Root::new();
    root.put("proc/meminfo", "MemTotal: 1000 kB\nMemFree: 10 kB\n");
    root.put(
        "etc/mtab",
        "/dev/fake1 / ext4 rw 0 0\nserver:/x /mnt/hung nfs rw 0 0\n",
    );
    let mut cfg = Config::new();
    cfg.set_b("show_disks", true);
    cfg.set_b("use_fstab", false);
    cfg.set_b("only_physical", false);
    cfg.set_b("swap_disk", false);
    let mut c = MemCollector::empty(0, 4096);
    c.linux = State::with_root(root.0.clone());
    let step = |c: &mut MemCollector| {
        c.collect_linux(&cfg, 20, false, [hanging, hanging]);
        let start = std::time::Instant::now();
        while c.workers.iter_mut().any(|(m, w)| {
            w.poll();
            m != "/mnt/hung" && w.reading == super::Reading::Asked
        }) {
            assert!(start.elapsed().as_secs() < 10, "readings did not come");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    step(&mut c);
    step(&mut c);
    let total = |c: &MemCollector, m: &str| c.mem.disks[m].total;
    assert_eq!((total(&c, "/"), total(&c, "/mnt/hung")), (4_096_000, 0));
    HOLD.store(false, Ordering::SeqCst);
    c.wait_disk_stats();
    step(&mut c);
    assert_eq!(total(&c, "/mnt/hung"), 4_096_000);
}

/// Nothing stays of an unmounted disk but the reading that btop's future keeps, which shows when it is mounted again
#[test]
fn a_gone_disk_leaves_only_its_reading() {
    let root = Root::new();
    let (one, two) = (
        "/dev/fake1 / ext4 rw 0 0\n",
        "/dev/fake2 /mnt/usb ext4 rw 0 0\n",
    );
    root.put("proc/meminfo", "MemTotal: 1000 kB\nMemFree: 10 kB\n");
    let mut cfg = Config::new();
    cfg.set_b("show_disks", true);
    cfg.set_b("use_fstab", false);
    cfg.set_b("only_physical", false);
    cfg.set_b("swap_disk", false);
    let mut c = MemCollector::empty(0, 4096);
    c.linux = State::with_root(root.0.clone());
    let read: super::Statvfs = |_| Some(DiskStats::from_statvfs(1000, 250, 4096));
    let mut step = |mounts: String| {
        root.put("etc/mtab", &mounts);
        c.collect_linux(&cfg, 20, false, [read, read]);
        c.wait_disk_stats();
        let total = c.mem.disks.get("/mnt/usb").map(|disk| disk.total);
        let kept = c.workers.get("/mnt/usb").map(|worker| worker.reading);
        (total, kept)
    };
    let reading = Some(super::Reading::Done(read("")));
    assert_eq!(step(format!("{one}{two}")), (Some(0), reading));
    assert_eq!(step(one.to_string()), (None, reading));
    assert_eq!(step(format!("{one}{two}")), (Some(4_096_000), reading));
}

/// A device given by a link shows as what it points to, and takes that name's IO counters
#[test]
fn a_linked_device_is_followed() {
    let root = Root::new();
    let target = root.put("dev/fkdm-7", "");
    let link = root.0.join("dev/mapper-root");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    root.put("proc/meminfo", "MemTotal: 1000 kB\n");
    root.put("etc/mtab", &format!("{} / ext4 rw 0 0\n", link.display()));
    root.put("sys/block/fkdm-7/stat", "1 0 8 0 1 0 16 0 0 5\n");
    let mut cfg = Config::new();
    cfg.set_b("show_disks", true);
    cfg.set_b("use_fstab", false);
    cfg.set_b("only_physical", false);
    let mut c = MemCollector::empty(0, 4096);
    c.linux = State::with_root(root.0.clone());
    c.collect_linux(&cfg, 20, false, [avail, free]);
    assert!(c.mem.disks["/"].dev.ends_with("dev/fkdm-7"));
    assert_eq!(c.disk_ios, 1);
}

#[test]
fn a_missing_meminfo_keeps_what_was_shown() {
    let root = Root::new();
    let mut c = MemCollector::empty(0, 4096);
    c.linux = State::with_root(root.0.clone());
    c.collect_linux(&Config::new(), 20, false, [avail, free]);
    assert!(c.mem.percent["used"].is_empty());
    assert!(c.linux.meminfo().is_none());
}

#[test]
fn open_counters_stay_with_the_interface_and_not_with_its_name() {
    let root = Root::new();
    let dir = root.0.join("sys/class/net/eth0/statistics");
    std::fs::create_dir_all(&dir).unwrap();
    // another file under the same name, as a new interface has it
    let file = |rx: &str| {
        std::fs::write(dir.join("new"), rx).unwrap();
        std::fs::rename(dir.join("new"), dir.join("rx_bytes")).unwrap();
    };
    let mut sysfs = Sysfs::below(root.0.clone());
    let mut list = |index: Option<i32>| {
        if let Some(index) = index {
            sysfs.listed("eth0", index);
        }
        sysfs.close_gone();
        sysfs.counters("eth0")[0]
    };
    file("5\n");
    assert_eq!(list(Some(2)), 5);
    file("70\n");
    assert_eq!(list(Some(2)), 5, "the file stayed open");
    assert_eq!(list(Some(3)), 70, "eth0 is another interface now");
    file("900\n");
    assert_eq!(list(None), 900, "a name that the list has not is read anew");
}
