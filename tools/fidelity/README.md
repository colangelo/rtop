# Fidelity harness

`fidelity.py` runs btop and rtop in detached tmux panes of the same size and compares the screens cell by cell
(char, fg, bg, attributes). How it masks live data and what it cannot see: the docstring at the top of
`fidelity.py`, and `--help`. Exit: 0 match, 1 mismatch (or nothing was compared), 2 sizes differ, 3 a program is missing or died.

- `just fidelity 120x40 [ARGS]` compares `bin/rtop` with btop 1.4.8; `just fidelity-self 120x40` compares btop with
  itself (must give 0); `just fidelity-test` runs the harness's own tests.
- `just fidelity-all [ARGS]` runs the standard matrix: 80x24, 120x40, 160x50, 125x49 and 158x57, each with `btop.conf`
  (btop's defaults) and `ac.conf` (the same with the gpu0 box). `just fidelity-self-all` does it btop against btop.
  `ac.conf` needs 80x35, so its 80x24 run is btop's "Terminal size too small" screen; with `--borders`, a
  reference without boxes is compared on every cell.
- Both sides get their own copy of the config, with `--set KEY=VALUE` applied: btop
  writes its config back on exit.
- Captures land in `cap/` (ignored). They show this Mac's processes: do not commit them.

Useful runs:

| | Command |
|---|---|
| 2 | `just fidelity 80x24 --borders` (and 120x40, 160x50) |
| 3 | `just fidelity 120x40 --borders --set color_theme=nord` (`gruvbox_dark`, `TTY`) |
| 4 | `just fidelity 120x40 --borders --set truecolor=false` |
| 5 | `just fidelity 120x40 --borders --set 'shown_boxes=mem net'` (add `--set proc_left=true` for that variant) |
| 6 | `tools/fidelity/fidelity.py run cap/resize --size 80x24 --got-from 120x40 --conf tools/fidelity/btop.conf --ref-cmd '/opt/homebrew/bin/btop -c {conf}' --got-cmd 'bin/rtop -c {conf}'` |
| 7 | `just fidelity 40x10 --exact --shots 2` |
| 8 | `just fidelity 120x40 --quit q` (exit 0, and the alt screen and cursor left as btop leaves them) |

`--show-mask` prints which cells were compared. `--borders` includes text btop draws on border lines from live
data (the net box's IP and interface, the CPU name, the disk junctions on the mem box's sides).
