// rtop's own look for the menus (rtop, Apache-2.0; original, not ported)

//! Visible sections, easy on the eyes, and less black.
//! The menus stand on surfaces mixed from the theme's own background and text colours, so every theme keeps its
//! character. btop's menus are drawn as they are for a comparison (`looks_like_btop`) and in tty mode, which has 16 colours.

use crate::draw::{Env, symbols};
use crate::theme::{Theme, dec_to_color};
use crate::tools::{fx, mv, ulen};

/// The colours of the surfaces, as escape strings
pub(super) struct Look {
    /// Under everything in a menu
    pub panel: String,
    /// Every second entry of a list
    pub stripe: String,
    /// The logo's rows and the row of sections
    pub bar: String,
    /// The text beside a list
    pub side: String,
    /// A value that is on, one that is off, and any other
    pub on: String,
    pub off: String,
    pub value: String,
}

impl Look {
    /// None where the menus are btop's
    pub fn new(env: &Env, own: bool) -> Option<Self> {
        if !own || env.cfg.get_b("tty_mode") {
            return None;
        }
        let th = env.theme;
        let known = |name: &str| th.rgbs.get(name).copied().filter(|rgb| rgb[0] >= 0);
        let text = known("main_fg")?;
        // the terminal's own background is not known: dark under light text, and the other way round
        let light_text = text.iter().sum::<i32>() > 3 * 127;
        let back = known("main_bg").unwrap_or(if light_text { [0; 3] } else { [255; 3] });
        let lowcolor = env.cfg.get_b("lowcolor");
        let mix = |percent: i32, depth: &str| {
            let [r, g, b] = [0, 1, 2].map(|i| back[i] + (text[i] - back[i]) * percent / 100);
            dec_to_color(r, g, b, lowcolor, depth)
        };
        let named = |name: &str| match th.colors.get(name) {
            Some(color) if !color.is_empty() => color.clone(),
            _ => th.c("main_fg").to_string(),
        };
        Some(Self {
            panel: mix(16, "bg"),
            stripe: mix(21, "bg"),
            bar: mix(30, "bg"),
            side: mix(11, "bg"),
            on: named("cpu_start"),
            off: mix(62, "fg"),
            value: named("cpu_mid"),
        })
    }

    /// A menu on its panel: wherever it goes back to the theme's colours, it goes back to the panel's. What is drawn after
    /// the menu finds the theme's again
    pub fn paint(&self, th: &Theme, menu: &str) -> String {
        let base = format!("{}{}", th.reset, self.panel);
        format!("{}{}", menu.replace(&th.reset, &base), th.reset)
    }
}

/// An empty area in the colour <back>, which stays set
pub(super) fn area(back: &str, (x, y): (i32, i32), (width, height): (i32, i32)) -> String {
    let row = " ".repeat(width.max(0) as usize);
    let rows = (y..y + height).map(|at| mv::to(at, x) + &row);
    back.to_string() + &rows.collect::<String>()
}

/// Keys and what they do, on the lower edge of a box that ends in column <right>
pub(super) fn key_help(th: &Theme, (right, y): (i32, i32), keys: &[(&str, &str)]) -> String {
    let (hi, main) = (th.c("hi_fg"), th.c("main_fg"));
    let width: usize = keys.iter().map(|(k, what)| ulen(k) + ulen(what) + 3).sum();
    let mut out = format!(
        "{}{hi}{}",
        mv::to(y, right - width as i32 - 1),
        symbols::TITLE_LEFT_DOWN
    );
    for (i, (key, what)) in keys.iter().enumerate() {
        let gap = if i == 0 { "" } else { "  " };
        out += &format!("{gap}{}{hi}{key}{} {main}{what}", fx::B, fx::UB);
    }
    out + hi + symbols::TITLE_RIGHT_DOWN
}
