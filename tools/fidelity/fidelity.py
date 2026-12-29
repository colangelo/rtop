#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# ///
"""Fidelity harness: compare how btop and rtop draw, cell by cell.  (rtop, Apache-2.0; original, not ported)

capture  run a command in a detached tmux pane of WxH and save N shots (capture-pane -e -p -N)
diff     compare a candidate capture dir with a reference capture dir
run      capture the reference and the candidate, then diff them (what `just fidelity` calls)

Only stable cells are compared. A cell is masked when it changes between the shots of either side; the mask
grows to the whole word (plus one cell of blank or '─' fill); the body of the proc box is masked. A char/fg
mismatch in or next to a word with an ASCII digit, or a run that matches the other side shifted by up to
4 cells on a row with numbers, or a number of other width that starts a label on a box's line, is "numeric drift": live
data, reported but not failing (--strict fails it).
A word that one side shows in every shot must stand in every shot of the other, with the same shape ('45°C': number, °,
letters): a missing, half-drawn or flickering field fails, also where values change.
Blank cells compare only what shows: bg, and reverse/underline/strike.

On a busy machine btop may need many seconds to its first values. Both sides are shot, and get their keys, once every box
has some; a candidate that needs LATE seconds more than the reference fails.

Exit: 0 match · 1 mismatch (or nothing was compared) · 2 sizes differ · 3 a program is missing or died before the shots ·
4 not comparable: the reference still had empty boxes, three times.
"""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import re
import shlex
import shutil
import struct
import subprocess
import sys
import termios
import time
import unicodedata
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

CSI = re.compile(r"\x1b\[([0-9;:?]*)([A-Za-z])")
OSC = re.compile(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")

BASIC = [
    (0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0),
    (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
    (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0),
    (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255),
]


@dataclass(frozen=True)
class Style:
    fg: str = "default"  # "default", "idx:N", "#rrggbb"
    bg: str = "default"
    attrs: frozenset[str] = field(default_factory=frozenset)

    def show(self) -> str:
        a = ",".join(sorted(self.attrs))
        return f"fg={self.fg} bg={self.bg}" + (f" [{a}]" if a else "")


@dataclass(frozen=True)
class Cell:
    ch: str
    style: Style


DEFAULT = Style()
VISIBLE_ON_BLANK = frozenset({"reverse", "underline", "strike"})


def visible(c: "Cell") -> "Cell":
    """What a cell looks like: a blank shows its background and a few attributes, never its fg."""
    if c.ch in (" ", ""):
        st = c.style
        fg = st.fg if "reverse" in st.attrs else "default"
        return Cell(c.ch, Style(fg, st.bg, st.attrs & VISIBLE_ON_BLANK))
    return c
ATTR_ON = {1: "bold", 2: "dim", 3: "italic", 4: "underline", 5: "blink", 7: "reverse", 8: "hidden", 9: "strike"}
ATTR_OFF = {22: ("bold", "dim"), 23: ("italic",), 24: ("underline",), 25: ("blink",), 27: ("reverse",), 28: ("hidden",), 29: ("strike",)}


def _color(params: list[int], i: int) -> tuple[str, int]:
    """Parse the colour after 38/48 at params[i]; return (colour, next index)."""
    if i < len(params) and params[i] == 5 and i + 1 < len(params):
        n = params[i + 1]
        return (f"#{'%02x%02x%02x' % BASIC[n]}" if n < 16 else f"idx:{n}"), i + 2
    if i < len(params) and params[i] == 2 and i + 3 < len(params):
        r, g, b = params[i + 1 : i + 4]
        return f"#{r:02x}{g:02x}{b:02x}", i + 4
    return "default", len(params)


def apply_sgr(style: Style, raw: str) -> Style:
    params = [int(p) if p else 0 for p in re.split(r"[;:]", raw)] if raw else [0]
    fg, bg, attrs = style.fg, style.bg, set(style.attrs)
    i = 0
    while i < len(params):
        p = params[i]
        i += 1
        if p == 0:
            fg, bg, attrs = "default", "default", set()
        elif p in ATTR_ON:
            attrs.add(ATTR_ON[p])
        elif p in ATTR_OFF:
            attrs.difference_update(ATTR_OFF[p])
        elif 30 <= p <= 37:
            fg = "#%02x%02x%02x" % BASIC[p - 30]
        elif 90 <= p <= 97:
            fg = "#%02x%02x%02x" % BASIC[p - 90 + 8]
        elif 40 <= p <= 47:
            bg = "#%02x%02x%02x" % BASIC[p - 40]
        elif 100 <= p <= 107:
            bg = "#%02x%02x%02x" % BASIC[p - 100 + 8]
        elif p == 39:
            fg = "default"
        elif p == 49:
            bg = "default"
        elif p == 38:
            fg, i = _color(params, i)
        elif p == 48:
            bg, i = _color(params, i)
    return Style(fg, bg, frozenset(attrs))


def char_width(ch: str) -> int:
    if unicodedata.combining(ch):
        return 0
    return 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1


Grid = list[list[Cell]]


def parse(text: str, width: int, height: int) -> Grid:
    """Turn capture-pane -e output into a width x height grid of cells."""
    grid: Grid = []
    style = DEFAULT  # capture-pane -e carries the style over line ends: a line can start with no SGR at all
    for line in text.split("\n")[:height]:
        line = OSC.sub("", line)
        row, pos = [], 0
        while pos < len(line):
            m = CSI.match(line, pos)
            if m:
                if m.group(2) == "m":
                    style = apply_sgr(style, m.group(1))
                pos = m.end()
                continue
            ch = line[pos]
            pos += 1
            w = char_width(ch)
            if w == 0 and row:
                prev = row[-1]
                row[-1] = Cell(prev.ch + ch, prev.style)
                continue
            row.append(Cell(ch, style))
            if w == 2:
                row.append(Cell("", style))  # continuation cell of a wide char
        row = row[:width]
        row += [Cell(" ", DEFAULT)] * (width - len(row))
        grid.append(row)
    while len(grid) < height:
        grid.append([Cell(" ", DEFAULT)] * width)
    return grid


# ---------- capture ----------

# Read as the server starts: a program that ends at once must leave its pane, exit status and last lines behind
TMUX_CONF = Path(__file__).with_name("tmux.conf")


def tmux(server: str, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    done = subprocess.run(["tmux", "-L", server, "-f", str(TMUX_CONF), *args], capture_output=True, text=True)
    if check and done.returncode:
        raise CaptureError(f"tmux {args[0]}: {done.stderr.strip() or f'exit {done.returncode}'}")
    return done


class Control:
    """One tmux client that runs all commands of a capture. A program started for each of them, some hundred for one row,
    costs a Mac with a virus scanner more than btop and rtop do."""

    def __init__(self, session: str) -> None:
        self.proc = subprocess.Popen(["tmux", "-L", session, "-C", "attach-session", "-f", "no-output,ignore-size", "-t", session],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.answer("attach-session")

    def __call__(self, *args: str) -> str:
        self.proc.stdin.write((shlex.join(args) + "\n").encode())
        self.proc.stdin.flush()
        return self.answer(args[0])

    def answer(self, command: str) -> str:
        """What stands between %begin and the %end or %error of the same number; all other lines are news of the session."""
        lines: list[bytes] | None = None
        number: list[bytes] = []
        for line in self.proc.stdout:
            line = line.removesuffix(b"\n")
            if lines is None:
                if line.startswith(b"%begin "):
                    lines, number = [], line.split()[1:3]
            elif line.startswith((b"%end ", b"%error ")) and line.split()[1:3] == number:
                text = "".join(part.decode() + "\n" for part in lines)
                if line.startswith(b"%error "):
                    raise CaptureError(f"tmux {command}: {text.strip()}")
                return text
            else:
                lines.append(line)
        raise CaptureError(f"tmux ended during {command}")

    def close(self) -> None:
        self.proc.stdin.close()
        self.proc.wait(10)


class CaptureError(Exception):
    """The command could not be started or died before the shots were taken."""


class Unsettled(CaptureError):
    """The reference was still moving, so nothing was compared"""


class Unfinished(Unsettled):
    """The reference had boxes without values, so nothing was compared"""


def empty_boxes(grid: Grid) -> list[str]:
    """btop's boxes that hold nothing but outlines and titles: a program draws those first, and its values when it has them"""
    boxes = find_boxes(grid)
    on = border_cells(boxes, len(grid[0]), len(grid))
    named = [(b, names) for b in boxes if (names := box_names(grid, b))]
    return [names[0] for b, names in named
            if not any(grid[y][x].ch.isalnum() and not on[y][x] for y in range(b.y0, b.y1) for x in range(b.x0, b.x1))]


def wait_for_values(shoot: Callable[[], str], alive: Callable[[], bool], width: int, height: int, limit: float) -> float:
    """Wait until every box on the screen has values, <limit> seconds at most. How long that took"""
    begin = time.monotonic()
    while time.monotonic() < begin + limit and alive() and empty_boxes(parse(shoot(), width, height)):
        time.sleep(0.1)
    return time.monotonic() - begin


def apply_sets(text: str, sets: list[str]) -> str:
    """Override btop.conf keys: 'color_theme=nord' keeps the quoting of the key's current value."""
    lines = text.splitlines()
    for kv in sets:
        if "=" not in kv:
            raise CaptureError(f"--set wants KEY=VALUE, got {kv!r}")
        key, val = (t.strip() for t in kv.split("=", 1))
        for i, line in enumerate(lines):
            m = re.match(rf"^{re.escape(key)}\s*=\s*(.*)$", line)
            if m:
                if m.group(1).startswith('"') and not val.startswith('"'):
                    val = f'"{val}"'
                lines[i] = f"{key} = {val}"
                break
        else:
            raise CaptureError(f"--set {key}: no such key in the config file")
    return "\n".join(lines) + "\n"


def prepare(cmd: str, conf: Path | None, out: Path, sets: list[str] = ()) -> str:
    """Check the program exists; give this side its own copy of the config ({conf} in cmd), with --set applied."""
    argv = shlex.split(cmd)
    if not argv:
        raise CaptureError("empty command")
    prog = argv[0]
    found = shutil.which(prog) if "/" not in prog else (prog if os.access(prog, os.X_OK) else None)
    if not found:
        raise CaptureError(f"program not found or not executable: {prog!r} (for rtop: run 'just build' first)")
    if "{conf}" in cmd:
        if conf is None:
            raise CaptureError("the command uses {conf} but no --conf was given")
        copy = out / "btop.conf"  # btop writes its config back on exit: never hand it the tracked file
        copy.write_text(apply_sets(conf.read_text(), list(sets)))
        cmd = cmd.replace("{conf}", shlex.quote(str(copy.resolve())))
    elif sets:
        raise CaptureError("--set needs {conf} in the command")
    return cmd


def pane_state(run: Callable[..., str]) -> list[str]:
    fmt = "#{pane_dead} #{pane_dead_status} #{alternate_on} #{cursor_flag}"
    return run("display-message", "-p", fmt).split()


def ended(run: Callable[..., str], cmd: str, when: str) -> CaptureError | None:
    """What to say of a program that is not there any more: which one, its exit status and its last lines"""
    st = pane_state(run)
    if st[:1] != ["1"]:
        return None
    # -S: tmux scrolls by a line to say that the pane is dead, and what stood on the first one is history then
    last = [line for line in run("capture-pane", "-p", "-S", "-5").splitlines() if line.strip()][-5:]
    return CaptureError(f"{cmd!r} exited with status {st[1] if len(st) > 1 else '?'} {when}; last lines:\n  " + "\n  ".join(last))


def settled(shoot: Callable[[], str], pause: float = 0.03, tries: int = 40, equal: int = 5) -> str:
    """The screen once <equal> shots in a row, <pause> apart, are equal. tmux may catch a program halfway through writing a
    frame, with a label drawn and its value not yet: that is some 0.7 % of the shots of btop and of rtop at
    100 ms, and on a busy Mac it lasts. A frame every 100 ms falls into these shots. What stays wrong still shows."""
    text, same = shoot(), 1
    for _ in range(tries):
        time.sleep(pause)
        before, text = text, shoot()
        same = same + 1 if text == before else 1
        if same == equal:
            break
    return text


def answered(shoot: Callable[[], str], before: str, limit: float = 0.5, pause: float = 0.03, equal: int = 3) -> bool:
    """True once the screen is not <before> any more and stands still for <equal> shots; False when a key has shown nothing
    after <limit> seconds. Only for a screen that nothing but a key changes: with live boxes an update would pass for the answer."""
    end = time.monotonic() + limit
    while time.monotonic() < end:
        time.sleep(pause)
        if shoot() != before and settled(shoot, pause, tries=8 * equal, equal=equal) != before:
            return True
    return False


def shot_interval(conf: str, exact: bool, shots: int) -> float:
    """Seconds between shots. 1.1 where the mask is made from what changes between them. With --exact all cells count and
    the shots only have to span one update, which must leave the screen as it is; with none in sight, 0.2 s apart."""
    ms = re.search(r"^update_ms\s*=\s*(\d+)", conf, re.M)
    if not exact or not ms or shots < 2:
        return 1.1
    seconds = int(ms[1]) / 1000
    return 0.2 if seconds > 3600 else min(1.1, max(0.2, 1.1 * seconds / (shots - 1)))


def wait_read(tty: str, limit: float = 20, pause: float = 0.05) -> bool:
    """Wait until the program on <tty> has read what was typed. btop and rtop take all that waits as one key, and drop it
    when they know no such key: a key pressed while a busy Mac still holds up the one before is lost with it."""
    fd = os.open(tty, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
    try:
        for _ in range(int(limit / pause)):
            if not struct.unpack("i", fcntl.ioctl(fd, termios.FIONREAD, bytes(4)))[0]:
                return True
            time.sleep(pause)
        return False
    finally:
        os.close(fd)


def capture(cmd: str, width: int, height: int, out: Path, shots: int, warmup: float, interval: float | None,
            env: dict[str, str], keys: list[str], conf: Path | None = None, sets: list[str] = (),
            start: tuple[int, int] | None = None, quit_key: str | None = None, still: float = 0,
            exact: bool = False, after: float = 0, patience: float = 30) -> list[Path]:
    """Shoot cmd at width x height. interval: None takes shot_interval's. start: open the pane at that size first, then resize-window to width x height.
    patience: seconds that the first values may take after the warm-up.
    after: seconds to wait once the last key is read, on top of the usual.
    still: after the warm-up wait until the screen has not changed for 2 s, <still> seconds at most.
    quit_key: after the shots, send it and record the exit status and the screen state the program left."""
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("shot*.ans"):
        old.unlink()
    cmd = prepare(cmd, conf, out, sets)
    settings = (out / "btop.conf").read_text() if conf else ""
    if interval is None:
        interval = shot_interval(settings, exact, shots)
    only_keys = exact and re.search(r'^shown_boxes\s*=\s*""', settings, re.M)  # no box: only a key changes the screen
    session = f"rtopfid-{os.getpid()}-{out.name}"  # its own tmux server too, so captures can run side by side
    envs = " ".join(f"{k}={shlex.quote(v)}" for k, v in env.items())
    sw, sh = start or (width, height)
    tmux(session, "new-session", "-d", "-s", session, "-x", str(sw), "-y", str(sh), "-c", os.getcwd(), f"env {envs} {cmd}")
    paths, quit_state, run = [], None, None
    try:
        run = Control(session)
        run("set-option", "destroy-unattached", "on")  # the program ends with this script, also when that is killed
        run("resize-window", "-x", str(sw), "-y", str(sh))
        time.sleep(warmup)
        if start:
            run("resize-window", "-x", str(width), "-y", str(height))
            time.sleep(warmup)
        shoot = lambda: run("capture-pane", "-e", "-p", "-N")
        end = time.monotonic() + 20  # a busy Mac may take longer than the warm-up to draw anything
        while time.monotonic() < end and not shoot().strip() and pane_state(run)[:1] != ["1"]:
            time.sleep(0.1)
        waited = wait_for_values(shoot, lambda: pane_state(run)[:1] != ["1"], width, height, patience)
        end, since, before = time.monotonic() + still, time.monotonic(), shoot() if still else ""
        while time.monotonic() < end and time.monotonic() - since < 2:
            time.sleep(0.1)
            if (now := shoot()) != before:
                since, before = time.monotonic(), now
        tty = run("display-message", "-p", "#{pane_tty}").strip()
        shown = False
        for n, k in enumerate(keys, 1):
            before = shoot() if only_keys else ""
            run("send-keys", k)
            if only_keys:  # on a busy Mac half a frame may stand for a while: after the last key wait 0.4 s
                shown = answered(shoot, before, equal=3 if n < len(keys) else 14)
            else:
                time.sleep(0.5)
            try:
                read = wait_read(tty)
            except OSError:  # a program's terminal goes with it
                read = False
            if not read:
                raise ended(run, cmd, f"at the key {k!r}") or CaptureError(f"{cmd!r} did not read the key {k!r}")
        if keys and not shown:
            time.sleep(1)  # btop on a busy Mac may take longer than 0.5 s to show what the last one did
        time.sleep(after)
        for n in range(shots):
            if n:
                time.sleep(interval)
            if gone := ended(run, cmd, f"before shot {n}"):
                raise gone
            text = settled(shoot)
            p = out / f"shot{n:02d}.ans"
            p.write_text(text)
            paths.append(p)
        if quit_key:
            run("send-keys", quit_key)
            quit_state = {"exited": False}
            for _ in range(50):
                time.sleep(0.1)
                st = pane_state(run)
                if st and st[0] == "1":
                    quit_state = {"exited": True, "status": int(st[1]), "alt_screen": st[2] == "1",
                                  "cursor_visible": st[3] == "1"}
                    break
    finally:
        sock = tmux(session, "display-message", "-p", "#{socket_path}", check=False).stdout.strip()
        tmux(session, "kill-server", check=False)
        if run:
            run.close()
        if sock:
            Path(sock).unlink(missing_ok=True)
    (out / "meta.json").write_text(json.dumps({"cmd": cmd, "width": width, "height": height, "start": start,
                                               "env": env, "keys": keys, "sets": list(sets), "shots": shots,
                                               "interval": interval, "quit": quit_state, "waited": waited}, indent=2))
    return paths


def load(dirpath: Path) -> tuple[list[Grid], int, int, dict]:
    meta = json.loads((dirpath / "meta.json").read_text())
    w, h = meta["width"], meta["height"]
    grids = [parse(p.read_text(), w, h) for p in sorted(dirpath.glob("shot*.ans"))]
    if not grids:
        raise CaptureError(f"no shots in {dirpath}")
    return grids, w, h, meta


# ---------- mask ----------

def stability_mask(grids: list[Grid]) -> list[list[bool]]:
    """True where every snapshot agrees (a static cell); False where it changed."""
    h, w = len(grids[0]), len(grids[0][0])
    mask = [[all(visible(g[y][x]) == visible(grids[0][y][x]) for g in grids[1:]) for x in range(w)] for y in range(h)]
    return mask


def is_frame(ch: str) -> bool:
    return len(ch) == 1 and 0x2500 <= ord(ch) <= 0x257F


def is_content(ch: str) -> bool:
    return ch not in (" ", "") and not is_frame(ch)


PAD = frozenset({" ", "─"})


def dilate_tokens(grid: Grid, dynamic: list[list[bool]]) -> list[list[bool]]:
    """Grow each dynamic cell over the whole word it sits in (a run of content cells), plus one
    cell either side, so a number that changes length still lines up."""
    h, w = len(grid), len(grid[0])
    out = [row[:] for row in dynamic]
    for y in range(h):
        x = 0
        while x < w:
            if not is_content(grid[y][x].ch):
                x += 1
                continue
            x2 = x
            while x2 < w and is_content(grid[y][x2].ch):
                x2 += 1
            if any(dynamic[y][x:x2]):
                for i in range(x, x2):
                    out[y][i] = True
                for i in (x - 1, x2):  # pad only over fill, never a corner or a junction
                    if 0 <= i < w and grid[y][i].ch in PAD:
                        out[y][i] = True
            x = x2
    return out


@dataclass
class Box:
    title: str
    x0: int
    y0: int
    x1: int
    y1: int


def find_boxes(grid: Grid) -> list[Box]:
    """Rounded boxes: a top-left corner with a matching top-right, bottom-left and bottom-right."""
    h, w = len(grid), len(grid[0])
    boxes = []
    for y in range(h):
        for x in range(w):
            if grid[y][x].ch != "╭":
                continue
            x1 = next((i for i in range(x + 1, w) if grid[y][i].ch == "╮"), None)
            y1 = next((j for j in range(y + 1, h) if grid[j][x].ch == "╰"), None)
            if x1 is None or y1 is None or grid[y1][x1].ch != "╯":
                continue
            title = "".join(c.ch if is_content(c.ch) else " " for c in grid[y][x + 1 : x1]).split()
            boxes.append(Box(" ".join(title), x, y, x1, y1))
    return boxes


def box_names(grid: Grid, b: Box) -> list[str]:
    """The numbered words on a box's top or bottom border (cpu_bottom puts the title there): '¹cpu' is 'cpu'."""
    text = " ".join("".join(c.ch if is_content(c.ch) else " " for c in grid[y][b.x0 : b.x1 + 1]) for y in (b.y0, b.y1))
    return re.findall(r"[⁰¹²³⁴⁵⁶⁷⁸⁹]+(\S+)", text)


def box_policy(grid: Grid, mask: list[list[bool]]) -> list[Box]:
    """Mask the parts of btop's boxes whose content is per-run data, keep frames and headers."""
    boxes = find_boxes(grid)
    for b in boxes:
        if "proc" in box_names(grid, b):
            # row y0+1 is the column header; rows below until the bottom border are processes
            for y in range(b.y0 + 2, b.y1):
                for x in range(b.x0 + 1, b.x1):
                    mask[y][x] = False
    return boxes


def load_rects(path: Path | None) -> list[tuple[int, int, int, int]]:
    """Manual mask: lines 'x y w h  # comment', cells masked as dynamic."""
    if not path:
        return []
    rects = []
    for line in path.read_text().splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            x, y, w, h = map(int, line.split())
            rects.append((x, y, w, h))
    return rects


def apply_rects(mask: list[list[bool]], rects: list[tuple[int, int, int, int]]) -> None:
    for x0, y0, w, h in rects:
        for y in range(y0, min(y0 + h, len(mask))):
            for x in range(x0, min(x0 + w, len(mask[0]))):
                mask[y][x] = False


def border_cells(boxes: list[Box], w: int, h: int) -> list[list[bool]]:
    """True on the outline of every box: top and bottom rows, left and right columns (titles and buttons too)."""
    on = [[False] * w for _ in range(h)]
    for b in boxes:
        for x in range(b.x0, b.x1 + 1):
            on[b.y0][x] = on[b.y1][x] = True
        for y in range(b.y0, b.y1 + 1):
            on[y][b.x0] = on[y][b.x1] = True
    return on


def effective_mode(mode: str, ref: Grid) -> str:
    """--borders on a reference without boxes (the too-small screen) would compare nothing: compare it all."""
    return "exact" if mode == "borders" and not find_boxes(ref) else mode


def keep_box(mask: list[list[bool]], ref: Grid, name: str) -> None:
    """Mask everything outside the box called <name>."""
    box = next((b for b in find_boxes(ref) if name in box_names(ref, b)), None)
    if box is None:
        raise CaptureError(f"--box {name}: the reference shows no such box")
    for y, row in enumerate(mask):
        for x in range(len(row)):
            if not (box.x0 <= x <= box.x1 and box.y0 <= y <= box.y1):
                row[x] = False


def mask_line(mask: list[list[bool]], ref: Grid, word: str) -> list[int]:
    """Mask each line of the reference that starts with <word> inside a box, up to the box side: a part not built yet.
    Returns the rows."""
    rows = []
    for y, row in enumerate(ref):
        for x, cell in enumerate(row):
            if is_content(cell.ch) and x and is_frame(row[x - 1].ch) and token_at(ref, x, y) == word:
                end = next((i for i in range(x, len(row)) if row[i].ch == "│"), len(row))
                mask[y][x:end] = [False] * (end - x)
                rows.append(y)
    if not rows:
        raise CaptureError(f"--mask-line {word}: no line of the reference starts with it")
    return rows


def mask_under(mask: list[list[bool]], ref: Grid, word: str) -> list[int]:
    """Mask the area under the label <word>, between the frame lines around it: a graph not built yet. Returns the rows."""
    rows = []
    for y, row in enumerate(ref):
        x = next((x for x in range(len(row)) if token_at(ref, x, y) == word), None)
        if x is None:
            continue
        for y2 in range(y + 1, len(ref)):
            line = ref[y2]
            if is_frame(line[x].ch):
                break
            left = next((i for i in range(x, -1, -1) if is_frame(line[i].ch)), -1)
            right = next((i for i in range(x, len(line)) if is_frame(line[i].ch)), len(line))
            mask[y2][left + 1 : right] = [False] * (right - left - 1)
            rows.append(y2)
    if not rows:
        raise CaptureError(f"--mask-under {word}: the reference shows no such label")
    return rows


def still_from(refs: list[Grid], mask: list[list[bool]]) -> int:
    """The first reference shot from which its compared cells stand still. On a busy Mac btop may still be drawing its
    first whole frame when the shots start; such shots are no reference."""
    same = lambda a, b: all(not m or visible(p) == visible(q)
                            for ra, rb, rm in zip(a, b, mask) for p, q, m in zip(ra, rb, rm))
    first = len(refs) - 1
    while first and same(refs[first - 1], refs[-1]):
        first -= 1
    if first and first == len(refs) - 1:
        raise Unsettled("the reference does not stand still: its last two shots differ, so --exact has nothing to compare with")
    return first


def build_mask(refs: list[Grid], gots: list[Grid], mode: str = "live",
               rects: list[tuple[int, int, int, int]] = ()) -> list[list[bool]]:
    """True where a cell is compared. live: the stable cells; borders: the stable cells on box outlines;
    exact: every cell."""
    h, w = len(refs[0]), len(refs[0][0])
    if mode == "exact":
        mask = [[True] * w for _ in range(h)]
    else:
        stable = [[r and g for r, g in zip(rr, gr)] for rr, gr in zip(stability_mask(refs), stability_mask(gots))]
        dynamic = [[not c for c in row] for row in stable]
        dyn = dilate_tokens(refs[0], dynamic)
        dyn = [[a1 or b1 for a1, b1 in zip(ra, rb)] for ra, rb in zip(dyn, dilate_tokens(gots[0], dynamic))]
        mask = [[not c for c in row] for row in dyn]
        box_policy(refs[0], mask)
        box_policy(gots[0], mask)
        if mode == "borders":
            on = border_cells(find_boxes(refs[0]) + find_boxes(gots[0]), w, h)
            mask = [[m and o for m, o in zip(mr, orow)] for mr, orow in zip(mask, on)]
    apply_rects(mask, list(rects))
    return mask


# ---------- diff ----------

@dataclass
class Mismatch:
    x: int
    y: int
    ref: Cell
    got: Cell

    def kinds(self) -> list[str]:
        k = []
        if self.ref.ch != self.got.ch:
            k.append("char")
        if self.ref.style.fg != self.got.style.fg:
            k.append("fg")
        if self.ref.style.bg != self.got.style.bg:
            k.append("bg")
        if self.ref.style.attrs != self.got.style.attrs:
            k.append("attrs")
        return k


def token_span(grid: Grid, x: int, y: int) -> tuple[int, int]:
    row = grid[y]
    if not is_content(row[x].ch):
        return x, x
    a = x
    while a > 0 and is_content(row[a - 1].ch):
        a -= 1
    b = x
    while b < len(row) and is_content(row[b].ch):
        b += 1
    return a, b


def token_at(grid: Grid, x: int, y: int) -> str:
    a, b = token_span(grid, x, y)
    return "".join(c.ch for c in grid[y][a:b])


def phrase_at(grid: Grid, x: int, y: int) -> str:
    """The word at x with its neighbours one blank or '─' away (a number and its unit: '253 MiB', '418─MiB')."""
    row, (a, b) = grid[y], token_span(grid, x, y)
    if is_frame(row[x].ch):
        return ""  # frame cells are drawing, never data
    if a == b:  # a blank: look at the words on both sides, each with its own neighbours
        return " ".join(phrase_at(grid, i, y) for i in (x - 1, x + 1) if 0 <= i < len(row) and is_content(row[i].ch))
    parts = ["".join(c.ch for c in row[a:b])]
    if a >= 2 and row[a - 1].ch in PAD and is_content(row[a - 2].ch):
        parts.insert(0, token_at(grid, a - 2, y))
    if b + 1 < len(row) and row[b].ch in PAD and is_content(row[b + 1].ch):
        parts.append(token_at(grid, b + 1, y))
    return " ".join(parts)


def has_digit(text: str) -> bool:
    return any(c in "0123456789" for c in text)  # not str.isdigit: btop's box numbers are superscripts


def blank(grid: Grid, y: int, a: int, b: int) -> bool:
    return not any(is_content(c.ch) for c in grid[y][a:b])


def one_sided(ref: Grid, got: Grid, x: int, y: int) -> bool:
    """The word at x stands on one side only: the other side is blank along all of it."""
    return any(is_content(one[y][x].ch) and blank(other, y, *token_span(one, x, y)) for one, other in ((ref, got), (got, ref)))


GRAPH = re.compile("[\u2580-\u259f\u25a0\u2800-\u28ff]")  # blocks, the meter's square, braille


def text_words(grid: Grid, y: int) -> list[tuple[int, int, str]]:
    """The words of a row as (start, end, text). Blanks, frame lines and graph symbols separate them, and so does a new
    colour between letters or digits: at 100% btop's core label and its value touch, 'C16100%'."""
    words, x, row = [], 0, grid[y]

    def alnum(c: Cell) -> bool:
        return c.ch.isascii() and c.ch.isalnum()

    while x < len(row):
        b = x
        while (b < len(row) and is_content(row[b].ch) and not GRAPH.match(row[b].ch)
               and not (b > x and alnum(row[b - 1]) and alnum(row[b]) and row[b - 1].style.fg != row[b].style.fg)):
            b += 1
        if b > x:
            words.append((x, b, "".join(c.ch for c in row[x:b])))
        x = max(b, x + 1)
    return words


CUT_SPEED = re.compile("10(?:[01][0-9]|2[0-3])")


def whole_units(words: list[tuple[int, int, str]]) -> list[tuple[int, int, str]]:
    """The words, with the unit whole where btop cuts it. A speed gets 10 characters, so 1000 to 1023 bytes a second are
    '1018 Byte/', where fewer are '999 Byte/s'."""
    def cut(number: tuple[int, int, str], unit: tuple[int, int, str]) -> bool:
        return unit[2] == "Byte/" and unit[0] == number[1] + 1 and bool(CUT_SPEED.fullmatch(number[2]))

    return [(a, b, "Byte/s" if i and cut(words[i - 1], (a, b, word)) else word) for i, (a, b, word) in enumerate(words)]


def shape(word: str) -> str:
    """What stays the same when only the value changes: '9%' and '10%' are 'N%', '1.67GiB' and '418MiB' are 'Na'."""
    return re.sub(r"[A-Za-z]+", "a", re.sub(r"[0-9]+(?:[.,:][0-9]+)*", "N", word))


ACTIVITY = re.compile("[▲▼]+[0-9]")  # disk activity, '▲112K': btop draws it only while the disk is busy


def missing_words(refs: list[Grid], gots: list[Grid], region: list[list[bool]]) -> list[tuple[int, int, str, str, str]]:
    """Words that one side shows in every shot and the other does not: (x, y, side without it, word, what it shows).
    Looks at the changing cells too, which the mask hides: a value may differ, but a word of its shape must stand there,
    so a blank, half a field ('45' for '45°C') and a word that comes and goes all count as missing.
    Disk activity comes and goes in btop too: there one shot of the other side is enough."""
    texts = {id(g): [whole_units(text_words(g, y)) for y in range(len(g))] for g in [*refs, *gots]}

    def near(grid: Grid, y: int, a: int, b: int) -> list[str]:
        return [word for a2, b2, word in texts[id(grid)][y] if a2 <= b and b2 >= a]  # a word may move when its width changes

    found = []
    for side, shown, other in (("got", refs, gots), ("ref", gots, refs)):
        for y in range(len(shown[0])):
            for a, b, word in texts[id(shown[0])][y]:
                if not all(region[y][a:b]) or not any(c.isascii() and c.isalnum() for c in word):
                    continue
                lacks = [g for g in [*shown, *other] if shape(word) not in map(shape, near(g, y, a, b))]
                if ACTIVITY.match(word) and len(lacks) < len(other):
                    continue
                if lacks and not any(g is s for g in lacks for s in shown):
                    found.append((a, y, side, word, " ".join(near(lacks[0], y, a, b))))
    return found


def numeric(ref: Grid, got: Grid, m: "Mismatch") -> bool:
    """A char/fg mismatch in or beside a word with a digit, on both sides: per-run data, not drawing."""
    if not set(m.kinds()) <= {"char", "fg"} or one_sided(ref, got, m.x, m.y):
        return False
    return has_digit(phrase_at(ref, m.x, m.y)) and has_digit(phrase_at(got, m.x, m.y))


MAX_SHIFT = 4
MIN_SHIFT_RUN = 4  # a shorter run matches some letter nearby by chance: 'Totol' would pass as 'Total' shifted


def shifted(ref: Grid, got: Grid, y: int, a: int, b: int) -> bool:
    """Cells a..b of the row match the other side moved by up to MAX_SHIFT columns, on a row that
    carries numbers: a right-aligned line pushed over by a number that changed width."""
    rr, gr = ref[y], got[y]
    w = len(rr)
    run = {c.ch for c in rr[a:b]} | {c.ch for c in gr[a:b]}
    if b - a < MIN_SHIFT_RUN or len(run - {" ", ""}) < 2:
        return False
    if not (has_digit("".join(c.ch for c in rr)) and has_digit("".join(c.ch for c in gr))):
        return False
    for k in range(-MAX_SHIFT, MAX_SHIFT + 1):
        if k and 0 <= a + k and b + k <= w:
            if all(visible(rr[x]) == visible(gr[x + k]) for x in range(a, b)):
                return True
            if all(visible(gr[x]) == visible(rr[x + k]) for x in range(a, b)):
                return True
    return False


LABEL = re.compile("─*[┐┘]([0-9]+)")  # on a box's line: a label that starts with a number, with the line before it


def resized(ref: Grid, got: Grid, y: int, a: int, b: int) -> bool:
    """Cells a..b belong to a label on a box's line whose number has more digits on one side, and so starts further left:
    '──┐0 MHz┌' and '┐338 MHz┌'. Both numbers must end in the same column."""
    labels = [{m.end(): m for m in LABEL.finditer("".join(c.ch or " " for c in g[y]))} for g in (ref, got)]
    for end in labels[0].keys() & labels[1].keys():
        starts = [ls[end].start(1) - 1 for ls in labels]
        first = min(starts)
        if (0 < max(starts) - first <= MAX_SHIFT and first <= a and b <= end
                and all(ls[end].start() <= first for ls in labels)):
            return True
    return False


def diff(ref: Grid, got: Grid, mask: list[list[bool]]) -> tuple[int, list[Mismatch], list[Mismatch]]:
    """Return (cells compared, failing mismatches, numeric drift)."""
    compared, raw = 0, []
    for y, row in enumerate(ref):
        for x, cell in enumerate(row):
            if not mask[y][x]:
                continue
            compared += 1
            if visible(got[y][x]) != visible(cell):
                raw.append(Mismatch(x, y, visible(cell), visible(got[y][x])))
    # group consecutive mismatches on a row into runs, to test them for a sideways shift
    shift_ok: set[tuple[int, int]] = set()
    i = 0
    while i < len(raw):
        j = i
        while j + 1 < len(raw) and raw[j + 1].y == raw[i].y and raw[j + 1].x == raw[j].x + 1:
            j += 1
        run = (ref, got, raw[i].y, raw[i].x, raw[j].x + 1)
        if shifted(*run) or resized(*run):
            shift_ok.update((m.x, m.y) for m in raw[i : j + 1])
        i = j + 1
    bad, drift = [], []
    for m in raw:
        (drift if (m.x, m.y) in shift_ok or numeric(ref, got, m) else bad).append(m)
    return compared, bad, drift


def plain(grid: Grid) -> list[str]:
    return ["".join(c.ch for c in row) for row in grid]


def report(ref: Grid, got: Grid, mask: list[list[bool]], compared: int, bad: list[Mismatch], drift: list[Mismatch],
           limit: int, strict: bool = False) -> str:
    total = len(ref) * len(ref[0])
    out = [f"cells {total} · compared (stable) {compared} · masked {total - compared} · "
           f"mismatches {len(bad)} · numeric drift {len(drift)} ({'failing' if strict else 'not failing'})"]
    for m in drift[:limit]:
        out.append(f"  drift ({m.x},{m.y}): {token_at(ref, m.x, m.y)!r} -> {token_at(got, m.x, m.y)!r}")
    by_kind: dict[str, int] = {}
    for m in bad:
        for k in m.kinds():
            by_kind[k] = by_kind.get(k, 0) + 1
    if by_kind:
        out.append("by kind: " + ", ".join(f"{k}={v}" for k, v in sorted(by_kind.items())))
    rows = sorted({m.y for m in bad})
    if rows:
        out.append("\nrows with mismatches (ref / got / ^ = mismatch, . = masked):")
        rp, gp = plain(ref), plain(got)
        bad_at = {(m.x, m.y) for m in bad}
        for y in rows[:limit]:
            marks = "".join("^" if (x, y) in bad_at else ("." if not mask[y][x] else " ") for x in range(len(ref[0])))
            out += [f"{y:3d} ref |{rp[y]}|", f"    got |{gp[y]}|", f"        |{marks.rstrip()}"]
        out.append("\nfirst mismatches:")
        for m in bad[:limit]:
            out.append(f"  ({m.x},{m.y}) {m.kinds()}: ref {m.ref.ch!r} {m.ref.style.show()}  got {m.got.ch!r} {m.got.style.show()}")
    return "\n".join(out)


# ---------- cli ----------

def env_from(args) -> dict[str, str]:
    env = {"TERM": "xterm-256color", "COLORTERM": "truecolor", "LANG": "en_US.UTF-8", "LC_ALL": "en_US.UTF-8", "TZ": "UTC",
           "RTOP_BTOP_LOGO": "1"}  # rtop's own logo is the one thing that differs: m6_input.sh row 16 checks it
    for kv in args.env or []:
        k, v = kv.split("=", 1)
        env[k] = v
    return env


def size(s: str) -> tuple[int, int]:
    try:
        w, h = s.lower().split("x")
        return int(w), int(h)
    except ValueError:
        raise argparse.ArgumentTypeError(f"want WxH, got {s!r}")


def add_capture_args(p: argparse.ArgumentParser) -> None:
    p.add_argument("--size", type=size, default=(120, 40), help="WxH to shoot at (default 120x40)")
    p.add_argument("--shots", type=int, default=5)
    p.add_argument("--warmup", type=float, default=3.0, help="seconds before the first shot (and after a resize)")
    p.add_argument("--interval", type=float, help="seconds between shots (default 1.1; with --exact so that they span one update)")
    p.add_argument("--env", action="append", help="KEY=VALUE for the child (repeatable)")
    p.add_argument("--keys", action="append", default=[], help="tmux send-keys before capturing (repeatable)")
    p.add_argument("--conf", type=Path, help="config file; each side gets its own copy, named by {conf} in the command")
    p.add_argument("--set", dest="sets", action="append", default=[],
                   help="override a config key in both copies, e.g. --set color_theme=nord (repeatable)")
    p.add_argument("--still", type=float, default=0, metavar="SECONDS",
                   help="after the warm-up wait, at most SECONDS, until the screen has not changed for 2 s: a replay that plays its lines")
    p.add_argument("--after", type=float, default=0, metavar="SECONDS",
                   help="wait so much longer after the last key: for what comes only with an update")
    p.add_argument("--patience", type=float, default=30, metavar="SECONDS",
                   help="wait so long after the warm-up for a box that has no values yet (default 30)")
    p.add_argument("--quit", dest="quit_key", help="after the shots send this key (e.g. q) and record how it exits")


def add_diff_args(p: argparse.ArgumentParser) -> None:
    g = p.add_mutually_exclusive_group()
    g.add_argument("--borders", dest="mode", action="store_const", const="borders",
                   help="compare only the stable cells on box outlines (titles, numbers, buttons)")
    g.add_argument("--exact", dest="mode", action="store_const", const="exact",
                   help="compare every cell; drift fails (static screens, e.g. the too-small screen)")
    p.set_defaults(mode="live")
    p.add_argument("--box", help="compare only inside this box of the reference: cpu, gpu0, mem, net or proc")
    p.add_argument("--mask-line", action="append", default=[], metavar="WORD",
                   help="skip the line in a box that starts with WORD, a part not built yet; the report lists it (repeatable)")
    p.add_argument("--mask-under", action="append", default=[], metavar="WORD",
                   help="skip the area under the label WORD, a graph not built yet; the report lists it (repeatable)")
    p.add_argument("--mask", type=Path, help="extra manual mask: lines 'x y w h'")
    p.add_argument("--strict", action="store_true", help="numeric drift fails too (deterministic data)")
    p.add_argument("--limit", type=int, default=20)
    p.add_argument("--json", action="store_true")
    p.add_argument("--show-mask", action="store_true", help="print the reference with masked cells as '·'")


def show_mask(grid: Grid, mask: list[list[bool]]) -> str:
    return "\n".join(f"{y:3d} " + "".join(c.ch if mask[y][x] else "·" for x, c in enumerate(row)).rstrip("·")
                     for y, row in enumerate(grid))


LATE = 5  # seconds that the candidate may need longer than the reference for its first values


def compare_waits(ref: dict, got: dict) -> list[str]:
    a, b = ref.get("waited", 0), got.get("waited", 0)
    return [f"first values {b:.1f} s after the warm-up, the reference's after {a:.1f} s"] if b > a + LATE else []


def compare_quit(ref: dict | None, got: dict | None) -> list[str]:
    """The quit check: the candidate must exit 0 and leave the screen as the reference does."""
    if ref is None and got is None:
        return []
    if not (ref and got):
        return ["--quit ran on one side only"]
    if not got.get("exited"):
        return ["candidate did not exit within 5 s of the quit key"]
    probs = []
    if got["status"] != 0:
        probs.append(f"candidate exit status {got['status']}")
    for k in ("alt_screen", "cursor_visible"):
        if ref.get(k) != got.get(k):
            probs.append(f"after quit {k}: ref {ref.get(k)} got {got.get(k)}")
    return probs


def main(tries: int = 3) -> int:
    """A `run` whose reference never stood still, or had no values, has compared nothing: it starts again, <tries> times in
    all."""
    for n in range(1, tries + 1):
        try:
            return _main()
        except CaptureError as e:
            print(f"fidelity: {e}", file=sys.stderr)
            if not isinstance(e, Unsettled) or sys.argv[1:2] != ["run"] or n == tries:
                return 4 if isinstance(e, Unfinished) else 3


def _main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    c = sub.add_parser("capture", help="capture N shots of a command")
    c.add_argument("out", type=Path)
    c.add_argument("command")
    c.add_argument("--from", dest="start", type=size, help="open at this WxH, then resize to --size")
    add_capture_args(c)

    d = sub.add_parser("diff", help="diff a candidate capture dir against a reference capture dir")
    d.add_argument("ref", type=Path)
    d.add_argument("got", type=Path)
    add_diff_args(d)

    r = sub.add_parser("run", help="capture the reference and the candidate, then diff")
    r.add_argument("out", type=Path)
    r.add_argument("--ref-cmd", required=True)
    r.add_argument("--got-cmd", required=True)
    r.add_argument("--ref-from", type=size, help="open the reference at this WxH, then resize to --size")
    r.add_argument("--got-from", type=size, help="open the candidate at this WxH, then resize to --size")
    add_capture_args(r)
    add_diff_args(r)

    a = ap.parse_args()
    if a.cmd == "capture":
        w, h = a.size
        capture(a.command, w, h, a.out, a.shots, a.warmup, a.interval, env_from(a), a.keys, a.conf, a.sets,
                a.start, a.quit_key, a.still, after=a.after, patience=a.patience)
        return 0
    if a.cmd == "run":
        w, h = a.size
        env = env_from(a)
        a.out.mkdir(parents=True, exist_ok=True)
        prepare(a.got_cmd, a.conf, a.out, a.sets)  # fail fast on a missing candidate, before the reference run
        # side by side: twice as fast, and both see the same machine state
        with ThreadPoolExecutor(2) as pool:
            jobs = [pool.submit(capture, cmd, w, h, a.out / side, a.shots, a.warmup, a.interval, env, a.keys, a.conf,
                                a.sets, start, a.quit_key, a.still, a.mode == "exact", a.after, a.patience)
                    for side, cmd, start in (("ref", a.ref_cmd, a.ref_from), ("got", a.got_cmd, a.got_from))]
        for j in jobs:
            j.result()
        a.ref, a.got = a.out / "ref", a.out / "got"
    refs, w, h, rmeta = load(a.ref)
    gots, gw, gh, gmeta = load(a.got)
    if a.cmd == "run" and (empty := sorted({name for g in refs for name in empty_boxes(g)})):
        raise Unfinished(f"not comparable: the reference has no values in {', '.join(empty)}")
    if (w, h) != (gw, gh):
        print(f"size differs: ref {w}x{h}, got {gw}x{gh}", file=sys.stderr)
        return 2
    a.mode = effective_mode(a.mode, refs[0])
    mask = build_mask(refs, gots, a.mode, load_rects(a.mask))
    # where a word must be on both sides, whatever its value
    region = [[a.mode == "live"] * w for _ in range(h)]
    if a.mode == "borders":
        region = border_cells(find_boxes(refs[0]) + find_boxes(gots[0]), w, h)
    box_policy(refs[0], region)
    box_policy(gots[0], region)
    apply_rects(region, load_rects(a.mask))
    skipped = []
    for m in (mask, region):
        if a.box and find_boxes(refs[0]):
            keep_box(m, refs[0], a.box)
        if find_boxes(refs[0]):
            skipped = [f"{word} (row {y})" for word in a.mask_line for y in mask_line(m, refs[0], word)]
            for word in a.mask_under:
                rows = mask_under(m, refs[0], word)
                skipped.append(f"under {word} (rows {rows[0]}-{rows[-1]})")
    early = 0
    if a.mode == "exact":  # every shot must agree, not one of them; the first that does not is reported
        early = still_from(refs, mask)
        refs, gots = refs[early:], gots[early:]
        for got in gots:
            compared, bad, drift = diff(refs[0], got, mask)
            if bad or drift:
                gots = [got]
                break
        bad, drift = sorted(bad + drift, key=lambda m: (m.y, m.x)), []
    else:
        compared, bad, drift = diff(refs[0], gots[0], mask)
    missing = missing_words(refs, gots, region)
    quit_probs = compare_quit(rmeta.get("quit"), gmeta.get("quit"))
    late = compare_waits(rmeta, gmeta)
    if a.json:
        print(json.dumps({"mode": a.mode, "cells": w * h, "compared": compared, "mismatches": len(bad),
                          "numeric_drift": len(drift), "quit": quit_probs, "late": late,
                          "missing": [{"x": x, "y": y, "side": side, "word": word, "shows": shows}
                                      for x, y, side, word, shows in missing],
                          "skipped_lines": skipped,
                          "first": [{"x": m.x, "y": m.y, "kinds": m.kinds(), "ref": m.ref.ch, "got": m.got.ch}
                                    for m in bad[:a.limit]]}))
    else:
        head = f"mode {a.mode} · " + (f"left out {early} early shots · " if early else "") + (f"skipped {', '.join(skipped)} · " if skipped else "")
        print(head + f"missing words {len(missing)} · " + report(refs[0], gots[0], mask, compared, bad, drift, a.limit, a.strict))
        for x, y, side, word, shows in missing[:a.limit]:
            print(f"missing in {side}: {word!r} at ({x},{y}), it shows {shows!r}")
        for q in quit_probs:
            print(f"quit: {q}")
        for text in late:
            print(f"late: {text}")
    if a.show_mask:
        print("\ncompared cells (· = masked):\n" + show_mask(refs[0], mask))
    if not compared:
        print("fidelity: 0 cells compared, this proves nothing: counted as a failure", file=sys.stderr)
    return 1 if bad or missing or quit_probs or late or not compared or (a.strict and drift) else 0


if __name__ == "__main__":
    sys.exit(main())
