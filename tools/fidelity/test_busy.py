"""A busy machine must not look like a fault, and a fault must not look like a busy machine: whole runs of fidelity.py on
stand-ins for btop and rtop, in tmux (rtop, Apache-2.0; original)"""
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest

HERE = Path(__file__).parent
pytestmark = pytest.mark.skipif(not shutil.which("tmux"), reason="needs tmux")

# Draws two boxes, their values DELAY seconds later, and new ones twice a second. FAULT: what is wrong with it
STAND_IN = r'''
import sys, time
delay, fault = float(sys.argv[1]), sys.argv[2]
W = 38
def box(top, title, body):
    rows = ["╭─┐" + title + "┌" + "─" * (W - 4 - len(title)) + "╮"] + ["│" + b.ljust(W - 1) + "│" for b in body] + ["╰" + "─" * (W - 1) + "╯"]
    return "".join(f"\x1b[{top + i};1H{r}" for i, r in enumerate(rows))
def show(text):
    sys.stdout.write("\x1b[?2026h" + text + "\x1b[?2026l"); sys.stdout.flush()
show("\x1b[?1049h\x1b[?25l\x1b[2J" + box(1, "¹cpu", [""] * 3) + box(6, "²mem", [""] * 3))
time.sleep(delay)
n = 0
while True:
    n += 1
    model = "Modal Mini" if fault == "cell" else "Model Mini"
    used = "" if fault == "word" else f"Used: {10 + n % 80} GiB"
    fixed = "Cores: 13" if fault == "value" else "Cores: 14"
    mem = ["", "", ""] if fault == "empty box" else ["Total: 128 GiB", used, ""]
    show(box(1, "¹cpu", [f"Load: {10 + n % 80} %", fixed, model]) + box(6, "²mem", mem))
    time.sleep(0.5)
'''
# name: (btop's delay, rtop's delay, rtop's fault, options, the exit code)
CASES = {
    "both-at-once": (0, 0, "", [], 0),
    "btop-is-late": (4, 0, "", [], 0),
    "both-are-late": (4, 4, "", [], 0),
    "btop-never-comes": (99, 0, "", ["--patience", "1"], 4),
    "rtop-never-comes": (0, 99, "", ["--patience", "6"], 1),
    "rtop-is-later-than-it-may-be": (0, 7, "", [], 1),
    "a-changed-cell": (0, 0, "cell", [], 1),
    "a-changed-cell-while-btop-is-late": (4, 0, "cell", [], 1),
    "a-missing-word": (0, 0, "word", [], 1),
    "a-missing-word-while-btop-is-late": (4, 0, "word", [], 1),
    "a-wrong-value": (0, 0, "value", ["--strict", "--box", "cpu"], 1),
    "a-box-that-stays-empty": (0, 0, "empty box", ["--patience", "6"], 1),
}


@pytest.fixture(scope="module")
def runs(tmp_path_factory):
    tmp = tmp_path_factory.mktemp("busy")
    (tmp / "stand_in.py").write_text(STAND_IN)

    def run(name: str):
        ref, got, fault, options, _ = CASES[name]
        program = f"{sys.executable} -I {tmp}/stand_in.py"
        return subprocess.run([sys.executable, HERE / "fidelity.py", "run", tmp / name, "--size", "40x12", "--warmup", "0.5",
                               "--shots", "3", "--interval", "0.6", "--ref-cmd", f"{program} {ref} ''",
                               "--got-cmd", f"{program} {got} '{fault}'", *options], capture_output=True, text=True)

    with ThreadPoolExecutor(4) as pool:  # they mostly sleep
        return dict(zip(CASES, pool.map(run, CASES)))


@pytest.mark.parametrize("name", CASES)
def test_run(runs, name):
    done = runs[name]
    assert done.returncode == CASES[name][-1], done.stdout + done.stderr
