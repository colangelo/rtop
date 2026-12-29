// Port of btop_input.cpp and btop_input.hpp (btop v1.4.8).
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! Reading keys. btop waits in `pselect()` and is woken by a SIGUSR1 sent by `Input::interrupt()`; rtop waits in
//! `poll()` on two pipes: the signal handlers write to one, which wakes it the same way, and `read_keys` to the other.
//! btop collects and draws on a thread of its own, so that its main loop takes a key at once, and the next one waits in the
//! terminal. rtop does that work in the main loop, so here the reading has the thread.
//! `Input::process` and the menu calls it makes are methods of `App`, which owns what btop keeps in globals.

use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_short, c_void};
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use crate::App;
use crate::config::PresetCycle;
use crate::menu::{Action, MenuCtx, Menus, processes};
use crate::shared::gpu_support;
use crate::tools::{cout, isint, term, ulen};

/// btop_input.hpp `Mouse_loc`: a place on screen that acts as a key
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseLoc {
    pub line: i32,
    pub col: i32,
    pub height: i32,
    pub width: i32,
}

impl MouseLoc {
    pub const fn new(line: i32, col: i32, height: i32, width: i32) -> Self {
        Self {
            line,
            col,
            height,
            width,
        }
    }

    fn contains(&self, col: i32, line: i32) -> bool {
        col >= self.col
            && col < self.col + self.width
            && line >= self.line
            && line < self.line + self.height
    }
}

/// btop_input.cpp `Key_escapes`: key codes to readable values
const KEY_ESCAPES: &[(&str, &str)] = &[
    ("\x1b", "escape"),
    ("\x12", "ctrl_r"),
    ("\n", "enter"),
    (" ", "space"),
    ("\x7f", "backspace"),
    ("\x08", "backspace"),
    ("[A", "up"),
    ("OA", "up"),
    ("[B", "down"),
    ("OB", "down"),
    ("[D", "left"),
    ("OD", "left"),
    ("[C", "right"),
    ("OC", "right"),
    ("[2~", "insert"),
    ("[4h", "insert"),
    ("[3~", "delete"),
    ("[P", "delete"),
    ("[H", "home"),
    ("[1~", "home"),
    ("[F", "end"),
    ("[4~", "end"),
    ("[5~", "page_up"),
    ("[6~", "page_down"),
    ("\t", "tab"),
    ("[Z", "shift_tab"),
    ("OP", "f1"),
    ("OQ", "f2"),
    ("OR", "f3"),
    ("OS", "f4"),
    ("[15~", "f5"),
    ("[17~", "f6"),
    ("[18~", "f7"),
    ("[19~", "f8"),
    ("[20~", "f9"),
    ("[21~", "f10"),
    ("[23~", "f11"),
    ("[24~", "f12"),
];

/// The number of keys btop remembers
const HISTORY: usize = 50;

/// `std::stoi` on the digits at the start of `s`
fn stoi(s: &str) -> Option<i32> {
    let s = s.trim_start();
    let sign = usize::from(s.starts_with(['-', '+']));
    let digits = s[sign..].bytes().take_while(u8::is_ascii_digit).count();
    s[..sign + digits].parse().ok()
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

const POLLIN: c_short = 0x0001;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
#[cfg(target_os = "macos")]
const O_NONBLOCK: c_int = 0x0004;
#[cfg(not(target_os = "macos"))]
const O_NONBLOCK: c_int = 0o4000;

unsafe extern "C" {
    #[cfg(target_os = "macos")]
    fn poll(fds: *mut PollFd, nfds: std::ffi::c_uint, timeout: c_int) -> c_int;
    #[cfg(not(target_os = "macos"))]
    fn poll(fds: *mut PollFd, nfds: std::ffi::c_ulong, timeout: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
}

static WAKE_READ: AtomicI32 = AtomicI32::new(-1);
static WAKE_WRITE: AtomicI32 = AtomicI32::new(-1);

/// Create the self-pipe. Call once before installing signal handlers.
pub fn init() {
    let mut fds = [-1 as c_int; 2];
    // SAFETY: pipe writes two fds into the array; fcntl only changes their flags.
    unsafe {
        if pipe(fds.as_mut_ptr()) == 0 {
            for fd in fds {
                let fl = fcntl(fd, F_GETFL);
                fcntl(fd, F_SETFL, fl | O_NONBLOCK);
            }
            WAKE_READ.store(fds[0], Ordering::SeqCst);
            WAKE_WRITE.store(fds[1], Ordering::SeqCst);
        }
    }
}

/// `Input::interrupt()`: wake a waiting `poll`. Async-signal-safe (one write(2)).
pub fn interrupt() {
    let fd = WAKE_WRITE.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = 1u8;
        // SAFETY: writing one byte from a valid buffer; the fd is non-blocking.
        unsafe {
            write(fd, (&b as *const u8).cast(), 1);
        }
    }
}

/// rtop is about to sleep, sleeps, or has not set the terminal up again: the keys are the shell's
static ASLEEP: AtomicBool = AtomicBool::new(false);

/// Leave the keys alone, or read them again. A reading from the background stops the whole program (SIGTTIN), and what was
/// typed at the shell may still wait there when rtop wakes
pub fn sleeps(yes: bool) {
    ASLEEP.store(yes, Ordering::SeqCst);
}

/// What `read_keys` has for the main loop: a byte in the pipe for each reading, which the channel then hands over
struct Keys {
    ready: PipeReader,
    readings: Receiver<Vec<u8>>,
}

/// Readings without a byte in them, 10 ms apart, after which the terminal is gone
const GONE: u32 = 20;

/// Read <fd>, a terminal in raw mode, until it is gone. As in btop one reading is taken at once, also while the boxes are
/// collected and drawn, and what comes before the main loop has it stays in the terminal and is then read as one: so keys
/// typed a moment apart count one by one, a paste stays a paste, and a held key does not run on after its release.
fn read_keys(fd: c_int, mut ready: PipeWriter, readings: &SyncSender<Vec<u8>>) {
    let mut empty = 0;
    while empty < GONE {
        let mut fds = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: fds is one valid pollfd struct.
        if unsafe { poll(&mut fds, 1, -1) } <= 0 {
            continue;
        }
        if ASLEEP.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let mut input = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            // SAFETY: reading into a local buffer.
            let count = unsafe { read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            input.extend_from_slice(&buf[..count.max(0) as usize]);
            // Only a full buffer can have left something. After fg the shell's line mode may still be on for a moment, and
            // there a second read would wait for the next line
            // SAFETY: fds is one valid pollfd struct.
            if count < buf.len() as isize || unsafe { poll(&mut fds, 1, 0) } <= 0 {
                break;
            }
        }
        // input was announced and none is there
        if input.is_empty() {
            empty += 1;
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        empty = 0;
        if ready.write_all(&[1]).is_err() || readings.send(input).is_err() {
            return;
        }
    }
}

pub struct Input {
    pub(crate) input: Vec<u8>,
    keys: Option<Keys>,
    /// Mouse column and line position
    pub mouse_pos: [i32; 2],
    /// Last entered keys
    pub history: VecDeque<String>,
    /// The scroll bar of the process list is being dragged
    pub dragging_scroll: bool,
    /// `Input::process`'s static: when `+` or `-` was pressed last
    last_press: u64,
}

impl Default for Input {
    fn default() -> Self {
        Self {
            input: Vec::new(),
            keys: None,
            mouse_pos: [0; 2],
            history: std::iter::repeat_n(String::new(), HISTORY).collect(),
            dragging_scroll: false,
            last_press: 0,
        }
    }
}

impl Input {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start to read the keys from <fd>. <gone> is called when that terminal is no longer there
    pub fn listen(&mut self, fd: c_int, gone: fn()) -> std::io::Result<()> {
        let (ready, announce) = std::io::pipe()?;
        let (hand_over, readings) = sync_channel(0);
        std::thread::Builder::new()
            .name("keys".to_string())
            .stack_size(64 * 1024)
            .spawn(move || {
                read_keys(fd, announce, &hand_over);
                gone();
            })?;
        self.keys = Some(Keys { ready, readings });
        Ok(())
    }

    /// Poll keyboard & mouse input for <timeout> ms and return input availability as a bool
    pub fn poll(&mut self, timeout: u64) -> bool {
        let wake = WAKE_READ.load(Ordering::Relaxed);
        // poll passes over a negative fd
        let ready = self.keys.as_ref().map_or(-1, |keys| keys.ready.as_raw_fd());
        let mut fds = [
            PollFd {
                fd: ready,
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: wake,
                events: POLLIN,
                revents: 0,
            },
        ];
        let n = if wake >= 0 { 2 } else { 1 };
        let timeout = timeout.min(i32::MAX as u64) as c_int;
        // SAFETY: fds holds n valid pollfd structs.
        let rc = unsafe { poll(fds.as_mut_ptr(), n, timeout) };
        if rc <= 0 {
            return false;
        }
        if n == 2 && fds[1].revents != 0 {
            let mut buf = [0u8; 64];
            // SAFETY: draining the non-blocking pipe into a local buffer.
            while unsafe { read(wake, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
            return false;
        }
        let Some(keys) = &mut self.keys else {
            return false;
        };
        if fds[0].revents & POLLIN == 0 || keys.ready.read_exact(&mut [0]).is_err() {
            // the reader has ended, and main quits as <gone> told it to: do not poll its closed pipe until then
            if fds[0].revents != 0 {
                self.keys = None;
            }
            return false;
        }
        self.input = keys.readings.recv().unwrap_or_default();
        true
    }

    /// Get a key or mouse action from input. `mouse_mappings` are the menu's while a menu is open. As in btop a mouse that
    /// moves with its button held presses what it moves over, where <drag_presses>.
    pub fn get(
        &mut self,
        proc_filtering: bool,
        mouse_mappings: &HashMap<String, MouseLoc>,
        drag_presses: bool,
    ) -> String {
        let input = std::mem::take(&mut self.input);
        let mut key = String::from_utf8_lossy(&input).into_owned();
        if key.is_empty() {
            return key;
        }
        //? Remove escape code prefix if present
        if key.len() > 1 && key.starts_with('\x1b') {
            key.remove(0);
        }

        //? Detect if input is a mouse event.
        if key.starts_with("[<") {
            let (event, rest) = if key.starts_with("[<0;") && key.contains('M') {
                ("mouse_click", &key[4..])
            } else if let Some(rest) = key.strip_prefix("[<32;") {
                ("mouse_drag", rest)
            } else if key.starts_with("[<0;") && key.ends_with('m') {
                ("mouse_release", &key[4..])
            } else if let Some(rest) = key.strip_prefix("[<64;") {
                ("mouse_scroll_up", rest)
            } else if let Some(rest) = key.strip_prefix("[<65;") {
                ("mouse_scroll_down", rest)
            } else {
                ("", "")
            };

            if proc_filtering {
                return if event == "mouse_click" {
                    event.to_string()
                } else {
                    String::new()
                };
            }

            //? Get column and line position of mouse and check for any actions mapped to current position
            let mut mapped = String::new();
            if !event.is_empty() {
                let (col, line) = rest.split_once(';').unwrap_or((rest, rest));
                if let (Some(col), Some(line)) = (stoi(col), stoi(line)) {
                    self.mouse_pos = [col, line];
                    mapped = event.to_string();
                    if event == "mouse_click" || (event == "mouse_drag" && drag_presses) {
                        let hit = mouse_mappings.iter().find(|(_, p)| p.contains(col, line));
                        if let Some((name, _)) = hit {
                            mapped = name.clone();
                        }
                    }
                }
            }
            key = mapped;
        } else if let Some((_, name)) = KEY_ESCAPES.iter().find(|(code, _)| *code == key) {
            key = name.to_string();
        } else if ulen(&key) > 1 {
            key.clear();
        }

        if !key.is_empty() {
            self.history.push_back(key.clone());
            self.history.pop_front();
        }
        key
    }

    /// The step of `+` and `-` on the update timer: 1000 ms once the whole history is that key, pressed in quick
    /// succession
    fn repeating(&self, key: &str, now: u64) -> bool {
        self.last_press >= now.saturating_sub(200) && self.history.iter().all(|k| k == key)
    }
}

impl App {
    /// A key from the main loop: `Menu::active ? Menu::process(Input::get()) : Input::process(Input::get())`
    pub(crate) fn handle_input(&mut self) {
        let mappings = if self.menu.active {
            &self.menu.mouse_mappings
        } else {
            &self.draw.mouse_mappings
        };
        let filtering = self.cfg.get_b("proc_filtering");
        let key = self
            .input
            .get(filtering, mappings, self.menu.drag_presses());
        if self.menu.active {
            self.menu_process(&key);
        } else {
            self.process(&key);
        }
    }

    /// `Menu::process`
    pub(crate) fn menu_process(&mut self, key: &str) {
        self.with_menu(|menu, ctx| menu.process(ctx, key));
    }

    /// `Menu::show`
    fn menu_show(&mut self, which: Menus) {
        self.menu_show_signal(which, -1);
    }

    /// `Menu::show` with the signal to send
    pub(crate) fn menu_show_signal(&mut self, which: Menus, signal: i32) {
        self.with_menu(|menu, ctx| menu.show(ctx, which, signal));
    }

    fn with_menu(&mut self, f: impl FnOnce(&mut crate::menu::Menu, &mut MenuCtx) -> Action) {
        let env = crate::draw::Env {
            cfg: &self.cfg,
            theme: &self.theme,
            shared: &self.shared,
            term_width: self.term.width,
            term_height: self.term.height,
        };
        let mut ctx = MenuCtx {
            env: &env,
            banner: &mut self.draw.banner,
            pause_output: &mut self.runner.pause_output,
            detailed_name: &self.procs.list.detailed.entry.name,
            processes: &mut *processes(self.replay.is_some()),
            usage: &self.usage,
        };
        let action = f(&mut self.menu, &mut ctx);
        self.menu_action(action);
    }

    /// What `Menu::process` asked for
    pub(crate) fn menu_action(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::RunAll => self.run("all", true, true),
            //? Runner::run("overlay")
            Action::Overlay => {
                let (start, end) = if self.cfg.get_b("terminal_sync") {
                    (term::SYNC_START, term::SYNC_END)
                } else {
                    ("", "")
                };
                cout(&format!("{start}{}{end}", self.menu.overlay));
            }
            Action::Quit => self.clean_quit(0),
            Action::Options => self.options_menu(),
        }
    }

    /// Recalculate and redraw after the set of boxes changed
    fn redraw_boxes(&mut self) {
        self.calc_sizes();
        self.update_clock(true);
        self.run("all", false, true);
    }

    /// `Input::process`: actions for input <key>
    pub(crate) fn process(&mut self, key: &str) {
        if key.is_empty() {
            return;
        }
        let filtering = self.cfg.get_b("proc_filtering");
        let vim_keys = self.cfg.get_b("vim_keys");
        let help_key = if vim_keys { "H" } else { "h" };

        //? Global input actions
        if !filtering {
            match key {
                "q" => self.clean_quit(0),
                "escape" | "m" => return self.menu_show(Menus::Main),
                "f1" | "?" => return self.menu_show(Menus::Help),
                _ if key == help_key => return self.menu_show(Menus::Help),
                "f2" | "o" => return self.menu_show(Menus::Options),
                // the key, or a click on the version
                "v" | "about" if self.menu.own => return self.menu_show(Menus::About),
                _ if key.len() == 1 && isint(key) => return self.toggle_box_key(key),
                "p" | "P" if self.cfg.get_s("disable_presets") != "All" => {
                    return self.cycle_preset(key);
                }
                "ctrl_r" => {
                    crate::RELOAD_CONF.store(true, Ordering::SeqCst);
                    interrupt();
                    return;
                }
                "mouse_release" => {
                    self.input.dragging_scroll = false;
                    return;
                }
                _ => {}
            }
        }

        //? Input actions for proc box
        if self.draw.proc_.shown && self.process_proc(key) {
            return;
        }

        //? Input actions for cpu box
        if self.draw.cpu.shown {
            let update_ms = self.cfg.get_i("update_ms");
            let now = crate::time_ms();
            let step = if (key == "+" || key == "=") && update_ms <= 86_399_900 {
                let fast = update_ms <= 86_399_000 && self.input.repeating("+", now);
                Some(if fast { 1000 } else { 100 })
            } else if key == "-" && update_ms >= 200 {
                let fast = update_ms >= 2000 && self.input.repeating("-", now);
                Some(if fast { -1000 } else { -100 })
            } else {
                None
            };
            if let Some(step) = step {
                self.cfg.set_i("update_ms", update_ms + step);
                self.input.last_press = now;
                self.run("cpu", true, true);
                return;
            }
        }

        //? Input actions for mem box
        if self.draw.mem.shown {
            match key {
                "i" => {
                    self.cfg.flip("io_mode");
                    return self.run("mem", true, true);
                }
                "d" => {
                    self.cfg.flip("show_disks");
                    self.calc_sizes();
                    return self.run("mem", false, true);
                }
                _ => {}
            }
        }

        //? Input actions for net box
        if self.draw.net.shown
            && let Some(no_update) = self.net.process(key, &mut self.cfg)
        {
            self.run("net", no_update, true);
        }
    }

    /// Keys 1 to 0: show or hide a box
    fn toggle_box_key(&mut self, key: &str) {
        let int_key: i32 = key.parse().unwrap_or(-1);
        let bx = if gpu_support() {
            let count = self.shared.gpu_count;
            if (int_key == 0 && count < 5) || (int_key >= 5 && int_key - 4 > count) {
                return;
            }
            [
                "gpu5", "cpu", "mem", "net", "proc", "gpu0", "gpu1", "gpu2", "gpu3", "gpu4",
            ]
            .get(int_key as usize)
        } else {
            if int_key == 0 || int_key > 4 {
                return;
            }
            ["", "cpu", "mem", "net", "proc"].get(int_key as usize)
        };
        let Some(bx) = bx else { return };
        if !self.cfg.toggle_box(bx, &self.term, &self.shared) {
            return self.menu_show(Menus::SizeError);
        }
        self.cfg.current_preset = None;
        self.redraw_boxes();
    }

    /// `p` and `P`: the next or the previous preset
    fn cycle_preset(&mut self, key: &str) {
        match self.cfg.cycle_preset(key == "p", &self.term, &self.shared) {
            PresetCycle::Unchanged => {}
            PresetCycle::SizeError => self.menu_show(Menus::SizeError),
            PresetCycle::Applied => self.redraw_boxes(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TERMINAL_GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// What is typed while the main loop is busy: the first reading is taken at once, the rest waits in the terminal and
    /// is then one, as in btop. The end of the terminal is noticed
    #[test]
    fn keys_typed_while_the_main_loop_is_busy() {
        // a pipe that gives nothing when it is empty stands in for the terminal
        let (terminal, mut typed) = std::io::pipe().unwrap();
        let fd = terminal.as_raw_fd();
        // SAFETY: only the flags of our own fd change.
        unsafe { fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK) };
        let mut input = Input::new();
        let gone = || TERMINAL_GONE.store(true, Ordering::SeqCst);
        input.listen(fd, gone).unwrap();
        for (burst, want) in [
            (vec!["j", "j"], ["j", "j"]),
            (vec!["\x1b[B", "\x1b[B"], ["down", "down"]),
            (vec!["\x1b", "q"], ["escape", "q"]),
            // the second and third are one reading, which is no key
            (vec!["j", "k", "l"], ["j", ""]),
            (vec!["f", "a paste"], ["f", ""]),
        ] {
            for key in &burst {
                typed.write_all(key.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
            for want in want {
                assert!(input.poll(2000), "{burst:?}");
                assert_eq!(input.get(false, &HashMap::new(), true), want, "{burst:?}");
            }
            assert!(!input.poll(0), "{burst:?}");
        }
        assert!(!TERMINAL_GONE.load(Ordering::SeqCst));
        drop(typed);
        for _ in 0..200 {
            if TERMINAL_GONE.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(TERMINAL_GONE.load(Ordering::SeqCst));
        assert!(!input.poll(0));
    }

    fn get(input: &mut Input, bytes: &str, mappings: &HashMap<String, MouseLoc>) -> String {
        input.input = bytes.as_bytes().to_vec();
        input.get(false, mappings, true)
    }

    #[test]
    fn keys_decode_as_btop_does() {
        let mut input = Input::new();
        let none = HashMap::new();
        for (code, name) in KEY_ESCAPES {
            // The terminal sends the sequences with their escape prefix
            let sent = if code.len() > 1 {
                format!("\x1b{code}")
            } else {
                code.to_string()
            };
            assert_eq!(get(&mut input, &sent, &none), *name, "{code:?}");
        }
        for (sent, want) in [
            ("m", "m"),
            ("H", "H"),
            ("é", "é"),
            ("ab", ""),
            ("\x1b[9999~", ""),
            ("\x1bx", "x"),
        ] {
            assert_eq!(get(&mut input, sent, &none), want, "{sent:?}");
        }
        assert_eq!(input.history.len(), HISTORY);
        assert_eq!(input.history.back().map(String::as_str), Some("x"));
    }

    #[test]
    fn mouse_events_decode_as_btop_does() {
        let mut input = Input::new();
        let mappings = HashMap::from([("m".to_string(), MouseLoc::new(1, 11, 1, 4))]);
        for (sent, want) in [
            ("\x1b[<0;5;7M", "mouse_click"),
            ("\x1b[<0;11;1M", "m"),
            ("\x1b[<0;14;1M", "m"),
            ("\x1b[<0;15;1M", "mouse_click"),
            ("\x1b[<32;12;1M", "m"),
            ("\x1b[<0;12;1m", "mouse_release"),
            ("\x1b[<64;3;4M", "mouse_scroll_up"),
            ("\x1b[<65;3;4M", "mouse_scroll_down"),
            ("\x1b[<2;3;4M", ""),
            ("\x1b[<0;x;4M", ""),
        ] {
            assert_eq!(get(&mut input, sent, &mappings), want, "{sent:?}");
        }
        get(&mut input, "\x1b[<64;30;9M", &mappings);
        assert_eq!(input.mouse_pos, [30, 9]);
        input.input = b"\x1b[<0;1;1M".to_vec();
        assert_eq!(input.get(true, &mappings, true), "mouse_click");
        // Where only a click counts, the same movement presses nothing
        for (sent, want) in [("\x1b[<32;12;1M", "mouse_drag"), ("\x1b[<0;12;1M", "m")] {
            input.input = sent.as_bytes().to_vec();
            assert_eq!(input.get(false, &mappings, false), want, "{sent:?}");
        }
    }

    #[test]
    fn repeating_needs_a_full_history_and_quick_presses() {
        let mut input = Input::new();
        let none = HashMap::new();
        input.last_press = 1000;
        get(&mut input, "+", &none);
        assert!(!input.repeating("+", 1100));
        for _ in 0..HISTORY {
            get(&mut input, "+", &none);
        }
        assert!(input.repeating("+", 1200));
        assert!(!input.repeating("+", 1201));
    }
}
