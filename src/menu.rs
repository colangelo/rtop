// Port of btop_menu.cpp and btop_menu.hpp (btop v1.4.8): the menu framework, msgBox, the main menu, help and the
// size-error box. The options menu is in menu_options.rs, the signal and renice menus are in menu_proc.rs.
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! Menus. btop's `Menu` statics are the fields of [`Menu`]; where btop calls `Runner::run` or quits, `process`
//! returns an [`Action`] for the caller to carry out.

// Ported btop API that later menus call.
#![allow(dead_code)]

use std::collections::HashMap;

use crate::draw::{Banner, Env, banner_gen, create_box, logo_colors, looks_like_btop, symbols};
use crate::input::MouseLoc;
use crate::theme::hex_to_color;
use crate::tools::{cjust, fx, isint, mv, repeat, str_to_upper, to_bytes};
use crate::usage::Usage;

#[path = "menu_proc.rs"]
mod proc_menus;
pub use proc_menus::{Processes, processes};

#[path = "menu_look.rs"]
mod look;
use look::{Look, area};

#[path = "menu_options.rs"]
mod options;

#[path = "menu_about.rs"]
mod about;

const HELP_TEXT: &[(&str, &str)] = &[
    ("Mouse 1", "Clicks buttons and selects in process list."),
    (
        "Mouse scroll",
        "Scrolls any scrollable list/text under cursor.",
    ),
    ("Esc, m", "Toggles main menu."),
    ("p", "Cycle view presets forwards."),
    ("shift + p", "Cycle view presets backwards."),
    ("1", "Toggle CPU box."),
    ("2", "Toggle MEM box."),
    ("3", "Toggle NET box."),
    ("4", "Toggle PROC box."),
    ("5", "Toggle GPU box."),
    ("d", "Toggle disks view in MEM box."),
    ("F2, o", "Shows options."),
    ("F1, ?, h", "Shows this window."),
    ("ctrl + z", "Sleep program and put in background."),
    ("ctrl + r", "Reloads config file from disk."),
    ("q, ctrl + c", "Quits program."),
    ("+, -", "Add/Subtract 100ms to/from update timer."),
    ("Up, Down", "Select in process list."),
    ("Enter", "Show detailed information for selected process."),
    (
        "Spacebar",
        "Expand/collapse the selected process in tree view.",
    ),
    ("C", "Expand/collapse the selected process' children."),
    ("Pg Up, Pg Down", "Jump 1 page in process list."),
    ("Home, End", "Jump to first or last page in process list."),
    ("Left, Right", "Select previous/next sorting column."),
    ("b, n", "Select previous/next network device."),
    ("i", "Toggle disks io mode with big graphs."),
    ("z", "Toggle totals reset for current network device"),
    ("a", "Toggle auto scaling for the network graphs."),
    ("y", "Toggle synced scaling mode for network graphs."),
    ("f, /", "To enter a process filter. Start with ! for regex."),
    ("F", "Follow selected process."),
    ("u", "Pause process list."),
    ("delete", "Clear any entered filter."),
    ("c", "Toggle per-core cpu usage of processes."),
    ("r", "Reverse sorting order in processes box."),
    ("e", "Toggle processes tree view."),
    ("E", "Collapse/expand all processes in tree view."),
    ("%", "Toggles memory display mode in processes box."),
    (
        "Selected +, -",
        "Expand/collapse the selected process in tree view.",
    ),
    (
        "Selected t",
        "Terminate selected process with SIGTERM - 15.",
    ),
    ("Selected k", "Kill selected process with SIGKILL - 9."),
    ("Selected s", "Select or enter signal to send to process."),
    ("Selected N", "Select new nice value for selected process."),
    ("", " "),
    ("", "For bug reporting and project updates, visit:"),
    ("", "https://github.com/aristocratos/btop"),
];

/// The key that btop does not have, after the one of this line
const RTOP_KEY: (&str, &str) = ("v", "Shows how long rtop runs and what it uses.");
const RTOP_KEY_AFTER: &str = "F1, ?, h";

fn help_text() -> Vec<(&'static str, &'static str)> {
    let mut text = HELP_TEXT.to_vec();
    if !looks_like_btop() {
        let at = text.iter().position(|(key, _)| *key == RTOP_KEY_AFTER);
        text.insert(at.map_or(0, |at| at + 1), RTOP_KEY);
    }
    text
}

/// Where rtop's users go instead of the last line of `HELP_TEXT`, which stays btop's
const RTOP_URL: &str = "https://github.com/colangelo/rtop";

const MENU_NORMAL: [[&str; 3]; 3] = [
    [
        "┌─┐┌─┐┌┬┐┬┌─┐┌┐┌┌─┐",
        "│ │├─┘ │ ││ ││││└─┐",
        "└─┘┴   ┴ ┴└─┘┘└┘└─┘",
    ],
    ["┬ ┬┌─┐┬  ┌─┐", "├─┤├┤ │  ├─┘", "┴ ┴└─┘┴─┘┴  "],
    ["┌─┐ ┬ ┬ ┬┌┬┐", "│─┼┐│ │ │ │ ", "└─┘└└─┘ ┴ ┴ "],
];

const MENU_SELECTED: [[&str; 3]; 3] = [
    [
        "╔═╗╔═╗╔╦╗╦╔═╗╔╗╔╔═╗",
        "║ ║╠═╝ ║ ║║ ║║║║╚═╗",
        "╚═╝╩   ╩ ╩╚═╝╝╚╝╚═╝",
    ],
    ["╦ ╦╔═╗╦  ╔═╗", "╠═╣╠╣ ║  ╠═╝", "╩ ╩╚═╝╩═╝╩  "],
    ["╔═╗ ╦ ╦ ╦╔╦╗ ", "║═╬╗║ ║ ║ ║  ", "╚═╝╚╚═╝ ╩ ╩  "],
];

const MENU_WIDTH: [i32; 3] = [19, 12, 12];

/// btop_menu.hpp `Menu::Menus`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menus {
    SizeError,
    SignalChoose,
    SignalSend,
    SignalReturn,
    Options,
    Help,
    Renice,
    Main,
    /// rtop's own: how long it runs and what it uses
    About,
}

const ALL_MENUS: [Menus; 9] = [
    Menus::SizeError,
    Menus::SignalChoose,
    Menus::SignalSend,
    Menus::SignalReturn,
    Menus::Options,
    Menus::Help,
    Menus::Renice,
    Menus::Main,
    Menus::About,
];

impl Menus {
    const fn bit(self) -> u16 {
        1 << self as u8
    }
}

/// What btop does at the end of `Menu::process`: `Runner::run("all", true, true)`, `Runner::run("overlay")` or
/// `clean_quit(0)`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    RunAll,
    Overlay,
    Quit,
    /// The options menu has to run: it changes the config and the theme, so the caller does it
    Options,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ret {
    NoChange,
    Changed,
    Closed,
    Switch,
    Quit,
}

/// What a menu reads and writes besides its own state
pub struct MenuCtx<'a, 'b> {
    pub env: &'a Env<'b>,
    pub banner: &'a mut Banner,
    /// `Runner::pause_output`
    pub pause_output: &'a mut bool,
    /// `Proc::detailed.entry.name`
    pub detailed_name: &'a str,
    pub processes: &'a mut dyn Processes,
    pub usage: &'a Usage,
}

/// btop's `Fx::color_regex`, `\033\[\d+;?\d?;?\d*;?\d*;?\d*(m){1}`: the length of the match at the start of `s`
fn color_len(s: &[u8]) -> Option<usize> {
    if s.len() < 4 || s[0] != 0x1b || s[1] != b'[' || !s[2].is_ascii_digit() {
        return None;
    }
    let mut semicolons = 0;
    for (i, &c) in s.iter().enumerate().skip(3) {
        match c {
            b'0'..=b'9' => {}
            b';' if semicolons < 4 => semicolons += 1,
            b'm' => return Some(i + 1),
            _ => break,
        }
    }
    None
}

/// `Fx::uncolor`: the string with all colours and text styling removed
pub fn uncolor(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let (mut from, mut i) = (0, 0);
    while i < bytes.len() {
        match color_len(&bytes[i..]) {
            Some(n) => {
                out.push_str(&s[from..i]);
                i += n;
                from = i;
            }
            None => i += 1,
        }
    }
    out.push_str(&s[from..]);
    out
}

/// btop_menu.hpp `msgBox::BoxTypes`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoxTypes {
    #[default]
    Ok,
    YesNo,
    NoYes,
}

/// btop_menu.hpp `msgBox::msgReturn`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MsgReturn {
    Invalid,
    OkYes,
    NoEsc,
    Select,
}

/// `Menu::msgBox`
#[derive(Default)]
pub struct MsgBox {
    box_contents: String,
    button_left: String,
    button_right: String,
    height: i32,
    width: i32,
    boxtype: BoxTypes,
    selected: i32,
    x: i32,
    y: i32,
}

impl MsgBox {
    pub fn new(env: &Env, width: i32, boxtype: BoxTypes, content: &[String], title: &str) -> Self {
        let square = env.cfg.get_b("tty_mode") || !env.cfg.get_b("rounded_corners");
        let pick = |a: &'static str, b: &'static str| if square { a } else { b };
        let right_up = pick(symbols::RIGHT_UP, symbols::ROUND_RIGHT_UP);
        let left_up = pick(symbols::LEFT_UP, symbols::ROUND_LEFT_UP);
        let right_down = pick(symbols::RIGHT_DOWN, symbols::ROUND_RIGHT_DOWN);
        let left_down = pick(symbols::LEFT_DOWN, symbols::ROUND_LEFT_DOWN);
        let height = content.len() as i32 + 7;
        let x = env.term_width / 2 - width / 2;
        let y = env.term_height / 2 - height / 2;
        let line = repeat(symbols::H_LINE, 6);
        let button_left = format!(
            "{left_up}{line}{}{}{left_down}{line}{}{}{}",
            mv::l(7),
            mv::d(2),
            mv::l(7),
            mv::u(1),
            symbols::V_LINE
        );
        let button_right = format!(
            "{}{}{}{line}{right_up}{}{}{line}{right_down}{}",
            symbols::V_LINE,
            mv::l(7),
            mv::u(1),
            mv::l(7),
            mv::d(2),
            mv::u(2)
        );
        let hi = env.theme.c("hi_fg");
        let mut box_contents =
            create_box(env, x, y, width, height, hi, true, title, "", 0) + &mv::d(1);
        for line in content {
            let pad = width / 2 - (to_bytes(&uncolor(line)).len() / 2) as i32 - 1;
            box_contents += &format!(
                "{}{}{line}{}{}",
                mv::SAVE,
                mv::r(pad),
                mv::RESTORE,
                mv::d(1)
            );
        }
        Self {
            box_contents,
            button_left,
            button_right,
            height,
            width,
            boxtype,
            selected: (boxtype == BoxTypes::NoYes) as i32,
            x,
            y,
        }
    }

    /// `msgBox::operator()`: draw and return the box as a string
    pub fn draw(&self, env: &Env, mouse_mappings: &mut HashMap<String, MouseLoc>) -> String {
        let th = env.theme;
        let ok = self.boxtype == BoxTypes::Ok;
        let pos = self.width / 2 - if ok { 6 } else { 14 };
        let color = |sel: i32| {
            if self.selected == sel {
                th.c("hi_fg")
            } else {
                th.c("div_line")
            }
        };
        let label = |sel: i32| {
            if self.selected == sel {
                th.c("title").to_string()
            } else {
                format!("{}{}", th.c("main_fg"), fx::UB)
            }
        };
        let mut out = format!(
            "{}{}{}{}{}{}{}{}{}",
            mv::d(1),
            mv::r(pos),
            fx::B,
            color(0),
            self.button_left,
            label(0),
            if ok { "    Ok    " } else { "    Yes    " },
            color(0),
            self.button_right
        );
        mouse_mappings.insert(
            "button1".into(),
            MouseLoc::new(
                self.y + self.height - 4,
                self.x + pos + 1,
                3,
                12 + (!ok) as i32,
            ),
        );
        if !ok {
            out += &format!(
                "{}{}{}{}    No    {}{}",
                mv::r(2),
                color(1),
                self.button_left,
                label(1),
                color(1),
                self.button_right
            );
            mouse_mappings.insert(
                "button2".into(),
                MouseLoc::new(self.y + self.height - 4, self.x + pos + 16, 3, 12),
            );
        }
        format!("{}{out}{}", self.box_contents, th.reset)
    }

    /// `msgBox::input`
    pub fn input(&mut self, key: &str) -> MsgReturn {
        let ok = self.boxtype == BoxTypes::Ok;
        let chosen = |selected: i32| {
            if selected == 0 {
                MsgReturn::OkYes
            } else {
                MsgReturn::NoEsc
            }
        };
        match key {
            "" => MsgReturn::Invalid,
            "escape" | "backspace" | "q" | "button2" => MsgReturn::NoEsc,
            "button1" => MsgReturn::OkYes,
            _ if ok && str_to_upper(key) == "O" => MsgReturn::OkYes,
            "enter" | "space" => chosen(self.selected),
            _ if ok => MsgReturn::Invalid,
            _ if str_to_upper(key) == "Y" => MsgReturn::OkYes,
            _ if str_to_upper(key) == "N" => MsgReturn::NoEsc,
            "right" | "tab" | "left" | "shift_tab" => {
                self.selected = 1 - self.selected;
                MsgReturn::Select
            }
            _ => MsgReturn::Invalid,
        }
    }
}

/// btop's `Menu` namespace
#[derive(Default)]
pub struct Menu {
    /// rtop's own look and keys, not btop's: `!looks_like_btop()`
    pub own: bool,
    /// `Menu::active`
    pub active: bool,
    /// `Menu::redraw`: the menu's background has to be made again (`calcSizes` sets it)
    pub redraw: bool,
    /// btop's `Global::overlay`
    pub overlay: String,
    pub mouse_mappings: HashMap<String, MouseLoc>,
    mask: u16,
    current: Option<Menus>,
    bg: String,
    message_box: MsgBox,
    // mainMenu's statics
    main_y: i32,
    main_selected: i32,
    colors_selected: [String; 3],
    colors_normal: [String; 3],
    // helpMenu's statics
    help_y: i32,
    help_x: i32,
    help_height: i32,
    help_page: i32,
    help_pages: i32,
    // optionsMenu's statics
    options: options::State,
    /// The key that `Action::Options` is for
    pending_key: String,
    proc_menus: proc_menus::ProcMenus,
    /// The second that the panel about rtop shows
    about_second: u64,
}

impl Menu {
    pub fn new() -> Self {
        Self {
            redraw: true,
            ..Self::default()
        }
    }

    /// The menus in rtop's own look, or in btop's
    pub fn with_look(own: bool) -> Self {
        Self { own, ..Self::new() }
    }

    /// `Menu::show`; <signal> is for `SignalSend`, -1 without
    pub fn show(&mut self, ctx: &mut MenuCtx, menu: Menus, signal: i32) -> Action {
        self.mask |= menu.bit();
        self.proc_menus.signal = signal;
        self.process(ctx, "")
    }

    /// `Menu::process`
    pub fn process(&mut self, ctx: &mut MenuCtx, key: &str) -> Action {
        let mut key = key;
        loop {
            if self.mask == 0 {
                self.active = false;
                self.overlay = String::new();
                *ctx.pause_output = false;
                self.bg = String::new();
                self.current = None;
                self.mouse_mappings.clear();
                return Action::RunAll;
            }

            let current = match self.current {
                Some(menu) if self.mask & menu.bit() != 0 => menu,
                _ => {
                    self.active = true;
                    self.redraw = true;
                    let (w, h) = (ctx.env.term_width, ctx.env.term_height);
                    let big = Menus::Main.bit()
                        | Menus::Options.bit()
                        | Menus::Help.bit()
                        | Menus::SignalChoose.bit();
                    let small = (self.mask & big != 0 && (w < 80 || h < 24)) || w < 50 || h < 20;
                    // this one fits everywhere
                    if small && self.mask != Menus::About.bit() {
                        self.mask = Menus::SizeError.bit();
                    }
                    //? The highest set bit wins
                    let mut menu = Menus::SizeError;
                    for m in ALL_MENUS {
                        if self.mask & m.bit() != 0 {
                            menu = m;
                        }
                    }
                    self.current = Some(menu);
                    menu
                }
            };

            let ret = match current {
                Menus::SizeError => self.size_error(ctx, key),
                Menus::Main => self.main_menu(ctx, key),
                Menus::Help => self.help_menu(ctx, key),
                Menus::Options => {
                    self.pending_key = key.to_string();
                    return Action::Options;
                }
                Menus::SignalChoose => self.signal_choose(ctx, key),
                Menus::SignalSend => self.signal_send(ctx, key),
                Menus::SignalReturn => self.signal_return(ctx, key),
                Menus::Renice => self.renice(ctx, key),
                Menus::About => self.about(ctx, key),
            };
            key = "";
            if let Some(action) = self.settle(ctx.pause_output, current, ret) {
                return action;
            }
        }
    }

    /// A mouse that moves with its button held presses the buttons it moves over, as in btop. Not in rtop's own menus that
    /// send a signal: there one cell of movement would be the second click, the one that sends it
    pub fn drag_presses(&self) -> bool {
        let sends = [Menus::SignalChoose, Menus::SignalSend].map(Some);
        !(self.own && sends.contains(&self.current))
    }

    /// The panel about rtop is open and a second old
    pub fn about_is_old(&self) -> bool {
        self.current == Some(Menus::About) && self.about_second != crate::ending::ran_for()
    }

    /// What `Menu::process` does with a menu's return code; None where it goes on to the next menu
    fn settle(&mut self, pause_output: &mut bool, current: Menus, ret: Ret) -> Option<Action> {
        match ret {
            Ret::Closed => {
                self.mask &= !current.bit();
                self.mouse_mappings.clear();
                self.bg.clear();
                *pause_output = false;
            }
            Ret::Quit => return Some(Action::Quit),
            _ if self.redraw => {
                self.redraw = false;
                return Some(Action::RunAll);
            }
            Ret::Changed => return Some(Action::Overlay),
            Ret::Switch => {
                *pause_output = false;
                self.bg.clear();
                self.redraw = true;
                self.mouse_mappings.clear();
            }
            Ret::NoChange => return Some(Action::None),
        }
        None
    }

    /// The menu that is now on the screen, on rtop's surfaces or as btop's
    fn show_overlay(&mut self, env: &Env, out: String) {
        self.overlay = match Look::new(env, self.own) {
            Some(look) => look.paint(env.theme, &out),
            None => out,
        };
    }

    /// `msgBox::clear`
    fn clear_message_box(&mut self) {
        self.message_box = MsgBox::default();
        self.mouse_mappings.remove("button1");
        self.mouse_mappings.remove("button2");
    }

    fn size_error(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        let env = ctx.env;
        if self.redraw {
            let th = env.theme;
            let content = [
                format!(
                    "{}{}Error:{}{}",
                    fx::B,
                    th.g("used")[100],
                    th.c("main_fg"),
                    fx::UB
                ),
                format!("Terminal size too small to{}", th.reset),
                format!("display menu or box!{}", th.reset),
            ];
            self.message_box = MsgBox::new(env, 45, BoxTypes::Ok, &content, "error");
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

    fn main_menu(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        const OPTIONS: i32 = 0;
        const HELP: i32 = 1;
        const QUIT: i32 = 2;
        let env = ctx.env;
        let th = env.theme;
        let tty_mode = env.cfg.get_b("tty_mode");
        if self.bg.is_empty() {
            self.main_selected = 0;
        }
        let mut retval = Ret::Changed;
        let mut enter = false;

        if self.redraw {
            self.main_y = env.term_height / 2 - 10;
            self.bg = Look::new(env, self.own).map_or(String::new(), |look| {
                let at = (env.term_width / 2 - 17, self.main_y + 2);
                area(&look.panel, at, (34, 15))
            });
            self.bg += &banner_gen(ctx.banner, env, self.main_y, 0, true, false);
            if !tty_mode {
                // btop asks for these with hex_to_color's defaults: truecolor even with truecolor off
                let color = |hex: &str| hex_to_color(hex, false, "fg");
                self.colors_selected = logo_colors().map(color);
                self.colors_normal = [color("#CC"), color("#AA"), color("#80")];
            }
        } else if matches!(key, "escape" | "q" | "m" | "mouse_click") {
            return Ret::Closed;
        } else if let Some(button) = key.strip_prefix("button_") {
            let new_select = button.bytes().last().map_or(0, |b| b as i32 - '0' as i32);
            if new_select == self.main_selected {
                enter = true;
            } else {
                self.main_selected = new_select;
            }
        } else if matches!(key, "enter" | "space") {
            enter = true;
        } else if matches!(key, "down" | "tab" | "mouse_scroll_down" | "j") {
            self.main_selected += 1;
            if self.main_selected > 2 {
                self.main_selected = 0;
            }
        } else if matches!(key, "up" | "shift_tab" | "mouse_scroll_up" | "k") {
            self.main_selected -= 1;
            if self.main_selected < 0 {
                self.main_selected = 2;
            }
        } else {
            retval = Ret::NoChange;
        }

        if enter {
            match self.main_selected {
                OPTIONS => {
                    self.mask |= Menus::Options.bit();
                    self.current = Some(Menus::Options);
                    return Ret::Switch;
                }
                HELP => {
                    self.mask |= Menus::Help.bit();
                    self.current = Some(Menus::Help);
                    return Ret::Switch;
                }
                QUIT => return Ret::Quit,
                _ => {}
            }
        }

        if retval == Ret::Changed {
            let mut out = format!("{}{}{}", self.bg, th.reset, fx::B);
            let mut cy = self.main_y + 7;
            for i in 0..3 {
                let selected = i as i32 == self.main_selected;
                if tty_mode {
                    out += th.c(if selected { "hi_fg" } else { "main_fg" });
                }
                let menu = if !tty_mode && selected {
                    &MENU_SELECTED[i]
                } else {
                    &MENU_NORMAL[i]
                };
                let colors = if selected {
                    &self.colors_selected
                } else {
                    &self.colors_normal
                };
                let col = env.term_width / 2 - MENU_WIDTH[i] / 2;
                if self.redraw {
                    self.mouse_mappings.insert(
                        format!("button_{i}"),
                        MouseLoc::new(cy, col, 3, MENU_WIDTH[i]),
                    );
                }
                for (ic, line) in menu.iter().enumerate() {
                    out += &mv::to(cy, col);
                    cy += 1;
                    if !tty_mode {
                        out += &colors[ic];
                    }
                    out += line;
                }
            }
            out += &th.reset;
            self.show_overlay(env, out);
        }

        if self.redraw { Ret::Changed } else { retval }
    }

    fn help_menu(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        let env = ctx.env;
        let th = env.theme;
        let help_text = help_text();
        let entries = help_text.len() as i32;
        if self.bg.is_empty() {
            self.help_page = 0;
        }
        let mut retval = Ret::Changed;

        if self.redraw {
            self.help_y = 1.max(env.term_height / 2 - 4 - entries / 2);
            self.help_x = env.term_width / 2 - 39;
            self.help_height = (env.term_height - 6).min(entries + 3);
            let rows = self.help_height - 3;
            self.help_pages = (entries as f64 / rows as f64).ceil() as i32;
            self.help_page = 0;
            self.bg = Look::new(env, self.own).map_or(String::new(), |look| {
                area(&look.bar, (self.help_x, self.help_y + 2), (78, 4))
            });
            self.bg += &banner_gen(ctx.banner, env, self.help_y, 0, true, false);
            self.bg += &create_box(
                env,
                self.help_x,
                self.help_y + 6,
                78,
                self.help_height,
                th.c("hi_fg"),
                true,
                "help",
                "",
                0,
            );
        } else if matches!(
            key,
            "escape" | "q" | "h" | "backspace" | "space" | "enter" | "mouse_click"
        ) {
            return Ret::Closed;
        } else if self.help_pages > 1
            && matches!(
                key,
                "down" | "j" | "page_down" | "tab" | "mouse_scroll_down"
            )
        {
            self.help_page += 1;
            if self.help_page >= self.help_pages {
                self.help_page = 0;
            }
        } else if self.help_pages > 1
            && matches!(
                key,
                "up" | "k" | "page_up" | "shift_tab" | "mouse_scroll_up"
            )
        {
            self.help_page -= 1;
            if self.help_page < 0 {
                self.help_page = self.help_pages - 1;
            }
        } else {
            retval = Ret::NoChange;
        }

        if retval == Ret::Changed {
            let (x, y, height) = (self.help_x, self.help_y, self.help_height);
            let mut out = self.bg.clone();
            if self.help_pages > 1 {
                out += &format!(
                    "{}{}{}{}{}{} page {}/{} {}{}{}{}",
                    mv::to(y + height + 6, x + 2),
                    th.c("hi_fg"),
                    symbols::TITLE_LEFT_DOWN,
                    fx::B,
                    symbols::UP,
                    th.c("title"),
                    self.help_page + 1,
                    self.help_pages,
                    th.c("hi_fg"),
                    symbols::DOWN,
                    fx::UB,
                    symbols::TITLE_RIGHT_DOWN
                );
            }
            let mut cy = y + 7;
            out += &format!(
                "{}{}{}{}Description:",
                mv::to(cy, x + 1),
                th.c("title"),
                fx::B,
                cjust("Key:", 20)
            );
            let first = 0.max((height - 3) * self.help_page) as usize;
            for (key, description) in help_text
                .iter()
                .skip(first)
                .take((height - 3).max(0) as usize)
            {
                cy += 1;
                let description = match *description {
                    "https://github.com/aristocratos/btop" if !looks_like_btop() => RTOP_URL,
                    text => text,
                };
                out += &format!(
                    "{}{}{}{}{}{}{description}",
                    mv::to(cy, x + 1),
                    th.c("hi_fg"),
                    fx::B,
                    cjust(key, 20),
                    th.c("main_fg"),
                    fx::UB
                );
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
    use crate::config::Config;
    use crate::shared::Shared;
    use crate::theme::Theme;

    struct Fixture {
        cfg: Config,
        theme: Theme,
        shared: Shared,
        banner: Banner,
        paused: bool,
        size: (i32, i32),
    }

    impl Fixture {
        fn new(width: i32, height: i32) -> Self {
            let cfg = Config::new();
            let mut theme = Theme::new();
            theme.set_theme(&cfg);
            Self {
                cfg,
                theme,
                shared: Shared::default(),
                banner: Banner::default(),
                paused: true,
                size: (width, height),
            }
        }

        fn key(&mut self, menu: &mut Menu, key: &str, show: Option<Menus>) -> Action {
            let env = Env {
                cfg: &self.cfg,
                theme: &self.theme,
                shared: &self.shared,
                term_width: self.size.0,
                term_height: self.size.1,
            };
            let mut ctx = MenuCtx {
                env: &env,
                banner: &mut self.banner,
                pause_output: &mut self.paused,
                detailed_name: "",
                processes: &mut *processes(true),
                usage: &Usage::default(),
            };
            match show {
                Some(m) => menu.show(&mut ctx, m, -1),
                None => menu.process(&mut ctx, key),
            }
        }
    }

    #[test]
    fn uncolor_removes_what_btop_regex_matches() {
        let s = "\x1b[38;2;1;2;3ma\x1b[1mb\x1b[0m\x1b[48;5;16mc\x1b[2;3f\x1b[4C\x1b[s\x1b[m";
        assert_eq!(uncolor(s), "abc\x1b[2;3f\x1b[4C\x1b[s\x1b[m");
    }

    #[test]
    fn msg_box_input() {
        let mut ok = MsgBox::default();
        for (key, want) in [
            ("", MsgReturn::Invalid),
            ("escape", MsgReturn::NoEsc),
            ("o", MsgReturn::OkYes),
            ("enter", MsgReturn::OkYes),
            ("y", MsgReturn::Invalid),
            ("right", MsgReturn::Invalid),
        ] {
            assert_eq!(ok.input(key), want, "{key}");
        }
        let mut yes_no = MsgBox {
            boxtype: BoxTypes::YesNo,
            ..MsgBox::default()
        };
        assert_eq!(yes_no.input("y"), MsgReturn::OkYes);
        assert_eq!(yes_no.input("N"), MsgReturn::NoEsc);
        assert_eq!(yes_no.input("right"), MsgReturn::Select);
        assert_eq!(yes_no.input("space"), MsgReturn::NoEsc);
        assert_eq!(yes_no.input("shift_tab"), MsgReturn::Select);
        assert_eq!(yes_no.input("enter"), MsgReturn::OkYes);
    }

    #[test]
    fn main_menu_opens_moves_and_closes() {
        let mut f = Fixture::new(120, 40);
        let mut menu = Menu::new();
        assert_eq!(f.key(&mut menu, "", Some(Menus::Main)), Action::RunAll);
        assert!(menu.active);
        assert_eq!(
            menu.mouse_mappings["button_0"],
            MouseLoc::new(17, 51, 3, 19)
        );
        assert_eq!(f.key(&mut menu, "x", None), Action::None);
        assert_eq!(f.key(&mut menu, "up", None), Action::Overlay);
        assert_eq!(menu.main_selected, 2);
        assert_eq!(f.key(&mut menu, "enter", None), Action::Quit);
        assert_eq!(f.key(&mut menu, "escape", None), Action::RunAll);
        assert!(!menu.active && !f.paused && menu.overlay.is_empty());
    }

    #[test]
    fn help_from_the_main_menu_returns_to_it() {
        let mut f = Fixture::new(120, 40);
        let mut menu = Menu::new();
        f.key(&mut menu, "", Some(Menus::Main));
        f.key(&mut menu, "down", None);
        assert_eq!(f.key(&mut menu, "enter", None), Action::RunAll);
        assert_eq!(menu.current, Some(Menus::Help));
        assert_eq!(menu.help_pages, 2);
        assert_eq!(f.key(&mut menu, "down", None), Action::Overlay);
        assert!(menu.overlay.contains("page 2/2"));
        assert_eq!(f.key(&mut menu, "escape", None), Action::RunAll);
        assert_eq!(menu.current, Some(Menus::Main));
        assert_eq!(menu.main_selected, 0);
    }

    #[test]
    fn small_terminal_shows_the_size_error() {
        let mut f = Fixture::new(79, 30);
        let mut menu = Menu::new();
        assert_eq!(f.key(&mut menu, "", Some(Menus::Main)), Action::RunAll);
        assert_eq!(menu.current, Some(Menus::SizeError));
        assert_eq!(f.key(&mut menu, "enter", None), Action::RunAll);
        assert!(!menu.active);
    }
}
