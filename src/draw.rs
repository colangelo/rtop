// Port of btop_draw.cpp and btop_draw.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

// Ported btop API that later milestones call (Fx/Mv/Term codes, string helpers, config tables).
#![allow(dead_code)]

//! `Symbols`, `createBox`, `calcSizes`, the clock, and the Cpu, Gpu, Mem, Net and Proc `draw()` functions. The proc
//! box's tree and detailed view come with M6.

use std::collections::{HashMap, VecDeque};

use crate::collect::gpu::{GpuData, GpuInfo, last};
use crate::collect::net::{DOWNLOAD, UPLOAD};
use crate::collect::replay;
use crate::collect::{Battery, CpuCollector, MemCollector, NetCollector};
use crate::config::Config;
use crate::draw_graph::{Graph, GraphStyle, Meter, graph_symbols, resolve_symbol};
use crate::input::MouseLoc;
use crate::shared::{GPU_SUPPORT, MEM_NAMES, SWAP_NAMES, Shared};
use crate::theme::Theme;
use crate::tools::{
    Humanize, capitalize, celsius_to, floating_humanizer, fx, isint, ljust, mv, repeat, rjust,
    s_replace, sec_to_dhms, ssplit, strf_time, trans, trim, uresize,
};

pub mod symbols {
    pub const H_LINE: &str = "─";
    pub const V_LINE: &str = "│";
    pub const DOTTED_V_LINE: &str = "╎";
    pub const LEFT_UP: &str = "┌";
    pub const RIGHT_UP: &str = "┐";
    pub const LEFT_DOWN: &str = "└";
    pub const RIGHT_DOWN: &str = "┘";
    pub const ROUND_LEFT_UP: &str = "╭";
    pub const ROUND_RIGHT_UP: &str = "╮";
    pub const ROUND_LEFT_DOWN: &str = "╰";
    pub const ROUND_RIGHT_DOWN: &str = "╯";
    pub const TITLE_LEFT_DOWN: &str = "┘";
    pub const TITLE_RIGHT_DOWN: &str = "└";
    pub const TITLE_LEFT: &str = "┐";
    pub const TITLE_RIGHT: &str = "┌";
    pub const DIV_RIGHT: &str = "┤";
    pub const DIV_LEFT: &str = "├";
    pub const DIV_UP: &str = "┬";
    pub const DIV_DOWN: &str = "┴";

    pub const UP: &str = "↑";
    pub const DOWN: &str = "↓";
    pub const LEFT: &str = "←";
    pub const RIGHT: &str = "→";
    pub const ENTER: &str = "↵";

    pub const METER: &str = "■";

    pub const SUPERSCRIPT: [&str; 10] = ["⁰", "¹", "²", "³", "⁴", "⁵", "⁶", "⁷", "⁸", "⁹"];
}

/// What the draw functions read: btop's globals `Config::`, `Theme::`, `Term::width/height` and the `Shared` facts.
pub struct Env<'a> {
    pub cfg: &'a Config,
    pub theme: &'a Theme,
    pub shared: &'a Shared,
    pub term_width: i32,
    pub term_height: i32,
}

/// `round()` on a double, cast to int, as btop's `(int)round(...)` / implicit conversions do
fn round_i(v: f64) -> i32 {
    v.round() as i32
}
fn ceil_i(v: f64) -> i32 {
    v.ceil() as i32
}
fn floor_i(v: f64) -> i32 {
    v.floor() as i32
}

/// Cursor right by `n`, or nothing when there is nothing to skip (`Mv::r(0)` would still move one column).
fn skip(n: i32) -> String {
    if n > 0 { mv::r(n) } else { String::new() }
}

/// The cells of a meter or a colour graph of `w` columns that is not drawn yet: btop's `Meter` and gradient
/// `Graph` output ends in `Fx::reset`, which also ends the bold of the label before it.
fn meter_cells(w: i32, th: &Theme) -> String {
    if w >= 1 {
        mv::r(w) + &th.reset
    } else {
        String::new()
    }
}

/// Create a box and return as a string
#[allow(clippy::too_many_arguments)]
pub fn create_box(
    env: &Env,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    line_color: &str,
    fill: bool,
    title: &str,
    title2: &str,
    num: i32,
) -> String {
    let th = env.theme;
    let line_color = if line_color.is_empty() {
        th.c("div_line").to_string()
    } else {
        line_color.to_string()
    };
    let tty_mode = env.cfg.get_b("tty_mode");
    let rounded = env.cfg.get_b("rounded_corners");
    let numbering = if num == 0 {
        String::new()
    } else {
        format!(
            "{}{}",
            th.c("hi_fg"),
            if tty_mode {
                num.to_string()
            } else {
                symbols::SUPERSCRIPT[num.clamp(0, 9) as usize].to_string()
            }
        )
    };
    let square = tty_mode || !rounded;
    let right_up = if square {
        symbols::RIGHT_UP
    } else {
        symbols::ROUND_RIGHT_UP
    };
    let left_up = if square {
        symbols::LEFT_UP
    } else {
        symbols::ROUND_LEFT_UP
    };
    let right_down = if square {
        symbols::RIGHT_DOWN
    } else {
        symbols::ROUND_RIGHT_DOWN
    };
    let left_down = if square {
        symbols::LEFT_DOWN
    } else {
        symbols::ROUND_LEFT_DOWN
    };

    let mut out = format!("{}{}", th.reset, line_color);

    //? Draw horizontal lines
    for hpos in [y, y + height - 1] {
        out += &mv::to(hpos, x);
        out += &repeat(symbols::H_LINE, (width - 1) as i64);
    }

    //? Draw vertical lines and fill if enabled
    for hpos in (y + 1)..(y + height - 1) {
        out += &mv::to(hpos, x);
        out += symbols::V_LINE;
        if fill {
            out += &" ".repeat((width - 2).max(0) as usize);
        } else {
            out += &mv::r(width - 2);
        }
        out += symbols::V_LINE;
    }

    //? Draw corners
    out += &format!(
        "{}{left_up}{}{right_up}{}{left_down}{}{right_down}",
        mv::to(y, x),
        mv::to(y, x + width - 1),
        mv::to(y + height - 1, x),
        mv::to(y + height - 1, x + width - 1)
    );

    //? Draw titles if defined
    if !title.is_empty() {
        out += &format!(
            "{}{}{}{numbering}{}{title}{}{line_color}{}",
            mv::to(y, x + 2),
            symbols::TITLE_LEFT,
            fx::B,
            th.c("title"),
            fx::UB,
            symbols::TITLE_RIGHT
        );
    }
    if !title2.is_empty() {
        out += &format!(
            "{}{}{}{numbering}{}{title2}{}{line_color}{}",
            mv::to(y + height - 1, x + 2),
            symbols::TITLE_LEFT_DOWN,
            fx::B,
            th.c("title"),
            fx::UB,
            symbols::TITLE_RIGHT_DOWN
        );
    }

    out + &th.reset + &mv::to(y + 1, x + 1)
}

/// btop.cpp `Global::Banner_src`, drawn only for a comparison with btop (`looks_like_btop`)
const BANNER_SRC: [(&str, &str); 6] = [
    ("#E62525", "██████╗ ████████╗ ██████╗ ██████╗"),
    ("#CD2121", "██╔══██╗╚══██╔══╝██╔═══██╗██╔══██╗   ██╗    ██╗"),
    (
        "#B31D1D",
        "██████╔╝   ██║   ██║   ██║██████╔╝ ██████╗██████╗",
    ),
    (
        "#9A1919",
        "██╔══██╗   ██║   ██║   ██║██╔═══╝  ╚═██╔═╝╚═██╔═╝",
    ),
    ("#801414", "██████╔╝   ██║   ╚██████╔╝██║        ╚═╝    ╚═╝"),
    ("#000000", "╚═════╝    ╚═╝    ╚═════╝ ╚═╝"),
];

/// rtop's own logo, in the letters of the menu's items: another colour than btop's, and less huge. It stands on the last
/// three of the six rows of btop's, so nothing around it moves
const LOGO: [(&str, &str); 3] = [
    ("#FFB454", "╦═╗╔╦╗╔═╗╔═╗"),
    ("#F7931E", "╠╦╝ ║ ║ ║╠═╝"),
    ("#E06C00", "╩╚═ ╩ ╚═╝╩  "),
];

/// The colours of the selected item of the main menu: the logo's, as in btop
pub fn logo_colors() -> [&'static str; 3] {
    if looks_like_btop() {
        [BANNER_SRC[0].0, BANNER_SRC[2].0, BANNER_SRC[4].0]
    } else {
        LOGO.map(|(color, _)| color)
    }
}

/// With this variable set, as tools/fidelity does, rtop shows btop's logo and address and no version label, so that the
/// two screens can be compared cell by cell
const BTOP_LOGO_ENV: &str = "RTOP_BTOP_LOGO";
pub fn looks_like_btop() -> bool {
    std::env::var_os(BTOP_LOGO_ENV).is_some()
}

/// `rtop v…` on the edge of the cpu box that has no buttons, at its right end, and where a click finds it
fn version_label(env: &Env, (x, y): (i32, i32), (width, height): (i32, i32)) -> (String, MouseLoc) {
    let (row, left, right) = if env.cfg.get_b("cpu_bottom") {
        (y, symbols::TITLE_LEFT, symbols::TITLE_RIGHT)
    } else {
        let bottom = y + height - 1;
        (bottom, symbols::TITLE_LEFT_DOWN, symbols::TITLE_RIGHT_DOWN)
    };
    let (th, text) = (env.theme, concat!("rtop v", env!("CARGO_PKG_VERSION")));
    let line_color = th.c("cpu_box");
    let style = env.cfg.get_s("version_style");
    let (bold, italic) = (style.contains("bold"), style.contains("italic"));
    let (length, end) = (text.len() as i32, x + width);
    let label = format!(
        "{}{line_color}{left}{}{}{}{text}{}{line_color}{right}{}",
        mv::to(row, end - length - 4),
        if bold { fx::B } else { "" },
        if italic { fx::I } else { "" },
        version_color(env),
        th.reset,
        th.reset
    );
    (label, MouseLoc::new(row, end - length - 3, 1, length))
}

/// The colour that `version_color` names
fn version_color(env: &Env) -> String {
    let chosen = env.cfg.get_s("version_color");
    let named = crate::config::VERSION_COLORS.iter().find(|c| c.0 == chosen);
    let (hex, nearest) = named.map_or((chosen, ""), |c| (c.1, c.2));
    let color = if env.cfg.get_b("tty_mode") {
        nearest.to_string()
    } else {
        crate::theme::hex_to_color(hex, env.cfg.get_b("lowcolor"), "fg")
    };
    if color.is_empty() {
        env.theme.c("title").to_string()
    } else {
        color
    }
}

/// `Draw::banner_gen`'s statics
#[derive(Default, Clone, Debug)]
pub struct Banner {
    banner: String,
    width: usize,
}

/// rtop's logo and version, from the first of the six rows
fn own_logo(env: &Env) -> String {
    let (lowcolor, tty_mode) = (env.cfg.get_b("lowcolor"), env.cfg.get_b("tty_mode"));
    let mut out = mv::d(3);
    for (z, (color, line)) in LOGO.iter().enumerate() {
        if z > 0 {
            out += &mv::l(crate::tools::ulen(line) as i32);
            out += &mv::d(1);
        }
        out += &match tty_mode {
            true if z == 0 => "\x1b[93m".to_string(),
            true => "\x1b[33m".to_string(),
            false => crate::theme::hex_to_color(color, lowcolor, "fg"),
        };
        out += line;
    }
    out + &format!(
        " {}{}{}v{}{}",
        env.theme.c("main_fg"),
        fx::B,
        fx::I,
        env!("CARGO_PKG_VERSION"),
        env.theme.reset
    )
}

/// `Draw::banner_gen`
pub fn banner_gen(
    st: &mut Banner,
    env: &Env,
    y: i32,
    x: i32,
    centered: bool,
    redraw: bool,
) -> String {
    use crate::theme::{dec_to_color, hex_to_color};
    use crate::tools::ulen;
    if redraw {
        st.banner.clear();
    }
    if st.banner.is_empty() && !looks_like_btop() {
        st.banner = own_logo(env);
        st.width = ulen(LOGO[0].1);
    }
    if st.banner.is_empty() {
        let lowcolor = env.cfg.get_b("lowcolor");
        let tty_mode = env.cfg.get_b("tty_mode");
        let mut oc = String::new();
        for (z, (color, line)) in BANNER_SRC.iter().enumerate() {
            let w = ulen(line);
            if w > st.width {
                st.width = w;
            }
            let (fg, bg) = if tty_mode {
                (
                    if z > 2 { "\x1b[31m" } else { "\x1b[91m" }.to_string(),
                    if z > 2 { "\x1b[90m" } else { "\x1b[37m" }.to_string(),
                )
            } else {
                let bg_i = 120 - z as i32 * 12;
                (
                    hex_to_color(color, lowcolor, "fg"),
                    dec_to_color(bg_i, bg_i, bg_i, lowcolor, "fg"),
                )
            };
            let bytes = line.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                let letter = if bytes[i] == b' ' {
                    let l = mv::r(1);
                    i += 1;
                    l
                } else {
                    let l =
                        String::from_utf8_lossy(&bytes[i..(i + 3).min(bytes.len())]).into_owned();
                    i += 3;
                    l
                };
                let b_color = if letter == "█" { &fg } else { &bg };
                if *b_color != oc {
                    st.banner += b_color;
                }
                st.banner += &letter;
                oc = b_color.clone();
            }
            if z + 1 < BANNER_SRC.len() {
                st.banner += &mv::l(w as i32);
                st.banner += &mv::d(1);
            }
        }
        st.banner += &format!(
            "{}{}{}{}v{}{}",
            mv::r(18 - crate::config::VERSION.len() as i32),
            env.theme.c("main_fg"),
            fx::B,
            fx::I,
            crate::config::VERSION,
            env.theme.reset
        );
    }
    if redraw {
        return String::new();
    }
    let pos = if centered {
        mv::to(y, env.term_width / 2 - st.width as i32 / 2)
    } else {
        mv::to(y, x)
    };
    pos + &st.banner
}

//* Cpu box ------------------------------------------------------------------------------------------------------------>
pub mod cpu {
    pub const WIDTH_P: i32 = 100;
    pub const HEIGHT_P: i32 = 32;
    pub const MIN_WIDTH: i32 = 60;
    pub const MIN_HEIGHT: i32 = 8;
}

#[derive(Default, Clone, Debug)]
pub struct Cpu {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub b_columns: i32,
    pub b_column_size: i32,
    pub b_x: i32,
    pub b_y: i32,
    pub b_width: i32,
    pub b_height: i32,
    pub graph_up_height: i32,
    pub graph_low_height: i32,
    pub graph_up_width: i32,
    pub graph_low_width: i32,
    pub shown: bool,
    pub redraw: bool,
    pub mid_line: bool,
    pub box_: String,
    /// The most cpu watts seen, the top of its colour gradient
    pub max_observed_pwr: f32,
    /// One graph, or one for each gpu; a gpu that has its own box or no utilization leaves its place empty
    pub graphs_upper: Vec<Option<Graph>>,
    pub graphs_lower: Vec<Option<Graph>>,
    pub gpu_temp_graphs: Vec<Option<Graph>>,
    pub gpu_mem_graphs: Vec<Option<Graph>>,
    pub gpu_meters: Vec<Option<Meter>>,
    pub cpu_meter: Option<Meter>,
    pub core_graphs: Vec<Graph>,
    pub temp_graphs: Vec<Graph>,
    pub battery: BatteryTitle,
}

/// The battery in the cpu box's title: what btop keeps in static variables of `Cpu::draw`
#[derive(Default, Clone, Debug)]
pub struct BatteryTitle {
    pos: i32,
    len: i32,
    drawn: Option<Battery>,
    meter: Option<Meter>,
}

//* Gpu boxes ---------------------------------------------------------------------------------------------------------->
pub mod gpu {
    pub const WIDTH_P: i32 = 100;
    pub const HEIGHT_P: i32 = 32;
    pub const MIN_WIDTH: i32 = 41;
    pub const MIN_HEIGHT: i32 = 8;
}

#[derive(Default, Clone, Debug)]
pub struct Gpu {
    pub width: i32,
    pub total_height: i32,
    pub x_vec: Vec<i32>,
    pub y_vec: Vec<i32>,
    pub b_height_vec: Vec<i32>,
    pub b_width: i32,
    pub b_x_vec: Vec<i32>,
    pub b_y_vec: Vec<i32>,
    pub redraw: Vec<bool>,
    pub shown: i32,
    pub shown_panels: Vec<i32>,
    pub graph_up_height: i32,
    pub box_: Vec<String>,
    pub graphs: Vec<GpuGraphs>,
}

/// The graphs and meters of one gpu box: btop's `graph_upper_vec`, `gpu_meter_vec` and so on
#[derive(Default, Clone, Debug)]
pub struct GpuGraphs {
    upper: Option<Graph>,
    lower: Option<Graph>,
    temp: Option<Graph>,
    mem_used: Option<Graph>,
    mem_util: Option<Graph>,
    gpu_meter: Option<Meter>,
    pwr_meter: Option<Meter>,
    enc_meter: Option<Meter>,
}

/// A graph drawn with its newest value, or nothing where btop has an empty graph
fn draw_graph<'a>(
    graph: &'a mut Option<Graph>,
    th: &Theme,
    data: &VecDeque<i64>,
    same: bool,
) -> &'a str {
    graph
        .as_mut()
        .map_or("", |graph| graph.update(th, data, same))
}

fn draw_meter<'a>(meter: &'a mut Option<Meter>, th: &Theme, value: i64) -> &'a str {
    meter
        .as_mut()
        .map_or("", |meter| meter.draw(th, value as i32))
}

/// Watts with at most three digits, like btop's `{:>width.{}f}` of a milliwatt value
fn watts(milliwatts: i64, width: usize) -> String {
    let decimals = match milliwatts {
        ..10_000 => 2,
        10_000..100_000 => 1,
        _ => 0,
    };
    format!("{:>width$.decimals$}", milliwatts as f64 / 1000.0)
}

//* Mem box ------------------------------------------------------------------------------------------------------------>
pub mod mem {
    pub const WIDTH_P: i32 = 45;
    pub const HEIGHT_P: i32 = 40;
    pub const MIN_WIDTH: i32 = 36;
    pub const MIN_HEIGHT: i32 = 10;
}

#[derive(Default, Clone, Debug)]
pub struct Mem {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub mem_width: i32,
    pub disks_width: i32,
    pub divider: i32,
    pub item_height: i32,
    pub mem_size: i32,
    pub mem_meter: i32,
    pub graph_height: i32,
    pub disk_meter: i32,
    pub disks_io_h: i32,
    pub disks_io_half: i32,
    pub shown: bool,
    pub redraw: bool,
    pub box_: String,
    pub mem_meters: HashMap<&'static str, Meter>,
    pub mem_graphs: HashMap<&'static str, Graph>,
    pub disk_meters_used: HashMap<String, Meter>,
    pub disk_meters_free: HashMap<String, Meter>,
    /// btop's `io_graphs`, which keys a disk's graphs by its name plus "_activity", "_read" and "_write"
    pub io_graphs: HashMap<String, IoGraphs>,
}

/// The io graphs of a disk
#[derive(Default, Clone, Debug)]
pub struct IoGraphs {
    pub activity: Option<Graph>,
    /// `io_graph_combined`'s graph, which btop keys by the name alone
    pub combined: Option<Graph>,
    pub read: Option<Graph>,
    pub write: Option<Graph>,
}

//* Net box ------------------------------------------------------------------------------------------------------------>
pub mod net {
    pub const WIDTH_P: i32 = 45;
    pub const HEIGHT_P: i32 = 28;
    pub const MIN_WIDTH: i32 = 36;
    pub const MIN_HEIGHT: i32 = 6;
    pub const MAX_IFNAMSIZ: usize = 15;
}

#[derive(Default, Clone, Debug)]
pub struct Net {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub b_x: i32,
    pub b_y: i32,
    pub b_width: i32,
    pub b_height: i32,
    pub d_graph_height: i32,
    pub u_graph_height: i32,
    pub shown: bool,
    pub redraw: bool,
    pub box_: String,
    pub old_ip: String,
    /// Download and upload
    pub graphs: [Option<Graph>; 2],
}

/// Mem::draw and Net::draw against btop's own, frame by frame (tests/golden/memnet_draw.tsv)
#[cfg(test)]
#[path = "draw_memnet_golden.rs"]
mod memnet_golden;

//* Proc box ----------------------------------------------------------------------------------------------------------->
pub mod proc {
    pub const WIDTH_P: i32 = 55;
    pub const HEIGHT_P: i32 = 68;
    pub const MIN_WIDTH: i32 = 44;
    pub const MIN_HEIGHT: i32 = 16;
}

#[path = "draw_proc.rs"]
mod proc_box;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_arch = "aarch64"))
))]
#[path = "draw_proc_golden.rs"]
mod proc_golden;
pub use proc_box::Proc;

/// `update_clock`'s statics plus `Global::clock`
#[derive(Default, Clone, Debug)]
pub struct Clock {
    c_time: i64,
    clock_len: usize,
    clock_str: String,
    /// `Global::clock`
    pub out: String,
}

/// The box state btop keeps in the `Cpu`, `Gpu`, `Mem`, `Net` and `Proc` namespaces.
#[derive(Default, Clone, Debug)]
pub struct Draw {
    pub cpu: Cpu,
    pub gpu: Gpu,
    pub mem: Mem,
    pub net: Net,
    pub proc_: Proc,
    pub clock: Clock,
    pub banner: Banner,
    /// btop's `Input::mouse_mappings`: the boxes' buttons
    pub mouse_mappings: HashMap<String, MouseLoc>,
}

impl Draw {
    pub fn new() -> Self {
        let mut d = Self::default();
        d.cpu.shown = true;
        d.cpu.redraw = true;
        d.mem.shown = true;
        d.mem.redraw = true;
        d.net.shown = true;
        d.net.redraw = true;
        d.proc_.shown = true;
        d.proc_.redraw = true;
        d
    }

    /// `Draw::update_clock`. `resized` is `Global::resized`.
    pub fn update_clock(&mut self, env: &Env, force: bool, resized: bool) -> bool {
        let clock_format = env.cfg.get_s("clock_format");
        if !self.cpu.shown || clock_format.is_empty() {
            if clock_format.is_empty() && !self.clock.out.is_empty() {
                self.clock.out.clear();
            }
            return false;
        }

        let n_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if !force && n_time == self.clock.c_time {
            return false;
        } else {
            self.clock.c_time = n_time;
            let new_clock = strf_time(clock_format);
            if !force && new_clock == self.clock.clock_str {
                return false;
            }
            self.clock.clock_str = new_clock;
        }

        let th = env.theme;
        let cpu_bottom = env.cfg.get_b("cpu_bottom");
        let x = self.cpu.x;
        let y = if cpu_bottom {
            self.cpu.y + self.cpu.height - 1
        } else {
            self.cpu.y
        };
        let width = self.cpu.width;
        let title_left = if cpu_bottom {
            symbols::TITLE_LEFT_DOWN
        } else {
            symbols::TITLE_LEFT
        };
        let title_right = if cpu_bottom {
            symbols::TITLE_RIGHT_DOWN
        } else {
            symbols::TITLE_RIGHT
        };

        // clock_custom_format: {"/user", username}, {"/host", hostname}, {"/uptime", ""}
        let mut clock_str = self.clock.clock_str.clone();
        for c_format in ["/user", "/host", "/uptime"] {
            if clock_str.contains(c_format) {
                if c_format == "/uptime" {
                    let mut upstr = sec_to_dhms(replay::uptime() as u64, false, false);
                    if upstr.len() > 8 {
                        upstr.truncate(upstr.len() - 3);
                    }
                    clock_str = s_replace(&clock_str, c_format, &upstr);
                } else {
                    let replacement = if c_format == "/user" {
                        crate::tools::username()
                    } else {
                        crate::tools::hostname()
                    };
                    clock_str = s_replace(&clock_str, c_format, &replacement);
                }
            }
        }

        let battery =
            if env.term_width >= 100 && env.cfg.get_b("show_battery") && env.shared.has_battery {
                22
            } else {
                0
            };
        clock_str = uresize(&clock_str, 10.max(width - 66 - battery) as usize);
        self.clock.clock_str = clock_str.clone();
        let out = &mut self.clock.out;
        out.clear();

        if clock_str.len() != self.clock.clock_len {
            if !resized && self.clock.clock_len > 0 {
                *out = format!(
                    "{}{}{}{}",
                    mv::to(y, x + (width / 2) - (self.clock.clock_len as i32 / 2)),
                    fx::UB,
                    th.c("cpu_box"),
                    repeat(symbols::H_LINE, self.clock.clock_len as i64)
                );
            }
            self.clock.clock_len = clock_str.len();
        }

        *out += &format!(
            "{}{}{}{title_left}{}{}{clock_str}{}{}{title_right}",
            mv::to(y, x + (width / 2) - (self.clock.clock_len as i32 / 2)),
            fx::UB,
            th.c("cpu_box"),
            th.c("title"),
            fx::B,
            th.c("cpu_box"),
            fx::UB
        );
        true
    }

    /// The fields `Cpu::draw` picks for the upper and lower graph, and `show_gpu` for the <gpus> it got.
    fn cpu_graph_fields<'a>(
        env: &Env<'a>,
        gpu_shown: i32,
        gpus: usize,
    ) -> (&'a str, &'a str, bool, bool, bool) {
        let cfg = env.cfg;
        let (gpu_always, gpu_auto, show_gpu) = if GPU_SUPPORT {
            let show_gpu_info = cfg.get_s("show_gpu_info");
            let gpu_always = show_gpu_info == "On";
            let gpu_auto = show_gpu_info == "Auto";
            let show_gpu =
                gpus > 0 && (gpu_always || (gpu_auto && gpu_shown < env.shared.gpu_count));
            (gpu_always, gpu_auto, show_gpu)
        } else {
            (false, false, false)
        };
        let available = |f: &str| env.shared.available_fields.iter().any(|a| a == f);
        let mut graph_up_field = cfg.get_s("cpu_graph_upper");
        if graph_up_field == "Auto" || !available(graph_up_field) {
            graph_up_field = "total";
        }
        let mut graph_lo_field = cfg.get_s("cpu_graph_lower");
        if graph_lo_field == "Auto" || !available(graph_lo_field) {
            graph_lo_field = if show_gpu {
                "gpu-totals"
            } else {
                graph_up_field
            };
        }
        (
            graph_up_field,
            graph_lo_field,
            gpu_always,
            gpu_auto,
            show_gpu,
        )
    }

    /// `Cpu::draw`. <gpu_data> has no gpus in a run that collected none, and then btop shows none
    pub fn cpu_draw(
        &mut self,
        env: &Env,
        data: &CpuCollector,
        gpu_data: &GpuData,
        force_redraw: bool,
        data_same: bool,
    ) -> String {
        let cpu = &data.cpu;
        let cfg = env.cfg;
        let th = env.theme;
        let sh = env.shared;
        let c = &mut self.cpu;
        if force_redraw {
            c.redraw = true;
        }
        let show_temps = cfg.get_b("check_temp") && sh.got_sensors;
        let show_watts = cfg.get_b("show_cpu_watts") && sh.supports_watts;
        let single_graph = cfg.get_b("cpu_single_graph");
        let hide_cores = show_temps && (sh.cpu_temp_only || !cfg.get_b("show_coretemp"));
        let extra_width = if hide_cores {
            6.max(6 * c.b_column_size)
        } else if c.b_columns == 1 && !show_temps {
            8
        } else {
            0
        };
        let (graph_up_field, graph_lo_field, gpu_always, gpu_auto, show_gpu) =
            Self::cpu_graph_fields(env, self.gpu.shown, gpu_data.gpus.len());
        let graph_symbol = if cfg.get_b("tty_mode") {
            "tty"
        } else {
            cfg.get_s("graph_symbol_cpu")
        };
        let graph_bg = graph_symbols(resolve_symbol(cfg, graph_symbol), false)[6];
        let temp_scale = cfg.get_s("temp_scale");
        let cpu_bottom = cfg.get_b("cpu_bottom");
        let temp_max = if cpu.temp_max <= 0 { 90 } else { cpu.temp_max };
        let gpus = &gpu_data.gpus;
        let total = &cpu.cpu_percent["total"];
        let (Some(&total_last), Some(false)) =
            (total.back(), cpu.core_percent.first().map(|c| c.is_empty()))
        else {
            return String::new();
        };
        if show_temps && cpu.temp[0].is_empty() {
            return String::new();
        }

        let title_left = format!(
            "{}{}",
            th.c("cpu_box"),
            if cpu_bottom {
                symbols::TITLE_LEFT_DOWN
            } else {
                symbols::TITLE_LEFT
            }
        );
        let title_right = format!(
            "{}{}",
            th.c("cpu_box"),
            if cpu_bottom {
                symbols::TITLE_RIGHT_DOWN
            } else {
                symbols::TITLE_RIGHT
            }
        );

        let mut out = String::with_capacity((c.width * c.height).max(0) as usize);
        let (x, y, width, height) = (c.x, c.y, c.width, c.height);

        //* Redraw elements not needed to be updated every cycle
        if c.redraw {
            c.mid_line = !single_graph && graph_up_field != graph_lo_field;
            c.graph_up_height = if single_graph {
                height - 2
            } else {
                ceil_i((height - 2) as f64 / 2.0) - (c.mid_line && height % 2 != 0) as i32
            };
            c.graph_low_height = height - 2 - c.graph_up_height - c.mid_line as i32;
            let button_y = if cpu_bottom { y + height - 1 } else { y };
            let is_proc_focused = (cfg.get_b("follow_process")
                && cfg.get_i("followed_pid") == cfg.get_i("detailed_pid"))
                || cfg.get_i("proc_selected") > 0;
            let is_proc_focused_and_in_tree = is_proc_focused && cfg.get_b("proc_tree");
            out += &c.box_;

            //? Buttons on title
            out += &format!(
                "{}{title_left}{}{}m{}enu{}{title_right}",
                mv::to(button_y, x + 10),
                th.c("hi_fg"),
                fx::B,
                th.c("title"),
                fx::UB
            );
            out += &format!(
                "{}{title_left}{}{}p{}reset {}{}{title_right}",
                mv::to(button_y, x + 16),
                th.c("hi_fg"),
                fx::B,
                th.c("title"),
                match env.cfg.current_preset {
                    None => "*".to_string(),
                    Some(p) => p.to_string(),
                },
                fx::UB
            );
            let update = format!("{}ms", cfg.get_i("update_ms"));
            let pick = |a: &str| {
                if is_proc_focused_and_in_tree {
                    th.c("inactive_fg").to_string()
                } else {
                    th.c(a).to_string()
                }
            };
            out += &format!(
                "{}{title_left}{}{}- {}{update}{} +{}{title_right}",
                mv::to(button_y, x + width - update.len() as i32 - 8),
                fx::B,
                pick("hi_fg"),
                pick("title"),
                pick("hi_fg"),
                fx::UB
            );

            let update_len = update.len() as i32;
            for (name, col, width) in [
                ("m", x + 11, 4),
                ("p", x + 17, 8),
                ("-", x + width - update_len - 7, 2),
                ("+", x + width - 5, 2),
            ] {
                let at = MouseLoc::new(button_y, col, 1, width);
                self.mouse_mappings.insert(name.into(), at);
            }

            // Container engine name
            if let Some(engine) = &cpu.container_engine {
                out += &format!(
                    "{}{title_left}{}{engine}{title_right}",
                    mv::to(button_y, x + 28),
                    th.c("title")
                );
            }

            //? Graphs & meters
            let graph_width = x + width - c.b_width - 3;
            // The gpus that show here and not in a box of their own
            let drawn_here = |i: usize| !(gpu_auto && self.gpu.shown_panels.contains(&(i as i32)));
            let init_graphs = |graphs: &mut Vec<Option<Graph>>,
                               graph_height: i32,
                               field: &str,
                               invert: bool|
             -> i32 {
                let graph = |width: i32, history: &VecDeque<i64>| {
                    let style = GraphStyle {
                        symbol: graph_symbol,
                        invert,
                        no_zero: true,
                        ..Default::default()
                    };
                    Some(Graph::new(
                        th,
                        cfg,
                        (width, graph_height),
                        "cpu",
                        history,
                        style,
                    ))
                };
                if !field.starts_with("gpu") {
                    graphs.resize(1, None);
                    graphs[0] = cpu
                        .cpu_percent
                        .get(field)
                        .and_then(|history| graph(graph_width, history));
                    return graph_width;
                }
                if !field.ends_with("totals") {
                    graphs.resize(1, None);
                    graphs[0] = graph(graph_width, gpu_data.shared_percent(field));
                    return graph_width;
                }
                let count = gpus.len();
                graphs.resize(count, None);
                // The gpus share the width, with a column between them; the last one takes what is left over
                let drawn = sh.gpu_count - if gpu_always { 0 } else { self.gpu.shown };
                let drawable = graph_width - (drawn - 1).max(0);
                let width = if drawn <= 0 {
                    graph_width
                } else {
                    (drawable / drawn).max(1)
                };
                for (i, gpu) in gpus.iter().enumerate() {
                    if drawn_here(i) && gpu.supported.gpu_utilization {
                        let rest = if i + 1 == count && drawn > 0 {
                            drawable % drawn
                        } else {
                            0
                        };
                        let width = if i + 1 == count {
                            (width + rest).max(1)
                        } else {
                            width
                        };
                        graphs[i] = graph(width, gpu.percent(field));
                    }
                }
                width
            };
            c.graph_up_width = init_graphs(
                &mut c.graphs_upper,
                c.graph_up_height,
                graph_up_field,
                false,
            );
            if !single_graph {
                let invert = cfg.get_b("cpu_invert_lower");
                c.graph_low_width = init_graphs(
                    &mut c.graphs_lower,
                    c.graph_low_height,
                    graph_lo_field,
                    invert,
                );
            }

            if show_gpu && c.b_columns > 1 {
                c.gpu_temp_graphs.resize(gpus.len(), None);
                c.gpu_mem_graphs.resize(gpus.len(), None);
                c.gpu_meters.resize(gpus.len(), None);
                // Smaller in small boxes, or the line grows past the box
                let size = (if c.b_width < 42 { 4 } else { 5 }, 1);
                for (i, gpu) in gpus.iter().enumerate().filter(|(i, _)| drawn_here(*i)) {
                    let sup = &gpu.supported;
                    let number = match gpus.len() {
                        ..2 => 0,
                        2..10 => 1,
                        _ => 2,
                    };
                    let mut left = c.b_width - 10 - number;
                    if sup.temp_info && show_temps {
                        let style = GraphStyle {
                            symbol: graph_symbol,
                            max_value: gpu.temp_max,
                            offset: -23,
                            ..Default::default()
                        };
                        c.gpu_temp_graphs[i] =
                            Some(Graph::new(th, cfg, size, "temp", &gpu.temp, style));
                        left -= 11;
                    }
                    if sup.mem_used && sup.mem_total {
                        let style = GraphStyle {
                            symbol: graph_symbol,
                            ..Default::default()
                        };
                        c.gpu_mem_graphs[i] =
                            Some(Graph::new(th, cfg, size, "used", &gpu.vram_totals, style));
                        left -= 5;
                    }
                    left -= 5 * i32::from(sup.mem_used)
                        + 6 * i32::from(sup.mem_total)
                        + 6 * i32::from(sup.pwr_usage);
                    if sup.gpu_utilization {
                        c.gpu_meters[i] = Some(Meter::new(left, "cpu", false));
                    }
                }
            }

            let mut cpu_meter_width = c.b_width
                - if !show_temps {
                    11
                } else if c.b_column_size <= 1 && c.b_columns == 1 {
                    17
                } else {
                    23
                };
            if show_watts {
                cpu_meter_width -= 6;
            }
            c.cpu_meter = Some(Meter::new(cpu_meter_width, "cpu", false));

            if c.mid_line {
                out += &format!(
                    "{}{}{}{}{}{}{}{}{}{graph_up_field}{}▲▼{}{graph_lo_field}",
                    mv::to(y + c.graph_up_height + 1, x),
                    fx::UB,
                    th.c("cpu_box"),
                    symbols::DIV_LEFT,
                    th.c("div_line"),
                    repeat(symbols::H_LINE, (width - c.b_width - 2) as i64),
                    symbols::DIV_RIGHT,
                    mv::to(
                        y + c.graph_up_height + 1,
                        x + ((width - c.b_width) / 2)
                            - ((graph_up_field.len() + graph_lo_field.len()) as i32 / 2)
                            - 4
                    ),
                    th.c("main_fg"),
                    mv::r(1),
                    mv::r(1)
                );
            }

            if c.b_column_size > 0 || extra_width > 0 {
                let size = (5 * c.b_column_size + extra_width, 1);
                let style = GraphStyle {
                    symbol: graph_symbol,
                    ..Default::default()
                };
                let graph = |core| Graph::new(th, cfg, size, "cpu", core, style);
                c.core_graphs = cpu.core_percent.iter().map(graph).collect();
            }

            if show_temps {
                let style = GraphStyle {
                    symbol: graph_symbol,
                    max_value: temp_max,
                    offset: -23,
                    ..Default::default()
                };
                let shown = if !hide_cores && c.b_column_size > 1 {
                    cpu.temp.len()
                } else {
                    1
                };
                let graph = |temp| Graph::new(th, cfg, (5, 1), "temp", temp, style);
                c.temp_graphs = cpu.temp[..shown].iter().map(graph).collect();
            }
        }

        //? Draw battery if enabled and present
        let title = &mut c.battery;
        let erase = |title: &BatteryTitle| {
            let line = repeat(symbols::H_LINE, i64::from(title.len + 4));
            format!(
                "{}{}{}{line}",
                mv::to(y, title.pos),
                fx::UB,
                th.c("cpu_box")
            )
        };
        if cfg.get_b("show_battery") && data.has_battery {
            let battery = &data.current_bat;
            let show_watts = cfg.get_b("show_battery_watts");
            let same = title.drawn.as_ref().is_some_and(|old| {
                (old.percent, old.seconds, old.status)
                    == (battery.percent, battery.seconds, battery.status)
                    && (old.watts == battery.watts || !show_watts)
            });
            if c.redraw || !same {
                title.drawn = Some(battery.clone());
                let str_time = if battery.seconds > 0 {
                    sec_to_dhms(battery.seconds as u64, false, true)
                } else {
                    String::new()
                };
                let str_percent = format!("{}%", battery.percent);
                let str_watts = if battery.watts != -1.0 && show_watts {
                    format!("{:.2}W", battery.watts)
                } else {
                    String::new()
                };
                let bat_symbol = match battery.status {
                    "charging" => "▲",
                    "discharging" => "▼",
                    "full" => "■",
                    _ => "○",
                };
                let wide = env.term_width >= 100;
                let update_len = cfg.get_i("update_ms").to_string().len();
                let texts = str_time.len() + str_percent.len() + str_watts.len() + update_len;
                let current_len = if wide { 11 } else { 0 } + texts as i32;
                let current_pos = env.term_width - current_len - 17;
                if (title.pos, title.len) != (current_pos, current_len)
                    && title.pos > 0
                    && !c.redraw
                {
                    out += &erase(title);
                }
                title.pos = current_pos;
                title.len = current_len;

                out += &format!(
                    "{}{title_left}{}{}BAT{bat_symbol} {str_percent}",
                    mv::to(y, title.pos),
                    th.c("title"),
                    fx::B
                );
                if wide {
                    let meter = title
                        .meter
                        .get_or_insert_with(|| Meter::new(10, "cpu", true));
                    out += &format!("{} {}{}", fx::UB, meter.draw(th, battery.percent), fx::B);
                }
                if !str_time.is_empty() {
                    out += &format!(" {}{str_time}", th.c("title"));
                }
                if !str_watts.is_empty() {
                    out += &format!(" {}{}{str_watts}", th.c("title"), fx::B);
                }
                out += fx::UB;
                out += &title_right;
            }
        } else if title.pos > 0 {
            out += &erase(title);
            title.pos = 0;
            title.len = 0;
        }

        //? Cpu/Gpu graphs
        let data_same = data_same || c.redraw; // a redraw made the graphs with this data in them
        out += fx::UB;
        out += &mv::to(y + 1, x + 1);
        let draw_graphs = |out: &mut String,
                           graphs: &mut [Option<Graph>],
                           (width, height): (i32, i32),
                           field: &str| {
            if !field.starts_with("gpu") {
                if let Some(history) = cpu.cpu_percent.get(field) {
                    *out += draw_graph(&mut graphs[0], th, history, data_same);
                }
                return;
            }
            if !field.ends_with("totals") {
                *out += draw_graph(
                    &mut graphs[0],
                    th,
                    gpu_data.shared_percent(field),
                    data_same,
                );
                return;
            }
            let count = sh.gpu_count - if gpu_auto { self.gpu.shown } else { 0 };
            let mut drawn = 0;
            for (i, (gpu, graph)) in gpus.iter().zip(graphs).enumerate() {
                if gpu_auto && self.gpu.shown_panels.contains(&(i as i32)) {
                    continue;
                }
                if graph.is_none() && !data_same {
                    continue; // btop's empty graph throws here, and then it skips the rest of this gpu
                }
                *out += draw_graph(graph, th, gpu.percent(field), data_same);
                if count > 1 {
                    let number = i.to_string();
                    let wide = width > 5;
                    *out += &format!(
                        "{}{}{}{number}{}{}",
                        mv::l((width - 1).max(0)),
                        mv::u(height / 2),
                        if wide { "GPU" } else { "" },
                        mv::d(height / 2),
                        mv::r((width - 1 - 3 * i32::from(wide) - number.len() as i32).max(0))
                    );
                }
                drawn += 1;
                if drawn < count {
                    let line = format!("{}{}{}", symbols::V_LINE, mv::l(1), mv::u(1));
                    *out += th.c("div_line");
                    *out += &repeat(&line, i64::from(height));
                    *out += &mv::r(1);
                    *out += &mv::d(1);
                }
            }
        };
        let size = (c.graph_up_width, c.graph_up_height);
        draw_graphs(&mut out, &mut c.graphs_upper, size, graph_up_field);
        if !single_graph {
            out += &mv::to(y + c.graph_up_height + 1 + c.mid_line as i32, x + 1);
            let size = (c.graph_low_width, c.graph_low_height);
            draw_graphs(&mut out, &mut c.graphs_lower, size, graph_lo_field);
        }

        //? Uptime
        if cfg.get_b("show_uptime") {
            let mut upstr = sec_to_dhms(replay::uptime() as u64, false, false);
            if upstr.len() > 8 {
                upstr.truncate(upstr.len() - 3);
                upstr = trans(&upstr);
            }
            let row = if single_graph || !cfg.get_b("cpu_invert_lower") {
                1
            } else {
                height - 2
            };
            out += &format!(
                "{}{}up{}{upstr}",
                mv::to(y + row, x + 2),
                th.c("graph_text"),
                mv::r(1)
            );
        }

        //? Cpu clock and cpu meter
        // Linux's freq_mode "range" shows two frequencies
        let freq_range = cfg!(target_os = "linux") && cfg.get_s("freq_mode") == "range";
        if cfg.get_b("show_cpu_freq") && !data.cpu_hz.is_empty() {
            out += &format!(
                "{}{}{}{}{}{}{}{}{}{}{}",
                mv::to(c.b_y, c.b_x + c.b_width - if freq_range { 20 } else { 10 }),
                fx::UB,
                th.c("div_line"),
                repeat(
                    symbols::H_LINE,
                    if freq_range { 17 } else { 7 } - data.cpu_hz.len() as i64
                ),
                symbols::TITLE_LEFT,
                fx::B,
                th.c("title"),
                data.cpu_hz,
                fx::UB,
                th.c("div_line"),
                symbols::TITLE_RIGHT
            );
        }

        let percent_color = |value: i64| th.g("cpu")[value.clamp(0, 100) as usize].as_str();
        let temp_color =
            |value: i64| th.g("temp")[(value * 100 / temp_max).clamp(0, 100) as usize].as_str();
        // <cells> of background, and back to their start for the graph over them
        let graph_background = |cells: i32| {
            let symbols = repeat(graph_bg, i64::from(cells));
            format!("{}{symbols}{}", th.c("inactive_fg"), mv::l(cells))
        };
        let temp_graph_bg = format!(" {}", graph_background(5));

        out += &mv::to(c.b_y + 1, c.b_x + 1);
        out += th.c("main_fg");
        out += fx::B;
        out += "CPU ";
        if let Some(meter) = &mut c.cpu_meter {
            out += meter.draw(th, total_last as i32);
        }
        out += percent_color(total_last);
        out += &rjust(&total_last.to_string(), 4);
        out += th.c("main_fg");
        out.push('%');
        if show_temps && let Some(&last_temp) = cpu.temp[0].back() {
            let (temp, unit) = celsius_to(last_temp, temp_scale);
            if (c.b_column_size > 1 || c.b_columns > 1)
                && let Some(graph) = c.temp_graphs.first_mut()
            {
                out += &temp_graph_bg;
                out += temp_color(last_temp);
                out += graph.update(th, &cpu.temp[0], data_same);
            }
            out += temp_color(last_temp);
            out += &rjust(&temp.to_string(), 4);
            out += th.c("main_fg");
            out += unit;
        }
        if show_watts {
            let watts = cpu.usage_watts.clamp(0.0, 999.0);
            let precision = match watts {
                w if w < 9.995 => 2,
                w if w < 99.95 => 1,
                _ => 0,
            };
            c.max_observed_pwr = c.max_observed_pwr.max(1.0).max(watts);
            let level = (watts / c.max_observed_pwr * 100.0).clamp(0.0, 100.0);
            out += &th.g("cached")[level as usize];
            out += &format!(" {watts:>4.precision$}");
            out += th.c("main_fg");
            out.push('W');
        }
        out += th.c("div_line");
        out += symbols::V_LINE;

        let mut max_row = c.b_height - 3; // Subtracting one extra row for the load average (and power if enabled)
        let n_gpus_to_show = if show_gpu {
            gpus.len() as i32 - if gpu_always { 0 } else { self.gpu.shown }
        } else {
            0
        };
        max_row -= n_gpus_to_show;

        //? Core text and graphs
        let (mut cx, mut cy, mut cc) = (0, 1, 0);
        let mut core_width = if c.b_column_size == 0 { 2 } else { 3 };
        if sh.core_count >= 100 {
            core_width += 1;
        }
        let core_graph_width = 5 * c.b_column_size + extra_width;
        let core_graph_bg = graph_background(core_graph_width);
        let div_line = th.c("div_line");
        for n in 0..sh.core_count {
            // Linux: a core outside the cgroup's cpuset is greyed
            let enabled = cpu.active_cpus.as_ref().is_none_or(|a| a.contains(&n));
            let text = th.c(if enabled { "main_fg" } else { "inactive_fg" });
            out += &mv::to(c.b_y + cy + 1, c.b_x + cx + 1);
            out += text;
            if sh.core_count < 100 {
                out += fx::B;
                out += "C";
                out += fx::UB;
            }
            out += &ljust(&n.to_string(), core_width);
            let core = n as usize;
            let history = &cpu.core_percent[core];
            if core_graph_width > 0
                && let Some(graph) = c.core_graphs.get_mut(core)
            {
                out += &core_graph_bg;
                out += graph.update(th, history, data_same);
            }
            let percent = history.back().copied().unwrap_or(0);
            out += if enabled {
                percent_color(percent)
            } else {
                th.c("inactive_fg")
            };
            out += &rjust(
                &percent.to_string(),
                if c.b_column_size < 2 { 3 } else { 4 },
            );
            out += text;
            out.push('%');

            if show_temps
                && !hide_cores
                && let Some(&last_temp) = cpu.temp[core + 1].back()
            {
                let (temp, unit) = celsius_to(last_temp, temp_scale);
                if c.b_column_size > 1
                    && let Some(graph) = c.temp_graphs.get_mut(core + 1)
                {
                    out += &temp_graph_bg;
                    out += graph.update(th, &cpu.temp[core + 1], data_same);
                }
                out += if enabled {
                    temp_color(last_temp)
                } else {
                    th.c("inactive_fg")
                };
                out += &rjust(&temp.to_string(), 4);
                out += text;
                out += unit;
            }
            out += div_line;
            out += symbols::V_LINE;

            cy += 1;
            if (cy as f64 > (sh.core_count as f64 / c.b_columns as f64).ceil() || cy == max_row)
                && n != sh.core_count - 1
            {
                cc += 1;
                if cc >= c.b_columns {
                    break;
                }
                cy = 1;
                cx = (c.b_width / c.b_columns) * cc;
            }
        }

        //? Load average
        if cy < c.b_height - 1 && cc <= c.b_columns {
            cy = c.b_height - 2 - n_gpus_to_show;
            let load_avg: String = cpu
                .load_avg
                .iter()
                .map(|val| format!(" {val:.2}"))
                .collect();
            const PRE: &str = "Load avg:";
            let pad = (c.b_width - (PRE.len() + load_avg.len()) as i32 - 2).max(0) as usize;
            out += &format!(
                "{}{:pad$}{}{}{PRE}{}{load_avg}",
                mv::to(c.b_y + cy, c.b_x + 1),
                "",
                th.c("main_fg"),
                fx::B,
                fx::UB
            );
        }

        //? Gpu brief info
        if show_gpu {
            for (i, gpu) in gpus.iter().enumerate() {
                if gpu_auto && self.gpu.shown_panels.contains(&(i as i32)) {
                    continue;
                }
                let sup = &gpu.supported;
                let wide = c.b_columns > 1;
                cy += 1;
                out += &mv::to(c.b_y + cy, c.b_x + 1);
                out += th.c("main_fg");
                out += fx::B;
                out += "GPU";
                if gpus.len() > 1 {
                    out += &rjust(&i.to_string(), 1 + (gpus.len() > 9) as usize);
                }
                if sup.gpu_utilization {
                    let percent = last(&gpu.totals);
                    out.push(' ');
                    if wide {
                        out += draw_meter(&mut c.gpu_meters[i], th, percent);
                        out += percent_color(percent);
                    }
                    out += &rjust(&percent.to_string(), 3);
                    out += th.c("main_fg");
                    out.push('%');
                    if c.b_columns == 1 {
                        out.push(' ');
                    }
                }
                if sup.mem_used && sup.mem_total && wide {
                    out += &temp_graph_bg;
                    out += &th.g("used")[last(&gpu.vram_totals).clamp(0, 100) as usize];
                    out += draw_graph(&mut c.gpu_mem_graphs[i], th, &gpu.vram_totals, data_same);
                }
                let short = Humanize {
                    shorten: true,
                    ..Default::default()
                };
                if sup.mem_used {
                    out += th.c("main_fg");
                    out += &rjust(&floating_humanizer(cfg, gpu.mem_used as u64, short), 5);
                }
                if sup.mem_total {
                    out += th.c("inactive_fg");
                    out.push('/');
                    out += th.c("main_fg");
                    out += &ljust(&floating_humanizer(cfg, gpu.mem_total as u64, short), 4);
                }
                if show_temps && sup.temp_info {
                    let last_temp = last(&gpu.temp);
                    let (temp, unit) = celsius_to(last_temp, temp_scale);
                    let color =
                        &th.g("temp")[(last_temp * 100 / gpu.temp_max).clamp(0, 100) as usize];
                    if wide {
                        out += &temp_graph_bg;
                        out += color;
                        out += draw_graph(&mut c.gpu_temp_graphs[i], th, &gpu.temp, data_same);
                    } else {
                        out.push(' ');
                        out += color;
                    }
                    out += &rjust(&temp.to_string(), 3);
                    out += th.c("main_fg");
                    out += unit;
                }
                if sup.pwr_usage {
                    out.push(' ');
                    out += &th.g("cached")[last(&gpu.pwr_totals).clamp(0, 100) as usize];
                    out += &watts(gpu.pwr_usage, 4);
                    out += th.c("main_fg");
                    out.push('W');
                }
                if cy > c.b_height - 1 {
                    break;
                }
            }
        }

        c.redraw = false;
        out + &th.reset
    }

    /// `Gpu::draw`: the box at <index> shows <gpu>
    pub fn gpu_draw(
        &mut self,
        env: &Env,
        gpu: &GpuInfo,
        index: usize,
        force_redraw: bool,
        data_same: bool,
    ) -> String {
        let cfg = env.cfg;
        let th = env.theme;
        let g = &mut self.gpu;
        if index >= g.box_.len() {
            return String::new();
        }
        let sup = &gpu.supported;
        let (b_x, b_y, x, y) = (
            g.b_x_vec[index],
            g.b_y_vec[index],
            g.x_vec[index],
            g.y_vec[index],
        );
        let (width, b_width) = (g.width, g.b_width);
        let graphs = &mut g.graphs[index];

        if force_redraw {
            g.redraw[index] = true;
        }
        let show_temps = sup.temp_info && cfg.get_b("check_temp");
        let graph_symbol = if cfg.get_b("tty_mode") {
            "tty"
        } else {
            cfg.get_s("graph_symbol_gpu")
        };
        let graph_bg = graph_symbols(resolve_symbol(cfg, graph_symbol), false)[6];
        let single_graph = !cfg.get_b("gpu_mirror_graph");
        // btop takes the height of the gpu numbered <index>, which need not be the one in this box, nor exist when a
        // box is listed twice ("gpu0 gpu0"): then btop reads past the end, and this takes 0
        let offset = env.shared.gpu_b_height_offsets.get(index);
        let height = offset.copied().unwrap_or(0) + 4;
        let mut out = String::with_capacity((width * height).max(0) as usize);

        //* Redraw elements not needed to be updated every cycle
        if g.redraw[index] {
            out += &g.box_[index];
            let b_height = g.b_height_vec[index];
            g.graph_up_height = if single_graph {
                b_height
            } else {
                (b_height + 1) / 2
            };
            let graph_low_height = if single_graph {
                0
            } else {
                b_height - g.graph_up_height
            };

            let style = GraphStyle {
                symbol: graph_symbol,
                ..Default::default()
            };
            let graph = |w, h, gradient, data, style| {
                Some(Graph::new(th, cfg, (w, h), gradient, data, style))
            };
            if sup.gpu_utilization {
                let graph_width = x + width - b_width - 3;
                let big = |height, invert| {
                    let style = GraphStyle {
                        invert,
                        no_zero: true,
                        ..style
                    };
                    graph(graph_width, height, "cpu", &gpu.totals, style)
                };
                graphs.upper = big(g.graph_up_height, false);
                if !single_graph {
                    graphs.lower = big(graph_low_height, cfg.get_b("cpu_invert_lower"));
                }
                graphs.gpu_meter = Some(Meter::new(
                    b_width - if show_temps { 25 } else { 12 },
                    "cpu",
                    false,
                ));
            }
            if sup.temp_info {
                let style = GraphStyle {
                    max_value: gpu.temp_max,
                    offset: -23,
                    ..style
                };
                graphs.temp = graph(6, 1, "temp", &gpu.temp, style);
            }
            if sup.pwr_usage {
                let state = sup.pwr_state && gpu.pwr_state != 32;
                graphs.pwr_meter = Some(Meter::new(
                    b_width - if state { 25 } else { 12 },
                    "cached",
                    false,
                ));
            }
            if sup.mem_utilization {
                // offset so the graph isn't empty at 0-5% utilization
                let style = GraphStyle {
                    max_value: 100,
                    offset: 4,
                    ..style
                };
                graphs.mem_util = graph(
                    b_width / 2 - 1,
                    2,
                    "free",
                    &gpu.mem_utilization_percent,
                    style,
                );
            }
            if sup.mem_used && sup.mem_total {
                let height = 2 + 2 * i32::from(sup.mem_utilization);
                graphs.mem_used = graph(b_width / 2 - 2, height, "used", &gpu.vram_totals, style);
            }
            if sup.encoder_utilization {
                graphs.enc_meter = Some(Meter::new(b_width / 2 - 10, "cpu", false));
            }
        }
        let data_same = data_same || g.redraw[index];
        let color =
            |gradient: &str, value: i64| th.g(gradient)[value.clamp(0, 100) as usize].as_str();
        let main_fg = th.c("main_fg");
        let (div, title) = (th.c("div_line"), th.c("title"));

        //* General GPU info
        let mut rows_used = 1;
        //? Gpu graph, meter & clock speed
        if sup.gpu_utilization {
            let percent = last(&gpu.totals);
            out += fx::UB;
            out += &mv::to(y + rows_used, x + 1);
            out += draw_graph(&mut graphs.upper, th, &gpu.totals, data_same);
            if !single_graph {
                out += &mv::to(y + rows_used + g.graph_up_height, x + 1);
                out += draw_graph(&mut graphs.lower, th, &gpu.totals, data_same);
            }
            out += &format!("{}{main_fg}{}GPU ", mv::to(b_y + rows_used, b_x + 1), fx::B);
            out += draw_meter(&mut graphs.gpu_meter, th, percent);
            out += &format!("{}{percent:>5}{main_fg}%", color("cpu", percent));

            //? Temperature graph, I assume the device supports utilization if it supports temperature
            if show_temps {
                let last_temp = last(&gpu.temp);
                let (temp, unit) = celsius_to(last_temp, cfg.get_s("temp_scale"));
                out += &format!(" {}{}{}", th.c("inactive_fg"), graph_bg.repeat(6), mv::l(6));
                out += color("temp", last_temp * 100 / gpu.temp_max);
                out += draw_graph(&mut graphs.temp, th, &gpu.temp, data_same);
                out += &format!("{temp:>4}{main_fg}{unit}");
            }
            out += div;
            out += symbols::V_LINE;
            rows_used += 1;
        }

        let clock_title = |mhz: String| {
            format!(
                "{div}{}{}{}{title}{mhz} MHz{}{div}{}",
                repeat(symbols::H_LINE, 5 - mhz.len() as i64),
                symbols::TITLE_LEFT,
                fx::B,
                fx::UB,
                symbols::TITLE_RIGHT
            )
        };
        if sup.gpu_clock {
            out += &mv::to(b_y, b_x + b_width - 12);
            out += &clock_title(gpu.gpu_clock_speed.to_string());
        }

        //? Power usage meter, power state
        if sup.pwr_usage {
            let percent = last(&gpu.pwr_totals);
            out += &format!("{}{main_fg}{}PWR ", mv::to(b_y + rows_used, b_x + 1), fx::B);
            out += draw_meter(&mut graphs.pwr_meter, th, percent);
            out += &format!(
                "{}{}{main_fg}W",
                color("cached", percent),
                watts(gpu.pwr_usage, 5)
            );
            // NVML_PSTATE_UNKNOWN; unsupported or non-nvidia card
            if sup.pwr_state && gpu.pwr_state != 32 {
                let space = if gpu.pwr_state > 9 { "" } else { " " };
                out += &format!(
                    " P-state: {space}P{}{}",
                    color("cached", gpu.pwr_state),
                    gpu.pwr_state
                );
            }
            rows_used += 1;
        }

        //? Encode and Decode meters
        if sup.encoder_utilization && sup.decoder_utilization {
            out += &mv::to(b_y + rows_used, b_x + 1);
            for (name, percent) in [
                ("ENC ", gpu.encoder_utilization),
                ("DEC ", gpu.decoder_utilization),
            ] {
                if name == "DEC " {
                    out += div;
                    out += symbols::V_LINE;
                }
                out += &format!("{main_fg}{}{name}", fx::B);
                out += draw_meter(&mut graphs.enc_meter, th, percent);
                out += &format!("{}{percent:>4}{main_fg}%", color("cpu", percent));
            }
            rows_used += 1;
        }

        if sup.mem_total || sup.mem_used {
            out += &mv::to(b_y + rows_used, b_x);
            let humanize = |bytes: i64| floating_humanizer(cfg, bytes as u64, Humanize::default());
            let half = b_width / 2;
            if sup.mem_total && sup.mem_used {
                let used = humanize(gpu.mem_used);
                let util = i32::from(sup.mem_utilization);
                let offset = 3 + 2 * util;
                let line_up = format!("{}{}{}", symbols::V_LINE, mv::l(1), mv::u(1));

                //? Used graph, memory section header, total vram
                out += &format!(
                    "{div}{}{}{}{}{title}vram{div}{}{}{}{}",
                    symbols::DIV_LEFT,
                    symbols::H_LINE,
                    symbols::TITLE_LEFT,
                    fx::B,
                    fx::UB,
                    symbols::TITLE_RIGHT,
                    repeat(symbols::H_LINE, i64::from(half - 8)),
                    symbols::DIV_UP
                );
                out += &format!(
                    "{}{}{}{}{}{}{}",
                    mv::d(offset),
                    mv::l(1),
                    symbols::DIV_DOWN,
                    mv::l(1),
                    mv::u(1),
                    repeat(&line_up, i64::from(offset - 1)),
                    symbols::DIV_UP
                );
                out += &format!(
                    "{}{title}Used:{div}{}{title}{used}{div}{}{}{}{}",
                    symbols::H_LINE,
                    repeat(
                        symbols::H_LINE,
                        i64::from(half + b_width % 2 - 9) - used.len() as i64
                    ),
                    symbols::H_LINE,
                    symbols::DIV_RIGHT,
                    mv::d(1),
                    mv::l(half - 1)
                );
                out += draw_graph(&mut graphs.mem_used, th, &gpu.vram_totals, data_same);
                out += &format!(
                    "{}{}{main_fg}{}Total:{}{}{}{:>3}%",
                    mv::l(b_width - 3),
                    mv::u(1 + 2 * util),
                    fx::B,
                    rjust(&humanize(gpu.mem_total), (half - 9).max(0) as usize),
                    fx::UB,
                    mv::r(3),
                    last(&gpu.vram_totals)
                );

                //? Memory utilization
                if sup.mem_utilization {
                    out += &format!(
                        "{}{}{div}{}{}{title}Utilization:{div}{}{}{}{}",
                        mv::l(half + 6),
                        mv::d(1),
                        symbols::DIV_LEFT,
                        symbols::H_LINE,
                        repeat(symbols::H_LINE, i64::from(half - 14)),
                        symbols::DIV_RIGHT,
                        mv::l(half),
                        mv::d(1)
                    );
                    out += draw_graph(
                        &mut graphs.mem_util,
                        th,
                        &gpu.mem_utilization_percent,
                        data_same,
                    );
                    out += &format!(
                        "{}{}{:>3}%",
                        mv::l(half - 1),
                        mv::u(1),
                        last(&gpu.mem_utilization_percent)
                    );
                }

                //? Memory clock speed
                if sup.mem_clock {
                    out += &mv::to(b_y + rows_used, b_x + half - 11);
                    out += &clock_title(gpu.mem_clock_speed.to_string());
                }
            } else {
                let size = (b_width / (1 + i32::from(sup.mem_clock)) - 14).max(0) as usize;
                out += main_fg;
                out += &mv::r(1);
                if sup.mem_total {
                    out += "VRAM total:";
                    out += &rjust(&humanize(gpu.mem_total), size);
                } else {
                    out += "VRAM usage:";
                    out += &rjust(&humanize(gpu.mem_used), size);
                }
                if sup.mem_clock {
                    out += "   VRAM clock:";
                    out += &rjust(
                        &format!("{} MHz", gpu.mem_clock_speed),
                        (half - 13).max(0) as usize,
                    );
                }
            }
        }

        //? PCIe link throughput
        // Negative RX/TX means that they are manually disabled, not that they are unsupported
        if sup.pcie_txrx && gpu.pcie_rx >= 0 && gpu.pcie_tx >= 0 {
            let speed = |kilobytes: i64| {
                let how = Humanize {
                    start: 1,
                    per_second: true,
                    ..Default::default()
                };
                floating_humanizer(cfg, kilobytes as u64, how)
            };
            let titled = |text: &str| {
                format!(
                    "{}{title}{}{text}{}{div}{}",
                    symbols::TITLE_LEFT_DOWN,
                    fx::B,
                    fx::UB,
                    symbols::TITLE_RIGHT_DOWN
                )
            };
            let (tx, rx) = (speed(gpu.pcie_tx), speed(gpu.pcie_rx));
            let half = b_width / 2;
            let line = |cells: i32, text: &str| {
                repeat(symbols::H_LINE, i64::from(cells) - text.len() as i64)
            };
            let middle = if sup.mem_total && sup.mem_used {
                symbols::DIV_DOWN
            } else {
                symbols::H_LINE
            };
            out += &format!(
                "{}{div}{}{}{}{middle}{}{}{}{}",
                mv::to(b_y + height - 3, b_x + 2),
                titled("TX:"),
                line(half - 9, &tx),
                titled(&tx),
                titled("RX:"),
                line(half + b_width % 2 - 9, &rx),
                titled(&rx),
                symbols::ROUND_RIGHT_DOWN
            );
        }

        g.redraw[index] = false;
        out + &th.reset
    }

    /// `Mem::draw`
    pub fn mem_draw(
        &mut self,
        env: &Env,
        data: &MemCollector,
        force_redraw: bool,
        data_same: bool,
    ) -> String {
        let cfg = env.cfg;
        let th = env.theme;
        let mem = &data.mem;
        let m = &mut self.mem;
        if force_redraw {
            m.redraw = true;
        }
        let show_swap = cfg.get_b("show_swap");
        let swap_disk = cfg.get_b("swap_disk");
        let show_disks = cfg.get_b("show_disks");
        let show_io_stat = cfg.get_b("show_io_stat");
        let io_mode = cfg.get_b("io_mode");
        let io_graph_combined = cfg.get_b("io_graph_combined");
        let use_graphs = cfg.get_b("mem_graphs");
        let graph_symbol = if cfg.get_b("tty_mode") {
            "tty"
        } else {
            cfg.get_s("graph_symbol_mem")
        };
        let graph_bg = graph_symbols(resolve_symbol(cfg, graph_symbol), false)[6];
        let total_mem = data.total_mem;
        let has_swap = data.has_swap;
        let disk_ios = data.disk_ios;
        let (x, y, width, height) = (m.x, m.y, m.width, m.height);
        let (mem_width, disks_width, graph_height) = (m.mem_width, m.disks_width, m.graph_height);
        let humanize = |value: u64, shorten: bool| {
            floating_humanizer(
                cfg,
                value,
                Humanize {
                    shorten,
                    ..Default::default()
                },
            )
        };
        let style = GraphStyle {
            symbol: graph_symbol,
            ..Default::default()
        };
        let mut out = String::with_capacity((height * width).max(0) as usize);

        //* Redraw elements not needed to be updated every cycle
        if m.redraw {
            out += &m.box_;
            m.mem_meters.clear();
            m.mem_graphs.clear();
            m.disk_meters_free.clear();
            m.disk_meters_used.clear();
            m.io_graphs.clear();

            //? Mem graphs and meters
            let names = MEM_NAMES.iter().map(|n| (*n, *n));
            let swap = SWAP_NAMES.iter().map(|n| (*n, &n[5..]));
            for (name, gradient) in names.chain(swap.filter(|_| show_swap && has_swap)) {
                if use_graphs {
                    let size = (m.mem_meter, graph_height);
                    let graph = Graph::new(th, cfg, size, gradient, &mem.percent[name], style);
                    m.mem_graphs.insert(name, graph);
                } else {
                    m.mem_meters
                        .insert(name, Meter::new(m.mem_meter, gradient, false));
                }
            }

            //? Disk meters and io graphs
            if show_disks {
                if show_io_stat || io_mode {
                    let mut custom_speeds: HashMap<String, i32> = HashMap::new();
                    let mut half_height = 0;
                    if io_mode {
                        m.disks_io_h = floor_i(
                            f64::from(height - 2 - (disk_ios * 2)) / f64::from(1.max(disk_ios)),
                        )
                        .max(if io_graph_combined { 1 } else { 2 });
                        half_height = ceil_i(f64::from(m.disks_io_h) / 2.0);

                        let speeds = cfg.get_s("io_graph_speeds");
                        if !speeds.is_empty() {
                            for entry in ssplit(speeds, ' ') {
                                let vals = ssplit(&entry, ':');
                                if vals.len() == 2
                                    && mem.disks.contains_key(&vals[0])
                                    && isint(&vals[1])
                                    && let Ok(speed) = vals[1].parse::<i32>()
                                {
                                    custom_speeds.insert(vals[0].clone(), speed);
                                }
                            }
                        }
                    }

                    for (name, disk) in &mem.disks {
                        if disk.io_read.is_empty() {
                            continue;
                        }
                        let mut graphs = IoGraphs {
                            activity: Some(Graph::new(
                                th,
                                cfg,
                                (disks_width - 6, 1),
                                "available",
                                &disk.io_activity,
                                style,
                            )),
                            ..Default::default()
                        };
                        if io_mode {
                            //? Create one combined graph for IO read/write if enabled
                            let speed =
                                i64::from(custom_speeds.get(name).copied().unwrap_or(100)) << 20;
                            let io_style = GraphStyle {
                                no_zero: true,
                                max_value: speed,
                                ..style
                            };
                            if io_graph_combined {
                                let combined: VecDeque<i64> = disk
                                    .io_read
                                    .iter()
                                    .zip(&disk.io_write)
                                    .map(|(r, w)| r + w)
                                    .chain(std::iter::repeat(0))
                                    .take(disk.io_read.len())
                                    .collect();
                                graphs.combined = Some(Graph::new(
                                    th,
                                    cfg,
                                    (disks_width, m.disks_io_h),
                                    "available",
                                    &combined,
                                    io_style,
                                ));
                            } else {
                                graphs.read = Some(Graph::new(
                                    th,
                                    cfg,
                                    (disks_width, half_height),
                                    "free",
                                    &disk.io_read,
                                    io_style,
                                ));
                                graphs.write = Some(Graph::new(
                                    th,
                                    cfg,
                                    (disks_width, m.disks_io_h - half_height),
                                    "used",
                                    &disk.io_write,
                                    GraphStyle {
                                        invert: true,
                                        ..io_style
                                    },
                                ));
                            }
                        }
                        m.io_graphs.insert(name.clone(), graphs);
                    }
                }

                // btop's loop counts with an i it never increases: every disk gets its meters
                for name in mem.disks.keys() {
                    if height - 2 < 0 {
                        break;
                    }
                    m.disk_meters_used
                        .insert(name.clone(), Meter::new(m.disk_meter, "used", false));
                    if (height - 1) >= 0 && mem.disks.len() * 3 <= (height - 1) as usize {
                        m.disk_meters_free
                            .insert(name.clone(), Meter::new(m.disk_meter, "free", false));
                    }
                }

                out += &format!(
                    "{}{}{}{}{}{}i{}o{}{}{}",
                    mv::to(y, x + width - 6),
                    fx::UB,
                    th.c("mem_box"),
                    symbols::TITLE_LEFT,
                    if io_mode { fx::B } else { "" },
                    th.c("hi_fg"),
                    th.c("title"),
                    fx::UB,
                    th.c("mem_box"),
                    symbols::TITLE_RIGHT
                );
                self.mouse_mappings
                    .insert("i".into(), MouseLoc::new(y, x + width - 5, 1, 2));
            }
        }

        //? Mem and swap
        let mut cx = 1;
        let mut cy = 1;
        let divider = if graph_height > 0 {
            format!(
                "{}{}{}{}{}{}{}{}{}",
                mv::l(2),
                th.c("mem_box"),
                symbols::DIV_LEFT,
                th.c("div_line"),
                repeat(symbols::H_LINE, i64::from(mem_width - 1)),
                if show_disks { "" } else { th.c("mem_box") },
                symbols::DIV_RIGHT,
                mv::l(mem_width - 1),
                th.c("main_fg")
            )
        } else {
            String::new()
        };
        let up = if graph_height >= 2 {
            mv::l(mem_width - 2) + &mv::u(graph_height - 1)
        } else {
            String::new()
        };
        let big_mem = mem_width > 21;

        out += &format!(
            "{}{}{}Total:{}{}{}",
            mv::to(y + 1, x + 2),
            th.c("title"),
            fx::B,
            rjust(&humanize(total_mem, false), (mem_width - 9) as usize),
            fx::UB,
            th.c("main_fg")
        );
        let swap_names = SWAP_NAMES
            .iter()
            .filter(|_| show_swap && has_swap && !swap_disk);
        for &name in MEM_NAMES.iter().chain(swap_names) {
            if cy > height - 4 {
                break;
            }
            let mut title = String::new();
            if name == "swap_used" {
                if cy > height - 5 {
                    break;
                }
                if height - cy > 6 {
                    if graph_height > 0 {
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        out += &divider;
                    }
                    cy += 1;
                }
                out += &format!(
                    "{}{}{}Swap:{}{}{}",
                    mv::to(y + 1 + cy, x + 1 + cx),
                    th.c("title"),
                    fx::B,
                    rjust(
                        &humanize(mem.stats["swap_total"], false),
                        (mem_width - 8) as usize
                    ),
                    th.c("main_fg"),
                    fx::UB
                );
                cy += 1;
                title = "Used".into();
            } else if name == "swap_free" {
                title = "Free".into();
            }

            if title.is_empty() {
                title = capitalize(name);
            }
            let humanized = humanize(mem.stats[name], false);
            let offset = 0.max(if divider.is_empty() {
                9 - humanized.len() as i32
            } else {
                0
            });
            let percent = &mem.percent[name];
            let graphics: &str = if use_graphs && let Some(g) = m.mem_graphs.get_mut(name) {
                g.update(th, percent, m.redraw || data_same)
            } else if let Some(meter) = m.mem_meters.get_mut(name) {
                meter.draw(th, percent.back().copied().unwrap_or(0) as i32)
            } else {
                ""
            };
            if m.mem_size > 2 {
                let t: String = title.chars().take(if big_mem { 10 } else { 5 }).collect();
                out += &mv::to(y + 1 + cy, x + 1 + cx);
                out += &divider;
                out += &t;
                out += ":";
                out += &mv::to(y + 1 + cy, x + cx + mem_width - 2 - humanized.len() as i32);
                if divider.is_empty() {
                    out += &mv::l(offset);
                    out += &repeat(" ", i64::from(offset));
                    out += &humanized;
                } else {
                    out += &trans(&humanized);
                }
                out += &mv::to(y + 2 + cy, x + cx + if graph_height >= 2 { 0 } else { 1 });
                out += graphics;
                out += &up;
                out += &rjust(&format!("{}%", percent.back().copied().unwrap_or(0)), 4);
                cy += if graph_height == 0 {
                    2
                } else {
                    graph_height + 1
                };
            } else {
                out += &mv::to(y + 1 + cy, x + 1 + cx);
                out += &ljust(&title, if m.mem_size > 1 { 5 } else { 1 });
                if graph_height < 2 {
                    out += " ";
                }
                out += graphics;
                out += th.c("title");
                out += &rjust(&humanized, if m.mem_size > 1 { 9 } else { 7 });
                cy += if graph_height == 0 { 1 } else { graph_height };
            }
        }
        if graph_height > 0 && cy < height - 2 {
            out += &mv::to(y + 1 + cy, x + 1 + cx);
            out += &divider;
        }

        //? Disks
        if show_disks {
            let disks = &mem.disks;
            cx = mem_width;
            cy = 0;
            let big_disk = disks_width >= 25;
            let divider = format!(
                "{}{}{}{}{}{}{}{}",
                mv::l(1),
                th.c("div_line"),
                symbols::DIV_LEFT,
                repeat(symbols::H_LINE, i64::from(disks_width)),
                th.c("mem_box"),
                fx::UB,
                symbols::DIV_RIGHT,
                mv::l(disks_width)
            );
            let hu_div = format!("{}{}{}", th.c("div_line"), symbols::H_LINE, th.c("main_fg"));
            let centered = |text_len: usize| {
                x + 1 + cx + round_i(f64::from(disks_width) / 2.0)
                    - round_i(text_len as f64 / 2.0)
                    - 1
            };
            let io_label = if big_disk {
                " IO% ".to_string()
            } else {
                " IO   ".to_string() + &mv::l(2)
            };
            let last = |d: &VecDeque<i64>| d.back().copied().unwrap_or(0);
            if io_mode {
                for mount in &mem.disks_order {
                    let Some(disk) = disks.get(mount) else {
                        continue;
                    };
                    if cy > height - 3 {
                        break;
                    }
                    if disk.io_read.is_empty() {
                        continue;
                    }
                    let total = humanize(disk.total as u64, !big_disk);
                    out += &mv::to(y + 1 + cy, x + 1 + cx);
                    out += &divider;
                    out += th.c("title");
                    out += fx::B;
                    out += &uresize(&disk.name, (disks_width - 8).max(0) as usize);
                    out += &mv::to(y + 1 + cy, x + cx + disks_width - total.len() as i32);
                    out += &trans(&total);
                    out += fx::UB;
                    if big_disk {
                        let used_percent = disk.used_percent.to_string();
                        out += &mv::to(y + 1 + cy, centered(used_percent.len()));
                        out += &hu_div;
                        out += &used_percent;
                        out += "%";
                        out += &hu_div;
                    }
                    let mut graphs = m.io_graphs.get_mut(mount);
                    if let Some(activity) = graphs.as_deref_mut().and_then(|g| g.activity.as_mut())
                    {
                        out += &mv::to(y + 2 + cy, x + 1 + cx);
                        cy += 1;
                        out += &io_label;
                        out += th.c("inactive_fg");
                        out += &repeat(graph_bg, i64::from(disks_width - 6));
                        out += &mv::l(disks_width - 6);
                        out += activity.update(th, &disk.io_activity, m.redraw || data_same);
                        out += th.c("main_fg");
                    }
                    cy += 1;
                    if cy > height - 3 {
                        break;
                    }
                    let Some(graphs) = graphs else {
                        continue;
                    };
                    let redraw = m.redraw;
                    if io_graph_combined {
                        let Some(graph) = &mut graphs.combined else {
                            continue;
                        };
                        let comb_val = last(&disk.io_read) + last(&disk.io_write);
                        let humanized = format!(
                            "{}{}{}",
                            if last(&disk.io_write) > 0 { "▼" } else { "" },
                            if last(&disk.io_read) > 0 { "▲" } else { "" },
                            if comb_val > 0 {
                                mv::r(1) + &humanize(comb_val as u64, true)
                            } else {
                                "RW".into()
                            }
                        );
                        if m.disks_io_h == 1 {
                            out += &mv::to(y + 1 + cy, x + 1 + cx);
                            out += "     ";
                        }
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        out += graph.update(th, &VecDeque::from([comb_val]), redraw || data_same);
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        out += th.c("main_fg");
                        out += &humanized;
                        cy += m.disks_io_h;
                    } else {
                        let (Some(read), Some(write)) = (&mut graphs.read, &mut graphs.write)
                        else {
                            continue;
                        };
                        let (r, w) = (last(&disk.io_read), last(&disk.io_write));
                        let human_read = if r > 0 {
                            "▲".to_string() + &humanize(r as u64, true)
                        } else {
                            "R".into()
                        };
                        let human_write = if w > 0 {
                            "▼".to_string() + &humanize(w as u64, true)
                        } else {
                            "W".into()
                        };
                        if m.disks_io_h <= 3 {
                            out += &mv::to(y + 1 + cy, x + 1 + cx);
                            out += "     ";
                            out += &mv::to(y + cy + m.disks_io_h, x + 1 + cx);
                            out += "     ";
                        }
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        out += read.update(th, &disk.io_read, redraw || data_same);
                        out += &mv::l(disks_width);
                        out += &mv::d(1);
                        out += write.update(th, &disk.io_write, redraw || data_same);
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        out += &human_read;
                        out += &mv::to(y + cy + m.disks_io_h, x + 1 + cx);
                        out += &human_write;
                        cy += m.disks_io_h;
                    }
                }
            } else {
                for mount in &mem.disks_order {
                    let Some(disk) = disks.get(mount) else {
                        continue;
                    };
                    if cy > height - 3 {
                        break;
                    }
                    if disk.name.is_empty() || !m.disk_meters_used.contains_key(mount) {
                        continue;
                    }
                    let comb_val = if disk.io_read.is_empty() {
                        0
                    } else {
                        last(&disk.io_read) + last(&disk.io_write)
                    };
                    let human_io = if comb_val > 0 {
                        format!(
                            "{}{}{}",
                            if last(&disk.io_write) > 0 && big_disk {
                                "▼"
                            } else {
                                ""
                            },
                            if last(&disk.io_read) > 0 && big_disk {
                                "▲"
                            } else {
                                ""
                            },
                            humanize(comb_val as u64, true)
                        )
                    } else {
                        String::new()
                    };
                    let human_total = humanize(disk.total as u64, !big_disk);
                    let human_used = humanize(disk.used as u64, !big_disk);
                    let human_free = humanize(disk.free as u64, !big_disk);

                    out += &mv::to(y + 1 + cy, x + 1 + cx);
                    out += &divider;
                    out += th.c("title");
                    out += fx::B;
                    out += &uresize(&disk.name, (disks_width - 8).max(0) as usize);
                    out += &mv::to(y + 1 + cy, x + cx + disks_width - human_total.len() as i32);
                    out += &trans(&human_total);
                    out += fx::UB;
                    out += th.c("main_fg");
                    if big_disk && !human_io.is_empty() {
                        out += &mv::to(y + 1 + cy, centered(human_io.len()));
                        out += &hu_div;
                        out += &human_io;
                        out += &hu_div;
                    }
                    cy += 1;
                    if cy > height - 3 {
                        break;
                    }
                    if show_io_stat
                        && let Some(activity) =
                            m.io_graphs.get_mut(mount).and_then(|g| g.activity.as_mut())
                    {
                        let level = last(&disk.io_activity).clamp(50, 100) as usize;
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        out += &io_label;
                        out += th.c("inactive_fg");
                        out += &repeat(graph_bg, i64::from(disks_width - 6));
                        out += &th.g("available")[level];
                        out += &mv::l(disks_width - 6);
                        out += activity.update(th, &disk.io_activity, m.redraw || data_same);
                        out += th.c("main_fg");
                        if !big_disk {
                            out += &mv::to(y + 1 + cy, x + cx + 1);
                            out += th.c("main_fg");
                            out += &human_io;
                        }
                        cy += 1;
                        if cy > height - 3 {
                            break;
                        }
                    }

                    out += &mv::to(y + 1 + cy, x + 1 + cx);
                    if big_disk {
                        out += " Used:";
                        out += &rjust(&format!("{}%", disk.used_percent), 4);
                    } else {
                        out += "U";
                    }
                    out += " ";
                    if let Some(meter) = m.disk_meters_used.get_mut(mount) {
                        out += meter.draw(th, disk.used_percent);
                    }
                    out += &rjust(&human_used, if big_disk { 9 } else { 5 });
                    cy += 1;
                    if cy > height - 3 {
                        break;
                    }

                    let ios = if show_io_stat {
                        disk_ios.max(0) as usize
                    } else {
                        0
                    };
                    let room = (height - 1).max(-1);
                    if let Some(meter) = m.disk_meters_free.get_mut(mount)
                        && room >= 0
                        && disks.len() * 3 + ios <= room as usize
                    {
                        out += &mv::to(y + 1 + cy, x + 1 + cx);
                        if big_disk {
                            out += " Free:";
                            out += &rjust(&format!("{}%", disk.free_percent), 4);
                        } else {
                            out += "F";
                        }
                        out += " ";
                        out += meter.draw(th, disk.free_percent);
                        out += &rjust(&human_free, if big_disk { 9 } else { 5 });
                        cy += 1;
                        if disks.len() * 4 + ios <= room as usize {
                            cy += 1;
                        }
                    }
                }
            }
            if cy < height - 2 {
                out += &mv::to(y + 1 + cy, x + 1 + cx);
                out += &divider;
            }
        }

        m.redraw = false;
        out + &th.reset
    }

    /// `Net::draw`
    pub fn net_draw(
        &mut self,
        env: &Env,
        data: &NetCollector,
        force_redraw: bool,
        data_same: bool,
    ) -> String {
        let cfg = env.cfg;
        let th = env.theme;
        let net = data.info();
        let n = &mut self.net;
        if force_redraw {
            n.redraw = true;
        }
        let net_sync = cfg.get_b("net_sync");
        let net_auto = cfg.get_b("net_auto");
        let swap_upload_download = cfg.get_b("swap_upload_download");
        let graph_symbol = if cfg.get_b("tty_mode") {
            "tty"
        } else {
            cfg.get_s("graph_symbol_net")
        };
        let ip_addr = if net.ipv4.is_empty() {
            &net.ipv6
        } else {
            &net.ipv4
        };
        if n.old_ip != *ip_addr {
            n.old_ip.clone_from(ip_addr);
            n.redraw = true;
        }
        let (x, y, width, height) = (n.x, n.y, n.width, n.height);
        let (b_x, b_y, b_width, b_height) = (n.b_x, n.b_y, n.b_width, n.b_height);
        let mut out = String::with_capacity((width * height).max(0) as usize);
        let title_left = format!("{}{}{}", th.c("net_box"), fx::UB, symbols::TITLE_LEFT);
        let title_right = format!("{}{}{}", th.c("net_box"), fx::UB, symbols::TITLE_RIGHT);
        let selected_iface = &data.selected_iface;
        let i_size = selected_iface.len().min(net::MAX_IFNAMSIZ) as i32;
        let down_max = if net_auto {
            data.graph_max[DOWNLOAD] as i64
        } else {
            (i64::from(cfg.get_i("net_download")) << 20) / 8
        };
        let up_max = if net_auto {
            data.graph_max[UPLOAD] as i64
        } else {
            (i64::from(cfg.get_i("net_upload")) << 20) / 8
        };

        //* Redraw elements not needed to be updated every cycle
        if n.redraw {
            out.clone_from(&n.box_);
            //? Graphs
            n.graphs = [None, None];
            if net.bandwidth[DOWNLOAD].is_empty() || net.bandwidth[UPLOAD].is_empty() {
                return out + &th.reset;
            }
            let graph_width = width - n.b_width - 2;
            let style = GraphStyle {
                symbol: graph_symbol,
                no_zero: true,
                ..Default::default()
            };
            n.graphs[DOWNLOAD] = Some(Graph::new(
                th,
                cfg,
                (graph_width, n.u_graph_height),
                "download",
                &net.bandwidth[DOWNLOAD],
                GraphStyle {
                    invert: swap_upload_download,
                    max_value: down_max,
                    ..style
                },
            ));
            n.graphs[UPLOAD] = Some(Graph::new(
                th,
                cfg,
                (graph_width, n.d_graph_height),
                "upload",
                &net.bandwidth[UPLOAD],
                GraphStyle {
                    invert: !swap_upload_download,
                    max_value: up_max,
                    ..style
                },
            ));

            //? Interface selector and buttons
            let offsets = net.stat[DOWNLOAD]
                .offset
                .wrapping_add(net.stat[UPLOAD].offset);
            out += &format!(
                "{}{title_left}{}{}{}b {}{}{} n{}{title_right}",
                mv::to(y, x + width - i_size - 9),
                fx::B,
                th.c("hi_fg"),
                symbols::LEFT,
                th.c("title"),
                uresize(selected_iface, net::MAX_IFNAMSIZ),
                th.c("hi_fg"),
                symbols::RIGHT,
            );
            out += &format!(
                "{}{title_left}{}{}z{}ero{title_right}",
                mv::to(y, x + width - i_size - 15),
                th.c("hi_fg"),
                if offsets > 0 { fx::B } else { "" },
                th.c("title"),
            );
            let mut button = |name: &str, col: i32, width: i32| {
                self.mouse_mappings
                    .insert(name.into(), MouseLoc::new(y, col, 1, width));
            };
            button("b", x + width - i_size - 8, 3);
            button("n", x + width - 6, 3);
            button("z", x + width - i_size - 14, 4);
            if width - i_size - 20 > 6 {
                out += &format!(
                    "{}{title_left}{}{}a{}uto{title_right}",
                    mv::to(y, x + width - i_size - 21),
                    th.c("hi_fg"),
                    if net_auto { fx::B } else { "" },
                    th.c("title"),
                );
                button("a", x + width - i_size - 20, 4);
            }
            if width - i_size - 20 > 13 {
                out += &format!(
                    "{}{title_left}{}{}s{}y{}nc{title_right}",
                    mv::to(y, x + width - i_size - 27),
                    th.c("title"),
                    if net_sync { fx::B } else { "" },
                    th.c("hi_fg"),
                    th.c("title"),
                );
                button("y", x + width - i_size - 26, 4);
            }
        }

        //? IP or device address
        if !ip_addr.is_empty()
            && width - i_size - 36 > 0
            && (width - i_size - 36) as usize > ip_addr.len()
        {
            out += &format!(
                "{}{title_left}{}{}{ip_addr}{title_right}",
                mv::to(y, x + 8),
                th.c("title"),
                fx::B,
            );
        }

        //? Graphs and stats
        let swap = swap_upload_download;
        for dir in [DOWNLOAD, UPLOAD] {
            let upload = dir == UPLOAD;
            //         |  upload  |  download  |
            // no swap |  bottom  |     top    |
            //  swap   |    top   |   bottom   |
            let top_graph = upload == swap;
            if top_graph {
                out += &mv::to(y + 1, x + 1);
            } else {
                out += &mv::to(
                    y + n.u_graph_height + 1 + ((height * i32::from(swap)) % 2),
                    x + 1,
                );
            }
            if let Some(graph) = &mut n.graphs[dir] {
                out += graph.update(
                    th,
                    &net.bandwidth[dir],
                    n.redraw || data_same || !net.connected,
                );
            }
            let stat = &net.stat[dir];
            let human = |value: u64, how: Humanize| floating_humanizer(cfg, value, how);
            let per_second = Humanize {
                per_second: true,
                ..Default::default()
            };
            let bits = Humanize {
                bit: true,
                ..per_second
            };
            out += &mv::to(y + 1 + i32::from(upload != swap) * (height - 3), x + 1);
            out += fx::UB;
            out += th.c("graph_text");
            out += &human(
                (if upload { up_max } else { down_max }) as u64,
                Humanize {
                    shorten: true,
                    ..Default::default()
                },
            );
            let speed = human(stat.speed, per_second);
            let speed_bits = if b_width >= 20 {
                human(stat.speed, bits)
            } else {
                String::new()
            };
            let top = human(stat.top, bits);
            let total = human(stat.total, Humanize::default());
            let symbol = if upload { "▲" } else { "▼" };
            let wide = b_width >= 20;
            let line_y = if top_graph {
                b_y + 1
            } else {
                b_y + b_height - (b_height / 2)
            };
            out += &mv::to(line_y, b_x + 1);
            out += fx::UB;
            out += th.c("main_fg");
            out += symbol;
            out += " ";
            out += &ljust(&speed, 10);
            if wide {
                out += &rjust(&format!("({speed_bits})"), 13);
            }
            if b_height >= 8 {
                out += &mv::to(line_y + 1, b_x + 1);
                out += symbol;
                out += " Top: ";
                out += &rjust(&format!("({top}"), if wide { 17 } else { 9 });
                out += ")";
            }
            if b_height >= 6 {
                out += &mv::to(line_y + 1 + i32::from(b_height >= 8), b_x + 1);
                out += symbol;
                out += " Total: ";
                out += &rjust(&total, if wide { 16 } else { 8 });
            }
        }

        n.redraw = false;
        out + &th.reset
    }

    /// `Draw::calcSizes`
    pub fn calc_sizes(&mut self, env: &Env) {
        let cfg = env.cfg;
        let sh = env.shared;
        let boxes = cfg.get_s("shown_boxes").to_string();
        let cpu_bottom = cfg.get_b("cpu_bottom");
        let mem_below_net = cfg.get_b("mem_below_net");
        let proc_left = cfg.get_b("proc_left");
        let (tw, th_) = (env.term_width, env.term_height);

        self.cpu.box_.clear();
        self.mem.box_.clear();
        self.net.box_.clear();
        self.proc_.box_.clear();
        self.clock.out.clear();
        self.mouse_mappings.clear();

        self.cpu.x = 1;
        self.mem.x = 1;
        self.net.x = 1;
        self.proc_.x = 1;
        self.cpu.y = 1;
        self.mem.y = 1;
        self.net.y = 1;
        self.proc_.y = 1;
        self.cpu.width = 0;
        self.mem.width = 0;
        self.net.width = 0;
        self.proc_.width = 0;
        self.cpu.height = 0;
        self.mem.height = 0;
        self.net.height = 0;
        self.proc_.height = 0;
        self.cpu.redraw = true;
        self.mem.redraw = true;
        self.net.redraw = true;
        self.proc_.redraw = true;

        self.cpu.shown = boxes.contains("cpu");
        if GPU_SUPPORT {
            let g = &mut self.gpu;
            g.box_.clear();
            g.width = 0;
            g.shown_panels.clear();
            if sh.gpu_count > 0 {
                for current in boxes.split_whitespace() {
                    if current.starts_with("gpu") {
                        let last = current.as_bytes()[current.len() - 1];
                        let panel = last as i32 - b'0' as i32;
                        // btop takes any number, and reads past the end of the heights for one that is not there
                        if sh.gpu_b_height_offsets.get(panel as usize).is_some() {
                            g.shown_panels.push(panel);
                        }
                    }
                }
            }
            g.shown = g.shown_panels.len() as i32;

            // Calculate the minimum possible GPU height, store in total_height
            // The actual total_height value will of course be overwritten later
            g.total_height = 0;
            for i in 0..g.shown as usize {
                g.total_height += 4 + sh.gpu_b_height_offsets[g.shown_panels[i] as usize];
            }
        }
        self.mem.shown = boxes.contains("mem");
        self.net.shown = boxes.contains("net");
        self.proc_.shown = boxes.contains("proc");
        let (mem_shown, net_shown, proc_shown) = (self.mem.shown, self.net.shown, self.proc_.shown);

        //* Calculate and draw cpu box outlines
        if self.cpu.shown {
            let c = &mut self.cpu;
            // inline GPU information
            let gpus_extra_height = if !GPU_SUPPORT {
                0
            } else if cfg.get_s("show_gpu_info") == "On" {
                sh.gpu_count
            } else if cfg.get_s("show_gpu_info") == "Auto" {
                sh.gpu_count - self.gpu.shown
            } else {
                0
            };
            let show_temp = (cfg.get_b("check_temp") && sh.got_sensors) as i32;
            c.width = round_i(tw as f64 * cpu::WIDTH_P as f64 / 100.0);
            if GPU_SUPPORT {
                if self.gpu.shown != 0 && !(mem_shown || net_shown || proc_shown) {
                    c.height = th_ - self.gpu.total_height - gpus_extra_height;
                } else {
                    let pct = if trim(&boxes, " ") == "cpu" {
                        100
                    } else {
                        cpu::HEIGHT_P / (self.gpu.shown + 1) + (self.gpu.shown != 0) as i32 * 5
                    };
                    c.height = 8.max(ceil_i(th_ as f64 * pct as f64 / 100.0));
                }
                if c.height <= th_ - gpus_extra_height {
                    c.height += gpus_extra_height;
                }
            } else {
                let pct = if trim(&boxes, " ") == "cpu" {
                    100
                } else {
                    cpu::HEIGHT_P
                };
                c.height = 8.max(ceil_i(th_ as f64 * pct as f64 / 100.0));
            }
            c.x = 1;
            c.y = if cpu_bottom { th_ - c.height + 1 } else { 1 };

            c.b_columns = if GPU_SUPPORT {
                2.max(ceil_i(
                    (sh.core_count + 1) as f64 / (c.height - gpus_extra_height - 5) as f64,
                ))
            } else {
                1.max(ceil_i((sh.core_count + 1) as f64 / (c.height - 5) as f64))
            };
            if c.b_columns * (21 + 12 * show_temp) < c.width - (c.width / 3) {
                c.b_column_size = 2;
                c.b_width = 29.max((21 + 12 * show_temp) * c.b_columns - (c.b_columns - 1));
            } else if c.b_columns * (15 + 6 * show_temp) < c.width - (c.width / 3) {
                c.b_column_size = 1;
                c.b_width = (15 + 6 * show_temp) * c.b_columns - (c.b_columns - 1);
            } else if c.b_columns * (8 + 6 * show_temp) < c.width - (c.width / 3) {
                c.b_column_size = 0;
            } else {
                c.b_columns = (c.width - c.width / 3) / (8 + 6 * show_temp);
                c.b_column_size = 0;
            }

            if c.b_column_size == 0 {
                c.b_width = (8 + 6 * show_temp) * c.b_columns + 1;
            }
            c.b_height = (c.height - 2)
                .min(ceil_i(sh.core_count as f64 / c.b_columns as f64) + 4 + gpus_extra_height);

            c.b_x = c.x + c.width - c.b_width - 1;
            c.b_y = c.y + ceil_i((c.height - 2) as f64 / 2.0) - ceil_i(c.b_height as f64 / 2.0) + 1;

            let (x, y, width, height) = (c.x, c.y, c.width, c.height);
            let (b_x, b_y, b_width, b_height) = (c.b_x, c.b_y, c.b_width, c.b_height);
            let mut bx = create_box(
                env,
                x,
                y,
                width,
                height,
                env.theme.c("cpu_box"),
                true,
                if cpu_bottom { "" } else { "cpu" },
                if cpu_bottom { "cpu" } else { "" },
                1,
            );

            let custom = cfg.get_s("custom_cpu_name");
            let freq_range = cfg!(target_os = "linux") && cfg.get_s("freq_mode") == "range";
            let cpu_title = uresize(
                if custom.is_empty() {
                    &sh.cpu_name
                } else {
                    custom
                },
                (b_width
                    - if cfg.get_b("show_cpu_freq") && sh.has_cpu_hz {
                        if freq_range { 24 } else { 14 }
                    } else {
                        5
                    })
                .max(0) as usize,
            );
            bx += &create_box(
                env, b_x, b_y, b_width, b_height, "", false, &cpu_title, "", 0,
            );
            // the golden frames in the tests are btop's
            if !cfg!(test) && !looks_like_btop() {
                let (label, place) = version_label(env, (x, y), (width, height));
                bx += &label;
                self.mouse_mappings.insert("about".into(), place);
            }
            self.cpu.box_ = bx;
        }

        //* Calculate and draw gpu box outlines
        if GPU_SUPPORT && self.gpu.shown != 0 {
            let shown = self.gpu.shown as usize;
            let cpu_shown = self.cpu.shown;
            let cpu_height = self.cpu.height;
            let g = &mut self.gpu;
            g.x_vec.resize(shown, 0);
            g.y_vec.resize(shown, 0);
            g.b_x_vec.resize(shown, 0);
            g.b_y_vec.resize(shown, 0);
            g.b_height_vec.resize(shown, 0);
            g.box_.resize(shown, String::new());
            g.redraw.resize(shown, true);
            g.graphs.resize_with(shown, GpuGraphs::default);
            g.total_height = 0;
            for i in 0..shown {
                g.redraw[i] = true;
                let mut height;
                g.width = tw;
                if cpu_shown {
                    if !(mem_shown || net_shown || proc_shown) {
                        height = gpu::MIN_HEIGHT;
                    } else {
                        height = cpu_height;
                    }
                } else if !(mem_shown || net_shown || proc_shown) {
                    let left = g.shown - i as i32;
                    height = (th_ - g.total_height) / left
                        + (i == 0) as i32 * ((th_ - g.total_height) % left);
                } else {
                    height = gpu::MIN_HEIGHT.max(ceil_i(
                        th_ as f64 * gpu::HEIGHT_P as f64 / g.shown as f64 / 100.0,
                    ));
                }

                let panel = g.shown_panels[i];
                g.b_height_vec[i] = sh.gpu_b_height_offsets[panel as usize] + 2;
                height += (height + cpu_height == th_ - 1) as i32;
                height = height.max(g.b_height_vec[i] + 2);
                g.x_vec[i] = 1;
                g.y_vec[i] =
                    1 + g.total_height + (!cpu_bottom) as i32 * cpu_shown as i32 * cpu_height;
                let width = g.width;
                let mut bx = create_box(
                    env,
                    g.x_vec[i],
                    g.y_vec[i],
                    width,
                    height,
                    env.theme.c("cpu_box"),
                    true,
                    &format!("gpu{}", (panel as u8 + b'0') as char),
                    "",
                    (panel + 5) % 10,
                );
                g.b_width = (width / 2).clamp(gpu::MIN_WIDTH, 65);
                g.total_height += height;

                //? Main statistics box
                g.b_x_vec[i] = g.x_vec[i] + width - g.b_width - 1;
                g.b_y_vec[i] =
                    g.y_vec[i] + ceil_i((height - 2 - g.b_height_vec[i]) as f64 / 2.0) + 1;

                let mut name = cfg
                    .get_s(&format!("custom_gpu_name{}", (panel as u8 + b'0') as char))
                    .to_string();
                if name.is_empty() {
                    name = sh.gpu_names[panel as usize].clone();
                }
                let cut = ((g.b_width - 5).max(0) as usize).min(name.len());
                let title = String::from_utf8_lossy(&name.as_bytes()[..cut]).into_owned();
                bx += &create_box(
                    env,
                    g.b_x_vec[i],
                    g.b_y_vec[i],
                    g.b_width,
                    g.b_height_vec[i],
                    "",
                    false,
                    &title,
                    "",
                    0,
                );
                g.box_[i] = bx;
                g.b_height_vec[i] = height - 2;
            }
        }

        let cpu_height = self.cpu.height;
        let gpu_total_height = if GPU_SUPPORT {
            self.gpu.total_height
        } else {
            0
        };

        //* Calculate and draw mem box outlines
        if self.mem.shown {
            let m = &mut self.mem;
            let show_disks = cfg.get_b("show_disks");
            let swap_disk = cfg.get_b("swap_disk");
            let mem_graphs = cfg.get_b("mem_graphs");

            m.width =
                round_i(tw as f64 * (if proc_shown { mem::WIDTH_P } else { 100 }) as f64 / 100.0);
            if GPU_SUPPORT {
                let pct = 100
                    - net::HEIGHT_P * net_shown as i32 * 4
                        / ((self.gpu.shown != 0 && self.cpu.shown) as i32 + 4);
                m.height = floor_i(th_ as f64 * pct as f64 / 100.0) - cpu_height - gpu_total_height;
            } else {
                let pct =
                    100 - cpu::HEIGHT_P * self.cpu.shown as i32 - net::HEIGHT_P * net_shown as i32;
                m.height = floor_i(th_ as f64 * pct as f64 / 100.0);
            }
            m.x = if proc_left && proc_shown {
                tw - m.width + 1
            } else {
                1
            };
            if mem_below_net && net_shown {
                m.y = th_ - m.height + 1 - if cpu_bottom { cpu_height } else { 0 };
            } else {
                m.y = (if cpu_bottom { 1 } else { cpu_height + 1 }) + gpu_total_height;
            }

            if show_disks {
                m.mem_width = ceil_i((m.width - 3) as f64 / 2.0);
                m.mem_width += m.mem_width % 2;
                m.disks_width = m.width - m.mem_width - 2;
                m.divider = m.x + m.mem_width;
            } else {
                m.mem_width = m.width - 1;
            }

            let has_swap = sh.has_swap;
            m.item_height = if has_swap && !swap_disk { 6 } else { 4 };
            if m.height - (if has_swap && !swap_disk { 3 } else { 2 }) > 2 * m.item_height {
                m.mem_size = 3;
            } else if m.mem_width > 25 {
                m.mem_size = 2;
            } else {
                m.mem_size = 1;
            }

            m.mem_meter = 0.max(m.mem_width - if m.mem_size > 2 { 7 } else { 17 });
            if m.mem_size == 1 {
                m.mem_meter += 6;
            }

            if mem_graphs {
                m.graph_height = 1.max(round_i(
                    ((m.height - if has_swap && !swap_disk { 2 } else { 1 })
                        - (if m.mem_size == 3 { 2 } else { 1 }) * m.item_height)
                        as f64
                        / m.item_height as f64,
                ));
                if m.graph_height > 1 {
                    m.mem_meter += 6;
                }
            } else {
                m.graph_height = 0;
            }

            if show_disks {
                m.disk_meter = (-14).max(m.width - m.mem_width - 23);
                if m.disks_width < 25 {
                    m.disk_meter += 14;
                }
            }

            let (x, y, width, height) = (m.x, m.y, m.width, m.height);
            let th = env.theme;
            let mut bx = create_box(
                env,
                x,
                y,
                width,
                height,
                th.c("mem_box"),
                true,
                "mem",
                "",
                2,
            );
            bx += &format!(
                "{}{}{}{}{}d{}isks{}{}{}",
                mv::to(
                    y,
                    if show_disks {
                        m.divider + 2
                    } else {
                        x + width - 9
                    }
                ),
                th.c("mem_box"),
                symbols::TITLE_LEFT,
                if show_disks { fx::B } else { "" },
                th.c("hi_fg"),
                th.c("title"),
                fx::UB,
                th.c("mem_box"),
                symbols::TITLE_RIGHT
            );
            let col = if show_disks {
                m.divider + 3
            } else {
                x + width - 8
            };
            self.mouse_mappings
                .insert("d".into(), MouseLoc::new(y, col, 1, 5));
            if show_disks {
                bx += &format!(
                    "{}{}{}{}{}",
                    mv::to(y, m.divider),
                    symbols::DIV_UP,
                    mv::to(y + height - 1, m.divider),
                    symbols::DIV_DOWN,
                    th.c("div_line")
                );
                for i in 1..(height - 1) {
                    bx += &mv::to(y + i, m.divider);
                    bx += symbols::V_LINE;
                }
            }
            m.box_ = bx;
        }

        let mem_height = self.mem.height;
        let mem_width = self.mem.width;

        //* Calculate and draw net box outlines
        if self.net.shown {
            let n = &mut self.net;
            n.width =
                round_i(tw as f64 * (if proc_shown { net::WIDTH_P } else { 100 }) as f64 / 100.0);
            n.height = th_ - cpu_height - gpu_total_height - mem_height;
            n.x = if proc_left && proc_shown {
                tw - n.width + 1
            } else {
                1
            };
            if mem_below_net && mem_shown {
                n.y = (if cpu_bottom { 1 } else { cpu_height + 1 }) + gpu_total_height;
            } else {
                n.y = th_ - n.height + 1 - if cpu_bottom { cpu_height } else { 0 };
            }

            n.b_width = if n.width > 45 { 27 } else { 19 };
            n.b_height = if n.height > 10 { 9 } else { n.height - 2 };
            n.b_x = n.x + n.width - n.b_width - 1;
            n.b_y = n.y + ((n.height - 2) / 2) - n.b_height / 2 + 1;
            n.d_graph_height = round_i((n.height - 2) as f64 / 2.0);
            n.u_graph_height = n.height - 2 - n.d_graph_height;

            let mut bx = create_box(
                env,
                n.x,
                n.y,
                n.width,
                n.height,
                env.theme.c("net_box"),
                true,
                "net",
                "",
                3,
            );
            let swap_up_down = cfg.get_b("swap_upload_download");
            let (t1, t2) = if swap_up_down {
                ("upload", "download")
            } else {
                ("download", "upload")
            };
            bx += &create_box(
                env, n.b_x, n.b_y, n.b_width, n.b_height, "", false, t1, t2, 0,
            );
            n.box_ = bx;
        }

        let net_width = self.net.width;

        //* Calculate and draw proc box outlines
        if self.proc_.shown {
            let p = &mut self.proc_;
            p.width = tw
                - if mem_shown {
                    mem_width
                } else if net_shown {
                    net_width
                } else {
                    0
                };
            p.height = th_ - cpu_height - gpu_total_height;
            p.x = if proc_left { 1 } else { tw - p.width + 1 };
            p.y = (if cpu_bottom && self.cpu.shown {
                1
            } else {
                cpu_height + 1
            }) + gpu_total_height;
            p.select_max = p.height - 3;
            p.box_ = create_box(
                env,
                p.x,
                p.y,
                p.width,
                p.height,
                env.theme.c("proc_box"),
                true,
                "proc",
                "",
                4,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::theme::Theme;

    #[test]
    fn the_version_stands_on_the_edge_without_buttons() {
        let mut cfg = Config::new();
        let mut theme = Theme::new();
        theme.update_themes();
        theme.set_theme(&cfg);
        let shared = Shared::m4_pro();
        for (cpu_bottom, row, [left, right]) in [(false, 12, ["┘", "└"]), (true, 3, ["┐", "┌"])]
        {
            cfg.set_b("cpu_bottom", cpu_bottom);
            let env = Env {
                cfg: &cfg,
                theme: &theme,
                shared: &shared,
                term_width: 80,
                term_height: 24,
            };
            let (label, place_of_it) = version_label(&env, (1, 3), (80, 10));
            let text = concat!("rtop v", env!("CARGO_PKG_VERSION"));
            // the closing sign, one line character and the corner end the row
            let start = mv::to(row, 80 - 1 - text.len() as i32 - 2);
            assert!(label.starts_with(&start), "{label:?}");
            // a click counts on the text alone
            let length = text.len() as i32;
            assert_eq!(place_of_it, MouseLoc::new(row, 80 - 2 - length, 1, length));
            let place = |part: &str| label.find(part).unwrap();
            assert!(place(left) < place(text) && place(text) < place(right));
        }
    }

    #[test]
    fn the_version_has_the_chosen_color_and_style() {
        let mut cfg = Config::new();
        let mut theme = Theme::new();
        theme.update_themes();
        theme.set_theme(&cfg);
        let shared = Shared::m4_pro();
        let title = theme.c("title").to_string();
        let orange = "\x1b[38;2;247;147;30m";
        for (color, style, tty, before) in [
            ("orange", "bold", false, format!("{}{orange}", fx::B)),
            (
                "orange",
                "none",
                false,
                format!("{}{orange}", symbols::TITLE_LEFT_DOWN),
            ),
            ("theme", "italic", false, format!("{}{title}", fx::I)),
            (
                "#010203",
                "bold italic",
                false,
                format!("{}{}\x1b[38;2;1;2;3m", fx::B, fx::I),
            ),
            ("orange", "bold", true, format!("{}\x1b[33m", fx::B)),
            ("#010203", "bold", true, format!("{}{title}", fx::B)),
        ] {
            cfg.set_s("version_color", color);
            cfg.set_s("version_style", style);
            cfg.set_b("tty_mode", tty);
            let env = Env {
                cfg: &cfg,
                theme: &theme,
                shared: &shared,
                term_width: 80,
                term_height: 24,
            };
            let (label, _) = version_label(&env, (1, 3), (80, 10));
            assert!(
                label.contains(&format!("{before}rtop v")),
                "{color} {style}: {label:?}"
            );
        }
    }

    #[test]
    fn the_banner_says_rtop_and_its_version() {
        let cfg = Config::new();
        let mut theme = Theme::new();
        theme.update_themes();
        theme.set_theme(&cfg);
        let shared = Shared::m4_pro();
        let env = Env {
            cfg: &cfg,
            theme: &theme,
            shared: &shared,
            term_width: 120,
            term_height: 40,
        };
        let banner = banner_gen(&mut Banner::default(), &env, 5, 0, true, false);
        // 12 columns wide, in the middle of 120, on the last three of six rows
        let start = mv::to(5, 54) + &mv::d(3);
        assert!(banner.starts_with(&start), "{banner:?}");
        assert!(LOGO.iter().all(|(_, line)| banner.contains(line)));
        assert!(banner.contains(&format!("v{}", env!("CARGO_PKG_VERSION"))));
        assert!(!banner.contains(crate::config::VERSION));
    }

    /// A box rectangle: (x, y, width, height)
    type Rect = (i32, i32, i32, i32);

    struct Sizes {
        cpu: Rect,
        cpu_b: Rect,
        gpu0: Option<(Rect, Rect)>,
        mem: Rect,
        net: Rect,
        net_b: Rect,
        proc_: Rect,
    }

    fn sizes(boxes: &str, w: i32, h: i32) -> Sizes {
        let mut cfg = Config::new();
        cfg.set_s("shown_boxes", boxes);
        let mut theme = Theme::new();
        theme.update_themes();
        theme.set_theme(&cfg);
        let shared = Shared::m4_pro();
        let env = Env {
            cfg: &cfg,
            theme: &theme,
            shared: &shared,
            term_width: w,
            term_height: h,
        };
        let mut d = Draw::new();
        d.calc_sizes(&env);
        let g = &d.gpu;
        Sizes {
            cpu: (d.cpu.x, d.cpu.y, d.cpu.width, d.cpu.height),
            cpu_b: (d.cpu.b_x, d.cpu.b_y, d.cpu.b_width, d.cpu.b_height),
            gpu0: if g.shown > 0 {
                Some((
                    (g.x_vec[0], g.y_vec[0], g.width, g.b_height_vec[0] + 2),
                    (g.b_x_vec[0], g.b_y_vec[0], g.b_width, GPU_B_HEIGHT),
                ))
            } else {
                None
            },
            mem: (d.mem.x, d.mem.y, d.mem.width, d.mem.height),
            net: (d.net.x, d.net.y, d.net.width, d.net.height),
            net_b: (d.net.b_x, d.net.b_y, d.net.b_width, d.net.b_height),
            proc_: (d.proc_.x, d.proc_.y, d.proc_.width, d.proc_.height),
        }
    }

    /// The Apple GPU's inner box: gpu_b_height_offsets (7) + 2
    const GPU_B_HEIGHT: i32 = 9;

    /// Verifier row 10. Default boxes ("cpu mem net proc") on an M4 Pro (14 cores, sensors, one GPU, so btop's
    /// GPU_SUPPORT arithmetic with Gpu::count = 1, Gpu::shown = 0, show_gpu_info = Auto: gpus_extra_height = 1).
    #[test]
    fn calc_sizes_default_boxes() {
        if !GPU_SUPPORT {
            return;
        }
        // 80x24. Cpu: width = round(80*100/100) = 80; height = max(8, ceil(24*32/100 = 7.68)) = 8, +1 extra = 9.
        //   b_columns = max(2, ceil(15/(9-1-5))) = 5; 5*33 = 165 !< 80-26 = 54; 5*21 = 105 !< 54; 5*14 = 70 !< 54;
        //   so b_columns = 54/14 = 3, b_column_size = 0, b_width = 14*3+1 = 43;
        //   b_height = min(9-2, ceil(14/3)+4+1 = 10) = 7; b_x = 1+80-43-1 = 37; b_y = 1+ceil(7/2)-ceil(7/2)+1 = 2.
        // Mem: width = round(80*45/100) = 36; height = floor(24*(100-28*4/4)/100 = 17.28) - 9 = 8; y = 10.
        // Net: width = 36; height = 24-9-8 = 7; y = 24-7+1 = 18; b_width = 19 (36 !> 45); b_height = 7-2 = 5;
        //   b_x = 1+36-19-1 = 17; b_y = 18 + 5/2 - 5/2 + 1 = 19.
        // Proc: width = 80-36 = 44; height = 24-9 = 15; x = 80-44+1 = 37; y = 10.
        let s = sizes("cpu mem net proc", 80, 24);
        assert_eq!(s.cpu, (1, 1, 80, 9));
        assert_eq!(s.cpu_b, (37, 2, 43, 7));
        assert_eq!(s.mem, (1, 10, 36, 8));
        assert_eq!(s.net, (1, 18, 36, 7));
        assert_eq!(s.net_b, (17, 19, 19, 5));
        assert_eq!(s.proc_, (37, 10, 44, 15));
        assert!(s.gpu0.is_none());

        // 120x40. Cpu: height = ceil(40*0.32 = 12.8) = 13, +1 = 14; b_columns = max(2, ceil(15/8)) = 2;
        //   2*33 = 66 < 120-40 = 80 -> b_column_size 2, b_width = max(29, 66-1) = 65;
        //   b_height = min(12, ceil(14/2)+4+1 = 12) = 12; b_x = 1+120-65-1 = 55; b_y = 1+6-6+1 = 2.
        // Mem: width = 54; height = floor(40*0.72 = 28.8) - 14 = 14; y = 15.
        // Net: height = 40-14-14 = 12; y = 29; b_width = 27; b_height = 9; b_x = 1+54-27-1 = 27;
        //   b_y = 29 + 10/2 - 9/2 + 1 = 31.
        // Proc: width = 66; height = 26; x = 55; y = 15.
        let s = sizes("cpu mem net proc", 120, 40);
        assert_eq!(s.cpu, (1, 1, 120, 14));
        assert_eq!(s.cpu_b, (55, 2, 65, 12));
        assert_eq!(s.mem, (1, 15, 54, 14));
        assert_eq!(s.net, (1, 29, 54, 12));
        assert_eq!(s.net_b, (27, 31, 27, 9));
        assert_eq!(s.proc_, (55, 15, 66, 26));

        // 160x50. Cpu: height = ceil(50*0.32 = 16) = 16, +1 = 17; b_columns = max(2, ceil(15/11)) = 2;
        //   b_width = 65; b_height = min(15, 7+4+1 = 12) = 12; b_x = 1+160-65-1 = 95;
        //   b_y = 1 + ceil(15/2 = 7.5) - ceil(12/2) + 1 = 1+8-6+1 = 4.
        // Mem: width = round(72) = 72; height = floor(50*0.72 = 36) - 17 = 19; y = 18.
        // Net: height = 50-17-19 = 14; y = 37; b_width = 27; b_height = 9; b_x = 1+72-27-1 = 45;
        //   b_y = 37 + 12/2 - 9/2 + 1 = 40.
        // Proc: width = 88; height = 33; x = 73; y = 18.
        let s = sizes("cpu mem net proc", 160, 50);
        assert_eq!(s.cpu, (1, 1, 160, 17));
        assert_eq!(s.cpu_b, (95, 4, 65, 12));
        assert_eq!(s.mem, (1, 18, 72, 19));
        assert_eq!(s.net, (1, 37, 72, 14));
        assert_eq!(s.net_b, (45, 40, 27, 9));
        assert_eq!(s.proc_, (73, 18, 88, 33));
    }

    #[test]
    fn a_gpu_box_that_is_not_there_is_left_out() {
        let there = sizes("cpu mem net proc", 125, 49);
        for boxes in [
            "cpu mem net proc gpu1",
            "gpu cpu mem net proc",
            "cpu mem net proc gpux",
        ] {
            let s = sizes(boxes, 125, 49);
            assert!(s.gpu0.is_none());
            assert_eq!((s.mem, s.net, s.proc_), (there.mem, there.net, there.proc_));
        }
    }

    #[test]
    fn a_gpu_box_listed_twice_is_drawn_twice() {
        if !GPU_SUPPORT {
            return;
        }
        let (mut cfg, mut theme, shared) = (Config::new(), Theme::new(), Shared::m4_pro());
        cfg.set_s("shown_boxes", "cpu gpu0 gpu0");
        assert!(cfg.set_boxes("cpu gpu0 gpu0", &shared));
        theme.set_theme(&cfg);
        let env = Env {
            cfg: &cfg,
            theme: &theme,
            shared: &shared,
            term_width: 125,
            term_height: 49,
        };
        let mut d = Draw::new();
        d.calc_sizes(&env);
        let gpu = GpuInfo::new(shared.gpu_supported[0]);
        for index in 0..2 {
            assert!(d.gpu_draw(&env, &gpu, index, true, false).contains("PWR "));
        }
    }

    /// Verifier row 10 for ac.conf ("cpu mem net proc gpu0"): Gpu::shown = 1 = Gpu::count, so gpus_extra_height = 0.
    #[test]
    fn calc_sizes_with_gpu0() {
        if !GPU_SUPPORT {
            return;
        }
        // 125x49. Cpu: height = max(8, ceil(49*(32/2+5)/100 = 10.29)) = 11; b_columns = max(2, ceil(15/6)) = 3;
        //   3*33 = 99 !< 125-41 = 84; 3*21 = 63 < 84 -> b_column_size 1, b_width = 21*3-2 = 61;
        //   b_height = min(9, ceil(14/3)+4 = 9) = 9; b_x = 1+125-61-1 = 64; b_y = 1+ceil(9/2)-ceil(9/2)+1 = 2.
        // Gpu0: height = Cpu::height = 11 (11+11 != 48); y = 1+0+11 = 12; width = 125;
        //   b_width = clamp(62, 41, 65) = 62; b_x = 1+125-62-1 = 63; b_y = 12 + ceil((11-2-9)/2) + 1 = 13.
        //   total_height = 11.
        // Mem: width = round(56.25) = 56; height = floor(49*(100-112/5=22)/100 = 38.22) - 11 - 11 = 16;
        //   y = 11+1+11 = 23.
        // Net: height = 49-11-11-16 = 11; y = 49-11+1 = 39; b_width = 27; b_height = 9; b_x = 1+56-27-1 = 29;
        //   b_y = 39 + 9/2 - 9/2 + 1 = 40.
        // Proc: width = 125-56 = 69; height = 49-11-11 = 27; x = 57; y = 12+11 = 23.
        let s = sizes("cpu mem net proc gpu0", 125, 49);
        assert_eq!(s.cpu, (1, 1, 125, 11));
        assert_eq!(s.cpu_b, (64, 2, 61, 9));
        assert_eq!(s.gpu0, Some(((1, 12, 125, 11), (63, 13, 62, GPU_B_HEIGHT))));
        assert_eq!(s.mem, (1, 23, 56, 16));
        assert_eq!(s.net, (1, 39, 56, 11));
        assert_eq!(s.net_b, (29, 40, 27, 9));
        assert_eq!(s.proc_, (57, 23, 69, 27));

        // 120x40. Cpu: height = max(8, ceil(40*21/100 = 8.4)) = 9; b_columns = max(2, ceil(15/4)) = 4;
        //   4*33 = 132 !< 80; 4*21 = 84 !< 80; 4*14 = 56 < 80 -> b_column_size 0, b_width = 14*4+1 = 57;
        //   b_height = min(7, ceil(14/4)+4 = 8) = 7; b_x = 1+120-57-1 = 63; b_y = 1+4-4+1 = 2.
        // Gpu0: height = Cpu::height = 9 (9+9 != 39), then max(9, b_height 7+2 = 9, + 2 = 11) = 11; y = 1+0+9 = 10;
        //   b_width = clamp(60, 41, 65) = 60; b_x = 1+120-60-1 = 60; b_y = 10 + ceil((11-2-9)/2 = 0) + 1 = 11.
        //   total_height = 11.
        // Mem: width = 54; height = floor(40*0.78 = 31.2) - 9 - 11 = 11; y = 9+1+11 = 21.
        // Net: height = 40-9-11-11 = 9; y = 32; b_width = 27; b_height = 9-2 = 7; b_x = 27; b_y = 32+3-3+1 = 33.
        // Proc: width = 66; height = 40-9-11 = 20; x = 55; y = 10+11 = 21.
        let s = sizes("cpu mem net proc gpu0", 120, 40);
        assert_eq!(s.cpu, (1, 1, 120, 9));
        assert_eq!(s.cpu_b, (63, 2, 57, 7));
        assert_eq!(s.gpu0, Some(((1, 10, 120, 11), (60, 11, 60, GPU_B_HEIGHT))));
        assert_eq!(s.mem, (1, 21, 54, 11));
        assert_eq!(s.net, (1, 32, 54, 9));
        assert_eq!(s.net_b, (27, 33, 27, 7));
        assert_eq!(s.proc_, (55, 21, 66, 20));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod cpu_golden {
    //! Every row of tests/golden/cpu_draw.tsv is the length and hash of a frame btop v1.4.8's own Cpu::draw or Gpu::draw printed.
    //! This makes the same machines from the same random numbers as tools/golden/cpu_draw_probe.cpp.
    use super::*;
    use crate::shared::GpuInfoSupported;

    pub(super) struct Random(pub(super) u32);

    impl Random {
        pub(super) fn below(&mut self, below: i32) -> i32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            ((self.0 >> 8) % below as u32) as i32
        }
        pub(super) fn pick(&mut self, list: &[&'static str]) -> &'static str {
            list[self.below(list.len() as i32) as usize]
        }
        fn grow(&mut self, history: &mut VecDeque<i64>, values: i32, top: i32, max: usize) {
            for _ in 0..values {
                let value = if self.below(4) == 0 {
                    if self.below(2) != 0 { top } else { 0 }
                } else {
                    self.below(top + 1)
                };
                history.push_back(i64::from(value));
                if history.len() > max {
                    history.pop_front();
                }
            }
        }
    }

    pub(super) fn hash(text: &str) -> u64 {
        text.bytes().fold(14695981039346656037, |h, c| {
            (h ^ u64::from(c)).wrapping_mul(1099511628211)
        })
    }

    /// The frames of all cases, in the probe's order
    fn frames(mut show: impl FnMut(usize, usize, &str, &str)) {
        let mut r = Random(20261226);
        let (mut cfg, mut theme, mut d) = (Config::new(), Theme::new(), Draw::new());
        theme.update_themes();
        let mut data = CpuCollector::new(&cfg, 20);
        cfg.set_b("show_uptime", false);
        for case in 0..500 {
            for key in [
                "cpu_single_graph",
                "cpu_bottom",
                "cpu_invert_lower",
                "show_cpu_freq",
                "show_battery",
                "show_battery_watts",
                "rounded_corners",
                "proc_left",
                "mem_below_net",
                "truecolor",
                "theme_background",
                "proc_tree",
            ] {
                cfg.set_b(key, r.below(2) != 0);
            }
            for key in ["check_temp", "show_coretemp"] {
                cfg.set_b(key, r.below(4) != 0);
            }
            cfg.set_b("tty_mode", r.below(8) == 0);
            cfg.set_b("lowcolor", !cfg.get_b("truecolor"));
            cfg.set_s("graph_symbol", r.pick(&["braille", "block", "tty"]));
            cfg.set_s(
                "graph_symbol_cpu",
                r.pick(&["default", "default", "braille", "block", "tty"]),
            );
            cfg.set_s(
                "temp_scale",
                r.pick(&["celsius", "celsius", "fahrenheit", "kelvin", "rankine"]),
            );
            cfg.set_s(
                "graph_symbol_gpu",
                r.pick(&["default", "default", "braille", "block", "tty"]),
            );
            cfg.set_s(
                "cpu_graph_upper",
                r.pick(&["Auto", "total", "user", "idle", "gpu-totals", "gpu-average"]),
            );
            cfg.set_s(
                "cpu_graph_lower",
                r.pick(&[
                    "Auto",
                    "Auto",
                    "user",
                    "system",
                    "nonsense",
                    "gpu-totals",
                    "gpu-vram-totals",
                    "gpu-pwr-totals",
                    "gpu-vram-total",
                    "gpu-pwr-total",
                ]),
            );
            cfg.set_s("show_gpu_info", r.pick(&["Auto", "Auto", "On", "Off"]));
            cfg.set_b("gpu_mirror_graph", r.below(2) != 0);
            cfg.set_b("base_10_sizes", r.below(4) == 0);
            cfg.set_s("color_theme", r.pick(&["Default", "Default", "TTY"]));
            cfg.set_i("update_ms", 100 * (1 + r.below(120)));
            cfg.set_i("proc_selected", i32::from(r.below(5) == 0));
            let preset = r.below(3);
            cfg.current_preset = (preset != 0).then_some(preset);

            let gpu_count = r.below(4) as usize;
            let boxes = match gpu_count {
                0 => r.pick(&["cpu mem net proc", "cpu", "cpu proc", "cpu mem"]),
                1 => r.pick(&[
                    "cpu mem net proc gpu0",
                    "cpu gpu0",
                    "cpu mem net proc",
                    "cpu",
                ]),
                _ => r.pick(&[
                    "cpu gpu0",
                    "cpu gpu1",
                    "cpu gpu1 gpu0",
                    "cpu",
                    "cpu proc gpu1",
                ]),
            };
            let mut gpus = GpuData::default();
            for i in 0..gpu_count {
                let apple = r.below(2) != 0;
                let mut flags = [true; 12];
                for flag in &mut flags {
                    *flag = r.below(4) != 0;
                }
                let supported = if apple {
                    GpuInfoSupported::APPLE_SILICON
                } else {
                    GpuInfoSupported {
                        gpu_utilization: flags[0],
                        mem_utilization: flags[1],
                        gpu_clock: flags[2],
                        mem_clock: flags[3],
                        pwr_usage: flags[4],
                        pwr_state: flags[5],
                        temp_info: flags[6],
                        mem_total: flags[7],
                        mem_used: flags[8],
                        pcie_txrx: flags[9],
                        encoder_utilization: flags[10],
                        decoder_utilization: flags[11],
                    }
                };
                gpus.gpus.push(GpuInfo::new(supported));
                gpus.names
                    .push(["Apple M4 Pro GPU", "NVIDIA GeForce RTX 4090", "Radeon"][i].into());
            }
            cfg.set_s("shown_boxes", boxes);
            let (w, h) = [
                (80, 36),
                (90, 40),
                (120, 40),
                (125, 49),
                (160, 50),
                (230, 71),
            ][r.below(6) as usize];
            let cores = [1, 2, 4, 8, 14, 18, 24, 64, 128][r.below(9) as usize];
            let cpu_name = r.pick(&["M4 Pro", "i9-9980HK", "Ryzen Threadripper PRO 3975WX", ""]);
            data.cpu_hz = r.pick(&["", "", "2.4"]).to_string();
            data.got_sensors = r.below(4) != 0;
            data.cpu_temp_only = r.below(5) == 0;
            data.has_battery = r.below(2) != 0;
            let mut shared = Shared {
                core_count: cores,
                cpu_name: cpu_name.to_string(),
                has_cpu_hz: true,
                has_swap: true,
                available_fields: ["Auto", "total", "user", "nice", "system", "idle"]
                    .map(String::from)
                    .to_vec(),
                ..Shared::default()
            };
            shared.update_cpu(&data);
            shared.update_gpus(&gpus);
            theme.set_theme(&cfg);
            let env = Env {
                cfg: &cfg,
                theme: &theme,
                shared: &shared,
                term_width: w,
                term_height: h,
            };
            d.calc_sizes(&env);

            data.cpu = crate::collect::CpuInfo::new(cores as usize);
            data.cpu.temp_max = if r.below(6) == 0 { 0 } else { 95 };
            let max = (d.cpu.width * 2) as usize;
            let first = 1 + r.below(d.cpu.width * 2);
            for step in 0..4 {
                let (redraw, same) = (step == 0, step == 3);
                if !same {
                    let more = if redraw { first } else { 1 };
                    for field in ["total", "user", "nice", "system", "idle"] {
                        r.grow(data.cpu.cpu_percent.get_mut(field).unwrap(), more, 100, max);
                    }
                    for core in &mut data.cpu.core_percent {
                        r.grow(core, more.min(40), 100, 40);
                    }
                    let shown = if data.cpu_temp_only {
                        1
                    } else {
                        cores as usize + 1
                    };
                    for temp in &mut data.cpu.temp[..shown] {
                        r.grow(temp, more.min(20), 110, 20);
                    }
                    for load in &mut data.cpu.load_avg {
                        *load = f64::from(r.below(30000)) / 100.0;
                    }
                    let percent = if r.below(4) == 0 { 100 } else { r.below(100) };
                    let watts = if r.below(2) != 0 {
                        -1.0
                    } else {
                        (f64::from(r.below(6000)) / 100.0) as f32
                    };
                    let seconds = if r.below(2) != 0 {
                        -1
                    } else {
                        i64::from(r.below(100000))
                    };
                    let status = r.pick(&["charging", "discharging", "full", "unknown"]);
                    data.current_bat = Battery {
                        percent,
                        watts,
                        seconds,
                        status,
                    };
                    for g in &mut gpus.gpus {
                        r.grow(&mut g.totals, more, 100, 500);
                        r.grow(&mut g.vram_totals, more, 100, 500);
                        r.grow(&mut g.pwr_totals, more, 100, 500);
                        r.grow(&mut g.temp, more.min(20), 120, 18);
                        r.grow(&mut g.mem_utilization_percent, more, 100, 500);
                        g.gpu_clock_speed = r.below(3000) as u32;
                        g.mem_clock_speed = i64::from(r.below(12000));
                        let most = [9000, 99000, 400000][r.below(3) as usize];
                        g.pwr_usage = i64::from(r.below(most));
                        g.pwr_state = i64::from(r.below(33));
                        g.mem_total = i64::from(1 + r.below(131072)) << 20;
                        g.mem_used = i64::from(r.below(1_000_000)) * 131_072;
                        g.pcie_tx = i64::from(r.below(4_000_000)) - 20_000;
                        g.pcie_rx = i64::from(r.below(4_000_000)) - 20_000;
                        g.encoder_utilization = i64::from(r.below(101));
                        g.decoder_utilization = i64::from(r.below(101));
                    }
                    r.grow(&mut gpus.average, more, 100, 500);
                    r.grow(&mut gpus.vram_total, more, 100, 500);
                    r.grow(&mut gpus.pwr_total, more, 100, 500);
                }
                show(
                    case,
                    step,
                    "cpu",
                    &d.cpu_draw(&env, &data, &gpus, redraw, same),
                );
                for (i, panel) in d.gpu.shown_panels.clone().into_iter().enumerate() {
                    let out = d.gpu_draw(&env, &gpus.gpus[panel as usize], i, redraw, same);
                    show(case, step, ["gpu0", "gpu1", "gpu2"][panel as usize], &out);
                }
            }
            // the last 100 cases end with a run that collects no gpus, as after a key: first without, then with new boxes
            if case >= 400 && gpu_count > 0 {
                gpus.gpus.clear();
                for (step, redraw) in [(4, false), (5, true)] {
                    let out = d.cpu_draw(&env, &data, &gpus, redraw, true);
                    show(case, step, "cpu", &out);
                }
            }
        }
    }

    #[test]
    fn every_byte_is_btops() {
        let mut rows = include_str!("../tests/golden/cpu_draw.tsv").lines();
        let (mut count, mut wrong) = (0, Vec::new());
        frames(|case, step, name, out| {
            let got = format!("{case}\t{step}\t{name}\t{}\t{:016x}", out.len(), hash(out));
            let btop = rows.next().unwrap_or("nothing");
            count += 1;
            if got != btop {
                wrong.push(format!("btop {btop}  rtop {got}"));
            }
        });
        assert!(count > 1600 && rows.next().is_none(), "{count} frames");
        // See a frame: tools/golden/build.sh BTOP_SRC CASE STEP BOX, and RTOP_FRAME="CASE STEP BOX" cargo test print_frame -- --ignored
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
        frames(|case, step, name, out| {
            if format!("{case} {step} {name}") == wanted {
                println!("FRAME{out}");
            }
        });
    }
}
