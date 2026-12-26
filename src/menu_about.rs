// rtop's own (not ported). Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The panel behind rtop's version: how long it runs and what it uses. It has a place in every window that has one for a box.

use std::time::Duration;

use super::look::key_help;
use super::{Menu, MenuCtx, Ret};
use crate::draw::{Env, create_box};
use crate::tools::{fx, mv, ulen, uresize};
use crate::usage::Facts;

const TITLE: &str = concat!("rtop v", env!("CARGO_PKG_VERSION"));
const WIDTH: i32 = 50;
/// Below it the values are the short ones
const NARROW: i32 = 46;
const LABEL: i32 = 10;

/// <seconds> to the second while it runs for less than a day
fn running(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours, minutes) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, _) => format!("{minutes} min {} s", seconds % 60),
        (0, ..) => format!("{hours} h {minutes} min {} s", seconds % 60),
        _ => format!("{days} d {hours} h {minutes} min"),
    }
}

/// 1234567 as 1,234,567
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn used(time: Duration) -> String {
    if time < Duration::from_secs(100) {
        format!("{:.1} s", time.as_secs_f64())
    } else {
        running(time.as_secs())
    }
}

/// Label, value and the short value, what matters most first: a low window shows the first ones
fn rows(facts: &Facts) -> [(&'static str, String, String); 6] {
    let mega = |bytes: u64| format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0);
    let (average, updates) = (facts.average, grouped(facts.updates));
    let (cpu, cpu_short) = match facts.share {
        Some(now) => (
            format!("{now:.1}% of a core, {average:.1}% on average"),
            format!("{now:.1}%, average {average:.1}%"),
        ),
        None => (
            format!("{average:.1}% of a core"),
            format!("{average:.1}% of a core"),
        ),
    };
    let each = facts.update.as_secs_f64() * 1000.0;
    let (memory, peak) = (mega(facts.memory), mega(facts.peak));
    [
        ("Running", running(facts.seconds), running(facts.seconds)),
        ("CPU", cpu, cpu_short),
        (
            "Memory",
            format!("{memory}, {peak} at most"),
            format!("{memory}, max {peak}"),
        ),
        (
            "Updates",
            format!("{updates}, {each:.1} ms of CPU each"),
            format!("{updates}, {each:.1} ms each"),
        ),
        ("CPU time", used(facts.cpu_time), used(facts.cpu_time)),
        (
            "Process",
            format!("pid {}, {} threads", facts.pid, facts.threads),
            format!("{}, {} threads", facts.pid, facts.threads),
        ),
    ]
}

fn panel(env: &Env, facts: &Facts) -> String {
    let th = env.theme;
    let rows = rows(facts);
    let (screen_width, screen_height) = (env.term_width, env.term_height);
    // only a window without boxes can be so small that it has no room for a frame
    if screen_width < 20 || screen_height < 3 {
        let text = uresize(&running(facts.seconds), screen_width.max(0) as usize);
        return format!("{}{}{text}{}", mv::to(1, 1), th.c("main_fg"), th.reset);
    }
    let count = rows.len() as i32;
    // an empty row above and below, where there is room
    let gap = i32::from(screen_height >= count + 6);
    let width = WIDTH.min(screen_width);
    let height = (count + 2 + 2 * gap).min(screen_height);
    let x = (screen_width - width) / 2 + 1;
    let y = (screen_height - height) / 2 + 1;
    let hi = th.c("hi_fg");
    let mut out = create_box(env, x, y, width, height, hi, true, TITLE, "", 0);
    let indent = if width < NARROW { 2 } else { 3 };
    let room = width - indent - LABEL - 1;
    let shown = (height - 2 - 2 * gap) as usize;
    for (i, (label, long, short)) in rows.iter().take(shown).enumerate() {
        let value = if width < NARROW || ulen(long) as i32 > room {
            short
        } else {
            long
        };
        out += &format!(
            "{}{}{}{label}{}{}{}{}",
            mv::to(y + 1 + gap + i as i32, x + indent),
            th.c("title"),
            fx::B,
            fx::UB,
            mv::to(y + 1 + gap + i as i32, x + indent + LABEL),
            th.c("main_fg"),
            uresize(value, room.max(0) as usize)
        );
    }
    out += &key_help(th, (x + width - 1, y + height - 1), &[("esc", "close")]);
    out + &th.reset
}

impl Menu {
    /// Its keys; an empty one, which comes each second, shows the numbers of now
    pub(super) fn about(&mut self, ctx: &mut MenuCtx, key: &str) -> Ret {
        if !self.redraw {
            match key {
                "" => {}
                "escape" | "q" | "v" | "about" | "enter" | "space" | "backspace"
                | "mouse_click" => return Ret::Closed,
                _ => return Ret::NoChange,
            }
        }
        let facts = ctx.usage.facts();
        self.about_second = facts.seconds;
        let out = panel(ctx.env, &facts);
        self.show_overlay(ctx.env, out);
        Ret::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::shared::Shared;
    use crate::theme::Theme;

    fn facts() -> Facts {
        Facts {
            seconds: 86399,
            share: Some(100.04),
            average: 99.96,
            cpu_time: Duration::from_millis(98_760),
            memory: 1_234_567_890,
            peak: 1_234_567_890,
            updates: 12_345_678,
            update: Duration::from_micros(123_456),
            pid: 4_194_304,
            threads: 12,
        }
    }

    /// The screen after <out>; every character must have its place on it
    fn screen(out: &str, width: usize, height: usize) -> Vec<String> {
        let mut cells = vec![vec![' '; width]; height];
        let (mut row, mut col) = (1, 1);
        let mut rest = out.chars();
        while let Some(c) = rest.next() {
            if c != '\x1b' {
                assert!(
                    (1..=height).contains(&row) && (1..=width).contains(&col),
                    "{c:?} at {row};{col} of {width}x{height}"
                );
                cells[row - 1][col - 1] = c;
                col += 1;
                continue;
            }
            assert_eq!(rest.next(), Some('['));
            let mut code = String::new();
            let end = loop {
                match rest.next().unwrap() {
                    c if c.is_ascii_alphabetic() => break c,
                    c => code.push(c),
                }
            };
            match end {
                'f' | 'H' => {
                    let (r, c) = code.split_once(';').unwrap();
                    (row, col) = (r.parse().unwrap(), c.parse().unwrap());
                }
                'C' => col += code.parse::<usize>().unwrap(),
                'm' => {}
                other => panic!("unknown code {other}"),
            }
        }
        cells.iter().map(|r| r.iter().collect()).collect()
    }

    fn drawn(width: i32, height: i32) -> Vec<String> {
        let cfg = Config::new();
        let mut theme = Theme::new();
        theme.set_theme(&cfg);
        let env = Env {
            cfg: &cfg,
            theme: &theme,
            shared: &Shared::default(),
            term_width: width,
            term_height: height,
        };
        let out = panel(&env, &facts());
        screen(&out, width as usize, height as usize)
    }

    #[test]
    fn it_has_room_in_every_window() {
        for width in 1..=130 {
            for height in 1..=45 {
                let text = drawn(width, height).join("\n");
                let time = "23 h 59 min 59 s";
                let whole = if width < 30 { "23 h" } else { time };
                assert!(
                    width < 4 || text.contains(whole),
                    "{width}x{height}\n{text}"
                );
                // no box is smaller than this
                if width >= 36 && height >= 6 {
                    for part in [TITLE, "100.0%", "1177.4 MB", "12,345,678", "esc close"] {
                        assert!(text.contains(part), "{part}, {width}x{height}\n{text}");
                    }
                }
                if width >= 80 && height >= 24 {
                    for part in [
                        "100.0% of a core, 100.0% on average",
                        "1177.4 MB, 1177.4 MB at most",
                        "12,345,678, 123.5 ms of CPU each",
                        "98.8 s",
                        "pid 4194304, 12 threads",
                    ] {
                        assert!(text.contains(part), "{part}, {width}x{height}\n{text}");
                    }
                }
            }
        }
    }

    #[test]
    fn times_and_numbers() {
        for (seconds, text) in [
            (0, "0 s"),
            (59, "59 s"),
            (60, "1 min 0 s"),
            (7384, "2 h 3 min 4 s"),
            (86400, "1 d 0 h 0 min"),
            (1_000_000, "11 d 13 h 46 min"),
        ] {
            assert_eq!(running(seconds), text);
        }
        for (number, text) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(grouped(number), text);
        }
        assert_eq!(used(Duration::from_millis(1240)), "1.2 s");
        assert_eq!(used(Duration::from_secs(100)), "1 min 40 s");
    }
}
