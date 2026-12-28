#!/usr/bin/env python3
"""The inputs that the fuzz targets begin with, made from the test data and the themes of this repository: seeds.py CORPUS_DIR
(rtop, Apache-2.0; original). The formats are those of inputs.rs."""
import hashlib
import itertools
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = Path(sys.argv[1])
FILE, NAME, STEP = b"\x1c", b"\x1d", b"\x1e"


def seed(target, data):
    folder = OUT / target
    folder.mkdir(parents=True, exist_ok=True)
    (folder / hashlib.sha1(data).hexdigest()).write_bytes(data)


def machine(target, head, steps):
    """steps: of each, its files by their name"""
    seed(target, head + STEP.join(FILE.join(n.encode() + NAME + t for n, t in s.items()) for s in steps))


def golden(name):
    return (line.split("\t") for line in (ROOT / "tests/golden" / name).read_text().splitlines())


def config():
    texts = [p.read_bytes() for p in (ROOT / "tests/golden/config").iterdir()]
    texts += [p.read_bytes() for p in (ROOT / "tools/fidelity").glob("*.conf")]
    texts.append(b"""[cpu]\nshown = true\nupdate_ms = 500\n\n[presets.small]\nboxes = ["cpu", "proc"]\nmoved = ["cpu"]
graph_symbols = { cpu = "block" }\n""")
    for text, kind in itertools.product(texts, (0, 1, 2)):
        seed("config", bytes([kind]) + text)


def theme():
    for path in (ROOT / "themes").glob("*.theme"):
        seed("theme", path.read_bytes())
    seed("theme", b'theme[cpu_start]="#fff"\ntheme[cpu_mid]="1 2 3"\ntheme[cpu_end]=#30\ntheme[main_bg]=""\n')


def keys():
    esc = b"\x1b"
    sent = {
        "help": [b"h", b"\x1b[B", b"\x1b[6~", esc],
        "options": [b"o", b"\t", b"\x1b[B", b"\x1b[C", b"\n", b"2", b"\x1b[D", esc, esc],
        "options by typing": [b"o", b"3", b"\x1b[B", b"\n", b"1", b"0", b"\x7f", b"\n", esc],
        "filter": [b"f", b"!", b"(", b"a", b"|", b"b", b")", b"*", b"\n", b"\x1b[3~"],
        "list": [b"\x1b[B", b"\n", b"", b"j", b"k", b"\x1b[6~", b"\x1b[F", b"\x1b[H", b"F", b"u"],
        "tree": [b"e", b"\x1b[B", b"-", b" ", b"+", b"C", b"E", b"", b"r", b"c", b"\x1b[C", b"\x1b[D"],
        "signals": [b"\x1b[B", b"s", b"1", b"5", b"\n", b"t", b"\x1b[C", b"\n", b"k", b"y", b"N", b"-", b"5", b"\n"],
        "boxes": [b"1", b"2", b"3", b"4", b"5", b"p", b"P", b"1", b"2", b"3", b"4", b"5"],
        "small ones": [b"i", b"d", b"b", b"n", b"a", b"y", b"z", b"+", b"-", b"\x12", b"m", b"\x1b[B", b"\n"],
        "about": [b"v", b"", b"q"],
        "mouse": [b"\x1b[<%d;%d;%d%s" % m for m in ((0, 4, 1, b"M"), (0, 4, 1, b"m"), (32, 60, 20, b"M"), (64, 60, 20, b"M"),
                  (65, 60, 20, b"M"), (0, 60, 22, b"M"), (0, 60, 22, b"M"), (0, 99999999999, -1, b"M"))],
    }
    for readings, head in itertools.product(sent.values(), (b"\x00\x00\x00", b"\x28\x10\x12", b"\x78\x24\x05")):
        seed("keys", head + FILE.join(readings))
    # every place of a small window once
    for col in range(1, 80, 13):
        seed("keys", b"\x00\x00\x10" + FILE.join(b"\x1b[<0;%d;%dM" % (col, line) for line in range(1, 25)))


def filters():
    texts = [bytes.fromhex(t) for row in golden("proc_linux.tsv") if row[0] == "texts" for t in row[1].split(",")]
    patterns = [bytes.fromhex(row[1]) for row in golden("proc_linux.tsv") if row[0] == "regex"]
    for n, pattern in enumerate(patterns[::20]):
        seed("filter", pattern + FILE + texts[n % len(texts)])


def unescape(text):
    return re.sub(rb"\\([0-9a-f]{2})", lambda m: bytes([int(m[1], 16)]), text.encode())


def proc():
    for n, row in enumerate(row for row in golden("proc_linux.tsv") if row[0] == "collect"):
        files, steps = {}, []
        for step in row[4].split("|")[:3]:
            for change in step.split(";")[2:]:
                path, text = change.split("=", 1)
                path = unescape(path).decode()
                files.pop(path, None)
                if text[0] == "+":
                    files[path] = unescape(text[1:])[:2000]
            steps.append(dict(files))
        steps[-1][".filter"] = [b"", b"sleep", b"!(a|b)+"][n % 3]
        machine("proc", bytes([n * 37 % 256, n * 11 % 256]), steps)


def memnet():
    for row in itertools.chain(golden("memnet_linux.tsv")):
        if row[0] not in ("mem", "net"):
            continue
        steps = []
        for step in row[3].split("\u2016")[:3]:
            files = {}
            for item in step.split("\u00a6"):
                name, _, text = item.split("\u00bb", 2)
                text = text.replace("\\n", "\n").replace("\\t", "\t").replace("\\\\", "\\")
                if name == "?ifs":
                    parts = [e.split(">") for e in text.split(";") if e]
                    files[".ifs"] = "".join(f"{p[0]} {int(p[1]) >> 6 & 1} {p[2]} {p[3]}\n" for p in parts).encode()
                elif name[0] != "?":
                    files[name] = text.encode()
            steps.append(files)
        flags = sum(int(f == "1") << n for n, f in enumerate(row[1].split()))
        machine(row[0], bytes([flags & 0xFF | (0x50 if row[0] == "net" else 0)]), steps)


def cpu():
    core = "cpu{} {} 0 {} {} 5 0 0 0 7 0\n"
    policy = "sys/devices/system/cpu/cpufreq/policy{}/scaling_cur_freq"
    chip, thermal, battery = "sys/class/hwmon/hwmon0/", "sys/class/thermal/thermal_zone0/", "sys/class/power_supply/BAT0/"
    steps = []
    for n in range(1, 4):
        texts = {
            "proc/stat": "".join(core.format(c, 100 * n, 30 * n, 900 * n) for c in ["", 0, 1, 2, 3]) + "intr 1\n",
            "proc/cpuinfo": "".join(f"processor\t: {c}\nmodel name\t: Made Up CPU @ 3.70GHz\ncpu MHz\t\t: 2100.{c}\ncore id\t\t: {c % 2}\n\n"
                                    for c in range(4)),
            **{policy.format(c): f"{800000 * (c + n)}\n" for c in range(4)},
            chip + "name": "coretemp\n", chip + "temp1_label": "Package id 0\n", chip + "temp1_input": f"{40000 + n}\n",
            chip + "temp1_crit": "100000\n", chip + "temp2_label": "Core 0\n", chip + "temp2_input": "41000\n",
            chip + "temp3_label": "Core 1\n", chip + "temp3_input": "-1000\n",
            thermal + "type": "x86_pkg_temp\n", thermal + "temp": "45000\n", thermal + "trip_point_0_temp": "90000\n",
            thermal + "trip_point_0_type": "critical\n",
            battery + "type": "Battery\n", battery + "present": "1\n", battery + "status": "Discharging\n",
            battery + "capacity": "77\n", battery + "energy_now": "40000000\n", battery + "energy_full": "50000000\n",
            battery + "power_now": "9000000\n", battery + "voltage_now": "12000000\n",
            "sys/class/power_supply/AC/online": "0\n", "sys/class/power_supply/AC/type": "Mains\n",
            "sys/class/powercap/intel-rapl:0/energy_uj": f"{1000000 * n}\n",
            "sys/fs/cgroup/cpuset.cpus.effective": "0-2,3\n",
        }
        steps.append({name: text.encode() for name, text in texts.items()})
    machine("cpu", b"\x03", steps)
    for drop in (chip, thermal, battery, "sys/dev", "proc/cpuinfo", "sys/fs"):
        machine("cpu", b"\x07", [{n: t for n, t in s.items() if not n.startswith(drop)} for s in steps])
    charge = {battery + "charge_now": b"3000000\n", battery + "charge_full": b"5000000\n", battery + "current_now": b"900000\n"}
    machine("cpu", b"\x00", [{n: t for n, t in s.items() if "energy" not in n and "power_now" not in n} | charge for s in steps])


for make in (config, theme, keys, filters, proc, memnet, cpu):
    make()
print("seeds:", ", ".join(f"{t.name} {len(list(t.iterdir()))}" for t in sorted(OUT.iterdir())))
