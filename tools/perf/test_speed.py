"""What speed.py calls a fault, its rows, and that it reads a process right (rtop, Apache-2.0; original)"""
import os
import re
import shutil
import sys
import time

import pytest

sys.path.insert(0, os.path.dirname(__file__))
import busy  # noqa: E402
import speed  # noqa: E402

CONF = speed.ROOT / "tools/fidelity/ac.conf"


def got(rtop, before=None, btop=(1.0, 5000, 13.0)):
    out = {"btop": speed.Use(*btop), "rtop": speed.Use(*rtop)}
    return out | ({"before": speed.Use(*before)} if before else {})


def test_faults():
    faults = lambda g: speed.faults(g, 1.05, 1.05)
    assert faults(got((1.04, 0, 13.0))) == []
    assert faults(got((1.06, 0, 13.1))) == ["more CPU than btop", "more memory than btop"]
    # the instructions count where there are any, not the time
    assert faults(got((0.5, 1000, 11), (0.3, 1000, 11))) == []
    assert faults(got((0.3, 1100, 11), (0.3, 1000, 11))) == ["slower than before"]
    assert faults(got((0.5, 0, 11), (0.3, 0, 11))) == ["slower than before"]
    # half the frames for half the time is not faster, and says so
    assert faults(got((0.6, 0, 11, 50), btop=(1.0, 0, 13, 100))) == ["more CPU than btop", "fewer frames than btop"]
    assert faults(got((0.5, 500, 11, 100), (0.3, 250, 11, 50), (1.0, 2000, 13, 100))) == []


def test_rows_have_names_of_their_own_and_both_speeds():
    names = [r.name for r in speed.rows(list(speed.VIEWS), [200, 2000])]
    assert len(set(names)) == len(names) and "tree-200x60-200" in names and "help-125x49-2000" in names


def test_the_config_has_each_setting_once():
    for name, view in speed.VIEWS.items():
        text = speed.conf_text(CONF.read_text(), view, 200)
        for key, value in {"update_ms": "200", "shown_boxes": f'"{view.boxes}"', "proc_tree": str(name == "tree").lower()}.items():
            assert re.findall(rf"(?m)^{key}\s*=\s*(.*)$", text) == [value], name


def test_use_counts_our_own_work():
    a = speed.use(os.getpid())
    end = time.process_time() + 0.2
    while time.process_time() < end:
        pass
    b = speed.use(os.getpid())
    assert 0.15 < b.cpu - a.cpu < 0.4 and b.memory > 5
    assert not speed.MAC or b.instructions - a.instructions > 1e7
    assert speed.use(2**22 + 1) is None


@pytest.mark.skipif(not shutil.which("tmux"), reason="needs tmux")
def test_a_server_ends_by_itself(monkeypatch, tmp_path):
    monkeypatch.setattr(speed, "LIFE", 1)
    screens = speed.Screens("80x24")
    screens.start("one", "sleep 60", tmp_path)
    assert screens.pids["one"] and speed.use(screens.pids["one"])
    end = time.monotonic() + 10
    while screens.tmux("list-sessions") and time.monotonic() < end:
        time.sleep(0.1)
    assert screens.tmux("list-sessions") == ""


def test_what_busy_reads_from_a_screen():
    assert busy.shown_count("a 1/2 b\n╰┘select└──┘12/3015└╯\n\n") == 3015
    assert busy.shown_count("╭──╮\n╰──╯\n") == -1
    shows = lambda text: [k for k, p in busy.OURS.items() if re.search(p, text)]
    assert shows("  4711 sleep  sleep 170.7771234  user") == ["process"]
    assert shows("├─zzd12───8.00 MiB┤") == ["disk"] and shows("┐zzi7┌") == ["interface"]
    assert shows("  4711 python3 tools/perf/busy.py  0.77 GiB ") == []
