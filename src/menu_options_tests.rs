// Tests of menu_options.rs (rtop, Apache-2.0; original, not ported)

use super::*;
use crate::menu::{Action, MenuCtx};

struct Fixture {
    cfg: Config,
    theme: Theme,
    shared: Shared,
    term: Term,
    banner: Banner,
    menu: Menu,
}

impl Fixture {
    fn new(width: i32, height: i32) -> Self {
        let cfg = Config::new();
        let mut theme = Theme::new();
        theme.update_themes();
        theme.set_theme(&cfg);
        let mut term = Term::new();
        (term.width, term.height) = (width, height);
        let mut f = Self {
            cfg,
            theme,
            shared: Shared::m4_pro(),
            term,
            banner: Banner::default(),
            menu: Menu::new(),
        };
        let env = Env {
            cfg: &f.cfg,
            theme: &f.theme,
            shared: &f.shared,
            term_width: width,
            term_height: height,
        };
        let mut paused = false;
        let mut ctx = MenuCtx {
            env: &env,
            banner: &mut f.banner,
            pause_output: &mut paused,
            detailed_name: "",
            processes: &mut *crate::menu::processes(true),
            usage: &crate::usage::Usage::default(),
        };
        assert_eq!(f.menu.show(&mut ctx, Menus::Options, -1), Action::Options);
        f.key("");
        f.menu.redraw = false;
        f
    }

    fn key(&mut self, key: &str) -> (Ret, Effects) {
        self.click(key, [0, 0])
    }

    fn click(&mut self, key: &str, mouse_pos: [i32; 2]) -> (Ret, Effects) {
        let mut ctx = OptionsCtx {
            cfg: &mut self.cfg,
            theme: &mut self.theme,
            shared: &self.shared,
            term: &self.term,
            banner: &mut self.banner,
            mouse_pos,
        };
        self.menu.options_step(&mut ctx, key)
    }

    /// Select the option called `name`
    fn select(&mut self, name: &str) {
        for (cat, category) in categories().enumerate() {
            if let Some(index) = category.shown(self.menu.own).position(|o| o.name == name) {
                self.key(&format!("{}", cat + 1));
                for _ in 0..index {
                    self.key("down");
                }
                let st = &self.menu.options;
                let at = st.item_height * st.page + st.selected;
                assert_eq!(option_at(st.selected_cat, at, self.menu.own).name, name);
                return;
            }
        }
        panic!("no option {name}");
    }

    fn type_over(&mut self, text: &str) {
        self.key("enter");
        assert!(self.menu.options.editing);
        for _ in 0..80 {
            self.key("backspace");
        }
        for c in text.chars() {
            match c {
                ' ' => self.key("space"),
                c => self.key(&c.to_string()),
            };
        }
    }
}

#[test]
fn it_opens_on_the_first_option_with_the_category_buttons() {
    let f = Fixture::new(120, 40);
    let overlay = &f.menu.overlay;
    assert!(overlay.contains("Color theme 1/43"), "{overlay:?}");
    assert!(overlay.contains("Set color theme."));
    let st = &f.menu.options;
    assert_eq!((st.x, st.y, st.height, st.item_height), (21, 1, 32, 14));
    // without GPU_SUPPORT (aarch64 Linux) there is no gpu category, and the five buttons stand wider apart
    let second = if crate::shared::gpu_support() {
        MouseLoc::new(7, 35, 3, 12)
    } else {
        MouseLoc::new(7, 38, 3, 15)
    };
    assert_eq!(f.menu.mouse_mappings["select_cat_2"], second);
    assert_eq!(f.menu.mouse_mappings["left"], MouseLoc::new(10, 21, 2, 5));
}

#[test]
fn keys_move_through_options_pages_and_categories() {
    let mut f = Fixture::new(80, 24);
    let pages = f.menu.options.pages;
    assert!(pages > 1);
    let at = |f: &Fixture| {
        let st = &f.menu.options;
        (st.selected_cat, st.page, st.selected)
    };
    f.key("up");
    assert_eq!(at(&f), (0, pages - 1, f.menu.options.select_max));
    f.key("down");
    assert_eq!(at(&f), (0, 0, 0));
    f.key("page_up");
    assert_eq!(at(&f), (0, pages - 1, 0));
    f.key("page_down");
    assert_eq!(at(&f), (0, 0, 0));
    f.key("shift_tab");
    assert_eq!(at(&f), (categories().count() as i32 - 1, 0, 0));
    f.key("tab");
    f.key("tab");
    assert_eq!(at(&f), (1, 0, 0));
    f.key("select_cat_4");
    assert_eq!(at(&f), (3, 0, 0));
    assert_eq!(f.key("j").0, Ret::NoChange, "vim_keys is off");
    for close in ["escape", "q", "o", "backspace"] {
        assert_eq!(f.key(close).0, Ret::Closed, "{close}");
    }
}

#[test]
fn a_bool_flips_and_says_what_has_to_be_redrawn() {
    let mut f = Fixture::new(120, 40);
    for (name, theme) in [
        ("truecolor", true),
        ("theme_background", true),
        ("rounded_corners", true),
        ("force_tty", true),
        ("vim_keys", false),
    ] {
        f.select(name);
        let before = f.cfg.get_b(name);
        let effects = f.key("right").1;
        assert_eq!(f.cfg.get_b(name), !before, "{name}");
        assert!(effects.screen_redraw, "{name}");
        assert_eq!(effects.theme_refresh, theme, "{name}");
    }
    assert!(f.cfg.get_b("lowcolor") && f.cfg.get_b("tty_mode"));
    f.select("disable_mouse");
    assert_eq!(f.key("left").1.mouse, Some(false));
    f.select("base_10_sizes");
    assert!(f.key("l").1.recollect, "vim_keys is on now");
}

#[test]
fn an_int_steps_and_is_typed_with_btops_limits() {
    let mut f = Fixture::new(120, 40);
    f.select("update_ms");
    f.key("right");
    assert_eq!(f.cfg.get_i("update_ms"), 2100);
    f.type_over("150");
    f.key("enter");
    assert_eq!(f.cfg.get_i("update_ms"), 150);
    f.key("left");
    assert_eq!(f.cfg.get_i("update_ms"), 150);
    assert!(f.menu.overlay.contains("set too low"));
    // the box takes the keys until it is closed
    assert!(f.menu.mouse_mappings.contains_key("button1"));
    f.key("x");
    assert!(!f.menu.options.warnings.is_empty());
    f.key("enter");
    assert!(f.menu.options.warnings.is_empty());
    assert!(!f.menu.mouse_mappings.contains_key("button1"));
    f.type_over("");
    f.key("enter");
    assert_eq!(f.menu.options.warnings, "Invalid numerical value!");
}

#[test]
fn a_string_is_typed_validated_and_redrawn() {
    let mut f = Fixture::new(120, 40);
    f.select("clock_format");
    f.type_over("%H");
    let effects = f.key("enter").1;
    assert_eq!(f.cfg.get_s("clock_format"), "%H");
    assert!(effects.clock && effects.screen_redraw);
    f.select("shown_boxes");
    f.cfg.current_preset = Some(1);
    f.type_over("cpu nope");
    assert!(!f.key("enter").1.screen_redraw);
    assert!(f.menu.options.warnings.contains("Invalid box name"));
    f.key("escape");
    f.type_over("cpu mem");
    assert!(f.key("enter").1.screen_redraw);
    assert_eq!(f.cfg.current_preset, None);
    assert_eq!(f.cfg.current_boxes, ["cpu", "mem"]);
    f.select("cpu_core_map");
    f.type_over("0:1");
    assert!(f.key("enter").1.core_map);
    f.type_over("x");
    f.key("escape");
    assert_eq!(
        f.cfg.get_s("cpu_core_map"),
        "0:1",
        "escape keeps the old value"
    );
}

#[test]
fn lists_step_both_ways_and_wrap() {
    let mut f = Fixture::new(120, 40);
    f.select("color_theme");
    f.key("left");
    let last = f.cfg.get_s("color_theme").to_string();
    assert!(last.ends_with(".theme"), "{last}");
    assert!(f.menu.overlay.contains("Color theme 43/43"));
    f.key("right");
    assert_eq!(f.cfg.get_s("color_theme"), "Default");
    assert!(f.key("right").1.theme_refresh);
    assert_eq!(f.cfg.get_s("color_theme"), "TTY");
    f.cfg.set_s(
        "color_theme",
        "/opt/homebrew/opt/btop/share/btop/themes/nord.theme",
    );
    f.key("right");
    assert_eq!(f.cfg.get_s("color_theme"), "onedark.theme");
    f.cfg.set_s("color_theme", "nord");
    f.key("right");
    assert_eq!(
        f.cfg.get_s("color_theme"),
        "Default",
        "btop does not step from a stem"
    );

    f.select("proc_sorting");
    assert!(f.key("right").1.screen_redraw);
    assert_eq!(f.cfg.get_s("proc_sorting"), "pid");
    f.select("disable_presets");
    f.cfg.current_preset = Some(0);
    f.key("right");
    assert_eq!(f.cfg.current_preset, None);
    f.select("selected_battery");
    f.key("right");
    assert_eq!(f.cfg.get_s("selected_battery"), "Auto");
}

#[test]
fn turning_off_save_on_exit_writes_the_file_once() {
    let dir = std::env::temp_dir().join(format!("rtop-menu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("save.conf");
    let mut f = Fixture::new(120, 40);
    f.cfg.conf_file = Some(file.clone());
    f.select("save_config_on_exit");
    f.key("right");
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("save_config_on_exit = false"));
}

#[test]
fn a_click_selects_edits_or_closes() {
    let mut f = Fixture::new(120, 40);
    // the third option of the list, x = 21 and y = 1
    f.click("mouse_click", [30, 14]);
    assert_eq!(f.menu.options.selected, 2);
    assert_eq!(f.click("mouse_click", [30, 14]).0, Ret::NoChange);
    f.key("select_cat_2");
    f.select("custom_cpu_name");
    let row = 1 + 9 + 2 * f.menu.options.selected;
    f.click("mouse_click", [30, row]);
    assert!(f.menu.options.editing);
    f.click("mouse_click", [30, row]);
    assert!(!f.menu.options.editing);
    assert_eq!(f.click("mouse_click", [1, 1]).0, Ret::Closed);
}

/// rtop's own look and keys. Without them, as in the tests above, all is btop's
fn own() -> Fixture {
    let mut f = Fixture::new(120, 40);
    f.menu.own = true;
    f.menu.redraw = true;
    f.key("");
    f.menu.redraw = false;
    f
}

#[test]
fn h_j_k_and_l_work_without_vim_keys() {
    let mut f = own();
    assert!(!f.cfg.get_b("vim_keys"));
    f.key("1");
    f.key("j");
    f.key("j");
    assert_eq!(f.menu.options.selected, 2);
    f.key("k");
    assert_eq!(f.menu.options.selected, 1);
    let before = f.cfg.get_b("theme_background");
    f.key("l");
    assert_eq!(f.cfg.get_b("theme_background"), !before);
    f.key("h");
    assert_eq!(f.cfg.get_b("theme_background"), before);
    // while a value is typed they are letters
    f.select("custom_cpu_name");
    f.type_over("hjkl");
    f.key("enter");
    assert_eq!(f.cfg.get_s("custom_cpu_name"), "hjkl");
}

#[test]
fn a_menu_stands_on_its_panel_in_every_theme() {
    let mut f = own();
    let themes = f.theme.themes.len();
    for background in [true, false] {
        f.cfg.set_b("theme_background", background);
        for _ in 0..themes {
            f.key("1");
            f.key("l");
            f.theme.set_theme(&f.cfg);
            f.menu.redraw = true;
            f.key("");
            f.menu.redraw = false;
            let name = f.cfg.get_s("color_theme").to_string();
            let env = Env {
                cfg: &f.cfg,
                theme: &f.theme,
                shared: &f.shared,
                term_width: 120,
                term_height: 40,
            };
            let overlay = &f.menu.overlay;
            let Some(look) = Look::new(&env, true) else {
                // this one has only the terminal's 16 colours, and stays btop's
                assert_eq!(name, "TTY");
                continue;
            };
            // the theme's background shows nowhere before the end
            let (reset, end) = (&f.theme.reset, overlay.len() - f.theme.reset.len());
            assert!(overlay.ends_with(reset.as_str()));
            for (at, _) in overlay[..end].match_indices(reset.as_str()) {
                assert!(
                    overlay[at + reset.len()..].starts_with(&look.panel),
                    "{name}"
                );
            }
            // the first section and its first option are selected, and the other sections have their names
            for text in [
                "1 General",
                "Memory",
                "Processes",
                "section",
                "~/.config/rtop/themes",
            ] {
                assert!(overlay.contains(text), "{name}: {text}");
            }
        }
    }
    // tty mode has no colours for it
    f.cfg.set_b("tty_mode", true);
    f.menu.redraw = true;
    f.key("");
    assert!(!f.menu.overlay.contains("section"));
}

#[test]
fn the_version_s_color_and_style_are_chosen_or_typed() {
    let mut f = own();
    f.select("version_color");
    assert!(f.menu.overlay.contains("2/11"));
    assert!(f.key("l").1.screen_redraw);
    assert_eq!(f.cfg.get_s("version_color"), "yellow");
    f.type_over("#12ab34");
    assert!(f.key("enter").1.screen_redraw);
    assert_eq!(f.cfg.get_s("version_color"), "#12ab34");
    f.type_over("loud");
    f.key("enter");
    assert!(f.menu.overlay.contains("Not a color name"));
    f.key("enter");
    assert_eq!(f.cfg.get_s("version_color"), "#12ab34");
    // from a typed colour the names go on at the first
    f.key("l");
    assert_eq!(f.cfg.get_s("version_color"), "theme");
    f.select("version_style");
    assert_eq!(f.cfg.get_s("version_style"), "bold italic");
    f.key("h");
    assert_eq!(f.cfg.get_s("version_style"), "italic");
    // btop's menu does not have them
    let btops = Fixture::new(120, 40);
    assert!(
        category(0)
            .shown(btops.menu.own)
            .all(|o| !o.name.starts_with("version_"))
    );
}
