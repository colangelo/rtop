// Port of the option tables of btop_menu.cpp (`categories`, `optionsList`) and Proc::sort_vector from btop_shared.cpp
// (btop v1.4.8). Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! What the options menu knows about each config key: btop's menu order, description lines, type and allowed values.
//! The menu reads a value with `Config::get_as_string`, sets one with `Config::set_from_str` and saves with
//! `Config::write`.

// The options menu is the caller.
#![allow(dead_code)]

#[path = "config_options_table.rs"]
mod table;

pub use table::CATEGORIES;

use crate::config::{
    BASE_10_BITRATE_VALUES, DEFAULT_BOOLS, DEFAULT_INTS, DISABLE_PRESET_OPTIONS, LOG_LEVELS, Plat,
    SHOW_GPU_VALUES, TEMP_SCALES, VALID_GRAPH_SYMBOLS, VALID_GRAPH_SYMBOLS_DEF,
    VERSION_COLOR_NAMES, VERSION_STYLES,
};

//* btop_shared.cpp `Proc::sort_vector`
pub const SORT_VECTOR: &[&str] = &[
    "pid",
    "name",
    "command",
    "threads",
    "user",
    "memory",
    "cpu direct",
    "cpu lazy",
];

/// btop_config.cpp `freq_modes` (Linux)
pub const FREQ_MODES: &[&str] = &["first", "range", "lowest", "highest", "average"];

pub struct OptionDef {
    pub name: &'static str,
    pub plat: Plat,
    /// btop's description, one entry per menu line
    pub lines: &'static [(Plat, &'static str)],
}

pub struct Category {
    /// The label of the category's button
    pub name: &'static str,
    pub plat: Plat,
    pub options: &'static [OptionDef],
}

/// btop's `isBool` / `isInt` / `isString`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OptionType {
    Bool,
    Int,
    String,
}

/// The values left and right step through (btop's `optionsList`). The lists btop detects at run time are named, for
/// the menu to supply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choices {
    /// Edited as text (btop's `isEditable`) or, for bools, flipped
    Free,
    List(&'static [&'static str]),
    /// `Theme::themes`
    Themes,
    /// `Cpu::available_fields`
    CpuFields,
    /// `Cpu::available_sensors`
    CpuSensors,
    /// `Config::available_batteries`
    Batteries,
}

/// The categories of this build, in menu order
pub fn categories() -> impl Iterator<Item = &'static Category> {
    CATEGORIES.iter().filter(|c| c.plat.enabled())
}

impl Category {
    /// The options of this build, in menu order
    pub fn entries(&self) -> impl Iterator<Item = &'static OptionDef> {
        self.options.iter().filter(|o| o.plat.enabled())
    }
}

/// rtop's own settings, in the menu after `theme_background`
pub const OWN_OPTIONS: &[OptionDef] = &[
    OptionDef {
        name: "version_color",
        plat: Plat::All,
        lines: &[
            (Plat::All, "Color of rtop's name and version."),
            (Plat::All, ""),
            (Plat::All, "They stand on the edge of the cpu box."),
            (Plat::All, ""),
            (Plat::All, "Left and right go through the names."),
            (Plat::All, "Enter takes any color, as in \"#F7931E\"."),
            (Plat::All, ""),
            (Plat::All, "\"theme\" is the color of the titles."),
        ],
    },
    OptionDef {
        name: "version_style",
        plat: Plat::All,
        lines: &[
            (Plat::All, "Style of rtop's name and version."),
            (Plat::All, ""),
            (
                Plat::All,
                "\"none\", \"bold\", \"italic\" or \"bold italic\".",
            ),
            (Plat::All, ""),
            (Plat::All, "Some terminals show no italics."),
        ],
    },
];

impl Category {
    /// The options of the menu: btop's, and with <own> rtop's
    pub fn shown(&self, own: bool) -> impl Iterator<Item = &'static OptionDef> {
        self.entries().flat_map(move |option| {
            let more = own && option.name == "theme_background";
            std::iter::once(option).chain(OWN_OPTIONS.iter().filter(move |_| more))
        })
    }
}

impl OptionDef {
    pub fn description(&self) -> impl Iterator<Item = &'static str> {
        self.lines.iter().filter(|l| l.0.enabled()).map(|l| l.1)
    }

    pub fn kind(&self) -> OptionType {
        if DEFAULT_INTS.iter().any(|e| e.0 == self.name) {
            OptionType::Int
        } else if DEFAULT_BOOLS.iter().any(|e| e.0 == self.name) {
            OptionType::Bool
        } else {
            OptionType::String
        }
    }

    pub fn choices(&self) -> Choices {
        match self.name {
            "color_theme" => Choices::Themes,
            "version_color" => Choices::List(VERSION_COLOR_NAMES),
            "version_style" => Choices::List(VERSION_STYLES),
            "log_level" => Choices::List(LOG_LEVELS),
            "temp_scale" => Choices::List(TEMP_SCALES),
            "freq_mode" => Choices::List(FREQ_MODES),
            "proc_sorting" => Choices::List(SORT_VECTOR),
            "graph_symbol" => Choices::List(VALID_GRAPH_SYMBOLS),
            "graph_symbol_cpu" | "graph_symbol_gpu" | "graph_symbol_mem" | "graph_symbol_net"
            | "graph_symbol_proc" => Choices::List(VALID_GRAPH_SYMBOLS_DEF),
            "cpu_graph_upper" | "cpu_graph_lower" => Choices::CpuFields,
            "cpu_sensor" => Choices::CpuSensors,
            "selected_battery" => Choices::Batteries,
            "base_10_bitrate" => Choices::List(BASE_10_BITRATE_VALUES),
            "disable_presets" => Choices::List(DISABLE_PRESET_OPTIONS),
            "show_gpu_info" => Choices::List(SHOW_GPU_VALUES),
            _ => Choices::Free,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn every_option_is_a_config_key_and_the_order_is_btops() {
        let names: Vec<&str> = categories().map(|c| c.name).collect();
        let mut btops = vec!["general", "cpu", "gpu", "mem", "net", "proc"];
        btops.retain(|&name| name != "gpu" || crate::shared::gpu_support());
        assert_eq!(names, btops);
        let cfg = Config::new();
        for o in categories().flat_map(Category::entries) {
            assert!(cfg.has_key(o.name), "{} is not a config key", o.name);
            assert!(o.description().next().is_some(), "{}", o.name);
        }
        let first: Vec<&str> = categories()
            .next()
            .unwrap()
            .entries()
            .take(3)
            .map(|o| o.name)
            .collect();
        assert_eq!(first, ["color_theme", "theme_background", "truecolor"]);
    }

    #[test]
    fn types_and_choices() {
        let find = |n: &str| {
            categories()
                .flat_map(Category::entries)
                .find(|o| o.name == n)
                .unwrap()
        };
        assert_eq!(find("update_ms").kind(), OptionType::Int);
        assert_eq!(find("truecolor").kind(), OptionType::Bool);
        assert_eq!(find("clock_format").kind(), OptionType::String);
        assert_eq!(find("clock_format").choices(), Choices::Free);
        assert_eq!(find("proc_sorting").choices(), Choices::List(SORT_VECTOR));
        assert_eq!(find("color_theme").choices(), Choices::Themes);
    }
}
