// Port of btop.cpp (btop v1.4.8): start-up, the main loop, signals, resizing and the "Terminal size too small"
// screen. The Runner namespace is in runner.rs.
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! rtop: btop++ rebuilt in Rust.

mod cli;
mod collect;
mod config;
mod config_options;
mod draw;
mod draw_graph;
mod ending;
mod input;
mod menu;
mod proc_keys;
mod regex;
mod runner;
mod shared;
mod text_edit;
mod theme;
mod toml;
mod tools;
mod usage;
mod widechar_width;

/// Only in the crate of fuzz/, for its targets
#[cfg(fuzzing)]
#[path = "../fuzz/inputs.rs"]
pub mod fuzz;

use std::ffi::{OsString, c_char, c_int};
use std::io::{IsTerminal, Write, stdout};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use collect::gpu::GpuData;
use collect::replay::{Collectors, Recorded, Recorder, Replay};
use collect::{CpuCollector, GpuCollector, MemCollector, NetCollector, ProcCollector};
use config::Config;
use draw::{Draw, Env};
use ending::End;
use input::Input;
use menu::Menu;
use runner::{RunConf, Runner};
use shared::{Shared, gpu_support};
use theme::Theme;
use tools::{Term, cout, isint, mv, term};

//* btop.cpp `Global` strings used here
const FG_WHITE: &str = "\x1b[1;97m";
const FG_GREEN: &str = "\x1b[1;92m";
const FG_RED: &str = "\x1b[1;91m";

//* btop.cpp `Global` atomics that the signal handlers touch
static RESIZED: AtomicBool = AtomicBool::new(false);
static SHOULD_QUIT: AtomicBool = AtomicBool::new(false);
/// The signal that asked to quit and that btop would die of, 0 for none
static QUIT_SIGNAL: AtomicI32 = AtomicI32::new(0);
static SHOULD_SLEEP: AtomicBool = AtomicBool::new(false);
static SHOULD_RESUME: AtomicBool = AtomicBool::new(false);
static RELOAD_CONF: AtomicBool = AtomicBool::new(false);

//? ------------------------------------------------- signals ---------------------------------------------------------

#[cfg(target_os = "macos")]
mod sig {
    pub const SIGHUP: i32 = 1;
    pub const SIGINT: i32 = 2;
    pub const SIGQUIT: i32 = 3;
    pub const SIGTERM: i32 = 15;
    pub const SIG_DFL: usize = 0;
    pub const SIG_IGN: usize = 1;
    /// They end btop where it stands
    pub const DEADLY: [i32; 3] = [SIGHUP, SIGQUIT, SIGTERM];
    pub const SIGTSTP: i32 = 18;
    pub const SIGCONT: i32 = 19;
    pub const SIGSTOP: i32 = 17;
    pub const SIGTTOU: i32 = 22;
    pub const SIGWINCH: i32 = 28;
    pub const SIGUSR1: i32 = 30;
    pub const SIGUSR2: i32 = 31;
    pub const SA_ONSTACK: i32 = 0x0001;
    #[repr(C)]
    pub struct SigAction {
        pub sa_sigaction: usize,
        pub sa_mask: u32,
        pub sa_flags: i32,
    }
    pub fn add(mask: &mut u32, signal: i32) {
        *mask |= 1 << (signal - 1);
    }
}

#[cfg(not(target_os = "macos"))]
mod sig {
    pub const SIGHUP: i32 = 1;
    pub const SIGINT: i32 = 2;
    pub const SIGQUIT: i32 = 3;
    pub const SIGTERM: i32 = 15;
    pub const SIG_DFL: usize = 0;
    pub const SIG_IGN: usize = 1;
    /// They end btop where it stands
    pub const DEADLY: [i32; 3] = [SIGHUP, SIGQUIT, SIGTERM];
    pub const SIGTSTP: i32 = 20;
    pub const SIGCONT: i32 = 18;
    pub const SIGSTOP: i32 = 19;
    pub const SIGTTOU: i32 = 22;
    pub const SIGWINCH: i32 = 28;
    pub const SIGUSR1: i32 = 10;
    pub const SIGUSR2: i32 = 12;
    pub const SA_ONSTACK: i32 = 0x0800_0000;
    #[repr(C)]
    pub struct SigAction {
        pub sa_sigaction: usize,
        pub sa_mask: [u64; 16],
        pub sa_flags: i32,
        pub sa_restorer: usize,
    }
    pub fn add(mask: &mut [u64; 16], signal: i32) {
        mask[0] |= 1 << (signal - 1);
    }
}

unsafe extern "C" {
    fn sigaction(signum: c_int, act: *const sig::SigAction, old: *mut sig::SigAction) -> c_int;
    fn raise(sig: c_int) -> c_int;
    fn setlocale(category: c_int, locale: *const c_char) -> *const c_char;
}

#[cfg(target_os = "macos")]
const LC_ALL: c_int = 0;
#[cfg(not(target_os = "macos"))]
const LC_ALL: c_int = 6;
#[cfg(target_os = "linux")]
const LC_TIME: c_int = 2;

extern "C" fn signal_handler(sig: c_int) {
    match sig {
        sig::SIGINT => {
            SHOULD_QUIT.store(true, Ordering::SeqCst);
            input::interrupt();
        }
        sig::SIGHUP | sig::SIGQUIT | sig::SIGTERM => {
            // quit in order; when the main loop is stuck, the next of them ends rtop at once
            QUIT_SIGNAL.store(sig, Ordering::SeqCst);
            SHOULD_QUIT.store(true, Ordering::SeqCst);
            let now = signal_ends as extern "C" fn(c_int) as usize;
            for s in sig::DEADLY {
                set_signal(s, now);
            }
            input::interrupt();
        }
        sig::SIGTSTP => {
            SHOULD_SLEEP.store(true, Ordering::SeqCst);
            input::interrupt();
        }
        sig::SIGCONT => {
            SHOULD_RESUME.store(true, Ordering::SeqCst);
            input::interrupt();
        }
        sig::SIGWINCH => {
            RESIZED.store(true, Ordering::SeqCst);
            input::interrupt();
        }
        sig::SIGUSR1 => {}
        sig::SIGUSR2 => {
            RELOAD_CONF.store(true, Ordering::SeqCst);
            input::interrupt();
        }
        _ => {}
    }
}

/// A crash, or the second signal that asks rtop to end while the main loop is stuck: give the terminal back, say why, and die
/// of the same signal, so that whoever waits for rtop and the system's crash report see it
extern "C" fn signal_ends(sig: c_int) {
    set_signal(sig::SIGTTOU, sig::SIG_IGN); // as in clean_quit
    ending::on_signal(if sig::DEADLY.contains(&sig) {
        End::Asked(sig)
    } else {
        End::Crash(sig)
    });
    set_signal(sig, sig::SIG_DFL);
    // SAFETY: the signal waits until this handler returns.
    unsafe {
        raise(sig);
    }
}

/// A signal that asks rtop to end while it sleeps after Ctrl-Z, as `kill %1` does. The main loop cannot answer: setting up the
/// terminal, which is the shell's, would stop it again. The terminal is given back already and the shell says what happened, so
/// rtop just dies of it
extern "C" fn signal_ends_sleeper(sig: c_int) {
    ending::say_nothing();
    set_signal(sig, sig::SIG_DFL);
    // SAFETY: the signal waits until this handler returns.
    unsafe {
        raise(sig);
    }
}

/// Stop as Ctrl-Z asks, and after bg once more, until rtop has the terminal again. `kill %1` wakes it too, and on Linux any thread
/// may be the one that then dies of the signal: it gets 0.2 s for that, in which nothing here may stop rtop again
fn stop_until_foreground() {
    let mut stop = sig::SIGSTOP;
    loop {
        SHOULD_RESUME.store(false, Ordering::SeqCst);
        // SAFETY: raising a stop on ourselves.
        unsafe {
            raise(stop);
        }
        for _ in 0..20 {
            if !tools::in_background() {
                return;
            }
            sleep_ms(10);
        }
        // nothing has woken it: SIGTTOU does not stop a job without a shell
        if !SHOULD_RESUME.load(Ordering::SeqCst) {
            return;
        }
        stop = sig::SIGTTOU;
    }
}

/// The keys' terminal is gone. SIGHUP tells the same, unless it is ignored, as under nohup
fn terminal_gone() {
    QUIT_SIGNAL.store(sig::SIGHUP, Ordering::SeqCst);
    SHOULD_QUIT.store(true, Ordering::SeqCst);
    input::interrupt();
}

/// The signals that wait while a handler runs. Several come at once, as SIGTERM and SIGCONT from `kill %1`; one handler on top
/// of the other needs more than the 8 KB that a thread's signal stack has on x86-64. A crash does not wait
const ONE_AT_A_TIME: [i32; 9] = [
    sig::SIGHUP,
    sig::SIGINT,
    sig::SIGQUIT,
    sig::SIGTERM,
    sig::SIGTSTP,
    sig::SIGCONT,
    sig::SIGWINCH,
    sig::SIGUSR1,
    sig::SIGUSR2,
];

/// Set the handler of a signal and give the one before. Async-signal-safe.
fn set_signal(signum: i32, handler: usize) -> usize {
    // SAFETY: a zeroed sigaction (no SA_RESTART) with a plain handler, or SIG_DFL.
    unsafe {
        let mut act: sig::SigAction = std::mem::zeroed();
        let mut old: sig::SigAction = std::mem::zeroed();
        act.sa_sigaction = handler;
        for s in ONE_AT_A_TIME {
            sig::add(&mut act.sa_mask, s);
        }
        // a stack that is full has no room for a handler; Rust gives each thread another one for this
        act.sa_flags = sig::SA_ONSTACK;
        sigaction(signum, &act, &mut old);
        old.sa_sigaction
    }
}

fn handle_signals() {
    let handler = signal_handler as extern "C" fn(c_int) as usize;
    for s in [
        sig::SIGINT,
        sig::SIGTSTP,
        sig::SIGCONT,
        sig::SIGWINCH,
        sig::SIGUSR1,
        sig::SIGUSR2,
    ] {
        set_signal(s, handler);
    }
    for s in sig::DEADLY {
        // one that was ignored at the start, as SIGHUP under nohup, stays so
        if set_signal(s, handler) == sig::SIG_IGN {
            set_signal(s, sig::SIG_IGN);
        }
    }
    let ends = signal_ends as extern "C" fn(c_int) as usize;
    for (s, _) in ending::CRASHES {
        set_signal(s, ends);
    }
}

/// Give the terminal back before a panic's message, as btop's _crash_handler does for crashes. The threads that read sensors
/// and disks may end while rtop goes on: then the screen stays as it is, and `clean_quit` tells
fn handle_panics() {
    let default_hook = std::panic::take_hook();
    let main_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() != main_thread {
            let _ = THREAD_PANIC.set(info.to_string());
            return;
        }
        set_signal(sig::SIGTTOU, sig::SIG_IGN); // as in clean_quit
        ending::on_panic();
        default_hook(info);
        ending::say(End::Panic);
    }));
}

/// The first panic of a thread that rtop can go on without, told at the end
static THREAD_PANIC: OnceLock<String> = OnceLock::new();

//? --------------------------------------------------- App -----------------------------------------------------------

struct App {
    cfg: Config,
    theme: Theme,
    shared: Shared,
    cpu: Option<CpuCollector>,
    gpu: GpuCollector,
    mem: Option<MemCollector>,
    net: NetCollector,
    procs: ProcCollector,
    /// `RTOP_REPLAY` and `RTOP_RECORD` (collect/replay.rs)
    replay: Option<Replay>,
    record: Option<Recorder>,
    term: Term,
    draw: Draw,
    runner: Runner,
    input: Input,
    menu: Menu,
    usage: usage::Usage,
    low_color: bool,
    /// `--filter`
    filter: Option<String>,
    /// Mistakes in rtop.toml that the user has not seen yet
    reports: Vec<String>,
    /// Those that were printed at the start
    seen: Vec<String>,
}

/// <text> without what a terminal would obey: it may quote a file
fn visible(text: &str) -> String {
    let shown = |c: char| {
        let code = c.is_control().then(|| c.escape_default());
        code.into_iter()
            .flatten()
            .chain((!c.is_control()).then_some(c))
    };
    String::from_utf8_lossy(&tools::to_bytes(text))
        .chars()
        .flat_map(shown)
        .collect()
}

fn time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

impl App {
    fn calc_sizes(&mut self) {
        let env = Env {
            cfg: &self.cfg,
            theme: &self.theme,
            shared: &self.shared,
            term_width: self.term.width,
            term_height: self.term.height,
        };
        self.draw.calc_sizes(&env);
        if !RESIZED.load(Ordering::SeqCst) {
            self.draw.proc_.graphs.clear();
        }
        self.runner.pause_output = false;
        self.runner.redraw = true;
        //? calcSizes also drops the overlay, and has an open menu draw itself again
        self.menu.overlay.clear();
        if self.menu.active {
            self.menu.redraw = true;
        }
    }

    fn update_clock(&mut self, force: bool) -> bool {
        let env = Env {
            cfg: &self.cfg,
            theme: &self.theme,
            shared: &self.shared,
            term_width: self.term.width,
            term_height: self.term.height,
        };
        self.draw
            .update_clock(&env, force, RESIZED.load(Ordering::SeqCst))
    }

    /// `Runner::run(box, no_update, force_redraw)`
    fn run(&mut self, which: &str, no_update: bool, force_redraw: bool) {
        if RESIZED.load(Ordering::SeqCst) {
            return;
        }
        // btop's list of gpus is new and empty in every run, also when only the cpu box is drawn after a key
        let no_gpus = GpuData::default();
        let gpu_shown = collect::gpu::is_shown(&self.cfg, self.draw.gpu.shown, which);
        let shows = |name: &str| {
            which == name || (which == "all" && self.cfg.current_boxes.iter().any(|b| b == name))
        };
        //? A replay takes one line of its fixture for each update, in place of the collectors. With none left the
        //? boxes draw as for no_update, so their graphs stand still
        let update = !no_update && which != "clock";
        let mut frozen = false;
        if let Some(replay) = self.replay.as_mut() {
            if let (true, Some(cpu), Some(mem)) = (update, self.cpu.as_mut(), self.mem.as_mut()) {
                frozen = !replay.step(&mut Collectors {
                    cpu,
                    gpu: &mut self.gpu.data,
                    mem,
                    net: &mut self.net,
                    procs: &mut self.procs,
                });
                self.shared.has_swap = mem.has_swap;
            }
        } else {
            if gpu_shown {
                self.gpu.collect(&self.cfg, self.draw.gpu.width, no_update);
            }
            if let Some(cpu) = self.cpu.as_mut().filter(|_| shows("cpu")) {
                cpu.collect(&self.cfg, self.draw.cpu.width, no_update);
                #[cfg(target_os = "linux")]
                let cores = self.shared.core_count;
                self.shared.update_cpu(cpu);
                // btop's coreNum_reset: a core came online that was not there at the start. Nothing is drawn now;
                // the main loop sees a resize, which lays out and draws every box again
                #[cfg(target_os = "linux")]
                if cores != self.shared.core_count {
                    cpu.core_mapping = cpu.get_core_mapping(&self.cfg);
                    RESIZED.store(true, Ordering::SeqCst);
                    input::interrupt();
                    return;
                }
            }
        }
        let gpus = if gpu_shown { &self.gpu.data } else { &no_gpus };
        if let Some(mem) = self.mem.as_mut().filter(|_| shows("mem")) {
            if self.replay.is_none() {
                mem.collect(&self.cfg, self.draw.mem.width, no_update);
            }
            self.draw.mem.redraw |= std::mem::take(&mut mem.redraw);
            self.shared.has_swap = mem.has_swap;
        }
        if shows("net") {
            if self.replay.is_none() {
                self.net.collect(&self.cfg, self.draw.net.width, no_update);
            }
            self.draw.net.redraw |= std::mem::take(&mut self.net.redraw);
        }
        if shows("proc") {
            let (width, total_mem) = (self.draw.proc_.width, self.shared.total_mem);
            self.procs.collect(&self.cfg, no_update, width, total_mem);
            let list = &mut self.procs.list;
            self.draw.proc_.redraw |= std::mem::take(&mut list.redraw);
            if std::mem::take(&mut list.locate_selection) {
                self.draw.proc_.locate_selection(&mut self.cfg, list);
            }
        }
        if let Some(record) = self.record.as_mut()
            && update
            && which == "all"
            && let Some((cpu, mem)) = self.cpu.as_ref().zip(self.mem.as_ref())
        {
            record.write(Recorded {
                cpu,
                gpu: &self.gpu.data,
                mem,
                net: &self.net,
                procs: &self.procs.list.procs,
                shared: &self.shared,
            });
        }
        //? Menus are drawn over the boxes. Without background_update the boxes are drawn once behind a menu,
        //? and the overlay is not printed again.
        let background_update = !self.cfg.get_b("tty_mode") && self.cfg.get_b("background_update");
        let overlay = std::mem::take(&mut self.menu.overlay);
        let env = Env {
            cfg: &self.cfg,
            theme: &self.theme,
            shared: &self.shared,
            term_width: self.term.width,
            term_height: self.term.height,
        };
        let conf = RunConf {
            which,
            no_update,
            frozen,
            force_redraw,
            overlay: &overlay,
            background_update,
        };
        let data = runner::Collected {
            cpu: self.cpu.as_ref(),
            gpus,
            mem: self.mem.as_ref(),
            net: Some(&self.net),
            procs: &self.procs.list,
        };
        self.runner.run(&mut self.draw, &env, data, conf);
        if !self.menu.active || background_update {
            self.menu.overlay = overlay;
        }
        // btop's Config::unlock takes these over from the drawn box
        self.draw.proc_.write_back(&mut self.cfg);
    }

    //* Config init
    fn init_config(&mut self) {
        self.cfg.init_conf = true;
        let mut load_warnings = Vec::new();
        if let Some(f) = self.cfg.conf_file.clone() {
            let (term, shared) = (&self.term, &self.shared);
            self.cfg.load(&f, &mut load_warnings, term, shared);
        }
        // btop logs these. Those of its own format are not shown, those of rtop.toml are
        if self.cfg.has_toml() {
            load_warnings.retain(|w| !self.seen.contains(w));
            self.reports.append(&mut load_warnings);
        }
        let lowcolor = if self.low_color {
            true
        } else {
            !self.cfg.get_b("truecolor")
        };
        self.cfg.set_b("lowcolor", lowcolor);
        if let Some(filter) = &self.filter {
            self.cfg.set_s("proc_filter", filter);
        }
        self.cfg.init_conf = false;
    }

    /// Say what is wrong in the config file, on the terminal's own screen
    fn print_reports(&mut self) {
        let mut err = std::io::stderr();
        for report in &self.reports {
            let _ = writeln!(err, "\x1b[1;33mrtop:\x1b[0m {}", visible(report));
        }
        self.seen.append(&mut self.reports);
    }

    //* Exit handler; stops threads, restores terminal and saves config changes
    fn clean_quit(&mut self, sig: i32) -> ! {
        if cfg!(fuzzing) {
            // no panic: it ends the input, not the fuzzer
            std::panic::resume_unwind(Box::new(End::Quit));
        }
        let saved = self.cfg.save_on_exit();
        // when the terminal closes, the shell may take it back first; giving it back would then stop rtop, for good
        set_signal(sig::SIGTTOU, sig::SIG_IGN);
        if self.term.initialized {
            self.term.restore(&self.theme.reset);
        }
        self.gpu.shutdown();
        self.reports.extend(saved.err());
        self.print_reports();
        // eprintln! panics when the terminal is gone
        let error = |text: &str| {
            let _ = writeln!(
                std::io::stderr(),
                "\x1b[1;91mERROR: \x1b[1;97m{text}\x1b[0m"
            );
        };
        if let Some(panic) = THREAD_PANIC.get() {
            error(&format!("A thread {panic}"));
        }
        let mut excode = if sig != -1 { sig } else { 0 };
        if let Some(problem) = self.record.as_ref().and_then(Recorder::problem) {
            error(&problem.to_string());
            excode = excode.max(1);
        }
        // whoever waits for rtop must see that a signal ended it
        let quit_signal = QUIT_SIGNAL.load(Ordering::SeqCst);
        if !self.cfg.own {
            ending::say_nothing(); // as btop
        } else if quit_signal != 0 {
            ending::say(End::Asked(quit_signal));
        } else {
            ending::say(End::Quit);
        }
        if quit_signal != 0 {
            set_signal(quit_signal, sig::SIG_DFL);
            // SAFETY: raising the signal on ourselves, with its default action.
            unsafe {
                raise(quit_signal);
            }
            excode = 128 + quit_signal;
        }
        std::process::exit(excode);
    }

    //* Handlers for SIGTSTP, which restores the terminal and sends SIGSTOP, and SIGCONT, which sets it up again. Returns
    //* true when it was set up: everything must be drawn anew, as after a resize
    fn sleep_or_resume(&mut self) -> bool {
        let sleep = SHOULD_SLEEP.swap(false, Ordering::SeqCst);
        if sleep {
            input::sleeps(true);
            // in a script the shell may have the terminal already, and a stop here would leave rtop's screen up
            let ttou = set_signal(sig::SIGTTOU, sig::SIG_IGN);
            self.term.restore(&self.theme.reset);
            set_signal(sig::SIGTTOU, ttou);
            let ends = signal_ends_sleeper as extern "C" fn(c_int) as usize;
            let before = sig::DEADLY.map(|s| {
                let handler = set_signal(s, ends);
                if handler == sig::SIG_IGN {
                    set_signal(s, handler);
                }
                (s, handler)
            });
            // one that came before this has only left word: do not sleep with it
            if SHOULD_QUIT.load(Ordering::SeqCst) {
                self.clean_quit(0);
            }
            stop_until_foreground();
            // before the screen is taken again, as from then on it must be given back
            for (s, handler) in before {
                set_signal(s, handler);
            }
        }
        // btop sets it up in the signal handler; here nothing may be drawn between the stop and this
        let resume = SHOULD_RESUME.swap(false, Ordering::SeqCst);
        if sleep || resume {
            self.term.init(self.cfg.get_b("disable_mouse"));
        }
        if sleep {
            input::sleeps(false);
        }
        sleep || resume
    }

    //* Handler for SIGWINCH and general resizing events, does nothing if terminal hasn't been resized unless force=true
    fn term_resize(&mut self, force: bool) {
        let mut force = force;
        let refreshed = self.term.refresh(true);
        if refreshed || force {
            if force && refreshed {
                force = false;
            }
        } else {
            return;
        }
        // GPU builds number the boxes 1-4 cpu..proc, 5-9 gpu0-gpu4 and 0 gpu5
        const ALL_BOXES_GPU: [&str; 10] = [
            "gpu5", "cpu", "mem", "net", "proc", "gpu0", "gpu1", "gpu2", "gpu3", "gpu4",
        ];
        const ALL_BOXES: [&str; 5] = ["", "cpu", "mem", "net", "proc"];
        RESIZED.store(true, Ordering::SeqCst);
        self.term.refresh(false);

        let mut boxes = self.cfg.get_s("shown_boxes").to_string();
        let mut min_size = Term::get_min_size(&boxes, &self.shared);
        let (mut min_width, mut min_height) = (min_size[0], min_size[1]);

        while !force || (self.term.width < min_width || self.term.height < min_height) {
            sleep_ms(100);
            if self.term.width < min_width || self.term.height < min_height {
                let (width, height) = (self.term.width, self.term.height);
                cout(&format!(
                    "{}{FG_WHITE}{}Terminal size too small:{} Width = {}{width} {FG_WHITE}Height = {}{height}\
                     {}{FG_WHITE}Needed for current config:{}Width = {min_width} Height = {min_height}",
                    term::CLEAR,
                    mv::to((height / 2) - 2, (width / 2) - 11),
                    mv::to((height / 2) - 1, (width / 2) - 10),
                    if width < min_width { FG_RED } else { FG_GREEN },
                    if height < min_height {
                        FG_RED
                    } else {
                        FG_GREEN
                    },
                    mv::to((height / 2) + 1, (width / 2) - 12),
                    mv::to((height / 2) + 2, (width / 2) - 10),
                ));

                // a resize, the other signals and keys end the wait at once
                let mut got_key = false;
                while !self.term.refresh(false) && !got_key {
                    if SHOULD_QUIT.load(Ordering::SeqCst) {
                        self.clean_quit(0);
                    }
                    if self.sleep_or_resume() {
                        break;
                    }
                    got_key = self.input.poll(1000);
                }
                if got_key {
                    let key = self.input.get(false, &self.draw.mouse_mappings, true);
                    if key == "q" {
                        self.clean_quit(0);
                    } else if key.len() == 1 && isint(&key) {
                        let int_key: i32 = key.parse().unwrap_or(-1);
                        let gpu_count = self.shared.gpu_count;
                        let valid = if gpu_support() {
                            (int_key == 0 && gpu_count >= 5)
                                || (int_key >= 5 && int_key - 4 <= gpu_count)
                        } else {
                            int_key > 0 && int_key < 5
                        };
                        if valid {
                            let bx = if gpu_support() {
                                ALL_BOXES_GPU[int_key as usize]
                            } else {
                                ALL_BOXES[int_key as usize]
                            };
                            self.cfg.current_preset = None;
                            let (term, shared) = (&self.term, &self.shared);
                            self.cfg.toggle_box(bx, term, shared);
                            boxes = self.cfg.get_s("shown_boxes").to_string();
                        }
                    }
                }
                min_size = Term::get_min_size(&boxes, &self.shared);
                min_width = min_size[0];
                min_height = min_size[1];
            } else if !self.term.refresh(false) {
                break;
            }
        }

        input::interrupt();
    }
}

/// When the update after the one that ran from <begin> to <now> is due. btop's runs in a thread, so its time is part of the
/// interval. Here no key is read meanwhile: half of the interval always stays for them
fn next_update(begin: u64, now: u64, update_ms: u64) -> u64 {
    (begin + update_ms).max(now + update_ms / 2)
}

//* --------------------------------------------- Main starts here! ---------------------------------------------------
fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut out = stdout();
    let cli = match cli::parse(&args, out.is_terminal(), &mut out) {
        Ok(c) => c,
        Err(code) => {
            if code != 0 {
                cli::usage(&mut out);
                cli::help_hint(&mut out);
            }
            std::process::exit(code);
        }
    };

    if std::env::var_os(collect::replay::CHECK_ENV).is_some() {
        // signal 0 asks and does nothing
        let is_replay = std::env::var_os(collect::replay::REPLAY_ENV).is_some();
        let asked = menu::processes(is_replay).kill(std::process::id() as i32, 0);
        println!(
            "signals {}",
            if asked.is_ok() { "sent" } else { "not sent" }
        );
        return;
    }

    ending::begin();
    let mut app = App {
        cfg: Config::new(),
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
        menu: Menu::with_look(!draw::looks_like_btop()),
        usage: usage::Usage::default(),
        low_color: cli.low_color,
        filter: cli.filter.clone(),
        reports: Vec::new(),
        seen: Vec::new(),
    };

    app.cfg.own = !draw::looks_like_btop();

    {
        let config_dir = Config::get_config_dir();
        // whoever comes from btop finds their settings and themes here; a comparison with btop does not look
        let btop_dir = app.cfg.own.then(Config::btop_dir).flatten();
        app.theme.btop_theme_dir = btop_dir.as_ref().map(|dir| dir.join("themes"));
        if let Some(f) = &cli.config_file {
            app.cfg.conf_file = Some(f.clone());
        } else if let Some(dir) = config_dir {
            if app.cfg.own {
                app.cfg
                    .use_toml(&dir, btop_dir.as_deref(), &mut app.reports);
            } else {
                app.cfg.conf_file = Some(dir.join("rtop.conf"));
            }
            // If necessary create the user theme directory
            let user_themes = dir.join("themes");
            let themes_there = user_themes.exists() || config::create_folders(&user_themes).is_ok();
            app.theme.user_theme_dir = themes_there.then_some(user_themes);
            app.cfg.conf_dir = Some(dir);
        }
    }

    //? Set custom themes directory from command line if provided
    app.theme.custom_theme_dir = cli.themes_dir.clone();

    //? Config init
    app.init_config();
    app.print_reports();

    //? Fixtures; before the terminal is set up, so that a bad one is reported plainly
    match (
        Replay::from_env().transpose(),
        Recorder::from_env().transpose(),
    ) {
        (Ok(replay), Ok(record)) => (app.replay, app.record) = (replay, record),
        (Err(e), _) | (_, Err(e)) => {
            cli::error(&mut out, &e);
            std::process::exit(1);
        }
    }

    //? Try to find and set a UTF-8 locale (it decides strftime's output for the clock)
    // SAFETY: setlocale with an empty, NUL-terminated string.
    unsafe {
        setlocale(LC_ALL, c"".as_ptr());
        // Linux's btop formats the clock with std::put_time, which stays in the "C" locale: %X is 19:16:02
        #[cfg(target_os = "linux")]
        setlocale(LC_TIME, c"C".as_ptr());
    }

    //? Setup signal handlers for CTRL-C, CTRL-Z, resume and terminal resize; before the terminal is taken, so that whatever
    //? ends rtop gives it back
    input::init();
    handle_signals();
    handle_panics();
    if app.cfg.own {
        ending::start_keeper();
    }

    //? Initialize terminal and set options
    if !app.term.init(app.cfg.get_b("disable_mouse")) {
        app.reports.extend(app.cfg.save_on_exit().err());
        app.print_reports();
        ending::say_nothing();
        eprintln!(
            "\x1b[1;91mERROR: \x1b[1;97mNo tty detected!\nrtop needs an interactive shell to run.\x1b[0m"
        );
        std::process::exit(1);
    }

    //? configure_tty_mode
    if let Some(t) = cli.force_tty {
        app.cfg.set_b("tty_mode", t);
    } else if app.cfg.get_b("force_tty")
        || (!cfg!(target_os = "macos") && app.term.current_tty.starts_with("/dev/tty"))
    {
        // force_tty from the config, or (not on macOS) a real tty detected
        app.cfg.set_b("tty_mode", true);
    }

    //? Check for valid terminal dimensions
    {
        let mut t_count = 0;
        while app.term.width <= 0
            || app.term.width > 10000
            || app.term.height <= 0
            || app.term.height > 10000
        {
            sleep_ms(10);
            app.term.refresh(false);
            t_count += 1;
            if t_count == 100 {
                // btop's clean_quit(1): the config is loaded, so it is saved as on any other exit
                app.reports.extend(app.cfg.save_on_exit().err());
                app.term.restore(&app.theme.reset);
                app.print_reports();
                ending::say_nothing();
                eprintln!("\x1b[1;91mERROR: \x1b[1;97mFailed to get size of terminal!\x1b[0m");
                std::process::exit(1);
            }
        }
    }

    //? Platform dependent init
    // btop collects here before it knows the box's width, with Cpu::width at its default of 20
    let mut cpu = CpuCollector::new(&app.cfg, 20);
    app.gpu = GpuCollector::new(&app.cfg);
    app.shared = Shared::init(&cpu, &app.gpu.data);
    //? Init for namespace Mem: btop's Shared::init collects once, which decides has_swap
    let mut mem = MemCollector::new(&app.cfg);
    if let Some(replay) = app.replay.as_mut() {
        let mut to = Collectors {
            cpu: &mut cpu,
            gpu: &mut app.gpu.data,
            mem: &mut mem,
            net: &mut app.net,
            procs: &mut app.procs,
        };
        replay.init(&mut to, &mut app.shared);
    }
    app.cpu = Some(cpu);
    app.shared.has_swap = mem.has_swap;
    app.mem = Some(mem);

    let shown = app.cfg.get_s("shown_boxes").to_string();
    if !app.cfg.set_boxes(&shown, &app.shared) {
        app.cfg.set_default_boxes(&app.shared);
    }

    //? Update list of available themes and generate the selected theme
    app.theme.update_themes();
    app.theme.set_theme(&app.cfg);

    if let Err(e) = app.input.listen(0, terminal_gone) {
        app.term.restore(&app.theme.reset);
        ending::say_nothing();
        eprintln!("\x1b[1;91mERROR: \x1b[1;97mCannot read the keys: {e}\x1b[0m");
        std::process::exit(1);
    }
    //? Calculate sizes of all boxes
    let presets = app.cfg.get_s("presets").to_string();
    app.cfg.presets_valid(&presets);
    if let Some(p) = cli.preset {
        let idx = (p as i32).min(app.cfg.preset_list.len() as i32 - 1);
        app.cfg.current_preset = Some(idx);
        let preset = app.cfg.preset_list[idx as usize].clone();
        let (term, shared) = (&app.term, &app.shared);
        app.cfg.apply_preset(&preset, term, shared);
    }

    {
        let [x, y] = Term::get_min_size(app.cfg.get_s("shown_boxes"), &app.shared);
        if app.term.height < y || app.term.width < x {
            app.term_resize(true);
            RESIZED.store(false, Ordering::SeqCst);
        }
    }

    app.calc_sizes();

    //? Print out box outlines
    {
        let term_sync = app.cfg.get_b("terminal_sync");
        let d = &app.draw;
        cout(&format!(
            "{}{}{}{}{}{}",
            if term_sync { term::SYNC_START } else { "" },
            d.cpu.box_,
            d.mem.box_,
            d.net.box_,
            d.proc_.box_,
            if term_sync { term::SYNC_END } else { "" }
        ));
    }

    //? ------------------------------------------------ MAIN LOOP ----------------------------------------------------

    if let Some(u) = cli.updates {
        app.cfg.set_i("update_ms", u as i32);
    }
    let mut update_ms = app.cfg.get_i("update_ms") as u64;
    let mut future_time = time_ms();

    loop {
        if SHOULD_QUIT.load(Ordering::SeqCst) {
            app.clean_quit(0);
        } else if app.sleep_or_resume() {
            app.term_resize(true);
        }
        //? Hot reload config from SIGUSR2
        else if RELOAD_CONF.swap(false, Ordering::SeqCst) {
            app.reports.clear();
            app.init_config();
            if app.cfg.shows_missing_gpu(&app.shared) {
                app.cfg.set_default_boxes(&app.shared);
            }
            app.theme.update_themes();
            app.theme.set_theme(&app.cfg);
            {
                let env = Env {
                    cfg: &app.cfg,
                    theme: &app.theme,
                    shared: &app.shared,
                    term_width: app.term.width,
                    term_height: app.term.height,
                };
                draw::banner_gen(&mut app.draw.banner, &env, 0, 0, false, true);
            }
            RESIZED.store(true, Ordering::SeqCst);
        }

        //? Make sure terminal size hasn't changed (in case of SIGWINCH not working properly)
        app.term_resize(RESIZED.load(Ordering::SeqCst));

        //? Trigger secondary thread to redraw if terminal has been resized
        if RESIZED.load(Ordering::SeqCst) {
            app.calc_sizes();
            app.update_clock(true);
            RESIZED.store(false, Ordering::SeqCst);
            if app.menu.active {
                app.menu_process("");
            } else {
                app.run("all", true, true);
            }
        }

        //? Update clock if needed
        if app.update_clock(false) && !app.menu.active {
            app.run("clock", false, false);
        }

        //? Start secondary collect & draw thread at the interval set by <update_ms> config value
        let begin = time_ms();
        if begin >= future_time && !RESIZED.load(Ordering::SeqCst) {
            let cpu_time = usage::cpu_time();
            app.run("all", false, false);
            app.usage.updated(cpu_time);
            update_ms = app.cfg.get_i("update_ms") as u64;
            future_time = next_update(begin, time_ms(), update_ms);
        }

        // rtop's own panel counts the seconds
        if app.menu.about_is_old() {
            app.menu_process("");
        }

        //? Loop over input polling and input action processing
        let mut current_time = time_ms();
        while current_time < future_time {
            //? Check for external clock changes and for changes to the update timer
            if update_ms != app.cfg.get_i("update_ms") as u64 {
                update_ms = app.cfg.get_i("update_ms") as u64;
                future_time = time_ms() + update_ms;
            } else if future_time - current_time > update_ms {
                future_time = current_time;
            }
            //? Poll for input and process any input detected
            else if app.input.poll(1000.min(future_time - current_time)) {
                app.handle_input();
            }
            //? Break the loop at 1000ms intervals or if input polling was interrupted
            else {
                break;
            }
            current_time = time_ms();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static INSIDE: AtomicI32 = AtomicI32::new(0);
    static DEEPEST: AtomicI32 = AtomicI32::new(0);
    static CALLS: AtomicI32 = AtomicI32::new(0);

    extern "C" fn raises_the_other(signal: c_int) {
        let inside = INSIDE.fetch_add(1, Ordering::SeqCst) + 1;
        DEEPEST.fetch_max(inside, Ordering::SeqCst);
        if CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
            // SAFETY: a signal to this thread, whose handler is this function.
            unsafe { raise(sig::SIGUSR1 + sig::SIGUSR2 - signal) };
        }
        INSIDE.fetch_sub(1, Ordering::SeqCst);
    }

    #[test]
    fn a_signal_waits_for_the_handler_of_another() {
        let handler = raises_the_other as extern "C" fn(c_int) as usize;
        let before = [sig::SIGUSR1, sig::SIGUSR2].map(|s| (s, set_signal(s, handler)));
        // SAFETY: as above.
        unsafe { raise(sig::SIGUSR1) };
        for (s, handler) in before {
            set_signal(s, handler);
        }
        let seen = (CALLS.load(Ordering::SeqCst), DEEPEST.load(Ordering::SeqCst));
        assert_eq!(seen, (2, 1), "calls, and handlers on top of each other");
    }

    #[test]
    fn an_update_is_part_of_the_interval_and_leaves_time_for_keys() {
        for (took, next) in [(0, 200), (17, 200), (100, 200), (101, 201), (300, 400)] {
            assert_eq!(
                next_update(1000, 1000 + took, 200),
                1000 + next,
                "{took} ms"
            );
        }
        // the system's clock was set back during the update
        assert_eq!(next_update(5000, 1000, 200), 5200);
    }
}
