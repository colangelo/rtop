// rtop, Apache-2.0; original, not ported.

//! What the fuzz targets do with their bytes. Each takes one kind of input that comes from outside: a config file, a theme, what
//! a terminal sends, the filter's pattern, and the files of /proc and /sys that the Linux collectors read. What was read is
//! drawn too, as that is where a strange value does its harm.
//!
//! A machine is made of steps, one for each update, and a step of files: STEP and FILE stand between them, NAME between a
//! file's name and its text. The files lie in a folder of this process in memory; nothing here reads the real /proc.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use crate::collect::linux_mem::State;
use crate::collect::linux_net::Sysfs;
use crate::collect::linux_proc::Source;
use crate::collect::mem::{DiskStats, MemCollector};
use crate::collect::net::{Family, NetCollector, Readings};
use crate::collect::proc::Replayed;
use crate::collect::replay::{Collectors, Replay};
use crate::collect::{CpuCollector, GpuCollector, ProcCollector};
use crate::config::Config;
use crate::draw::Draw;
use crate::ending::End;
use crate::input::Input;
use crate::menu::Menu;
use crate::regex::{Grammar, Regex};
use crate::runner::Runner;
use crate::shared::Shared;
use crate::theme::Theme;
use crate::tools::{Term, from_bytes};
use crate::{App, RELOAD_CONF, RESIZED};

const FILE: u8 = 0x1c;
const NAME: u8 = 0x1d;
const STEP: u8 = 0x1e;

/// Two updates of a machine with everything there is: sensors, a battery, gpus, disks and processes. As it is a replay, no key
/// signals a real process
const MACHINE: &str = include_str!("machine.jsonl");

/// A folder in memory, for the files that rtop opens by their path
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let memory = PathBuf::from("/dev/shm");
        let base = if memory.is_dir() {
            memory
        } else {
            std::env::temp_dir()
        };
        let folder = Self(base.join(format!("rtop-fuzz-{}", std::process::id())));
        folder.clear();
        folder
    }

    fn clear(&self) {
        let _ = std::fs::remove_dir_all(&self.0);
        std::fs::create_dir_all(&self.0).unwrap();
    }

    fn put(&self, name: &str, text: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        // a name may be a folder's, or below a file: then it is not there
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, text);
        path
    }

    /// The files of a step in place of those that were there. Files that rtop keeps open live on without a name
    fn step(&self, step: &[(&str, &[u8])]) {
        self.clear();
        for (name, text) in step {
            let inside = |part: &str| !matches!(part, "" | "." | "..") && !part.contains('\0');
            if name.len() < 200 && name.split('/').all(inside) {
                self.put(name, text);
            }
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Step<'a> = Vec<(&'a str, &'a [u8])>;

/// The first four steps: more of them find nothing new
fn steps(data: &[u8]) -> Vec<Step<'_>> {
    data.split(|&b| b == STEP).take(4).map(files).collect()
}

fn files(step: &[u8]) -> Step<'_> {
    step.split(|&b| b == FILE).filter_map(named).collect()
}

fn named(file: &[u8]) -> Option<(&str, &[u8])> {
    let end = file.iter().position(|&b| b == NAME)?;
    Some((std::str::from_utf8(&file[..end]).ok()?, &file[end + 1..]))
}

/// rtop as `main` has it before its loop, on the machine of the replay
fn app(cfg: Config, width: i32, height: i32) -> App {
    RESIZED.store(false, Ordering::SeqCst);
    RELOAD_CONF.store(false, Ordering::SeqCst);
    let mut app = App {
        cfg,
        theme: Theme::new(),
        shared: Shared::default(),
        cpu: None,
        gpu: GpuCollector::default(),
        mem: None,
        net: NetCollector::new(),
        procs: ProcCollector::default(),
        replay: None,
        record: None,
        term: Term::new(),
        draw: Draw::new(),
        runner: Runner::new(),
        input: Input::new(),
        menu: Menu::with_look(true),
        usage: crate::usage::Usage::default(),
        low_color: false,
        filter: None,
        reports: Vec::new(),
        seen: Vec::new(),
    };
    let nowhere = PathBuf::from("/nowhere");
    let mut cpu = CpuCollector::with_root(nowhere.clone(), 1, &app.cfg, 20);
    let mut mem = MemCollector::empty(1 << 30, 4096);
    mem.linux = State::with_root(nowhere);
    let mut replay = Replay::parse(MACHINE, Some(1)).unwrap();
    replay.init(
        &mut Collectors {
            cpu: &mut cpu,
            gpu: &mut app.gpu.data,
            mem: &mut mem,
            net: &mut app.net,
            procs: &mut app.procs,
        },
        &mut app.shared,
    );
    app.shared.has_swap = mem.has_swap;
    (app.cpu, app.mem, app.replay) = (Some(cpu), Some(mem), Some(replay));
    let shown = app.cfg.get_s("shown_boxes").to_string();
    if !app.cfg.set_boxes(&shown, &app.shared) {
        app.cfg.set_default_boxes(&app.shared);
    }
    app.theme.update_themes();
    app.theme.set_theme(&app.cfg);
    let presets = app.cfg.get_s("presets").to_string();
    app.cfg.presets_valid(&presets);
    (app.term.width, app.term.height) = (width, height);
    app
}

/// `main` waits until the window is large enough
fn fit(app: &mut App) {
    let [width, height] = Term::get_min_size(app.cfg.get_s("shown_boxes"), &app.shared);
    app.term.width = app.term.width.max(width);
    app.term.height = app.term.height.max(height);
    app.calc_sizes();
    app.update_clock(true);
}

/// Draw everything as it is
fn show(app: &mut App) {
    fit(app);
    app.run("all", true, true);
    app.run("all", true, false);
}

/// Whatever quits rtop ends the input: `App::clean_quit` throws an `End` here
fn until_quit(run: impl FnOnce()) {
    if let Err(end) = catch_unwind(AssertUnwindSafe(run))
        && !end.is::<End>()
    {
        resume_unwind(end);
    }
}

/// A config file, which the first byte makes an rtop.toml or a btop.conf: read, an rtop.toml also changed, saved and read again,
/// and a screen drawn with it
pub fn config(data: &[u8]) {
    let Some((&kind, text)) = data.split_first() else {
        return;
    };
    let folder = Folder::new();
    let name = ["btop.conf", "rtop.toml"][usize::from(kind & 1)];
    let path = folder.put(name, text);
    let (term, shared) = (Term::new(), Shared::default());
    let load = || {
        let mut cfg = Config::new();
        cfg.own = kind & 2 == 0;
        cfg.conf_file = Some(path.clone());
        cfg.init_conf = true;
        let mut warnings = Vec::new();
        cfg.load(&path, &mut warnings, &term, &shared);
        cfg.init_conf = false;
        (cfg, warnings)
    };
    let (mut cfg, _) = load();
    // changed in the options menu, and saved
    cfg.flip("proc_tree");
    cfg.set_i("update_ms", 4000);
    let before = cfg.current_config();
    // btop.conf has no way to write a '"' in a text, so what was read from such a file can change, in btop too
    if kind & 3 == 1 && cfg.write().is_ok() {
        let after = load().0.current_config();
        assert_eq!(before, after, "saved and read again it says something else");
    }
    cfg.conf_file = None;
    show(&mut app(cfg, 120, 40));
}

/// A .theme file, in 24-bit colours and in 256
pub fn theme(data: &[u8]) {
    let folder = Folder::new();
    folder.put("fuzz.theme", data);
    let mut theme = Theme::new();
    theme.custom_theme_dir = Some(folder.0.clone());
    theme.update_themes();
    let mut cfg = Config::new();
    cfg.set_s("color_theme", "fuzz");
    for lowcolor in [false, true] {
        cfg.set_b("lowcolor", lowcolor);
        theme.set_theme(&cfg);
        for name in ["cpu", "temp", "used", "process", "proc_color"] {
            assert_eq!(theme.g(name).len(), 101, "gradient {name}");
        }
    }
}

/// What the terminal sends: the first bytes are the window's size and some switches, then come readings with FILE between them.
/// An empty one stands for an update
pub fn keys(data: &[u8]) {
    let Some((&[width, height, switches], sent)) = data.split_first_chunk() else {
        return;
    };
    until_quit(|| {
        let mut cfg = Config::new();
        for (bit, name) in ["vim_keys", "proc_tree", "tty_mode", "proc_left"]
            .iter()
            .enumerate()
        {
            cfg.set_b(name, switches >> bit & 1 == 1);
        }
        if switches & 16 != 0 {
            cfg.set_s("shown_boxes", "cpu gpu0 mem net proc");
        }
        let mut app = app(cfg, 80 + i32::from(width), 24 + i32::from(height));
        show(&mut app);
        for reading in sent.split(|&b| b == FILE).take(48) {
            if reading.is_empty() {
                app.run("all", false, false);
            } else {
                app.input.input = reading.to_vec();
                app.handle_input();
            }
            if app.menu.active {
                app.menu_process("");
            }
            // what the main loop does after a key that changed the sizes, or ctrl+r
            if RELOAD_CONF.swap(false, Ordering::SeqCst) | RESIZED.swap(false, Ordering::SeqCst) {
                show(&mut app);
            }
        }
    });
}

/// A pattern of the process filter, then FILE and what it is searched in, by the grammar of each system
pub fn filter(data: &[u8]) {
    let mut parts = data.splitn(2, |&b| b == FILE);
    let pattern = from_bytes(parts.next().unwrap_or_default());
    let text = from_bytes(parts.next().unwrap_or_default());
    let text: String = text.chars().take(1000).collect(); // as long as a command line that rtop keeps
    for grammar in [
        Grammar::Macos,
        Grammar::Linux { is_signed: false },
        Grammar::Linux { is_signed: true },
    ] {
        if let Some(regex) = Regex::new(&pattern, grammar) {
            let _ = regex.search(&text);
            let _ = regex.matches(&text);
        }
    }
}

/// The files of processes, by their path below /proc
struct Files<'a>(HashMap<&'a str, &'a [u8]>);

impl Source for Files<'_> {
    fn pids(&mut self, out: &mut Vec<u32>) {
        let mut pids: Vec<u32> = self
            .0
            .keys()
            .filter_map(|k| k.split_once('/')?.0.parse().ok())
            .collect();
        pids.sort_unstable();
        pids.dedup();
        out.extend(pids);
    }

    fn read(&mut self, pid: Option<u32>, file: &str) -> Option<&[u8]> {
        match pid {
            Some(pid) => self.0.get(format!("{pid}/{file}").as_str()),
            None => self.0.get(file),
        }
        .copied()
    }

    fn exists(&self, pid: u32, file: &str) -> bool {
        self.0.contains_key(format!("{pid}/{file}").as_str())
    }

    fn passwd(&mut self) -> Option<Option<&[u8]>> {
        Some(self.0.get("passwd").copied())
    }

    fn user(&mut self, uid: i32) -> Option<String> {
        (uid % 2 == 0).then(|| format!("user{uid}"))
    }
}

/// /proc: the first two bytes are switches of the list; the file ".filter" is the filter
pub fn proc(data: &[u8]) {
    let Some((&[switches, sorting], data)) = data.split_first_chunk() else {
        return;
    };
    let mut cfg = Config::new();
    for (bit, name) in [
        "proc_tree",
        "proc_reversed",
        "proc_per_core",
        "proc_aggregate",
        "show_detailed",
        "proc_filter_kernel",
        "proc_info_smaps",
        "keep_dead_proc_usage",
    ]
    .iter()
    .enumerate()
    {
        cfg.set_b(name, switches >> bit & 1 == 1);
    }
    let order = crate::collect::proc::SORT_VECTOR[usize::from(sorting & 7)];
    cfg.set_s("proc_sorting", order);
    cfg.set_i("detailed_pid", i32::from(sorting >> 3));
    let mut app = app(cfg, 140, 60);
    app.procs = ProcCollector::default();
    fit(&mut app);
    for step in steps(data) {
        let mut files = Files(step.into_iter().collect());
        if let Some(filter) = files.0.get(".filter") {
            app.cfg.set_s("proc_filter", &from_bytes(filter));
        }
        let width = app.draw.proc_.width;
        for no_update in [false, true] {
            app.procs
                .collect_from(&mut files, &app.cfg, no_update, width, 1 << 34);
        }
        // from here on the list is taken as it is
        app.procs.list.replayed = Some(Replayed {
            core_count: 8,
            new_line: false,
            new_list: false,
        });
        show(&mut app);
        app.procs.list.replayed = None;
    }
}

/// /proc/stat, /proc/cpuinfo, and /sys with sensors, frequencies, batteries and energy. The first byte is the number of cores
pub fn cpu(data: &[u8]) {
    let Some((&cores, data)) = data.split_first() else {
        return;
    };
    let folder = Folder::new();
    let mut cfg = Config::new();
    cfg.set_b("show_battery", true);
    cfg.set_b("show_cpu_watts", true);
    let mut app = app(cfg, 140, 60);
    let mut collector = None;
    for step in steps(data) {
        folder.step(&step);
        let width = app.draw.cpu.width;
        let cores = usize::from(cores % 32) + 1;
        let cpu = collector.get_or_insert_with(|| {
            CpuCollector::with_root(folder.0.clone(), cores, &app.cfg, width)
        });
        for mode in ["first", "average", "highest", "lowest", "range"] {
            app.cfg.set_s("freq_mode", mode);
            cpu.collect(&app.cfg, width, false);
        }
        cpu.core_mapping = cpu.get_core_mapping(&app.cfg);
        app.shared.update_cpu(cpu);
        std::mem::swap(&mut app.cpu, &mut collector);
        show(&mut app);
        std::mem::swap(&mut app.cpu, &mut collector);
    }
}

/// Any mount has some space; which, follows from its name
fn statvfs(mountpoint: &str) -> Option<DiskStats> {
    let sum = mountpoint.bytes().map(u64::from).sum::<u64>();
    (sum % 7 != 0).then(|| DiskStats::from_statvfs(sum << (sum % 40), sum << (sum % 30), 4096))
}

/// /proc/meminfo, the mounts, /sys/block and ZFS. The first byte holds switches
pub fn mem(data: &[u8]) {
    let Some((&switches, data)) = data.split_first() else {
        return;
    };
    let folder = Folder::new();
    let mut cfg = Config::new();
    for (bit, name) in [
        "use_fstab",
        "only_physical",
        "swap_disk",
        "zfs_arc_cached",
        "zfs_hide_datasets",
        "disk_free_priv",
        "show_io_stat",
        "io_mode",
    ]
    .iter()
    .enumerate()
    {
        cfg.set_b(name, switches >> bit & 1 == 1);
    }
    let mut app = app(cfg, 140, 60);
    let mut collector = MemCollector::empty(0, 4096);
    collector.linux = State::with_root(folder.0.clone());
    let mut collector = Some(collector);
    for step in steps(data) {
        folder.step(&step);
        let width = app.draw.mem.width;
        let mem = collector.as_mut().unwrap();
        // the space of a disk is there at the update after the one that asked for it
        for _ in 0..2 {
            mem.collect_linux(&app.cfg, width, false, [statvfs, statvfs]);
            mem.wait_disk_stats();
        }
        app.draw.mem.redraw = true;
        app.shared.has_swap = mem.has_swap;
        std::mem::swap(&mut app.mem, &mut collector);
        show(&mut app);
        std::mem::swap(&mut app.mem, &mut collector);
    }
}

/// The interfaces that the file ".ifs" names, one a line: name, 1 if it runs, 4, 6 or 0, address
struct Interfaces<'a> {
    list: &'a str,
    sysfs: &'a mut Sysfs,
}

impl Readings for Interfaces<'_> {
    fn read(&mut self, net: &mut NetCollector) -> bool {
        net.begin();
        for (index, line) in self.list.lines().take(40).enumerate() {
            let mut words = line.split(' ');
            let name = words.next().unwrap_or_default();
            let runs = words.next() == Some("1");
            let family = match words.next() {
                Some("4") => Family::Inet,
                Some("6") => Family::Inet6,
                _ => Family::Other,
            };
            // the kernel's names are a part of a path, and so is this one
            if name.is_empty() || name.contains(['/', '\0']) || name.starts_with('.') {
                continue;
            }
            self.sysfs.listed(name, index as i32);
            let ip = words.next().filter(|_| family != Family::Other);
            net.add_address(name, runs, family, ip);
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

/// /sys/class/net. The first byte holds switches, and the time between two updates
pub fn net(data: &[u8]) {
    let Some((&switches, data)) = data.split_first() else {
        return;
    };
    let folder = Folder::new();
    let mut cfg = Config::new();
    for (bit, name) in ["net_auto", "net_sync", "swap_upload_download"]
        .iter()
        .enumerate()
    {
        cfg.set_b(name, switches >> bit & 1 == 1);
    }
    let mut app = app(cfg, 140, 60);
    app.net = NetCollector::new();
    let mut sysfs = Sysfs::below(folder.0.clone());
    let mut time = 1_000_000;
    for step in steps(data) {
        folder.step(&step);
        let list = step.iter().find(|(name, _)| *name == ".ifs");
        let list = list.and_then(|(_, text)| std::str::from_utf8(text).ok());
        let mut readings = Interfaces {
            list: list.unwrap_or_default(),
            sysfs: &mut sysfs,
        };
        let width = app.draw.net.width;
        for key in ["", "b", "n", "a", "y", "z"] {
            app.net.process(key, &mut app.cfg);
            time += u64::from(switches >> 3) * 100;
            app.net
                .collect_from(&app.cfg, width, false, time, &mut readings);
        }
        show(&mut app);
    }
}
