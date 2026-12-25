// Port of the Proc namespace of btop_draw.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The process box: its state, `Proc::selection` and `Proc::draw`.

use std::collections::HashSet;
use std::fmt::Write as _;

use super::*;
use crate::collect::proc::{Detailed, ProcInfo, ProcList};
use crate::text_edit::TextEdit;
use crate::tools::{
    cjust, replace_ascii_control, rtrim, ulen, utf_cjust, utf_ljust, wide_luresize, wide_ulen,
    wide_uresize,
};

/// A setting that drawing the box changes
#[derive(Clone, Copy, Debug)]
enum Change {
    Bool(&'static str, bool),
    Int(&'static str, i32),
}

#[derive(Default, Clone, Debug)]
pub struct Proc {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub select_max: i32,
    pub shown: bool,
    pub redraw: bool,
    pub is_last_process_in_list: bool,
    pub user_size: i32,
    pub thread_size: i32,
    pub prog_size: i32,
    pub cmd_size: i32,
    pub tree_size: i32,
    pub box_: String,
    /// The first process shown, and the selected row (0: none)
    pub start: i32,
    pub selected: i32,
    /// The process in the selected row
    pub selected_pid: i32,
    selected_name: String,
    selected_depth: i32,
    /// The settings that the last frame changed
    changes: Vec<Change>,
    /// The filter while it is typed, and the one before
    pub filter: TextEdit,
    pub old_filter: String,
    /// The row of the scroll bar's handle
    pub scroll_pos: i32,
    detailed_cpu_graph: Option<Graph>,
    detailed_mem_graph: Option<Graph>,
    previous_banner_shown: bool,
    /// The small cpu graphs, by pid
    pub graphs: HashMap<u32, Graph>,
    /// Whether a command line has characters 2 columns wide, by pid
    wide_cmd: HashMap<u32, bool>,
    /// Updates since the entries of dead processes were cleared out
    counter: i32,
}

impl Proc {
    /// Rows for processes in the list, below the detail view when <show_detailed>
    fn select_max(&self, show_detailed: bool, banner_shown: bool) -> i32 {
        self.select_max - i32::from(show_detailed) * 8 - i32::from(banner_shown)
    }

    /// What btop's `Config::unlock` takes over from the last frame
    pub fn write_back(&mut self, cfg: &mut Config) {
        if self.shown {
            cfg.set_i("selected_pid", self.selected_pid);
            cfg.set_s("selected_name", &self.selected_name);
            cfg.set_i("proc_start", self.start);
            cfg.set_i("proc_selected", self.selected);
            cfg.set_i("selected_depth", self.selected_depth);
        }
        for change in self.changes.drain(..) {
            match change {
                Change::Bool(name, value) => cfg.set_b(name, value),
                Change::Int(name, value) => cfg.set_i(name, value),
            }
        }
    }

    /// Move current selection/view to the selected process when collapsing/expanding in the tree
    pub fn locate_selection(&self, cfg: &mut Config, list: &ProcList) {
        let selected = |p: &&ProcInfo| p.pid as i32 == self.selected_pid;
        let Some(p) = list.procs.iter().find(selected) else {
            return;
        };
        let (row, start) = (p.tree_index as i32, cfg.get_i("proc_start"));
        if start >= row || start <= row - self.select_max {
            cfg.set_i("proc_start", 0.max(row - 1));
        }
        cfg.set_i("proc_selected", row - cfg.get_i("proc_start") + 1);
    }

    /// btop's `Proc::selection`: scroll or select with <key> among <numpids> processes. Returns the selected row, None
    /// when nothing changed
    pub fn selection(&mut self, cfg: &mut Config, key: &str, numpids: i32) -> Option<i32> {
        let mut start = cfg.get_i("proc_start");
        let mut selected = cfg.get_i("proc_selected");
        let last_selected = cfg.get_i("proc_last_selected");
        let show_detailed = cfg.get_b("show_detailed");
        let mut select_max = self.select_max(show_detailed, cfg.get_b("proc_banner_shown"));
        let mut changed = false;

        // Return the selection from the detailed view to the followed process before moving the selection
        // Disengage following mode when moving the selection unless paused
        if cfg.get_b("follow_process") {
            if show_detailed
                && selected == 0
                && cfg.get_b("should_selection_return_to_followed")
                && cfg.get_i("detailed_pid") == cfg.get_i("followed_pid")
            {
                selected = cfg.get_i("proc_followed");
                cfg.set_b("should_selection_return_to_followed", false);
                changed = true;
            }
            if !cfg.get_b("pause_proc_list") {
                cfg.set_b("follow_process", false);
                cfg.set_i("followed_pid", 0);
                cfg.set_i("proc_followed", 0);
                select_max += 1;
            }
            self.redraw = true;
        }
        let last_start = numpids - select_max;
        let vim_keys = cfg.get_b("vim_keys");
        let key = match key {
            "k" if vim_keys => "up",
            "j" if vim_keys => "down",
            "g" if vim_keys => "home",
            "G" if vim_keys => "end",
            key => key,
        };
        match key {
            "up" if selected > 0 => {
                if start > 0 && selected == 1 {
                    start -= 1;
                } else {
                    selected -= 1;
                }
                if last_selected > 0 {
                    cfg.set_i("proc_last_selected", 0);
                }
            }
            "mouse_scroll_up" if start > 0 => start = 0.max(start - 3),
            "mouse_scroll_down" if start < last_start => start = last_start.min(start + 3),
            "down" => {
                if start < last_start && selected == select_max {
                    start += 1;
                } else if selected == 0 && last_selected > 0 {
                    selected = last_selected;
                    cfg.set_i("proc_last_selected", 0);
                } else {
                    selected += 1;
                }
            }
            "page_up" => {
                if selected > 0 && start == 0 {
                    selected = 0;
                } else {
                    start = 0.max(start - select_max);
                }
            }
            "page_down" => {
                if selected > 0 && start >= last_start {
                    selected = select_max;
                } else {
                    start = (start + select_max).clamp(0, 0.max(last_start));
                }
            }
            "home" => {
                start = 0;
                if selected > 0 {
                    selected = 1;
                }
            }
            "end" => {
                start = 0.max(last_start);
                if selected > 0 {
                    selected = select_max;
                }
            }
            _ => {
                if let Some(row) = key.strip_prefix("mousey") {
                    let row = f64::from(row.parse::<i32>().unwrap_or(0));
                    let at = row * f64::from(last_start - 2) / f64::from(select_max - 2);
                    start = round_i(at).clamp(0, 0.max(last_start));
                }
            }
        }
        changed |= start != cfg.get_i("proc_start") || selected != cfg.get_i("proc_selected");
        cfg.set_i("proc_start", start);
        cfg.set_i("proc_selected", selected);
        changed.then_some(selected)
    }
}

/// A number as C++'s fmt prints it, which writes "nan" in small letters and with its sign
fn fixed(value: f64, precision: usize) -> String {
    match (value.is_nan(), value.is_sign_negative()) {
        (true, true) => "-nan".to_string(),
        (true, false) => "nan".to_string(),
        _ => format!("{value:.precision$}"),
    }
}

/// "9.9", "12.34", "123", "1234" or "12.k": what btop makes of a process's cpu percentage, cut to 4 characters when drawn
fn proc_cpu_text(cpu: f64) -> String {
    let mut text = fixed(cpu, 2);
    if cpu < 10.0 || (100.0..1000.0).contains(&cpu) {
        text.truncate(3);
    } else if cpu >= 10_000.0 {
        text = format!("{:.2}", cpu / 1000.0);
        text.truncate(3);
        if text.ends_with('.') {
            text.pop();
        }
        text.push('k');
    }
    text
}

/// "0%", "1.2%" or "12%"
fn proc_mem_text(mem: u64, total: u64) -> String {
    let percent = (mem as f64 * 100.0 / total as f64).clamp(0.0, 100.0);
    let mut text = if percent < 0.01 {
        "0".to_string()
    } else {
        format!("{percent:.1}")
    };
    text.truncate(3);
    if text.ends_with('.') {
        text.pop();
    }
    text + "%"
}

/// A button of one line, for the mouse
fn button(buttons: &mut HashMap<String, MouseLoc>, name: &str, line: i32, col: i32, width: i32) {
    buttons.insert(name.into(), MouseLoc::new(line, col, 1, width));
}

/// The part of the detail box that does not change with every update
fn detail_frame(
    env: &Env,
    p: &Proc,
    detailed: &Detailed,
    detail: &DetailBox,
    selected: i32,
    follow_process: bool,
) -> String {
    let (cfg, th) = (env.cfg, env.theme);
    let (x, width, y) = (p.x, p.width, p.y + 8);
    let title_left = format!("{}{}", th.c("proc_box"), symbols::TITLE_LEFT);
    let title_right = format!("{}{}", th.c("proc_box"), symbols::TITLE_RIGHT);
    let DetailBox {
        d_x,
        d_y,
        d_width,
        dgraph_width,
        item_fit,
        item_width,
    } = *detail;

    //? Draw structure of details box
    let pid = detailed.entry.pid.to_string();
    // btop's unsigned numbers wrap below 0
    let name_width = usize::try_from(dgraph_width - pid.len() as i32 - 7).unwrap_or(usize::MAX);
    let mut out = format!(
        "{}{}{}{}{title_left}{}{}{}{}proc{}{title_right}{}{}{}{title_left}{}{}{pid}{}{title_right}\
         {title_left}{}{}{}{}{title_right}",
        mv::to(y, x),
        th.c("proc_box"),
        symbols::DIV_LEFT,
        symbols::H_LINE,
        th.c("hi_fg"),
        fx::B,
        if cfg.get_b("tty_mode") {
            "4"
        } else {
            symbols::SUPERSCRIPT[4]
        },
        th.c("title"),
        fx::UB,
        symbols::H_LINE.repeat((width - 10).max(0) as usize),
        symbols::DIV_RIGHT,
        mv::to(d_y, x + 2),
        fx::B,
        th.c("title"),
        fx::UB,
        fx::B,
        th.c("title"),
        wide_uresize(&detailed.entry.name, name_width),
        fx::UB,
    );
    out += &format!(
        "{}{}{}{}{}{}",
        mv::to(d_y, d_x - 1),
        th.c("proc_box"),
        symbols::DIV_UP,
        mv::to(y, d_x - 1),
        symbols::DIV_DOWN,
        th.c("div_line")
    );
    for i in 1..8 {
        out += &mv::to(d_y + i, d_x - 1);
        out += symbols::V_LINE;
    }

    let inactive = detailed.status == "Dead" || selected > 0;
    let (t_color, hi_color) = if inactive {
        (th.c("inactive_fg"), th.c("inactive_fg"))
    } else {
        (th.c("title"), th.c("hi_fg"))
    };
    out += &mv::to(d_y, d_x + 1);
    if width > 55 {
        // btop turns bold off once more in front of the first one
        let first = format!(
            "{title_left}{hi_color}{}t{t_color}erminate{}",
            fx::B,
            fx::UB
        );
        out += &format!("{}{first}{title_right}", fx::UB);
    }
    let kill = if cfg.get_b("vim_keys") { "K" } else { "k" };
    for (key, rest) in [(kill, "ill"), ("s", "ignals"), ("N", "ice")] {
        out += &format!(
            "{title_left}{hi_color}{}{key}{t_color}{rest}{}{title_right}",
            fx::B,
            fx::UB
        );
    }
    if width > 77 {
        out += &format!(
            "{title_left}{}{hi_color}F{t_color}ollow{}{title_right}",
            if follow_process { fx::B } else { "" },
            fx::UB
        );
    }

    //? Labels
    let labels = [
        "Status:", "Elapsed:", "IO/R:", "IO/W:", "Parent:", "User:", "Threads:", "Nice:",
    ];
    out += &format!("{}{}{}", mv::to(d_y + 1, d_x + 1), fx::B, th.c("title"));
    for label in &labels[..item_fit.clamp(2, 8) as usize] {
        out += &cjust(label, item_width);
    }

    //? Command line
    for (i, letter) in ["C", "M", "D"].iter().enumerate() {
        out += &mv::to(d_y + 5 + i as i32, d_x + 1);
        out += letter;
    }
    out += th.c("main_fg");
    out += fx::UB;
    let cmd = replace_ascii_control(&detailed.entry.cmd);
    let (cmd_size, line) = (wide_ulen(&cmd) as i32, d_width - 5);
    let lines = 3.min((f64::from(cmd_size) / f64::from(line)).ceil() as i32);
    for i in 0..lines {
        out += &mv::to(d_y + 5 + if lines == 1 { 1 } else { i }, d_x + 3);
        let rest = wide_luresize(&cmd, (cmd_size - line * i) as usize);
        out += &utf_cjust(&rest, line as usize, true);
    }
    out
}

/// Where the parts of the detail box are
struct DetailBox {
    dgraph_width: i32,
    d_width: i32,
    d_x: i32,
    d_y: i32,
    item_fit: i32,
    item_width: usize,
}

impl DetailBox {
    fn new(p: &Proc) -> Self {
        let dgraph_width = (p.width / 3).max(p.width - 121);
        let d_width = p.width - dgraph_width - 1;
        let item_fit = (d_width - 2) / 10;
        Self {
            dgraph_width,
            d_width,
            d_x: p.x + dgraph_width + 1,
            d_y: p.y,
            item_fit,
            item_width: ((d_width - 2) / item_fit.clamp(1, 8)) as usize,
        }
    }
}

impl Draw {
    /// `Proc::draw`
    pub fn proc_draw(
        &mut self,
        env: &Env,
        list: &ProcList,
        force_redraw: bool,
        data_same: bool,
    ) -> String {
        let cfg = env.cfg;
        let th = env.theme;
        let sh = env.shared;
        let p = &mut self.proc_;
        let buttons = &mut self.mouse_mappings;
        let proc_tree = cfg.get_b("proc_tree");
        let vim_keys = cfg.get_b("vim_keys");
        let show_graphs = cfg.get_b("proc_cpu_graphs");
        let mem_bytes = cfg.get_b("proc_mem_bytes");
        let pause_proc_list = cfg.get_b("pause_proc_list");
        let mut follow_process = cfg.get_b("follow_process");
        let mut followed_pid = cfg.get_i("followed_pid");
        let mut followed = cfg.get_i("proc_followed");
        let mut should_selection_return_to_followed =
            cfg.get_b("should_selection_return_to_followed");
        let mut proc_banner_shown = pause_proc_list || follow_process;
        let (plist, detailed) = (&list.procs[..], &list.detailed);
        let detailed_pid = cfg.get_i("detailed_pid");
        let show_detailed = cfg.get_b("show_detailed") && detailed.last_pid as i32 == detailed_pid;
        let detail = show_detailed.then(|| DetailBox::new(p));
        let mut start = cfg.get_i("proc_start");
        let mut selected = cfg.get_i("proc_selected");
        let mut select_max = p.select_max(show_detailed, proc_banner_shown);
        let numpids = list.numpids();
        let hidden = |process: &ProcInfo| {
            process.filtered || (proc_tree && process.tree_index == plist.len())
        };
        let (x, width) = (p.x, p.width);
        let (y, height) = if show_detailed {
            (p.y + 8, p.height - 8)
        } else {
            (p.y, p.height)
        };
        if force_redraw {
            p.redraw = true;
        }
        let mut out = String::new();
        p.changes.clear();
        p.changes
            .push(Change::Bool("proc_banner_shown", proc_banner_shown));

        //? Move current selection/view to the selected process when a process should be followed
        //? Restore view and selection to the detailed view process when detailed view is closed
        let restore_detailed_pid = cfg.get_i("restore_detailed_pid");
        let restore = restore_detailed_pid > 0;
        if restore || (follow_process && (!pause_proc_list || cfg.get_b("update_following"))) {
            p.changes.push(Change::Bool("update_following", false));
            let pid = if restore {
                restore_detailed_pid
            } else {
                followed_pid
            };
            let row = plist
                .iter()
                .filter(|process| !hidden(process))
                .position(|process| process.pid as i32 == pid);
            if let Some(row) = row {
                let row = row as i32 + 1;
                let list_middle = select_max / 2 + select_max % 2;
                start = 0.max(row - list_middle);
                followed = if row < list_middle {
                    row
                } else if start > numpids - select_max {
                    select_max - numpids + row
                } else {
                    list_middle
                };
                if !restore {
                    should_selection_return_to_followed = true;
                    p.changes.push(Change::Int("proc_followed", followed));
                    p.changes
                        .push(Change::Bool("should_selection_return_to_followed", true));
                }
                selected = if restore || followed_pid != detailed_pid {
                    followed
                } else {
                    0
                };
            } else if !restore {
                (followed_pid, follow_process) = (0, false);
                proc_banner_shown = pause_proc_list;
                p.changes.extend([
                    Change::Int("followed_pid", 0),
                    Change::Bool("follow_process", false),
                    Change::Bool("proc_banner_shown", proc_banner_shown),
                    Change::Int("proc_followed", 0),
                ]);
                if !proc_banner_shown {
                    select_max += 1;
                }
            }
            if restore {
                p.changes.push(Change::Int("restore_detailed_pid", 0));
            }
        }

        //? Handle selection edge cases when list view is showing bottom of list
        //? for Pause and Following modes
        let proc_banner_changed = proc_banner_shown != p.previous_banner_shown;
        p.previous_banner_shown = proc_banner_shown;
        if proc_banner_changed && !proc_banner_shown && start + select_max - 1 == numpids {
            selected += 1;
        } else if pause_proc_list && selected > select_max {
            start += 1;
        }

        //? redraw if selection reaches or leaves the end of the list
        if selected != cfg.get_i("proc_last_selected") {
            if selected >= select_max && start >= numpids - select_max {
                p.redraw = true;
                p.is_last_process_in_list = true;
            } else if p.is_last_process_in_list {
                p.redraw = true;
                p.is_last_process_in_list = false;
            }
        }

        let kill_key = if vim_keys { "K" } else { "k" };
        //* Redraw elements not needed to be updated every cycle
        if p.redraw {
            for key in ["t", "K", "k", "s", "N", "F", "enter", "info_enter"] {
                buttons.remove(key);
            }
            out = p.box_.clone();
            let title_left = format!("{}{}", th.c("proc_box"), symbols::TITLE_LEFT);
            let title_right = format!("{}{}", th.c("proc_box"), symbols::TITLE_RIGHT);
            let title_left_down = format!("{}{}", th.c("proc_box"), symbols::TITLE_LEFT_DOWN);
            let title_right_down = format!("{}{}", th.c("proc_box"), symbols::TITLE_RIGHT_DOWN);

            //? Adapt sizes of text fields
            p.user_size = if width < 75 { 5 } else { 10 };
            p.thread_size = if width < 75 { -1 } else { 4 };
            p.prog_size = if width > 70 {
                16
            } else if width > 55 {
                8
            } else {
                width - p.user_size - p.thread_size - 33
            };
            p.cmd_size = if width > 55 {
                width - p.prog_size - p.user_size - p.thread_size - 33
            } else {
                -1
            };
            p.tree_size = width - p.user_size - p.thread_size - 23;
            if !show_graphs {
                p.cmd_size += 5;
                p.tree_size += 5;
            }

            //? Detailed box
            if let Some(detail) = &detail {
                //? Create cpu and mem graphs if process is alive
                if detailed.status != "Dead" || pause_proc_list {
                    let style = GraphStyle {
                        symbol: cfg.get_s("graph_symbol_proc"),
                        ..Default::default()
                    };
                    p.detailed_cpu_graph = Some(Graph::new(
                        th,
                        cfg,
                        (detail.dgraph_width - 1, 7),
                        "cpu",
                        &detailed.cpu_percent,
                        GraphStyle {
                            no_zero: true,
                            ..style
                        },
                    ));
                    p.detailed_mem_graph = Some(Graph::new(
                        th,
                        cfg,
                        (detail.d_width / 3, 1),
                        "",
                        &detailed.mem_bytes,
                        GraphStyle {
                            max_value: detailed.first_mem,
                            ..style
                        },
                    ));
                }
                out += &detail_frame(env, p, detailed, detail, selected, follow_process);
                let mut col = detail.d_x + 2;
                let alive = detailed.status != "Dead";
                if width > 55 {
                    if alive && selected == 0 {
                        button(buttons, "t", detail.d_y, col, 9);
                    }
                    col += 11;
                }
                if alive && selected == 0 {
                    button(buttons, kill_key, detail.d_y, col, 4);
                    button(buttons, "s", detail.d_y, col + 6, 7);
                    button(buttons, "N", detail.d_y, col + 15, 5);
                    col += 22;
                }
                if width > 77 && selected == 0 {
                    button(buttons, "F", detail.d_y, col, 6);
                }
            }

            //? Filter
            let filtering = cfg.get_b("proc_filtering");
            let filter_width = 6.max(width - 66) as usize;
            let filter_text = if filtering {
                p.filter.render(filter_width)
            } else {
                uresize(cfg.get_s("proc_filter"), filter_width)
            };
            out += &format!(
                "{}{title_left}{}{}f{}{}{}{}{}{title_right}",
                mv::to(y, x + 9),
                if !filter_text.is_empty() { fx::B } else { "" },
                th.c("hi_fg"),
                th.c("title"),
                if !filter_text.is_empty() {
                    format!(" {filter_text}")
                } else {
                    "ilter".to_string()
                },
                if !filtering && !filter_text.is_empty() {
                    format!("{} del", th.c("hi_fg"))
                } else {
                    String::new()
                },
                if filtering {
                    format!("{} {}", th.c("hi_fg"), symbols::ENTER)
                } else {
                    String::new()
                },
                fx::UB
            );

            if !filtering {
                let length = if filter_text.is_empty() {
                    6
                } else {
                    ulen(&filter_text) as i32 + 2
                };
                button(buttons, "f", y, x + 10, length);
                if filter_text.is_empty() {
                    buttons.remove("delete");
                } else {
                    button(buttons, "delete", y, x + 11 + length, 3);
                }
            }

            //? pause, per-core, reverse, tree and sorting
            let sorting = cfg.get_s("proc_sorting");
            let sort_len = sorting.len() as i32;
            let sort_pos = x + width - sort_len - 8;

            if width > 60 + sort_len {
                button(buttons, "u", y, sort_pos - 31, 5);
                out += &format!(
                    "{}{title_left}{}{}pa{}u{}se{}{title_right}",
                    mv::to(y, sort_pos - 32),
                    if pause_proc_list { fx::B } else { "" },
                    th.c("title"),
                    th.c("hi_fg"),
                    th.c("title"),
                    fx::UB
                );
            }
            if width > 55 + sort_len {
                button(buttons, "c", y, sort_pos - 24, 8);
                out += &format!(
                    "{}{title_left}{}{}per-{}c{}ore{}{title_right}",
                    mv::to(y, sort_pos - 25),
                    if cfg.get_b("proc_per_core") {
                        fx::B
                    } else {
                        ""
                    },
                    th.c("title"),
                    th.c("hi_fg"),
                    th.c("title"),
                    fx::UB
                );
            }
            if width > 45 + sort_len {
                button(buttons, "r", y, sort_pos - 14, 7);
                out += &format!(
                    "{}{title_left}{}{}r{}everse{}{title_right}",
                    mv::to(y, sort_pos - 15),
                    if cfg.get_b("proc_reversed") {
                        fx::B
                    } else {
                        ""
                    },
                    th.c("hi_fg"),
                    th.c("title"),
                    fx::UB
                );
            }
            if width > 35 + sort_len {
                button(buttons, "e", y, sort_pos - 5, 4);
                out += &format!(
                    "{}{title_left}{}{}tre{}e{}{title_right}",
                    mv::to(y, sort_pos - 6),
                    if cfg.get_b("proc_tree") { fx::B } else { "" },
                    th.c("title"),
                    th.c("hi_fg"),
                    fx::UB
                );
            }
            out += &format!(
                "{}{title_left}{}{}{} {}{sorting} {}{}{}{title_right}",
                mv::to(y, sort_pos),
                fx::B,
                th.c("hi_fg"),
                symbols::LEFT,
                th.c("title"),
                th.c("hi_fg"),
                symbols::RIGHT,
                fx::UB
            );

            button(buttons, "left", y, sort_pos + 1, 2);
            button(buttons, "right", y, sort_pos + sort_len + 3, 2);

            //? select, info, signal, and follow buttons
            let down_button = format!(
                "{}{}",
                if p.is_last_process_in_list {
                    th.c("inactive_fg")
                } else {
                    th.c("hi_fg")
                },
                symbols::DOWN
            );
            let is_up_button_highlighted = selected != 0
                || (follow_process
                    && followed_pid == detailed_pid
                    && should_selection_return_to_followed);
            let up_button = format!(
                "{}{}",
                if is_up_button_highlighted {
                    th.c("hi_fg")
                } else {
                    th.c("inactive_fg")
                },
                symbols::UP
            );
            let t_color = if selected == 0 {
                th.c("inactive_fg")
            } else {
                th.c("title")
            };
            let hi_color = if selected == 0 {
                th.c("inactive_fg")
            } else {
                th.c("hi_fg")
            };
            out += &format!(
                "{}{title_left_down}{}{hi_color}{up_button}{} select {down_button}{}{title_right_down}",
                mv::to(y + height - 1, x + 1),
                fx::B,
                th.c("title"),
                fx::UB
            );
            out += &format!(
                "{title_left_down}{}{t_color}info {hi_color}{}{}{title_right_down}",
                fx::B,
                symbols::ENTER,
                fx::UB
            );
            if width > 60 {
                out += &format!(
                    "{title_left_down}{}{hi_color}t{t_color}erminate{}{title_right_down}",
                    fx::B,
                    fx::UB
                );
            }
            if width > 55 {
                out += &format!(
                    "{title_left_down}{}{hi_color}{}{t_color}ill{}{title_right_down}",
                    fx::B,
                    if vim_keys { 'K' } else { 'k' },
                    fx::UB
                );
            }
            out += &format!(
                "{title_left_down}{}{hi_color}s{t_color}ignals{}{title_right_down}",
                fx::B,
                fx::UB
            );
            out += &format!(
                "{title_left_down}{}{hi_color}N{t_color}ice{}{title_right_down}",
                fx::B,
                fx::UB
            );
            if width > 72 {
                out += &format!(
                    "{title_left_down}{}{hi_color}F{t_color}ollow{}{title_right_down}",
                    if follow_process { fx::B } else { "" },
                    fx::UB
                );
            }

            if selected > 0 {
                let line = y + height - 1;
                let mut col = x + 14;
                button(buttons, "info_enter", line, col, 6);
                col += 8;
                if width > 60 {
                    button(buttons, "t", line, col, 9);
                    col += 11;
                }
                if width > 55 {
                    button(buttons, kill_key, line, col, 4);
                    col += 6;
                }
                button(buttons, "s", line, col, 7);
                button(buttons, "N", line, col + 9, 5);
                if width > 72 {
                    button(buttons, "F", line, col + 15, 6);
                }
            }

            //? Labels for fields in list
            if !proc_tree {
                out += &format!(
                    "{}{}{}{} {} {} ",
                    mv::to(y + 1, x + 1),
                    th.c("title"),
                    fx::B,
                    rjust("Pid:", 8),
                    ljust("Program:", p.prog_size.max(0) as usize),
                    if p.cmd_size > 0 {
                        ljust("Command:", p.cmd_size as usize)
                    } else {
                        String::new()
                    }
                );
            } else {
                out += &format!(
                    "{}{}{}{} ",
                    mv::to(y + 1, x + 1),
                    th.c("title"),
                    fx::B,
                    ljust("Tree:", p.tree_size.max(0) as usize)
                );
            }

            out += &format!(
                "{}{} {} {}{}",
                if p.thread_size > 0 {
                    format!("{}Threads: ", mv::l(4))
                } else {
                    String::new()
                },
                ljust("User:", p.user_size as usize),
                rjust(if mem_bytes { "MemB" } else { "Mem%" }, 5),
                rjust("Cpu%", if show_graphs { 10 } else { 5 }),
                fx::UB
            );
        }
        //* End of redraw block

        //* Iteration over processes
        let proc_gradient = cfg.get_b("proc_gradient")
            && !cfg.get_b("lowcolor")
            && th.gradients.contains_key("proc");
        let proc_colors = cfg.get_b("proc_colors");
        let graph_symbol = cfg.get_s("graph_symbol_proc");
        let graph_bg = if cfg.get_b("tty_mode") {
            graph_symbols("tty", false)[6]
        } else {
            graph_symbols(resolve_symbol(cfg, graph_symbol), false)[6]
        };

        //? Draw details box if shown
        if let Some(detail) = &detail {
            let unchanged = p.redraw || data_same || detailed.status == "Dead";
            let DetailBox {
                d_x,
                d_y,
                d_width,
                item_fit,
                item_width,
                ..
            } = *detail;
            //? Graph part of box
            let cpu = detailed.entry.cpu_p;
            let cpu_text = if detailed.status != "Dead" || pause_proc_list {
                let precision = if cpu < f64::from(9.995_f32) {
                    2
                } else {
                    usize::from(cpu < f64::from(99.95_f32))
                };
                format!("{:>4}", fixed(cpu, precision))
            } else {
                String::new()
            };
            out += &mv::to(d_y + 1, x + 1);
            out += fx::UB;
            if let Some(graph) = &mut p.detailed_cpu_graph {
                out += graph.update(th, &detailed.cpu_percent, unchanged);
            }
            let _ = write!(
                out,
                "{}{}{}{cpu_text}%",
                mv::to(d_y + 1, x + 1),
                th.c("title"),
                fx::B
            );
            for (i, letter) in ["C", "P", "U"].iter().enumerate() {
                out += &mv::to(d_y + 3 + i as i32, x + 1);
                out += letter;
            }

            //? Info part of box
            let stat_color = match detailed.status {
                "Dead" => th.c("inactive_fg"),
                "Running" => th.c("proc_misc"),
                _ => th.c("main_fg"),
            };
            let _ = write!(
                out,
                "{}{stat_color}{}{}{}{}",
                mv::to(d_y + 2, d_x + 1),
                fx::UB,
                cjust(detailed.status, item_width),
                th.c("main_fg"),
                cjust(&detailed.elapsed, item_width)
            );
            let entry = &detailed.entry;
            if item_fit >= 3 {
                out += &cjust(&detailed.io_read, item_width);
            }
            if item_fit >= 4 {
                out += &cjust(&detailed.io_write, item_width);
            }
            if item_fit >= 5 {
                out += &utf_cjust(&detailed.parent, item_width, false);
            }
            if item_fit >= 6 {
                out += &utf_cjust(&entry.user, item_width, false);
            }
            if item_fit >= 7 {
                out += &cjust(&entry.threads.to_string(), item_width);
            }
            if item_fit >= 8 {
                out += &cjust(&entry.p_nice.to_string(), item_width);
            }

            let mem = detailed.mem_bytes.back().copied().unwrap_or(0);
            let mut mem_text = fixed(mem as f64 * 100.0 / sh.total_mem as f64, 2);
            mem_text.truncate(4);
            if mem_text.ends_with('.') {
                mem_text.pop();
            }
            let label = if item_fit > 4 { "Memory: " } else { "M:" };
            let graph_width = d_width / 3;
            let _ = write!(
                out,
                "{}{}{}{}{}{}{}{}{}",
                mv::to(d_y + 4, d_x + 1),
                th.c("title"),
                fx::B,
                rjust(
                    &format!("{label}{}% ", rjust(&mem_text, 4)),
                    (graph_width - 2) as usize
                ),
                th.c("inactive_fg"),
                fx::UB,
                graph_bg.repeat(graph_width as usize),
                mv::l(graph_width),
                th.c("proc_misc"),
            );
            if let Some(graph) = &mut p.detailed_mem_graph {
                out += graph.update(th, &detailed.mem_bytes, unchanged);
            }
            let _ = write!(out, " {}{}{}", th.c("title"), fx::B, detailed.memory);
        }

        //? Check bounds of current selection and view
        if start > 0 && numpids <= select_max {
            start = 0;
        }
        if start > numpids - select_max {
            start = 0.max(numpids - select_max);
        }
        selected = selected.min(select_max).min(numpids);
        (p.start, p.selected) = (start, selected);

        let graph_bg = graph_bg.repeat(if show_graphs { 5 } else { 0 });
        let row_end = if proc_colors {
            format!("{}{}", th.c("main_fg"), fx::UB)
        } else {
            fx::UB.to_string()
        };
        let mut lc = 0;
        let shown = plist.iter().filter(|process| !hidden(process));
        for process in shown.skip(start as usize) {
            let is_selected = lc + 1 == selected;
            let is_followed = followed_pid == process.pid as i32;
            if is_selected {
                p.selected_pid = process.pid as i32;
                p.selected_name.clone_from(&process.name);
                p.selected_depth = process.depth as i32;
            }

            //? Update graphs for processes with above 0.0% cpu usage
            // btop means to delete those below 0.1% after 10 updates, but it starts counting anew each time: they stay
            let has_graph = show_graphs && p.graphs.contains_key(&process.pid);
            if show_graphs && process.cpu_p > 0.0 && !has_graph {
                let style = GraphStyle {
                    symbol: graph_symbol,
                    ..Default::default()
                };
                let graph = Graph::new(th, cfg, (5, 1), "", &VecDeque::new(), style);
                p.graphs.insert(process.pid, graph);
            }

            out += &th.reset;

            //? Set correct gradient colors if enabled
            let (mut g_color, mut end) = ("", row_end.as_str());
            let mut colors = [fx::B; 3];
            if is_selected || is_followed {
                (g_color, end) = (fx::B, fx::UB);
                let highlight = if is_followed {
                    ["followed_bg", "followed_fg"]
                } else {
                    ["selected_bg", "selected_fg"]
                };
                out += th.c(highlight[0]);
                out += th.c(highlight[1]);
                out += fx::B;
            } else {
                let calc = (selected - lc).abs();
                if proc_colors {
                    let values = [
                        round_i(process.cpu_p),
                        (process.mem.wrapping_mul(100))
                            .checked_div(sh.total_mem)
                            .unwrap_or(0) as i32,
                        process.threads as i32 / 3,
                    ];
                    colors = values.map(|v| {
                        let faded = v.min(100) + 100 - calc * 100 / select_max;
                        if !proc_gradient {
                            th.g("process")[v.clamp(0, 100) as usize].as_str()
                        } else if faded < 100 {
                            &th.g("proc_color")[faded.max(0) as usize]
                        } else {
                            &th.g("process")[(faded - 100).clamp(0, 100) as usize]
                        }
                    });
                }
                if proc_gradient {
                    g_color = &th.g("proc")[(calc * 100 / select_max).clamp(0, 100) as usize];
                }
            }
            let [c_color, m_color, t_color] = colors;

            let cmd = replace_ascii_control(&process.cmd);
            let wide = p.wide_cmd.entry(process.pid);
            let wide = *wide.or_insert_with(|| ulen(&cmd) != wide_ulen(&cmd));

            let row = y + 2 + lc;
            //? Tree view line
            if proc_tree {
                let prefix_pid = format!("{}{}", process.prefix, process.pid);
                let mut width_left = p.tree_size;
                let _ = write!(
                    out,
                    "{}{g_color}{} ",
                    mv::to(row, x + 1),
                    uresize(&prefix_pid, width_left.max(0) as usize)
                );
                width_left -= ulen(&prefix_pid) as i32;
                if width_left > 0 {
                    let name = uresize(&process.name, (width_left - 1) as usize);
                    let _ = write!(out, "{c_color}{name}{end} ");
                    width_left -= ulen(&process.name) as i32 + 1;
                }
                if width_left > 7 {
                    let cmd = if width_left > 40 {
                        rtrim(&cmd, " ")
                    } else {
                        &process.short_cmd
                    };
                    if !cmd.is_empty() && cmd != process.name {
                        let most = (width_left - 3) as usize;
                        let text = if wide {
                            wide_uresize(cmd, most)
                        } else {
                            uresize(cmd, most)
                        };
                        let _ = write!(out, "{g_color}({text}) ");
                        width_left -= wide_ulen(cmd) as i32 + 3;
                    }
                }
                out.extend(std::iter::repeat_n(' ', width_left.max(0) as usize));
                out += &mv::to(row, x + 2 + p.tree_size);
            }
            //? Normal view line
            else {
                let _ = write!(
                    out,
                    "{}{g_color}{:>8} {c_color}{} {end}",
                    mv::to(row, x + 1),
                    process.pid,
                    utf_ljust(&process.name, p.prog_size.max(0) as usize, false),
                );
            }
            if !proc_tree && p.cmd_size > 0 {
                let cmd = utf_ljust(&cmd, p.cmd_size as usize, wide);
                let after = mv::to(row, x + 11 + p.prog_size + p.cmd_size);
                let _ = write!(out, "{g_color}{cmd}{after} ");
            }

            //? Common end of line
            if p.thread_size > 0 {
                // Shorten process thread representation when larger than 5 digits: 10000 -> 10K ...
                let threads = if process.threads > 9999 {
                    format!("{}K", process.threads / 1000)
                } else {
                    process.threads.to_string()
                };
                let threads = rjust(&threads, p.thread_size as usize);
                let _ = write!(out, "{t_color}{threads} {end}");
            }
            let user_size = p.user_size as usize;
            let user = if process.user.len() > user_size {
                ljust(&process.user, user_size - 1) + "+"
            } else {
                ljust(&process.user, user_size)
            };
            let mem = if mem_bytes {
                let how = Humanize {
                    shorten: true,
                    ..Default::default()
                };
                floating_humanizer(cfg, process.mem, how)
            } else {
                proc_mem_text(process.mem, sh.total_mem)
            };
            let _ = write!(
                out,
                "{g_color}{user} {m_color}{}{end} {}{graph_bg}",
                rjust(&mem, 5),
                if is_selected || is_followed {
                    ""
                } else {
                    th.c("inactive_fg")
                },
            );
            if let Some(graph) = p.graphs.get_mut(&process.pid) {
                let value = if (0.1..5.0).contains(&process.cpu_p) {
                    5
                } else {
                    process.cpu_p.round() as i64
                };
                let graph = graph.update(th, &VecDeque::from([value]), data_same);
                let _ = write!(out, "{}{c_color}{graph}", mv::l(5));
            }
            let cpu = rjust(&proc_cpu_text(process.cpu_p), 4);
            let _ = write!(out, "{end} {c_color}{cpu}  {end}");

            lc += 1;
            if lc > height - 4 || (lc > height - 5 && proc_banner_shown) {
                break;
            }
        }

        out += &th.reset;
        while {
            let c = lc < height - 3;
            lc += 1;
            c
        } {
            out += &mv::to(y + lc + 1, x + 1);
            out += &" ".repeat((width - 2).max(0) as usize);
        }
        if proc_banner_shown {
            let text = if pause_proc_list && follow_process {
                "Paused list and Following process"
            } else if pause_proc_list {
                "Process list paused"
            } else {
                "Following process"
            };
            let bg = if pause_proc_list && follow_process {
                th.c("proc_banner_bg")
            } else if pause_proc_list {
                th.c("proc_pause_bg")
            } else {
                th.c("proc_follow_bg")
            };
            let w = (width - 2).max(0) as usize;
            out += &format!(
                "{}{bg}{}{}{:^w$}{}",
                mv::to(y + height - 2, x + 1),
                th.c("proc_banner_fg"),
                fx::B,
                text,
                th.reset
            );
        }

        //? Draw scrollbar if needed
        if numpids > select_max {
            let most = numpids - select_max;
            let scroll_pos = round_i(f64::from(start) * f64::from(select_max) / f64::from(most));
            let scroll_pos = scroll_pos.clamp(0, height - 5);
            p.scroll_pos = scroll_pos;
            let _ = write!(
                out,
                "{}{}{}{}{}{}",
                mv::to(y + 1, x + width - 2),
                fx::B,
                th.c("main_fg"),
                symbols::UP,
                mv::to(y + height - 2, x + width - 2),
                symbols::DOWN
            );
            for i in y + 2..y + height - 2 {
                out += &mv::to(i, x + width - 2);
                out += if i == y + 2 + scroll_pos { "█" } else { " " };
            }
        }

        //? Current selection and number of processes
        let location = format!(
            "{}/{numpids}",
            start + if follow_process { followed } else { selected }
        );
        let _ = write!(
            out,
            "{}{}{}{}{}{}{}{location}{}{}{}",
            mv::to(y + height - 1, x + width - 3 - 9.max(location.len() as i32)),
            fx::UB,
            th.c("proc_box"),
            symbols::H_LINE.repeat(9_usize.saturating_sub(location.len())),
            symbols::TITLE_LEFT_DOWN,
            th.c("title"),
            fx::B,
            fx::UB,
            th.c("proc_box"),
            symbols::TITLE_RIGHT_DOWN
        );

        //? Clear out left over graphs from dead processes at a regular interval
        if !data_same {
            p.counter += 1;
            if p.counter >= 100 {
                p.counter = 0;
                let alive: HashSet<u32> = plist.iter().map(|p| p.pid).collect();
                p.graphs.retain(|pid, _| alive.contains(pid));
                p.wide_cmd.retain(|pid, _| alive.contains(pid));
            }
        }

        //? Draw hide button if detailed view is shown
        if let Some(detail) = &detail {
            let greyed_out = p.selected_pid != detailed_pid && selected > 0;
            let (color, key_color) = if greyed_out {
                (th.c("inactive_fg"), "")
            } else {
                (th.c("title"), th.c("hi_fg"))
            };
            let _ = write!(
                out,
                "{}{}{}{}{color}hide {key_color}{}{}{}{}",
                mv::to(detail.d_y, detail.d_x + detail.d_width - 10),
                th.c("proc_box"),
                symbols::TITLE_LEFT,
                fx::B,
                symbols::ENTER,
                fx::UB,
                th.c("proc_box"),
                symbols::TITLE_RIGHT
            );
            if greyed_out {
                buttons.remove("enter");
            } else {
                button(
                    buttons,
                    "enter",
                    detail.d_y,
                    detail.d_x + detail.d_width - 9,
                    6,
                );
            }
        }

        if selected == 0 && p.selected_pid != 0 {
            p.selected_pid = 0;
            p.selected_name.clear();
        }
        p.redraw = false;
        out + &th.reset
    }
}
