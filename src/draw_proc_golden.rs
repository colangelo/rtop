//! Every row of tests/golden/proc_draw.tsv is what btop v1.4.8's own Input::process, Proc::selection and Proc::draw made
//! of a key or an update: the settings after it, and the length and hash of the frame.
//! proc_draw_linux.tsv holds the rows that btop's build for Linux on ARM makes otherwise: the signals have other numbers
//! there, and C's `char` has no sign, so a text that is not UTF-8 keeps its bytes (replace_ascii_control in tools.rs).
//! On x86-64, where it has one, only the names of the signals are not as on macOS.
//! This makes the same processes from the same random numbers as tools/golden/proc_draw_probe.cpp.
use super::memnet_golden::Random;
use super::*;
use crate::collect::proc::{ProcInfo, ProcList, SORT_VECTOR};
use crate::menu::{Action as MenuAction, Menu, MenuCtx, Processes};
use crate::proc_keys::{Action, Keys, proc_key};
use crate::text_edit::TextEdit;
use crate::tools::to_bytes;

#[rustfmt::skip]
const PLAIN: [&str; 10] = [
    "rtop", "launchd", "--type=renderer", "/usr/libexec/", "Google Chrome Helper", " ", "-x", "1234567", "a", "com.apple.WebKit",
];
/// Wide, combining, zero-width, control and other characters of 2, 3 and 4 bytes
#[rustfmt::skip]
const STRANGE: [&str; 26] = [
    "日本語", "漢字かな交じり文", "🚀", "👨\u{200d}👩\u{200d}👧", "🇮🇹", "\u{2764}\u{fe0f}", "e\u{301}", "é", "ß", "한국어", "Ｗｉｄｅ",
    "tab\there", "new\nline", "\x1b[31m", "\x01\x1f", "\x7f", "\u{85}", "\u{200b}", "\u{feff}", "\u{e000}", "─│", "𝔘", "ไทย", "نص",
    // the bytes ff, and e6 97: not UTF-8
    "\u{10ffff}", "\u{10ffe6}\u{10ff97}",
];
#[rustfmt::skip]
const CPUS: [f64; 36] = [
    0.004, 0.005, 0.04, 0.05, 0.099, 0.1, 0.5, 4.99, 4.996, 5.0, 9.99, 9.994, 9.996, 10.0, 10.05, 49.5, 99.94, 99.96, 99.994, 99.996, 100.0,
    100.5, 999.9, 999.994, 999.996, 1000.0, 1400.0, 9999.99, 9999.996, 10000.0, 12345.0, 99960.0, 99999.0, 100000.0, 123456.0, 1000000.0,
];

fn text(r: &mut Random, parts: i32, strange: bool) -> String {
    let part = |_| {
        let list: &[&str] = if strange && r.below(3) == 0 {
            &STRANGE
        } else {
            &PLAIN
        };
        r.pick(list)
    };
    (0..parts).map(part).collect()
}

/// New values, as an update brings them. Many sit on an edge of a rule.
fn measure(r: &mut Random, total_mem: u64, p: &mut ProcInfo) {
    p.cpu_p = match r.below(8) {
        0..3 => 0.0,
        3..5 => CPUS[r.below(36) as usize],
        5 => f64::from(r.below(1000)) / 1000.0,
        6 => f64::from(r.below(10000)) / 100.0,
        _ => f64::from(r.below(160_000)) / 100.0,
    };
    p.mem = match r.below(8) {
        0 => 0,
        1 => r.below(4096) as u64,
        2 => r.below(1_000_000) as u64 * 1024,
        3 => r.below(1_000_000) as u64 * 131_072,
        4 => total_mem / 100 * r.below(250) as u64,
        _ => total_mem / 10000 * r.below(1200) as u64,
    };
    p.threads = match r.below(8) {
        0 => 9990 + r.below(20) as u64,
        1 => r.below(2_000_000) as u64,
        2 => 0,
        _ => 1 + r.below(400) as u64,
    };
}

/// A process that starts: its pid may have been another's before
fn arrive(r: &mut Random, total_mem: u64, pid: u32) -> ProcInfo {
    let strange = r.below(2) != 0;
    let name = r.below(4);
    let cmd = if r.below(4) == 0 {
        r.below(40)
    } else {
        r.below(8)
    };
    let mut p = ProcInfo {
        pid,
        name: text(r, name, strange),
        cmd: text(r, cmd, strange),
        ..ProcInfo::default()
    };
    p.short_cmd = if r.below(3) == 0 {
        p.name.clone()
    } else {
        let parts = r.below(3);
        text(r, parts, strange)
    };
    let users = [
        "root",
        "ac",
        "",
        "_spotlight",
        "_windowserver",
        "abcd",
        "abcde",
        "abcdef",
        "tenletters",
        "elevenchars",
        "a.very.long.user.name",
        "josé",
    ];
    p.user = r.pick(&users).into();
    p.p_nice = i64::from(r.below(41) - 20);
    measure(r, total_mem, &mut p);
    p
}

/// The made-up machine: what the probe keeps in static variables
struct World {
    r: Random,
    cfg: Config,
    theme: Theme,
    d: Draw,
    shared: Shared,
    size: (i32, i32),
    list: ProcList,
    count: i32,
    rows: i32,
    hides: i32,
    was_tree: bool,
    was_filter: String,
    frame: Option<String>,
    menu: Menu,
    paused: bool,
    mouse_pos: [i32; 2],
    dragging: bool,
    calls: Calls,
}

/// The signals and nice values that the menus asked for. Some are refused, as in the probe
#[derive(Default)]
struct Calls(String);

impl Processes for Calls {
    fn kill(&mut self, pid: i32, signal: i32) -> Result<(), i32> {
        self.0 += &format!("k{pid},{signal} ");
        match [0, 1, 3, 22, 99, 0][pid as usize % 6] {
            0 => Ok(()),
            error => Err(error),
        }
    }

    fn renice(&mut self, pid: i32, nice: i32) {
        self.0 += &format!("n{pid},{nice} ");
    }
}

impl World {
    /// Processes arrive until there are <count>
    fn fill(&mut self) {
        let (r, plist) = (&mut self.r, &mut self.list.procs);
        let pids = 1 + self.count as u32 * 2; // few enough that pids come back
        while (plist.len() as i32) < self.count {
            let taken = |pid| plist.iter().any(|p| p.pid == pid);
            let mut pid = 1 + r.below(pids as i32) as u32;
            while taken(pid) {
                pid = pid % pids + 1;
            }
            if pid.is_multiple_of(5) {
                pid += 90000; // a longer one
            }
            if !taken(pid) {
                plist.push(arrive(r, self.shared.total_mem, pid));
            }
        }
    }

    /// Which processes show, and the lines in front of them in the tree
    fn arrange(&mut self) {
        let (r, size) = (&mut self.r, self.list.procs.len());
        let mut shown = 0;
        for p in &mut self.list.procs {
            let hidden = self.hides > 0 && r.below(self.hides) == 0;
            p.filtered = hidden && (!self.was_tree || r.below(2) != 0);
            p.tree_index = if hidden { size } else { shown };
            shown += usize::from(!hidden);
            if !self.was_tree {
                continue;
            }
            let deep = r.below(4) == 0;
            p.depth = r.below(if deep { 30 } else { 5 }) as usize;
            p.prefix = (0..p.depth).map(|_| r.pick(&["   ", " │ "])).collect();
            p.prefix += r.pick(&["[+]─", "[-]─", " └─", " ├─"]);
        }
        // btop counts some processes that it hides
        let more = if r.below(12) == 0 { r.below(3) } else { 0 };
        self.list.filter_found = (size - shown).wrapping_sub(more as usize);
    }

    fn details(&mut self, at: usize) {
        let (r, width) = (&mut self.r, self.d.proc_.width as usize);
        let (p, d) = (&self.list.procs[at], &mut self.list.detailed);
        if d.last_pid != p.pid {
            *d = Default::default();
            d.last_pid = p.pid;
        }
        d.entry = p.clone();
        if r.below(3) == 0 {
            let cpus = [9.994, 9.995, 9.996, 99.94, 99.95, 99.96, 1400.0];
            d.entry.cpu_p = cpus[r.below(7) as usize];
        }
        let percent = d.entry.cpu_p.round() as i64;
        d.cpu_percent.push_back(percent.clamp(0, 100));
        while d.cpu_percent.len() > width {
            d.cpu_percent.pop_front();
        }
        d.elapsed = r
            .pick(&["00:00:01", "12:34:56", "1d 02:03", "123d 23:59"])
            .into();
        if d.parent.is_empty() {
            let parts = r.below(3);
            let strange = r.below(2) != 0;
            d.parent = text(r, parts, strange);
        }
        d.status = r.pick(&[
            "Running", "Running", "Sleeping", "Idle", "Stopped", "Unknown",
        ]);
        d.io_read = r.pick(&["", "0 Byte", "1.23 GiB"]).into();
        d.io_write = r.pick(&["", "12 KiB", "1023 Byte"]).into();
        d.memory = r.pick(&["0 Byte", "1.23 GiB", "999 MiB"]).into();
        let mem = p.mem as i64;
        d.mem_bytes.push_back(mem);
        while d.mem_bytes.len() > width {
            d.mem_bytes.pop_front();
        }
        if d.first_mem == -1 || d.first_mem < mem / 2 || d.first_mem > mem * 4 {
            d.first_mem = (mem * 2).min(self.shared.total_mem as i64);
            self.list.redraw = true;
        }
    }

    /// What a collect does, with made-up results
    fn collect(&mut self, no_update: bool, first: bool) {
        if !no_update && !first {
            // some leave, some arrive or come back, the order changes
            let (r, plist) = (&mut self.r, &mut self.list.procs);
            plist.retain(|_| r.below(12) != 0);
            if r.below(6) == 0 {
                let more = self.count > self.rows;
                self.count = r.below(self.count + 3);
                self.count += if more { r.below(self.rows) } else { 0 };
            }
            plist.truncate(self.count as usize);
            for p in plist.iter_mut() {
                if r.below(3) != 0 {
                    measure(r, self.shared.total_mem, p);
                }
            }
            self.fill();
            let plist = &mut self.list.procs;
            if !plist.is_empty() {
                let by = self.r.below(plist.len() as i32);
                plist.rotate_left(by as usize);
            }
        }
        let (tree, filter) = (self.cfg.get_b("proc_tree"), self.cfg.get_s("proc_filter"));
        if !no_update || self.was_tree != tree || self.was_filter != filter {
            self.was_filter = filter.to_string();
            self.was_tree = tree;
            self.arrange();
        }
        let pid = self.cfg.get_i("detailed_pid") as u32;
        if !self.cfg.get_b("show_detailed") || (no_update && pid == self.list.detailed.last_pid) {
            return;
        }
        if let Some(at) = self.list.procs.iter().position(|p| p.pid == pid) {
            self.details(at);
        } else if !no_update {
            self.list.details_dead();
        }
    }

    /// As App::run
    fn run(&mut self, no_update: bool, force_redraw: bool, first: bool) {
        self.collect(no_update, first);
        self.d.proc_.redraw |= std::mem::take(&mut self.list.redraw);
        let env = env(&self.cfg, &self.theme, &self.shared, self.size);
        let frame = self.d.proc_draw(&env, &self.list, force_redraw, no_update);
        self.frame = Some(frame);
        self.d.proc_.write_back(&mut self.cfg);
    }

    /// As App::process_proc
    fn key(&mut self, key: &str) {
        let mut keys = Keys {
            cfg: &mut self.cfg,
            proc: &mut self.d.proc_,
            list: &mut self.list,
            mouse_pos: self.mouse_pos,
            dragging_scroll: &mut self.dragging,
        };
        match proc_key(&mut keys, key) {
            // a key of the cpu box, which btop then runs
            Action::NotMine if matches!(key, "+" | "-" | "=") && self.d.cpu.shown => {
                self.d.proc_.write_back(&mut self.cfg);
            }
            Action::NotMine | Action::Done => {}
            Action::Run { no_update, redraw } => self.run(no_update, redraw, false),
            Action::Again(key) => self.key(key),
            Action::Show(menu, signal) => self.menu(|m, ctx| m.show(ctx, menu, signal)),
        }
    }

    /// As App::with_menu
    fn menu(&mut self, act: impl FnOnce(&mut Menu, &mut MenuCtx) -> MenuAction) {
        let env = env(&self.cfg, &self.theme, &self.shared, self.size);
        let mut ctx = MenuCtx {
            env: &env,
            banner: &mut self.d.banner,
            pause_output: &mut self.paused,
            detailed_name: &self.list.detailed.entry.name,
            processes: &mut self.calls,
            usage: &crate::usage::Usage::default(),
        };
        if act(&mut self.menu, &mut ctx) == MenuAction::RunAll {
            self.run(true, true, false);
        }
    }
}

fn env<'a>(
    cfg: &'a Config,
    theme: &'a Theme,
    shared: &'a Shared,
    (term_width, term_height): (i32, i32),
) -> Env<'a> {
    Env {
        cfg,
        theme,
        shared,
        term_width,
        term_height,
    }
}

fn hash(bytes: &[u8]) -> u64 {
    let step = |hash: u64, &byte: &u8| (hash ^ u64::from(byte)).wrapping_mul(1099511628211);
    bytes.iter().fold(14695981039346656037, step)
}

/// The rows of all cases, in the probe's order, with their frames
fn frames(mut show: impl FnMut(usize, usize, &str, &str)) {
    let mut w = World {
        r: Random(20261224),
        cfg: Config::new(),
        theme: Theme::new(),
        d: Draw::new(),
        shared: Shared::default(),
        size: (0, 0),
        list: ProcList::default(),
        count: 0,
        rows: 0,
        hides: 0,
        was_tree: false,
        was_filter: String::new(),
        frame: None,
        menu: Menu::new(),
        paused: false,
        mouse_pos: [0; 2],
        dragging: false,
        calls: Calls::default(),
    };
    w.theme.update_themes();
    for case in 0..500 {
        let (r, cfg) = (&mut w.r, &mut w.cfg);
        for key in [
            "cpu_bottom",
            "mem_below_net",
            "proc_left",
            "rounded_corners",
            "truecolor",
            "theme_background",
            "vim_keys",
            "proc_reversed",
            "proc_per_core",
            "proc_mem_bytes",
            "proc_tree",
            "proc_follow_detailed",
        ] {
            cfg.set_b(key, r.below(2) != 0);
        }
        for key in ["proc_colors", "proc_gradient", "proc_cpu_graphs"] {
            cfg.set_b(key, r.below(4) != 0);
        }
        for key in ["tty_mode", "pause_proc_list", "proc_filtering"] {
            cfg.set_b(key, r.below(8) == 0);
        }
        for key in [
            "show_detailed",
            "follow_process",
            "proc_banner_shown",
            "should_selection_return_to_followed",
            "update_following",
        ] {
            cfg.set_b(key, false);
        }
        for key in [
            "detailed_pid",
            "followed_pid",
            "proc_followed",
            "restore_detailed_pid",
            "proc_last_selected",
        ] {
            cfg.set_i(key, 0);
        }
        cfg.set_b("base_10_sizes", r.below(4) == 0);
        cfg.set_b("lowcolor", !cfg.get_b("truecolor"));
        cfg.set_s("graph_symbol", r.pick(&["braille", "block", "tty"]));
        cfg.set_s(
            "graph_symbol_proc",
            r.pick(&["default", "default", "braille", "block", "tty"]),
        );
        cfg.set_s(
            "color_theme",
            r.pick(&[
                "Default",
                "Default",
                "TTY",
                "nord",
                "gruvbox_dark",
                "greyscale",
                "whiteout",
                "dracula",
                "HotPurpleTrafficLight",
            ]),
        );
        cfg.set_s("proc_sorting", r.pick(&SORT_VECTOR));
        let filter = if r.below(3) != 0 {
            String::new()
        } else {
            let parts = 1 + r.below(3);
            text(r, parts, false)
        };
        cfg.set_s("proc_filter", &filter);
        w.d.proc_.filter = TextEdit::new(filter, false);
        cfg.set_s(
            "shown_boxes",
            r.pick(&[
                "cpu mem net proc",
                "cpu mem net proc",
                "proc",
                "cpu proc",
                "mem proc",
                "net proc",
                "cpu net proc",
            ]),
        );
        // real sizes, any size, or one that puts the box's width (55 % of the screen beside mem or net) near a limit
        // of the layout
        w.size = match r.below(4) {
            0 => [
                (80, 24),
                (90, 40),
                (120, 40),
                (125, 49),
                (160, 50),
                (230, 71),
            ][r.below(6) as usize],
            1 => (80 + r.below(151), 24 + r.below(48)),
            _ => (95 + r.below(50), 24 + r.below(48)),
        };
        w.shared = Shared {
            core_count: 14,
            cpu_name: "M4 Pro".to_string(),
            has_cpu_hz: true,
            has_swap: true,
            got_sensors: true,
            total_mem: (8 << 30) << r.below(7),
            ..Shared::default()
        };
        w.theme.set_theme(cfg);
        let resized = r.below(3) == 0;
        w.d.calc_sizes(&env(cfg, &w.theme, &w.shared, w.size));
        if !resized {
            w.d.proc_.graphs.clear(); // as App::calc_sizes
        }

        // How many processes: none, one, some rows, about as many as the rows, a bit more, or many more
        let rows = w.d.proc_.select_max;
        w.rows = rows;
        w.count = match r.below(8) {
            0 => 0,
            1 => 1,
            2 => r.below(rows),
            3 => rows,
            4 => rows - 1 + r.below(3),
            5 => rows + r.below(20),
            _ => rows * 2 + r.below(600),
        };
        w.hides = [0, 0, 5, 2][r.below(4) as usize]; // one of <hides> processes is hidden
        w.list.procs.clear();
        w.fill();
        let (r, cfg, count) = (&mut w.r, &mut w.cfg, w.count);
        let start = match r.below(4) {
            0 => 0,
            1 => 0.max(count - rows),
            _ => r.below(count + 5),
        };
        cfg.set_i("proc_start", start);
        let selected = match r.below(5) {
            0 => 0,
            1 => 1,
            2 => rows,
            _ => r.below(rows + 3),
        };
        cfg.set_i("proc_selected", selected);

        // the long ones see the graphs of dead processes cleared out
        let steps = if case % 40 == 39 { 260 } else { 16 };
        for step in 0..steps {
            let mut key = "-";
            w.frame = None;
            let r = &mut w.r;
            let redraw = r.below(10) == 0;
            let action = if step == 0 { 0 } else { r.below(12) };
            if action < 4 {
                // an update, or the same data once more
                w.run(action == 3, redraw, step == 0);
            } else if action == 4 {
                // a setting changes: btop draws the box anew with the same data
                let setting = r.pick(&[
                    "proc_reversed",
                    "proc_per_core",
                    "proc_colors",
                    "proc_gradient",
                    "proc_mem_bytes",
                    "proc_cpu_graphs",
                    "vim_keys",
                    "base_10_sizes",
                    "proc_follow_detailed",
                ]);
                w.cfg.flip(setting);
                w.cfg.set_s("proc_sorting", r.pick(&SORT_VECTOR));
                w.run(true, true, false);
            } else if w.menu.active {
                key = r.pick(&[
                    "up",
                    "down",
                    "left",
                    "right",
                    "h",
                    "j",
                    "k",
                    "l",
                    "1",
                    "2",
                    "3",
                    "6",
                    "0",
                    "-",
                    "backspace",
                    "tab",
                    "x",
                    "button_9",
                    "button_17",
                    "enter",
                    "enter",
                    "space",
                    "escape",
                    "q",
                    "y",
                    "n",
                    "button1",
                    "button2",
                    "mouse_click",
                ]);
                w.menu(|m, ctx| m.process(ctx, key));
            } else {
                if r.below(6) == 0 {
                    w.cfg.set_i("proc_last_selected", r.below(rows + 1));
                }
                if r.below(8) == 0 {
                    w.cfg.set_i("proc_selected", r.below(rows + 1)); // a click
                }
                let filtering = w.cfg.get_b("proc_filtering");
                key = if !filtering && r.below(4) == 0 {
                    // anywhere, near the scroll bar, or on the selected line
                    let p = &w.d.proc_;
                    let (col, line) = match r.below(3) {
                        0 => (
                            p.x - 1 + r.below(p.width + 3),
                            p.y - 1 + r.below(p.height + 3),
                        ),
                        1 => (p.x + p.width - 3 + r.below(3), p.y + r.below(p.height)),
                        _ => {
                            let detailed = if w.cfg.get_b("show_detailed") { 8 } else { 0 };
                            let row = p.y + detailed + 1 + w.cfg.get_i("proc_selected");
                            (p.x + 1 + r.below(24), row)
                        }
                    };
                    w.mouse_pos = [col, line];
                    if r.below(5) == 0 {
                        w.dragging = false;
                    }
                    r.pick(&[
                        "mouse_click",
                        "mouse_click",
                        "mouse_click",
                        "mouse_scroll_up",
                        "mouse_scroll_down",
                        "mouse_drag",
                    ])
                } else if filtering {
                    r.pick(&[
                        "a",
                        "p",
                        "Q",
                        "7",
                        "!",
                        "é",
                        "日",
                        "space",
                        "backspace",
                        "delete",
                        "left",
                        "right",
                        "home",
                        "end",
                        "f5",
                        "enter",
                        "escape",
                        "down",
                    ])
                } else if r.below(3) == 0 {
                    r.pick(&[
                        "up",
                        "up",
                        "down",
                        "down",
                        "down",
                        "page_up",
                        "page_down",
                        "home",
                        "end",
                        "j",
                        "k",
                        "g",
                        "G",
                        "x",
                    ])
                } else {
                    r.pick(&[
                        "left",
                        "right",
                        "h",
                        "l",
                        "f",
                        "/",
                        "e",
                        "E",
                        "u",
                        "u",
                        "F",
                        "F",
                        "F",
                        "r",
                        "c",
                        "%",
                        "delete",
                        "enter",
                        "enter",
                        "enter",
                        "info_enter",
                        "+",
                        "-",
                        "=",
                        "space",
                        "C",
                        "t",
                        "k",
                        "K",
                        "s",
                        "s",
                        "N",
                    ])
                };
                if key == "h" && !w.cfg.get_b("vim_keys") {
                    key = "x"; // help
                }
                w.key(key);
            }
            let asked = std::mem::take(&mut w.list.requests);
            let pid = |asked: Option<u32>| asked.map_or(-1, |pid| pid as i32);
            let ints = [
                "proc_start",
                "proc_selected",
                "proc_last_selected",
                "selected_pid",
                "selected_depth",
                "detailed_pid",
                "followed_pid",
                "proc_followed",
                "restore_detailed_pid",
            ]
            .map(|name| w.cfg.get_i(name).to_string());
            let bools = [
                "show_detailed",
                "follow_process",
                "proc_banner_shown",
                "should_selection_return_to_followed",
                "update_following",
                "pause_proc_list",
                "proc_filtering",
                "proc_tree",
                "proc_reversed",
                "proc_per_core",
                "proc_mem_bytes",
            ]
            .map(|name| if w.cfg.get_b(name) { "1" } else { "0" });
            let frame = w.frame.take();
            let map = |map: &HashMap<String, MouseLoc>| {
                let mut buttons: Vec<String> = map
                    .iter()
                    .map(|(n, at)| format!("{n}:{},{},{},{}", at.line, at.col, at.height, at.width))
                    .collect();
                buttons.sort();
                buttons.join(" ")
            };
            // the proc box's buttons only
            let mut buttons = w.d.mouse_mappings.clone();
            buttons.retain(|name, _| name.len() > 1 || !"mp+-ibnzayd".contains(name.as_str()));
            let boxes = [map(&buttons), map(&w.menu.mouse_mappings)].join("|");
            let overlay = to_bytes(&w.menu.overlay).into_owned();
            let calls = std::mem::take(&mut w.calls.0);
            let bytes = to_bytes(frame.as_deref().unwrap_or(""));
            let row = format!(
                "{case}\t{step}\t{key}\t{}:{}:{}:{}\t{}:{}:{}:{}\t{:016x}\t{}\t{:016x}\t{:016x}\t{:016x}\t{calls}{}",
                pid(asked.collapse),
                pid(asked.expand),
                pid(asked.toggle_children),
                if asked.collapse_all { 1 } else { -1 },
                ints.join(":"),
                bools.concat(),
                w.cfg.get_s("proc_sorting"),
                w.cfg.get_s("proc_filter"),
                hash(&to_bytes(w.cfg.get_s("selected_name"))),
                bytes.len(),
                frame.as_ref().map_or(0, |_| hash(&bytes)),
                hash(boxes.as_bytes()),
                hash(&overlay),
                if w.dragging { "drags" } else { "" },
            );
            show(case, step, &row, frame.as_deref().unwrap_or(""));
        }
        while w.menu.active {
            w.menu(|m, ctx| m.process(ctx, "escape"));
        }
        w.calls.0.clear();
    }
}

/// The column of a row with the hash of `Global::overlay`
const OVERLAY: usize = 9;

#[test]
fn every_byte_is_btops() {
    let mut rows = include_str!("../tests/golden/proc_draw.tsv").lines();
    let mut linux = include_str!("../tests/golden/proc_draw_linux.tsv")
        .lines()
        .filter(|_| cfg!(target_os = "linux"))
        .peekable();
    let place = |row: &str| -> Vec<u32> {
        let numbers = row.split('\t').take(2).map(str::parse);
        numbers.collect::<Result<_, _>>().unwrap_or_default()
    };
    let (mut count, mut wrong) = (0, Vec::new());
    frames(|_, _, got, _| {
        let btop = rows.next().unwrap_or("nothing");
        let mut btop = btop.to_string();
        if let Some(row) = linux.next_if(|row| place(row) == place(&btop)) {
            if std::ffi::c_char::MIN == 0 {
                btop = row.to_string();
            } else {
                // Linux on Intel: the frame is as on macOS, where `char` has a sign too, and what lies over it (the
                // names of the signals) is as on all Linux. linux_run.sh with ARCH=amd64 records that nothing else is
                let mut of_macos: Vec<_> = btop.split('\t').collect();
                of_macos[OVERLAY] = row.split('\t').nth(OVERLAY).unwrap_or("");
                btop = of_macos.join("\t");
            }
        }
        count += 1;
        if got != btop {
            wrong.push(format!("btop {btop}  rtop {got}"));
        }
    });
    assert!(count == 10928 && rows.next().is_none(), "{count} frames");
    assert_eq!(linux.next(), None);
    // See a frame: tools/golden/build.sh BTOP_SRC CASE STEP proc, and
    // RTOP_FRAME="CASE STEP proc" cargo test print_frame -- --ignored --nocapture
    assert!(
        wrong.is_empty(),
        "{} of {count} frames differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(12)].join("\n")
    );
}

#[test]
#[ignore = "a tool: prints the frame named in RTOP_FRAME to look into a mismatch"]
fn print_frame() {
    let wanted = std::env::var("RTOP_FRAME").unwrap();
    frames(|case, step, _, out| {
        if format!("{case} {step} proc") == wanted {
            println!("FRAME{out}");
        }
    });
}
