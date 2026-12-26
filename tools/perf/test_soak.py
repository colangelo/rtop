"""What soak.py calls growth, and that it reads a process right (rtop, Apache-2.0; original)"""
import os
import random
import subprocess
import sys
import threading

import pytest

sys.path.insert(0, os.path.dirname(__file__))
import soak  # noqa: E402

MINUTES = range(23 * 60)  # a day without its first hour


def series(value):
    return [(60.0 * m, value(m)) for m in MINUTES]


def test_steady_series_do_not_grow():
    rnd = random.Random(1)
    assert not soak.grows("threads", series(lambda m: 6))
    assert not soak.grows("footprint_kb", series(lambda m: 9800 + rnd.randint(-400, 400)))
    assert not soak.grows("footprint_kb", series(lambda m: 9800 + 3000 * (m % 97 == 0)))  # peaks
    assert not soak.grows("files", series(lambda m: 5 + (m % 50 < 3)))


def test_one_step_early_or_late_is_not_a_slope():
    assert not soak.grows("footprint_kb", series(lambda m: 9800 + 900 * (m > 600)))
    assert not soak.grows("threads", series(lambda m: 6 + (m > 1375)))


def test_slow_leaks_grow():
    assert soak.grows("threads", series(lambda m: 6 + m // 400))  # 3 in a day
    assert soak.grows("files", series(lambda m: 5 + m // 400))
    assert soak.grows("ports", series(lambda m: 60 + m // 200))
    rnd = random.Random(2)
    assert soak.grows("footprint_kb", series(lambda m: 9800 + 1.5 * m + rnd.randint(-400, 400)))  # 90 KB an hour


def rows(program, pid, threads):
    return [{"time": str(60.0 * m), "program": program, "pid": str(pid), "cpu_s": str(m), "footprint_kb": "9000",
             "rss_kb": "9000", "threads": str(threads(m)), "files": "5", "ports": "60" if m % 5 == 0 else ""} for m in range(300)]


def test_only_rtop_fails_the_run(capsys):
    assert soak.report(rows("btop@200", 1, lambda m: m) + rows("rtop@200", 2, lambda m: 6), 3600)
    assert not soak.report(rows("btop@200", 1, lambda m: 6) + rows("rtop@200", 2, lambda m: m), 3600)
    assert "GROWS" in capsys.readouterr().out


def test_a_btop_that_was_started_again_counts_with_its_longest_life(capsys):
    late = [{**r, "time": str(float(r["time"]) + 300 * 60), "cpu_s": str(5 * m)} for m, r in enumerate(rows("btop@200", 3, lambda m: 9)[:40])]
    assert soak.report(rows("btop@200", 1, lambda m: 6) + late, 3600)
    assert "threads               6 ->         6" in capsys.readouterr().out


def test_growth_in_the_first_hour_does_not_count():
    assert soak.report(rows("rtop@200", 2, lambda m: min(m, 60)), 3600)


def test_too_few_samples_are_no_pass():
    assert not soak.report(rows("rtop@200", 2, lambda m: 6)[:62], 3600)


@pytest.mark.skipif(sys.platform != "darwin", reason="reads macOS's counters")
def test_reads_threads_files_memory_and_time():
    before, stop = soak.usage(os.getpid()), threading.Event()
    waiting = [threading.Thread(target=stop.wait) for _ in range(3)]
    for t in waiting:
        t.start()
    files = [open(os.devnull) for _ in range(4)]
    held = bytearray(b"x") * (32 << 20)
    after = soak.usage(os.getpid())
    stop.set()
    assert after["threads"] - before["threads"] == 3
    assert after["files"] - before["files"] == len(files)
    assert 30 << 10 < after["footprint_kb"] - before["footprint_kb"] < 40 << 10, len(held)
    times = os.times()
    assert abs(soak.usage(os.getpid())["cpu_s"] - times.user - times.system) < 0.05


@pytest.mark.skipif(sys.platform != "darwin", reason="reads macOS's counters")
def test_the_macs_load_and_processes():
    mac = soak.machine()
    running = subprocess.run(["ps", "-A", "-o", "pid="], capture_output=True, text=True).stdout.count("\n")
    assert mac["load"] > 0
    assert abs(mac["processes"] - running) < 60, running


@pytest.mark.skipif(sys.platform != "darwin", reason="reads macOS's counters")
def test_a_process_that_ended_has_no_usage():
    pid = os.spawnlp(os.P_NOWAIT, "true", "true")
    os.waitpid(pid, 0)
    assert soak.usage(pid) is None
