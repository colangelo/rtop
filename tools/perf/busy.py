#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# ///
"""A busy machine (rtop, Apache-2.0; original): btop and rtop side by side while thousands of processes, and disks and network interfaces, come and go.

  calm    as the machine is
  crowd   --processes sleeping ones more
  churn   some hundred of the crowd end each second and new ones start, beside others that live for an instant; each second a disk
          and an interface (Linux, where it is root) or now and then a disk image (macOS) comes and an older one goes
  after   all of ours has gone

In each part every program must still run, and a frame of rtop's must cost no more CPU time than btop's times --ratio, with no
more memory. In the crowd and after it the number of processes that rtop shows must be the right one. After it nothing of
ours may be left on rtop's screen, and it must have been there before, or the check saw nothing. btop is only reported.

  tools/perf/busy.py --btop btop --rtop bin/rtop      a minute and a half; three views: all boxes, the tree at 200 ms, and
                                                      a list of the processes of ours alone

Whatever happens, all of the load ends by itself: each process of ours sleeps for a fixed time, an alarm ends the script, and the
tmux servers end after an hour.
"""
from __future__ import annotations

import argparse
import dataclasses
import itertools
import os
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
from collections import deque
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import soak  # noqa: E402
import speed  # noqa: E402

OURS = {"process": r"\.777\d", "disk": r"zzd\d", "interface": r"zzi\d"}  # how each looks on the screen
VIEWS = {"all": speed.View("cpu mem net proc", "¹cpu", ("158x57",)),
         "tree": speed.View("proc", "⁴proc", ("125x49",), {"proc_tree": "true"}),
         # alone, so that they are on the screen. The filter does not match the command lines that it stands in
         "ours": speed.View("proc", "⁴proc", ("125x49",), args="-f '!^sleep [0-9]*[.]777[0-9]*$'")}
SPEEDS = {"all": 1000, "tree": 200, "ours": 500}


class Load:
    """The processes, disks and interfaces. <life>: seconds after which each process ends by itself"""

    def __init__(self, life: int, tmp: Path):
        self.life, self.n = life, itertools.count(1000)
        self.crowd: deque[subprocess.Popen] = deque()
        self.things: deque[tuple[str, str]] = deque()
        self.root = not speed.MAC and os.geteuid() == 0
        self.disks = soak.Disks(tmp, "zzd") if speed.MAC else None
        self.made: set[str] = {"process"}
        # the mem box has room for few disks: only ours
        mounts = [f"{tmp}/zzd{n}" for n in range(1, 30)] if speed.MAC else [f"/mnt/zzd{n}" for n in range(100)]
        self.settings = {"only_physical": "false", "use_fstab": "false", "disks_filter": f'"/ {" ".join(mounts)}"'}

    def add(self, count: int, seconds: float | None = None) -> None:
        for _ in range(count):
            self.crowd.append(subprocess.Popen(["sleep", f"{self.life if seconds is None else 0}.777{next(self.n)}"], stdin=subprocess.DEVNULL))

    def end(self, count: int) -> None:
        gone = [self.crowd.popleft() for _ in range(min(count, len(self.crowd)))]
        for p in gone:
            p.kill()
        for p in gone:
            p.wait()

    def come(self, turn: int) -> None:
        if self.disks and turn % 5 == 0:
            self.disks.come()
            self.made.add("disk")
        if self.root:
            n = str(turn)
            Path(f"/mnt/zzd{n}").mkdir(parents=True, exist_ok=True)
            if self.run("mount", "-t", "tmpfs", "-o", "size=8m", "tmpfs", f"/mnt/zzd{n}"):
                self.things.append(("disk", f"/mnt/zzd{n}"))
                self.made.add("disk")
            if self.run("ip", "link", "add", f"zzi{n}", "type", "dummy") and self.run("ip", "addr", "add", f"198.51.100.{turn % 250 + 1}/24", "dev", f"zzi{n}"):
                self.run("ip", "link", "set", f"zzi{n}", "up")
                self.things.append(("interface", f"zzi{n}"))
                self.made.add("interface")

    def go(self, keep: int) -> None:
        if self.disks and (keep == 0 or len(self.disks.mounted) > 1):
            self.disks.go()
        while len(self.things) > keep:
            kind, name = self.things.popleft()
            self.run(*(("umount", name) if kind == "disk" else ("ip", "link", "del", name)))

    @staticmethod
    def run(*args: str) -> bool:
        return subprocess.run(args, capture_output=True).returncode == 0

    def clear(self) -> None:
        self.end(len(self.crowd))
        self.go(0)
        if self.disks:
            for _ in range(20):
                if not self.disks.mounted:
                    break
                time.sleep(0.5)
                self.disks.go(force=True)


def processes() -> int:
    if speed.MAC:
        return len(subprocess.run(["ps", "-axo", "pid="], capture_output=True, text=True).stdout.split()) - 1  # without ps
    return sum(p.name.isdigit() for p in Path("/proc").iterdir())


def shown_count(screen: str) -> int:
    found = re.findall(r"\d+/(\d+)", screen.rstrip().split("\n")[-1])
    return int(found[-1]) if found else -1


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--btop", default="btop")
    ap.add_argument("--rtop", default=str(speed.ROOT / "bin/rtop"))
    ap.add_argument("--conf", type=Path, default=speed.ROOT / "tools/fidelity/ac.conf")
    ap.add_argument("--processes", type=int, default=1500 if speed.MAC else 3000)
    ap.add_argument("--churn", type=int, default=60 if speed.MAC else 300, help="how many of the crowd are replaced each second")
    ap.add_argument("--seconds", type=float, default=20, help="for each part")
    ap.add_argument("--ratio", type=float, default=1.05)
    ap.add_argument("--views", default="all,tree,ours")
    ap.add_argument("--out", type=Path, default=speed.ROOT / "cap/busy")
    a = ap.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    most = int(4 * a.seconds + 90)

    def alarm(*_) -> None:
        raise TimeoutError(f"longer than {most} s")

    for s in (signal.SIGALRM, signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, alarm)
    signal.alarm(most)
    faults: list[str] = []
    programs = {"btop": a.btop, "rtop": a.rtop}
    conf = a.conf.read_text()
    print("| View | Part | processes | btop CPU % | rtop | time a frame / btop | btop frames/s | rtop | btop MB | rtop MB | |\n" + "|---" * 11 + "|")
    screens: dict[str, speed.Screens] = {}
    with tempfile.TemporaryDirectory(prefix="rtop-busy-") as td:
        load = Load(most + 30, Path(td).resolve())
        try:
            for view in a.views.split(","):
                v = VIEWS[view]
                s = screens[view] = speed.Screens(v.sizes[0])
                for side, program in programs.items():
                    folder = Path(td, f"{view}-{side}")
                    folder.mkdir()
                    (folder / "busy.conf").write_text(speed.conf_text(conf, dataclasses.replace(v, settings=v.settings | load.settings), SPEEDS[view]))
                    s.start(side, f"{program} -c {folder}/busy.conf {v.args}", folder)
            time.sleep(4)
            seen: dict[tuple[str, str], set[str]] = {(v, p): set() for v in screens for p in programs}

            def look() -> None:
                for (view, side), kinds in seen.items():
                    text = screens[view].screen(side)
                    kinds |= {k for k, pattern in OURS.items() if re.search(pattern, text)}

            for part in ("calm", "crowd", "churn", "after"):
                if part == "crowd":
                    load.add(a.processes)
                    time.sleep(3)
                elif part == "after":
                    load.clear()
                    time.sleep(3)
                before = {(v, p): speed.use(s.pids[p]) for v, s in screens.items() for p in programs}
                for (view, side) in before:
                    screens[view].tmux("pipe-pane", "-t", side, f"exec cat >{td}/{view}-{side}.{part}")
                begin, turn, memory = time.monotonic(), 0, dict.fromkeys(before, 0.0)
                stop = threading.Event()

                def churn() -> None:
                    for turn in itertools.count():
                        if stop.wait(max(0.0, begin + turn - time.monotonic())):
                            return
                        load.end(a.churn)
                        load.add(a.churn * 2 // 3)
                        load.add(a.churn // 3, 0)
                        load.come(turn)
                        load.go(6)

                worker = threading.Thread(target=churn)
                if part == "churn":
                    worker.start()
                try:
                    while time.monotonic() < begin + a.seconds:
                        time.sleep(1)
                        if part == "churn" and "interface" in load.made:
                            for view, s in screens.items():  # the next interface: one of ours, which then goes
                                for side in programs:
                                    s.tmux("send-keys", "-t", side, "n")
                        look()
                        for key in memory:
                            memory[key] = max(memory[key], u.memory if (u := speed.use(screens[key[0]].pids[key[1]])) else 0)
                finally:
                    stop.set()
                    if part == "churn":
                        worker.join()
                took = time.monotonic() - begin
                now = {key: speed.use(screens[key[0]].pids[key[1]]) for key in before}
                system = processes()
                for view, s in screens.items():
                    s.tmux("pipe-pane", "-t", "btop")
                    s.tmux("pipe-pane", "-t", "rtop")
                    got, bad = {}, []
                    for side in programs:
                        text = s.screen(side)
                        (a.out / f"{view}-{part}-{side}.txt").write_text(text)
                        x, y = before[view, side], now[view, side]
                        if x is None or y is None:
                            bad.append(f"{side} ended")
                            continue
                        frames = Path(td, f"{view}-{side}.{part}").read_bytes().count(speed.FRAME)
                        got[side] = speed.Use(y.cpu - x.cpu, 0, memory[view, side], frames)
                        count = shown_count(text)
                        # btop reads a command line once, and so does rtop: a process seen before its program started is not found
                        real = len(load.crowd) if view == "ours" else system
                        if part in ("crowd", "after") and abs(count - real) > (10 + system // 100 if view != "ours" else 2 + real // 200):
                            bad.append(f"{side} shows {count} processes of {real}")
                        if part == "after" and (left := [k for k, p in OURS.items() if re.search(p, text)]):
                            bad.append(f"{side} still shows a {' and a '.join(left)} of ours")
                    if len(got) == 2:
                        more = got["rtop"].cpu - got["btop"].cpu > 0.003 * took  # less than that is the grain of the clocks
                        bad += [b for b in speed.faults(got, a.ratio, 9) if more or b != "more CPU than btop"]
                        print(f"| {view} | {part} | {system} | {100 * got['btop'].cpu / took:.1f} | {100 * got['rtop'].cpu / took:.1f} "
                              f"| {speed.frame_time(got['rtop']) / speed.frame_time(got['btop']):.2f} | {got['btop'].frames / took:.1f} | {got['rtop'].frames / took:.1f} "
                              f"| {got['btop'].memory:.1f} | {got['rtop'].memory:.1f} | {', '.join(bad) or 'ok'} |", flush=True)
                    else:
                        print(f"| {view} | {part} | {system} | | | | | | | | {', '.join(bad)} |", flush=True)
                    faults += [f"{view} {part}: {b}" for b in bad if not b.startswith("btop")]
            for (view, side), kinds in seen.items():
                want = {"all": load.made - {"process"}, "ours": {"process"}}.get(view, set())
                if want - kinds:
                    faults.append(f"{view}: {side} never showed a {' or a '.join(sorted(want - kinds))} of ours, so nothing was checked")
        except TimeoutError as e:
            faults.append(str(e))
        finally:
            signal.alarm(0)
            load.clear()
            for s in screens.values():
                s.tmux("kill-server")
    print("\n".join(faults) or "no fault")
    return 1 if faults else 0


if __name__ == "__main__":
    sys.exit(main())
