"""perf.py leaves nothing behind (rtop, Apache-2.0; original)"""
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

HERE = Path(__file__).parent
CONF = HERE.parent / "fidelity/ac.conf"


@pytest.mark.skipif(not shutil.which("tmux"), reason="needs tmux")
@pytest.mark.parametrize("signum", [signal.SIGTERM, signal.SIGHUP, signal.SIGKILL])
def test_nothing_runs_on_after_a_signal(signum, tmp_path):
    """However the script ends, its tmux server and the two programs in it end too"""
    program = "sh -c 'echo ╭; exec sleep 300 #{conf}'"
    script = subprocess.Popen([sys.executable, str(HERE / "perf.py"), "--conf", str(CONF), "--seconds", "2", "--warmup", "1",
                               "--ref-cmd", program, "--got-cmd", program],
                              env={**os.environ, "RTOP_PERF_MORE": "3", "TMPDIR": str(tmp_path)}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def panes() -> list[str]:
        return subprocess.run(["tmux", "-L", f"rtopperf-{script.pid}", "list-panes", "-a", "-F", "#{pane_pid}"],
                              capture_output=True, text=True).stdout.split()

    end = time.monotonic() + 10
    while len(panes()) < 2 and time.monotonic() < end:
        time.sleep(0.05)
    assert len(panes()) == 2
    time.sleep(0.5)  # the server's own end is set right after the panes are there
    script.send_signal(signum)
    assert script.wait(10) == (-9 if signum == signal.SIGKILL else 143)
    end = time.monotonic() + (15 if signum == signal.SIGKILL else 0)
    while panes() and time.monotonic() < end:
        time.sleep(0.2)
    left = panes()
    subprocess.run(["tmux", "-L", f"rtopperf-{script.pid}", "kill-server"], capture_output=True)
    assert not left
