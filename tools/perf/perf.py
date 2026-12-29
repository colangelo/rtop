#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# ///
"""Compare the cost of rtop and btop: CPU time, memory and time to first frame.

Both programs run at the same time, in detached tmux panes of the same size and with the same config,
so they see the same machine load. CPU time is read from `ps` at the start and at the end of the window.
Exit 1 when rtop uses more CPU (times --ratio) or more memory than btop.

  tools/perf/perf.py --conf tools/fidelity/ac.conf --size 125x49 --update-ms 2000 --seconds 60
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SOCKET = f"rtopperf-{os.getpid()}"
MORE = int(os.environ.get("RTOP_PERF_MORE", 300))  # the tmux server ends by itself this many seconds after the measurement should be over


class Ended(Exception):
    """One of the two programs ended while it was measured."""

    def __init__(self, side: str):
        super().__init__(side)
        self.side = side


def tmux(*args: str) -> str:
    return subprocess.run(["tmux", "-L", SOCKET, "-f", "/dev/null", *args],
                          check=True, capture_output=True, text=True).stdout


def cpu_seconds(t: str) -> float:
    # ps time: [[dd-]hh:]mm:ss.cc
    days = 0
    if "-" in t:
        d, t = t.split("-", 1)
        days = int(d)
    parts = [float(p) for p in t.split(":")]
    secs = 0.0
    for p in parts:
        secs = secs * 60 + p
    return days * 86400 + secs


def sample(side: str, pid: int) -> tuple[float, int]:
    out = subprocess.run(["ps", "-o", "time=,rss=", "-p", str(pid)], capture_output=True, text=True).stdout.split()
    if len(out) < 2:
        raise Ended(side)
    stat = Path(f"/proc/{pid}/stat")
    if stat.exists():  # Linux: ps gives whole seconds there, the kernel's ticks are 100 times finer
        ticks = stat.read_text().rsplit(")", 1)[1].split()
        return (int(ticks[11]) + int(ticks[12])) / os.sysconf("SC_CLK_TCK"), int(out[1])
    return cpu_seconds(out[0]), int(out[1])


def conf_copy(conf: Path, update_ms: int, tmp: Path, name: str) -> Path:
    text = conf.read_text()
    text = re.sub(r"(?m)^update_ms\s*=.*$", f"update_ms = {update_ms}", text)
    text = re.sub(r"(?m)^save_config_on_exit\s*=.*$", "save_config_on_exit = false", text)
    out = tmp / f"{name}.conf"
    out.write_text(text)
    return out


def first_frames(starts: dict[str, float], timeout: float = 10.0) -> dict[str, float | None]:
    """Seconds until each pane shows a box corner on its first line (the frame is drawn), polled together."""
    seen: dict[str, float | None] = {s: None for s in starts}
    t_end = time.monotonic() + timeout
    while time.monotonic() < t_end and any(v is None for v in seen.values()):
        for s in starts:
            if seen[s] is None:
                line = tmux("capture-pane", "-p", "-t", s).splitlines()[:1]
                if line and ("╭" in line[0] or "┌" in line[0]):
                    seen[s] = time.monotonic() - starts[s]
        time.sleep(0.005)
    return seen


def main(tries: int = 3) -> int:
    """rtop must not end. btop does: with a tree it reads the first process of an empty list when macOS gives it none,
    while many programs start. Then nothing was measured, and it starts again, <tries> times in all."""
    for n in range(1, tries + 1):
        try:
            return measure()
        except Ended as e:
            print(f"{e.side} ended (try {n}). Its last lines: {e.__notes__[0]}", file=sys.stderr)
            if e.side != "btop":
                break
    return 3


def last_lines(side: str) -> str:
    return " | ".join([line.strip() for line in tmux("capture-pane", "-p", "-t", side).splitlines() if line.strip()][-4:])


def measure() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--conf", type=Path, required=True)
    ap.add_argument("--size", default="125x49")
    ap.add_argument("--update-ms", type=int, default=2000)
    ap.add_argument("--seconds", type=float, default=60)
    ap.add_argument("--warmup", type=float, default=3)
    ap.add_argument("--keys", action="append", default=[], help="tmux send-keys to both before the warm-up (repeatable)")
    ap.add_argument("--ref-cmd", default="/opt/homebrew/bin/btop -c {conf}")
    ap.add_argument("--got-cmd", default="bin/rtop -c {conf}")
    ap.add_argument("--ratio", type=float, default=1.05, help="fail when rtop CPU > btop CPU x ratio (btop vs btop over 60 s reads 0.99-1.01)")
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args()

    for signum in (signal.SIGTERM, signal.SIGHUP):  # so that the programs are ended then too
        signal.signal(signum, lambda *_: sys.exit(143))
    got_bin = a.got_cmd.split()[0]
    if not shutil.which(got_bin) and not Path(got_bin).exists():
        print(f"perf: candidate {got_bin} not found (run `just build` first)", file=sys.stderr)
        return 3
    w, h = a.size.split("x")
    env = "env TERM=xterm-256color COLORTERM=truecolor LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 TZ=UTC"
    res: dict[str, dict] = {}
    with tempfile.TemporaryDirectory(prefix="rtop-perf-") as td:
        tmp = Path(td)
        try:
            starts = {}
            for side, cmd in (("btop", a.ref_cmd), ("rtop", a.got_cmd)):
                conf = conf_copy(a.conf, a.update_ms, tmp, side)
                full = f"exec {env} XDG_CONFIG_HOME={tmp}/{side}-xdg {cmd.format(conf=conf)}"
                starts[side] = time.monotonic()
                tmux("new-session", "-d", "-s", side, "-x", w, "-y", h, full)
                tmux("set-option", "-t", side, "status", "off")
                tmux("set-option", "-t", side, "remain-on-exit", "on")
            # also when this script is killed, nothing goes on for ever
            tmux("run-shell", "-b", "-d", str(math.ceil(a.warmup + a.seconds + len(a.keys)) + MORE), "-C", "kill-server")
            for side, ff in first_frames(starts).items():
                res[side] = {"first_frame_s": ff}
                res[side]["pid"] = int(tmux("display-message", "-p", "-t", side, "#{pane_pid}").strip())
            for key in a.keys:
                time.sleep(0.5)
                for side in res:
                    tmux("send-keys", "-t", side, key)
            time.sleep(a.warmup)
            t0 = {s: sample(s, r["pid"]) for s, r in res.items()}
            rss_max = {s: t0[s][1] for s in res}
            end = time.monotonic() + a.seconds
            while time.monotonic() < end:
                time.sleep(1)
                for s, r in res.items():
                    rss_max[s] = max(rss_max[s], sample(s, r["pid"])[1])
            t1 = {s: sample(s, r["pid"]) for s, r in res.items()}
            for s, r in res.items():
                cpu = t1[s][0] - t0[s][0]
                r.update(cpu_s=round(cpu, 3), cpu_pct=round(100 * cpu / a.seconds, 2),
                         rss_max_mb=round(rss_max[s] / 1024, 1))
        except Ended as e:
            e.add_note(last_lines(e.side))
            raise
        finally:
            subprocess.run(["tmux", "-L", SOCKET, "kill-server"], capture_output=True)

    b, r = res["btop"], res["rtop"]
    cpu_ok = r["cpu_s"] <= b["cpu_s"] * a.ratio
    rss_ok = r["rss_max_mb"] <= b["rss_max_mb"]
    out = {"host": os.uname().nodename, "size": a.size, "update_ms": a.update_ms, "seconds": a.seconds,
           "conf": str(a.conf), "btop": b, "rtop": r, "cpu_ok": cpu_ok, "rss_ok": rss_ok}
    if a.json:
        print(json.dumps(out, indent=1))
    else:
        print(f"{out['host']} {a.size} update_ms={a.update_ms} over {a.seconds:.0f}s, conf {a.conf.name}" + "".join(f" key {k!r}" for k in a.keys))
        for name, d in (("btop", b), ("rtop", r)):
            ff = f"{d['first_frame_s']:.3f}s" if d["first_frame_s"] is not None else "none"
            print(f"  {name}: cpu {d['cpu_s']:.2f}s ({d['cpu_pct']:.2f}%)  rss max {d['rss_max_mb']} MB  first frame {ff}")
        ratio = r["cpu_s"] / b["cpu_s"] if b["cpu_s"] else float("inf")
        print(f"  rtop/btop cpu = {ratio:.2f}  ->  {'OK' if cpu_ok and rss_ok else 'SLOWER OR BIGGER THAN BTOP'}")
    return 0 if cpu_ok and rss_ok else 1


if __name__ == "__main__":
    sys.exit(main())
