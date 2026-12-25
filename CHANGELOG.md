# Changelog

Each release says which btop it matches. The number is rtop's own. 1.0.0 comes only after weeks or months of daily use, once
macOS and Linux both match.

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
