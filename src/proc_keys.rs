// Port of the "Input actions for proc box" of Input::process from btop_input.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The keys of the process box, and the mouse in it.

use crate::App;
use crate::collect::proc::{ProcList, SORT_VECTOR};
use crate::config::Config;
use crate::draw::Proc;
use crate::menu::Menus;
use crate::text_edit::TextEdit;

/// What a key leads to
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Not a key of this box
    NotMine,
    /// Nothing to draw
    Done,
    /// Collect and draw the box
    Run { no_update: bool, redraw: bool },
    /// Take this as a new key
    Again(&'static str),
    /// Show a menu, with the signal to send
    Show(Menus, i32),
}

const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

/// What the keys work on
pub struct Keys<'a> {
    pub cfg: &'a mut Config,
    pub proc: &'a mut Proc,
    pub list: &'a mut ProcList,
    /// Column and line
    pub mouse_pos: [i32; 2],
    pub dragging_scroll: &'a mut bool,
}

/// Stop following a process
fn unfollow(cfg: &mut Config) {
    cfg.set_b("follow_process", false);
    cfg.set_i("followed_pid", 0);
    cfg.set_i("proc_followed", 0);
}

/// The sorting <step> places after the one now
fn sort_by_next(cfg: &mut Config, step: usize) {
    let sorting = cfg.get_s("proc_sorting");
    let count = SORT_VECTOR.len();
    let at = SORT_VECTOR.iter().position(|&s| s == sorting);
    // btop counts one that it does not know as the one after the last
    let next = match (at, step) {
        (Some(at), _) => (at + step) % count,
        (None, 1) => 0,
        (None, _) => count - 1,
    };
    cfg.set_s("proc_sorting", SORT_VECTOR[next]);
    cfg.set_b("update_following", true);
}

/// Change the settings and the box as btop does for <key>
pub fn proc_key(keys: &mut Keys, key: &str) -> Action {
    let Keys {
        cfg, proc, list, ..
    } = keys;
    let mut no_update = true;
    let vim_keys = cfg.get_b("vim_keys");
    let selected = cfg.get_i("proc_selected");
    let selected_pid = cfg.get_i("selected_pid");
    let detailed_pid = cfg.get_i("detailed_pid");
    let show_detailed = cfg.get_b("show_detailed");

    if cfg.get_b("proc_filtering") {
        match key {
            "enter" | "down" => {
                cfg.set_s("proc_filter", &proc.filter.text);
                cfg.set_b("proc_filtering", false);
                proc.old_filter.clear();
                if key == "down" {
                    return Action::Again("down");
                }
            }
            "escape" | "mouse_click" => {
                cfg.set_s("proc_filter", &proc.old_filter);
                cfg.set_b("proc_filtering", false);
                proc.old_filter.clear();
            }
            _ if proc.filter.command(key) => {
                if cfg.get_s("proc_filter") != proc.filter.text {
                    cfg.set_s("proc_filter", &proc.filter.text);
                }
            }
            _ => return Action::Done,
        }
        return Action::Run {
            no_update,
            redraw: true,
        };
    }

    let key = match key {
        "h" if vim_keys => "left",
        "l" if vim_keys => "right",
        key => key,
    };
    match key {
        "left" | "right" => {
            let step = if key == "left" {
                SORT_VECTOR.len() - 1
            } else {
                1
            };
            sort_by_next(cfg, step);
            no_update = !cfg.get_b("proc_tree");
        }
        "f" | "/" => {
            cfg.flip("proc_filtering");
            proc.filter = TextEdit::new(cfg.get_s("proc_filter").to_string(), false);
            proc.old_filter.clone_from(&proc.filter.text);
        }
        "e" => {
            cfg.flip("proc_tree");
            no_update = false;
            cfg.set_b("update_following", true);
        }
        "E" if cfg.get_b("proc_tree") => {
            list.requests.collapse_all = true;
            no_update = false;
        }
        "u" => cfg.flip("pause_proc_list"),
        "F" => {
            let followed_pid = cfg.get_i("followed_pid");
            let follow = if selected != 0 && followed_pid != selected_pid {
                Some(selected_pid)
            } else if show_detailed && selected == 0 && followed_pid != detailed_pid {
                Some(detailed_pid)
            } else {
                None
            };
            if let Some(pid) = follow {
                cfg.set_b("follow_process", true);
                cfg.set_i("followed_pid", pid);
                cfg.set_b("update_following", true);
            } else if cfg.get_b("follow_process") {
                if cfg.get_b("should_selection_return_to_followed") {
                    cfg.set_i("proc_selected", cfg.get_i("proc_followed"));
                } else if show_detailed && followed_pid == detailed_pid {
                    cfg.set_i("restore_detailed_pid", detailed_pid);
                }
                unfollow(cfg);
            }
        }
        "r" => {
            cfg.flip("proc_reversed");
            cfg.set_b("update_following", true);
        }
        "c" => cfg.flip("proc_per_core"),
        "%" => cfg.flip("proc_mem_bytes"),
        "delete" if !cfg.get_s("proc_filter").is_empty() => cfg.set_s("proc_filter", ""),
        key if key.starts_with("mouse_") => return mouse(keys, key),
        "enter" | "info_enter" => {
            if selected == 0 && !show_detailed {
                return Action::Done;
            }
            if selected > 0 && detailed_pid != selected_pid {
                cfg.set_i("detailed_pid", selected_pid);
                cfg.set_i("proc_last_selected", selected);
                cfg.set_i("proc_selected", 0);
                if cfg.get_b("proc_follow_detailed") {
                    cfg.set_b("follow_process", true);
                    cfg.set_i("followed_pid", selected_pid);
                }
                cfg.set_b("show_detailed", true);
            } else if show_detailed {
                if cfg.get_b("proc_follow_detailed") {
                    cfg.set_i("restore_detailed_pid", detailed_pid);
                    if cfg.get_b("follow_process") && cfg.get_i("followed_pid") == detailed_pid {
                        unfollow(cfg);
                    }
                } else if cfg.get_i("proc_last_selected") > 0 {
                    cfg.set_i("proc_selected", cfg.get_i("proc_last_selected"));
                }
                cfg.set_i("proc_last_selected", 0);
                cfg.set_i("detailed_pid", 0);
                cfg.set_b("show_detailed", false);
            }
            cfg.set_b("update_following", true);
        }
        "+" | "-" | "space" | "C" | "=" if cfg.get_b("proc_tree") => {
            let followed_pid = cfg.get_i("followed_pid");
            let pid = if selected > 0 {
                selected_pid
            } else if cfg.get_b("follow_process") && followed_pid == detailed_pid {
                followed_pid
            } else {
                return Action::NotMine;
            };
            let pid = Some(pid as u32);
            if matches!(key, "+" | "space" | "=") {
                list.requests.expand = pid;
            }
            if matches!(key, "-" | "space") {
                list.requests.collapse = pid;
            }
            if key == "C" {
                list.requests.toggle_children = pid;
            }
            no_update = false;
        }
        "t" | "k" | "K" | "s" | "N"
            if (show_detailed || selected_pid > 0)
                && !(key == "k" && vim_keys || key == "K" && !vim_keys) =>
        {
            if show_detailed && selected == 0 && list.detailed.status == "Dead" {
                return Action::Done;
            }
            return match key {
                "t" => Action::Show(Menus::SignalSend, SIGTERM),
                "s" => Action::Show(Menus::SignalChoose, -1),
                "N" => Action::Show(Menus::Renice, -1),
                _ => Action::Show(Menus::SignalSend, SIGKILL),
            };
        }
        "up" | "down" | "page_up" | "page_down" | "home" | "end" | "j" | "k" | "g" | "G"
            if key.len() > 1 || vim_keys =>
        {
            return scroll(keys, key);
        }
        _ => return Action::NotMine,
    }
    Action::Run {
        no_update,
        redraw: true,
    }
}

/// Move the view or the selection with <key>
fn scroll(keys: &mut Keys, key: &str) -> Action {
    let selected = keys.cfg.get_i("proc_selected");
    let numpids = keys.list.numpids();
    let Some(new) = keys.proc.selection(keys.cfg, key, numpids) else {
        return Action::Done;
    };
    Action::Run {
        no_update: true,
        redraw: selected != new && (selected == 0 || new == 0),
    }
}

/// A click, a drag or the wheel, where no button is
fn mouse(keys: &mut Keys, key: &str) -> Action {
    let [col, line] = keys.mouse_pos;
    let numpids = keys.list.numpids();
    let Keys { cfg, proc, .. } = keys;
    let above = if cfg.get_b("show_detailed") { 8 } else { 0 };
    let (x, y, width, height) = (proc.x, proc.y + above, proc.width, proc.height - above);
    let in_proc_box = col > x && col < x + width && line > y && line < y + height - 1;
    let selected = cfg.get_i("proc_selected");
    let unfollow_unless_paused = |cfg: &mut Config| {
        let unfollows = cfg.get_b("follow_process") && !cfg.get_b("pause_proc_list");
        if unfollows {
            unfollow(cfg);
        }
        unfollows
    };
    let mut redraw = false;
    match key {
        "mouse_click" if in_proc_box && col < x + width - 2 => {
            let row = line - y - 1;
            if selected == row {
                if cfg.get_b("proc_tree") {
                    let (x_pos, offset) = (col - x, cfg.get_i("selected_depth") * 3);
                    if x_pos > offset && x_pos < 4 + offset {
                        return Action::Again("space");
                    }
                }
                return Action::Again("enter");
            }
            if cfg.get_b("proc_banner_shown") && line == y + height - 2 {
                return Action::Done;
            }
            redraw = selected == 0 || row == 0;
            redraw |= unfollow_unless_paused(cfg);
            cfg.set_i("proc_selected", row);
        }
        "mouse_click" if in_proc_box => {
            let to = if line == y + 1 {
                "page_up".to_string()
            } else if line == y + height - 2 {
                "page_down".to_string()
            } else if line == y + 2 + proc.scroll_pos {
                *keys.dragging_scroll = true;
                String::new()
            } else {
                format!("mousey{}", line - y - 2)
            };
            if !to.is_empty() && proc.selection(cfg, &to, numpids).is_none() {
                return Action::Done;
            }
        }
        "mouse_click" if selected > 0 => {
            cfg.set_i("proc_selected", 0);
            unfollow_unless_paused(cfg);
            redraw = true;
        }
        "mouse_click" => {}
        "mouse_scroll_up" | "mouse_scroll_down" if in_proc_box => return scroll(keys, key),
        "mouse_drag" if *keys.dragging_scroll => {
            proc.selection(cfg, &format!("mousey{}", line - y - 2), numpids);
        }
        _ => return Action::NotMine,
    }
    Action::Run {
        no_update: true,
        redraw,
    }
}

impl App {
    /// The "Input actions for proc box" of btop's `Input::process`. False when <key> is not one of them
    pub fn process_proc(&mut self, key: &str) -> bool {
        let mut keys = Keys {
            cfg: &mut self.cfg,
            proc: &mut self.draw.proc_,
            list: &mut self.procs.list,
            mouse_pos: self.input.mouse_pos,
            dragging_scroll: &mut self.input.dragging_scroll,
        };
        match proc_key(&mut keys, key) {
            Action::NotMine => return false,
            Action::Done => {}
            Action::Run { no_update, redraw } => {
                self.run("proc", no_update, redraw);
                self.run("cpu", no_update, redraw);
            }
            Action::Again(key) => self.process(key),
            Action::Show(menu, signal) => self.menu_show_signal(menu, signal),
        }
        true
    }
}
