# `rtop` btop++, in Rust

<p align="center">
  <a href="https://github.com/colangelo/rtop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/colangelo/rtop/ci.yml?branch=main" alt="CI"></a>
  <a href="https://github.com/colangelo/rtop/releases"><img src="https://img.shields.io/github/v/release/colangelo/rtop" alt="Release"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-2024-dea584?logo=rust" alt="Rust 2024 edition"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/dependencies-0-brightgreen" alt="No dependencies"></a>
  <a href="https://github.com/aristocratos/btop/releases/tag/v1.4.8"><img src="https://img.shields.io/badge/matches-btop%201.4.8-F7931E" alt="Matches btop 1.4.8"></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/colangelo/rtop"><img src="https://api.scorecard.dev/projects/github.com/colangelo/rtop/badge" alt="OpenSSF Scorecard"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-green.svg" alt="License"></a>
</p>

[btop++](https://github.com/aristocratos/btop) rebuilt in Rust: the same screen, keys, themes and config, for about a third of the
CPU time.

<p align="center">
  <img src="assets/main.png" alt="rtop: CPU, memory, disks, network and processes" width="850">
</p>

## Coming from btop

Just start `rtop`. The first time, it takes over your settings from `~/.config/btop/btop.conf` and finds the themes you added to
btop. It never writes to btop's files: rtop's own settings are in `~/.config/rtop/rtop.toml`.

`rtop --default-config` prints every setting with what it does. The options menu saves too, and changes only the lines it has to:
your comments and your order stay.

To share one file between the two: `rtop -c ~/.config/btop/btop.conf`.

## Install

### Homebrew (macOS on Apple Silicon, Linux)

```bash
brew install colangelo/tap/rtop
```

### From releases

Download the file for your system from [Releases](https://github.com/colangelo/rtop/releases), check it against `SHA256SUMS`,
then:

```bash
tar -xzf rtop-*.tar.gz
install -m755 rtop-*/rtop ~/.local/bin/
```

### From source

```bash
cargo install --git https://github.com/colangelo/rtop --tag v0.4.2
```

## What it shows

- CPU: every core, temperatures, load, and the GPU on Apple Silicon, also in a box of its own
- Memory, swap and disks with their activity
- Network speeds, with graphs that scale by themselves
- Processes: tree, filter, details, sorting; terminate, kill, any signal, nice values
- btop's 41 themes, presets, mouse control and options menu

<p align="center">
  <img src="assets/gpu.png" alt="The GPU box and the process tree, in the theme tokyo-night" width="850">
</p>

## What differs from btop

The boxes are compared with btop's cell by cell: character, colour and style. On purpose, these differ:

- the menus have their own look, and `h` `j` `k` `l` work in all of them;
- the logo, and `rtop v…` on the edge of the CPU box (`version_color` and `version_style` change its look);
- however rtop ends, also by a crash or `kill -9`, it leaves the terminal clean and one line that says what happened. For
  `kill -9` a small shell, `terminal-keeper`, waits beside it.

<p align="center">
  <img src="assets/options.png" alt="The options menu" width="850">
</p>

## Where it runs

| System | State |
|---|---|
| macOS, Apple Silicon | Compared with btop on an M4 Pro and an M5 Max |
| Linux, ARM | Compared with btop in containers, so without real sensors, battery or GPU |
| Linux, x86-64 | Passes the unit tests; not yet compared with btop |
| macOS on Intel, BSD | Not supported |

GPUs are shown on Apple Silicon only. The Linux binaries need glibc 2.34 or newer (Debian 12, Ubuntu 22.04, RHEL 9).

## Cost

Both programs side by side for 60 seconds on an M4 Pro, all five boxes at 125x49 characters, an update every 2 seconds:

| | CPU time | Memory | First frame |
|---|---|---|---|
| btop 1.4.8 | 0.63 s | 17.3 MB | 0.40 s |
| rtop 0.3.1 | 0.21 s | 13.2 MB | 0.30 s |

`just perf` measures it on your Mac.

## Status

rtop is young: the first release is from December 2026, and it stays below 1.0 until it has had months of daily use. If a cell
looks different from btop 1.4.8, please [open an issue](https://github.com/colangelo/rtop/issues) with the size of your terminal
and your config. What each release brings: [CHANGELOG.md](CHANGELOG.md).

## Development

`just check` formats, lints and tests; `just fidelity 120x40` runs rtop and btop in two terminals of that size and compares every
cell ([how](tools/fidelity/README.md)). The expected values in `tests/golden` were recorded from btop's own code
(`tools/golden`).

## Credits and licence

rtop is a port of [btop++](https://github.com/aristocratos/btop) by Aristocratos: the design, the themes and the behaviour are
btop's. Parts follow [btop-rust](https://github.com/EriksRemess/btop-rust) by Ēriks Remess, and the filter's patterns LLVM's
libc++. See [NOTICE](NOTICE). Licensed under [Apache-2.0](LICENSE).
