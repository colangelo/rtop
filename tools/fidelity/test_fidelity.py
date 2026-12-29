"""Tests of the fidelity harness on synthetic screens (no btop needed; tmux only for the last one)."""

import os
import shutil
import signal
import subprocess
import sys
import time
import tty
from pathlib import Path

import pytest

import fidelity as f

ESC = "\x1b["
FRAME = f"{ESC}38;2;85;109;89m"
TITLE = f"{ESC}1m{ESC}38;2;238;238;238m"
RESET = f"{ESC}0m"


def screen(rows: list[str], frame: str = FRAME, title: str = "¹cpu") -> str:
    """A 20x5 rounded box with a title, around the given 3 body rows (each 18 chars)."""
    fill = "─" * (20 - 5 - len(title))
    top = f"{frame}╭─┐{TITLE}{title}{RESET}{frame}┌{fill}╮{RESET}"
    body = [f"{frame}│{RESET}{r}{frame}│{RESET}" for r in rows]
    bottom = f"{frame}╰──────────────────╯{RESET}"
    return "\n".join([top, *body, bottom])


BODY = ["Total:     50% x  ", "C1   12.0 GiB     ", "                  "]


def grid(text: str) -> f.Grid:
    return f.parse(text, 20, 5)


def compare(ref_text: str, got_text: str, ref_shots: list[str] | None = None):
    refs = [grid(t) for t in (ref_shots or [ref_text])]
    got = grid(got_text)
    mask = f.build_mask(refs, [got])
    return f.diff(refs[0], got, mask)


# ---------- parsing ----------

def test_sgr_truecolor_256_basic_and_resets():
    st = f.apply_sgr(f.DEFAULT, "1;38;2;1;2;3;48;5;200")
    assert (st.fg, st.bg, st.attrs) == ("#010203", "idx:200", frozenset({"bold"}))
    st = f.apply_sgr(st, "22;31;49")
    assert (st.fg, st.bg, st.attrs) == ("#cd0000", "default", frozenset())
    assert f.apply_sgr(st, "0") == f.DEFAULT
    assert f.apply_sgr(f.DEFAULT, "38:2:9:8:7").fg == "#090807"  # colon form


def test_parse_pads_wide_chars_and_strips_osc():
    g = f.parse("a界b\x1b]8;;http://x\x07c", 6, 2)
    assert [c.ch for c in g[0]] == ["a", "界", "", "b", "c", " "]
    assert [c.ch for c in g[1]] == [" "] * 6


def test_style_carries_over_line_ends():
    # tmux capture-pane -e does: btop's box sides start a line with no SGR (measured on btop 1.4.8, 21 of 49 lines)
    g = f.parse("\x1b[38;2;85;109;89m\x1b[48;2;0;0;0m┐\n│x", 3, 2)
    assert (g[1][0].ch, g[1][0].style.fg, g[1][0].style.bg) == ("│", "#556d59", "#000000")


def test_blank_cells_compare_only_what_shows():
    blank_red = f.Cell(" ", f.Style("#ff0000", "#000000", frozenset({"bold"})))
    blank = f.Cell(" ", f.Style("default", "#000000"))
    assert f.visible(blank_red) == f.visible(blank)
    rev = f.Cell(" ", f.Style("#ff0000", "#000000", frozenset({"reverse"})))
    assert f.visible(rev) != f.visible(blank)


# ---------- diff ----------

def test_identical_screens_match():
    compared, bad, drift = compare(screen(BODY), screen(BODY))
    assert compared == 100 and bad == [] and drift == []


def test_square_corner_is_caught():
    got = screen(BODY).replace("╭", "┌", 1)
    _, bad, _ = compare(screen(BODY), got)
    assert [(m.x, m.y, m.kinds()) for m in bad] == [(0, 0, ["char"])]


def test_frame_colour_is_caught():
    _, bad, drift = compare(screen(BODY), screen(BODY, frame=f"{ESC}38;2;85;109;90m"))
    assert drift == [] and len(bad) == 42  # every frame cell: top 16 (the title is not frame), sides 6, bottom 20
    assert {m.kinds()[0] for m in bad} == {"fg"}


def test_label_typo_is_caught():
    got = screen([BODY[0].replace("Total:", "Totol:"), *BODY[1:]])
    _, bad, _ = compare(screen(BODY), got)
    assert [(m.x, m.y) for m in bad] == [(4, 1)]


def test_number_change_is_drift_not_failure():
    got = screen([BODY[0].replace("50%", "51%"), BODY[1].replace("12.0 GiB", "9.50 MiB"), BODY[2]])
    _, bad, drift = compare(screen(BODY), got)
    assert bad == [] and len(drift) > 0


def test_label_typo_with_a_digit_is_caught():
    got = screen([BODY[0].replace("Total:", "Tota1:"), *BODY[1:]])
    _, bad, drift = compare(screen(BODY), got)
    assert [(m.x, m.y) for m in bad] == [(5, 1)] and drift == []


def test_box_number_superscript_is_not_a_digit():
    got = screen(BODY, title="²cpu")
    _, bad, _ = compare(screen(BODY), got)
    assert [(m.x, m.y) for m in bad] == [(3, 0)]


def test_one_letter_typo_on_a_numeric_row_is_not_a_shift():
    got = screen([BODY[0].replace("Total:", "Totol:"), *BODY[1:]])  # 'o' also sits 2 cells left
    _, bad, _ = compare(screen(BODY), got)
    assert len(bad) == 1


def test_right_aligned_shift_on_a_numeric_row_is_drift():
    ref = screen(["  Load: 110.48    ", *BODY[1:]])
    got = screen(["   Load: 98.14    ", *BODY[1:]])
    _, bad, drift = compare(ref, got)
    assert bad == [] and drift


def test_cells_that_change_between_shots_are_masked_with_their_word():
    a = screen(["up 20:34:02       ", *BODY[1:]])
    b = screen(["up 20:34:03       ", *BODY[1:]])
    got = screen(["up 99:99:99       ", *BODY[1:]])
    compared, bad, drift = compare(a, got, ref_shots=[a, b])
    assert bad == [] and drift == [] and compared < 100


def test_proc_box_body_is_masked():
    g = grid(screen(BODY, title="⁴proc"))
    boxes = f.find_boxes(g)
    assert [b.title for b in boxes] == ["⁴proc"]
    mask = [[True] * 20 for _ in range(5)]
    f.box_policy(g, mask)
    assert not any(mask[y][x] for y in (2, 3) for x in range(1, 19))  # rows below the header
    assert all(mask[1][x] for x in range(20))  # the column-header row is compared


# ---------- capture plumbing ----------

def test_missing_candidate_is_a_clear_error(tmp_path: Path):
    with pytest.raises(f.CaptureError, match="just build"):
        f.prepare("bin/does-not-exist -c {conf}", None, tmp_path)


def test_each_side_gets_its_own_config_copy(tmp_path: Path):
    conf = tmp_path / "btop.conf"
    conf.write_text("x = 1\n")
    side = tmp_path / "ref"
    side.mkdir()
    cmd = f.prepare("/bin/echo -c {conf}", conf, side)
    assert str((side / "btop.conf").resolve()) in cmd and (side / "btop.conf").read_text() == "x = 1\n"


def test_set_keeps_quoting_and_refuses_unknown_keys():
    conf = 'color_theme = "Default"\ntruecolor = true\n'
    out = f.apply_sets(conf, ["color_theme=nord", "truecolor=false"])
    assert out == 'color_theme = "nord"\ntruecolor = false\n'
    with pytest.raises(f.CaptureError, match="no such key"):
        f.apply_sets(conf, ["colour_theme=nord"])


def test_borders_mode_compares_only_the_outline():
    got = screen([BODY[0].replace("Total:", "Totol:"), *BODY[1:]], title="¹cpX")
    _, bad, _ = f.diff(grid(screen(BODY)), grid(got), f.build_mask([grid(screen(BODY))], [grid(got)], "borders"))
    assert [(m.x, m.y) for m in bad] == [(6, 0)]  # the title letter, not the body typo


def test_exact_mode_compares_every_cell():
    mask = f.build_mask([grid(screen(BODY))], [grid(screen(BODY))], "exact")
    assert all(all(row) for row in mask)


def test_exact_mode_compares_every_shot_once_the_reference_is_drawn(tmp_path: Path, monkeypatch):
    late, done = screen(BODY).replace("cpu", "   "), screen(BODY)
    for side in ("ref", "got"):
        (tmp_path / side).mkdir()
        (tmp_path / side / "meta.json").write_text('{"width": 20, "height": 5}')
    def main(ref: list[str], got: list[str]) -> int:
        for side, shots in (("ref", ref), ("got", got)):
            for n, text in enumerate(shots):
                (tmp_path / side / f"shot{n:02}.ans").write_text(text)
        monkeypatch.setattr("sys.argv", ["fidelity.py", "diff", str(tmp_path / "ref"), str(tmp_path / "got"), "--exact"])
        return f.main()
    assert main([done, done, done], [done, done, done]) == 0
    assert main([late, done, done], [late, done, done]) == 0  # the reference was not drawn yet
    for wrong in ([late, done, done], [done, late, done], [done, done, late]):  # also one that repairs itself
        assert main([done, done, done], wrong) == 1
    assert main([late, done, done], [done, late, done]) == 1
    assert main([done, done, late], [done, done, late]) == 3  # nothing stands still


def test_waits_until_a_key_is_read():
    master, slave = os.openpty()
    tty.setraw(slave)
    try:
        assert f.wait_read(os.ttyname(slave))
        os.write(master, b"F")
        assert not f.wait_read(os.ttyname(slave), limit=0.1)
        assert os.read(slave, 9) == b"F"
        assert f.wait_read(os.ttyname(slave), limit=0.1)
    finally:
        os.close(master)
        os.close(slave)


def test_a_program_that_ends_at_a_key_is_named_with_its_last_lines(tmp_path: Path, monkeypatch):
    answers = {"capture-pane": "Runner thread stalled\n", "display-message": "1 7 0 1\n"}

    class Pane:
        def __init__(self, session: str) -> None:
            pass

        def __call__(self, *args: str) -> str:
            return str(tmp_path / "no-such-terminal") if "#{pane_tty}" in args else answers.get(args[0], "")

        def close(self) -> None:
            pass

    monkeypatch.setattr(f, "Control", Pane)
    monkeypatch.setattr(f, "tmux", lambda *a, **k: f.subprocess.CompletedProcess(a, 0, "", ""))
    monkeypatch.setattr(f.time, "sleep", lambda s: None)
    with pytest.raises(f.CaptureError, match="(?s)/bin/sh.*status 7 at the key 'F'.*Runner thread stalled"):
        f.capture("/bin/sh", 20, 5, tmp_path / "ref", 1, 0, None, {}, ["F"])


def test_borders_without_boxes_falls_back_to_exact():
    too_small = grid("Terminal size too small:")
    assert f.effective_mode("borders", too_small) == "exact"
    assert f.effective_mode("live", too_small) == "live"
    assert f.effective_mode("borders", grid(screen(BODY))) == "borders"


def test_comparing_nothing_is_a_failure(tmp_path: Path, monkeypatch):
    for side in ("ref", "got"):
        (tmp_path / side).mkdir()
        (tmp_path / side / "shot00.ans").write_text(screen(BODY))
        (tmp_path / side / "meta.json").write_text('{"width": 20, "height": 5}')
    everything = tmp_path / "mask"
    everything.write_text("0 0 20 5\n")
    argv = ["fidelity.py", "diff", str(tmp_path / "ref"), str(tmp_path / "got")]
    monkeypatch.setattr("sys.argv", argv)
    assert f.main() == 0
    monkeypatch.setattr("sys.argv", [*argv, "--mask", str(everything)])
    assert f.main() == 1


def test_unit_joined_to_its_number_by_a_line_is_drift():
    ref = screen(["Free:────1.67─GiB ", *BODY[1:]])
    got = screen(["Free:─────418─MiB ", *BODY[1:]])
    a, b = grid(ref), grid(got)
    unit = f.Mismatch(15, 1, a[1][15], b[1][15])
    assert (unit.ref.ch, unit.got.ch) == ("G", "M") and f.numeric(a, b, unit)


def test_box_keeps_only_the_named_box():
    g = grid(screen(BODY))
    mask = f.build_mask([g], [g])
    f.keep_box(mask, g, "cpu")
    assert sum(map(sum, mask)) == 100  # the one box fills this screen
    with pytest.raises(f.CaptureError, match="no such box"):
        f.keep_box(mask, g, "net")


def test_a_title_on_the_bottom_border_names_the_box():
    rows = screen(BODY).split("\n")
    rows[0] = f"{FRAME}╭──────────────────╮{RESET}"
    rows[-1] = f"{FRAME}╰─┘{RESET}¹cpu{FRAME}└───────────╯{RESET}"
    g = grid("\n".join(rows))
    assert [f.box_names(g, b) for b in f.find_boxes(g)] == [["cpu"]]


# ---------- missing words ----------

EVERYWHERE = [[True] * 20 for _ in range(5)]


def words(refs: list[str], gots: list[str]):
    return f.missing_words([grid(t) for t in refs], [grid(t) for t in gots], EVERYWHERE)


def test_a_number_that_is_not_drawn_is_a_failure_not_drift():
    got = screen(["Total:         x  ", *BODY[1:]])
    _, bad, drift = compare(screen(BODY), got)
    assert [m.ref.ch for m in bad] == ["5", "0", "%"] and drift == []


def speed(text: str, below: str = BODY[1]) -> str:
    return screen([f"{text:17}", below, BODY[2]])


def label(text: str) -> str:
    return "\n".join([*screen(BODY).split("\n")[:4], f"{FRAME}╰{text.rjust(18, '─')}╯{RESET}"])


def test_a_label_whose_number_has_more_digits_is_drift():
    for a, b in (("┐0 MHz┌", "┐338 MHz┌"), ("┘9%└─", "┘100%└─")):
        for ref, got in ((a, b), (b, a)):
            _, bad, drift = compare(label(ref), label(got))
            assert bad == [] and drift


def test_any_other_change_of_a_label_is_a_failure():
    ref = "┐338 MHz┌"
    for got in ("┐ MHz┌", "0 MHz┌", "┌0 MHz┌", "┐0 MHz┌─", "┐x0 MHz┌", "x─┐0 MHz┌", ""):
        assert compare(label(ref), label(got))[1], got
        assert compare(label(got), label(ref))[1], got


def test_a_speed_that_btop_cuts_is_not_a_missing_word():
    whole = [speed("  999 Byte/s"), speed("   52 Byte/s")]
    for number in (1000, 1019, 1023):
        cut = [speed(f" {number} Byte/")] * 2
        assert words(cut, whole) == words(whole, cut) == words(cut, cut) == []


def test_any_other_cut_unit_is_a_missing_word():
    whole = [speed("  999 Byte/s")] * 2
    for wrong in ("  999 Byte/", " 1024 Byte/", " 1030 Byte/", "11019 Byte/", " 1019  Byte/", " 1019 Byte", " 1019 Byt", "Byte/", " 1019"):
        got = [speed(wrong)] * 2
        assert ("got", "Byte/s") in [w[2:4] for w in words(whole, got)], wrong
        assert ("ref", "Byte/s") in [w[2:4] for w in words(got, whole)], wrong


def test_a_cut_speed_hides_no_other_missing_word():
    cut, blank = speed(" 1019 Byte/"), speed(" 1019 Byte/", " " * 17)
    assert [w[2:4] for w in words([cut, cut], [blank, blank])] == [("got", "C1"), ("got", "12.0"), ("got", "GiB")]


def test_a_changing_number_that_is_not_drawn_is_missing():
    a, b = screen(BODY), screen(["Total:     61% x  ", *BODY[1:]])
    got = screen(["Total:         x  ", *BODY[1:]])
    assert words([a, b], [got, got]) == [(12, 1, "got", "50%", "")]
    assert words([got, got], [a, b]) == [(12, 1, "ref", "50%", "")]


@pytest.mark.parametrize("half", ["  °C", "45  ", " 5 C", "45° "])
def test_half_a_field_is_missing(half):
    a, b = (screen([f"Temp:    {t}     ", *BODY[1:]]) for t in ("45°C", "46°C"))
    got = screen([f"Temp:    {half}     ", *BODY[1:]])
    assert ("got", "45°C") in [w[2:4] for w in words([a, b], [got, got])]


def test_a_word_that_flickers_on_one_side_is_missing():
    a, gone = screen(BODY), screen(["Total:         x  ", *BODY[1:]])
    assert words([a, a], [a, gone]) == [(12, 1, "got", "50%", "")]
    assert words([a, gone], [gone, a]) == []  # btop itself does not always show it


@pytest.mark.parametrize("value", ["100%", "  9%", "9%  "])
def test_a_value_that_changes_width_is_not_missing(value):
    a, b = screen(BODY), screen([f"Total:    {value} x  ", *BODY[1:]])
    assert words([a, a], [b, b]) == []


def test_units_differ_but_the_shape_is_the_same():
    a, b = screen(BODY), screen([BODY[0], "C1    418 MiB     ", BODY[2]])
    assert words([a, a], [b, b]) == []


def test_graph_symbols_beside_a_word_are_not_part_of_it():
    a, b = (screen([f"CPU {g}50%         "[:18], *BODY[1:]]) for g in ("⣀⣶", "■ "))
    assert words([a, a], [b, b]) == []


def test_disk_activity_may_come_and_go_but_not_be_absent():
    busy, idle = (screen([f"root {t} 1.81 TiB"[:18].ljust(18), *BODY[1:]]) for t in ("▲56K", "    "))
    assert words([busy, busy], [busy, idle]) == []
    assert [w[2:4] for w in words([busy, busy], [idle, idle])] == [("got", "▲56K")]


def test_a_label_and_a_value_that_touch_are_two_words():
    a = screen(["C16 99%           ", *BODY[1:]])
    b = screen([f"C16{ESC}38;2;200;80;80m100{RESET}%           ", *BODY[1:]])
    assert words([a, a], [b, b]) == [] and words([b, b], [a, a]) == []


def test_borders_mode_finds_a_changing_title_that_is_not_drawn(tmp_path: Path, monkeypatch):
    shots = {"ref": ["1000ms", "2000ms"], "got": ["", ""]}
    for side, titles in shots.items():
        (tmp_path / side).mkdir()
        (tmp_path / side / "meta.json").write_text('{"width": 20, "height": 5}')
        for n, title in enumerate(titles):
            (tmp_path / side / f"shot0{n}.ans").write_text(screen(BODY, title=title or "──────"))
    monkeypatch.setattr("sys.argv", ["f", "diff", str(tmp_path / "ref"), str(tmp_path / "got"), "--borders"])
    assert f.main() == 1


def test_mask_line_skips_one_line_and_needs_it_to_be_there():
    g = grid(screen(BODY))
    mask = f.build_mask([g], [g])
    assert f.mask_line(mask, g, "C1") == [2]
    assert mask[2] == [True] + [False] * 18 + [True] and sum(map(sum, mask)) == 100 - 18
    with pytest.raises(f.CaptureError, match="no line"):
        f.mask_line(mask, g, "GPU")


def test_mask_under_skips_the_area_below_a_label_up_to_the_frame():
    g = grid(screen(["──cpu▲▼──gpu──│ a ", "  graph       │ b ", "              │ c "]))
    mask = f.build_mask([g], [g])
    assert f.mask_under(mask, g, "gpu") == [2, 3]
    assert mask[2] == [True] + [False] * 14 + [True] * 5 and sum(map(sum, mask)) == 100 - 28
    with pytest.raises(f.CaptureError, match="no such label"):
        f.mask_under(mask, g, "net")


def test_a_shot_waits_until_the_frame_is_whole():
    shots = iter(["Free: 2.77", "Free:", "Free: 2.61", "Free: 2.61", "later"])
    assert f.settled(lambda: next(shots), pause=0, equal=2) == "Free: 2.61"
    # a half-drawn frame may stand for a few shots
    shots = iter(["Free:"] * 4 + ["Free: 2.61"] * 5 + ["later"])
    assert f.settled(lambda: next(shots), pause=0) == "Free: 2.61"
    # a value that never comes is still missing, and a screen that never rests is shot all the same
    assert f.settled(lambda: "Free:", pause=0) == "Free:"
    busy = iter(range(99))
    assert f.settled(lambda: str(next(busy)), pause=0, tries=5) == "5"


@pytest.mark.parametrize("outcomes, command, code, runs", [
    ([f.Unsettled("moving"), 0], "run", 0, 2),
    ([f.Unsettled("moving"), 1], "run", 1, 2),
    ([f.Unsettled("moving")] * 3, "run", 3, 3),
    ([1, 0], "run", 1, 1),
    ([f.CaptureError("ended"), 0], "run", 3, 1),
    ([f.Unsettled("moving"), 0], "diff", 3, 1),
], ids=["settles", "then-differs", "never", "a-difference-is-final", "a-crash-is-final", "diff-has-one-try"])
def test_only_a_moving_reference_is_shot_again(monkeypatch, outcomes, command, code, runs):
    left = list(outcomes)

    def once():
        result = left.pop(0)
        if isinstance(result, Exception):
            raise result
        return result

    monkeypatch.setattr(f, "_main", once)
    monkeypatch.setattr(f.sys, "argv", ["fidelity.py", command])
    assert f.main() == code
    assert len(outcomes) - len(left) == runs


# ---------- pauses ----------

def test_a_key_is_answered_when_the_screen_has_changed_and_stands_still():
    shots = iter(["menu", "menu", "me", "menu 2", "menu 2", "menu 2"])
    assert f.answered(lambda: next(shots), "menu", pause=0)
    assert next(shots, None) is None, "it waits for three equal shots, not for the half-drawn one"


def test_a_key_that_shows_nothing_gets_the_whole_pause():
    assert not f.answered(lambda: "menu", "menu", limit=0.05, pause=0.001)


@pytest.mark.parametrize(("conf", "exact", "interval"), [
    ("update_ms = 2000", False, 1.1),       # the mask needs shots that far apart
    ("update_ms = 2000", True, 0.55),       # 5 shots over 2.2 s: one update is among them
    ("update_ms = 100", True, 0.2),
    ("update_ms = 8000", True, 1.1),        # never longer than without --exact
    ("update_ms = 86400000", True, 0.2),    # no update comes
    ("", True, 1.1),
])
def test_exact_shots_span_one_update(conf, exact, interval):
    assert f.shot_interval(conf, exact, 5) == pytest.approx(interval)


@pytest.mark.skipif(not shutil.which("tmux"), reason="needs tmux")
@pytest.mark.parametrize("signum", [signal.SIGTERM, signal.SIGHUP, signal.SIGKILL])
def test_nothing_runs_on_after_a_signal(signum, tmp_path):
    """However the script ends, the program that it shoots ends too"""
    program = f"sh -c 'echo $$ >{tmp_path}/pid; echo hello 12; exec sleep 60'"
    script = subprocess.Popen([sys.executable, f.__file__, "capture", str(tmp_path / "out"), program, "--shots", "50"],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def soon(what) -> bool:
        end = time.monotonic() + 15
        while not what() and time.monotonic() < end:
            time.sleep(0.05)
        return what()

    def runs() -> bool:
        return subprocess.run(["ps", "-p", pid], capture_output=True).returncode == 0

    assert soon(lambda: any((tmp_path / "out").glob("shot*.ans")))
    pid = (tmp_path / "pid").read_text().strip()
    assert runs()
    script.send_signal(signum)
    script.wait(10)
    gone = soon(lambda: not runs())
    subprocess.run(["tmux", "-L", f"rtopfid-{script.pid}-out", "kill-server"], capture_output=True)
    assert gone
