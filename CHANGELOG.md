# Changelog

Each release says which btop it matches. The number is rtop's own. 1.0.0 comes only after weeks or months of daily use, once
macOS and Linux both match.

## 0.5.10 (2027-01-01)

Matches the same btop as 0.5.9.

- On Intel Macs, rtop could end up with more memory than btop in Activity Monitor after a spell with many processes. It now asks for
  less memory in every update: in our test 12 MB in place of 20. On Apple Silicon it ends about 0.7 MB higher than before.

## 0.5.9 (2026-12-31)

Matches the same btop as 0.5.8.

- On Linux x86-64, rtop could crash with SIGSEGV when two signals reached it at once, as `kill %1` after Ctrl-Z sends them. One
  now waits for the other.

## 0.5.8 (2026-12-31)

Matches the same btop as 0.5.7.

- `rtop --version` prints one line, as `rtop -v` does. The compiler and the build command are gone.

## 0.5.7 (2026-12-29)

Matches the same btop as 0.5.6. These are faults in how rtop ends and sleeps:

- When a script started from bash runs rtop and the terminal closes, rtop ends. Before, it could stay behind, stopped, for good.
- After Ctrl-Z, `kill %1` ends rtop, as it ends btop. Before, rtop stayed stopped.
- Ctrl-Z in a script: rtop always leaves its screen first, and one `fg` brings it back. btop has this fault too.

## 0.5.6 (2026-12-28)

Matches the same btop as 0.5.5.

- On Linux, with a filter of many nested repeats, one process that takes too long to compare no longer empties the whole list after
  eight updates (since 0.5.5). It is left out, and the others are shown.

## 0.5.5 (2026-12-28)

Matches the same btop as 0.5.4.

- The programs for macOS have a Developer ID signature and are notarized by Apple: a Mac also runs the one that a browser
  downloaded.
- Each file of a release has a signature (`.minisig`), and the README says how to check it.
- On Linux a process filter with many nested repeats, such as `!a++++++++++++b`, no longer freezes rtop or takes gigabytes of
  memory. rtop gives up on such a pattern, and shows no process until you change it.
- A recording in which processes are each other's parent no longer crashes the tree view.
- The parts that read files, keys and patterns are now fuzzed after every release (`fuzz/`). That is how these two faults were found.

## 0.5.4 (2026-12-27)

Matches the same btop as 0.5.3.

- On Linux with temperature sensors the CPU box needs about a tenth less CPU time: the files of the sensors stay open. With one
  update every two seconds rtop was only as fast as btop there.

## 0.5.3 (2026-12-27)

Matches the same btop as 0.5.2.

- On macOS an update takes a little less CPU time: the name of a disk is read once. With all boxes shown it is about 4 % less.

## 0.5.2 (2026-12-27)

Matches the same btop as 0.5.1.

- On Linux an update takes about a fifth less CPU time: files that are read at each update stay open.

## 0.5.1 (2026-12-27)

Matches the same btop as 0.5.0.

- rtop runs on Intel Macs: compared with btop on a MacBook Pro of 2019. It needs half of btop's CPU time and memory there.
- On Intel Macs rtop shows the GPUs, which btop does not: load, memory, temperature, power and clocks of an AMD card, and the load
  of Intel's chip. `shown_gpus` under `[gpu]` in `rtop.toml` says which makers are shown.

## 0.5.0 (2026-12-26)

Matches the same btop as 0.4.7.

- Linux on x86-64 shows GPUs as btop does there: NVIDIA, AMD (with ROCm or without it) and Intel. So far this is compared with
  btop on made-up cards only, none in a real machine. If something is wrong with yours, please open an issue; `shown_gpus = []`
  under `[gpu]` in `rtop.toml` keeps rtop away from the drivers.

## 0.4.7 (2026-12-26)

Matches the same btop as 0.4.6.

- A signal is sent only by a real click or a key. In btop, moving the mouse by one cell with its button held, on the chosen
  signal or on "Yes", counts as a click and sends it. rtop did the same until now.

## 0.4.6 (2026-12-26)

Matches the same btop as 0.4.5.

- Clicks go on working when a terminal multiplexer reattaches the pane. btop asks for two click formats and reads only one;
  after a reattach the other could be the one in use. rtop now asks only for the one it reads.
- Linux on x86-64 is now compared with btop as Linux on ARM is, in containers. One difference came up and is gone: the speed of a
  network whose counter wraps.

## 0.4.5 (2026-12-26)

Matches the same btop as 0.4.4.

- A click on `rtop v…`, or the key `v`, shows how long rtop has been running and what it uses: CPU, memory, updates and what one
  costs. It fits into every window.

## 0.4.4 (2026-12-26)

Matches the same btop as 0.4.3.

- Updates come as often as btop's, also when each one takes long: with 3,000 processes and an update every 200 ms, 5.0 a second
  instead of 4.7. Half of the time between two updates always stays for the keys.

## 0.4.3 (2026-12-26)

Matches the same btop as 0.4.2.

- A reload with Ctrl-R no longer ends rtop when the process box is on the screen and the config file does not list it. btop
  1.4.8 aborts there.
- `sudo rtop` gives the folders it makes, such as `~/.config/rtop/themes`, to the owner of the folder around them, as it did with
  new files. They were root's before.
- Less memory on macOS when many processes run: 12.6 to 13.2 MB with 3,000 of them, where btop has 19.6 to 21.9 MB.

## 0.4.2 (2026-12-25)

Matches the same btop as 0.4.1. However rtop ends, it leaves the terminal clean and one line that says what happened:

- A quit says how long rtop ran, a signal its name, a crash also where to report it. That holds from the first moment on, and
  when a second signal ends an rtop that hangs.
- After `kill -9`, or when the system runs out of memory, no program can clean up by itself. A small shell, `terminal-keeper`,
  waits beside rtop and does it.

## 0.4.1 (2026-12-25)

Matches the same btop as 0.4.0.

- The name and version on the CPU box are now bold and italic. `version_style = "bold"` in `rtop.toml` gives the old look.

## 0.4.0 (2026-12-25)

Matches the same btop as 0.3.1. rtop has a config file of its own, `~/.config/rtop/rtop.toml`:

- TOML, with a section for each box, short names and a table for each preset. `rtop --default-config` prints every setting.
- The first start with this version takes over `rtop.conf`, or else btop's `btop.conf`. Both stay as they are, and have no
  effect afterwards.
- A save changes only the lines that need it. Comments, order and settings that rtop doesn't know stay.
- What is wrong in the file is said in the terminal: at the start, or after a reload when rtop ends.
- `-c FILE.conf` reads and saves btop's format as before.
- Started as root in another user's folder, rtop gives a new file to that user.

## 0.3.1 (2026-12-25)

The first release for everyone, on GitHub and in Homebrew. Matches the same btop as 0.3.0.

- A first start takes over btop's settings from `~/.config/btop/btop.conf` and finds the themes added to btop. rtop never writes
  there: it saves to `~/.config/rtop/rtop.conf`.
- Binaries for macOS on Apple Silicon and for Linux on ARM and x86-64.

## 0.3.0 (2026-12-25)

Matches the same btop as 0.2.1. The menus are now rtop's own:

- Lighter surfaces instead of black, mixed from the colours of the theme. The options show their sections as tabs, every
  second item on a stripe, and what is on, off or a value in its own colour. The keys stand on the lower edge.
- `h`, `j`, `k` and `l` work in every menu, also without the option "Vim keys": `1` to `6` choose the section, `j` and `k` the
  item, `h` and `l` the value.
- The name and version on the CPU box are orange. `version_color` and `version_style` change that, in the options or in
  `rtop.conf`: a colour's name, any `#RRGGBB` or the theme's, and bold, italic, both or none.
- The text on themes names rtop's own folder for them.

## 0.2.1 (2026-12-25)

Matches the same btop as 0.2.0, in the same places. Fixes from the first part of the speed and stability check:

- A disk that is unmounted no longer leaves a sleeping thread behind.
- Reloading a config that names a GPU box the machine lacks shows the default boxes instead of crashing.
- After Ctrl-Z and `fg` nothing is drawn on the shell's screen. Ctrl-Z also works while the window is too small.
- After a crash the terminal has its options back.
- A key typed while rtop is updating is no longer lost.
- When rtop is ended from outside (`kill`, a logout), it gives the terminal back and saves the settings.
- rtop ends when its terminal is gone. Started with `nohup`, it kept a core busy then.
- A full disk or a crash while the settings are saved no longer costs the settings.

## 0.2.0 (2026-12-25)

Matches btop++ 1.4.8 on macOS (Apple Silicon) and, for every box, on Linux on ARM (tested in Docker, without sensors, battery
or GPU). What rtop shows as its own: the logo, its version and its address.

- Linux: the process box, with tree, filter, details, signals and nice values.
- A compact logo in its own colours, in the menu, the help, the options and the empty screen.
- `rtop v…` on the edge of the CPU box.
- The help names rtop's address instead of btop's.

## 0.1.0 (2026-12-25)

Matches btop++ 1.4.8 on macOS (Apple Silicon), cell by cell; the logo is rtop's own.

- All boxes: cpu, gpu, memory, disks, network and processes, with btop's themes, presets and config file.
- Main menu, help and options, and the keys and mouse buttons of every box. In the process box: tree, filter with patterns, details,
  pause, follow, sorting; terminate, kill, any signal, and nice values.
- Linux: cpu, memory, disks and network on ARM (tested in Docker). Its process list is still empty.
- Uses at most as much CPU and memory as btop.
- `rtop --version` says which commit it was built from.
- A recording can be replayed, for tests. rtop then sends no signals.
