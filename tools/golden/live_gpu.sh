#!/usr/bin/env bash
# Run btop's own Apple gpu collector and rtop's side by side on this Mac and compare: live_gpu.sh BTOP_SRC RTOP_TEST_BINARY
# Facts must be equal; memory used within 1 %, percentages within 15 points, power within 25 % or 0.5 W (the M3 spec).
set -euo pipefail
btop=${1:?usage: live_gpu.sh BTOP_SRC RTOP_TEST_BINARY}; tests=${2:?the binary cargo test builds}
here=$(cd "$(dirname "$0")" && pwd); tmp=$(mktemp -d); pids=()
for src in "$btop"/src/{btop_tools,btop_shared,osx/btop_collect,osx/sensors,osx/smc}.cpp "$here/live_gpu_probe.cpp"; do
  clang++ -std=c++23 -O1 -DFMT_HEADER_ONLY -DGPU_SUPPORT "-I$btop/src" "-I$btop/include" -c "$src" -o "$tmp/$(basename "$src" .cpp).o" & pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done
clang++ -Wl,-dead_strip "$tmp"/*.o -framework IOKit -framework CoreFoundation -lIOReport -o "$tmp/live"
# Values of the moment, which the two read at two moments on a busy Mac, are a fault when they differ 4 times in a row
for try in 1 2 3 4; do
"$tmp/live" > "$tmp/btop.txt" & a=$!
"$tests" --ignored --exact --nocapture collect::apple_gpu::tests::live > "$tmp/rtop.txt" & b=$!
wait $a; wait $b
rc=0; python3 -I - "$tmp/btop.txt" "$tmp/rtop.txt" <<'PY' || rc=$?
import re, sys
def read(path):
    return dict(re.findall(r"LIVE (\w+) ?(.*)", open(path).read()))
btop, rtop = map(read, sys.argv[1:])
failed, moved = not btop or btop.keys() != rtop.keys(), False
for name, a in btop.items():
    b = rtop.get(name, "missing")
    if name in ("memory_used", "totals", "milliwatts") and b != "missing":
        x, y = ([float(v) for v in t.split(",")] for t in (a, b))
        # The counters may stand still between the two samples taken at the start; then that side has no first percentage
        if name == "totals" and abs(len(x) - len(y)) == 1:
            x, y = (v[-min(len(x), len(y)):] for v in (x, y))
        allowed = {"memory_used": x[0] / 100, "totals": 15, "milliwatts": max(500, x[0] / 4)}[name]
        worst = max(abs(p - q) for p, q in zip(x, y)) if len(x) == len(y) else float("inf")
        ok, moment, note = worst <= allowed, len(x) == len(y), f"(largest difference {worst:g}, allowed {allowed:g})"
    elif name == "sizes" and b != "missing":
        (first_a, *rest_a), (first_b, *rest_b) = ([int(v) for v in t.split(",")] for t in (a, b))
        ok, moment, note = rest_a == rest_b and abs(first_a - first_b) <= 1, False, ""
    else:
        ok, moment, note = a == b, False, ""
    failed |= not ok and not moment
    moved |= not ok and moment
    print(f"{'ok  ' if ok else 'FAIL'} {name:12} btop {a}\n     {'':12} rtop {b} {note}")
sys.exit(1 if failed else 5 if moved else 0)
PY
[ $rc -eq 5 ] || exit $rc
done
exit 1
