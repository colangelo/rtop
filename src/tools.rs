// Port of btop_tools.cpp and btop_tools.hpp (btop v1.4.8)
// Contains code from btop-rust src/terminal.rs (the termios, winsize and ioctl FFI declarations and constants).
// Copyright 2021 Aristocratos, 2026 Ēriks Remess, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

// Ported btop API that later milestones call (Fx/Mv/Term codes, string helpers, config tables).
#![allow(dead_code)]

//! Escape codes (`fx`, `mv`), the terminal (`term`) and the string helpers of btop's `Tools` namespace.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_void};
use std::io::Write;

use crate::config::Config;
use crate::widechar_width::NOT_ONE;

//* Collection of escape codes for text style and formatting
pub mod fx {
    /// Escape sequence start
    pub const E: &str = "\x1b[";
    /// Bold on/off
    pub const B: &str = "\x1b[1m";
    /// Bold off
    pub const UB: &str = "\x1b[22m";
    /// Dark on
    pub const D: &str = "\x1b[2m";
    /// Dark off
    pub const UD: &str = "\x1b[22m";
    /// Italic on
    pub const I: &str = "\x1b[3m";
    /// Italic off
    pub const UI: &str = "\x1b[23m";
    /// Underline on
    pub const UL: &str = "\x1b[4m";
    /// Underline off
    pub const UUL: &str = "\x1b[24m";
    /// Blink on
    pub const BL: &str = "\x1b[5m";
    /// Blink off
    pub const UBL: &str = "\x1b[25m";
    /// Strike/crossed-out on
    pub const S: &str = "\x1b[9m";
    /// Strike/crossed-out off
    pub const US: &str = "\x1b[29m";
    /// Reset foreground/background color and text effects.
    /// btop's `Fx::reset` (reset_base plus the theme's fg and bg) lives in `Theme::reset`.
    pub const RESET_BASE: &str = "\x1b[0m";
}

//* Collection of escape codes and functions for cursor manipulation
pub mod mv {
    /// Move cursor to <line>, <column>
    pub fn to(line: i32, col: i32) -> String {
        format!("\x1b[{line};{col}f")
    }
    /// Move cursor right <x> columns
    pub fn r(x: i32) -> String {
        format!("\x1b[{x}C")
    }
    /// Move cursor left <x> columns
    pub fn l(x: i32) -> String {
        format!("\x1b[{x}D")
    }
    /// Move cursor up x lines
    pub fn u(x: i32) -> String {
        format!("\x1b[{x}A")
    }
    /// Move cursor down x lines
    pub fn d(x: i32) -> String {
        format!("\x1b[{x}B")
    }
    /// Save cursor position
    pub const SAVE: &str = "\x1b[s";
    /// Restore saved cursor position
    pub const RESTORE: &str = "\x1b[u";
}

//? ------------------------------------------------- FFI --------------------------------------------------------------

const STDIN_FILENO: c_int = 0;
const STDOUT_FILENO: c_int = 1;
const TCSANOW: c_int = 0;
const O_RDONLY: c_int = 0;
#[cfg(target_os = "macos")]
const O_CLOEXEC: c_int = 0x0100_0000;
#[cfg(not(target_os = "macos"))]
const O_CLOEXEC: c_int = 0o2_000_000;

#[cfg(target_os = "macos")]
type TcFlag = c_ulong;
#[cfg(not(target_os = "macos"))]
type TcFlag = std::ffi::c_uint;

#[cfg(target_os = "macos")]
const ECHO: TcFlag = 0x0000_0008;
#[cfg(not(target_os = "macos"))]
const ECHO: TcFlag = 0x0000_0008;
#[cfg(target_os = "macos")]
const ICANON: TcFlag = 0x0000_0100;
#[cfg(not(target_os = "macos"))]
const ICANON: TcFlag = 0x0000_0002;
#[cfg(target_os = "macos")]
const VTIME: usize = 17;
#[cfg(not(target_os = "macos"))]
const VTIME: usize = 5;
#[cfg(target_os = "macos")]
const VMIN: usize = 16;
#[cfg(not(target_os = "macos"))]
const VMIN: usize = 6;
#[cfg(target_os = "macos")]
const TIOCGWINSZ: c_ulong = 0x4008_7468;
#[cfg(not(target_os = "macos"))]
const TIOCGWINSZ: c_ulong = 0x5413;

#[repr(C)]
#[derive(Clone, Copy)]
#[cfg(target_os = "macos")]
pub struct Termios {
    c_iflag: TcFlag,
    c_oflag: TcFlag,
    c_cflag: TcFlag,
    c_lflag: TcFlag,
    c_cc: [u8; 20],
    c_ispeed: c_ulong,
    c_ospeed: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[cfg(not(target_os = "macos"))]
pub struct Termios {
    c_iflag: TcFlag,
    c_oflag: TcFlag,
    c_cflag: TcFlag,
    c_lflag: TcFlag,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: TcFlag,
    c_ospeed: TcFlag,
}

impl Termios {
    /// Give the terminal these options
    pub fn apply(&self) {
        // SAFETY: tcsetattr only reads the struct, which tcgetattr filled.
        unsafe {
            tcsetattr(STDIN_FILENO, TCSANOW, self);
        }
    }
}

/// Whether another job, as the shell, has the terminal. One that is gone belongs to nobody
pub fn in_background() -> bool {
    // SAFETY: both only take and give numbers.
    unsafe {
        let job = tcgetpgrp(STDIN_FILENO);
        job != -1 && job != getpgrp()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinSize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

/// `struct tm` (same layout on macOS and glibc).
#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

unsafe extern "C" {
    fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
    fn tcgetpgrp(fd: c_int) -> c_int;
    fn getpgrp() -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn isatty(fd: c_int) -> c_int;
    fn ttyname(fd: c_int) -> *const c_char;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn time(t: *mut i64) -> i64;
    fn localtime_r(t: *const i64, tm: *mut Tm) -> *mut Tm;
    fn strftime(s: *mut c_char, max: usize, format: *const c_char, tm: *const Tm) -> usize;
    fn gethostname(name: *mut c_char, len: usize) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
}

//* Collection of escape codes and functions for terminal manipulation
pub mod term {
    pub const HIDE_CURSOR: &str = "\x1b[?25l";
    pub const SHOW_CURSOR: &str = "\x1b[?25h";
    pub const ALT_SCREEN: &str = "\x1b[?1049h";
    pub const NORMAL_SCREEN: &str = "\x1b[?1049l";
    pub const CLEAR: &str = "\x1b[2J\x1b[0;0f";
    pub const CLEAR_END: &str = "\x1b[0J";
    pub const CLEAR_BEGIN: &str = "\x1b[1J";
    /// Enable reporting of mouse position on click and release. btop asks for 1015 too, before 1006, and reads only the
    /// format of 1006. A multiplexer that shows a pane again may give the two back the other way round;
    /// 1015 then counts, and every click is lost. So rtop asks only for the one it reads
    pub const MOUSE_ON: &str = "\x1b[?1002h\x1b[?1006h";
    pub const MOUSE_OFF: &str = "\x1b[?1002l\x1b[?1015l\x1b[?1006l";
    /// Enable reporting of mouse position at any movement
    pub const MOUSE_DIRECT_ON: &str = "\x1b[?1003h";
    pub const MOUSE_DIRECT_OFF: &str = "\x1b[?1003l";
    /// Start of terminal synchronized output
    pub const SYNC_START: &str = "\x1b[?2026h";
    /// End of terminal synchronized output
    pub const SYNC_END: &str = "\x1b[?2026l";
}

/// btop's `Term` namespace state.
pub struct Term {
    pub initialized: bool,
    pub width: i32,
    pub height: i32,
    pub current_tty: String,
    initial_settings: Option<Termios>,
    uses_dev_tty: bool,
}

impl Default for Term {
    fn default() -> Self {
        Self::new()
    }
}

impl Term {
    pub const fn new() -> Self {
        Self {
            initialized: false,
            width: 0,
            height: 0,
            current_tty: String::new(),
            initial_settings: None,
            uses_dev_tty: false,
        }
    }

    //* Toggle terminal input echo
    fn echo(on: bool) -> bool {
        // SAFETY: Termios is plain old data; tcgetattr fills it before it is read.
        unsafe {
            let mut settings: Termios = std::mem::zeroed();
            if tcgetattr(STDIN_FILENO, &mut settings) != 0 {
                return false;
            }
            if on {
                settings.c_lflag |= ECHO;
            } else {
                settings.c_lflag &= !ECHO;
            }
            tcsetattr(STDIN_FILENO, TCSANOW, &settings) == 0
        }
    }

    //* Toggle need for return key when reading input
    fn linebuffered(on: bool) -> bool {
        // SAFETY: as in echo().
        unsafe {
            let mut settings: Termios = std::mem::zeroed();
            if tcgetattr(STDIN_FILENO, &mut settings) != 0 {
                return false;
            }
            if on {
                settings.c_lflag |= ICANON;
            } else {
                settings.c_lflag &= !ICANON;
                // btop asks for 0 here, and a shell that a kill gives the terminal back to may keep that for good. `read_keys`
                // reads only what poll has announced, so 1 is as good
                settings.c_cc[VMIN] = 1;
                settings.c_cc[VTIME] = 0;
            }
            tcsetattr(STDIN_FILENO, TCSANOW, &settings) == 0
        }
    }

    /// Returns true if terminal has been resized and updates width and height
    pub fn refresh(&mut self, only_check: bool) -> bool {
        let mut wsize = WinSize::default();
        // SAFETY: TIOCGWINSZ writes a struct winsize through the pointer.
        let failed = self.uses_dev_tty
            || unsafe { ioctl(STDOUT_FILENO, TIOCGWINSZ, &mut wsize as *mut WinSize) } < 0
            || (wsize.ws_col == 0 && wsize.ws_row == 0);
        if failed {
            // SAFETY: open/ioctl/close on /dev/tty with a valid C string and winsize pointer.
            unsafe {
                let dev_tty = open(c"/dev/tty".as_ptr(), O_RDONLY | O_CLOEXEC);
                if dev_tty != -1 {
                    ioctl(dev_tty, TIOCGWINSZ, &mut wsize as *mut WinSize);
                    close(dev_tty);
                } else {
                    return false;
                }
            }
            self.uses_dev_tty = true;
        }
        if self.width != wsize.ws_col as i32 || self.height != wsize.ws_row as i32 {
            if !only_check {
                self.width = wsize.ws_col as i32;
                self.height = wsize.ws_row as i32;
            }
            return true;
        }
        false
    }

    /// Returns an array with the lowest possible width, height with current box config
    pub fn get_min_size(boxes: &str, shared: &crate::shared::Shared) -> [i32; 2] {
        use crate::draw::{cpu, gpu, mem, net, proc};
        let has_cpu = boxes.contains("cpu");
        let has_mem = boxes.contains("mem");
        let has_net = boxes.contains("net");
        let has_proc = boxes.contains("proc");
        let mut n_gpu = 0;
        if crate::shared::gpu_support() && shared.gpu_count > 0 {
            for i in '0'..='5' {
                n_gpu += boxes.contains(&format!("gpu{i}")) as i32;
            }
        }
        let mut width = 0;
        if has_mem || has_net {
            width = mem::MIN_WIDTH;
        }
        width += if has_proc { proc::MIN_WIDTH } else { 0 };
        if has_cpu && width < cpu::MIN_WIDTH {
            width = cpu::MIN_WIDTH;
        }
        if n_gpu != 0 && width < gpu::MIN_WIDTH {
            width = gpu::MIN_WIDTH;
        }

        let mut height = if has_cpu { cpu::MIN_HEIGHT } else { 0 };
        if has_proc {
            height += proc::MIN_HEIGHT;
        } else {
            height += (if has_mem { mem::MIN_HEIGHT } else { 0 })
                + (if has_net { net::MIN_HEIGHT } else { 0 });
        }
        for i in 0..n_gpu as usize {
            // btop indexes the offsets by the count, not by the panel number
            height += shared.gpu_b_height_offsets.get(i).copied().unwrap_or(0) + 4;
        }
        [width, height]
    }

    /// Check for a valid tty, save terminal options and set new options
    pub fn init(&mut self, disable_mouse: bool) -> bool {
        if !self.initialized {
            // SAFETY: isatty/ttyname/tcgetattr on stdin; ttyname's buffer is copied at once.
            unsafe {
                self.initialized = isatty(STDIN_FILENO) != 0;
                if self.initialized {
                    let mut initial: Termios = std::mem::zeroed();
                    tcgetattr(STDIN_FILENO, &mut initial);
                    self.initial_settings = Some(initial);
                    crate::ending::screen_taken(&initial);
                    let name = ttyname(STDIN_FILENO);
                    self.current_tty = if name.is_null() {
                        "unknown".to_string()
                    } else {
                        CStr::from_ptr(name).to_string_lossy().into_owned()
                    };
                }
            }
            if self.initialized {
                Self::echo(false);
                Self::linebuffered(false);
                self.refresh(false);
                let is_mouse_enabled = !disable_mouse;
                cout(&format!(
                    "{}{}{}",
                    term::ALT_SCREEN,
                    term::HIDE_CURSOR,
                    if is_mouse_enabled {
                        term::MOUSE_ON
                    } else {
                        term::MOUSE_OFF
                    }
                ));
            }
        }
        self.initialized
    }

    /// Restore terminal options. `reset` is btop's `Fx::reset` for the current theme.
    pub fn restore(&mut self, reset: &str) {
        if self.initialized {
            if let Some(initial) = &self.initial_settings {
                initial.apply();
            }
            cout(&format!(
                "{}{}{}{}{}",
                term::MOUSE_OFF,
                term::CLEAR,
                reset,
                term::NORMAL_SCREEN,
                term::SHOW_CURSOR
            ));
            self.initialized = false;
            crate::ending::screen_given_back();
        }
    }
}

/// `cout << s << flush`
pub fn cout(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(&to_bytes(s));
    let _ = out.flush();
}

/// Write straight to stdout with write(2); used from the signal path where std's lock may be held.
pub fn raw_write(s: &str) {
    let mut buf = s.as_bytes();
    while !buf.is_empty() {
        // SAFETY: writing an initialized byte slice to fd 1.
        let n = unsafe { write(STDOUT_FILENO, buf.as_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        buf = &buf[n as usize..];
    }
}

//? --------------------------------------------------- FUNCTIONS -----------------------------------------------------

/// A byte that is not part of a UTF-8 character, 0x80 to 0xff, stands in a string as this plus the byte: btop's strings
/// are bytes, and it prints such a byte as it is. The characters are the last ones of a private use area.
const LONE_BYTE: u32 = 0x0010_ff00;

/// The byte that <c> stands for
fn lone_byte(c: char) -> Option<u8> {
    u8::try_from((c as u32).wrapping_sub(LONE_BYTE))
        .ok()
        .filter(|b| *b >= 0x80)
}

/// Whether some bytes of <s> were not UTF-8. The C library's functions on characters refuse such a text
fn has_lone_bytes(s: &str) -> bool {
    // the first byte of the characters from U+100000 on
    s.as_bytes().contains(&0xf4) && s.chars().any(|c| lone_byte(c).is_some())
}

/// The string of a system's text, with the bytes that are not UTF-8 kept
pub fn from_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        let lone = |&b: &u8| char::from_u32(LONE_BYTE + u32::from(b)).unwrap_or_default();
        out.extend(chunk.invalid().iter().map(lone));
    }
    out
}

/// The bytes that btop has for this string
pub fn to_bytes(s: &str) -> Cow<'_, [u8]> {
    if !has_lone_bytes(s) {
        return Cow::Borrowed(s.as_bytes());
    }
    let mut out = Vec::with_capacity(s.len());
    let mut copied = 0;
    // as in has_lone_bytes; the byte 0xf4 begins a character wherever it stands
    for (at, _) in s.bytes().enumerate().filter(|&(_, b)| b == 0xf4) {
        if let Some((c, byte)) = s[at..]
            .chars()
            .next()
            .and_then(|c| Some((c, lone_byte(c)?)))
        {
            out.extend_from_slice(&s.as_bytes()[copied..at]);
            out.push(byte);
            copied = at + c.len_utf8();
        }
    }
    out.extend_from_slice(&s.as_bytes()[copied..]);
    Cow::Owned(out)
}

/// The order of the bytes that btop has for these strings. A lone byte is kept as a character after all others here
pub fn byte_order(a: &str, b: &str) -> Ordering {
    match a.bytes().zip(b.bytes()).find(|(a, b)| a != b) {
        None => a.len().cmp(&b.len()),
        Some((a, b)) if a.is_ascii() || b.is_ascii() => a.cmp(&b),
        Some(_) => to_bytes(a).cmp(&to_bytes(b)),
    }
}

/// Return number of UTF8 characters in a string (btop's `ulen` with wide=false)
pub fn ulen(s: &str) -> usize {
    to_bytes(s).iter().filter(|&&c| (c & 0xC0) != 0x80).count()
}

/// Resize a string consisting of UTF8 characters (only reduces size)
pub fn uresize(s: &str, len: usize) -> String {
    if len < 1 || s.is_empty() {
        return String::new();
    }
    let bytes = to_bytes(s);
    let mut x = 0usize;
    for (i, &c) in bytes.iter().enumerate() {
        if (c & 0xC0) != 0x80 {
            x += 1;
        }
        if x > len {
            return from_bytes(&bytes[..i]);
        }
    }
    s.to_string()
}

/// Resize a string consisting of UTF8 characters from left (only reduces size)
pub fn luresize(s: &str, len: usize) -> String {
    if len < 1 || s.is_empty() {
        return String::new();
    }
    let bytes = to_bytes(s);
    let mut x = 0usize;
    let mut i = bytes.len() - 1;
    // btop's loop stops at i > 0: the first byte is never counted.
    while i > 0 {
        if (bytes[i] & 0xC0) != 0x80 {
            x += 1;
            if x >= len {
                return from_bytes(&bytes[i..]);
            }
        }
        i -= 1;
    }
    s.to_string()
}

/// Replace <from> in <str> with <to> and return new string
pub fn s_replace(s: &str, from: &str, to: &str) -> String {
    // btop restarts the search from the beginning after each replacement.
    let mut out = s.to_string();
    if from.is_empty() {
        return out;
    }
    while let Some(pos) = out.find(from) {
        out.replace_range(pos..pos + from.len(), to);
        if to.contains(from) {
            break;
        }
    }
    out
}

/// Capitalize <str>
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

/// Return <str> with only uppercase characters
pub fn str_to_upper(s: &str) -> String {
    s.to_ascii_uppercase()
}

/// Check if a string is a valid bool value
pub fn isbool(s: &str) -> bool {
    matches!(s, "true" | "false" | "True" | "False")
}

/// Convert string to bool, returning any value not equal to "true" or "True" as false
pub fn stobool(s: &str) -> bool {
    matches!(s, "true" | "True")
}

/// Check if a string is a valid integer value (only positive)
pub fn isint(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_digit())
}

/// Left-trim <t_str> from <str>
pub fn ltrim<'a>(mut s: &'a str, t_str: &str) -> &'a str {
    if t_str.is_empty() {
        return s;
    }
    while let Some(rest) = s.strip_prefix(t_str) {
        s = rest;
    }
    s
}

/// Right-trim <t_str> from <str>
pub fn rtrim<'a>(mut s: &'a str, t_str: &str) -> &'a str {
    if t_str.is_empty() {
        return s;
    }
    while let Some(rest) = s.strip_suffix(t_str) {
        s = rest;
    }
    s
}

/// Left/right-trim <t_str> from <str>
pub fn trim<'a>(s: &'a str, t_str: &str) -> &'a str {
    ltrim(rtrim(s, t_str), t_str)
}

/// Split <string> at all occurrences of <delim>, dropping empty parts
pub fn ssplit(s: &str, delim: char) -> Vec<String> {
    s.split(delim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// The utf=false branch shared by btop's `ljust`, `rjust` and `cjust`, which counts bytes: Err(resized) when <s> is too
/// long, else Ok(padding)
fn byte_padding(s: &str, x: usize) -> Result<usize, String> {
    let bytes = to_bytes(s);
    x.checked_sub(bytes.len())
        .ok_or_else(|| from_bytes(&bytes[..x]))
}

/// Left justify string <str> if <x> is greater than <str> length, limit return size to <x> (byte length, utf=false)
pub fn ljust(s: &str, x: usize) -> String {
    let pad = match byte_padding(s, x) {
        Ok(pad) => pad,
        Err(cut) => return cut,
    };
    format!("{s}{}", " ".repeat(pad))
}

/// Right justify string <str> if <x> is greater than <str> length, limit return size to <x> (byte length, utf=false)
pub fn rjust(s: &str, x: usize) -> String {
    let pad = match byte_padding(s, x) {
        Ok(pad) => pad,
        Err(cut) => return cut,
    };
    format!("{}{s}", " ".repeat(pad))
}

/// Center justify string <str> if <x> is greater than <str> length, limit return size to <x> (byte length, utf=false)
pub fn cjust(s: &str, x: usize) -> String {
    let pad = match byte_padding(s, x) {
        Ok(pad) => pad,
        Err(cut) => return cut,
    };
    format!("{}{s}{}", " ".repeat(pad.div_ceil(2)), " ".repeat(pad / 2))
}

/// Replace whitespaces " " with escape code for move right
pub fn trans(s: &str) -> String {
    let mut oldstr = s;
    let mut newstr = String::with_capacity(s.len());
    while let Some(pos) = oldstr.find(' ') {
        newstr.push_str(&oldstr[..pos]);
        let x = oldstr[pos..].bytes().take_while(|&b| b == b' ').count();
        newstr.push_str(&mv::r(x as i32));
        oldstr = &oldstr[pos + x..];
    }
    if newstr.is_empty() {
        s.to_string()
    } else {
        newstr + oldstr
    }
}

/// Convert seconds to format "<days>d <hours>:<minutes>:<seconds>" and return string
pub fn sec_to_dhms(mut seconds: u64, no_days: bool, no_seconds: bool) -> String {
    let days = seconds / 86400;
    seconds %= 86400;
    let hours = seconds / 3600;
    seconds %= 3600;
    let minutes = seconds / 60;
    seconds %= 60;
    let mut out = String::new();
    if !no_days && days > 0 {
        out += &format!("{days}d ");
    }
    out += &format!("{hours:02}:{minutes:02}");
    if !no_seconds {
        out += &format!(":{seconds:02}");
    }
    out
}

/// btop's `std::string operator*(const string&, int64_t)`: repeat <str> <n> times, "" when n < 1
pub fn repeat(s: &str, n: i64) -> String {
    if n < 1 || s.is_empty() {
        return String::new();
    }
    s.repeat(n as usize)
}

/// Return current time in <strf> format
pub fn strf_time(strf: &str) -> String {
    let Ok(fmt) = std::ffi::CString::new(strf) else {
        return String::new();
    };
    // SAFETY: time/localtime_r/strftime with valid pointers; the buffer is sized and NUL-terminated by strftime.
    unsafe {
        // a replay stops the clock (collect/replay.rs)
        let now =
            crate::collect::replay::frozen_time().unwrap_or_else(|| time(std::ptr::null_mut()));
        let mut tm: Tm = std::mem::zeroed();
        if localtime_r(&now, &mut tm).is_null() {
            return String::new();
        }
        let mut buf = vec![0u8; 1024 + strf.len() * 8];
        let n = strftime(buf.as_mut_ptr().cast(), buf.len(), fmt.as_ptr(), &tm);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

pub fn hostname() -> String {
    #[cfg(target_os = "macos")]
    const HOST_NAME_MAX: usize = 255;
    #[cfg(not(target_os = "macos"))]
    const HOST_NAME_MAX: usize = 64;
    let mut host = [0u8; HOST_NAME_MAX];
    // SAFETY: gethostname writes at most HOST_NAME_MAX bytes; the last byte is forced to NUL as in btop.
    unsafe {
        gethostname(host.as_mut_ptr().cast(), HOST_NAME_MAX);
    }
    host[HOST_NAME_MAX - 1] = 0;
    let end = host.iter().position(|&b| b == 0).unwrap_or(HOST_NAME_MAX);
    String::from_utf8_lossy(&host[..end]).into_owned()
}

pub fn username() -> String {
    match std::env::var("LOGNAME") {
        Ok(u) if !u.is_empty() => u,
        _ => std::env::var("USER").unwrap_or_default(),
    }
}

//? ------------------------------------------ WIDE CHARACTERS AND NUMBERS ------------------------------------------

/// Columns <c> takes on the terminal (btop's bundled `widechar_wcwidth`)
fn wcwidth(c: char) -> usize {
    let c = c as u32;
    let i = NOT_ONE.partition_point(|&(_, last, _)| last < c);
    match NOT_ONE.get(i) {
        Some(&(first, _, width)) if first <= c => width as usize,
        _ => 1,
    }
}

/// Return number of columns a UTF8 string takes on the terminal (btop's `ulen` with wide=true)
pub fn wide_ulen(s: &str) -> usize {
    if has_lone_bytes(s) {
        return ulen(s);
    }
    s.chars().map(wcwidth).sum()
}

/// `uresize` with wide=true: <len> is in columns.
/// btop's oddity, kept: the result has as many bytes as the resized string has characters (counting the closing
/// NUL), so multi-byte text is cut short and the rest is filled with NULs, which terminals ignore.
pub fn wide_uresize(s: &str, len: usize) -> String {
    if len < 1 || s.is_empty() {
        return String::new();
    }
    if has_lone_bytes(s) {
        return uresize(s, len);
    }
    let mut chars: Vec<char> = s.chars().chain(['\0']).collect();
    let mut columns = wide_ulen(s);
    while columns > len {
        columns -= chars.pop().map_or(0, wcwidth);
    }
    let size = chars.len();
    let mut out = String::with_capacity(size);
    for c in chars {
        if out.len() + c.len_utf8() > size {
            break;
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\0', size - out.len()));
    out
}

/// `luresize` with wide=true. btop's oddity, kept: only 4-byte characters count as 2 columns, and a cut at one
/// starts a byte early.
pub fn wide_luresize(s: &str, len: usize) -> String {
    if len < 1 || s.is_empty() {
        return String::new();
    }
    let bytes = to_bytes(s);
    let (mut x, mut last_pos) = (0usize, 0usize);
    for i in (1..bytes.len()).rev() {
        if bytes[i] > 0xef {
            x += 2;
            last_pos = i - 1;
        } else if (bytes[i] & 0xC0) != 0x80 {
            x += 1;
            last_pos = i;
        }
        if x >= len {
            return from_bytes(&bytes[last_pos..]);
        }
    }
    s.to_string()
}

/// The utf=true branch shared by btop's `ljust`, `rjust` and `cjust`: Err(resized) when <s> is too long, else
/// Ok(padding). The limit is in columns if <wide>, the padding always counts characters, as in btop.
fn utf_padding(s: &str, x: usize, wide: bool) -> Result<usize, String> {
    if wide && wide_ulen(s) > x {
        return Err(wide_uresize(s, x));
    }
    if !wide && ulen(s) > x {
        return Err(uresize(s, x));
    }
    // btop's subtraction wraps for zero-width characters; 0 is what its ljust and rjust make of that.
    Ok(x.saturating_sub(ulen(s)))
}

/// Left justify string <s> to <x> characters, limit return size to <x> (btop's `ljust` with utf=true)
pub fn utf_ljust(s: &str, x: usize, wide: bool) -> String {
    match utf_padding(s, x, wide) {
        Ok(pad) => format!("{s}{}", " ".repeat(pad)),
        Err(cut) => cut,
    }
}

/// Right justify string <s> to <x> characters, limit return size to <x> (btop's `rjust` with utf=true)
pub fn utf_rjust(s: &str, x: usize, wide: bool) -> String {
    match utf_padding(s, x, wide) {
        Ok(pad) => format!("{}{s}", " ".repeat(pad)),
        Err(cut) => cut,
    }
}

/// Center justify string <s> to <x> characters, limit return size to <x> (btop's `cjust` with utf=true)
pub fn utf_cjust(s: &str, x: usize, wide: bool) -> String {
    match utf_padding(s, x, wide) {
        Ok(pad) => format!("{}{s}{}", " ".repeat(pad.div_ceil(2)), " ".repeat(pad / 2)),
        Err(cut) => cut,
    }
}

/// What x86_64 makes of a double stored in a `long`: LONG_MIN for NaN and for every value out of range
pub fn long_x86_64(value: f64) -> i64 {
    // both bounds are exact doubles; 2^63 itself does not fit
    let fits = (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&value);
    if fits { value as i64 } else { i64::MIN }
}

/// What arm64 makes of it: the nearest end of the range, 0 for NaN. Rust's `as` does the same
pub fn long_arm64(value: f64) -> i64 {
    value as i64
}

/// btop stores doubles in `long`s without a look: a battery that reports no power gives inf or NaN. C++ leaves the
/// result to the machine, so rtop gives what btop gives on the machine it runs on
pub fn to_long(value: f64) -> i64 {
    if cfg!(target_arch = "x86_64") {
        long_x86_64(value)
    } else {
        long_arm64(value)
    }
}

/// The same into an `int`, btop's battery percentage
pub fn to_int(value: f64) -> i32 {
    if cfg!(target_arch = "x86_64") {
        int_x86_64(value)
    } else {
        value as i32
    }
}

/// x86_64's `int`: INT_MIN for NaN and for what does not fit once the fraction is gone
pub fn int_x86_64(value: f64) -> i32 {
    let fits = value > -2_147_483_649.0 && value < 2_147_483_648.0;
    if fits { value as i32 } else { i32::MIN }
}

/// The same into a `uint64_t`, btop's speeds: a counter that wraps is faster than 2^64 a second
pub fn to_ulong(value: f64) -> u64 {
    if cfg!(target_arch = "x86_64") {
        ulong_x86_64(value)
    } else {
        value as u64
    }
}

/// x86_64 has no instruction for it, so the compiler makes it of two for `long`: a negative number wraps, as does NaN's
/// LONG_MIN, and what is too large is 0
pub fn ulong_x86_64(value: f64) -> u64 {
    const HALF: f64 = 9_223_372_036_854_775_808.0;
    if value >= HALF {
        long_x86_64(value - HALF) as u64 ^ (1 << 63)
    } else {
        long_x86_64(value) as u64
    }
}

/// Replace ascii control characters with a space
pub fn replace_ascii_control(s: &str) -> String {
    if has_lone_bytes(s) {
        // not UTF-8: btop compares each `char` with a space, and where it has a sign the bytes from 128 on are less
        let is_less = |b: u8| b < b' ' || (SIGNED_CHAR && b >= 128);
        let bytes = to_bytes(s);
        let blank = |&b| if is_less(b) { b' ' } else { b };
        return from_bytes(&bytes.iter().map(blank).collect::<Vec<_>>());
    }
    s.chars().map(|c| if c < ' ' { ' ' } else { c }).collect()
}

/// C's `char` has a sign on macOS and on Intel, and none on Linux on ARM
const SIGNED_CHAR: bool = std::ffi::c_char::MIN != 0;

/// Return <str> with only lowercase characters
pub fn str_to_lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// Check if string <s> contains string <find_val>, while ignoring (ASCII) case. An empty <s> contains nothing, as in btop.
pub fn s_contains_ic(s: &str, find_val: &str) -> bool {
    // Two copies in upper case look wasteful, but a search without them took up to 10 times as long on a long command
    // line (635 against 63 ns for 1000 bytes), and saved 25 ns on a name
    !s.is_empty()
        && s.to_ascii_uppercase()
            .contains(&find_val.to_ascii_uppercase())
}

/// <n> as text, written into <buf>
pub fn digits(mut n: u32, buf: &mut [u8; 10]) -> &str {
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[at..]).unwrap_or_default()
}

/// The arguments of btop's `floating_humanizer`, which all default to off
#[derive(Clone, Copy, Default)]
pub struct Humanize {
    /// Shorten value to at most 3 characters and unit to 1 character
    pub shorten: bool,
    /// Multiplier starting unit
    pub start: usize,
    /// Bits instead of bytes
    pub bit: bool,
    pub per_second: bool,
}

/// Scales up in steps of 1024 (or 1000, by config) to highest positive value unit and returns string with unit suffixed
pub fn floating_humanizer(config: &Config, value: u64, how: Humanize) -> String {
    let mega = match config.get_s("base_10_bitrate") {
        "True" if how.bit && how.per_second => true,
        "False" if how.bit && how.per_second => false,
        // Default or "Auto": Uses base_10_sizes for bitrates
        _ => config.get_b("base_10_sizes"),
    };
    humanize(mega, value, how)
}

fn humanize(mega: bool, mut value: u64, how: Humanize) -> String {
    const MEBI_BIT: [&str; 11] = [
        "bit", "Kib", "Mib", "Gib", "Tib", "Pib", "Eib", "Zib", "Yib", "Rib", "Qib",
    ];
    const MEBI_BYTE: [&str; 11] = [
        "Byte", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB", "ZiB", "YiB", "RiB", "QiB",
    ];
    const MEGA_BIT: [&str; 11] = [
        "bit", "kb", "Mb", "Gb", "Tb", "Pb", "Eb", "Zb", "Yb", "Rb", "Qb",
    ];
    const MEGA_BYTE: [&str; 11] = [
        "Byte", "kB", "MB", "GB", "TB", "PB", "EB", "ZB", "YB", "RB", "QB",
    ];
    let Humanize {
        shorten,
        mut start,
        bit,
        per_second,
    } = how;
    let units = match (bit, mega) {
        (true, true) => MEGA_BIT,
        (true, false) => MEBI_BIT,
        (false, true) => MEGA_BYTE,
        (false, false) => MEBI_BYTE,
    };

    // Two decimals of fixed point. btop's uint64_t wraps on overflow, so this does too.
    value = value.wrapping_mul(if bit { 800 } else { 100 });
    let (limit, step) = if mega {
        (100_000, 1000)
    } else {
        (102_400, 1024)
    };
    while value >= limit {
        value /= step;
        start += 1;
    }

    let mut out = value.to_string();
    if !mega && out.len() == 4 && start > 0 {
        out.pop();
        out.insert(2, '.');
    } else if out.len() == 3 && start > 0 {
        out.insert(1, '.');
    } else if out.len() >= 2 {
        out.truncate(out.len() - 2);
    }
    if out.is_empty() {
        out.push('0');
    }

    if shorten {
        let number = out.contains('.').then(|| out.parse::<f64>().unwrap_or(0.0));
        if let Some(n) = number {
            out = format!("{n:.1}");
        }
        if out.len() > 3 {
            if number.is_some() {
                // out is of the form xy.z: btop rounds the already rounded value again
                out = format!("{:.0}", out.parse::<f64>().unwrap_or(0.0));
            } else {
                // out is of the form xyzw (only when not using base 10)
                out = format!("{}.0", &out[..1]);
                start += 1;
            }
        }
        out.push_str(&units[start][..1]);
    } else {
        out.push(' ');
        out.push_str(units[start]);
    }
    if per_second {
        out.push_str(if bit { "ps" } else { "/s" });
    }
    out
}

/// Convert a celsius value to celsius, fahrenheit, kelvin or rankine and return tuple with new value and unit
pub fn celsius_to(celsius: i64, scale: &str) -> (i64, &'static str) {
    let c = celsius as f64;
    match scale {
        "celsius" => (celsius, "°C"),
        "fahrenheit" => ((c * 1.8 + 32.0).round() as i64, "°F"),
        "kelvin" => ((c + 273.15).round() as i64, "K "),
        "rankine" => ((c * 1.8 + 491.67).round() as i64, "°R"),
        _ => (0, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_click_format_that_is_read_is_asked_for() {
        assert_eq!(term::MOUSE_ON, "\x1b[?1002h\x1b[?1006h");
        // Turning off names the other one too: an older rtop or btop may have left it on
        assert!(term::MOUSE_OFF.contains("?1015l") && term::MOUSE_OFF.contains("?1006l"));
    }

    #[test]
    fn double_to_long_as_each_machine_does_it() {
        const TWO_63: f64 = 9_223_372_036_854_775_808.0;
        for (value, x86_64, arm64) in [
            (3600.0, 3600, 3600),
            (-3600.9, -3600, -3600),
            (-TWO_63, i64::MIN, i64::MIN),
            (TWO_63, i64::MIN, i64::MAX),
            (1e300, i64::MIN, i64::MAX),
            (-1e300, i64::MIN, i64::MIN),
            (f64::INFINITY, i64::MIN, i64::MAX),
            (f64::NEG_INFINITY, i64::MIN, i64::MIN),
            (f64::NAN, i64::MIN, 0),
        ] {
            assert_eq!(long_x86_64(value), x86_64, "x86_64 {value}");
            assert_eq!(long_arm64(value), arm64, "arm64 {value}");
        }
        for (value, x86_64) in [
            (73.0, 73),
            (-2_147_483_648.0, i32::MIN),
            (2_147_483_647.0, i32::MAX),
            (2_147_483_648.0, i32::MIN),
            (f64::INFINITY, i32::MIN),
            (f64::NAN, i32::MIN),
        ] {
            assert_eq!(int_x86_64(value), x86_64, "x86_64 int {value}");
        }
        // g++ 14.2 on x86-64 says so
        for (value, x86_64) in [
            (f64::NAN, 1 << 63),
            (f64::INFINITY, 0),
            (f64::NEG_INFINITY, 1 << 63),
            (-1.9, u64::MAX),
            (-1e19, 1 << 63),
            (0.9, 0),
            (9_223_372_036_854_774_784.0, 9_223_372_036_854_774_784),
            (TWO_63, 1 << 63),
            (18_446_744_073_709_549_568.0, 18_446_744_073_709_549_568),
            (2.0 * TWO_63, 0),
            (1e25, 0),
        ] {
            assert_eq!(ulong_x86_64(value), x86_64, "x86_64 unsigned {value}");
        }
    }

    /// btop compares the bytes themselves, also those that are not UTF-8
    #[test]
    fn strings_in_the_order_of_their_bytes() {
        let some: [&[u8]; 12] = [
            b"",
            b"a",
            b"ab",
            b"z",
            b"\x80",
            b"\xff",
            b"\xc3",
            "é".as_bytes(),
            "日".as_bytes(),
            b"a\xff",
            b"a\x80b",
            "aé".as_bytes(),
        ];
        for a in some {
            for b in some {
                assert_eq!(
                    byte_order(&from_bytes(a), &from_bytes(b)),
                    a.cmp(b),
                    "{a:?} {b:?}"
                );
            }
        }
    }

    #[test]
    fn contains_in_any_case() {
        for (s, find, found) in [
            ("Firefox", "FOX", true),
            ("Firefox", "Firefox", true),
            ("Firefox", "Firefoxes", false),
            ("Firefox", "", true),
            ("", "", false),
            ("", "a", false),
            ("aab", "AB", true),
            // letters outside ASCII count as they are
            ("Älter", "ÄLTER", true),
            ("Älter", "älter", false),
        ] {
            assert_eq!(s_contains_ic(s, find), found, "{s:?} {find:?}");
        }
    }

    #[test]
    fn digits_are_the_number() {
        for n in [0, 7, 10, 99_999, u32::MAX] {
            assert_eq!(digits(n, &mut [0; 10]), n.to_string());
        }
    }

    #[test]
    fn justify_and_resize() {
        assert_eq!(ljust("Pid:", 8), "Pid:    ");
        assert_eq!(rjust("Pid:", 8), "    Pid:");
        assert_eq!(rjust("Program:", 4), "Prog");
        assert_eq!(cjust("ab", 5), "  ab ");
        assert_eq!(uresize("╭─┐abc", 3), "╭─┐");
        assert_eq!(uresize("abc", 0), "");
        assert_eq!(luresize("abc", 2), "bc");
        assert_eq!(ulen("¹cpu"), 4);
        assert_eq!(repeat("─", 3), "───");
        assert_eq!(repeat("─", 0), "");
        assert_eq!(trans("1 GiB"), "1\x1b[1CGiB");
        assert_eq!(sec_to_dhms(90061, false, false), "1d 01:01:01");
        assert_eq!(s_replace("a  b", "  ", " "), "a b");
        assert_eq!(trim("  x ", " "), "x");
        assert_eq!(ssplit("a  b", ' '), vec!["a", "b"]);
    }
}

#[cfg(test)]
mod golden {
    //! Every row of tests/golden/tools.tsv is what btop v1.4.8's own code returned (tools/golden/tools_probe.cpp).
    use super::*;

    /// Undo the probe's \xNN escapes
    fn unescape(field: &str) -> String {
        let mut out = Vec::new();
        let mut rest = field;
        while let Some(pos) = rest.find("\\x") {
            out.extend_from_slice(&rest.as_bytes()[..pos]);
            out.push(u8::from_str_radix(&rest[pos + 2..pos + 4], 16).unwrap());
            rest = &rest[pos + 4..];
        }
        out.extend_from_slice(rest.as_bytes());
        from_bytes(&out)
    }

    fn call(name: &str, args: &[String]) -> String {
        let s = args[0].as_str();
        let num = |i: usize| args[i].parse::<usize>().unwrap();
        let on = |i: usize| args[i] == "1";
        match name {
            "floating_humanizer" => {
                let how = Humanize {
                    shorten: on(1),
                    start: num(2),
                    bit: on(3),
                    per_second: on(4),
                };
                let mut config = Config::new();
                config.set_b("base_10_sizes", on(5));
                config.set_s("base_10_bitrate", &args[6]);
                floating_humanizer(&config, s.parse().unwrap(), how)
            }
            "sec_to_dhms" => sec_to_dhms(s.parse().unwrap(), on(1), on(2)),
            "celsius_to" => {
                let (value, unit) = celsius_to(s.parse().unwrap(), &args[1]);
                format!("{value}|{unit}")
            }
            "ulen" if on(1) => wide_ulen(s).to_string(),
            "ulen" => ulen(s).to_string(),
            "uresize" if on(2) => wide_uresize(s, num(1)),
            "uresize" => uresize(s, num(1)),
            "luresize" if on(2) => wide_luresize(s, num(1)),
            "luresize" => luresize(s, num(1)),
            "ljust" if on(2) => utf_ljust(s, num(1), on(3)),
            "ljust" => ljust(s, num(1)),
            "rjust" if on(2) => utf_rjust(s, num(1), on(3)),
            "rjust" => rjust(s, num(1)),
            "cjust" if on(2) => utf_cjust(s, num(1), on(3)),
            "cjust" => cjust(s, num(1)),
            "trans" => trans(s),
            "trim" => trim(s, " ").to_string(),
            "capitalize" => capitalize(s),
            "str_to_upper" => str_to_upper(s),
            "str_to_lower" => str_to_lower(s),
            "replace_ascii_control" => replace_ascii_control(s),
            "s_contains_ic" => (s_contains_ic(s, &args[1]) as u8).to_string(),
            "s_replace" => s_replace(s, &args[1], &args[2]),
            "ssplit" => ssplit(s, args[1].chars().next().unwrap())
                .iter()
                .map(|p| format!("[{p}]"))
                .collect(),
            _ => panic!("no such function: {name}"),
        }
    }

    #[test]
    fn matches_btops_own_output() {
        let (mut rows, mut wrong) = (0, Vec::new());
        for line in include_str!("../tests/golden/tools.tsv").lines() {
            let fields: Vec<String> = line.split('\t').map(unescape).collect();
            let (mut expected, call_fields) = fields.split_last().unwrap();
            // the one row of 5,199 that btop's build for Linux on ARM answers otherwise
            let kept = from_bytes(b"bad \xff  byte");
            if !SIGNED_CHAR && line.starts_with("replace_ascii_control\tbad \\xff") {
                expected = &kept;
            }
            let got = call(&call_fields[0], &call_fields[1..]);
            rows += 1;
            if got != *expected {
                wrong.push(format!("{call_fields:?}: btop {expected:?}, rtop {got:?}"));
            }
        }
        assert!(rows > 3000, "only {rows} golden rows");
        assert!(
            wrong.is_empty(),
            "{} of {rows} differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(30)].join("\n")
        );
    }
}
