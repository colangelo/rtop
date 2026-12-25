// Port of btop_cli.cpp and btop_cli.hpp (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The command line. The texts are btop's, with rtop's name and version in place of btop's.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;

use crate::config::{Config, StoiError, stoi};

const BOLD: &str = "\x1b[1m";
const BOLD_UNDERLINE: &str = "\x1b[1;4m";
const BOLD_RED: &str = "\x1b[1;31m";
const BOLD_GREEN: &str = "\x1b[1;32m";
const BOLD_YELLOW: &str = "\x1b[1;33m";
const BOLD_BRIGHT_BLACK: &str = "\x1b[1;90m";
const YELLOW: &str = "\x1b[33m";
const RESET: &str = "\x1b[0m";

/// Configuration options set via the command line.
#[derive(Default, Debug, PartialEq)]
pub struct Cli {
    /// Alternate path to a configuration file
    pub config_file: Option<PathBuf>,
    /// Enable debug mode with additional logs and metrics
    pub debug: bool,
    /// Set an initial process filter.
    pub filter: Option<String>,
    /// Only use ANSI supported graph symbols and colors
    pub force_tty: Option<bool>,
    /// Use UTF-8 locale even if not detected
    pub force_utf: bool,
    /// Disable true color and only use 256 color mode
    pub low_color: bool,
    /// Start with one of the provided presets
    pub preset: Option<u32>,
    /// Path to a custom themes directory
    pub themes_dir: Option<PathBuf>,
    /// The initial refresh rate
    pub updates: Option<u32>,
}

// A closed pipe (`rtop --help | head`) is not an error worth reporting, so the writes' results are dropped.

fn version(out: &mut dyn Write) {
    let commit = env!("RTOP_COMMIT");
    let plus = if commit.is_empty() { "" } else { "+" };
    let _ = writeln!(
        out,
        "rtop version: {BOLD}{}{plus}{commit}{RESET}",
        env!("CARGO_PKG_VERSION")
    );
}

fn build_info(out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "Compiled with: rustc ({})",
        env!("RTOP_COMPILER_VERSION")
    );
    let _ = writeln!(out, "Configured with: {}", env!("RTOP_BUILD_COMMAND"));
}

pub fn error(out: &mut dyn Write, msg: &str) {
    let _ = writeln!(out, "{BOLD_RED}error:{RESET} {msg}\n");
}

/// The value of a flag that needs one, or btop's error for its absence
fn value<'a>(
    it: &mut std::slice::Iter<'a, OsString>,
    what: &str,
    out: &mut dyn Write,
) -> Result<&'a OsString, i32> {
    it.next().ok_or_else(|| {
        error(out, &format!("{what} requires an argument"));
        1
    })
}

/// The number of a flag that takes one (`std::stoi`)
fn number(arg: &OsString, what: &str, out: &mut dyn Write) -> Result<i32, i32> {
    let arg = arg.to_string_lossy();
    stoi(&arg).map_err(|e| {
        match e {
            StoiError::Invalid => error(out, &format!("{what} must be a positive number")),
            StoiError::Range => error(out, &format!("{what} argument is out of range: {arg}")),
        }
        1
    })
}

/// Parse the command line arguments (without the program's name). `Err` is the exit code; with a code other than 0
/// the caller prints `usage` and `help_hint`, as btop's `main` does.
pub fn parse(args: &[OsString], tty: bool, out: &mut dyn Write) -> Result<Cli, i32> {
    let mut cli = Cli::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.to_str().unwrap_or("") {
            "--default-config" => {
                default_config(!crate::draw::looks_like_btop(), tty, out);
                return Err(0);
            }
            "-h" | "--help" => {
                usage(out);
                help(out);
                return Err(0);
            }
            "-v" | "-V" => {
                version(out);
                return Err(0);
            }
            "--version" => {
                version(out);
                build_info(out);
                return Err(0);
            }
            "-d" | "--debug" => cli.debug = true,
            "--force-utf" => cli.force_utf = true,
            "-l" | "--low-color" => cli.low_color = true,
            flag @ ("-t" | "--tty" | "--no-tty") => {
                if cli.force_tty.is_some() {
                    error(out, "tty mode can't be set twice");
                    return Err(1);
                }
                cli.force_tty = Some(flag != "--no-tty");
            }
            "-c" | "--config" => {
                let file = PathBuf::from(value(&mut it, "Config", out)?);
                if file.is_dir() {
                    error(out, "Config file can't be a directory");
                    return Err(1);
                }
                cli.config_file = Some(file);
            }
            "-f" | "--filter" => {
                let filter = value(&mut it, "Filter", out)?;
                cli.filter = Some(filter.to_string_lossy().into_owned());
            }
            "-p" | "--preset" => {
                let arg = value(&mut it, "Preset", out)?;
                cli.preset = Some(number(arg, "Preset", out)?.clamp(0, 9) as u32);
            }
            "--themes-dir" => {
                let dir = PathBuf::from(value(&mut it, "Themes directory", out)?);
                if !dir.is_dir() {
                    error(out, "Themes directory does not exist or is not a directory");
                    return Err(1);
                }
                cli.themes_dir = Some(dir);
            }
            "-u" | "--update" => {
                let arg = value(&mut it, "Update", out)?;
                cli.updates = Some(number(arg, "Update", out)?.max(100) as u32);
            }
            _ => {
                let arg = arg.to_string_lossy();
                error(out, &format!("Unknown argument '{YELLOW}{arg}{RESET}'"));
                return Err(1);
            }
        }
    }
    Ok(cli)
}

/// Print the default config: the command line is read before any config file, so these are the defaults
///
/// `own`: rtop.toml, else btop's format
pub fn default_config(own: bool, tty: bool, out: &mut dyn Write) {
    let config = if own {
        crate::config::own_file::default_text()
    } else {
        Config::new().current_config()
    };
    if !tty {
        let _ = out.write_all(config.as_bytes());
        return;
    }
    let mut buffer = String::new();
    // The config ends in `\n`: without it, no empty line is added at the very end
    for line in config.strip_suffix('\n').unwrap_or(&config).split('\n') {
        // in our own format a setting is a comment without a space, and [section] has no value
        let is_note = line.starts_with("# ") || line == "#" || (!own && line.starts_with('#'));
        if own && line.trim_start_matches('#').starts_with('[') {
            buffer += &format!("{BOLD}{line}{RESET}\n");
        } else if is_note {
            buffer += &format!("{BOLD_BRIGHT_BLACK}{line}{RESET}\n");
        } else if let Some((name, value)) = line.split_once('=') {
            buffer += &format!("{BOLD_YELLOW}{name}{RESET}={BOLD_GREEN}{value}{RESET}\n");
        } else {
            buffer.push('\n');
        }
    }
    let _ = out.write_all(buffer.as_bytes());
}

/// Print a usage header
pub fn usage(out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "{BOLD_UNDERLINE}Usage:{RESET} {BOLD}rtop{RESET} [OPTIONS]\n"
    );
}

/// Print a help message
pub fn help(out: &mut dyn Write) {
    let _ = writeln!(out, "{BOLD_UNDERLINE}Options:{RESET}");
    for (flag, text) in [
        ("-c, --config", " <file>     Path to a config file"),
        (
            "-d, --debug",
            "             Start in debug mode with additional logs and metrics",
        ),
        ("-f, --filter", " <filter>   Set an initial process filter"),
        (
            "    --force-utf",
            "         Override automatic UTF locale detection",
        ),
        (
            "-l, --low-color",
            "         Disable true color, 256 colors only",
        ),
        ("-p, --preset", " <id>       Start with a preset (0-9)"),
        (
            "-t, --tty",
            "               Force tty mode with ANSI graph symbols and 16 colors only",
        ),
        (
            "    --themes-dir",
            " <dir>  Path to a custom themes directory",
        ),
        ("    --no-tty", "            Force disable tty mode"),
        (
            "-u, --update",
            " <ms>       Set an initial update rate in milliseconds",
        ),
        (
            "    --default-config",
            "    Print default config to standard output",
        ),
        (
            "-h, --help",
            "              Show this help message and exit",
        ),
        (
            "-V, --version",
            "           Show a version message and exit (more with --version)",
        ),
    ] {
        let _ = writeln!(out, "  {BOLD}{flag}{RESET}{text}");
    }
}

/// Print a hint on how to show more help
pub fn help_hint(out: &mut dyn Write) {
    let _ = writeln!(out, "For more information, try '{BOLD}--help{RESET}'");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> (Result<Cli, i32>, String) {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let mut out = Vec::new();
        let r = parse(&args, false, &mut out);
        (r, String::from_utf8(out).unwrap())
    }

    #[test]
    fn flags() {
        let (cli, out) = run(&[
            "-c",
            "/nonexistent/x.conf",
            "-d",
            "-f",
            "vim",
            "--force-utf",
            "-l",
            "-p",
            "12",
            "--no-tty",
            "-u",
            "5",
            "--themes-dir",
            "/",
        ]);
        assert_eq!(out, "");
        assert_eq!(
            cli.unwrap(),
            Cli {
                config_file: Some("/nonexistent/x.conf".into()),
                debug: true,
                filter: Some("vim".into()),
                force_tty: Some(false),
                force_utf: true,
                low_color: true,
                preset: Some(9),
                themes_dir: Some("/".into()),
                updates: Some(100),
            }
        );
        let (cli, _) = run(&["--preset", "-1", "--update", "1500ms", "-t"]);
        let cli = cli.unwrap();
        assert_eq!(
            (cli.preset, cli.updates, cli.force_tty),
            (Some(0), Some(1500), Some(true))
        );
    }

    #[test]
    fn errors() {
        for (args, want) in [
            (&["-t", "--no-tty"][..], "tty mode can't be set twice"),
            (&["-c"], "Config requires an argument"),
            (&["-c", "/"], "Config file can't be a directory"),
            (&["-f"], "Filter requires an argument"),
            (&["-p"], "Preset requires an argument"),
            (&["-p", "x"], "Preset must be a positive number"),
            (
                &["-p", "99999999999"],
                "Preset argument is out of range: 99999999999",
            ),
            (&["--themes-dir"], "Themes directory requires an argument"),
            (
                &["--themes-dir", "/nonexistent"],
                "Themes directory does not exist or is not a directory",
            ),
            (&["-u"], "Update requires an argument"),
            (&["-u", "x"], "Update must be a positive number"),
            (&["--bogus"], "Unknown argument '\x1b[33m--bogus\x1b[0m'"),
        ] {
            let (r, out) = run(args);
            assert_eq!(r, Err(1), "{args:?}");
            assert_eq!(out, format!("\x1b[1;31merror:\x1b[0m {want}\n\n"));
        }
    }

    #[test]
    fn coloured_default_config() {
        let mut out = Vec::new();
        default_config(false, true, &mut out);
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("\x1b[1;90m#? Config file for btop v.1.4.8\x1b[0m\n\n"));
        assert!(out.contains("\n\x1b[1;33mupdate_ms \x1b[0m=\x1b[1;32m 2000\x1b[0m\n"));
        assert!(!out.ends_with("\n\n"));

        let mut out = Vec::new();
        default_config(true, true, &mut out);
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("\x1b[1;90m# rtop's settings"));
        assert!(out.contains("\n\x1b[1m[cpu]\x1b[0m\n"));
        assert!(out.contains("\n\x1b[1;33m#update_ms \x1b[0m=\x1b[1;32m 2000\x1b[0m\n"));
    }
}
