// Port of `optionsMenu` from btop_menu.cpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The options menu, a child module of menu.rs. btop's `optionsMenu` statics are [`State`]. `options_step` does
//! what needs the config and the theme; what needs the rest of the program comes back as [`Effects`], which
//! `App::options_menu` carries out in btop's order.

use std::path::Path;

use super::{BoxTypes, Menu, Menus, MsgBox, MsgReturn, Ret};
use crate::App;
use crate::config::Config;
use crate::config_options::{Category, Choices, OptionDef, OptionType, categories};
use crate::draw::{Banner, Env, banner_gen, create_box, symbols};
use crate::input::MouseLoc;
use crate::shared::{GPU_SUPPORT, Shared};
use crate::text_edit::TextEdit;
use crate::theme::{Theme, ThemeEntry};
use crate::tools::{
    Term, capitalize, cjust, cout, fx, mv, repeat, s_replace, term, ulen, uresize, utf_cjust,
};

/// Where btop would find its own themes. rtop's are embedded; this is the path it writes for one that a user's
/// theme of the same name shadows.
const THEME_DIR: &str = "/usr/share/btop/themes";

/// btop's `selPred`: what can be done with the selected option
#[derive(Clone, Copy, Default, Debug)]
struct Pred {
    int: bool,
    boolean: bool,
    string: bool,
    two_d: bool,
    browsable: bool,
    editable: bool,
}

/// `optionsMenu`'s statics
#[derive(Default)]
pub(super) struct State {
    y: i32,
    x: i32,
    height: i32,
    page: i32,
    pages: i32,
    selected: i32,
    select_max: i32,
    item_height: i32,
    selected_cat: i32,
    max_items: i32,
    editing: bool,
    editor: TextEdit,
    warnings: String,
    pred: Pred,
}

/// What the options menu reads and changes
struct OptionsCtx<'a> {
    pub cfg: &'a mut Config,
    pub theme: &'a mut Theme,
    pub shared: &'a Shared,
    pub term: &'a Term,
    pub banner: &'a mut Banner,
    /// `Input::mouse_pos`
    pub mouse_pos: [i32; 2],
}

impl OptionsCtx<'_> {
    fn env(&self) -> Env<'_> {
        Env {
            cfg: self.cfg,
            theme: self.theme,
            shared: self.shared,
            term_width: self.term.width,
            term_height: self.term.height,
        }
    }
}

/// What the rest of the program has to do after a key
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Effects {
    /// `Draw::update_clock(true)`
    pub clock: bool,
    /// `Cpu::core_mapping = Cpu::get_core_mapping()`
    pub core_map: bool,
    /// Turn the mouse reports on or off
    pub mouse: Option<bool>,
    pub theme_refresh: bool,
    pub screen_redraw: bool,
    pub recollect: bool,
}

fn category(index: i32) -> &'static Category {
    categories()
        .nth(index as usize)
        .expect("selected_cat is a category")
}

fn option_at(cat: i32, index: i32) -> &'static OptionDef {
    category(cat)
        .entries()
        .nth(index as usize)
        .expect("the selection is an option")
}

fn theme_path(entry: &ThemeEntry) -> String {
    match entry {
        ThemeEntry::Builtin(n) => n.to_string(),
        ThemeEntry::File(p) => p.to_string_lossy().into_owned(),
        ThemeEntry::Embedded(n, _) => format!("{THEME_DIR}/{n}"),
    }
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether left and right start from this theme
fn theme_is(entry: &ThemeEntry, current: &str) -> bool {
    let path = theme_path(entry);
    if path == current || file_name(&path) == current {
        return true;
    }
    // A btop.conf names btop's own themes by the path they have there
    matches!(entry, ThemeEntry::Embedded(n, _) if file_name(current) == *n
        && Path::new(current).parent().is_some_and(|p| p.ends_with("share/btop/themes")))
}

/// The number that goes with the name of a theme: the looser match btop uses to count
fn theme_number(themes: &[ThemeEntry], current: &str) -> usize {
    let absolute = Path::new(current).is_absolute();
    themes
        .iter()
        .position(|entry| {
            let path = theme_path(entry);
            let file = file_name(&path);
            path == current
                || file == current
                || stem(&path) == current
                || (absolute && file_name(current) == file)
        })
        .unwrap_or(themes.len())
}

/// The values of a list option (btop's `optionsList`), themes aside
fn choices(option: &OptionDef, shared: &Shared) -> Vec<String> {
    let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
    match option.choices() {
        Choices::List(list) => owned(list),
        Choices::CpuFields => shared.available_fields.clone(),
        // macOS finds no sensors to pick between, and no batteries by name
        Choices::CpuSensors | Choices::Batteries => owned(&["Auto"]),
        Choices::Themes | Choices::Free => Vec::new(),
    }
}

/// btop's `v_index`: the size of the list if the value is not in it
fn index_of(list: &[String], value: &str) -> usize {
    list.iter().position(|v| v == value).unwrap_or(list.len())
}

impl Menu {
    /// `optionsMenu`
    fn options_step(&mut self, ctx: &mut OptionsCtx, key: &str) -> (Ret, Effects) {
        let mut effects = Effects::default();
        let tty_mode = ctx.cfg.get_b("tty_mode");
        let vim_keys = ctx.cfg.get_b("vim_keys");
        if self.options.max_items == 0 {
            self.options.max_items = categories()
                .map(|c| c.entries().count() as i32)
                .max()
                .unwrap_or(0);
        }
        if self.bg.is_empty() {
            self.options.page = 0;
            self.options.selected = 0;
            self.options.selected_cat = 0;
            self.redraw = true;
            ctx.theme.update_themes();
        }
        let mut retval = Ret::Changed;

        //? Draw background if needed else process input
        if self.redraw {
            self.options_background(ctx);
        } else if !self.options.warnings.is_empty() && !key.is_empty() {
            if matches!(
                self.message_box.input(key),
                MsgReturn::OkYes | MsgReturn::NoEsc
            ) {
                self.options.warnings.clear();
                self.message_box = MsgBox::default();
                self.mouse_mappings.remove("button1");
                self.mouse_mappings.remove("button2");
            }
        } else if self.options.editing && !key.is_empty() {
            if matches!(key, "escape" | "mouse_click") {
                self.options.editor.text.clear();
                self.options.editing = false;
            } else if key == "enter" {
                self.options_commit(ctx, &mut effects);
            } else if !self.options.editor.command(key) {
                retval = Ret::NoChange;
            }
        } else if key == "mouse_click" {
            let [mouse_x, mouse_y] = ctx.mouse_pos;
            let st = &mut self.options;
            if mouse_x < st.x
                || mouse_x > st.x + 80
                || mouse_y < st.y + 6
                || mouse_y > st.y + 6 + st.height
            {
                return (Ret::Closed, effects);
            } else if mouse_x < st.x + 30 && mouse_y > st.y + 8 {
                let m_select = (f64::from(mouse_y - st.y - 8) / 2.0).ceil() as i32 - 1;
                if st.selected != m_select {
                    st.selected = m_select;
                } else if st.pred.editable {
                    self.options_edit(ctx);
                } else {
                    retval = Ret::NoChange;
                }
            }
        } else if matches!(key, "enter" | "e" | "E") && self.options.pred.editable {
            self.options_edit(ctx);
        } else if matches!(key, "escape" | "q" | "o" | "backspace") {
            return (Ret::Closed, effects);
        } else if matches!(key, "down" | "mouse_scroll_down") || (vim_keys && key == "j") {
            let st = &mut self.options;
            st.selected += 1;
            if st.selected > st.select_max || st.selected >= st.item_height {
                if st.page < st.pages - 1 {
                    st.page += 1;
                } else if st.pages > 1 {
                    st.page = 0;
                }
                st.selected = 0;
            }
        } else if matches!(key, "up" | "mouse_scroll_up") || (vim_keys && key == "k") {
            let st = &mut self.options;
            st.selected -= 1;
            if st.selected < 0 {
                if st.page > 0 {
                    st.page -= 1;
                } else if st.pages > 1 {
                    st.page = st.pages - 1;
                }
                st.selected = st.item_height - 1;
            }
        } else if self.options.pages > 1 && key == "page_down" {
            let st = &mut self.options;
            st.page += 1;
            if st.page >= st.pages {
                st.page = 0;
            }
            st.selected = 0;
        } else if self.options.pages > 1 && key == "page_up" {
            let st = &mut self.options;
            st.page -= 1;
            if st.page < 0 {
                st.page = st.pages - 1;
            }
            st.selected = 0;
        } else if key == "tab" || key == "shift_tab" {
            let st = &mut self.options;
            let count = categories().count() as i32;
            let step = if key == "tab" { 1 } else { count - 1 };
            st.selected_cat = (st.selected_cat + step) % count;
            st.page = 0;
            st.selected = 0;
        } else if matches!(key, "1" | "2" | "3" | "4" | "5")
            || (GPU_SUPPORT && key == "6")
            || key.starts_with("select_cat_")
        {
            let st = &mut self.options;
            st.selected_cat = key.bytes().last().map_or(0, |b| i32::from(b) - 48 - 1);
            st.page = 0;
            st.selected = 0;
        } else if matches!(key, "left" | "right") || (vim_keys && matches!(key, "h" | "l")) {
            let forward = key == "right" || (vim_keys && key == "l");
            if !self.options_step_value(ctx, forward, &mut effects) {
                retval = Ret::NoChange;
            }
        } else {
            retval = Ret::NoChange;
        }

        if retval == Ret::Changed {
            self.options_draw(ctx, tty_mode);
        }

        let ret = if self.redraw { Ret::Changed } else { retval };
        (ret, effects)
    }

    fn options_background(&mut self, ctx: &mut OptionsCtx) {
        self.mouse_mappings.clear();
        let st = &mut self.options;
        st.pred = Pred::default();
        st.y = 1.max(ctx.term.height / 2 - 3 - st.max_items);
        st.x = ctx.term.width / 2 - 39;
        st.height = (ctx.term.height - 7).min(st.max_items * 2 + 4);
        if st.height % 2 != 0 {
            st.height -= 1;
        }
        let (x, y, height) = (st.x, st.y, st.height);
        let env = Env {
            cfg: ctx.cfg,
            theme: ctx.theme,
            shared: ctx.shared,
            term_width: ctx.term.width,
            term_height: ctx.term.height,
        };
        let th = env.theme;
        let (hi, div) = (th.c("hi_fg"), th.c("div_line"));
        let mut bg = banner_gen(ctx.banner, &env, y, 0, true, false);
        let title = format!("{hi}tab{}{}", th.c("main_fg"), symbols::RIGHT);
        bg += &create_box(&env, x, y + 6, 78, height, hi, true, &title, "", 0);
        bg += &format!(
            "{}{hi}{}{div}{}{}{}{hi}{}{}{}{div}",
            mv::to(y + 8, x),
            symbols::DIV_LEFT,
            repeat(symbols::H_LINE, 29),
            symbols::DIV_UP,
            repeat(symbols::H_LINE, 78 - 32),
            symbols::DIV_RIGHT,
            mv::to(y + 6 + height - 1, x + 30),
            symbols::DIV_DOWN,
        );
        for i in 0..height - 4 {
            bg += &mv::to(y + 9 + i, x + 30);
            bg += symbols::V_LINE;
        }
        self.bg = bg;
    }

    /// `mouseEnter:` start typing a new value for the selected option
    fn options_edit(&mut self, ctx: &OptionsCtx) {
        let st = &mut self.options;
        let option = option_at(st.selected_cat, st.item_height * st.page + st.selected);
        st.editor = TextEdit::new(ctx.cfg.get_as_string(option.name), st.pred.int);
        st.editing = true;
        self.mouse_mappings.clear();
    }

    /// Enter while typing: take the value if it is valid, else say why not
    fn options_commit(&mut self, ctx: &mut OptionsCtx, effects: &mut Effects) {
        let st = &mut self.options;
        let name = option_at(st.selected_cat, st.item_height * st.page + st.selected).name;
        let text = std::mem::take(&mut st.editor.text);
        if st.pred.string && ctx.cfg.string_valid(name, &text, ctx.term, ctx.shared) {
            ctx.cfg.set_s(name, &text);
            if name == "custom_cpu_name" || name.starts_with("custom_gpu_name") {
                effects.screen_redraw = true;
            } else if matches!(name, "shown_boxes" | "presets") {
                effects.screen_redraw = true;
                ctx.cfg.current_preset = None;
            } else if name == "clock_format" {
                effects.clock = true;
                effects.screen_redraw = true;
            } else if name == "cpu_core_map" {
                effects.core_map = true;
            }
        } else if st.pred.int && ctx.cfg.int_valid(name, &text) {
            ctx.cfg.set_i(name, crate::config::stoi(&text).unwrap_or(0));
        } else {
            st.warnings = ctx.cfg.valid_error.clone();
        }
        st.editing = false;
    }

    /// Left and right: flip, step or choose. False if the option has none of these
    fn options_step_value(
        &mut self,
        ctx: &mut OptionsCtx,
        forward: bool,
        effects: &mut Effects,
    ) -> bool {
        let st = &mut self.options;
        let option = option_at(st.selected_cat, st.item_height * st.page + st.selected);
        let name = option.name;
        if st.pred.int {
            let step = if name == "update_ms" { 100 } else { 1 };
            let value = i64::from(ctx.cfg.get_i(name)) + if forward { step } else { -step };
            if ctx.cfg.int_valid(name, &value.to_string()) {
                ctx.cfg.set_i(name, value as i32);
            } else {
                st.warnings = ctx.cfg.valid_error.clone();
            }
        } else if st.pred.boolean {
            let cfg = &mut *ctx.cfg;
            cfg.flip(name);
            effects.screen_redraw = true;

            //? Special handling for options that need additional action
            match name {
                "truecolor" => {
                    effects.theme_refresh = true;
                    cfg.flip("lowcolor");
                }
                "force_tty"
                    if !(cfg!(target_os = "linux")
                        && ctx.term.current_tty.starts_with("/dev/tty")) =>
                {
                    effects.theme_refresh = true;
                    let force = cfg.get_b("force_tty");
                    cfg.set_b("tty_mode", force);
                }
                "rounded_corners" | "theme_background" => effects.theme_refresh = true,
                // btop unpauses the runner here; calc_sizes does it for every flip
                "background_update" => {}
                "base_10_sizes" => effects.recollect = true,
                "save_config_on_exit" if !cfg.get_b("save_config_on_exit") => {
                    let old_write_new = cfg.write_new;
                    cfg.write_new = true;
                    cfg.write();
                    cfg.write_new = old_write_new;
                }
                "disable_mouse" => effects.mouse = Some(!cfg.get_b("disable_mouse")),
                _ => {}
            }
        } else if st.pred.browsable {
            let themes = option.choices() == Choices::Themes;
            let list = if themes {
                ctx.theme.themes.iter().map(theme_path).collect()
            } else {
                choices(option, ctx.shared)
            };
            if list.is_empty() {
                return true;
            }
            let current = ctx.cfg.get_s(name);
            let found = if themes {
                let themes = &ctx.theme.themes;
                themes
                    .iter()
                    .position(|t| theme_is(t, current))
                    .unwrap_or(themes.len())
            } else {
                index_of(&list, current)
            };
            let last = list.len() - 1;
            let i = if forward {
                if found >= last { 0 } else { found + 1 }
            } else {
                found.checked_sub(1).unwrap_or(last)
            };

            if themes {
                //? A theme that another of the same file name shadows is written with its path
                let file = file_name(&list[i]);
                let first = list.iter().position(|p| file_name(p) == file);
                ctx.cfg
                    .set_s(name, if first == Some(i) { &file } else { &list[i] });
                effects.theme_refresh = true;
            } else {
                ctx.cfg.set_s(name, &list[i]);
                if name == "base_10_bitrate" {
                    effects.recollect = true;
                } else if matches!(name, "proc_sorting" | "cpu_sensor" | "show_gpu_info")
                    || name.starts_with("graph_symbol")
                    || name.starts_with("cpu_graph_")
                {
                    effects.screen_redraw = true;
                } else if name == "disable_presets" && list[i] != "Off" {
                    ctx.cfg.current_preset = None;
                }
            }
        } else {
            return false;
        }
        true
    }

    fn options_draw(&mut self, ctx: &mut OptionsCtx, tty_mode: bool) {
        let st = &mut self.options;
        let options: Vec<&'static OptionDef> = category(st.selected_cat).entries().collect();
        let count = options.len() as i32;
        let mut out = self.bg.clone();
        // btop divides by these; a terminal too low for one item would make them 0 or less
        st.item_height = count.min((st.height - 4) / 2).max(1);
        st.pages = (f64::from(count) / f64::from(st.item_height)).ceil() as i32;
        st.page = st.page.min(st.pages - 1);
        st.select_max = (st.item_height - 1).min(count - 1 - st.item_height * st.page);
        st.selected = st.selected.min(st.select_max);

        //? Get variable properties for currently selected option
        let first = 0.max(st.item_height * st.page);
        let current = options[(first + st.selected) as usize];
        let kind = current.kind();
        let string = kind == OptionType::String;
        let browsable = string && current.choices() != Choices::Free;
        st.pred = Pred {
            int: kind == OptionType::Int,
            boolean: kind == OptionType::Bool,
            string,
            two_d: !string,
            browsable,
            editable: !browsable && (string || kind == OptionType::Int),
        };
        let pred = st.pred;
        let (x, y, height) = (st.x, st.y, st.height);
        let th: &Theme = ctx.theme;
        let (hi, title, main) = (th.c("hi_fg"), th.c("title"), th.c("main_fg"));

        //? Category buttons
        out += &mv::to(y + 7, x + 4);
        let (tab_width, gap) = if GPU_SUPPORT { (12, 7) } else { (15, 10) };
        for (i, cat) in categories().enumerate() {
            let name = cat.name;
            out += fx::B;
            out += &if i as i32 == st.selected_cat {
                format!("{hi}[{title}{name}{hi}]")
            } else {
                format!("{hi}{}{title}{name} ", i + 1)
            };
            out += &mv::r(gap);
            let button = format!("select_cat_{}", i + 1);
            if !st.editing {
                self.mouse_mappings.entry(button).or_insert_with(|| {
                    MouseLoc::new(y + 6, x + 2 + tab_width * i as i32, 3, tab_width)
                });
            }
        }
        if st.pages > 1 {
            out += &format!(
                "{}{hi}{}{}{}{title} page {}/{} {hi}{}{}{}",
                mv::to(y + 6 + height - 1, x + 2),
                symbols::TITLE_LEFT_DOWN,
                fx::B,
                symbols::UP,
                st.page + 1,
                st.pages,
                symbols::DOWN,
                fx::UB,
                symbols::TITLE_RIGHT_DOWN
            );
        }

        //? Option name and value
        let mut cy = y + 9;
        let shown = options.iter().skip(first as usize);
        for (c, option) in shown.take(st.item_height as usize).enumerate() {
            let selected = c as i32 == st.selected;
            let name = option.name;
            let value = if name == "color_theme" {
                stem(ctx.cfg.get_s(name))
            } else {
                ctx.cfg.get_as_string(name)
            };

            let mut idx_str = String::new();
            if selected && pred.browsable {
                let (idx, len) = if name == "color_theme" {
                    let themes = &ctx.theme.themes;
                    (theme_number(themes, ctx.cfg.get_s(name)), themes.len())
                } else {
                    let list = choices(option, ctx.shared);
                    (index_of(&list, &value), list.len())
                };
                idx_str = format!(" {}/{len}", idx + 1);
            }

            out += &mv::to(cy, x + 1);
            cy += 1;
            if selected {
                out += th.c("selected_bg");
                out += th.c("selected_fg");
            } else {
                out += title;
            }
            out += fx::B;
            let label = capitalize(&s_replace(name, "_", " "));
            out += &cjust(&format!("{label}{idx_str}"), 29);
            out += &mv::to(cy, x + 1);
            cy += 1;
            if !selected {
                out += main;
            }
            out += fx::UB;
            out += "  ";
            out += &if selected && st.editing {
                utf_cjust(&st.editor.render(24), 34, false)
            } else {
                utf_cjust(&value, 25, false)
            };
            out += "  ";

            if !selected {
                continue;
            }
            if !st.editing && (pred.two_d || pred.browsable) {
                out += &format!(
                    "{}{}{}{}{}",
                    fx::B,
                    mv::to(cy - 1, x + 2),
                    symbols::LEFT,
                    mv::to(cy - 1, x + 28),
                    symbols::RIGHT
                );
                self.mouse_mappings
                    .insert("left".into(), MouseLoc::new(cy - 2, x, 2, 5));
                self.mouse_mappings
                    .insert("right".into(), MouseLoc::new(cy - 2, x + 25, 2, 5));
            }
            if pred.editable {
                let shift = if !st.editing && pred.int { 2 } else { 0 };
                out += fx::B;
                out += &mv::to(cy - 1, x + 28 - shift);
                out += if tty_mode { "E" } else { symbols::ENTER };
            }
            //? Description of selected option
            out += &th.reset;
            out += title;
            out += fx::B;
            for (cyy, desc) in (y + 9..).zip(option.description()) {
                if cyy == y + 10 {
                    out += main;
                    out += fx::UB;
                } else if cyy > y + height + 4 {
                    break;
                }
                out += &mv::to(cyy, x + 32);
                out += desc;
            }
        }

        if !st.warnings.is_empty() {
            let content = [uresize(&st.warnings, 74)];
            let width = 78.min(ulen(&st.warnings) as i32 + 10);
            let env = ctx.env();
            self.message_box = MsgBox::new(&env, width, BoxTypes::Ok, &content, "warning");
            out += &self.message_box.draw(&env, &mut self.mouse_mappings);
        }

        out += &th.reset;
        self.overlay = out;
    }
}

impl App {
    fn options_step(&mut self, key: &str) -> (Ret, Effects) {
        let mut ctx = OptionsCtx {
            cfg: &mut self.cfg,
            theme: &mut self.theme,
            shared: &self.shared,
            term: &self.term,
            banner: &mut self.draw.banner,
            mouse_pos: self.input.mouse_pos,
        };
        self.menu.options_step(&mut ctx, key)
    }

    /// `Menu::process` while the options menu is the current one
    pub(crate) fn options_menu(&mut self) {
        let key = std::mem::take(&mut self.menu.pending_key);
        let (mut ret, effects) = self.options_step(&key);

        if effects.clock {
            self.update_clock(true);
        }
        if effects.core_map
            && let Some(cpu) = self.cpu.as_mut()
        {
            #[cfg(target_os = "macos")]
            cpu.update_core_mapping(&self.cfg);
            #[cfg(target_os = "linux")]
            {
                cpu.core_mapping = cpu.get_core_mapping(&self.cfg);
            }
        }
        if let Some(on) = effects.mouse {
            cout(if on { term::MOUSE_ON } else { term::MOUSE_OFF });
        }
        let mut screen_redraw = effects.screen_redraw;
        let mut recollect = effects.recollect;
        if effects.theme_refresh {
            self.theme.set_theme(&self.cfg);
            let env = Env {
                cfg: &self.cfg,
                theme: &self.theme,
                shared: &self.shared,
                term_width: self.term.width,
                term_height: self.term.height,
            };
            banner_gen(&mut self.draw.banner, &env, 0, 0, false, true);
            screen_redraw = true;
            self.menu.redraw = true;
            self.options_step("");
        }
        if screen_redraw {
            let overlay = std::mem::take(&mut self.menu.overlay);
            let clock = std::mem::take(&mut self.draw.clock.out);
            self.calc_sizes();
            self.menu.overlay = overlay;
            self.draw.clock.out = clock;
            recollect = true;
        }
        if recollect {
            self.run("all", false, true);
            ret = Ret::NoChange;
        }

        // calc_sizes asks an open menu to redraw
        if self.menu.redraw {
            ret = Ret::Changed;
        }
        let paused = &mut self.runner.pause_output;
        match self.menu.settle(paused, Menus::Options, ret) {
            Some(action) => self.menu_action(action),
            None => self.menu_process(""),
        }
    }
}

#[cfg(test)]
#[path = "menu_options_tests.rs"]
mod tests;
