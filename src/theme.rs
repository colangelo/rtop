// Port of btop_theme.cpp and btop_theme.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

// Ported btop API that later milestones call (Fx/Mv/Term codes, string helpers, config tables).
#![allow(dead_code)]

//! Colour parsing, gradients, the built-in Default and TTY themes, the 256 colour fallback and `.theme` files.
//! btop's 41 theme files are embedded (they stand in for btop's `../share/btop/themes`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::tools::{fx, rtrim, ssplit};

pub const DEFAULT_THEME: &[(&str, &str)] = &[
    ("main_bg", "#00"),
    ("main_fg", "#cc"),
    ("title", "#ee"),
    ("hi_fg", "#b54040"),
    ("selected_bg", "#6a2f2f"),
    ("selected_fg", "#ee"),
    ("inactive_fg", "#40"),
    ("graph_text", "#60"),
    ("meter_bg", "#40"),
    ("proc_misc", "#0de756"),
    ("cpu_box", "#556d59"),
    ("mem_box", "#6c6c4b"),
    ("net_box", "#5c588d"),
    ("proc_box", "#805252"),
    ("div_line", "#30"),
    ("temp_start", "#4897d4"),
    ("temp_mid", "#5474e8"),
    ("temp_end", "#ff40b6"),
    ("cpu_start", "#77ca9b"),
    ("cpu_mid", "#cbc06c"),
    ("cpu_end", "#dc4c4c"),
    ("free_start", "#384f21"),
    ("free_mid", "#b5e685"),
    ("free_end", "#dcff85"),
    ("cached_start", "#163350"),
    ("cached_mid", "#74e6fc"),
    ("cached_end", "#26c5ff"),
    ("available_start", "#4e3f0e"),
    ("available_mid", "#ffd77a"),
    ("available_end", "#ffb814"),
    ("used_start", "#592b26"),
    ("used_mid", "#d9626d"),
    ("used_end", "#ff4769"),
    ("download_start", "#291f75"),
    ("download_mid", "#4f43a3"),
    ("download_end", "#b0a9de"),
    ("upload_start", "#620665"),
    ("upload_mid", "#7d4180"),
    ("upload_end", "#dcafde"),
    ("process_start", "#80d0a3"),
    ("process_mid", "#dcd179"),
    ("process_end", "#d45454"),
    ("proc_pause_bg", "#b54040"),
    ("proc_follow_bg", "#4040b5"),
    ("proc_banner_bg", "#7b407b"),
    ("proc_banner_fg", "#ee"),
    ("followed_bg", "#4040b5"),
    ("followed_fg", "#ee"),
];

pub const TTY_THEME: &[(&str, &str)] = &[
    ("main_bg", "\x1b[0;40m"),
    ("main_fg", "\x1b[37m"),
    ("title", "\x1b[97m"),
    ("hi_fg", "\x1b[91m"),
    ("selected_bg", "\x1b[41m"),
    ("selected_fg", "\x1b[97m"),
    ("inactive_fg", "\x1b[90m"),
    ("graph_text", "\x1b[90m"),
    ("meter_bg", "\x1b[90m"),
    ("proc_misc", "\x1b[92m"),
    ("cpu_box", "\x1b[32m"),
    ("mem_box", "\x1b[33m"),
    ("net_box", "\x1b[35m"),
    ("proc_box", "\x1b[31m"),
    ("div_line", "\x1b[90m"),
    ("temp_start", "\x1b[94m"),
    ("temp_mid", "\x1b[96m"),
    ("temp_end", "\x1b[95m"),
    ("cpu_start", "\x1b[92m"),
    ("cpu_mid", "\x1b[93m"),
    ("cpu_end", "\x1b[91m"),
    ("free_start", "\x1b[32m"),
    ("free_mid", ""),
    ("free_end", "\x1b[92m"),
    ("cached_start", "\x1b[36m"),
    ("cached_mid", ""),
    ("cached_end", "\x1b[96m"),
    ("available_start", "\x1b[33m"),
    ("available_mid", ""),
    ("available_end", "\x1b[93m"),
    ("used_start", "\x1b[31m"),
    ("used_mid", ""),
    ("used_end", "\x1b[91m"),
    ("download_start", "\x1b[34m"),
    ("download_mid", ""),
    ("download_end", "\x1b[94m"),
    ("upload_start", "\x1b[35m"),
    ("upload_mid", ""),
    ("upload_end", "\x1b[95m"),
    ("process_start", "\x1b[32m"),
    ("process_mid", "\x1b[33m"),
    ("process_end", "\x1b[31m"),
    ("proc_pause_bg", "\x1b[41m"),
    ("proc_follow_bg", "\x1b[44m"),
    ("proc_banner_bg", "\x1b[45m"),
    ("proc_banner_fg", "\x1b[97m"),
    ("followed_bg", "\x1b[44m"),
    ("followed_fg", "\x1b[97m"),
];

/// btop v1.4.8's themes/*.theme, embedded. They play the part of btop's `Theme::theme_dir`.
pub const EMBEDDED_THEMES: &[(&str, &str)] = &[
    (
        "HotPurpleTrafficLight.theme",
        include_str!("../themes/HotPurpleTrafficLight.theme"),
    ),
    ("adapta.theme", include_str!("../themes/adapta.theme")),
    (
        "adwaita-dark.theme",
        include_str!("../themes/adwaita-dark.theme"),
    ),
    ("adwaita.theme", include_str!("../themes/adwaita.theme")),
    ("ayu.theme", include_str!("../themes/ayu.theme")),
    ("dracula.theme", include_str!("../themes/dracula.theme")),
    ("dusklight.theme", include_str!("../themes/dusklight.theme")),
    (
        "elementarish.theme",
        include_str!("../themes/elementarish.theme"),
    ),
    (
        "everforest-dark-hard.theme",
        include_str!("../themes/everforest-dark-hard.theme"),
    ),
    (
        "everforest-dark-medium.theme",
        include_str!("../themes/everforest-dark-medium.theme"),
    ),
    (
        "everforest-light-medium.theme",
        include_str!("../themes/everforest-light-medium.theme"),
    ),
    (
        "flat-remix-light.theme",
        include_str!("../themes/flat-remix-light.theme"),
    ),
    (
        "flat-remix.theme",
        include_str!("../themes/flat-remix.theme"),
    ),
    (
        "flexoki-dark.theme",
        include_str!("../themes/flexoki-dark.theme"),
    ),
    (
        "flexoki-light.theme",
        include_str!("../themes/flexoki-light.theme"),
    ),
    ("gotham.theme", include_str!("../themes/gotham.theme")),
    ("greyscale.theme", include_str!("../themes/greyscale.theme")),
    (
        "gruvbox_dark.theme",
        include_str!("../themes/gruvbox_dark.theme"),
    ),
    (
        "gruvbox_dark_v2.theme",
        include_str!("../themes/gruvbox_dark_v2.theme"),
    ),
    (
        "gruvbox_light.theme",
        include_str!("../themes/gruvbox_light.theme"),
    ),
    (
        "gruvbox_material_dark.theme",
        include_str!("../themes/gruvbox_material_dark.theme"),
    ),
    ("horizon.theme", include_str!("../themes/horizon.theme")),
    (
        "kanagawa-dragon.theme",
        include_str!("../themes/kanagawa-dragon.theme"),
    ),
    (
        "kanagawa-lotus.theme",
        include_str!("../themes/kanagawa-lotus.theme"),
    ),
    (
        "kanagawa-wave.theme",
        include_str!("../themes/kanagawa-wave.theme"),
    ),
    ("kyli0x.theme", include_str!("../themes/kyli0x.theme")),
    (
        "matcha-dark-sea.theme",
        include_str!("../themes/matcha-dark-sea.theme"),
    ),
    ("monokai.theme", include_str!("../themes/monokai.theme")),
    ("night-owl.theme", include_str!("../themes/night-owl.theme")),
    ("nord.theme", include_str!("../themes/nord.theme")),
    ("onedark.theme", include_str!("../themes/onedark.theme")),
    ("orange.theme", include_str!("../themes/orange.theme")),
    ("paper.theme", include_str!("../themes/paper.theme")),
    (
        "phoenix-night.theme",
        include_str!("../themes/phoenix-night.theme"),
    ),
    (
        "solarized_dark.theme",
        include_str!("../themes/solarized_dark.theme"),
    ),
    (
        "solarized_light.theme",
        include_str!("../themes/solarized_light.theme"),
    ),
    (
        "tokyo-night.theme",
        include_str!("../themes/tokyo-night.theme"),
    ),
    (
        "tokyo-storm.theme",
        include_str!("../themes/tokyo-storm.theme"),
    ),
    (
        "tomorrow-night.theme",
        include_str!("../themes/tomorrow-night.theme"),
    ),
    ("twilight.theme", include_str!("../themes/twilight.theme")),
    ("whiteout.theme", include_str!("../themes/whiteout.theme")),
];

/// An entry of btop's `Theme::themes`: "Default", "TTY", or a theme file (a path on disk or an embedded file).
#[derive(Clone, Debug, PartialEq)]
pub enum ThemeEntry {
    Builtin(&'static str),
    File(PathBuf),
    Embedded(&'static str, &'static str),
}

impl ThemeEntry {
    /// The full path btop compares against (`p == theme`). Embedded files have no path; their name stands in.
    fn path_string(&self) -> String {
        match self {
            ThemeEntry::Builtin(n) => n.to_string(),
            ThemeEntry::File(p) => p.to_string_lossy().into_owned(),
            ThemeEntry::Embedded(n, _) => n.to_string(),
        }
    }
    fn filename(&self) -> String {
        match self {
            ThemeEntry::Builtin(n) => n.to_string(),
            ThemeEntry::File(p) => p
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ThemeEntry::Embedded(n, _) => n.to_string(),
        }
    }
    fn stem(&self) -> String {
        let f = self.filename();
        Path::new(&f)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

pub struct Theme {
    pub theme_dir_embedded: bool,
    pub user_theme_dir: Option<PathBuf>,
    pub custom_theme_dir: Option<PathBuf>,
    /// The themes that btop's user has added to btop
    pub btop_theme_dir: Option<PathBuf>,
    /// Contains "Default" and "TTY" at indices 0 and 1, otherwise theme files
    pub themes: Vec<ThemeEntry>,
    pub colors: HashMap<String, String>,
    pub rgbs: HashMap<String, [i32; 3]>,
    pub gradients: HashMap<String, Vec<String>>,
    /// btop's `Term::fg` and `Term::bg`
    pub term_fg: String,
    pub term_bg: String,
    /// btop's `Fx::reset`: reset_base + Term::fg + Term::bg
    pub reset: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self::new()
    }
}

//* Convert 24-bit colors to 256 colors
fn truecolor_to_256(r: i32, g: i32, b: i32) -> i32 {
    //? Use upper 232-255 greyscale values if the downscaled red, green and blue are the same value
    let red = (r as f64 / 11.0).round() as i32;
    if red == (g as f64 / 11.0).round() as i32 && red == (b as f64 / 11.0).round() as i32 {
        232 + red
    }
    //? Else use 6x6x6 color cube to calculate approximate colors
    else {
        ((r as f64 / 51.0).round() * 36.0
            + (g as f64 / 51.0).round() * 6.0
            + (b as f64 / 51.0).round()
            + 16.0) as i32
    }
}

/// `std::stoi(s, nullptr, 16)` on an all-hex-digit string
fn hex2(s: &str) -> i32 {
    i32::from_str_radix(s, 16).unwrap_or(0)
}

/// `std::stoi(s)`: leading whitespace, optional sign, digits; None where stoi would throw
fn stoi(s: &str) -> Option<i32> {
    let t = s.trim_start();
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let end = digits
        .bytes()
        .position(|c| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let v: i64 = digits[..end].parse().ok()?;
    let v = if neg { -v } else { v };
    i32::try_from(v).ok()
}

/// Generate escape sequence for 24-bit or 256 color and return as a string
/// Args    hexa: ["#000000"-"#ffffff"] for color, ["#00"-"#ff"] for greyscale
///         t_to_256: [true|false] convert 24bit value to 256 color value
///         depth: ["fg"|"bg"] for either a foreground color or a background color
pub fn hex_to_color(hexa: &str, t_to_256: bool, depth: &str) -> String {
    if hexa.len() > 1 {
        let hexa = &hexa[1..];
        if !hexa.bytes().all(|c| c.is_ascii_hexdigit()) {
            return String::new();
        }
        let pre = format!(
            "{}{};{}",
            fx::E,
            if depth == "fg" { "38" } else { "48" },
            if t_to_256 { "5;" } else { "2;" }
        );
        if hexa.len() == 2 {
            let h_int = hex2(hexa);
            if t_to_256 {
                return format!("{pre}{}m", truecolor_to_256(h_int, h_int, h_int));
            } else {
                return format!("{pre}{h_int};{h_int};{h_int}m");
            }
        } else if hexa.len() == 6 {
            let (r, g, b) = (hex2(&hexa[0..2]), hex2(&hexa[2..4]), hex2(&hexa[4..6]));
            if t_to_256 {
                return format!("{pre}{}m", truecolor_to_256(r, g, b));
            } else {
                return format!("{pre}{r};{g};{b}m");
            }
        }
    }
    String::new()
}

/// Generate escape sequence for 24-bit or 256 color and return as a string
pub fn dec_to_color(r: i32, g: i32, b: i32, t_to_256: bool, depth: &str) -> String {
    let pre = format!(
        "{}{};{}",
        fx::E,
        if depth == "fg" { "38" } else { "48" },
        if t_to_256 { "5;" } else { "2;" }
    );
    let r = r.clamp(0, 255);
    let g = g.clamp(0, 255);
    let b = b.clamp(0, 255);
    if t_to_256 {
        format!("{pre}{}m", truecolor_to_256(r, g, b))
    } else {
        format!("{pre}{r};{g};{b}m")
    }
}

//* Convert hex color to a array of decimals
fn hex_to_dec(hexa: &str) -> [i32; 3] {
    if hexa.len() > 1 {
        let hexa = &hexa[1..];
        if !hexa.bytes().all(|c| c.is_ascii_hexdigit()) {
            return [-1, -1, -1];
        }
        if hexa.len() == 2 {
            let h_int = hex2(hexa);
            return [h_int, h_int, h_int];
        } else if hexa.len() == 6 {
            return [hex2(&hexa[0..2]), hex2(&hexa[2..4]), hex2(&hexa[4..6])];
        }
    }
    [-1, -1, -1]
}

fn default_contains(name: &str) -> bool {
    DEFAULT_THEME.iter().any(|(n, _)| *n == name)
}

/// Parse the text of a .theme file the way btop's `loadFile` reads it with an `std::ifstream`.
pub fn parse_theme_file(content: &str) -> HashMap<String, String> {
    let b = content.as_bytes();
    let n = b.len();
    let mut p = 0usize;
    let mut theme_out = HashMap::new();
    // istream::ignore(SSmax, delim): skip past the next delim, or to the end
    let ignore_to = |p: usize, d: u8| -> usize {
        match b[p.min(n)..].iter().position(|&c| c == d) {
            Some(i) => p + i + 1,
            None => n,
        }
    };
    // getline(stream, out, delim): read up to delim, consume it
    let getline = |p: usize, d: u8| -> (String, usize) {
        let rest = &b[p.min(n)..];
        match rest.iter().position(|&c| c == d) {
            Some(i) => (String::from_utf8_lossy(&rest[..i]).into_owned(), p + i + 1),
            None => (String::from_utf8_lossy(rest).into_owned(), n),
        }
    };
    loop {
        if p < n && b[p] == b'#' {
            p = ignore_to(p, b'\n');
            continue;
        }
        // themefile.ignore(SSmax, '['); if (themefile.eof()) break;
        match b[p.min(n)..].iter().position(|&c| c == b'[') {
            Some(i) => p += i + 1,
            None => break,
        }
        let (name, np) = getline(p, b']');
        p = np;
        if !default_contains(&name) {
            p = ignore_to(p, b'\n');
            continue;
        }
        p = ignore_to(p, b'=');
        // themefile >> std::ws; if (themefile.eof()) break;
        while p < n && b[p].is_ascii_whitespace() {
            p += 1;
        }
        if p >= n {
            break;
        }
        let value;
        if b[p] == b'"' {
            p += 1;
            let (v, np) = getline(p, b'"');
            value = v;
            p = ignore_to(np, b'\n');
        } else {
            let (v, np) = getline(p, b'\n');
            value = v;
            p = np;
        }
        theme_out.insert(name, value);
    }
    theme_out
}

impl Theme {
    pub fn new() -> Self {
        Self {
            theme_dir_embedded: true,
            user_theme_dir: None,
            btop_theme_dir: None,
            custom_theme_dir: None,
            themes: Vec::new(),
            colors: HashMap::new(),
            rgbs: HashMap::new(),
            gradients: HashMap::new(),
            term_fg: String::new(),
            term_bg: String::new(),
            reset: fx::RESET_BASE.to_string(),
        }
    }

    /// Return escape code for color <name>
    pub fn c(&self, name: &str) -> &str {
        match self.colors.get(name) {
            Some(c) => c,
            None => panic!("Theme::c: no color {name:?}"),
        }
    }

    /// Return array of escape codes for color gradient <name>
    pub fn g(&self, name: &str) -> &[String] {
        match self.gradients.get(name) {
            Some(g) => g,
            None => panic!("Theme::g: no gradient {name:?}"),
        }
    }

    /// Return array of red, green and blue in decimal for color <name>
    pub fn dec(&self, name: &str) -> [i32; 3] {
        self.rgbs[name]
    }

    //* Generate colors and rgb decimal vectors for the theme
    fn generate_colors(&mut self, source: &HashMap<String, String>, cfg: &Config) {
        let t_to_256 = cfg.get_b("lowcolor");
        self.colors.clear();
        self.rgbs.clear();
        for &(name, color) in DEFAULT_THEME {
            if name == "main_bg" && !cfg.get_b("theme_background") {
                self.colors.insert(name.into(), "\x1b[49m".into());
                self.rgbs.insert(name.into(), [-1, -1, -1]);
                continue;
            }
            let depth = if name.ends_with("bg") && name != "meter_bg" {
                "bg"
            } else {
                "fg"
            };
            if let Some(value) = source.get(name) {
                if name == "main_bg" && value.is_empty() {
                    self.colors.insert(name.into(), "\x1b[49m".into());
                    self.rgbs.insert(name.into(), [-1, -1, -1]);
                    continue;
                } else if value.is_empty() && (name.ends_with("_mid") || name.ends_with("_end")) {
                    self.colors.insert(name.into(), String::new());
                    self.rgbs.insert(name.into(), [-1, -1, -1]);
                    continue;
                } else if value.starts_with('#') {
                    self.colors
                        .insert(name.into(), hex_to_color(value, t_to_256, depth));
                    self.rgbs.insert(name.into(), hex_to_dec(value));
                } else if !value.is_empty() {
                    let t_rgb = ssplit(value, ' ');
                    if t_rgb.len() == 3
                        && let (Some(r), Some(g), Some(b)) =
                            (stoi(&t_rgb[0]), stoi(&t_rgb[1]), stoi(&t_rgb[2]))
                    {
                        self.colors
                            .insert(name.into(), dec_to_color(r, g, b, t_to_256, depth));
                        self.rgbs.insert(name.into(), [r, g, b]);
                    }
                }
            }
            if !self.colors.contains_key(name)
                && !matches!(
                    name,
                    "meter_bg" | "process_start" | "process_mid" | "process_end" | "graph_text"
                )
            {
                self.colors
                    .insert(name.into(), hex_to_color(color, t_to_256, depth));
                self.rgbs.insert(name.into(), hex_to_dec(color));
            }
        }
        //? Set fallback values for optional colors not defined in theme file
        if !self.colors.contains_key("meter_bg") {
            let c = self.colors["inactive_fg"].clone();
            self.colors.insert("meter_bg".into(), c);
            let r = self.rgbs["inactive_fg"];
            self.rgbs.insert("meter_bg".into(), r);
        }
        if !self.colors.contains_key("process_start") {
            for part in ["start", "mid", "end"] {
                let c = self.colors[&format!("cpu_{part}")].clone();
                self.colors.insert(format!("process_{part}"), c);
                let r = self.rgbs[&format!("cpu_{part}")];
                self.rgbs.insert(format!("process_{part}"), r);
            }
        }
        if !self.colors.contains_key("graph_text") {
            let c = self.colors["inactive_fg"].clone();
            self.colors.insert("graph_text".into(), c);
            let r = self.rgbs["inactive_fg"];
            self.rgbs.insert("graph_text".into(), r);
        }
    }

    //* Generate color gradients from two or three colors, 101 values indexed 0-100
    fn generate_gradients(&mut self, cfg: &Config) {
        self.gradients.clear();
        let t_to_256 = cfg.get_b("lowcolor");

        //? Insert values for processes greyscale gradient and processes color gradient
        let main_fg = *self.rgbs.entry("main_fg".into()).or_insert([0, 0, 0]);
        let inactive_fg = *self.rgbs.entry("inactive_fg".into()).or_insert([0, 0, 0]);
        let process_start = *self.rgbs.entry("process_start".into()).or_insert([0, 0, 0]);
        for (k, v) in [
            ("proc_start", main_fg),
            ("proc_mid", [-1, -1, -1]),
            ("proc_end", inactive_fg),
            ("proc_color_start", inactive_fg),
            ("proc_color_mid", [-1, -1, -1]),
            ("proc_color_end", process_start),
        ] {
            self.rgbs.entry(k.into()).or_insert(v);
        }

        let names: Vec<String> = self
            .rgbs
            .keys()
            .filter(|n| n.ends_with("_start"))
            .cloned()
            .collect();
        for name in names {
            let color_name = rtrim(&name, "_start").to_string();
            let source_arr = self.rgbs[&name];
            let mid = *self
                .rgbs
                .entry(format!("{color_name}_mid"))
                .or_insert([0, 0, 0]);
            let end = *self
                .rgbs
                .entry(format!("{color_name}_end"))
                .or_insert([0, 0, 0]);
            //? input_colors[start,mid,end][red,green,blue]
            let input_colors = [source_arr, mid, end];

            //? output_colors[red,green,blue][0-100]
            let mut output_colors = [[0i32; 3]; 101];
            output_colors[0][0] = -1;

            //? Only start iteration if gradient has an end color defined
            if input_colors[2][0] >= 0 {
                //? Split iteration in two passes of 50 + 51 instead of one pass of 101 if gradient has start, mid and end values defined
                let current_range: i32 = if input_colors[1][0] >= 0 { 50 } else { 100 };
                for rgb in 0..3 {
                    let mut start = 0usize;
                    let mut offset = 0i32;
                    let mut end = if current_range == 50 { 1usize } else { 2usize };
                    for i in 0..101i32 {
                        output_colors[i as usize][rgb] = input_colors[start][rgb]
                            + (i - offset)
                                * (input_colors[end.min(2)][rgb] - input_colors[start][rgb])
                                / current_range;

                        //? Switch source arrays from start->mid to mid->end at 50 passes if mid is defined
                        if i == current_range {
                            start += 1;
                            end += 1;
                            offset = 50;
                        }
                    }
                }
            }
            //? Generate color escape codes for the generated rgb decimals
            let color_gradient: Vec<String> = if output_colors[0][0] != -1 {
                output_colors
                    .iter()
                    .map(|[r, g, b]| dec_to_color(*r, *g, *b, t_to_256, "fg"))
                    .collect()
            } else {
                //? If only start was defined fill array with start color
                let c = self.colors.entry(name.clone()).or_default().clone();
                vec![c; 101]
            };
            self.gradients.insert(color_name, color_gradient);
        }
    }

    //* Set colors and generate gradients for the TTY theme
    fn generate_tty_colors(&mut self, cfg: &Config) {
        self.rgbs.clear();
        self.gradients.clear();
        self.colors = TTY_THEME
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        if !cfg.get_b("theme_background") {
            self.colors.insert("main_bg".into(), "\x1b[49m".into());
        }
        let starts: Vec<String> = self
            .colors
            .keys()
            .filter(|k| k.ends_with("_start"))
            .cloned()
            .collect();
        for c in starts {
            let base_name = rtrim(&c, "_start").to_string();
            let mut section = "_start";
            let mut split = if self.colors[&format!("{base_name}_mid")].is_empty() {
                50
            } else {
                33
            };
            let mut g = vec![String::new(); 101];
            for (i, slot) in g.iter_mut().enumerate() {
                *slot = self.colors[&format!("{base_name}{section}")].clone();
                if i == split {
                    section = if split == 33 { "_mid" } else { "_end" };
                    split *= 2;
                }
            }
            self.gradients.insert(base_name, g);
        }
    }

    /// Load a .theme file: from disk, or an embedded one
    fn load_file(entry: &ThemeEntry) -> HashMap<String, String> {
        let default = || {
            DEFAULT_THEME
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        match entry {
            ThemeEntry::Embedded(_, content) => parse_theme_file(content),
            ThemeEntry::File(path) => match std::fs::read(path) {
                Ok(bytes) => parse_theme_file(&String::from_utf8_lossy(&bytes)),
                Err(_) => default(),
            },
            ThemeEntry::Builtin(_) => default(),
        }
    }

    /// Update list of paths for available themes
    pub fn update_themes(&mut self) {
        self.themes.clear();
        self.themes.push(ThemeEntry::Builtin("Default"));
        self.themes.push(ThemeEntry::Builtin("TTY"));

        //? Priority: custom_theme_dir -> user_theme_dir -> (btop's user_theme_dir) -> theme_dir
        let dirs = [
            &self.custom_theme_dir,
            &self.user_theme_dir,
            &self.btop_theme_dir,
        ];
        for dir in dirs.map(Clone::clone).into_iter().flatten() {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                let mut found: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "theme"))
                    .filter(|p| std::fs::File::open(p).is_ok())
                    .collect();
                found.sort();
                for p in found {
                    let e = ThemeEntry::File(p);
                    if !self.themes.contains(&e) {
                        self.themes.push(e);
                    }
                }
            }
        }
        if self.theme_dir_embedded {
            for &(name, content) in EMBEDDED_THEMES {
                self.themes.push(ThemeEntry::Embedded(name, content));
            }
        }

        //? Sort themes alphabetically
        self.themes[2..].sort_by_key(|e| e.filename());
    }

    /// Set current theme from current "color_theme" value in config
    pub fn set_theme(&mut self, cfg: &Config) {
        let theme = cfg.get_s("color_theme").to_string();
        let theme_cfg_path = Path::new(&theme);
        let cfg_filename = theme_cfg_path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut theme_path: Option<ThemeEntry> = None;
        for p in &self.themes {
            //? Check for match by full path, filename, stem or legacy absolute path
            if p.path_string() == theme
                || p.filename() == theme
                || p.stem() == theme
                || (theme_cfg_path.is_absolute() && cfg_filename == p.filename())
            {
                theme_path = Some(p.clone());
                break;
            }
        }
        if theme == "TTY" || cfg.get_b("tty_mode") {
            self.generate_tty_colors(cfg);
        } else {
            let source = match &theme_path {
                Some(e) if theme != "Default" && !matches!(e, ThemeEntry::Builtin(_)) => {
                    Self::load_file(e)
                }
                _ => DEFAULT_THEME
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            };
            self.generate_colors(&source, cfg);
            self.generate_gradients(cfg);
        }
        self.term_fg = self.colors["main_fg"].clone();
        self.term_bg = self.colors["main_bg"].clone();
        self.reset = format!("{}{}{}", fx::RESET_BASE, self.term_fg, self.term_bg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRADIENTS: &[&str] = &[
        "temp",
        "cpu",
        "free",
        "cached",
        "available",
        "used",
        "download",
        "upload",
        "process",
        "proc",
        "proc_color",
    ];

    fn themed(name: &str, truecolor: bool) -> Theme {
        let mut cfg = Config::new();
        cfg.set_s("color_theme", name);
        cfg.set_b("lowcolor", !truecolor);
        let mut t = Theme::new();
        t.update_themes();
        t.set_theme(&cfg);
        t
    }

    /// Verifier row 9: every embedded .theme loads, and leaves no colour or gradient missing.
    #[test]
    fn every_embedded_theme_loads_with_no_missing_keys() {
        assert_eq!(EMBEDDED_THEMES.len(), 41);
        for &(file, content) in EMBEDDED_THEMES {
            let parsed = parse_theme_file(content);
            assert!(
                parsed.contains_key("main_fg") && parsed.contains_key("cpu_box"),
                "{file}: parse found {} keys",
                parsed.len()
            );
            for key in parsed.keys() {
                assert!(default_contains(key), "{file}: unknown key {key}");
            }
            for truecolor in [true, false] {
                let stem = file.trim_end_matches(".theme");
                let t = themed(stem, truecolor);
                for &(name, _) in DEFAULT_THEME {
                    let c = t.colors.get(name);
                    assert!(c.is_some(), "{file}: no color {name}");
                    let is_optional =
                        name == "main_bg" || name.ends_with("_mid") || name.ends_with("_end");
                    assert!(
                        is_optional || !c.unwrap().is_empty(),
                        "{file}: color {name} is empty"
                    );
                }
                for g in GRADIENTS {
                    let grad = t.gradients.get(*g);
                    assert!(
                        grad.is_some_and(|v| v.len() == 101),
                        "{file}: no gradient {g}"
                    );
                }
            }
        }
    }

    #[test]
    fn default_theme_colors() {
        let t = themed("Default", true);
        assert_eq!(t.c("cpu_box"), "\x1b[38;2;85;109;89m");
        assert_eq!(t.c("main_bg"), "\x1b[48;2;0;0;0m");
        assert_eq!(t.reset, "\x1b[0m\x1b[38;2;204;204;204m\x1b[48;2;0;0;0m");
        // cpu gradient: start #77ca9b, mid #cbc06c at 50, end #dc4c4c at 100
        assert_eq!(t.g("cpu")[0], "\x1b[38;2;119;202;155m");
        assert_eq!(t.g("cpu")[50], "\x1b[38;2;203;192;108m");
        assert_eq!(t.g("cpu")[100], "\x1b[38;2;220;76;76m");
        let low = themed("Default", false);
        // #556d59 -> 6x6x6 cube: round(85/51)=2, round(109/51)=2, round(89/51)=2 -> 2*36+2*6+2+16 = 102
        assert_eq!(low.c("cpu_box"), "\x1b[38;5;102m");
        // #30 grey: round(48/11) = 4 -> 236
        assert_eq!(low.c("div_line"), "\x1b[38;5;236m");
    }

    #[test]
    fn tty_theme() {
        let t = themed("TTY", true);
        assert_eq!(t.reset, "\x1b[0m\x1b[37m\x1b[0;40m");
        assert_eq!(t.g("cpu")[33], "\x1b[92m");
        assert_eq!(t.g("cpu")[34], "\x1b[93m");
        assert_eq!(t.g("cpu")[67], "\x1b[91m");
        assert_eq!(t.g("free")[50], "\x1b[32m");
        assert_eq!(t.g("free")[51], "\x1b[92m");
    }

    #[test]
    fn theme_lookup_by_stem_filename_and_absolute_path() {
        let nord = themed("nord", true);
        assert_eq!(nord.c("main_bg"), "\x1b[48;2;46;52;64m");
        let by_file = themed("nord.theme", true);
        assert_eq!(by_file.c("main_bg"), nord.c("main_bg"));
        let legacy = themed("/usr/share/btop/themes/nord.theme", true);
        assert_eq!(legacy.c("main_bg"), nord.c("main_bg"));
        let unknown = themed("no-such-theme", true);
        assert_eq!(unknown.c("main_bg"), "\x1b[48;2;0;0;0m");
    }
}
