"""What soak.py calls growth, and that it reads a process right (rtop, Apache-2.0; original)"""
import os
import plistlib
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


def test_a_footprint_that_ends_above_btops_fails(capsys):
    """Steady, in the last quarter: what it was before, and a btop at another update time, do not count"""
    def ends(program, pid, kb):
        return [{**r, "footprint_kb": str(kb if m > 200 else 9500)} for m, r in enumerate(rows(program, pid, lambda m: 6))]
    other = ends("btop@2000", 3, 8800)
    assert soak.report(ends("btop@200", 1, 9300) + ends("rtop@200", 2, 9300) + other, 3600)
    assert "MORE THAN BTOP" not in capsys.readouterr().out
    assert not soak.report(ends("btop@200", 1, 9300) + ends("rtop@200", 2, 9400) + other, 3600)
    out = capsys.readouterr().out
    assert "footprint at the end 9400 KB, 1.01 of btop's  MORE THAN BTOP" in out and "GROWS" not in out


def test_a_btop_that_was_started_again_counts_with_its_longest_life(capsys):
    late = [{**r, "time": str(float(r["time"]) + 300 * 60), "cpu_s": str(5 * m)} for m, r in enumerate(rows("btop@200", 3, lambda m: 9)[:40])]
    assert soak.report(rows("btop@200", 1, lambda m: 6) + late, 3600)
    assert "threads               6 ->         6" in capsys.readouterr().out


def test_growth_in_the_first_hour_does_not_count():
    assert soak.report(rows("rtop@200", 2, lambda m: min(m, 60)), 3600)


def test_too_few_samples_are_no_pass():
    assert not soak.report(rows("rtop@200", 2, lambda m: 6)[:62], 3600)


def memory(hours, kb, processes, most=None, field="footprint_kb"):
    """Samples of an rtop whose <field> is kb(minute), with that many processes on the Mac"""
    return [{**r, "time": str(60.0 * m), "cpu_s": str(m), "footprint_kb": "9000", "in_use_kb": "", field: str(kb(m)),
             "processes": str(processes(m)), **({"most": str(most(m))} if most else {})}
            for m, r in enumerate(rows("rtop@200", 2, lambda m: 6)[:1] * (hours * 60))]


def noise(seed):
    rnd = random.Random(seed)
    return lambda: rnd.randint(-400, 400)


DAY = 24 * 60


def two_steps(m):
    return 9800 + 900 * (m >= DAY) + 900 * (m >= 2 * DAY)


def test_a_peak_of_processes_that_stays_flat_after_it_is_no_growth(capsys):
    n, kb = noise(3), lambda m: two_steps(m) + n()
    crowd = lambda m: 3000 if DAY <= m < DAY + 5 else 4000 if 2 * DAY <= m < 2 * DAY + 5 else 1700
    assert soak.report(memory(72, kb, crowd), 3600)
    assert "from peaks of up to 4000 processes" in capsys.readouterr().out
    # over before the next sample
    assert soak.report(memory(72, kb, lambda m: 1700, most=lambda m: {DAY: 3000, 2 * DAY: 4000}.get(m, 1750)), 3600)
    # without a peak the same steps are growth
    assert not soak.report(memory(72, kb, lambda m: 1700), 3600)


@pytest.mark.parametrize("peak", [2, 21, 42, 63, 82])
def test_a_leak_of_20_kb_an_hour_shows_in_84_hours_with_a_peak_in_it(peak, capsys):
    n = noise(peak)
    crowd = lambda m: 4000 if peak * 60 <= m < peak * 60 + 5 else 1700
    assert not soak.report(memory(84, lambda m: 9800 + 20 * m / 60 + 1500 * (m >= peak * 60) + n(), crowd), 3600)
    out = capsys.readouterr().out
    assert "GROWS" in out and "a leak shows in this time from 20 KB an hour" in out


def test_what_each_peak_adds_again_is_growth():
    peaks = lambda m: 4000 if m % 600 < 5 else 1700
    assert not soak.report(memory(72, lambda m: 9800 + 300 * (m // 600), peaks), 3600)


def test_a_peak_excuses_only_what_its_processes_need():
    n = noise(5)
    assert not soak.report(memory(72, lambda m: 9800 + 2500 * (m >= 1440) + n(), lambda m: 1800 + 200 * (m == 1440)), 3600)


def test_a_number_that_rises_slowly_is_one_step():
    rise = lambda m: min(max(m - 1440, 0), 60)
    n = noise(6)
    assert soak.report(memory(72, lambda m: 9800 + 25 * rise(m) + n(), lambda m: 1700 + 30 * rise(m)), 3600)


def test_the_first_hours_peak_counts_as_seen():
    assert not soak.report(memory(72, two_steps, lambda m: 4000 if m in (10, DAY, 2 * DAY) else 1700), 3600)


def test_what_malloc_gave_out_is_judged_when_it_is_known(capsys):
    hourly = lambda per_hour: [{**r, "in_use_kb": r["in_use_kb"] if m % 60 == 0 else ""} for m, r in enumerate(
        memory(72, lambda m: 4000 + int(per_hour * m / 60), lambda m: 1700, field="in_use_kb"))]
    assert soak.report(hourly(0), 3600)
    assert "in_use_kb" in capsys.readouterr().out
    assert not soak.report(hourly(15), 3600)
    capsys.readouterr()
    assert soak.report(memory(72, lambda m: 9000, lambda m: 1700), 3600)
    assert "in_use_kb" not in capsys.readouterr().out


def test_stops_after_ten_minutes_on_the_battery_without_a_break():
    rules = soak.StopRules(10, None)
    on = [(minute, rules.reason(minute * 60, True, 0)) for minute in range(100, 112)]
    assert [minute for minute, why in on if why] == [111]
    assert "on battery for 11.0 minutes" in on[-1][1]
    # plugged in for a moment: it counts from the start again
    assert not rules.reason(112 * 60, False, 0)
    assert not rules.reason(113 * 60, True, 0) and not rules.reason(123 * 60, True, 0)
    assert rules.reason(124 * 60, True, 0)


def test_stops_when_the_programs_hold_too_much_together():
    rules = soak.StopRules(None, 2048)
    assert not rules.reason(0, False, 2048 * 1024)
    assert "hold 2049 MB together, the limit is 2048" in rules.reason(60, False, 2049 * 1024)


def test_without_stop_rules_nothing_stops_a_run():
    rules = soak.StopRules(None, None)
    assert not any(rules.reason(hour * 3600, True, 1 << 40) for hour in range(1, 200))


@pytest.mark.parametrize("text, battery", [
    ("Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t99%; discharging; 5:10 remaining present: true\n", True),
    ("Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n", False),
    ("Now drawing from 'AC Power'\n", False),  # a Mac without one
])
def test_reads_what_the_mac_runs_on(text, battery, monkeypatch):
    monkeypatch.setattr(soak.subprocess, "run", lambda command, **_: subprocess.CompletedProcess(command, 0, stdout=text))
    assert soak.on_battery() is battery


def test_a_box_that_a_program_never_had_is_not_missing(monkeypatch):
    program = object.__new__(soak.Program)
    program.absent = []
    monkeypatch.setattr(program, "screen", lambda: "¹cpu ²mem ⁴proc", raising=False)
    assert program.missing() == ["3", "5"]
    program.absent = ["5"]
    assert program.missing() == ["3"]


def test_disk_images_go_round_a_few_names(tmp_path, monkeypatch):
    seen = []

    def hdiutil(command, **_):
        if command[1] == "create":
            command[-1].touch()
            seen.append(command[command.index("-volname") + 1])
        entities = {"system-entities": [{"dev-entry": "/dev/disk9s1"}, {"dev-entry": "/dev/disk9"}]}
        return subprocess.CompletedProcess(command, 0, stdout=plistlib.dumps(entities))

    monkeypatch.setattr(soak.subprocess, "run", hdiutil)
    disks = soak.Disks(tmp_path)
    for _ in range(3 * soak.NAMES):
        disks.come()
        disks.go()
    assert len(set(seen)) == soak.NAMES
    assert seen[:soak.NAMES] == seen[soak.NAMES:2 * soak.NAMES]  # the oldest name comes back first
    assert not disks.mounted and not list(tmp_path.iterdir())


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


@pytest.mark.skipif(sys.platform != "darwin", reason="reads macOS's counters")
def test_a_peak_between_two_samples_is_seen():
    most = soak.Most()
    most.take()
    crowd = [subprocess.Popen(["/bin/sleep", "30"]) for _ in range(60)]
    most.look()
    for p in crowd:
        p.kill()
        p.wait()
    # the Mac's own processes come and go meanwhile
    assert most.take() - most.take() > 30


@pytest.mark.skipif(sys.platform != "darwin", reason="reads macOS's counters")
def test_asks_heap_what_malloc_gave_out():
    code = "import time; print(flush=True); time.sleep(60)"
    child = subprocess.Popen([sys.executable, "-c", code], stdout=subprocess.PIPE)
    try:
        child.stdout.readline()
        assert 200 < soak.in_use(child.pid) < 50_000
        assert soak.in_use(1) is None  # not ours
    finally:
        child.kill()
        child.wait()
