#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# ///
"""The long run: btop and rtop side by side for hours, and what grows. macOS only.

Every program runs at every --ms in a tmux server of its own, all boxes shown. Once a minute (--sample) the CPU time,
footprint, RSS, threads and open files of each go into OUT/samples.csv with the load and the number of processes of the
Mac, and every fifth time the Mach ports, which only `top` can count and which cost as much as all the rest. Between two samples there is life (--no-disks, --no-life): 30
short processes, a resize, a box off and on again, and in every tenth round (--disks-every) a disk image of our own with
a new name. Every program that watches mounts sees it, so it goes again once the slowest of ours has had an update.

Exit 1 when an rtop ended, or grew after the first hour (--warm). btop is only reported, and started again when it ends.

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
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SIZES = ["158x57", "200x60", "125x49", "80x24"]  # the first is the one that is sampled
BOXES = {"1": "¹cpu", "2": "²mem", "3": "³net", "4": "⁴proc", "5": "⁵gpu0"}
FIELDS = ["time", "program", "pid", "cpu_s", "footprint_kb", "rss_kb", "threads", "files", "ports", "load", "processes"]
# What may be added from the first quarter after --warm to the last one before it counts as growth
LIMITS = {"footprint_kb": 1024, "threads": 0.5, "files": 0.5, "ports": 2}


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


def ports() -> dict[int, int]:
    text = subprocess.run(["top", "-l", "1", "-stats", "pid,ports"], capture_output=True, text=True).stdout
    return {int(p): int(n) for p, n in re.findall(r"^(\d+)\s+(\d+)", text, re.M)}


# --- the programs ----------------------------------------------------------------------------------------------------

class Program:
    def __init__(self, name: str, path: str, ms: int, conf: Path, tmp: Path):
        self.name, self.is_btop = f"{name}@{ms}", name == "btop"
        self.server = f"rtopsoak-{os.getpid()}-{re.sub('[^a-z0-9]', '_', self.name)}"
        self.conf = tmp / f"{self.server}.conf"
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
        return [key for key, title in BOXES.items() if title not in text]


# --- life ------------------------------------------------------------------------------------------------------------

class Disks:
    """Disk images of our own, each with a new name, mounted in our own directory and hidden from the Finder"""

    def __init__(self, tmp: Path, called: str = "soak-"):
        self.tmp, self.called, self.count, self.mounted = tmp, called, itertools.count(1), []

    def come(self) -> None:
        name = f"{self.called}{next(self.count)}"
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


def report(rows: list[dict], warm_s: float) -> bool:
    """Print a line for each program and field; False when an rtop grew. Of a btop that ended and was started again, the
    process with the most samples counts"""
    if not rows:
        print("no samples yet")
        return False
    start, end = (float(rows[i]["time"]) for i in (0, -1))
    print(f"{(end - start) / 3600:.2f} h, counted after the first {warm_s / 3600:.2f} h")
    good = True
    for name in dict.fromkeys(r["program"] for r in rows):
        own = [r for r in rows if r["program"] == name]
        own = [r for r in own if float(r["time"]) >= start + warm_s] or own[-1:]
        longest = statistics.mode(r["pid"] for r in own)
        own = [r for r in own if r["pid"] == longest]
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
            points = [(float(r["time"]), float(r[field])) for r in own if r[field] != ""]
            if len(points) < 8:
                print(f"  {field:13} only {len(points)} samples: too few")
                good = good and (field == "ports" or name.startswith("btop"))
                continue
            first, last, per_hour = growth(points)
            bad = grows(field, points)
            good = good and (not bad or name.startswith("btop"))
            print(f"  {field:13} {first:9.0f} -> {last:9.0f}  {per_hour:+10.2f} per hour  {'GROWS' if bad else 'steady'}")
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
    ended, rates = False, a.ms or [200, 2000]
    with tempfile.TemporaryDirectory(prefix="rtop-soak-", dir="/private/tmp") as td, path.open("w", newline="") as file:
        tmp, out = Path(td), csv.DictWriter(file, FIELDS)
        out.writeheader()
        disks = None if a.no_disks or a.no_life else Disks(tmp)
        programs: list[Program] = []
        try:
            for ms in rates:
                programs += [Program(name, exe, ms, a.conf, tmp) for name, exe in named]
            time.sleep(min(5, a.sample))
            begin = time.time()
            for turn in itertools.count():
                now = time.time()
                mac = machine()
                count = ports() if turn % a.ports_every == 0 else {}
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
                    out.writerow({"time": round(now, 1), "program": p.name, "ports": count.get(p.pid, ""), **use, **mac})
                file.flush()
                if ended or now - begin >= a.hours * 3600:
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
    print("soak:", "FAIL, an rtop ended" if ended else "nothing grows" if good else "FAIL, see GROWS or too few above")
    return 0 if good and not ended else 1


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--hours", type=float, default=24)
    p.add_argument("--warm", type=float, default=1, help="hours that do not count")
    p.add_argument("--sample", type=float, default=60, help="seconds between two samples")
    p.add_argument("--ports-every", type=int, default=5, help="count ports at every Nth sample")
    p.add_argument("--rtop", action="append", help="NAME=PROGRAM, repeatable (default rtop=bin/rtop)")
    p.add_argument("--btop", default="/opt/homebrew/bin/btop")
    p.add_argument("--ms", type=int, action="append", help="update_ms, repeatable (default 200 and 2000)")
    p.add_argument("--conf", type=Path, default=ROOT / "tools/fidelity/ac.conf")
    p.add_argument("--out", type=Path, default=ROOT / "cap/soak")
    p.add_argument("--disks-every", type=int, default=10, help="a disk image in every Nth round; 1 for a short proof")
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
