#!/usr/bin/env bash
# Run btop's own Proc::collect and rtop's side by side on this Mac and compare: live_proc.sh BTOP_SRC RTOP_TEST_BINARY
# Both read at the same whole seconds, 6 times, and print every process to a private temp folder; the output here holds
# counts, and at most 3 differing values of a check that fails. The limits stand beside what was measured on both Macs.
set -euo pipefail
btop=${1:?usage: live_proc.sh BTOP_SRC RTOP_TEST_BINARY}; tests=${2:?the binary cargo test builds}
here=$(cd "$(dirname "$0")" && pwd); tmp=$(mktemp -d); pids=()
trap ': >"$tmp/btop.txt"; : >"$tmp/rtop.txt"; : >"$tmp/titles.txt"' EXIT  # command lines are private
for src in "$btop"/src/{btop_tools,btop_shared,osx/btop_collect,osx/sensors,osx/smc}.cpp "$here/live_proc_probe.cpp"; do
  clang++ -std=c++23 -O1 -DFMT_HEADER_ONLY -DGPU_SUPPORT "-I$btop/src" "-I$btop/include" -c "$src" -o "$tmp/$(basename "$src" .cpp).o" & pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done
clang++ -Wl,-dead_strip "$tmp"/*.o -framework IOKit -framework CoreFoundation -lIOReport -o "$tmp/live"
differ=0
for try in {1..6}; do
  export LIVE_START=$(($(date +%s) + 3))
  "$here/capped.sh" 2048 60 "$tmp/live" > "$tmp/btop.txt" & a=$!
  "$here/capped.sh" 2048 60 "$tests" --ignored --exact --nocapture collect::macos_proc::tests::live > "$tmp/rtop.txt" & b=$!
  wait $a; wait $b
  rc=0; python3 -I - "$tmp/btop.txt" "$tmp/rtop.txt" "$tmp/titles.txt" <<'PY' || rc=$?
import sys
FIELDS = "ppid nice state threads memory cpu cpu_c user name cmd".split()
def read(path):
    at, updates, me = {}, {}, None
    for line in open(path):
        word = line.split()
        if word[:2] == ["LIVE", "self"]:
            me = int(word[2])
        elif word[:2] == ["LIVE", "at"]:
            n, *at[n] = map(int, word[2:])
            updates[n] = {}
        elif word[:2] == ["LIVE", "proc"]:
            n, pid, started, *numbers = word[2:-3]
            texts = [bytes.fromhex(t[1:]).decode(errors="replace") for t in word[-3:]]
            # a reused pid is another process: its start time tells
            updates[int(n)][int(pid), int(started)] = dict(zip(FIELDS, [float(v) for v in numbers] + texts))
    return at, updates, me
(at, btop, me), (at2, rtop, me2) = map(read, sys.argv[1:3])
if not len(btop) == len(rtop) == 6:
    sys.exit("FAIL updates: 6 expected on both sides")

# An update counts when both read within 0.1 s: measured 0.01 to 0.05 s, but seconds when a busy Mac stops one of them
span = {n: (max(at[n][1], at2[n][1]) - min(at[n][0], at2[n][0])) / 1e6 for n in at}
near = [n for n in at if span[n] <= 0.1]
pairs = [n for n in near if n - 1 in near]  # cpu usage covers the time since the update before
if len(near) < 4 or len(pairs) < 3:
    print("     too busy: only", len(near), "of 6 updates were read together")
    sys.exit(3)

def check(name, ok, note, bad=(), moment=False):
    """moment: a value of this very moment, which two programs on a busy Mac read at two moments"""
    global failed, moved
    if moment:
        moved |= not ok
    else:
        failed |= not ok
    print(f"{'ok  ' if ok else 'FAIL'} {name:9} {note}")
    for line in [] if ok else list(bad)[:3]:
        print("     ", line)
failed = moved = False

def through(updates):
    return set.intersection(*map(set, updates.values()))
# Left out: the two programs, and processes that came or went. One under 2 s old at the start may still exec
old = {key for updates in (btop, rtop) for u in updates.values() for key in u if at[0][0] - key[1] >= 2e6} - {
    key for u in btop.values() for key in u if key[0] in (me, me2)}
alone = (through(btop) ^ through(rtop)) & old
both = sorted(through(btop) & through(rtop) & old)
out, out2 = (max(1 - len(both) / len(u) for u in updates.values()) for updates in (btop, rtop))
if out > 0.1:
    print(f"     too busy: {out:.1%} of an update came or went")
    sys.exit(3)
check("processes", len(both) >= 100 and out2 <= 0.1,
      f"{len(both)} compared, {max(out, out2):.1%} of an update left out as they came or went (measured to 7.4 %, allowed 10 %)")
# One that lives through the run on one side only would hide there. A late update can miss the last moments of a few
lost = [k for k in alone if all((k in btop[n]) != (k in rtop[n]) for n in near)]
check("lists", not lost, f"{len(lost)} seen by one side only", (f"pid {k[0]}" for k in lost))
worst = max(len(btop[n].keys() ^ rtop[n].keys()) / len(btop[n]) for n in near)
check("arrivals", worst <= 0.03, f"{worst:.2%} of an update on one side only (measured to 1.1 %, allowed 3 %)")

def cut(a, b):  # where two texts begin to differ
    at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    return repr(a[at:at + 20]), repr(b[at:at + 20])
for name in ("name", "cmd", "user", "ppid", "nice"):
    bad = [(k, *(cut if name in ("name", "cmd", "user") else lambda a, b: (a, b))(btop[n][k][name], rtop[n][k][name]))
           for k in both for n in near if btop[n][k][name] != rtop[n][k][name]]
    if name == "cmd" and bad:
        # A process may change its command line at any moment, as Postgres does for each query, and both programs keep the
        # first they see. A fault of ours shows the same difference again in the next try, so only that one counts
        now = {repr(b) for b in bad}
        try:
            before = set(open(sys.argv[3]).read().splitlines())
        except FileNotFoundError:
            before = None
        open(sys.argv[3], "w").write("\n".join(now))
        if before is None:
            print(f"     cmd: {len({b[0] for b in bad})} processes differ, once more to see whether they do it again")
            sys.exit(3)
        bad = [b for b in bad if repr(b) in before]
    check(name, not bad, f"{len({b[0] for b in bad})} processes differ",
          (f"pid {k[0]}: btop {a}, rtop {b}" for k, a, b in bad))

def no_data(updates, k):
    return tuple(updates[n][k]["threads"] == updates[n][k]["memory"] == 0 for n in near)
refused = sum(all(no_data(btop, k)) for k in both)
bad = [k for k in both if no_data(btop, k) != no_data(rtop, k)]
check("refused", not bad and 0 < refused < len(both), f"{refused} without data, {len(bad)} differ", (f"pid {k[0]}" for k in bad))

# These change by the millisecond, so a few differ in any one update (measured to 0.2 %), but not in all of them
# (measured: none ever)
for name, slack in ("state", 0), ("threads", 1), ("memory", 0.01):
    def gap(k, n):
        a, b = btop[n][k][name], rtop[n][k][name]
        return abs(a - b) / max(a, 1) if name == "memory" else abs(a - b)
    share = max(sum(gap(k, n) > 0 for k in both) for n in near) / len(both)
    bad = [k for k in both if min(gap(k, n) for n in near) > slack]
    check(name, not bad and share <= 0.01,
          f"{share:.2%} differ in one update (allowed 1 %), {len(bad)} by more than {slack:g} in all of them",
          (f"pid {k[0]}: btop {btop[near[-1]][k][name]:g}, rtop {rtop[near[-1]][k][name]:g}" for k in bad), moment=True)

# Percent of all cores
gap, k = max((abs(btop[n][k]["cpu"] - rtop[n][k]["cpu"]), k) for k in both for n in pairs)
check("cpu", gap <= 1, f"largest difference of a process {gap:.3f} points (measured to 0.2, allowed 1)", [f"pid {k[0]}"], moment=True)
sums = [[sum(u[n][k]["cpu"] for k in both) for u in (btop, rtop)] for n in pairs]
gap = max(abs(a - b) for a, b in sums)
check("cpu sum", gap <= 2 and all(a > 0 for a, _ in sums),
      f"{sums[-1][0]:.2f} and {sums[-1][1]:.2f}, largest difference {gap:.3f} points (measured to 0.31, allowed 2)", moment=True)
def lazy(k, n):
    a, b = btop[n][k]["cpu_c"], rtop[n][k]["cpu_c"]
    return abs(a - b) / max(a, 1)
gap, k = max((max(lazy(k, n) for n in near), k) for k in both)
check("cpu lazy", gap <= 0.02, f"largest difference {gap:.3%} (measured to 0.6 %, allowed 2 %)", [f"pid {k[0]}"], moment=True)
sys.exit(1 if failed else 5 if moved else 0)
PY
  case $rc in 3) ;; 5) differ=$((differ + 1)); [ $differ -lt 4 ] || exit 1 ;; *) exit $rc ;; esac
done
# Values that differ each time are a fault. Fewer than 4 of 6 times, and never a try that was good: nothing is known
echo "BUSY not comparable: the values differed $differ times, the others were too busy, see above"; exit 4
