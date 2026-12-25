#!/usr/bin/env bash
# Run btop's own mem and net collectors and rtop's side by side on this Mac and compare (the M4 spec, row 3):
#   live_memnet.sh BTOP_SRC RTOP_TEST_BINARY      build btop's probe here, then run both
#   live_memnet.sh --build BTOP_SRC OUT           only build the probe, as OUT (to run it on another Mac)
#   live_memnet.sh --run PROBE RTOP_TEST_BINARY   run a probe built before
# Equal: total memory, swap, the disk list and order, disk_ios, the interface and its IPs. Within 1 %: used memory and
# each disk's used bytes. Within one update (the bytes the busier side counted in its last one, at least 1 KiB): the
# download and upload totals.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
build() { # BTOP_SRC OUT
  local btop=$1 tmp; tmp=$(mktemp -d); local pids=()
  for src in "$btop"/src/{btop_tools,btop_shared,osx/btop_collect,osx/sensors,osx/smc}.cpp "$here/live_memnet_probe.cpp"; do
    clang++ -std=c++23 -O1 -DFMT_HEADER_ONLY -DGPU_SUPPORT "-I$btop/src" "-I$btop/include" -c "$src" -o "$tmp/$(basename "$src" .cpp).o" & pids+=($!)
  done
  for pid in "${pids[@]}"; do wait "$pid"; done
  clang++ -Wl,-dead_strip "$tmp"/*.o -framework IOKit -framework CoreFoundation -lIOReport -o "$2"
}
case ${1:-} in
  --build) build "$2" "$3"; exit ;;
  --run) probe=$2; tests=$3 ;;
  *) tests=${2:?usage: live_memnet.sh BTOP_SRC RTOP_TEST_BINARY}; probe=$(mktemp -d)/live; build "$1" "$probe" ;;
esac
tmp=$(mktemp -d)
# Each side reads at its own moment, and on a busy Mac gigabytes come and go in between: 3 tries, and in one of them every
# value must agree. A side that counts something else is wrong in all three
compare() {
"$here/capped.sh" 2048 60 "$probe" 2 > "$tmp/btop.txt" & a=$!
RTOP_LIVE_SECONDS=2 "$here/capped.sh" 2048 60 "$tests" --ignored --exact --nocapture collect::mem::tests::live > "$tmp/rtop.txt" & b=$!
local ran=0; wait $a || ran=1; wait $b || ran=1; [ $ran = 0 ] || { echo "FAIL a side ended with an error"; return 1; }
python3 -I - "$tmp/btop.txt" "$tmp/rtop.txt" <<'PY'
import re, sys
def read(path):
    return dict(re.findall(r"LIVE (\w+) ?(.*)", open(path).read()))
btop, rtop = map(read, sys.argv[1:])
failed = not btop or btop.keys() != rtop.keys()
def within(a, b, share):
    x, y = ([int(v) for v in s.split()] for s in (a, b))
    worst = max((abs(p - q) / max(p, q, 1) for p, q in zip(x, y)), default=0) if len(x) == len(y) else 9
    return worst <= share, f"(largest difference {worst * 100:.3f} %, allowed {share * 100:g} %)"
for name in btop:
    a, b = btop[name], rtop.get(name, "missing")
    if name in ("used", "disk_used"):
        ok, note = within(a, b, 0.01)
    elif name == "totals":
        (bd, bu, *_), (rd, ru, *_) = ([int(v) for v in s.split()] for s in (btop["speeds"], rtop["speeds"]))
        seconds = int(btop["speeds"].split()[2])
        x, y = ([int(v) for v in s.split()] for s in (a, b))
        limits = [max(p, q) * seconds for p, q in ((bd, rd), (bu, ru))]
        limits = [max(v, 1024) for v in limits]
        diffs = [abs(p - q) for p, q in zip(x, y)]
        ok = all(d <= l for d, l in zip(diffs, limits))
        note = f"(differences {diffs[0]} and {diffs[1]} bytes, allowed {limits[0]} and {limits[1]}: one update)"
    elif name == "speeds":
        ok, note = True, "(not compared: the moments differ)"
    else:
        ok, note = a == b, ""
    failed |= not ok
    print(f"{'ok  ' if ok else 'FAIL'} {name:12} btop {a}\n     {'':12} rtop {b} {note}")
sys.exit(failed)
PY
}
for try in 1 2 3; do
  if compare >"$tmp/said.txt"; then [ $try = 1 ] || echo "at try $try:"; cat "$tmp/said.txt"; exit 0; fi
  echo "try $try:"; sed 's/^/  /' "$tmp/said.txt"
done
exit 1
