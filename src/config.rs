// Port of btop_config.cpp and btop_config.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

// Ported btop API that later milestones call (Fx/Mv/Term codes, string helpers, config tables).
#![allow(dead_code)]

//! Every btop config key with btop's default, and reading and writing a btop.conf-format file, as btop does.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::shared::{Shared, gpu_support};
use crate::tools::{Term, from_bytes, isbool, isint, ssplit, stobool, to_bytes, trim};

#[path = "config_toml.rs"]
pub mod own_file;

pub const VERSION: &str = "1.4.8";

/// The same number on macOS and Linux
const EROFS: i32 = 30;
const W_OK: std::ffi::c_int = 2;

unsafe extern "C" {
    fn access(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> std::ffi::c_int;
}

/// Write <bytes> to the file at <path>. btop empties the file and writes it anew, so that a full disk or a crash in between
/// costs the settings. Here they go to a new file beside it, which then takes its name, with the same owner and rights.
/// Where that cannot be done, or would change more than the text, it is written as btop does.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, fchown};
    // through a link to the file itself. No file yet: nothing to lose
    let Ok(path) = path.canonicalize() else {
        return std::fs::write(path, bytes);
    };
    // a file that may not be written stays as it is, also in a folder where it could be replaced
    let old = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .metadata()?;
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return std::fs::write(path, bytes);
    };
    if !old.is_file() || old.nlink() > 1 {
        return std::fs::write(&path, bytes);
    }
    let new_path = dir.join(format!(
        ".{}.{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    let Ok(mut file) = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new_path)
    else {
        return std::fs::write(&path, bytes);
    };
    // the owner first: giving a file away takes some rights off it
    let kept = file
        .metadata()
        .and_then(|new| {
            if (new.uid(), new.gid()) != (old.uid(), old.gid()) {
                fchown(&file, Some(old.uid()), Some(old.gid()))?;
            }
            file.set_permissions(old.permissions())
        })
        .is_ok();
    if !kept {
        let _ = std::fs::remove_file(&new_path);
        return std::fs::write(&path, bytes);
    }
    if let Err(full) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&new_path);
        return Err(full);
    }
    std::fs::rename(&new_path, &path).or_else(|_| {
        // the file may be a mount of its own, as in a container
        let _ = std::fs::remove_file(&new_path);
        std::fs::write(&path, bytes)
    })
}

/// Write <bytes> to a file that is not there yet. Root gives it to the owner of its folder, who else could not save
fn create_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt, fchown};
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    if file.metadata()?.uid() == 0
        && let Some((uid, gid)) = owner_around(&path.canonicalize()?)
    {
        let _ = fchown(&file, Some(uid), Some(gid));
    }
    Ok(())
}

/// Make the folder at <path> and those above it that are missing. Root gives each to the owner of the folder around it, as
/// `create_file` does
pub fn create_folders(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, lchown};
    let missing: Vec<&Path> = path
        .ancestors()
        .take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists())
        .collect();
    std::fs::create_dir_all(path)?;
    // from the top down: the owner passes from each folder to the next
    for dir in missing.into_iter().rev() {
        if dir.symlink_metadata()?.uid() == 0
            && let Some((uid, gid)) = owner_around(dir)
        {
            let _ = lchown(dir, Some(uid), Some(gid));
        }
    }
    Ok(())
}

/// User and group of the folder that <path> is in, unless it is root's
fn owner_around(path: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    let folder = match path.parent()? {
        dir if dir.as_os_str().is_empty() => Path::new("."),
        dir => dir,
    };
    let folder = folder.metadata().ok()?;
    (folder.uid() != 0).then(|| (folder.uid(), folder.gid()))
}

/// What `cycle_preset` did, for the key handler
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PresetCycle {
    /// Nothing to do
    Unchanged,
    /// Recalculate the sizes, redraw the clock and all boxes
    Applied,
    /// The preset does not fit the terminal: show the size error box
    SizeError,
}

/// `std::stoi`: leading blanks, a sign, digits; what follows the digits is ignored
pub fn stoi(value: &str) -> Result<i32, StoiError> {
    let s = value.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b');
    let sign = usize::from(s.starts_with(['+', '-']));
    let digits = s[sign..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return Err(StoiError::Invalid);
    }
    s[..sign + digits].parse().map_err(|_| StoiError::Range)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StoiError {
    /// `std::invalid_argument`
    Invalid,
    /// `std::out_of_range`
    Range,
}

/// btop's `get_xdg_state_dir` and `get_log_file`
pub fn get_log_file() -> Option<PathBuf> {
    let state = match std::env::var_os("XDG_STATE_HOME") {
        Some(x) => PathBuf::from(x),
        None => PathBuf::from(std::env::var_os("HOME")?)
            .join(".local")
            .join("state"),
    };
    create_folders(&state).ok()?;
    Some(state.join("rtop.log"))
}

fn described(name: &str) -> bool {
    DESCRIPTIONS.iter().any(|d| d.0 == name && d.2.enabled())
}

/// Which btop build a table entry exists in (`#ifdef __linux__`, `#ifdef GPU_SUPPORT`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Plat {
    All,
    Linux,
    Gpu,
}

impl Plat {
    pub fn enabled(self) -> bool {
        match self {
            Plat::All => true,
            Plat::Linux => cfg!(target_os = "linux"),
            Plat::Gpu => gpu_support(),
        }
    }
}

pub const DESCRIPTIONS: &[(&str, &str, Plat)] = &[
    (
        "color_theme",
        "#* Name of a btop++/bpytop/bashtop formatted \".theme\" file, \"Default\" and \"TTY\" for builtin themes.\n#* Themes should be placed in \"../share/btop/themes\" relative to binary or \"$HOME/.config/btop/themes\"",
        Plat::All,
    ),
    (
        "theme_background",
        "#* If the theme set background should be shown, set to False if you want terminal background transparency.",
        Plat::All,
    ),
    (
        "truecolor",
        "#* Sets if 24-bit truecolor should be used, will convert 24-bit colors to 256 color (6x6x6 color cube) if false.",
        Plat::All,
    ),
    (
        "force_tty",
        "#* Set to true to force tty mode regardless if a real tty has been detected or not.\n#* Will force 16-color mode and TTY theme, set all graph symbols to \"tty\" and swap out other non tty friendly symbols.",
        Plat::All,
    ),
    (
        "disable_presets",
        "#* Option to disable presets. Either the default preset, custom presets, or all presets.\n#* \"Off\" All presets are enabled.\n#* \"Default\" preset is disabled.#* \"Custom\" presets are disabled.#* \"All\" presets are disabled.",
        Plat::All,
    ),
    (
        "presets",
        "#* Define presets for the layout of the boxes. Preset 0 is always all boxes shown with default settings. Max 9 presets.\n#* Format: \"box_name:P:G,box_name:P:G\" P=(0 or 1) for alternate positions, G=graph symbol to use for box.\n#* Use whitespace \" \" as separator between different presets.\n#* Example: \"cpu:0:default,mem:0:tty,proc:1:default cpu:0:braille,proc:0:tty\"",
        Plat::All,
    ),
    (
        "vim_keys",
        "#* Set to True to enable \"h,j,k,l,g,G\" keys for directional control in lists.\n#* Conflicting keys for h:\"help\" and k:\"kill\" is accessible while holding shift.",
        Plat::All,
    ),
    ("disable_mouse", "#* Disable all mouse events.", Plat::All),
    (
        "rounded_corners",
        "#* Rounded corners on boxes, is ignored if TTY mode is ON.",
        Plat::All,
    ),
    (
        "terminal_sync",
        "#* Use terminal synchronized output sequences to reduce flickering on supported terminals.",
        Plat::All,
    ),
    (
        "graph_symbol",
        "#* Default symbols to use for graph creation, \"braille\", \"block\" or \"tty\".\n#* \"braille\" offers the highest resolution but might not be included in all fonts.\n#* \"block\" has half the resolution of braille but uses more common characters.\n#* \"tty\" uses only 3 different symbols but will work with most fonts and should work in a real TTY.\n#* Note that \"tty\" only has half the horizontal resolution of the other two, so will show a shorter historical view.",
        Plat::All,
    ),
    (
        "graph_symbol_cpu",
        "# Graph symbol to use for graphs in cpu box, \"default\", \"braille\", \"block\" or \"tty\".",
        Plat::All,
    ),
    (
        "graph_symbol_gpu",
        "# Graph symbol to use for graphs in gpu box, \"default\", \"braille\", \"block\" or \"tty\".",
        Plat::Gpu,
    ),
    (
        "graph_symbol_mem",
        "# Graph symbol to use for graphs in cpu box, \"default\", \"braille\", \"block\" or \"tty\".",
        Plat::All,
    ),
    (
        "graph_symbol_net",
        "# Graph symbol to use for graphs in cpu box, \"default\", \"braille\", \"block\" or \"tty\".",
        Plat::All,
    ),
    (
        "graph_symbol_proc",
        "# Graph symbol to use for graphs in cpu box, \"default\", \"braille\", \"block\" or \"tty\".",
        Plat::All,
    ),
    (
        "shown_boxes",
        "#* Manually set which boxes to show. Available values are \"cpu mem net proc\" and \"gpu0\" through \"gpu5\", separate values with whitespace.",
        Plat::All,
    ),
    (
        "update_ms",
        "#* Update time in milliseconds, recommended 2000 ms or above for better sample times for graphs.",
        Plat::All,
    ),
    (
        "proc_sorting",
        "#* Processes sorting, \"pid\" \"program\" \"arguments\" \"threads\" \"user\" \"memory\" \"cpu lazy\" \"cpu direct\",\n#* \"cpu lazy\" sorts top process over time (easier to follow), \"cpu direct\" updates top process directly.",
        Plat::All,
    ),
    (
        "proc_reversed",
        "#* Reverse sorting order, True or False.",
        Plat::All,
    ),
    ("proc_tree", "#* Show processes as a tree.", Plat::All),
    (
        "proc_colors",
        "#* Use the cpu graph colors in the process list.",
        Plat::All,
    ),
    (
        "proc_gradient",
        "#* Use a darkening gradient in the process list.",
        Plat::All,
    ),
    (
        "proc_per_core",
        "#* If process cpu usage should be of the core it's running on or usage of the total available cpu power.",
        Plat::All,
    ),
    (
        "proc_mem_bytes",
        "#* Show process memory as bytes instead of percent.",
        Plat::All,
    ),
    (
        "proc_cpu_graphs",
        "#* Show cpu graph for each process.",
        Plat::All,
    ),
    (
        "proc_info_smaps",
        "#* Use /proc/[pid]/smaps for memory information in the process info box (very slow but more accurate)",
        Plat::All,
    ),
    (
        "proc_left",
        "#* Show proc box on left side of screen instead of right.",
        Plat::All,
    ),
    (
        "proc_filter_kernel",
        "#* (Linux) Filter processes tied to the Linux kernel(similar behavior to htop).",
        Plat::All,
    ),
    (
        "proc_follow_detailed",
        "#* Should the process list follow the selected process when detailed view is open.",
        Plat::All,
    ),
    (
        "proc_aggregate",
        "#* In tree-view, always accumulate child process resources in the parent process.",
        Plat::All,
    ),
    (
        "proc_tree_auto_collapse",
        "#* In tree-view, auto-collapse processes with this many or more direct children when\n#* entering tree mode. 0 to disable. Useful for collapsing multi-process apps like browsers.",
        Plat::All,
    ),
    (
        "keep_dead_proc_usage",
        "#* Should cpu and memory usage display be preserved for dead processes when paused.",
        Plat::All,
    ),
    (
        "cpu_graph_upper",
        "#* Sets the CPU stat shown in upper half of the CPU graph, \"total\" is always available.\n#* Select from a list of detected attributes from the options menu.",
        Plat::All,
    ),
    (
        "cpu_graph_lower",
        "#* Sets the CPU stat shown in lower half of the CPU graph, \"total\" is always available.\n#* Select from a list of detected attributes from the options menu.",
        Plat::All,
    ),
    (
        "show_gpu_info",
        "#* If gpu info should be shown in the cpu box. Available values = \"Auto\", \"On\" and \"Off\".",
        Plat::Gpu,
    ),
    (
        "cpu_invert_lower",
        "#* Toggles if the lower CPU graph should be inverted.",
        Plat::All,
    ),
    (
        "cpu_single_graph",
        "#* Set to True to completely disable the lower CPU graph.",
        Plat::All,
    ),
    (
        "cpu_bottom",
        "#* Show cpu box at bottom of screen instead of top.",
        Plat::All,
    ),
    (
        "show_uptime",
        "#* Shows the system uptime in the CPU box.",
        Plat::All,
    ),
    (
        "show_cpu_watts",
        "#* Shows the CPU package current power consumption in watts. Requires running `make setcap` or `make setuid` or running with sudo.",
        Plat::All,
    ),
    ("check_temp", "#* Show cpu temperature.", Plat::All),
    (
        "cpu_sensor",
        "#* Which sensor to use for cpu temperature, use options menu to select from list of available sensors.",
        Plat::All,
    ),
    (
        "show_coretemp",
        "#* Show temperatures for cpu cores also if check_temp is True and sensors has been found.",
        Plat::All,
    ),
    (
        "cpu_core_map",
        "#* Set a custom mapping between core and coretemp, can be needed on certain cpus to get correct temperature for correct core.\n#* Use lm-sensors or similar to see which cores are reporting temperatures on your machine.\n#* Format \"x:y\" x=core with wrong temp, y=core with correct temp, use space as separator between multiple entries.\n#* Example: \"4:0 5:1 6:3\"",
        Plat::All,
    ),
    (
        "temp_scale",
        "#* Which temperature scale to use, available values: \"celsius\", \"fahrenheit\", \"kelvin\" and \"rankine\".",
        Plat::All,
    ),
    (
        "base_10_sizes",
        "#* Use base 10 for bits/bytes sizes, KB = 1000 instead of KiB = 1024.",
        Plat::All,
    ),
    ("show_cpu_freq", "#* Show CPU frequency.", Plat::All),
    (
        "freq_mode",
        "#* How to calculate CPU frequency, available values: \"first\", \"range\", \"lowest\", \"highest\" and \"average\".",
        Plat::Linux,
    ),
    (
        "clock_format",
        "#* Draw a clock at top of screen, formatting according to strftime, empty string to disable.\n#* Special formatting: /host = hostname | /user = username | /uptime = system uptime",
        Plat::All,
    ),
    (
        "background_update",
        "#* Update main ui in background when menus are showing, set this to false if the menus is flickering too much for comfort.",
        Plat::All,
    ),
    (
        "custom_cpu_name",
        "#* Custom cpu model name, empty string to disable.",
        Plat::All,
    ),
    (
        "disks_filter",
        "#* Optional filter for shown disks, should be full path of a mountpoint, separate multiple values with whitespace \" \".\n#* Only disks matching the filter will be shown. Prepend exclude= to only show disks not matching the filter. Examples: disks_filter=\"/boot /home/user\", disks_filter=\"exclude=/boot /home/user\"",
        Plat::All,
    ),
    (
        "mem_graphs",
        "#* Show graphs instead of meters for memory values.",
        Plat::All,
    ),
    (
        "mem_below_net",
        "#* Show mem box below net box instead of above.",
        Plat::All,
    ),
    (
        "zfs_arc_cached",
        "#* Count ZFS ARC in cached and available memory.",
        Plat::All,
    ),
    (
        "show_swap",
        "#* If swap memory should be shown in memory box.",
        Plat::All,
    ),
    (
        "swap_disk",
        "#* Show swap as a disk, ignores show_swap value above, inserts itself after first disk.",
        Plat::All,
    ),
    (
        "show_disks",
        "#* If mem box should be split to also show disks info.",
        Plat::All,
    ),
    (
        "only_physical",
        "#* Filter out non physical disks. Set this to False to include network disks, RAM disks and similar.",
        Plat::All,
    ),
    (
        "use_fstab",
        "#* Read disks list from /etc/fstab. This also disables only_physical.",
        Plat::All,
    ),
    (
        "zfs_hide_datasets",
        "#* Setting this to True will hide all datasets, and only show ZFS pools. (IO stats will be calculated per-pool)",
        Plat::All,
    ),
    (
        "disk_free_priv",
        "#* Set to true to show available disk space for privileged users.",
        Plat::All,
    ),
    (
        "show_io_stat",
        "#* Toggles if io activity % (disk busy time) should be shown in regular disk usage view.",
        Plat::All,
    ),
    (
        "io_mode",
        "#* Toggles io mode for disks, showing big graphs for disk read/write speeds.",
        Plat::All,
    ),
    (
        "io_graph_combined",
        "#* Set to True to show combined read/write io graphs in io mode.",
        Plat::All,
    ),
    (
        "io_graph_speeds",
        "#* Set the top speed for the io graphs in MiB/s (100 by default), use format \"mountpoint:speed\" separate disks with whitespace \" \".\n#* Example: \"/mnt/media:100 /:20 /boot:1\".",
        Plat::All,
    ),
    (
        "swap_upload_download",
        "#* Swap the positions of the upload and download speed graphs. When true, upload will be on top.",
        Plat::All,
    ),
    (
        "net_download",
        "#* Set fixed values for network graphs in Mebibits. Is only used if net_auto is also set to False.",
        Plat::All,
    ),
    ("net_upload", "", Plat::All),
    (
        "net_auto",
        "#* Use network graphs auto rescaling mode, ignores any values set above and rescales down to 10 Kibibytes at the lowest.",
        Plat::All,
    ),
    (
        "net_sync",
        "#* Sync the auto scaling for download and upload to whichever currently has the highest scale.",
        Plat::All,
    ),
    (
        "net_iface",
        "#* Starts with the Network Interface specified here.",
        Plat::All,
    ),
    (
        "base_10_bitrate",
        "#* \"True\" shows bitrates in base 10 (Kbps, Mbps). \"False\" shows bitrates in binary sizes (Kibps, Mibps, etc.). \"Auto\" uses base_10_sizes.",
        Plat::All,
    ),
    (
        "show_battery",
        "#* Show battery stats in top right if battery is present.",
        Plat::All,
    ),
    (
        "selected_battery",
        "#* Which battery to use if multiple are present. \"Auto\" for auto detection.",
        Plat::All,
    ),
    (
        "show_battery_watts",
        "#* Show power stats of battery next to charge indicator.",
        Plat::All,
    ),
    (
        "log_level",
        "#* Set loglevel for \"~/.local/state/btop.log\" levels are: \"ERROR\" \"WARNING\" \"INFO\" \"DEBUG\".\n#* The level set includes all lower levels, i.e. \"DEBUG\" will show all logging info.",
        Plat::All,
    ),
    (
        "save_config_on_exit",
        "#* Automatically save current settings to config file on exit.",
        Plat::All,
    ),
    (
        "nvml_measure_pcie_speeds",
        "#* Measure PCIe throughput on NVIDIA cards, may impact performance on certain cards.",
        Plat::Gpu,
    ),
    (
        "rsmi_measure_pcie_speeds",
        "#* Measure PCIe throughput on AMD cards, may impact performance on certain cards.",
        Plat::Gpu,
    ),
    (
        "gpu_mirror_graph",
        "#* Horizontally mirror the GPU graph.",
        Plat::Gpu,
    ),
    (
        "shown_gpus",
        "#* Set which GPU vendors to show. Available values are \"nvidia amd intel apple\"",
        Plat::Gpu,
    ),
    (
        "custom_gpu_name0",
        "#* Custom gpu0 model name, empty string to disable.",
        Plat::Gpu,
    ),
    (
        "custom_gpu_name1",
        "#* Custom gpu1 model name, empty string to disable.",
        Plat::Gpu,
    ),
    (
        "custom_gpu_name2",
        "#* Custom gpu2 model name, empty string to disable.",
        Plat::Gpu,
    ),
    (
        "custom_gpu_name3",
        "#* Custom gpu3 model name, empty string to disable.",
        Plat::Gpu,
    ),
    (
        "custom_gpu_name4",
        "#* Custom gpu4 model name, empty string to disable.",
        Plat::Gpu,
    ),
    (
        "custom_gpu_name5",
        "#* Custom gpu5 model name, empty string to disable.",
        Plat::Gpu,
    ),
];

/// rtop's own settings, which btop does not have and passes over in a file: name, description, default.
/// They stand at the end of the file, and only when `Config::own` is set
pub const OWN_STRINGS: &[(&str, &str, &str)] = &[
    (
        "version_color",
        "#* Color of rtop's name and version on the cpu box: \"theme\", \"orange\", \"yellow\", \"green\", \"cyan\", \"blue\", \"purple\", \"pink\", \"red\", \"white\",\n#* \"grey\" or a color like \"#F7931E\". btop has no such setting.",
        "orange",
    ),
    (
        "version_style",
        "#* Style of rtop's name and version on the cpu box: \"none\", \"bold\", \"italic\" or \"bold italic\". btop has no such setting.",
        "bold italic",
    ),
];

/// The names `version_color` takes, each with its colour and the nearest of a terminal's 16. "theme" is the titles' colour
pub const VERSION_COLORS: &[(&str, &str, &str)] = &[
    ("theme", "", ""),
    ("orange", "#F7931E", "\x1b[33m"),
    ("yellow", "#FFD75F", "\x1b[93m"),
    ("green", "#77CA9B", "\x1b[92m"),
    ("cyan", "#5FD7D7", "\x1b[96m"),
    ("blue", "#5F9FEF", "\x1b[94m"),
    ("purple", "#AF87FF", "\x1b[35m"),
    ("pink", "#FF87C8", "\x1b[95m"),
    ("red", "#E65050", "\x1b[91m"),
    ("white", "#FFFFFF", "\x1b[97m"),
    ("grey", "#888888", "\x1b[90m"),
];
pub const VERSION_COLOR_NAMES: &[&str] = &[
    "theme", "orange", "yellow", "green", "cyan", "blue", "purple", "pink", "red", "white", "grey",
];
pub const VERSION_STYLES: &[&str] = &["none", "bold", "italic", "bold italic"];

/// A colour as "#RRGGBB"
fn is_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

pub const DEFAULT_STRINGS: &[(&str, &str, Plat)] = &[
    ("color_theme", "Default", Plat::All),
    ("shown_boxes", "cpu mem net proc", Plat::All),
    ("graph_symbol", "braille", Plat::All),
    ("disable_presets", "Off", Plat::All),
    (
        "presets",
        "cpu:1:default,proc:0:default cpu:0:default,mem:0:default,net:0:default cpu:0:block,net:0:tty",
        Plat::All,
    ),
    ("graph_symbol_cpu", "default", Plat::All),
    ("graph_symbol_gpu", "default", Plat::All),
    ("graph_symbol_mem", "default", Plat::All),
    ("graph_symbol_net", "default", Plat::All),
    ("graph_symbol_proc", "default", Plat::All),
    ("proc_sorting", "cpu lazy", Plat::All),
    ("cpu_graph_upper", "Auto", Plat::All),
    ("cpu_graph_lower", "Auto", Plat::All),
    ("cpu_sensor", "Auto", Plat::All),
    ("selected_battery", "Auto", Plat::All),
    ("cpu_core_map", "", Plat::All),
    ("temp_scale", "celsius", Plat::All),
    ("freq_mode", "first", Plat::Linux),
    ("clock_format", "%X", Plat::All),
    ("custom_cpu_name", "", Plat::All),
    ("disks_filter", "", Plat::All),
    ("io_graph_speeds", "", Plat::All),
    ("net_iface", "", Plat::All),
    ("base_10_bitrate", "Auto", Plat::All),
    ("log_level", "WARNING", Plat::All),
    ("proc_filter", "", Plat::All),
    ("proc_command", "", Plat::All),
    ("selected_name", "", Plat::All),
    ("custom_gpu_name0", "", Plat::Gpu),
    ("custom_gpu_name1", "", Plat::Gpu),
    ("custom_gpu_name2", "", Plat::Gpu),
    ("custom_gpu_name3", "", Plat::Gpu),
    ("custom_gpu_name4", "", Plat::Gpu),
    ("custom_gpu_name5", "", Plat::Gpu),
    ("show_gpu_info", "Auto", Plat::Gpu),
    ("shown_gpus", "nvidia amd intel apple", Plat::Gpu),
];

pub const DEFAULT_BOOLS: &[(&str, bool, Plat)] = &[
    ("theme_background", true, Plat::All),
    ("truecolor", true, Plat::All),
    ("rounded_corners", true, Plat::All),
    ("proc_reversed", false, Plat::All),
    ("proc_tree", false, Plat::All),
    ("proc_colors", true, Plat::All),
    ("proc_gradient", true, Plat::All),
    ("proc_per_core", false, Plat::All),
    ("proc_mem_bytes", true, Plat::All),
    ("proc_cpu_graphs", true, Plat::All),
    ("proc_info_smaps", false, Plat::All),
    ("proc_left", false, Plat::All),
    ("proc_filter_kernel", false, Plat::All),
    ("cpu_invert_lower", true, Plat::All),
    ("cpu_single_graph", false, Plat::All),
    ("cpu_bottom", false, Plat::All),
    ("show_uptime", true, Plat::All),
    ("show_cpu_watts", true, Plat::All),
    ("check_temp", true, Plat::All),
    ("show_coretemp", true, Plat::All),
    ("show_cpu_freq", true, Plat::All),
    ("background_update", true, Plat::All),
    ("mem_graphs", true, Plat::All),
    ("mem_below_net", false, Plat::All),
    ("zfs_arc_cached", true, Plat::All),
    ("show_swap", true, Plat::All),
    ("swap_disk", true, Plat::All),
    ("show_disks", true, Plat::All),
    ("only_physical", true, Plat::All),
    ("use_fstab", true, Plat::All),
    ("zfs_hide_datasets", false, Plat::All),
    ("show_io_stat", true, Plat::All),
    ("io_mode", false, Plat::All),
    ("swap_upload_download", false, Plat::All),
    ("base_10_sizes", false, Plat::All),
    ("io_graph_combined", false, Plat::All),
    ("net_auto", true, Plat::All),
    ("net_sync", true, Plat::All),
    ("show_battery", true, Plat::All),
    ("show_battery_watts", true, Plat::All),
    ("vim_keys", false, Plat::All),
    ("tty_mode", false, Plat::All),
    ("disk_free_priv", false, Plat::All),
    ("force_tty", false, Plat::All),
    ("lowcolor", false, Plat::All),
    ("show_detailed", false, Plat::All),
    ("proc_filtering", false, Plat::All),
    ("proc_aggregate", false, Plat::All),
    ("pause_proc_list", false, Plat::All),
    ("keep_dead_proc_usage", false, Plat::All),
    ("proc_banner_shown", false, Plat::All),
    ("proc_follow_detailed", true, Plat::All),
    ("follow_process", false, Plat::All),
    ("update_following", false, Plat::All),
    ("should_selection_return_to_followed", false, Plat::All),
    ("nvml_measure_pcie_speeds", true, Plat::Gpu),
    ("rsmi_measure_pcie_speeds", true, Plat::Gpu),
    ("gpu_mirror_graph", true, Plat::Gpu),
    ("terminal_sync", true, Plat::All),
    ("save_config_on_exit", true, Plat::All),
    ("disable_mouse", false, Plat::All),
];

pub const DEFAULT_INTS: &[(&str, i32, Plat)] = &[
    ("update_ms", 2000, Plat::All),
    ("net_download", 100, Plat::All),
    ("net_upload", 100, Plat::All),
    ("proc_tree_auto_collapse", 0, Plat::All),
    ("detailed_pid", 0, Plat::All),
    ("restore_detailed_pid", 0, Plat::All),
    ("selected_pid", 0, Plat::All),
    ("followed_pid", 0, Plat::All),
    ("selected_depth", 0, Plat::All),
    ("proc_start", 0, Plat::All),
    ("proc_selected", 0, Plat::All),
    ("proc_last_selected", 0, Plat::All),
    ("proc_followed", 0, Plat::All),
];

pub const VALID_GRAPH_SYMBOLS: &[&str] = &["braille", "block", "tty"];
pub const VALID_GRAPH_SYMBOLS_DEF: &[&str] = &["default", "braille", "block", "tty"];
pub const TEMP_SCALES: &[&str] = &["celsius", "fahrenheit", "kelvin", "rankine"];
pub const SHOW_GPU_VALUES: &[&str] = &["Auto", "On", "Off"];
pub const BASE_10_BITRATE_VALUES: &[&str] = &["Auto", "True", "False"];
pub const DISABLE_PRESET_OPTIONS: &[&str] = &["Off", "Default", "Custom", "All"];
/// btop_log.cpp's `Logger::log_levels`
pub const LOG_LEVELS: &[&str] = &["DISABLED", "ERROR", "WARNING", "INFO", "DEBUG"];

pub fn valid_boxes() -> Vec<&'static str> {
    let mut v = vec!["cpu", "mem", "net", "proc"];
    if gpu_support() {
        v.extend(["gpu0", "gpu1", "gpu2", "gpu3", "gpu4", "gpu5"]);
    }
    v
}

/// btop's `Config` namespace state. Locking (`lock`/`unlock`, the `*Tmp` maps) is for btop's runner thread and is
/// not needed while rtop draws on the main thread, so `set` writes straight through.
#[derive(Clone)]
pub struct Config {
    strings: HashMap<&'static str, String>,
    bools: HashMap<&'static str, bool>,
    ints: HashMap<&'static str, i32>,
    pub conf_dir: Option<PathBuf>,
    pub conf_file: Option<PathBuf>,
    pub write_new: bool,
    /// Write rtop's own settings too: `!looks_like_btop()`
    pub own: bool,
    pub valid_error: String,
    pub current_boxes: Vec<String>,
    pub preset_list: Vec<String>,
    pub current_preset: Option<i32>,
    /// btop's `Global::init_conf`: true while `init_config` loads the file
    pub init_conf: bool,
    /// Set while the file is an rtop.toml
    toml: Option<own_file::Kept>,
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

impl Config {
    pub fn new() -> Self {
        Self {
            strings: DEFAULT_STRINGS
                .iter()
                .filter(|e| e.2.enabled())
                .map(|e| (e.0, e.1.to_string()))
                .chain(OWN_STRINGS.iter().map(|e| (e.0, e.2.to_string())))
                .collect(),
            own: false,
            bools: DEFAULT_BOOLS
                .iter()
                .filter(|e| e.2.enabled())
                .map(|e| (e.0, e.1))
                .collect(),
            ints: DEFAULT_INTS
                .iter()
                .filter(|e| e.2.enabled())
                .map(|e| (e.0, e.1))
                .collect(),
            conf_dir: None,
            conf_file: None,
            write_new: false,
            valid_error: String::new(),
            current_boxes: Vec::new(),
            preset_list: vec![
                "cpu:0:default,mem:0:default,net:0:default,proc:0:default".to_string(),
            ],
            current_preset: None,
            init_conf: false,
            toml: None,
        }
    }

    /// Return bool for config key <name>
    pub fn get_b(&self, name: &str) -> bool {
        match self.bools.get(name) {
            Some(v) => *v,
            None => panic!("Config::getB: no key {name:?}"),
        }
    }

    /// Return integer for config key <name>
    pub fn get_i(&self, name: &str) -> i32 {
        match self.ints.get(name) {
            Some(v) => *v,
            None => panic!("Config::getI: no key {name:?}"),
        }
    }

    /// Return string for config key <name>
    pub fn get_s(&self, name: &str) -> &str {
        match self.strings.get(name) {
            Some(v) => v,
            None => panic!("Config::getS: no key {name:?}"),
        }
    }

    /// btop's `Config::_locked`: setting a key that the file holds means the file is written again
    fn mark(&mut self, name: &str) {
        let own = || self.own && OWN_STRINGS.iter().any(|e| e.0 == name);
        if !self.write_new && (described(name) || own()) {
            self.write_new = true;
        }
    }

    /// The file is an rtop.toml
    pub fn has_toml(&self) -> bool {
        self.toml.is_some()
    }

    pub fn has_key(&self, name: &str) -> bool {
        self.bools.contains_key(name)
            || self.ints.contains_key(name)
            || self.strings.contains_key(name)
    }

    pub fn set_b(&mut self, name: &str, value: bool) {
        self.mark(name);
        *self
            .bools
            .get_mut(name)
            .unwrap_or_else(|| panic!("Config::set: no bool {name:?}")) = value;
    }

    pub fn set_i(&mut self, name: &str, value: i32) {
        self.mark(name);
        *self
            .ints
            .get_mut(name)
            .unwrap_or_else(|| panic!("Config::set: no int {name:?}")) = value;
    }

    pub fn set_s(&mut self, name: &str, value: &str) {
        self.mark(name);
        *self
            .strings
            .get_mut(name)
            .unwrap_or_else(|| panic!("Config::set: no string {name:?}")) = value.to_string();
    }

    /// Flip config key bool <name>
    pub fn flip(&mut self, name: &str) {
        let v = self.get_b(name);
        self.set_b(name, !v);
    }

    pub fn get_as_string(&self, name: &str) -> String {
        if let Some(b) = self.bools.get(name) {
            return if *b { "True" } else { "False" }.to_string();
        }
        if let Some(i) = self.ints.get(name) {
            return i.to_string();
        }
        if let Some(s) = self.strings.get(name) {
            return s.clone();
        }
        String::new()
    }

    //* Parse and setup config value presets
    pub fn presets_valid(&mut self, presets: &str) -> bool {
        let mut new_presets = vec![self.preset_list[0].clone()];

        for (x, preset) in ssplit(presets, ' ').into_iter().enumerate() {
            if x + 1 > 9 {
                self.valid_error = "Too many presets entered!".into();
                return false;
            }
            for (y, bx) in ssplit(&preset, ',').into_iter().enumerate() {
                if y + 1 > 4 {
                    self.valid_error = "Too many boxes entered for preset!".into();
                    return false;
                }
                let vals = ssplit(&bx, ':');
                if vals.len() != 3 {
                    self.valid_error = "Malformatted preset in config value presets!".into();
                    return false;
                }
                if !matches!(
                    vals[0].as_str(),
                    "cpu"
                        | "mem"
                        | "net"
                        | "proc"
                        | "gpu0"
                        | "gpu1"
                        | "gpu2"
                        | "gpu3"
                        | "gpu4"
                        | "gpu5"
                ) {
                    self.valid_error = "Invalid box name in config value presets!".into();
                    return false;
                }
                if !matches!(vals[1].as_str(), "0" | "1") {
                    self.valid_error = "Invalid position value in config value presets!".into();
                    return false;
                }
                if !VALID_GRAPH_SYMBOLS_DEF.contains(&vals[2].as_str()) {
                    self.valid_error = "Invalid graph name in config value presets!".into();
                    return false;
                }
            }
            new_presets.push(preset);
        }

        self.preset_list = new_presets;
        true
    }

    //* Apply selected preset
    pub fn apply_preset(&mut self, preset: &str, term: &Term, shared: &Shared) -> bool {
        let mut boxes = String::new();
        for bx in ssplit(preset, ',') {
            let vals = ssplit(&bx, ':');
            boxes += &vals[0];
            boxes.push(' ');
        }
        boxes.pop();

        let min_size = Term::get_min_size(&boxes, shared);
        if term.width < min_size[0] || term.height < min_size[1] {
            return false;
        }

        for bx in ssplit(preset, ',') {
            let vals = ssplit(&bx, ':');
            match vals[0].as_str() {
                "cpu" => self.set_b("cpu_bottom", vals[1] != "0"),
                "mem" => self.set_b("mem_below_net", vals[1] != "0"),
                "proc" => self.set_b("proc_left", vals[1] != "0"),
                _ => {}
            }
            if vals[0].starts_with("gpu") {
                self.set_s("graph_symbol_gpu", &vals[2]);
            } else {
                self.set_s(&format!("graph_symbol_{}", vals[0]), &vals[2]);
            }
        }

        if self.set_boxes(&boxes, shared) {
            self.set_s("shown_boxes", &boxes);
            return true;
        }
        false
    }

    pub fn int_valid(&mut self, name: &str, value: &str) -> bool {
        let i_value = match stoi(value) {
            Ok(v) => v,
            Err(StoiError::Range) => {
                self.valid_error = "Value out of range!".into();
                return false;
            }
            Err(StoiError::Invalid) => {
                self.valid_error = "Invalid numerical value!".into();
                return false;
            }
        };
        const ONE_DAY_MILLIS: i32 = 1000 * 60 * 60 * 24;
        if name == "update_ms" && i_value < 100 {
            self.valid_error = "Config value update_ms set too low (<100).".into();
        } else if name == "update_ms" && i_value > ONE_DAY_MILLIS {
            self.valid_error = format!("Config value update_ms set too high (>{ONE_DAY_MILLIS}).");
        } else if name == "proc_tree_auto_collapse" && i_value < 0 {
            self.valid_error = "Config value proc_tree_auto_collapse must be >= 0.".into();
        } else if name == "proc_tree_auto_collapse" && i_value > 10000 {
            self.valid_error = "Config value proc_tree_auto_collapse set too high (>10000).".into();
        } else {
            return true;
        }
        false
    }

    pub fn valid_box_sizes(boxes: &str, term: &Term, shared: &Shared) -> bool {
        let min_size = Term::get_min_size(boxes, shared);
        term.width >= min_size[0] && term.height >= min_size[1]
    }

    pub fn string_valid(&mut self, name: &str, value: &str, term: &Term, shared: &Shared) -> bool {
        if name == "log_level" && !LOG_LEVELS.contains(&value) {
            self.valid_error = format!("Invalid log_level: {value}");
        } else if name == "graph_symbol" && !VALID_GRAPH_SYMBOLS.contains(&value) {
            self.valid_error = format!("Invalid graph symbol identifier: {value}");
        } else if name.starts_with("graph_symbol_")
            && (value != "default" && !VALID_GRAPH_SYMBOLS.contains(&value))
        {
            self.valid_error = format!("Invalid graph symbol identifier for {name}: {value}");
        } else if name == "shown_boxes" && !self.init_conf {
            if value.is_empty() {
                self.valid_error = "No boxes selected!".into();
            } else if !Self::valid_box_sizes(value, term, shared) {
                self.valid_error = "Terminal too small to display entered boxes!".into();
            } else if !self.set_boxes(value, shared) {
                self.valid_error = "Invalid box name(s) in shown_boxes!".into();
            } else {
                return true;
            }
        } else if gpu_support() && name == "show_gpu_info" && !SHOW_GPU_VALUES.contains(&value) {
            self.valid_error = format!("Invalid value for show_gpu_info: {value}");
        } else if name == "presets" && !self.presets_valid(value) {
            return false;
        } else if name == "version_color"
            && !VERSION_COLOR_NAMES.contains(&value)
            && !is_hex_color(value)
        {
            self.valid_error = format!("Not a color name or #RRGGBB: {value}");
        } else if name == "version_style" && !VERSION_STYLES.contains(&value) {
            self.valid_error = format!("Invalid version_style: {value}");
        } else if name == "cpu_core_map" {
            for map in ssplit(value, ' ') {
                let map_split = ssplit(&map, ':');
                if map_split.len() != 2 || !isint(&map_split[0]) || !isint(&map_split[1]) {
                    self.valid_error = "Invalid formatting of cpu_core_map!".into();
                    return false;
                }
            }
            return true;
        } else if name == "io_graph_speeds" {
            for map in ssplit(value, ' ') {
                let map_split = ssplit(&map, ':');
                if map_split.len() != 2 || map_split[0].is_empty() || !isint(&map_split[1]) {
                    self.valid_error = "Invalid formatting of io_graph_speeds!".into();
                    return false;
                }
            }
            return true;
        } else {
            return true;
        }
        false
    }

    //* Check if string only contains space separated valid names for boxes and set current_boxes
    pub fn set_boxes(&mut self, boxes: &str, shared: &Shared) -> bool {
        let new_boxes = ssplit(boxes, ' ');
        let valid = valid_boxes();
        for bx in &new_boxes {
            if !valid.contains(&bx.as_str()) {
                return false;
            }
            if gpu_support() && bx.starts_with("gpu") {
                let gpu_num: i32 = bx[3..].parse::<i32>().unwrap_or(0) + 1;
                if gpu_num > shared.gpu_count {
                    return false;
                }
            }
        }
        self.current_boxes = new_boxes;
        true
    }

    /// Whether shown_boxes names a gpu box that this machine does not have. A reload takes the boxes unchecked, as in
    /// btop, which then reads past the end of its list of gpu heights
    pub fn shows_missing_gpu(&self, shared: &Shared) -> bool {
        let there = |n: i32| (0..shared.gpu_count).contains(&n);
        gpu_support()
            && shared.gpu_count > 0
            && ssplit(self.get_s("shown_boxes"), ' ')
                .iter()
                .filter_map(|bx| bx.strip_prefix("gpu"))
                .any(|n| !n.parse::<i32>().is_ok_and(there))
    }

    /// The boxes shown when those of the config cannot be
    pub fn set_default_boxes(&mut self, shared: &Shared) {
        self.set_boxes("cpu mem net proc", shared);
        self.set_s("shown_boxes", "cpu mem net proc");
        self.not_changed("shown_boxes");
    }

    //* Toggle box and update config string shown_boxes
    pub fn toggle_box(&mut self, bx: &str, term: &Term, shared: &Shared) -> bool {
        let old_boxes = self.current_boxes.clone();
        if let Some(pos) = self.current_boxes.iter().position(|b| b == bx) {
            self.current_boxes.remove(pos);
        } else {
            self.current_boxes.push(bx.to_string());
        }
        let new_boxes = self.current_boxes.join(" ");
        let min_size = Term::get_min_size(&new_boxes, shared);
        if term.width < min_size[0] || term.height < min_size[1] {
            self.current_boxes = old_boxes;
            return false;
        }
        self.set_s("shown_boxes", &new_boxes);
        true
    }

    /// Load the config file from disk. `term`/`shared` are only consulted when `init_conf` is false.
    pub fn load(
        &mut self,
        conf_file: &Path,
        load_warnings: &mut Vec<String>,
        term: &Term,
        shared: &Shared,
    ) {
        if conf_file.as_os_str().is_empty() {
            return;
        }
        if self.own && own_file::is_toml(conf_file) {
            self.load_toml(conf_file, load_warnings);
            return;
        }
        let bytes = match std::fs::read(conf_file) {
            Ok(b) => b,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.write_new = true;
                }
                return;
            }
        };
        let b = bytes.as_slice();
        let n = b.len();
        let mut p = 0usize;

        let valid_names: Vec<&str> = DESCRIPTIONS
            .iter()
            .filter(|d| d.2.enabled())
            .map(|d| d.0)
            .chain(OWN_STRINGS.iter().map(|e| e.0))
            .collect();

        // istream helpers on (b, p)
        let skip_ws = |p: usize| -> usize {
            let mut p = p;
            while p < n && b[p].is_ascii_whitespace() {
                p += 1;
            }
            p
        };
        let ignore_line = |p: usize| -> usize {
            match b[p.min(n)..].iter().position(|&c| c == b'\n') {
                Some(i) => p + i + 1,
                None => n,
            }
        };
        let getline = |p: usize, d: u8| -> (String, usize) {
            let rest = &b[p.min(n)..];
            match rest.iter().position(|&c| c == d) {
                Some(i) => (from_bytes(&rest[..i]), p + i + 1),
                None => (from_bytes(rest), n),
            }
        };
        // cread >> value: skip whitespace, read up to the next whitespace
        let word = |p: usize| -> (String, usize) {
            let s = skip_ws(p);
            let mut e = s;
            while e < n && !b[e].is_ascii_whitespace() {
                e += 1;
            }
            (from_bytes(&b[s..e]), e)
        };

        if p >= n || b[p] != b'#' {
            self.write_new = true;
        } else {
            let (v_string, np) = getline(p, b'\n');
            p = np;
            if !v_string.contains(VERSION) {
                self.write_new = true;
            }
        }
        while p < n {
            p = skip_ws(p);
            if p < n && b[p] == b'#' {
                p = ignore_line(p);
                continue;
            }
            if p >= n {
                break;
            }
            let (mut name, np) = getline(p, b'=');
            p = np;
            if name.ends_with(' ') {
                name = trim(&name, " ").to_string();
            }
            if !valid_names.contains(&name.as_str()) {
                p = ignore_line(p);
                continue;
            }
            p = skip_ws(p);

            if self.bools.contains_key(name.as_str()) {
                let (value, np) = word(p);
                p = np;
                if !isbool(&value) {
                    load_warnings
                        .push(format!("Got an invalid bool value for config name: {name}"));
                } else {
                    put(&mut self.bools, &name, stobool(&value));
                }
            } else if self.ints.contains_key(name.as_str()) {
                let (value, np) = word(p);
                p = np;
                if !isint(&value) {
                    load_warnings.push(format!(
                        "Got an invalid integer value for config name: {name}"
                    ));
                } else if !self.int_valid(&name, &value) {
                    load_warnings.push(self.valid_error.clone());
                } else {
                    put(&mut self.ints, &name, stoi(&value).unwrap_or(0));
                }
            } else if self.strings.contains_key(name.as_str()) {
                let value;
                if p < n && b[p] == b'"' {
                    let (v, np) = getline(p + 1, b'"');
                    value = v;
                    p = np;
                } else {
                    let (v, np) = word(p);
                    value = v;
                    p = np;
                }
                if !self.string_valid(&name, &value, term, shared) {
                    load_warnings.push(self.valid_error.clone());
                } else {
                    put(&mut self.strings, &name, value);
                }
            }

            p = ignore_line(p);
        }

        if !load_warnings.is_empty() {
            self.write_new = true;
        }
    }

    /// btop's own config folder, for a first start: `$XDG_CONFIG_HOME/btop` or `$HOME/.config/btop`, if it is there. rtop
    /// only reads in it.
    pub fn btop_dir() -> Option<PathBuf> {
        let base = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(x) => PathBuf::from(x),
            None => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
        };
        Some(base.join("btop")).filter(|dir| dir.is_dir())
    }

    /// Returns a valid config dir (rtop's: `$XDG_CONFIG_HOME/rtop` or `$HOME/.config/rtop`), creating it if it is
    /// missing. The dir might be read only: a warning is printed, but the path is returned anyway.
    pub fn get_config_dir() -> Option<PathBuf> {
        const WARN: &str = "\x1b[0;31mWarning: \x1b[0m";
        const VOLATILE: &str = "Logging is disabled, config changes are not persistent";
        let config_dir = if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
            let x = PathBuf::from(x);
            x.exists().then(|| x.join("rtop"))
        } else {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|h| h.exists())
                .map(|h| h.join(".config").join("rtop"))
        };
        let Some(dir) = config_dir else {
            eprintln!(
                "{WARN}Could not determine config path: Make sure `$XDG_CONFIG_HOME` or `$HOME` is set"
            );
            eprintln!("{WARN}{VOLATILE}");
            return None;
        };
        let shown = || {
            std::path::absolute(&dir)
                .unwrap_or_else(|_| dir.clone())
                .display()
                .to_string()
        };
        match std::fs::metadata(&dir) {
            Ok(meta) if meta.is_dir() => {
                let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
                if mode & 0o200 != 0 && !read_only_fs(&dir) {
                    return Some(dir);
                }
                eprintln!("{WARN}`{}` is not writable", shown());
                // If the config is readable we can still use it, but changes will not be persistent
                if mode & 0o400 != 0 {
                    eprintln!("{WARN}{VOLATILE}");
                    return Some(dir);
                }
            }
            Ok(_) => eprintln!("{WARN}`{}` is not a directory", shown()),
            Err(_) => match create_folders(&dir) {
                Ok(()) => return Some(dir),
                Err(e) => eprintln!("{WARN}`{}` could not be created: {e}", shown()),
            },
        }
        eprintln!("{WARN}{VOLATILE}");
        None
    }

    //* The config file's text, in btop's order, with btop's comments and quoting
    pub fn current_config(&self) -> String {
        let mut buffer = format!("#? Config file for btop v.{VERSION}\n");
        for (name, description, plat) in DESCRIPTIONS {
            if !plat.enabled() {
                continue;
            }
            buffer.push('\n');
            if !description.is_empty() {
                buffer += description;
                buffer.push('\n');
            }
            let _ = write!(buffer, "{name} = ");
            if let Some(s) = self.strings.get(name) {
                let _ = write!(buffer, "\"{s}\"");
            } else if let Some(i) = self.ints.get(name) {
                let _ = write!(buffer, "{i}");
            } else if let Some(b) = self.bools.get(name) {
                let _ = write!(buffer, "{b}");
            }
            buffer.push('\n');
        }
        if self.own {
            for (name, description, _) in OWN_STRINGS {
                let _ = write!(
                    buffer,
                    "\n{description}\n{name} = \"{}\"\n",
                    self.get_s(name)
                );
            }
        }
        buffer
    }

    //* Write the config file to disk, if anything calls for it
    //* An rtop.toml says what went wrong
    pub fn write(&mut self) -> Result<(), String> {
        let Some(conf_file) = &self.conf_file else {
            return Ok(());
        };
        if self.toml.is_some() {
            return self.save_toml();
        }
        if conf_file.as_os_str().is_empty() || !self.write_new {
            return Ok(());
        }
        // btop ignores a failure here
        let _ = replace_file(conf_file, &to_bytes(&self.current_config()));
        Ok(())
    }

    /// The config part of btop's `clean_quit`
    pub fn save_on_exit(&mut self) -> Result<(), String> {
        if self.get_b("save_config_on_exit") {
            return self.write();
        }
        Ok(())
    }

    /// Set key `name` from its text, validated as btop validates a value typed in the options menu. The error is
    /// btop's `validError`.
    pub fn set_from_str(
        &mut self,
        name: &str,
        value: &str,
        term: &Term,
        shared: &Shared,
    ) -> Result<(), String> {
        if self.bools.contains_key(name) {
            if !isbool(value) {
                return Err(format!("Got an invalid bool value for config name: {name}"));
            }
            self.set_b(name, stobool(value));
        } else if self.ints.contains_key(name) {
            if !self.int_valid(name, value) {
                return Err(self.valid_error.clone());
            }
            self.set_i(name, stoi(value).unwrap_or(0));
        } else if self.strings.contains_key(name) {
            if !self.string_valid(name, value, term, shared) {
                return Err(self.valid_error.clone());
            }
            self.set_s(name, value);
        } else {
            return Err(format!("Unknown config name: {name}"));
        }
        Ok(())
    }

    //* The `p` (forward) and `P` keys of btop_input.cpp
    pub fn cycle_preset(&mut self, forward: bool, term: &Term, shared: &Shared) -> PresetCycle {
        let disabled = self.get_s("disable_presets").to_string();
        let len = self.preset_list.len() as i32;
        if disabled == "All" || (disabled == "Default" && len <= 1) {
            return PresetCycle::Unchanged;
        }
        let old_preset = self.current_preset;
        let first_preset = i32::from(disabled == "Default");
        let current = if disabled == "Custom" {
            0
        } else {
            match self.current_preset {
                Some(i) if forward && i + 1 >= len => first_preset,
                Some(i) if forward => i + 1,
                Some(i) if i - 1 < first_preset => len - 1,
                Some(i) => i - 1,
                None if forward => first_preset,
                None => len - 1,
            }
        };
        self.current_preset = Some(current);
        if self.current_preset == old_preset {
            return PresetCycle::Unchanged;
        }
        // The list can have shrunk since current_preset was set, where btop would throw
        let Some(preset) = self.preset_list.get(current as usize).cloned() else {
            self.current_preset = old_preset;
            return PresetCycle::Unchanged;
        };
        if !self.apply_preset(&preset, term, shared) {
            self.current_preset = old_preset;
            return PresetCycle::SizeError;
        }
        PresetCycle::Applied
    }
}

/// Replace the value of a key that exists
fn put<T>(map: &mut HashMap<&'static str, T>, name: &str, value: T) {
    if let Some(v) = map.get_mut(name) {
        *v = value;
    }
}

/// btop's `statvfs` test for `ST_RDONLY`
fn read_only_fs(dir: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(dir.as_os_str()))
    else {
        return true;
    };
    // SAFETY: a NUL-terminated path.
    let failed = unsafe { access(path.as_ptr(), W_OK) } != 0;
    failed && std::io::Error::last_os_error().raw_os_error() == Some(EROFS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_btop() {
        let c = Config::new();
        assert_eq!(c.get_s("shown_boxes"), "cpu mem net proc");
        assert_eq!(c.get_i("update_ms"), 2000);
        assert!(c.get_b("rounded_corners"));
        assert_eq!(c.get_s("proc_sorting"), "cpu lazy");
        assert_eq!(c.get_s("clock_format"), "%X");
        // every described key has a default, and every default is described
        for d in DESCRIPTIONS.iter().filter(|d| d.2.enabled()) {
            assert!(
                c.strings.contains_key(d.0)
                    || c.bools.contains_key(d.0)
                    || c.ints.contains_key(d.0),
                "{} has no default",
                d.0
            );
        }
    }

    #[test]
    fn load_reads_btop_conf_format() {
        let dir = std::env::temp_dir().join(format!("rtop-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("btop.conf");
        std::fs::write(
            &f,
            "#? Config file for btop v.1.4.8\n\n#* comment\ncolor_theme = \"nord\"\ntruecolor = False\n\
             update_ms = 1500\nshown_boxes = \"cpu proc\"\nproc_sorting = \"cpu direct\"\nbogus = 1\n\
             graph_symbol = \"nope\"\nrounded_corners=false\n",
        )
        .unwrap();
        let mut c = Config::new();
        c.init_conf = true;
        let mut w = Vec::new();
        c.load(&f, &mut w, &Term::new(), &Shared::default());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(c.get_s("color_theme"), "nord");
        assert!(!c.get_b("truecolor"));
        assert_eq!(c.get_i("update_ms"), 1500);
        assert_eq!(c.get_s("shown_boxes"), "cpu proc");
        assert_eq!(c.get_s("proc_sorting"), "cpu direct");
        assert_eq!(c.get_s("graph_symbol"), "braille");
        assert!(!c.get_b("rounded_corners"));
        assert_eq!(w, vec!["Invalid graph symbol identifier: nope".to_string()]);
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rtop-{name}-{}", std::process::id()))
    }

    /// A terminal of this size and a machine with one GPU
    fn screen(width: i32, height: i32) -> (Term, Shared) {
        let mut term = Term::new();
        (term.width, term.height) = (width, height);
        let shared = Shared {
            gpu_count: 1,
            ..Shared::default()
        };
        (term, shared)
    }

    /// Load `text` as btop's init_config does, and return the config
    fn loaded(name: &str, text: &str) -> (Config, Vec<String>) {
        let f = tmp(name);
        std::fs::write(&f, text).unwrap();
        let mut c = Config::new();
        c.init_conf = true;
        let mut w = Vec::new();
        let (term, shared) = screen(200, 60);
        c.load(&f, &mut w, &term, &shared);
        c.init_conf = false;
        let _ = std::fs::remove_file(&f);
        (c, w)
    }

    // tests/golden/config/ is what btop 1.4.8 on Apple silicon writes (tools/golden/config.sh). Intel's has no gpu settings
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn current_config_is_btops_file() {
        assert_eq!(
            Config::new().current_config(),
            include_str!("../tests/golden/config/default-config.txt")
        );
        let (c, w) = loaded(
            "golden-varied",
            include_str!("../tests/golden/config/varied.in"),
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            c.current_config(),
            include_str!("../tests/golden/config/varied.out")
        );
        let (c, w) = loaded(
            "golden-invalid",
            include_str!("../tests/golden/config/invalid.in"),
        );
        assert!(!w.is_empty() && c.write_new);
        assert_eq!(
            c.current_config(),
            include_str!("../tests/golden/config/invalid.out")
        );
    }

    #[test]
    fn a_current_file_is_left_alone_until_a_key_is_set() {
        let (mut c, _) = loaded("unchanged", &Config::new().current_config());
        assert!(!c.write_new);
        c.set_b("tty_mode", true);
        c.set_s("proc_filter", "x");
        assert!(!c.write_new, "keys the file does not hold");
        c.set_i("update_ms", 2000);
        assert!(c.write_new, "a key the file holds, even to the same value");

        let (c, _) = loaded("old", "#? Config file for btop v.1.3.0\n");
        assert!(c.write_new);
        let (c, _) = loaded("headless", "update_ms = 1500\n");
        assert!(c.write_new);
    }

    #[test]
    fn rtops_own_settings_stand_after_btops() {
        let mut c = Config::new();
        let btops = c.current_config();
        assert!(!btops.contains("version_"));
        c.own = true;
        c.set_s("version_color", "#12abEF");
        c.set_s("version_style", "bold italic");
        assert!(c.write_new);
        let text = c.current_config();
        assert!(text.starts_with(&btops) && text.ends_with("version_style = \"bold italic\"\n"));
        let (c, w) = loaded("own", &text);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            (c.get_s("version_color"), c.get_s("version_style")),
            ("#12abEF", "bold italic")
        );
        // what is no colour or style leaves the default
        for wrong in ["#12abE", "#12abEFG", "12abEF", "Orange", "", "#12ab\u{e9}F"] {
            let (c, w) = loaded(
                "own-wrong",
                &format!("{btops}version_color = \"{wrong}\"\nversion_style = \"loud\"\n"),
            );
            assert_eq!(w.len(), 2, "{wrong}: {w:?}");
            assert_eq!(
                (c.get_s("version_color"), c.get_s("version_style")),
                ("orange", "bold italic")
            );
        }
        let names: Vec<&str> = VERSION_COLORS.iter().map(|e| e.0).collect();
        assert_eq!(names, VERSION_COLOR_NAMES);
    }

    /// btop's strings are bytes: those that are not UTF-8 are written back as they were read
    #[test]
    fn a_rewrite_keeps_the_bytes_of_string_values() {
        let f = tmp("bytes");
        // no version header, so the file is rewritten
        let lines: [&[u8]; 3] = [
            b"custom_cpu_name = \"cpu \xff\x80 name\"",
            b"net_iface = \xe9t\xe9",
            b"disks_filter = \"a\xc3\"",
        ];
        std::fs::write(&f, lines.join(&b'\n')).unwrap();
        let mut c = Config::new();
        c.init_conf = true;
        let (term, shared) = screen(200, 60);
        c.load(&f, &mut Vec::new(), &term, &shared);
        c.conf_file = Some(f.clone());
        c.write().unwrap();
        let written = std::fs::read(&f).unwrap();
        let _ = std::fs::remove_file(&f);
        let written: Vec<&[u8]> = written.split(|&b| b == b'\n').collect();
        for want in [lines[0], b"net_iface = \"\xe9t\xe9\"", lines[2]] {
            assert!(written.contains(&want), "{}", want.escape_ascii());
        }
    }

    #[test]
    fn a_gpu_box_without_a_gpu_is_noticed() {
        let shared = Shared::m4_pro(); // one gpu, where gpus are supported
        let mut c = Config::new();
        for (boxes, missing) in [
            ("cpu mem net proc", false),
            ("cpu gpu0", false),
            ("cpu gpu1", true),
            ("gpu", true),
            ("cpu gpux proc", true),
            ("cpu other", false),
        ] {
            c.set_s("shown_boxes", boxes);
            assert_eq!(
                c.shows_missing_gpu(&shared),
                missing && gpu_support(),
                "{boxes}"
            );
        }
        c.set_default_boxes(&shared);
        assert_eq!(c.get_s("shown_boxes"), "cpu mem net proc");
        assert_eq!(c.current_boxes, ["cpu", "mem", "net", "proc"]);
    }

    #[test]
    fn write_and_save_on_exit() {
        let f = tmp("write");
        let mut c = Config::new();
        c.conf_file = Some(f.clone());
        c.save_on_exit().unwrap();
        assert!(!f.exists(), "nothing changed");
        c.set_i("update_ms", 1500);
        c.set_b("save_config_on_exit", false);
        c.save_on_exit().unwrap();
        assert!(!f.exists(), "save_config_on_exit is off");
        c.set_b("save_config_on_exit", true);
        c.save_on_exit().unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), c.current_config());
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn what_root_makes_belongs_to_the_owner_of_the_folder_around_it() {
        use std::os::unix::fs::{MetadataExt, chown};
        let dir = tmp("owner");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let owner = |path: &Path| {
            let meta = std::fs::metadata(path).unwrap();
            (meta.uid(), meta.gid())
        };
        // only root can give the folder away; for anyone else all of it is theirs anyway
        let root = chown(&dir, Some(1234), Some(2345)).is_ok();
        let (folder, themes) = (dir.join(".config/rtop"), dir.join(".config/rtop/themes"));
        create_folders(&themes).unwrap();
        create_file(&folder.join("rtop.toml"), b"").unwrap();
        for new in [
            ".config",
            ".config/rtop",
            ".config/rtop/themes",
            ".config/rtop/rtop.toml",
        ] {
            assert_eq!(owner(&dir.join(new)).0, owner(&dir).0, "{new}");
            assert!(!root || owner(&dir.join(new)) == (1234, 2345), "{new}");
        }
        // a folder that is there keeps its owner, and in root's own folder all stays root's
        if root {
            chown(&folder, Some(0), Some(0)).unwrap();
            create_folders(&folder.join("more")).unwrap();
            assert_eq!(
                (owner(&folder), owner(&folder.join("more"))),
                ((0, 0), (0, 0))
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_config_is_replaced_whole_and_stays_what_it_was() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
        let dir = tmp("replace");
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        let (file, link) = (dir.join("dotfiles/real.conf"), dir.join("rtop.conf"));
        let rights = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let text = |path: &Path| std::fs::read_to_string(path).unwrap();
        // no file yet, also at the end of a link
        symlink("dotfiles/real.conf", &link).unwrap();
        replace_file(&link, b"one").unwrap();
        assert_eq!(text(&file), "one");
        // a new file under the old name, with its rights; another owner only root can try
        rights(&file, 0o640);
        let _ = chown(&file, Some(1234), Some(2345));
        let old = std::fs::metadata(&file).unwrap();
        replace_file(&link, b"two").unwrap();
        let new = std::fs::metadata(&file).unwrap();
        assert_eq!(text(&file), "two");
        assert_ne!(old.ino(), new.ino());
        assert_eq!(
            (old.mode(), old.uid(), old.gid()),
            (new.mode(), new.uid(), new.gid())
        );
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        // a second name of the file keeps the same text
        let twin = dir.join("dotfiles/twin.conf");
        std::fs::hard_link(&file, &twin).unwrap();
        replace_file(&link, b"three").unwrap();
        assert_eq!((text(&file), text(&twin)), ("three".into(), "three".into()));
        std::fs::remove_file(&twin).unwrap();
        // a folder that takes no new file (root may still write there)
        rights(&dir.join("dotfiles"), 0o555);
        replace_file(&link, b"four").unwrap();
        assert_eq!(text(&file), "four");
        rights(&dir.join("dotfiles"), 0o755);
        // a file that may not be written stays, except for root
        rights(&file, 0o444);
        let may = std::fs::OpenOptions::new().write(true).open(&file).is_ok();
        assert_eq!(replace_file(&link, b"five").is_ok(), may);
        assert_eq!(text(&file), if may { "five" } else { "four" });
        // nothing is left behind
        assert_eq!(std::fs::read_dir(dir.join("dotfiles")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_errors_are_btops() {
        let (term, shared) = screen(200, 60);
        let mut c = Config::new();
        let mut err = |n: &str, v: &str| c.set_from_str(n, v, &term, &shared).unwrap_err();
        // a build without gpu support has no such key
        let gpu_only = |name: &str| name == "show_gpu_info" && !gpu_support();
        for (name, value, want) in [
            (
                "update_ms",
                "99",
                "Config value update_ms set too low (<100).",
            ),
            (
                "update_ms",
                "86400001",
                "Config value update_ms set too high (>86400000).",
            ),
            ("update_ms", "99999999999", "Value out of range!"),
            ("update_ms", "", "Invalid numerical value!"),
            (
                "proc_tree_auto_collapse",
                "-1",
                "Config value proc_tree_auto_collapse must be >= 0.",
            ),
            (
                "proc_tree_auto_collapse",
                "10001",
                "Config value proc_tree_auto_collapse set too high (>10000).",
            ),
            ("log_level", "LOUD", "Invalid log_level: LOUD"),
            (
                "graph_symbol",
                "default",
                "Invalid graph symbol identifier: default",
            ),
            (
                "graph_symbol_cpu",
                "x",
                "Invalid graph symbol identifier for graph_symbol_cpu: x",
            ),
            ("shown_boxes", "", "No boxes selected!"),
            (
                "shown_boxes",
                "cpu gpu1",
                "Invalid box name(s) in shown_boxes!",
            ),
            (
                "show_gpu_info",
                "Maybe",
                "Invalid value for show_gpu_info: Maybe",
            ),
            (
                "presets",
                "cpu:0:tty a:0:tty",
                "Invalid box name in config value presets!",
            ),
            (
                "presets",
                "cpu:2:tty",
                "Invalid position value in config value presets!",
            ),
            (
                "presets",
                "cpu:0:dots",
                "Invalid graph name in config value presets!",
            ),
            (
                "presets",
                "cpu:0",
                "Malformatted preset in config value presets!",
            ),
            (
                "presets",
                "cpu:0:tty,mem:0:tty,net:0:tty,proc:0:tty,gpu0:0:tty",
                "Too many boxes entered for preset!",
            ),
            (
                "presets",
                "cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty cpu:0:tty",
                "Too many presets entered!",
            ),
            ("cpu_core_map", "4:a", "Invalid formatting of cpu_core_map!"),
            (
                "io_graph_speeds",
                ":1",
                "Invalid formatting of io_graph_speeds!",
            ),
        ] {
            if !gpu_only(name) {
                assert_eq!(err(name, value), want, "{name} = {value:?}");
            }
        }
        let (small, shared) = screen(40, 10);
        assert_eq!(
            c.set_from_str("shown_boxes", "cpu mem", &small, &shared)
                .unwrap_err(),
            "Terminal too small to display entered boxes!"
        );
        assert!(!c.write_new);
        assert_eq!(c.set_from_str("update_ms", "1500", &term, &shared), Ok(()));
        assert_eq!(c.set_from_str("vim_keys", "True", &term, &shared), Ok(()));
        assert_eq!(c.set_from_str("clock_format", "%H", &term, &shared), Ok(()));
        assert_eq!(
            (
                c.get_i("update_ms"),
                c.get_b("vim_keys"),
                c.get_s("clock_format")
            ),
            (1500, true, "%H")
        );
        assert!(c.write_new);
        assert_eq!((stoi(" -12abc"), stoi("+7")), (Ok(-12), Ok(7)));
    }

    #[test]
    fn preset_keys_cycle_as_btops() {
        let (term, shared) = screen(200, 60);
        let mut c = Config::new();
        let list = c.get_s("presets").to_string();
        assert!(c.presets_valid(&list));
        let press = |c: &mut Config, forward| {
            assert_eq!(
                c.cycle_preset(forward, &term, &shared),
                PresetCycle::Applied
            );
            c.current_preset.unwrap()
        };
        assert_eq!([0; 5].map(|_| press(&mut c, true)), [0, 1, 2, 3, 0]);
        assert_eq!([0; 2].map(|_| press(&mut c, false)), [3, 2]);
        assert_eq!(c.get_s("shown_boxes"), "cpu mem net");
        c.current_preset = None;
        assert_eq!(press(&mut c, false), 3);
        assert_eq!(
            (
                c.get_s("shown_boxes"),
                c.get_s("graph_symbol_cpu"),
                c.get_s("graph_symbol_net")
            ),
            ("cpu net", "block", "tty")
        );

        c.set_s("disable_presets", "Default");
        assert_eq!(press(&mut c, true), 1);
        assert!(c.get_b("cpu_bottom"));
        assert_eq!(press(&mut c, false), 3);
        c.set_s("disable_presets", "Custom");
        assert_eq!(press(&mut c, true), 0);
        assert_eq!(c.cycle_preset(true, &term, &shared), PresetCycle::Unchanged);
        c.set_s("disable_presets", "All");
        assert_eq!(c.cycle_preset(true, &term, &shared), PresetCycle::Unchanged);

        c.set_s("disable_presets", "Off");
        let (small, shared) = screen(40, 10);
        assert_eq!(
            c.cycle_preset(true, &small, &shared),
            PresetCycle::SizeError
        );
        assert_eq!(c.current_preset, Some(0));
    }
}
