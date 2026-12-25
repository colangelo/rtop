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

## Speed

rtop 0.4.2 and btop 1.4.8 ran side by side with the same settings, in a window of 125x49 characters. CPU time is in percent of
one core. "Per update" is what one update of the screen costs rtop, compared with btop.

**Five updates a second:**

| What is on the screen | M4 Pro: btop | rtop | per update | M5 Max: btop | rtop | per update |
|---|---|---|---|---|---|---|
| All five boxes | 5.1 % | 3.1 % | **36 %** | 7.9 % | 3.3 % | **32 %** |
| CPU | 5.4 % | 0.7 % | **12 %** | 8.7 % | 1.0 % | **11 %** |
| GPU | 3.6 % | 0.2 % | **6 %** | 5.1 % | 0.3 % | **6 %** |
| Memory and disks | 4.8 % | 1.0 % | **20 %** | 5.6 % | 1.3 % | **23 %** |
| Network | 4.0 % | 0.4 % | **9 %** | 6.8 % | 0.5 % | **7 %** |
| Processes | 5.2 % | 1.5 % | **28 %** | 9.3 % | 1.8 % | **19 %** |
| Processes as a tree | 6.1 % | 1.8 % | **27 %** | 7.8 % | 1.8 % | **24 %** |
| Options menu over all boxes | 4.1 % | 2.7 % | **25 %** | 6.8 % | 3.2 % | **22 %** |

The total alone would hide something: at this speed btop skips updates. With all boxes it drew 3.4 pictures a second on the
M4 Pro and rtop 5.8 (the clock counts too), with a menu open 1.9 and 4.8.

**One update every two seconds**, the default, with all five boxes:

| | btop | rtop | per update |
|---|---|---|---|
| M4 Pro | 1.02 % | 0.35 % | **34 %** |
| M5 Max | 1.45 % | 0.38 % | **26 %** |

**Memory and start**, with all five boxes:

| | Memory: btop | rtop | First picture: btop | rtop |
|---|---|---|---|---|
| M4 Pro | 18.6 MB | 13.3 MB | 0.25 s | 0.17 s |
| M5 Max | 17.7 MB | 13.3 MB | 0.21 s | 0.15 s |
| Linux, ARM | 6.1 MB | 3.9 MB | under 0.01 s | under 0.01 s |

**Linux on ARM**, in a container, five updates a second: an update costs rtop 73 % of btop's CPU time with all boxes, 67 % with
the tree and 36 % with the options menu open.

In all 106 comparisons, which also cover small and large windows, the filter, the details of a process and the help, rtop needed
less CPU time per update than btop. What to know about the numbers: both Macs did other work at the same time, a container has
few processes and no sensors, and the small shell that waits beside rtop (see above) takes another 1.4 MB. `just perf` compares the
two on your machine.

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
