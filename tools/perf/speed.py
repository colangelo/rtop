#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# ///
"""The speed table: what btop, the rtop of the release before (--before) and this rtop cost, for every box alone, all
together, tree, filter, details and each menu, at 200 and 2000 ms, and how long each takes to its first frame.

All programs of a row run side by side in tmux, so they see the same machine. A row fails when a frame costs rtop more CPU time
or work than btop times --ratio, or more work than the rtop before times --slower, or when rtop uses more memory or draws fewer
frames than btop. The work is the instructions (macOS): the time depends on the core that a program got, the instructions do
not. Linux has no such count for us, and its time is the work. A row that fails is measured again, alone and for twice as
long, and that counts.
A row whose view is not on every screen is a failure too: nothing was measured then.

  tools/perf/speed.py --before ~/rtop-0.4.0       the whole table, some 6 minutes; also in OUT/speed.md and OUT/speed.json
  tools/perf/speed.py --views proc,tree --ms 200  two rows; --list names them all
  tools/perf/speed.py --before bin/rtop           a program against itself: how far chance goes
"""

from __future__ import annotations

import argparse
import concurrent.futures
import ctypes
import itertools
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field, replace
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MAC = sys.platform == "darwin"


# --- the rows --------------------------------------------------------------------------------------------------------

@dataclass(frozen=True)
class View:
    boxes: str
    shows: str  # a regex that only this view's screen holds
    sizes: tuple[str, ...] = ("125x49",)
    settings: dict[str, str] = field(default_factory=dict)
    args: str = ""
    keys: tuple[str, ...] = ()


ALL = "cpu mem net proc gpu0"
VIEWS = {
    "cpu": View("cpu", "¹cpu"),
    "mem": View("mem", "²mem"),
    "net": View("net", "³net"),
    "proc": View("proc", "⁴proc", ("80x24", "125x49", "200x60")),
    "gpu": View("gpu0", "⁵gpu0"),
    "all": View(ALL, "(?s)¹cpu.*⁴proc", ("125x49", "200x60")),
    "four": View("cpu mem net proc", "(?s)¹cpu.*⁴proc", ("80x24", "200x60")),  # all with a small window, and without a GPU
    "tree": View("proc", "[├└]─", ("125x49", "200x60"), {"proc_tree": "true"}),
    "filter": View("proc", "helper", args="-f helper"),
    "details": View("cpu proc", "Elapsed:", keys=("Down", "Enter")),
    "menu": View(ALL, "├─┤├┤", keys=("m",)),
    "options": View(ALL, "Color theme", keys=("o",)),
    "help": View(ALL, "Mouse 1", keys=("F1",)),
}


@dataclass(frozen=True)
class Row:
    view: str
    size: str
    ms: int

    @property
    def name(self) -> str:
        return f"{self.view}-{self.size}-{self.ms}"


def rows(views: list[str], speeds: list[int]) -> list[Row]:
    return [Row(v, size, ms) for ms in speeds for v in views for size in VIEWS[v].sizes]


# --- what one process uses -------------------------------------------------------------------------------------------

class Usage(ctypes.Structure):  # struct rusage_info_v4, sys/resource.h
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(n, ctypes.c_uint64) for n in (
        "user", "system", "idle_wakeups", "interrupt_wakeups", "pageins", "wired", "resident", "footprint", "start", "exit",
        "child_user", "child_system", "child_idle_wakeups", "child_interrupt_wakeups", "child_pageins", "child_elapsed",
        "read", "written", "qos_default", "qos_maintenance", "qos_background", "qos_utility", "qos_legacy",
        "qos_user_initiated", "qos_user_interactive", "billed", "serviced", "logical_writes", "max_footprint",
        "instructions", "cycles", "billed_energy", "serviced_energy", "interval_footprint", "runnable")]


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


@dataclass
class Use:
    cpu: float  # seconds
    instructions: float  # 0 where the system does not count them for us
    memory: float  # MB, resident
    frames: float = 0


def use(pid: int) -> Use | None:
    """What <pid>, a process of ours, has used so far; None when it has ended"""
    if MAC:
        lib, u, base = ctypes.CDLL(None), Usage(), Timebase()
        lib.mach_timebase_info(ctypes.byref(base))
        if lib.proc_pid_rusage(pid, 4, ctypes.byref(u)) != 0:
            return None
        return Use((u.user + u.system) * base.numer / base.denom / 1e9, u.instructions, u.resident / 2**20)
    proc = Path(f"/proc/{pid}")
    for _ in range(5):  # a thread that ends in the middle is no reason: read again
        try:
            ticks = proc.joinpath("stat").read_text().rsplit(")", 1)[1].split()
            slow = (int(ticks[11]) + int(ticks[12])) / os.sysconf("SC_CLK_TCK")
            # the scheduler's nanoseconds, of the threads that live; one that has ended is only in the ticks: then those count
            fast = sum(int(f.read_text().split()[0]) for f in proc.joinpath("task").glob("*/schedstat")) / 1e9
            memory = int(re.search(r"VmRSS:\s+(\d+)", proc.joinpath("status").read_text())[1]) / 1024
            return Use(fast if fast > slow - 0.02 else slow, 0, memory)
        except (OSError, TypeError, IndexError):
            pass
    return None


# --- one row ---------------------------------------------------------------------------------------------------------

FRAME = b"\x1b[?2026h"  # what a program writes before each frame, and before the clock


class NotMeasured(Exception):
    pass


servers = itertools.count(1)
LIFE = 3600  # seconds after which a tmux server ends by itself


class Screens:
    """A tmux server of our own, with a pane for each program"""

    def __init__(self, size: str):
        self.name, self.size, self.pids = f"rtopspeed-{os.getpid()}-{next(servers)}", size.split("x"), {}

    def tmux(self, *args: str) -> str:
        return subprocess.run(["tmux", "-L", self.name, "-f", str(ROOT / "tools/fidelity/tmux.conf"), *args],
                              capture_output=True, text=True).stdout

    def start(self, side: str, command: str, folder: Path) -> None:
        w, h = self.size
        env = f"env TERM=xterm-256color COLORTERM=truecolor LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 XDG_CONFIG_HOME={folder}"
        self.tmux("new-session", "-d", "-s", side, "-x", w, "-y", h, f"exec {env} {command}")
        self.tmux("set-option", "-g", "remain-on-exit", "on")
        if not self.pids:  # also when this script is killed, nothing goes on for ever
            self.tmux("run-shell", "-b", "-d", str(LIFE), "-C", "kill-server")
        self.pids[side] = int(self.tmux("display-message", "-p", "-t", side, "#{pane_pid}") or 0)

    def screen(self, side: str) -> str:
        return self.tmux("capture-pane", "-p", "-t", side)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.tmux("kill-server")


def conf_text(conf: str, view: View, ms: int) -> str:
    """<conf> for this view"""
    settings = {"update_ms": str(ms), "shown_boxes": f'"{view.boxes}"', "save_config_on_exit": "false", "terminal_sync": "true", "proc_tree": "false",
                **view.settings}
    for key, value in settings.items():
        conf, n = re.subn(rf"(?m)^{key}\s*=.*$", f"{key} = {value}", conf)
        if not n:
            conf += f"\n{key} = {value}\n"
    return conf


def measure(row: Row, programs: dict[str, str], conf: str, seconds: float, pairs: int) -> dict[str, Use]:
    """What each program used in <seconds>, <pairs> of each together. NotMeasured when one ended or showed something else"""
    view = VIEWS[row.view]
    with tempfile.TemporaryDirectory(prefix="rtop-speed-") as td, Screens(row.size) as screens:
        sides = {f"{name}{n}": name for n in range(pairs) for name in programs}
        for side, name in sides.items():
            folder = Path(td, side)
            folder.mkdir()
            Path(folder, "speed.conf").write_text(conf_text(conf, view, row.ms))
            screens.start(side, f"{programs[name]} -c {folder}/speed.conf {view.args}", folder)
        time.sleep(2)
        for key in view.keys:
            for side in sides:
                screens.tmux("send-keys", "-t", side, key)
            time.sleep(0.7)
        time.sleep(max(1.0, row.ms / 1000))

        def check() -> None:
            for side in sides:
                if use(screens.pids[side]) is None:
                    raise NotMeasured(f"{side} ended: {' | '.join(screens.screen(side).split(chr(10))[-4:])}")
                if not re.search(view.shows, text := screens.screen(side)):
                    raise NotMeasured(f"{side} does not show {view.shows!r}:\n{text}")

        check()
        before = {side: use(pid) for side, pid in screens.pids.items()}
        for side in sides:
            screens.tmux("pipe-pane", "-t", side, f"exec cat >{td}/{side}.out")
        begin, memory = time.monotonic(), dict.fromkeys(sides, 0.0)
        while (left := begin + seconds - time.monotonic()) > 0:
            time.sleep(min(1.0, left))
            for side, pid in screens.pids.items():
                memory[side] = max(memory[side], now.memory if (now := use(pid)) else 0)
        after = {side: use(pid) for side, pid in screens.pids.items()}
        check()
        if None in after.values() or None in before.values():
            raise NotMeasured("one ended")
        out = {}
        for name in programs:
            mine = [s for s in sides if sides[s] == name]
            out[name] = Use(sum(after[s].cpu - before[s].cpu for s in mine) / pairs,
                            sum(after[s].instructions - before[s].instructions for s in mine) / pairs,
                            max(memory[s] for s in mine),
                            sum(Path(td, f"{s}.out").read_bytes().count(FRAME) for s in mine) / pairs)
        return out


def work(u: Use) -> float:
    """For one frame, as below"""
    return (u.instructions or u.cpu) / max(u.frames, 1)


def frame_time(u: Use) -> float:
    """On a busy Mac btop skips updates, 3 of 5 at times, and rtop does not: the time of a whole row compares nothing then"""
    return u.cpu / max(u.frames, 1)


def faults(got: dict[str, Use], ratio: float, slower: float) -> list[str]:
    """What is wrong with a row"""
    btop, rtop, bad = got["btop"], got["rtop"], []
    if frame_time(rtop) > frame_time(btop) * ratio or work(rtop) > work(btop) * ratio:
        bad.append("more CPU than btop")
    if rtop.frames < btop.frames * 0.9:
        bad.append("fewer frames than btop")
    if rtop.memory > btop.memory:
        bad.append("more memory than btop")
    if "before" in got and work(rtop) > work(got["before"]) * slower:
        bad.append("slower than before")
    return bad


# --- the first frame -------------------------------------------------------------------------------------------------

def first_frame(command: str, conf: str, copy: bool) -> float:
    """Milliseconds from the start to a box on the screen. <copy>: of a file that the system has not seen yet"""
    with tempfile.TemporaryDirectory(prefix="rtop-speed-") as td, Screens("125x49") as screens:
        program, folder = shutil.which(command), Path(td)
        if copy:
            program = shutil.copy(program, folder / "program")
        (folder / "speed.conf").write_text(conf_text(conf, VIEWS["four"], 2000))
        screens.tmux("new-session", "-d", "-s", "idle", "sleep 60")  # the server's own start is not the program's
        begin = time.monotonic()
        screens.start("one", f"{program} -c {folder}/speed.conf", folder)
        while time.monotonic() < begin + 10:
            if re.search("[╭┌]", screens.screen("one")):
                return (time.monotonic() - begin) * 1000
            time.sleep(0.002)
        raise NotMeasured(f"{command} drew nothing in 10 s")


def first_frames(programs: dict[str, str], conf: str, starts: int) -> dict[str, dict[str, float]]:
    """Medians, warm and of a new copy, the programs in turn"""
    out = {}
    for kind, copy in (("warm", False), ("new file", True)):
        took = {name: [] for name in programs}
        for _ in range(starts):
            for name, command in programs.items():
                took[name].append(first_frame(command, conf, copy))
        out[kind] = {name: statistics.median(t) for name, t in took.items()}
    return out


# --- the table -------------------------------------------------------------------------------------------------------

def line(row: Row, seconds: float, got: dict[str, Use], bad: list[str]) -> str:
    pct = lambda name: f"{100 * got[name].cpu / seconds:.2f}" if name in got else "–"
    part = lambda a, b: f"{a / b:.2f}" if b else "–"
    before = part(work(got["rtop"]), work(got["before"])) if "before" in got else "–"
    return (f"| {row.view} | {row.size} | {row.ms} | {pct('btop')} | {pct('before')} | {pct('rtop')} "
            f"| {part(frame_time(got['rtop']), frame_time(got['btop']))} | {part(work(got['rtop']), work(got['btop']))} | {before} "
            f"| {got['btop'].frames / seconds:.1f} | {got['rtop'].frames / seconds:.1f} "
            f"| {got['btop'].memory:.1f} | {got['rtop'].memory:.1f} | {', '.join(bad) or 'ok'} |")


HEAD = """| View | Window | ms | btop CPU % | before | rtop | time a frame / btop | work a frame / btop | / before | btop frames/s | rtop | btop MB | rtop MB | |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"""


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--btop", default="btop")
    ap.add_argument("--rtop", default="bin/rtop")
    ap.add_argument("--before", help="the rtop to compare with; without it only btop is")
    ap.add_argument("--conf", type=Path, default=ROOT / "tools/fidelity/ac.conf")
    ap.add_argument("--views", default=",".join(VIEWS), help="of --list, with commas")
    ap.add_argument("--no-gpu", action="store_true", help="for a machine that has none")
    ap.add_argument("--ms", default="200,2000")
    ap.add_argument("--seconds", type=float, default=0, help="per row (20 at 200 ms, 60 at 2000 ms)")
    ap.add_argument("--jobs", type=int, default=4, help="rows at a time")
    ap.add_argument("--pairs", type=int, default=1 if MAC else 4, help="of each program in a row, summed")
    ap.add_argument("--starts", type=int, default=7, help="for the first frame; 0: leave it out")
    ap.add_argument("--ratio", type=float, default=1.05)
    ap.add_argument("--slower", type=float, default=1.05 if MAC else 1.15)
    ap.add_argument("--out", type=Path, default=ROOT / "cap/speed")
    ap.add_argument("--list", action="store_true")
    a = ap.parse_args()
    if a.no_gpu:
        VIEWS.pop("gpu")
        VIEWS.update({name: replace(v, boxes=v.boxes.replace(" gpu0", "")) for name, v in VIEWS.items()})
    todo = rows([v for v in a.views.split(",") if v in VIEWS] if a.no_gpu else a.views.split(","), [int(ms) for ms in a.ms.split(",")])
    if a.list:
        print("\n".join(r.name for r in todo))
        return 0
    programs = {"btop": a.btop, **({"before": a.before} if a.before else {}), "rtop": a.rtop}
    for name, command in programs.items():
        if not shutil.which(command):
            print(f"speed: no program {command} for {name}", file=sys.stderr)
            return 3
        programs[name] = os.path.abspath(shutil.which(command))
    conf, begin = a.conf.read_text(), time.monotonic()
    length = lambda row: a.seconds or (20 if row.ms < 1000 else 60)

    def one(row: Row, seconds: float):
        # btop's tree reads the first process of an empty list when macOS gives it none, and ends: up to three tries
        for n in range(3):
            try:
                return seconds, measure(row, programs, conf, seconds, a.pairs), ""
            except NotMeasured as e:
                why = str(e)
        return seconds, None, why

    done = {}
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        waiting = {}
        for row in todo:
            waiting[row] = pool.submit(one, row, length(row))
            time.sleep(0.3)
        for row, job in waiting.items():
            done[row] = job.result()
    judged = lambda got: faults(got, a.ratio, a.slower) if got else ["not measured"]
    for row in [r for r in todo if judged(done[r][1])]:
        print(f"{row.name}: {', '.join(judged(done[row][1]))}; again, alone", file=sys.stderr)
        done[row] = one(row, 2 * length(row))

    text, bad = [HEAD], []
    for row in todo:
        seconds, got, why = done[row]
        text.append(line(row, seconds, got, judged(got)) if got else f"| {row.view} | {row.size} | {row.ms} ||||||||||| not measured |")
        bad += [f"{row.name}: {', '.join(judged(got))} {why}"] if judged(got) else []
    frames = {}
    if a.starts:
        frames = first_frames(programs, conf, a.starts)
        text += ["", "| First frame, ms | " + " | ".join(programs) + " |", "|---" * (len(programs) + 1) + "|"]
        for kind, took in frames.items():
            text.append(f"| {kind} | " + " | ".join(f"{ms:.0f}" for ms in took.values()) + " |")
            if took["rtop"] > took["btop"] * a.ratio:
                bad.append(f"first frame, {kind}: later than btop's")
    a.out.mkdir(parents=True, exist_ok=True)
    (a.out / "speed.md").write_text("\n".join(text) + "\n")
    (a.out / "speed.json").write_text(json.dumps({
        "programs": programs, "first_frame_ms": frames,
        "rows": {r.name: {"seconds": s, **{n: vars(u) for n, u in (got or {}).items()}} for r, (s, got, _) in done.items()}}, indent=1))
    print("\n".join(text))
    print(f"\n{len(todo)} rows in {time.monotonic() - begin:.0f} s, {len(bad)} with a fault")
    print("\n".join(bad))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
