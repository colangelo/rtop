// Port of Draw::Graph and Draw::Meter from btop_draw.cpp and btop_draw.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The percentage meter and the graph of btop's boxes, checked against btop's own output (tests/golden/graph.tsv).

use std::collections::VecDeque;

use crate::config::Config;
use crate::draw::symbols::METER;
use crate::theme::Theme;
use crate::tools::{mv, repeat};

/// The 5x5 symbols of a graph: index `previous * 5 + current`, each 0-4 steps high
pub type GraphSymbols = [&'static str; 25];

#[rustfmt::skip]
const BRAILLE_UP: GraphSymbols = [
    " ", "⢀", "⢠", "⢰", "⢸",
    "⡀", "⣀", "⣠", "⣰", "⣸",
    "⡄", "⣄", "⣤", "⣴", "⣼",
    "⡆", "⣆", "⣦", "⣶", "⣾",
    "⡇", "⣇", "⣧", "⣷", "⣿",
];
#[rustfmt::skip]
const BRAILLE_DOWN: GraphSymbols = [
    " ", "⠈", "⠘", "⠸", "⢸",
    "⠁", "⠉", "⠙", "⠹", "⢹",
    "⠃", "⠋", "⠛", "⠻", "⢻",
    "⠇", "⠏", "⠟", "⠿", "⢿",
    "⡇", "⡏", "⡟", "⡿", "⣿",
];
#[rustfmt::skip]
const BLOCK_UP: GraphSymbols = [
    " ", "▗", "▗", "▐", "▐",
    "▖", "▄", "▄", "▟", "▟",
    "▖", "▄", "▄", "▟", "▟",
    "▌", "▙", "▙", "█", "█",
    "▌", "▙", "▙", "█", "█",
];
#[rustfmt::skip]
const BLOCK_DOWN: GraphSymbols = [
    " ", "▝", "▝", "▐", "▐",
    "▘", "▀", "▀", "▜", "▜",
    "▘", "▀", "▀", "▜", "▜",
    "▌", "▛", "▛", "█", "█",
    "▌", "▛", "▛", "█", "█",
];
/// tty_up and tty_down are the same in btop
#[rustfmt::skip]
const TTY: GraphSymbols = [
    " ", "░", "░", "▒", "▒",
    "░", "░", "▒", "▒", "█",
    "░", "▒", "▒", "▒", "█",
    "▒", "▒", "▒", "█", "█",
    "▒", "█", "█", "█", "█",
];

/// The symbol set a box draws with: its own setting, or `graph_symbol` when that is "default"
pub fn resolve_symbol<'a>(cfg: &'a Config, symbol: &'a str) -> &'a str {
    if symbol == "default" {
        cfg.get_s("graph_symbol")
    } else {
        symbol
    }
}

/// btop's `Symbols::graph_symbols.at(symbol + "_up"/"_down")`; <symbol> is "braille", "block" or "tty"
pub fn graph_symbols(symbol: &str, down: bool) -> &'static GraphSymbols {
    match (symbol, down) {
        ("braille", false) => &BRAILLE_UP,
        ("braille", true) => &BRAILLE_DOWN,
        ("block", false) => &BLOCK_UP,
        ("block", true) => &BLOCK_DOWN,
        ("tty", _) => &TTY,
        _ => panic!("graph_symbols: no symbols {symbol:?}"),
    }
}

//* Class holding a percentage meter
#[derive(Clone, Debug)]
pub struct Meter {
    width: i32,
    color_gradient: String,
    invert: bool,
    cache: Vec<String>,
}

impl Meter {
    pub fn new(width: i32, color_gradient: &str, invert: bool) -> Self {
        Self {
            width,
            color_gradient: color_gradient.to_string(),
            invert,
            cache: vec![String::new(); 101],
        }
    }

    /// Return a string representation of the meter with given value.
    /// The strings are cached, colors included: make a new meter after a theme change, as btop does on redraw.
    pub fn draw(&mut self, theme: &Theme, value: i32) -> &str {
        if self.width < 1 {
            return "";
        }
        let value = value.clamp(0, 100);
        let out = &mut self.cache[value as usize];
        if out.is_empty() {
            for i in 1..=self.width {
                let y = (f64::from(i) * 100.0 / f64::from(self.width)).round() as i32;
                if value >= y {
                    let color = if self.invert { 100 - y } else { y };
                    out.push_str(&theme.g(&self.color_gradient)[color as usize]);
                    out.push_str(METER);
                } else {
                    out.push_str(theme.c("meter_bg"));
                    out.push_str(&repeat(METER, i64::from(self.width + 1 - i)));
                    break;
                }
            }
            out.push_str(&theme.reset);
        }
        out
    }
}

/// The arguments btop's `Graph` constructor gives a default to
#[derive(Clone, Copy, Debug)]
pub struct GraphStyle<'a> {
    /// "default", "braille", "block" or "tty"
    pub symbol: &'a str,
    /// Draw from the top down
    pub invert: bool,
    /// Draw at least one step on the bottom row
    pub no_zero: bool,
    /// The value that is 100%; 0 if the data is percentages already
    pub max_value: i64,
    /// Added to each value before scaling to <max_value>
    pub offset: i64,
}

impl Default for GraphStyle<'_> {
    fn default() -> Self {
        Self {
            symbol: "default",
            invert: false,
            no_zero: false,
            max_value: 0,
            offset: 0,
        }
    }
}

//* Class holding a percentage graph
#[derive(Clone, Debug)]
pub struct Graph {
    width: i32,
    height: i32,
    color_gradient: String,
    out: String,
    symbols: &'static GraphSymbols,
    invert: bool,
    no_zero: bool,
    offset: i64,
    last: i64,
    max_value: i64,
    current: bool,
    tty_mode: bool,
    /// Two representations of the graph, one string per row, to switch between: a braille character holds two values
    graphs: [Vec<String>; 2],
}

impl Graph {
    pub fn new(
        theme: &Theme,
        cfg: &Config,
        (width, height): (i32, i32),
        color_gradient: &str,
        data: &VecDeque<i64>,
        style: GraphStyle,
    ) -> Self {
        let symbol = if cfg.get_b("tty_mode") {
            "tty"
        } else {
            resolve_symbol(cfg, style.symbol)
        };
        let tty_mode = symbol == "tty";
        let max_value = if style.max_value == 0 && style.offset > 0 {
            100
        } else {
            style.max_value
        };
        let mut graph = Self {
            width,
            height,
            color_gradient: color_gradient.to_string(),
            out: String::new(),
            symbols: graph_symbols(symbol, style.invert),
            invert: style.invert,
            no_zero: style.no_zero,
            offset: style.offset,
            last: 0,
            max_value,
            current: true,
            tty_mode,
            graphs: [Vec::new(), Vec::new()],
        };

        let size = data.len() as i64;
        let per_column = if tty_mode { 1 } else { 2 };
        let value_width = (size + per_column - 1) / per_column;
        let width = i64::from(width);
        let mut data_offset = if value_width > width {
            size - width * per_column
        } else {
            0
        };
        if !tty_mode && (size - data_offset) % 2 != 0 {
            data_offset -= 1;
        }

        //? Populate the two switching graph vectors and fill empty space if data size < width
        let blank = if height == 1 {
            mv::r(1)
        } else {
            " ".to_string()
        };
        let fill = repeat(&blank, width - value_width);
        for rows in &mut graph.graphs {
            *rows = vec![fill.clone(); height.max(0) as usize];
        }
        if !data.is_empty() {
            graph.create(theme, data, data_offset);
        }
        graph
    }

    /// Scale a value to percent of max_value. A value that no machine has goes round, as in btop
    fn percent(&self, value: i64) -> i64 {
        if self.max_value > 0 {
            let value = value.wrapping_add(self.offset).wrapping_mul(100);
            (value / self.max_value).clamp(0, 100)
        } else {
            value
        }
    }

    /// btop's `_create`: append the values from <data_offset> on to the graph and render it to `out`
    fn create(&mut self, theme: &Theme, data: &VecDeque<i64>, data_offset: i64) {
        let mult = data.len() as i64 - data_offset > 1;
        let modifier: f32 = if self.height == 1 { 0.3 } else { 0.1 };
        let gradient = (!self.color_gradient.is_empty()).then(|| theme.g(&self.color_gradient));
        let mut data_value = 0;
        if mult && data_offset > 0 {
            self.last = self.percent(data[data_offset as usize - 1]);
        }

        //? Horizontal iteration over values in <data>
        for i in data_offset..data.len() as i64 {
            if !self.tty_mode && mult {
                self.current = !self.current;
            }
            if i < 0 {
                data_value = 0;
                self.last = 0;
            } else {
                data_value = self.percent(data[i as usize]);
            }

            //? Vertical iteration over height of graph
            for horizon in 0..self.height {
                let edge = |row: i32| {
                    (100.0 * f64::from(self.height - row) / f64::from(self.height)).round() as i64
                };
                let (cur_high, cur_low) = if self.height > 1 {
                    (edge(horizon), edge(horizon + 1))
                } else {
                    (100, 0)
                };
                //? Calculate previous + current value to fit two values in 1 braille character
                let step = |value: i64, previous: bool| -> usize {
                    let first = mult && i == data_offset && previous;
                    let clamp_min = i32::from(self.no_zero && horizon == self.height - 1 && !first);
                    if value >= cur_high {
                        4
                    } else if value <= cur_low {
                        clamp_min as usize
                    } else {
                        let steps =
                            (value - cur_low) as f32 * 4.0 / (cur_high - cur_low) as f32 + modifier;
                        (steps.round() as i32).clamp(clamp_min, 4) as usize
                    }
                };
                let (previous, now) = (step(self.last, true), step(data_value, false));
                //? Generate graph symbol from 5x5 2D vector
                let symbol = self.symbols[previous * 5 + now];
                let row = &mut self.graphs[usize::from(self.current)][horizon as usize];
                if self.height > 1 {
                    row.push_str(symbol);
                } else if previous + now == 0 {
                    row.push_str(&mv::r(1));
                } else {
                    if let Some(gradient) = gradient {
                        row.push_str(&gradient[self.last.max(data_value).clamp(0, 100) as usize]);
                    }
                    row.push_str(symbol);
                }
            }
            if mult && i >= 0 {
                self.last = data_value;
            }
        }
        self.last = data_value;

        self.out.clear();
        let rows = &self.graphs[usize::from(self.current)];
        if self.height == 1 {
            self.out.push_str(&rows[0]);
        } else {
            for i in 1..=self.height {
                if i > 1 {
                    self.out.push_str(&mv::d(1));
                    self.out.push_str(&mv::l(self.width));
                }
                if let Some(gradient) = gradient {
                    let color = if self.invert {
                        i * 100 / self.height
                    } else {
                        100 - ((i - 1) * 100 / self.height)
                    };
                    self.out.push_str(&gradient[color as usize]);
                }
                let row = if self.invert { self.height - i } else { i - 1 };
                self.out.push_str(&rows[row as usize]);
            }
        }
        if gradient.is_some() {
            self.out.push_str(&theme.reset);
        }
    }

    /// Add last value from back of <data> and return string representation of graph
    pub fn update(&mut self, theme: &Theme, data: &VecDeque<i64>, data_same: bool) -> &str {
        if data_same {
            return &self.out;
        }
        //? Make room for new characters on graph
        if !self.tty_mode {
            self.current = !self.current;
        }
        for row in &mut self.graphs[usize::from(self.current)] {
            let first = row.chars().next().map_or(0, char::len_utf8);
            let cell = if self.height == 1 && row.starts_with("\x1b[") {
                if row.as_bytes()[3] == b'C' {
                    4 // a blank: Mv::r(1)
                } else {
                    row.find('m').map_or(0, |m| m + 4) // a color, then a 3-byte symbol
                }
            } else {
                first
            };
            row.drain(..cell);
        }
        self.create(theme, data, data.len() as i64 - 1);
        &self.out
    }

    /// Return string representation of graph
    #[cfg(test)]
    pub fn get(&self) -> &str {
        &self.out
    }
}

#[cfg(test)]
mod tests {
    //! Every row of tests/golden/graph.tsv is what btop v1.4.8's own code returned (tools/golden/graph_probe.cpp).
    use super::*;

    /// A counter of the kernel that jumps makes a speed that no machine has: C++ goes round there, and so does rtop
    #[test]
    fn a_value_too_large_goes_round() {
        let cfg = Config::new();
        let style = GraphStyle {
            max_value: 1000,
            offset: 1,
            ..Default::default()
        };
        let mut graph = Graph::new(&probe_theme(), &cfg, (5, 1), "", &[0, 1].into(), style);
        for (value, percent) in [
            (499, 50),
            (i64::MAX / 100, 0),
            (i64::MAX, 0),
            (i64::MAX / 50, 0),
            (i64::MAX / 40, 100),
        ] {
            assert_eq!(graph.percent(value), percent, "{value}");
        }
        graph.max_value = 0;
        assert_eq!(graph.percent(i64::MAX), i64::MAX);
    }

    fn probe_theme() -> Theme {
        let mut theme = Theme::new();
        theme
            .colors
            .insert("meter_bg".into(), "\x1b[48;5;9m".into());
        theme.gradients.insert(
            "cpu".into(),
            (0..=100).map(|i| format!("\x1b[38;5;{i}m")).collect(),
        );
        theme.reset = "\x1b[0m".into();
        theme
    }

    fn numbers(csv: &str) -> VecDeque<i64> {
        csv.split_terminator(',')
            .map(|v| v.parse().unwrap())
            .collect()
    }

    /// The meter or graph calls of one golden row, joined as the probe joins them
    fn replay(theme: &Theme, f: &[&str]) -> String {
        let int = |i: usize| f[i].parse::<i32>().unwrap();
        if f[0] == "meter" {
            let mut meter = Meter::new(int(1), "cpu", f[2] == "1");
            let first = meter.draw(theme, int(3)).to_string();
            assert_eq!(meter.draw(theme, int(3)), first, "cached");
            return first;
        }
        let mut cfg = Config::new();
        cfg.set_s("graph_symbol", f[1]);
        cfg.set_b("tty_mode", f[2] == "1");
        let style = GraphStyle {
            symbol: f[3],
            invert: f[7] == "1",
            no_zero: f[8] == "1",
            max_value: f[9].parse().unwrap(),
            offset: f[10].parse().unwrap(),
        };
        let (width, mut data) = (int(4), numbers(f[11]));
        let mut graph = Graph::new(theme, &cfg, (width, int(5)), f[6], &data, style);
        let mut outs = vec![graph.get().to_string()];
        for value in numbers(f[12]) {
            data.push_back(value);
            if data.len() as i32 > width * 2 {
                data.pop_front();
            }
            outs.push(graph.update(theme, &data, false).to_string());
            assert_eq!(
                graph.update(theme, &data, true),
                outs[outs.len() - 1],
                "data_same"
            );
        }
        outs.join("|")
    }

    #[test]
    fn matches_btops_own_output() {
        let theme = probe_theme();
        let (mut rows, mut wrong) = (0, Vec::new());
        for line in include_str!("../tests/golden/graph.tsv").lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            let (expected, call) = fields.split_last().unwrap();
            let got = replay(&theme, call).replace('\x1b', "\\e");
            rows += 1;
            if got != *expected {
                wrong.push(format!("{call:?}\n  btop {expected}\n  rtop {got}"));
            }
        }
        assert!(rows > 1000, "only {rows} golden rows");
        assert!(
            wrong.is_empty(),
            "{} of {rows} differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(8)].join("\n")
        );
    }
}
