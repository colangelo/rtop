# Changelog

Each release says which btop it matches. The number is rtop's own: 1.0.0 will be the first release in which everything
matches btop on macOS and Linux.

## 0.1.0 (2026-12-25)

Matches btop++ 1.4.8 on macOS (Apple Silicon), cell by cell; the logo is rtop's own.

- All boxes: cpu, gpu, memory, disks, network and processes, with btop's themes, presets and config file.
- Main menu, help and options, and the keys and mouse buttons of every box. In the process box: tree, filter with patterns, details,
  pause, follow, sorting; terminate, kill, any signal, and nice values.
- Linux: cpu, memory, disks and network on ARM (tested in Docker). Its process list is still empty.
- Uses at most as much CPU and memory as btop.
- `rtop --version` says which commit it was built from.
- A recording can be replayed, for tests. rtop then sends no signals.
