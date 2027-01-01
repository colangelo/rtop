#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# ///
"""The long run: btop and rtop side by side for hours, and what grows. macOS only.

Every program runs at every --ms in a tmux server of its own, all boxes shown. Once a minute (--sample) the CPU time,
footprint, RSS, threads and open files of each go into OUT/samples.csv with the load and the number of processes of the
Mac, and every fifth time the Mach ports, which only `top` can count and which cost as much as all the rest. Between two
samples there is life (--no-disks, --no-life): 30 short processes, a resize, a box off and on again, and in every tenth
round (--disks-every) a disk image of our own. Every program that watches mounts sees it, so it goes again once the slowest
of ours has had an update. The images go round NAMES names: rtop keeps the last reading of every volume it has ever seen, as
btop does, about 160 bytes for each name. Hundreds of new names would look like a leak that nobody meets in daily use.

Exit 1 when an rtop ended, or grew after the first hour (--warm), or has a larger footprint than btop in the last quarter of
the time, or when a stop rule ended the run before its time.
btop is only reported, and started again when it ends. The stop rules, looked at with every sample: --stop-battery MINUTES
that the Mac runs on its battery, --stop-mb MB of footprint of all the programs together. The log says which one it was.
SIGTERM ends the run at once. A box that a program does not show at the start (btop has no GPU box on Intel Macs) is
written to the log and not asked for later.

What a program needed for the most processes so far, malloc keeps, once. So a step at a new highest number of processes is
not growth, up to KEPT_KB for each process more; the same peak again must add nothing. A leak shows when it adds LIMITS
from the first quarter to the last: 20 KB an hour needs 84 hours, 90 KB an hour 20, and the report says what its own time
can show. Once an hour (--heap-every) `heap` tells how much malloc has given out ("in use"), which freed memory that malloc
keeps does not raise. It stops the program for about
half a second, and the column stays empty when macOS does not let us look.

  tools/perf/soak.py --hours 24 --rtop 0.2.0=$HOME/.local/bin/rtop --rtop new=bin/rtop
  tools/perf/soak.py --report cap/soak            the same report from the file, also while it still runs
  tools/perf/soak.py --ms 200 --hours 0.017 --warm 0.002 --sample 4 --disks-every 1 --rtop 0.2.0=PROGRAM
                                                  a minute: 0.2.0 leaves a thread for each disk that went, and fails
"""

from __future__ import annotations

import argparse
import csv
import ctypes
import itertools
import os
import plistlib
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SIZES = ["158x57", "200x60", "125x49", "80x24"]  # the first is the one that is sampled
BOXES = {"1": "¹cpu", "2": "²mem", "3": "³net", "4": "⁴proc", "5": "⁵gpu0"}
FIELDS = ["time", "program", "pid", "cpu_s", "footprint_kb", "rss_kb", "threads", "files", "ports", "load", "processes",
          "most", "in_use_kb"]
# What may be added from the first quarter after --warm to the last one before it counts as growth
LIMITS = {"footprint_kb": 1024, "in_use_kb": 512, "threads": 0.5, "files": 0.5, "ports": 2}
DOUBT_KB = 200  # what noise can take from a growth; only for what the report says it can show
KEPT_KB = 1  # for each process above the highest number so far; measured: 0.4 to 0.8
NAMES = 64  # for the disk images, one after the other
AROUND_S = 60 * 60  # a step is the median of this long after it less that of this long before it


# --- what one process uses -------------------------------------------------------------------------------------------

class TaskInfo(ctypes.Structure):  # struct proc_taskinfo, sys/proc_info.h
    _fields_ = [(n, ctypes.c_uint64) for n in ("virtual", "resident", "user", "system", "threads_user", "threads_system")] + \
               [(n, ctypes.c_int32) for n in ("policy", "faults", "pageins", "cow", "sent", "received", "mach_calls",
                                              "unix_calls", "switches", "threads", "running", "priority")]


class Usage(ctypes.Structure):  # struct rusage_info_v0, sys/resource.h
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + \
               [(n, ctypes.c_uint64) for n in ("user", "system", "idle_wakeups", "interrupt_wakeups", "pageins", "wired",
                                               "resident", "footprint", "start", "exit")]


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


def usage(pid: int) -> dict | None:
    """CPU time, memory, threads and open files of a process of ours; None when it has ended"""
    lib = ctypes.CDLL(None)
    task, use, base, fds = TaskInfo(), Usage(), Timebase(), (ctypes.c_uint64 * 65536)()
    lib.mach_timebase_info(ctypes.byref(base))
    pidinfo = lambda flavor, buf: lib.proc_pidinfo(pid, flavor, ctypes.c_uint64(0), ctypes.byref(buf), ctypes.sizeof(buf))
    if pidinfo(4, task) != ctypes.sizeof(task) or lib.proc_pid_rusage(pid, 0, ctypes.byref(use)) != 0:
        return None
    return {"pid": pid, "cpu_s": round((use.user + use.system) * base.numer / base.denom / 1e9, 4),
            "footprint_kb": use.footprint // 1024, "rss_kb": task.resident // 1024, "threads": task.threads,
            "files": pidinfo(1, fds) // 8}  # PROC_PIDLISTFDS, 8 bytes each


def machine() -> dict:
    """What may explain a step in a program's memory, or a btop that ends: the load of the last minute, and how many run"""
    return {"load": round(os.getloadavg()[0], 1), "processes": ctypes.CDLL(None).proc_listallpids(None, 0)}


def on_battery() -> bool:
    return "'Battery Power'" in subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True).stdout


class StopRules:
    """Why the run must end before its time: more than <minutes> on the battery without a break, or more than <mb> of all the
    programs together. None: no such rule"""

    def __init__(self, minutes: float | None, mb: float | None):
        self.minutes, self.mb, self.since = minutes, mb, None

    def reason(self, now: float, battery: bool, footprint_kb: int) -> str:
        """"" when it may go on"""
        self.since = (self.since or now) if battery else None
        if self.minutes is not None and battery and now - self.since > self.minutes * 60:
            return f"on battery for {(now - self.since) / 60:.1f} minutes, the limit is {self.minutes:g}"
        if self.mb is not None and footprint_kb > self.mb * 1024:
            return f"the programs hold {footprint_kb / 1024:.0f} MB together, the limit is {self.mb:g}"
        return ""


class Most(threading.Thread):
    """The highest number of processes since it was last asked: a peak is over long before the next sample"""

    def __init__(self):
        super().__init__(daemon=True)
        self.high, self.lock = 0, threading.Lock()

    def look(self) -> None:
        with self.lock:
            self.high = max(self.high, machine()["processes"])

    def run(self) -> None:
        while True:
            self.look()
            time.sleep(0.5)

    def take(self) -> int:
        self.look()
        with self.lock:
            high, self.high = self.high, 0
        return high


def in_use(pid: int) -> int | None:
    """KB that malloc has given out; None when macOS does not let us look"""
    text = subprocess.run(["heap", "-s", str(pid)], capture_output=True, text=True).stdout
    found = re.search(r"^All zones: \d+ nodes \((\d+) bytes\)", text, re.M)
    return int(found[1]) // 1024 if found else None


def ports() -> dict[int, int]:
    text = subprocess.run(["top", "-l", "1", "-stats", "pid,ports"], capture_output=True, text=True).stdout
    return {int(p): int(n) for p, n in re.findall(r"^(\d+)\s+(\d+)", text, re.M)}


# --- the programs ----------------------------------------------------------------------------------------------------

class Program:
    def __init__(self, name: str, path: str, ms: int, conf: Path, tmp: Path):
        self.name, self.is_btop = f"{name}@{ms}", name == "btop"
        self.server = f"rtopsoak-{os.getpid()}-{re.sub('[^a-z0-9]', '_', self.name)}"
        self.conf = tmp / f"{self.server}.conf"
        self.absent: list[str] = []  # boxes it does not have on this Mac
        text = conf.read_text()
        for key, value in {"update_ms": str(ms), "save_config_on_exit": "false"}.items():
            text = re.sub(rf"(?m)^{key}\s*=.*$", f"{key} = {value}", text)
        self.conf.write_text(text)
        self.command = f"exec env TERM=xterm-256color COLORTERM=truecolor XDG_CONFIG_HOME={tmp} {path} -c {self.conf}"
        self.start()

    def tmux(self, *args: str) -> str:
        return subprocess.run(["tmux", "-L", self.server, "-f", str(ROOT / "tools/fidelity/tmux.conf"), *args],
                              capture_output=True, text=True).stdout

    def start(self) -> None:
        w, h = SIZES[0].split("x")
        self.tmux("new-session", "-d", "-x", w, "-y", h, self.command)
        self.tmux("set-option", "-g", "remain-on-exit", "on")
        self.pid = int(self.tmux("display-message", "-p", "#{pane_pid}") or 0)

    def stop(self) -> None:
        self.tmux("kill-server")

    def screen(self) -> str:
        return self.tmux("capture-pane", "-p")

    def resize(self, size: str) -> None:
        w, h = size.split("x")
        self.tmux("resize-window", "-x", w, "-y", h)

    def missing(self) -> list[str]:
        """The boxes that are not on the screen. btop drops a key that comes with another one, so this is looked at"""
        text = self.screen()
        return [key for key, title in BOXES.items() if title not in text and key not in self.absent]


# --- life ------------------------------------------------------------------------------------------------------------

class Disks:
    """Disk images of our own, under NAMES names in turn, mounted in our own directory and hidden from the Finder"""

    def __init__(self, tmp: Path, called: str = "soak-"):
        self.tmp, self.mounted = tmp, []
        self.names = itertools.cycle([f"{called}{n}" for n in range(1, NAMES + 1)])

    def come(self) -> None:
        name = next(self.names)
        image, at = self.tmp / f"{name}.dmg", self.tmp / name
        at.mkdir()
        subprocess.run(["hdiutil", "create", "-quiet", "-size", "2m", "-fs", "HFS+", "-volname", name, image], check=True)
        out = subprocess.run(["hdiutil", "attach", "-plist", "-nobrowse", "-noverify", "-noautofsck", "-mountpoint", at, image],
                             check=True, capture_output=True).stdout
        device = min((e["dev-entry"] for e in plistlib.loads(out)["system-entities"]), key=len)
        self.mounted.append((device, image, at))

    def go(self, force: bool = False) -> None:
        while self.mounted:
            device, image, at = self.mounted[0]
            if subprocess.run(["hdiutil", "detach", "-quiet", *(["-force"] if force else []), device]).returncode != 0:
                return  # busy: next time
            self.mounted.pop(0)
            image.unlink()
            at.rmdir()


def life(programs: list[Program], disks: Disks | None, turn: int, pause: float, update: float) -> str:
    """One round, with a disk image if <disks>; <update> is the longest update time. Ends with every program as it was: the
    sampled size, all boxes, no image. Returns what went wrong"""
    trouble = ""
    if disks:
        try:
            disks.come()
            time.sleep(update + 0.5)
        except (subprocess.CalledProcessError, OSError) as e:
            trouble = f"disk image: {e}"
        disks.go()
    short = [subprocess.Popen(["/bin/sleep", f"0.{i % 10}"]) for i in range(30)]
    size, key = SIZES[1 + turn % 3], str(1 + turn % 5)
    for step in (lambda p: p.resize(size), lambda p: p.resize(SIZES[0]), lambda p: p.tmux("send-keys", key)):
        for p in programs:
            step(p)
        time.sleep(pause)
    for _ in range(5):  # the box comes back; a program that missed a key gets it again
        off = [(p, keys) for p in programs if (keys := p.missing())]
        if not off:
            break
        for p, keys in off:
            p.tmux("send-keys", keys[0])
        time.sleep(pause)
    else:
        trouble += "".join(f" {p.name} lacked box {','.join(keys)};" for p, keys in off)
    for p in short:
        p.wait()
    return trouble


# --- the report ------------------------------------------------------------------------------------------------------

def slope(points: list[tuple[float, float]]) -> float:
    """Theil and Sen's: the median slope of all pairs, which single peaks do not move. At most 150 points, of medians"""
    step = -(-len(points) // 150)
    cut = [tuple(statistics.median(v) for v in zip(*points[i:i + step])) for i in range(0, len(points), step)]
    return statistics.median((b[1] - a[1]) / (b[0] - a[0]) for a, b in itertools.combinations(cut, 2) if b[0] > a[0])


def growth(points: list[tuple[float, float]]) -> tuple[float, float, float]:
    """Median of the first quarter, of the last quarter, and the slope per hour"""
    n = max(1, len(points) // 4)
    first, last = (statistics.median(v for _, v in part) for part in (points[:n], points[-n:]))
    return first, last, slope(points) * 3600


def grows(field: str, points: list[tuple[float, float]]) -> bool:
    """Both must say so: the slope over the whole time, and the last quarter against the first"""
    first, last, per_hour = growth(points)
    return min(last - first, per_hour / 3600 * (points[-1][0] - points[0][0])) > LIMITS[field]


def without_peaks(points: list[tuple[float, float]], highs: list[int]) -> list[tuple[float, float]]:
    """<points> less each step at a new highest number of processes, at most KEPT_KB for each process more. <highs> has the
    highest number so far for each point. New highs less than AROUND_S apart are one step"""
    steps = []
    for i in range(1, len(points)):
        if highs[i] > highs[i - 1]:
            if steps and points[i][0] - points[steps[-1][1]][0] <= AROUND_S:
                steps[-1][1] = i
            else:
                steps.append([i, i])
    out, off, at = [], 0.0, 0
    for first, last in steps:
        before = [v for t, v in points[:first] if t >= points[first][0] - AROUND_S] or [points[first - 1][1]]
        after = [v for t, v in points[last + 1:] if t <= points[last][0] + AROUND_S]
        after = after or [points[min(last + 1, len(points) - 1)][1]]  # only once an hour
        out += [(t, v - off) for t, v in points[at:first]]
        rise = statistics.median(after) - statistics.median(before)
        off += min(max(0.0, rise), KEPT_KB * (highs[last] - highs[first - 1]))
        at = first
    return out + [(t, v - off) for t, v in points[at:]]


def report(rows: list[dict], warm_s: float) -> bool:
    """Print a line for each program and field; False when an rtop grew or ends above btop. Of a btop that ended and was started again, the
    process with the most samples counts"""
    if not rows:
        print("no samples yet")
        return False
    start, end = (float(rows[i]["time"]) for i in (0, -1))
    counted = (end - start - warm_s) / 3600
    print(f"{(end - start) / 3600:.2f} h, counted after the first {warm_s / 3600:.2f} h")
    if counted > 0:
        print(f"a leak shows in this time from {(LIMITS['footprint_kb'] + DOUBT_KB) / (0.75 * counted):.0f} KB an hour")
    good = True
    ends: dict[str, float] = {}  # the footprint, with what peaks left: that is where freed pages show that malloc keeps
    for name in dict.fromkeys(r["program"] for r in rows):
        own = [r for r in rows if r["program"] == name]
        warm = [r for r in own if float(r["time"]) >= start + warm_s] or own[-1:]
        longest = statistics.mode(r["pid"] for r in warm)
        own = [r for r in own if r["pid"] == longest]
        high = list(itertools.accumulate((max(int(r.get(k) or 0) for k in ("processes", "most")) for r in own), max))
        own = [{**r, "high": n} for r, n in zip(own, high)]
        own = [r for r in own if float(r["time"]) >= start + warm_s] or own[-1:]
        if len(own) < 8:
            print(f"{name:16} only {len(own)} samples: too few")
            good = good and name.startswith("btop")
            continue
        t = [float(r["time"]) for r in own]
        cpu = [float(r["cpu_s"]) for r in own]
        half = len(own) // 2
        rate = lambda a, b: 100 * (cpu[b] - cpu[a]) / (t[b] - t[a])
        print(f"{name:16} cpu {rate(0, -1):.2f} % ({rate(0, half):.2f} then {rate(half, -1):.2f})")
        for field in LIMITS:
            known = [r for r in own if r.get(field) not in ("", None)]
            points = [(float(r["time"]), float(r[field])) for r in known]
            if field == "in_use_kb" and len(points) < 8:
                continue  # a short run, or macOS did not let us look
            if len(points) < 8:
                print(f"  {field:13} only {len(points)} samples: too few")
                good = good and (field == "ports" or name.startswith("btop"))
                continue
            kept = 0
            if field == "footprint_kb":
                ends[name] = growth(points)[1]
            if field.endswith("_kb"):
                flat = without_peaks(points, [r["high"] for r in known])
                kept, points = points[-1][1] - flat[-1][1], flat
            first, last, per_hour = growth(points)
            bad = grows(field, points)
            good = good and (not bad or name.startswith("btop"))
            print(f"  {field:13} {first:9.0f} -> {last:9.0f}  {per_hour:+10.2f} per hour  {'GROWS' if bad else 'steady'}"
                  + (f", without {kept:.0f} kept from peaks of up to {known[-1]['high']} processes" if kept else ""))
    for name, kb in ends.items():
        btop = ends.get("btop@" + name.rpartition("@")[2])
        if btop and not name.startswith("btop"):
            good = good and kb <= btop
            print(f"{name:16} footprint at the end {kb:.0f} KB, {kb / btop:.2f} of btop's{'' if kb <= btop else '  MORE THAN BTOP'}")
    return good


# --- the run ---------------------------------------------------------------------------------------------------------

def run(a: argparse.Namespace) -> int:
    a.out.mkdir(parents=True, exist_ok=True)
    path = a.out / "samples.csv"
    if path.exists():
        path.rename(a.out / f"samples-{int(path.stat().st_mtime)}.csv")
    named = [("btop", a.btop)] + [tuple(r.split("=", 1)) for r in a.rtop]
    for signum in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(signum, lambda *_: sys.exit(143))
    ended, stopped, rates, rules = False, "", a.ms or [200, 2000], StopRules(a.stop_battery, a.stop_mb)
    with tempfile.TemporaryDirectory(prefix="rtop-soak-", dir="/private/tmp") as td, path.open("w", newline="") as file:
        tmp, out = Path(td), csv.DictWriter(file, FIELDS)
        out.writeheader()
        disks = None if a.no_disks or a.no_life else Disks(tmp)
        programs: list[Program] = []
        try:
            for ms in rates:
                programs += [Program(name, exe, ms, a.conf, tmp) for name, exe in named]
            time.sleep(min(5, a.sample))
            for p in programs:
                p.absent = p.missing()
                if p.absent:
                    print(f"{time.strftime('%F %T')} {p.name} has no box {','.join(p.absent)} here", flush=True)
            most = Most()
            most.start()
            begin = time.time()
            for turn in itertools.count():
                now = time.time()
                mac = {**machine(), "most": most.take()}
                count = ports() if turn % a.ports_every == 0 else {}
                together = 0
                for p in programs:
                    use = usage(p.pid)
                    if use is None:
                        print(f"{time.strftime('%F %T')} {p.name} ENDED after {(now - begin) / 3600:.2f} h, load "
                              f"{' '.join(f'{n:.1f}' for n in os.getloadavg())}, {mac['processes']} processes; its last lines:")
                        print("\n".join(line for line in p.screen().splitlines() if line.strip())[-600:], flush=True)
                        ended = ended or not p.is_btop
                        p.stop()
                        if p.is_btop:
                            p.start()
                        continue
                    together += use["footprint_kb"]
                    held = in_use(p.pid) if a.heap_every and turn % a.heap_every == 0 else None
                    out.writerow({"time": round(now, 1), "program": p.name, "ports": count.get(p.pid, ""), **use, **mac,
                                  "in_use_kb": "" if held is None else held})
                file.flush()
                if ended or now - begin >= a.hours * 3600:
                    break
                if stopped := rules.reason(now, a.stop_battery is not None and on_battery(), together):
                    print(f"{time.strftime('%F %T')} STOPPED after {(now - begin) / 3600:.2f} h: {stopped}", flush=True)
                    break
                if not a.no_life:
                    now_disks = disks if turn % a.disks_every == 0 else None
                    if trouble := life(programs, now_disks, turn, min(2.5, a.sample / 6), max(rates) / 1000):
                        print(time.strftime("%F %T"), trouble, flush=True)
                time.sleep(max(0, now + a.sample - time.time()))
        except KeyboardInterrupt:
            print("stopped")
        finally:
            for p in programs:
                p.stop()
            if disks:
                disks.go(force=True)
                for device, image, _ in disks.mounted:
                    print(f"still mounted: {device} {image}")
    t = os.times()
    print(f"this script and its tools: {t.user + t.system + t.children_user + t.children_system:.1f} s of CPU "
          f"in {(time.time() - begin) / 3600:.2f} h")
    good = report(list(csv.DictReader(path.open())), a.warm * 3600)
    print("soak:", "FAIL, an rtop ended" if ended else f"STOPPED before its time, {stopped}" if stopped
          else "nothing grows" if good else "FAIL, see GROWS or too few above")
    return 0 if good and not ended and not stopped else 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--hours", type=float, default=24)
    p.add_argument("--warm", type=float, default=1, help="hours that do not count")
    p.add_argument("--sample", type=float, default=60, help="seconds between two samples")
    p.add_argument("--ports-every", type=int, default=5, help="count ports at every Nth sample")
    p.add_argument("--heap-every", type=int, default=60, help="ask `heap` at every Nth sample; 0 for never")
    p.add_argument("--rtop", action="append", help="NAME=PROGRAM, repeatable (default rtop=bin/rtop)")
    p.add_argument("--btop", default="/opt/homebrew/bin/btop")
    p.add_argument("--ms", type=int, action="append", help="update_ms, repeatable (default 200 and 2000)")
    p.add_argument("--conf", type=Path, default=ROOT / "tools/fidelity/ac.conf")
    p.add_argument("--out", type=Path, default=ROOT / "cap/soak")
    p.add_argument("--disks-every", type=int, default=10, help="a disk image in every Nth round; 1 for a short proof")
    p.add_argument("--stop-battery", type=float, metavar="MINUTES", help="end the run after so long on the battery")
    p.add_argument("--stop-mb", type=float, metavar="MB", help="end the run when all the programs together hold more")
    p.add_argument("--no-disks", action="store_true")
    p.add_argument("--no-life", action="store_true")
    p.add_argument("--report", type=Path, help="only report on this directory")
    a = p.parse_args()
    if a.report:
        return 0 if report(list(csv.DictReader((a.report / "samples.csv").open())), a.warm * 3600) else 1
    if sys.platform != "darwin":
        p.error("macOS only")
    a.rtop = a.rtop or [f"rtop={ROOT}/bin/rtop"]
    return run(a)


if __name__ == "__main__":
    sys.exit(main())
