<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/header-dark.png">
    <img src="assets/header-light.png" alt="rtop: btop++, in Rust" width="660">
  </picture>
</h1>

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

### Homebrew (macOS, Linux)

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
cargo install --git https://github.com/colangelo/rtop --tag v0.5.4
```

## What it shows

- CPU: every core, temperatures, load, and the GPU, also in a box of its own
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
- a click on `rtop v…`, or the key `v`, shows how long rtop has been running and what it uses;
- on Intel Macs rtop shows the GPUs, which btop does not;
- in the menus that send a signal only a click counts. In btop a mouse that moves by one cell with its button held sends it too;
- however rtop ends, also by a crash or `kill -9`, it leaves the terminal clean and one line that says what happened. For
  `kill -9` a small shell, `terminal-keeper`, waits beside it.

<p align="center">
  <img src="assets/options.png" alt="The options menu" width="850">
</p>

## Where it runs

| System | State |
|---|---|
| macOS, Apple Silicon | Compared with btop on an M4 Pro and an M5 Max |
| macOS, Intel | Compared with btop on a MacBook Pro of 2019. rtop shows its two GPUs too, AMD's and Intel's, which btop does not |
| Linux, ARM | Compared with btop in containers, so without real sensors, battery or GPU |
| Linux, x86-64 | The same comparison, but emulated, so its speed is not measured. GPUs of NVIDIA, AMD and Intel: made-up ones, none in a real machine yet |
| BSD | Not supported |

GPUs are shown on Apple Silicon and on Linux on x86-64, as in btop, and on Intel Macs. For an Intel GPU, Linux wants a right that
only root has by default: `sudo setcap cap_perfmon=+ep "$(readlink -f "$(command -v rtop)")"`. The Linux binaries need glibc 2.34
or newer (Debian 12, Ubuntu 22.04, RHEL 9).

## Speed

CPU time for one update of the screen, compared with btop:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/speed-dark.svg">
    <img src="assets/speed-light.svg" alt="CPU time for one update of the screen, rtop as a share of btop: 36% and 32% with all five boxes, 12% and 11% for the CPU box, 6% for the GPU box, on an M4 Pro and an M5 Max" width="860">
  </picture>
</p>

With all five boxes on the screen and the default of one update every two seconds:

| | btop 1.4.8 | rtop 0.4.2 |
|:---|---:|---:|
| CPU, M4 Pro | 1.02% | **0.35%** |
| CPU, M5 Max | 1.45% | **0.38%** |
| Memory, M4 Pro | 17.0&nbsp;MB | **13.3&nbsp;MB** |
| Memory, M5 Max | 16.4&nbsp;MB | **13.1&nbsp;MB** |
| Memory, Linux on ARM | 6.1&nbsp;MB | **3.9&nbsp;MB** |
| First picture, M4 Pro | 0.25&nbsp;s | **0.17&nbsp;s** |
| First picture, M5 Max | 0.21&nbsp;s | **0.15&nbsp;s** |

- At five updates a second btop cannot keep up on these Macs: with a menu open it draws about two of the five, rtop nearly all.
- On Linux (ARM) an update with all boxes costs rtop about two thirds of btop's CPU time at five updates a second, and about
  three quarters at one every two seconds. With temperature sensors and a battery to read it is about four fifths at both.
- On a MacBook Pro of 2019 (Intel) an update costs rtop about half of btop's CPU time, and it needs 7.4&nbsp;MB of memory where
  btop needs 18.3&nbsp;MB.
- rtop needed less CPU time for an update in all 106 comparisons, which also cover small and large windows, the filter and the help.

<details>
<summary>How this was measured</summary>

Both programs ran side by side with the same settings, in a window of 125x49 characters; the chart is from runs at five updates a
second. CPU is in percent of one core. Both Macs did other work at the same time. Linux ran in a container, which has few
processes and no sensors. The small shell that waits beside rtop (see above) takes another 1.4&nbsp;MB, which is not in the table.
`just perf` compares the two on your machine.

</details>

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
