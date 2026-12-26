// Port of signalChoose, signalSend, signalReturn and reniceMenu from btop_menu.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The menus of the process box: send a signal, and change a process's nice value.

use super::*;
use crate::tools::{ljust, rjust, uresize, utf_rjust};

#[cfg(target_os = "macos")]
const P_SIGNALS: [&str; 32] = [
    "0",
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGEMT",
    "SIGFPE",
    "SIGKILL",
    "SIGBUS",
    "SIGSEGV",
    "SIGSYS",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGURG",
    "SIGSTOP",
    "SIGTSTP",
    "SIGCONT",
    "SIGCHLD",
    "SIGTTIN",
    "SIGTTOU",
    "SIGIO",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGINFO",
    "SIGUSR1",
    "SIGUSR2",
];
#[cfg(not(target_os = "macos"))]
const P_SIGNALS: [&str; 32] = [
    "0",
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGBUS",
    "SIGFPE",
    "SIGKILL",
    "SIGUSR1",
    "SIGSEGV",
    "SIGUSR2",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGSTKFLT",
    "SIGCHLD",
    "SIGCONT",
    "SIGSTOP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGIO",
    "SIGPWR",
    "SIGSYS",
];

const EPERM: i32 = 1;
const ESRCH: i32 = 3;
const EINVAL: i32 = 22;

unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
    fn setpriority(which: i32, who: u32, priority: i32) -> i32;
}

/// What the menus do to processes, so that a test can put something else in its place
pub trait Processes {
    /// Send a signal; the error's number when that fails
    fn kill(&mut self, pid: i32, signal: i32) -> Result<(), i32>;
    fn renice(&mut self, pid: i32, nice: i32);
}

/// The processes of this machine, or none when the list on the screen is a replay's: its pids may be anybody's here
pub fn processes(is_replay: bool) -> Box<dyn Processes> {
    if is_replay {
        Box::new(Replayed)
    } else {
        Box::new(System)
    }
}

/// Leaves every process alone
struct Replayed;

impl Processes for Replayed {
    fn kill(&mut self, _pid: i32, _signal: i32) -> Result<(), i32> {
        Err(EPERM)
    }

    fn renice(&mut self, _pid: i32, _nice: i32) {}
}

/// The processes of this machine
struct System;

impl Processes for System {
    fn kill(&mut self, pid: i32, signal: i32) -> Result<(), i32> {
        // 0 and below name groups of processes, rtop's own among them. btop's signalSend does not ask
        if pid < 1 {
            return Err(ESRCH);
        }
        // SAFETY: kill has no memory preconditions.
        if unsafe { kill(pid, signal) } == 0 {
            return Ok(());
        }
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
    }

    /// btop shows no error when this fails
    fn renice(&mut self, pid: i32, nice: i32) {
        const PRIO_PROCESS: i32 = 0;
        // SAFETY: setpriority has no memory preconditions.
        unsafe { setpriority(PRIO_PROCESS, pid as u32, nice) };
    }
}

/// The statics of btop's four functions
#[derive(Default)]
pub(super) struct ProcMenus {
    /// The process that the open menu is about
    pid: Option<i32>,
    /// `signalToSend` and `signalKillRet`
    pub(super) signal: i32,
    error: i32,
    selected_signal: i32,
    selected_nice: i32,
    nice_edit: String,
}

/// C++'s `stoi`, 0 where it throws
fn stoi(text: &str) -> i32 {
    text.parse().unwrap_or(0)
}

/// One line of the help at the bottom of a menu
fn help_line(ctx: &MenuCtx, (row, col): (i32, i32), key: &str, text: &str) -> String {
    let th = ctx.env.theme;
    format!(
        "{}{}{}{key}{}{} | {text}",
        mv::to(row, col),
        fx::B,
        th.c("hi_fg"),
        th.c("main_fg"),
        fx::UB
    )
}

impl Menu {
    /// The process a menu is about: the selected one, or the detail view's
    fn menu_pid(&mut self, ctx: &MenuCtx) -> i32 {
        let cfg = ctx.env.cfg;
        *self.proc_menus.pid.get_or_insert_with(|| {
            let selected = cfg.get_i("selected_pid");
            if cfg.get_b("show_detailed") && selected == 0 {
                cfg.get_i("detailed_pid")
            } else {
                selected
            }
        })
    }

    fn menu_name<'a>(ctx: &MenuCtx<'a, '_>, pid: i32) -> &'a str {
        let cfg = ctx.env.cfg;
        if pid == cfg.get_i("detailed_pid") {
            ctx.detailed_name
        } else {
            cfg.get_s("selected_name")
        }
    }

    fn close_proc_menu(&mut self) -> Ret {
        self.proc_menus.pid = None;
        Ret::Closed
    }

    /// Send a signal, and show the next menu when that fails
    fn send(&mut self, ctx: &mut MenuCtx, pid: i32, signal: i32) {
        self.proc_menus.error = 0;
        if let Err(error) = ctx.processes.kill(pid, signal) {
            self.proc_menus.error = error;
            self.mask |= Menus::SignalReturn.bit();
        }
    }

    pub(super) fn signal_choose(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        let env = ctx.env;
        let th = env.theme;
        let pid = self.menu_pid(ctx);
        let (x, y) = (env.term_width / 2 - 40, env.term_height / 2 - 9);
        if self.bg.is_empty() {
            self.proc_menus.selected_signal = -1;
        }
        let selected = &mut self.proc_menus.selected_signal;
        let mut retval = Ret::Changed;
        let mut enter = false;

        if self.redraw {
            let hi = th.c("hi_fg");
            self.bg = create_box(env, x + 2, y, 78, 19, hi, true, "signals", "", 0);
            let name = uresize(Self::menu_name(ctx, pid), 30);
            self.bg += &format!(
                "{}{}{}{}",
                mv::to(y + 2, x + 3),
                th.c("title"),
                fx::B,
                cjust(&format!("Send signal to PID {pid} ({name})"), 76)
            );
        } else if matches!(key, "escape" | "q") {
            return self.close_proc_menu();
        } else if let Some(button) = key.strip_prefix("button_") {
            let new_select = stoi(button);
            enter = new_select == *selected;
            *selected = new_select;
        } else if matches!(key, "enter" | "space") && *selected >= 0 {
            enter = true;
        } else if isint(key) && key.len() == 1 && *selected < 10 {
            let digit = stoi(key);
            *selected = 64.min(if *selected < 1 {
                digit
            } else {
                *selected * 10 + digit
            });
        } else if key == "backspace" && *selected != -1 {
            *selected = if *selected < 10 { -1 } else { *selected / 10 };
        } else if matches!(key, "up" | "k") && *selected != 16 {
            // 16 is not in the list, and the rows after it have one signal less before them
            if *selected == 1 {
                *selected = 31;
            } else if *selected < 6 {
                *selected += 25;
            } else {
                let offset = *selected > 16;
                *selected -= 5;
                if *selected <= 16 && offset {
                    *selected -= 1;
                }
            }
        } else if matches!(key, "down" | "j") {
            if *selected == 31 || *selected < 1 || *selected == 16 {
                *selected = 1;
            } else if *selected > 26 {
                *selected -= 25;
            } else {
                let offset = *selected < 16;
                *selected += 5;
                if *selected >= 16 && offset {
                    *selected += 1;
                }
                *selected = 31.min(*selected);
            }
        } else if matches!(key, "left" | "h") && *selected > 0 && *selected != 16 {
            *selected -= 1;
            if *selected < 1 {
                *selected = 31;
            } else if *selected == 16 {
                *selected -= 1;
            }
        } else if matches!(key, "right" | "l") && *selected <= 31 && *selected != 16 {
            *selected += 1;
            if *selected > 31 {
                *selected = 1;
            } else if *selected == 16 {
                *selected += 1;
            }
        } else {
            retval = Ret::NoChange;
        }
        let selected = *selected;

        if enter {
            if pid < 1 {
                self.proc_menus.error = ESRCH;
                self.mask |= Menus::SignalReturn.bit();
            } else {
                self.send(ctx, pid, selected);
            }
            return self.close_proc_menu();
        }

        if retval == Ret::Changed {
            let number = if selected >= 0 {
                selected.to_string()
            } else {
                String::new()
            };
            let mut out = format!(
                "{}{}{}{}{}{}{number}{}{}█{}",
                self.bg,
                mv::to(y + 4, x + 3),
                th.c("main_fg"),
                fx::UB,
                rjust("Enter signal number: ", 48),
                th.c("hi_fg"),
                th.c("main_fg"),
                fx::BL,
                fx::UBL
            );
            let shown = (1..).zip(&P_SIGNALS[1..]).filter(|&(n, _)| n != 16);
            for (i, (n, name)) in (0..).zip(shown) {
                let (row, col) = (y + 6 + i / 5, x + 4 + i % 5 * 15);
                let (n_text, name) = (ljust(&n.to_string(), 3), ljust(&format!("({name})"), 12));
                out += &mv::to(row, col);
                if n == selected {
                    out += &format!(
                        "{}{}{}{n_text}{name}{}",
                        th.c("selected_bg"),
                        th.c("selected_fg"),
                        fx::B,
                        th.reset
                    );
                } else {
                    out += &format!("{}{n_text}{}{name}", th.c("hi_fg"), th.c("main_fg"));
                }
                if self.redraw {
                    let at = MouseLoc::new(row, col, 1, 15);
                    self.mouse_mappings.insert(format!("button_{n}"), at);
                }
            }

            let (row, col) = (y + 13, x + 3);
            let arrows = utf_rjust("↑ ↓ ← →", 33, false);
            out += &help_line(ctx, (row, col), &arrows, "To choose signal.");
            out += &help_line(ctx, (row + 1, col), &rjust("0-9", 33), "Enter manually.");
            out += &help_line(ctx, (row + 2, col), &rjust("ENTER", 33), "To send signal.");
            let escape = rjust("ESC or \"q\"", 33);
            out += &help_line(ctx, (row + 3, col), &escape, "To abort.");
            for (name, row) in [("enter", row + 2), ("escape", row + 3)] {
                let at = MouseLoc::new(row, x, 1, 73);
                self.mouse_mappings.insert(name.into(), at);
            }
            out += &th.reset;
            self.show_overlay(env, out);
        }

        if self.redraw { Ret::Changed } else { retval }
    }

    pub(super) fn signal_send(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        let env = ctx.env;
        let th = env.theme;
        let pid = self.menu_pid(ctx);
        let signal = self.proc_menus.signal;
        if self.redraw {
            let (main, hi) = (th.c("main_fg"), th.c("hi_fg"));
            let name = usize::try_from(signal)
                .ok()
                .filter(|&n| n > 0)
                .and_then(|n| P_SIGNALS.get(n));
            let signal_name = name.map_or(String::new(), |name| format!("{main} ({name})"));
            let content = [
                format!(
                    "{}{main}Send signal: {}{hi}{signal}{signal_name}",
                    fx::B,
                    fx::UB
                ),
                format!(
                    "{}{main}To PID: {}{hi}{pid}{main} ({}){}",
                    fx::B,
                    fx::UB,
                    uresize(Self::menu_name(ctx, pid), 16),
                    th.reset
                ),
            ];
            let title = match name {
                Some(name) if signal > 1 && signal != 17 => name,
                _ => "signal",
            };
            self.message_box = MsgBox::new(env, 50, BoxTypes::YesNo, &content, title);
            let out = self.message_box.draw(env, &mut self.mouse_mappings);
            self.show_overlay(env, out);
        }
        let key = match key {
            "h" if self.own => "left",
            "l" if self.own => "right",
            _ => key,
        };
        match self.message_box.input(key) {
            MsgReturn::OkYes => {
                self.send(ctx, pid, signal);
                self.clear_message_box();
                self.close_proc_menu()
            }
            MsgReturn::NoEsc => {
                self.clear_message_box();
                self.close_proc_menu()
            }
            MsgReturn::Select => {
                let out = self.message_box.draw(env, &mut self.mouse_mappings);
                self.show_overlay(env, out);
                Ret::Changed
            }
            MsgReturn::Invalid if self.redraw => Ret::Changed,
            MsgReturn::Invalid => Ret::NoChange,
        }
    }

    pub(super) fn signal_return(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        let env = ctx.env;
        if self.redraw {
            let th = env.theme;
            let reason = match self.proc_menus.error {
                EINVAL => "Unsupported signal!".to_string(),
                EPERM => "Insufficient permissions to send signal!".to_string(),
                ESRCH => "Process not found!".to_string(),
                error => format!("Unknown error! (errno: {error})"),
            };
            let content = [
                format!(
                    "{}{}Failure:{}{}",
                    fx::B,
                    th.g("used")[100],
                    th.c("main_fg"),
                    fx::UB
                ),
                format!("{reason}{}", th.reset),
            ];
            self.message_box = MsgBox::new(env, 50, BoxTypes::Ok, &content, "error");
            let out = self.message_box.draw(env, &mut self.mouse_mappings);
            self.show_overlay(env, out);
        }
        match self.message_box.input(key) {
            MsgReturn::OkYes | MsgReturn::NoEsc => {
                self.clear_message_box();
                Ret::Closed
            }
            _ if self.redraw => Ret::Changed,
            _ => Ret::NoChange,
        }
    }

    pub(super) fn renice(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        let env = ctx.env;
        let th = env.theme;
        let pid = self.menu_pid(ctx);
        let (x, y) = (env.term_width / 2 - 25, env.term_height / 2 - 6);
        let menus = &mut self.proc_menus;
        if self.bg.is_empty() {
            menus.selected_nice = 0;
            menus.nice_edit.clear();
        }
        let mut retval = Ret::Changed;
        let step = match key {
            "up" | "k" => 1,
            "down" | "j" => -1,
            "left" | "h" => -5,
            "right" | "l" => 5,
            _ => 0,
        };

        if self.redraw {
            let hi = th.c("hi_fg");
            self.bg = create_box(env, x + 2, y, 50, 13, hi, true, "renice", "", 0);
            let name = uresize(Self::menu_name(ctx, pid), 15);
            self.bg += &format!(
                "{}{}{}{}",
                mv::to(y + 2, x + 3),
                th.c("title"),
                fx::B,
                cjust(&format!("Renice PID {pid} ({name})"), 48)
            );
        } else if matches!(key, "escape" | "q") {
            return self.close_proc_menu();
        } else if matches!(key, "enter" | "space") {
            if pid > 0 {
                if !menus.nice_edit.is_empty() {
                    menus.selected_nice = stoi(&menus.nice_edit);
                }
                ctx.processes.renice(pid, menus.selected_nice);
            }
            return self.close_proc_menu();
        } else if key.len() == 1 && (isint(key) || (key == "-" && menus.nice_edit.is_empty())) {
            menus.nice_edit += key;
        } else if key == "backspace" && !menus.nice_edit.is_empty() {
            menus.nice_edit.pop();
        } else if step != 0 {
            // a number typed before may be the largest one: C++ then goes on from the smallest
            let nice = menus.selected_nice.wrapping_add(step);
            menus.selected_nice = match step {
                1 if nice > 19 => -20,
                -1 if nice < -20 => 19,
                5 if nice > 19 => nice - 40,
                -5 if nice < -20 => nice + 40,
                _ => nice,
            };
            menus.nice_edit.clear();
        } else {
            retval = Ret::NoChange;
        }

        if retval == Ret::Changed {
            if !menus.nice_edit.is_empty() {
                menus.selected_nice = stoi(&menus.nice_edit);
            }
            let nice = if menus.nice_edit.is_empty() {
                menus.selected_nice.to_string()
            } else {
                menus.nice_edit.clone()
            };
            let mut out = format!(
                "{}{}{}{}{}{}{nice}{}{}█{}",
                self.bg,
                mv::to(y + 4, x + 3),
                th.c("main_fg"),
                fx::UB,
                rjust("Enter nice value: ", 30),
                th.c("hi_fg"),
                th.c("main_fg"),
                fx::BL,
                fx::UBL
            );
            let lines = [
                (utf_rjust("↑ ↓", 20, false), "To change value."),
                (utf_rjust("← →", 20, false), "To change value by 5."),
                (rjust("0-9", 20), "Enter manually."),
                (rjust("ENTER", 20), "To set nice value."),
                (rjust("ESC or 'q'", 20), "To abort."),
            ];
            for (row, (key, text)) in (y + 7..).zip(lines) {
                out += &help_line(ctx, (row, x + 3), &key, text);
            }
            out += &th.reset;
            self.show_overlay(env, out);
        }

        if self.redraw { Ret::Changed } else { retval }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn getpriority(which: i32, who: u32) -> i32;
    }

    /// Only this test's own process is asked, with signal 0, which sends nothing
    #[test]
    fn a_replay_reaches_no_process() {
        let own = std::process::id() as i32;
        // SAFETY: getpriority has no memory preconditions.
        let nice = || unsafe { getpriority(0, own as u32) };
        let before = nice();
        assert_eq!(processes(false).kill(own, 0), Ok(()));
        let mut replayed = processes(true);
        assert_eq!(replayed.kill(own, 0), Err(EPERM));
        replayed.renice(own, before + 1);
        assert_eq!(nice(), before);
    }

    #[test]
    fn a_drag_presses_nothing_in_the_menus_that_signal() {
        for own in [false, true] {
            let mut menu = Menu::with_look(own);
            for current in ALL_MENUS {
                menu.current = Some(current);
                let signals = matches!(current, Menus::SignalChoose | Menus::SignalSend);
                assert_eq!(menu.drag_presses(), !(own && signals));
            }
        }
    }

    #[test]
    fn groups_of_processes_are_never_signalled() {
        for pid in [0, -1, -2] {
            assert_eq!(processes(false).kill(pid, 0), Err(ESRCH));
        }
    }
}
