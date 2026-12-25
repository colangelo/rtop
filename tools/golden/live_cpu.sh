#!/usr/bin/env bash
# Run btop's own cpu collector and rtop's side by side on this Mac and compare: live_cpu.sh BTOP_SRC RTOP_TEST_BINARY
# Facts must be equal; temperatures within 3 degrees, load averages within 0.5 (the M2 spec), percentages within 15 points.
set -euo pipefail
btop=${1:?usage: live_cpu.sh BTOP_SRC RTOP_TEST_BINARY}; tests=${2:?the binary cargo test builds}
here=$(cd "$(dirname "$0")" && pwd); tmp=$(mktemp -d); pids=()
for src in "$btop"/src/{btop_tools,btop_shared,osx/btop_collect,osx/sensors,osx/smc}.cpp "$here/live_probe.cpp"; do
  clang++ -std=c++23 -O1 -DFMT_HEADER_ONLY -DGPU_SUPPORT "-I$btop/src" "-I$btop/include" -c "$src" -o "$tmp/$(basename "$src" .cpp).o" & pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done
clang++ -Wl,-dead_strip "$tmp"/*.o -framework IOKit -framework CoreFoundation -lIOReport -o "$tmp/live"
"$tmp/live" > "$tmp/btop.txt" & a=$!
"$tests" --ignored --exact --nocapture collect::macos::tests::live > "$tmp/rtop.txt" & b=$!
wait $a; wait $b
python3 -I - "$tmp/btop.txt" "$tmp/rtop.txt" <<'PY'
import re, sys
def read(path):
    rows = re.findall(r"LIVE (\w+) ?(.*)", open(path).read())
    return dict(rows)
btop, rtop = map(read, sys.argv[1:])
tolerance = {"load": 0.5, "temp": 3, "total": 15, "core": 25}
failed = not btop or btop.keys() != rtop.keys()
for name in btop:
    a, b = btop[name], rtop.get(name, "missing")
    if name == "load":
        # The kernel changes it every 5 s, at once. Both sides note it at every update of the same 4 s, so they share a
        # reading; comparing only the last ones fails when the change falls between the two.
        x, y = ([[float(v) for v in t.split()] for t in side.split(";") if t] for side in (a, b))
        worst = min((max(abs(p - q) for p, q in zip(s, t, strict=True)) for s in x for t in y), default=999)
        ok, note = worst <= tolerance[name], f"(largest difference {worst:g}, allowed {tolerance[name]})"
    elif name in tolerance:
        x, y = ([float(v) for v in re.split("[ ,]", t)] for t in (a, b))
        # the first percentage covers the time since boot, the same for both
        worst = max(abs(p - q) for p, q in zip(x, y)) if len(x) == len(y) else 999
        ok, note = worst <= tolerance[name], f"(largest difference {worst:g}, allowed {tolerance[name]})"
    else:
        ok, note = a == b, ""
    failed |= not ok
    print(f"{'ok  ' if ok else 'FAIL'} {name:8} btop {a}\n     {'':8} rtop {b} {note}")
sys.exit(failed)
PY
