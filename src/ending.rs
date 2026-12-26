// btop's _crash_handler (btop.cpp, btop v1.4.8) gives the terminal back after a crash; the rest is rtop's own.
// Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! However rtop ends, the terminal is given back and one line says what happened.
//!
//! - It quits, or a signal asks it to: `clean_quit` in main.rs, then `say`.
//! - It crashes: `on_crash` for signals, `on_panic` for panics.
//! - It is killed (SIGKILL, or the system is out of memory): nothing in the program itself can run then. `Keeper`, a shell that
//!   waits on a pipe, sees that rtop is gone.

use std::ffi::{c_int, c_short, c_void};
use std::fmt::{self, Write};
use std::io::PipeWriter;
use std::os::fd::IntoRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::SystemTime;

use crate::tools::Termios;

/// What gives the screen back: an unfinished update shown, no mouse reports, the alternate screen cleared and left, no
/// colours, the cursor visible
const GIVE_BACK: &str = concat!(
    "\x1b[?2026l",
    "\x1b[?1002l\x1b[?1003l\x1b[?1015l\x1b[?1006l",
    "\x1b[0m\x1b[2J\x1b[0;0f",
    "\x1b[?1049l",
    "\x1b[0m\x1b[?25h"
);
const NAME: &str = concat!("rtop v", env!("CARGO_PKG_VERSION"));
const REPORT: &str = "https://github.com/colangelo/rtop/issues";

const STDOUT: c_int = 1;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const POLLOUT: c_short = 4;
#[cfg(target_os = "macos")]
const O_NONBLOCK: c_int = 0x0004;
#[cfg(not(target_os = "macos"))]
const O_NONBLOCK: c_int = 0o4000;
/// Let output go on that Ctrl-S has stopped
#[cfg(target_os = "macos")]
const TCOON: c_int = 2;
#[cfg(not(target_os = "macos"))]
const TCOON: c_int = 1;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}
#[cfg(target_os = "macos")]
type Count = std::ffi::c_uint;
#[cfg(not(target_os = "macos"))]
type Count = std::ffi::c_ulong;

unsafe extern "C" {
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn poll(fds: *mut PollFd, count: Count, timeout: c_int) -> c_int;
    fn tcflow(fd: c_int, action: c_int) -> c_int;
}

static START: OnceLock<SystemTime> = OnceLock::new();
/// The terminal's options from before rtop
static OPTIONS: OnceLock<Termios> = OnceLock::new();
/// rtop's screen is up, so the terminal must be given back
static SCREEN: AtomicBool = AtomicBool::new(false);
/// What there is to say has been said
static SAID: AtomicBool = AtomicBool::new(false);
/// The keeper's pipe, -1 for none
static KEEPER: AtomicI32 = AtomicI32::new(-1);

/// The first thing `main` does once it is sure to need a terminal
pub fn begin() {
    let _ = START.set(SystemTime::now());
}

/// rtop is about to take over the terminal, whose options were <options>
pub fn screen_taken(options: &Termios) {
    let _ = OPTIONS.set(*options);
    SCREEN.store(true, Ordering::SeqCst);
    tell_keeper(b"taken\n");
}

/// The terminal is as it was before rtop
pub fn screen_given_back() {
    SCREEN.store(false, Ordering::SeqCst);
    tell_keeper(b"back\n");
}

/// How rtop ended
#[derive(Clone, Copy)]
pub enum End {
    Quit,
    /// A signal asked for it
    Asked(i32),
    Crash(i32),
    Panic,
}

/// Say how rtop ended, once, and let the keeper go. The terminal is given back already
pub fn say(end: End) {
    if !SAID.swap(true, Ordering::SeqCst) {
        crate::tools::raw_write(Line::about(end, ran_for()).text());
    }
    tell_keeper(b"end\n");
}

/// For an end that has said something else, or that needs no word
pub fn say_nothing() {
    SAID.store(true, Ordering::SeqCst);
    tell_keeper(b"end\n");
}

/// The panic hook's part before the panic's own message
pub fn on_panic() {
    give_back();
}

/// Give the terminal back and say why, from a signal handler: no memory is asked for, no lock is taken, and a terminal
/// that hangs is not waited for. What it does not take is left to the keeper
pub fn on_signal(end: End) {
    if SAID.swap(true, Ordering::SeqCst) {
        return;
    }
    if give_back() && put(Line::about(end, ran_for()).text()) {
        tell_keeper(b"end\n");
    }
}

/// Whether the terminal is now as it was
fn give_back() -> bool {
    if !SCREEN.load(Ordering::SeqCst) {
        return true;
    }
    if let Some(options) = OPTIONS.get() {
        options.apply();
    }
    // SAFETY: tcflow only takes numbers.
    unsafe { tcflow(STDOUT, TCOON) };
    let done = put(GIVE_BACK);
    if done {
        screen_given_back();
    }
    done
}

/// Write to the terminal, but wait at most 300 ms for it. Async-signal-safe
fn put(text: &str) -> bool {
    let mut left = text.as_bytes();
    // SAFETY: fcntl changes only the flags of our own fd, poll gets one valid entry, write an initialized slice.
    unsafe {
        let flags = fcntl(STDOUT, F_GETFL);
        fcntl(STDOUT, F_SETFL, flags | O_NONBLOCK);
        while !left.is_empty() {
            let mut ready = PollFd {
                fd: STDOUT,
                events: POLLOUT,
                revents: 0,
            };
            if poll(&mut ready, 1, 300) <= 0 {
                break;
            }
            let n = write(STDOUT, left.as_ptr().cast(), left.len());
            if n <= 0 {
                break;
            }
            left = &left[n as usize..];
        }
        // the shell shares these flags
        fcntl(STDOUT, F_SETFL, flags);
    }
    left.is_empty()
}

/// Seconds since the start
pub fn ran_for() -> u64 {
    let start = START.get().copied().unwrap_or_else(SystemTime::now);
    start.elapsed().map_or(0, |time| time.as_secs())
}

/// A text of limited length that needs no memory of its own; what is too long is cut
struct Line {
    text: [u8; 320],
    len: usize,
}

impl Line {
    fn about(end: End, seconds: u64) -> Self {
        let mut line = Self {
            text: [0; 320],
            len: 0,
        };
        let time = Time(seconds);
        let _ = match end {
            End::Quit => writeln!(line, "{NAME} ended after {time}."),
            End::Asked(signal) => {
                writeln!(line, "{NAME} ended by {} after {time}.", name(signal))
            }
            End::Crash(signal) => writeln!(
                line,
                "\x1b[1;91mERROR: \x1b[1;97m{NAME} crashed ({}) after {time}.\x1b[0m Please report it: {REPORT}",
                name(signal)
            ),
            End::Panic => writeln!(
                line,
                "\x1b[1;91mERROR: \x1b[1;97m{NAME} crashed after {time}.\x1b[0m Please report it with the lines above: {REPORT}"
            ),
        };
        line
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.text[..self.len]).unwrap_or("rtop ended.\n")
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let free = self.text.get_mut(self.len..self.len + s.len());
        free.ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Seconds as a person says them, the two largest units
struct Time(u64);

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (days, hours, minutes) = (self.0 / 86400, self.0 / 3600 % 24, self.0 / 60 % 60);
        match (days, hours, minutes) {
            (0, 0, 0) => write!(f, "{} s", self.0),
            (0, 0, _) => write!(f, "{minutes} min"),
            (0, ..) => write!(f, "{hours} h {minutes} min"),
            _ => write!(f, "{days} d {hours} h"),
        }
    }
}

/// What the system raises when a program does something wrong
#[cfg(target_os = "macos")]
pub const CRASHES: [(i32, &str); 7] = [
    (4, "SIGILL"),
    (5, "SIGTRAP"),
    (6, "SIGABRT"),
    (8, "SIGFPE"),
    (10, "SIGBUS"),
    (11, "SIGSEGV"),
    (12, "SIGSYS"),
];
#[cfg(not(target_os = "macos"))]
pub const CRASHES: [(i32, &str); 7] = [
    (4, "SIGILL"),
    (5, "SIGTRAP"),
    (6, "SIGABRT"),
    (7, "SIGBUS"),
    (8, "SIGFPE"),
    (11, "SIGSEGV"),
    (31, "SIGSYS"),
];

fn name(signal: i32) -> &'static str {
    let asked = [(1, "SIGHUP"), (3, "SIGQUIT"), (15, "SIGTERM")];
    let mut all = CRASHES.iter().chain(&asked);
    all.find(|s| s.0 == signal).map_or("a signal", |s| s.1)
}

/// The keeper's program. It reads what gives the screen back, what to say, and then a word for each change. When the pipe
/// closes without "end", rtop is gone. It writes both at once, because the shell that waits for rtop wakes at the same
/// moment and prints its prompt. That shell puts the terminal's options right by itself after a kill; a script that called
/// rtop does not. So the keeper looks a little later, and sets the two options that rtop changes only when they are still as
/// rtop left them: a shell's line editor also turns icrnl off, or inlcr on as zsh does, and must not be disturbed.
/// Its text and name do not contain rtop's name, so that `pkill -9 rtop` leaves it alive
const KEEPER_PROGRAM: &str = r#"# gives the terminal back when the program that started this is killed
trap '' HUP INT QUIT TERM TSTP TTIN TTOU
read -r screen; read -r words; state=
while read -r word; do state=$word; done
case $state in
  end) exit 0 ;;
  taken) printf '%s%s\n' "$screen" "$words" ;;
  *) printf '\n%s\n' "$words"; exit 0 ;;
esac
sleep 0.3
exec <&1
options=$(stty -a)
case $options in *-icrnl* | *[!-]inlcr*) exit 0 ;; esac
case $options in *-icanon*) stty icanon echo ;; esac
"#;

/// Start the keeper. Without it only a kill leaves the terminal as it was, so a failure is no reason to stop
pub fn start_keeper() {
    let Some(pipe) = spawn_keeper() else { return };
    KEEPER.store(pipe.into_raw_fd(), Ordering::SeqCst);
    tell_keeper(format!("{GIVE_BACK}\n{NAME} was killed.\n").as_bytes());
}

fn spawn_keeper() -> Option<PipeWriter> {
    let (reader, writer) = std::io::pipe().ok()?;
    Command::new("/bin/sh")
        .arg0("terminal-keeper")
        .args(["-c", KEEPER_PROGRAM])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(reader)
        .stdout(Stdio::inherit())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    Some(writer)
}

/// Async-signal-safe
fn tell_keeper(word: &[u8]) {
    let pipe = KEEPER.load(Ordering::SeqCst);
    if pipe >= 0 {
        // SAFETY: writing an initialized slice; a few bytes fit into the pipe or go nowhere. Rust ignores SIGPIPE.
        unsafe { write(pipe, word.as_ptr().cast(), word.len()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_how_and_after_how_long() {
        let v = env!("CARGO_PKG_VERSION");
        let text = |end, seconds| Line::about(end, seconds).text().to_string();
        assert_eq!(text(End::Quit, 0), format!("rtop v{v} ended after 0 s.\n"));
        assert!(text(End::Quit, 59).contains("after 59 s."));
        assert!(text(End::Quit, 60).contains("after 1 min."));
        assert!(text(End::Quit, 3599).contains("after 59 min."));
        assert!(text(End::Quit, 7980).contains("after 2 h 13 min."));
        assert!(text(End::Quit, 86400 * 3 + 3600).contains("after 3 d 1 h."));
        let asked = text(End::Asked(15), 1);
        assert_eq!(asked, format!("rtop v{v} ended by SIGTERM after 1 s.\n"));
        // the longest of them fits
        for signal in CRASHES {
            let crash = text(End::Crash(signal.0), u64::MAX);
            assert!(crash.contains(signal.1) && crash.ends_with("/issues\n"));
        }
        assert!(text(End::Panic, u64::MAX).ends_with("/issues\n"));
    }

    #[test]
    fn the_keepers_program_does_not_name_rtop() {
        assert!(!KEEPER_PROGRAM.contains("rtop"));
    }
}
