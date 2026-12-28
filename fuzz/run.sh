#!/usr/bin/env bash
# All fuzz targets side by side, on Linux: run.sh SECONDS [TARGET...]. (rtop, Apache-2.0; original)
# Needs a nightly toolchain and cargo-fuzz; in a container, as rtop writes files and draws. What makes a target crash, hang for
# LIMIT seconds or take more than 1 GB lands in fuzz/artifacts/TARGET; `cargo +nightly fuzz run TARGET FILE` runs it again. What
# is there already is played first, and moves to fuzz/artifacts/fixed when it passes. The corpora grow in fuzz/corpus, or in
# $CORPUS. Exit 1: a finding. ALL=1 goes on after one, and lists the places where they were.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
seconds=${1:?usage: run.sh SECONDS [TARGET...]}; shift
targets=("$@"); [ $# -gt 0 ] || targets=(config theme keys filter proc cpu mem net)
corpus=${CORPUS:-fuzz/corpus}; found=fuzz/artifacts; log=fuzz/target/logs; mkdir -p "$log" "$corpus"
export RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-nightly} LC_ALL=C.UTF-8 RUSTFLAGS="--cfg rtop_gpu ${RUSTFLAGS:-}"
python3 fuzz/seeds.py "$corpus" || exit 1
cargo fuzz build >"$log/build.txt" 2>&1 || { grep -E '^error' -A12 "$log/build.txt" | head -150; tail -3 "$log/build.txt"; exit 1; }
tail -1 "$log/build.txt"
# the programs themselves: `cargo fuzz run` builds again each time, and the targets then wait for each other. ASan keeps freed
# memory for a while, which would count as rtop's
programs=fuzz/target/$(rustc -vV | sed -n 's/^host: //p')/release
export ASAN_OPTIONS=${ASAN_OPTIONS:-detect_odr_violation=0:quarantine_size_mb=32}
# what a target draws goes nowhere: 1 is the standard output. libFuzzer's own lines are on the other
limits=(-timeout="${LIMIT:-10}" -rss_limit_mb=1024 -close_fd_mask=1)
# The place and the words of each fault in a log, with how often it was there. After a panic comes libFuzzer's "deadly signal"
faults() { awk '/panicked at / { sub(/.*panicked at /, ""); at = $0; getline; print at " " $0 } /ERROR: / && !/deadly signal/ { sub(/.*ERROR: /, ""); print }' "$1" |
  sed -E 's/ on address 0x.*//; s/0x[0-9a-f]+/0x…/g; s/[0-9]+ (seconds|second)/some \1/' | cut -c1-230 | sort | uniq -c | sort -rn | head -40; }
fuzz() { # TARGET
  local t=$1 rc=0 old more=() text runs slowest cover; mkdir -p "$corpus/$t" "$found/$t" "$found/fixed"
  : >"$log/$t.again.txt"
  for old in "$found/$t"/*; do
    [ -f "$old" ] || continue
    if "$programs/$t" "${limits[@]}" "$old" >>"$log/$t.again.txt" 2>&1; then mv "$old" "$found/fixed/$t-${old##*/}"; else rc=1; fi
  done
  if [ $rc != 0 ] && [ -z "${ALL:-}" ]; then printf 'FAIL  %-20s still there from an earlier run:\n' "fuzz-$t"; faults "$log/$t.again.txt"; return 1; fi
  [ -z "${ALL:-}" ] || more=(-fork=1 -ignore_crashes=1 -ignore_timeouts=1 -ignore_ooms=1)
  "$programs/$t" "$corpus/$t" -artifact_prefix="$found/$t/" -max_total_time="$seconds" -max_len="${MAX_LEN:-16384}" -print_final_stats=1 "${limits[@]}" "${more[@]}" >"$log/$t.txt" 2>&1 || rc=$?
  text=$(faults "$log/$t.txt")
  runs=$(sed -n 's/^stat::number_of_executed_units: *//p' "$log/$t.txt" | tail -1); slowest=$(sed -n 's/^stat::slowest_unit_time_sec: *//p' "$log/$t.txt" | tail -1)
  [ -n "$runs" ] || runs=$(grep -oE '^#[0-9]+' "$log/$t.txt" | tail -1)
  cover=$(grep -oE 'cov: [0-9]+' "$log/$t.txt" | tail -1)
  if [ $rc = 0 ] && [ -z "$text" ]; then printf 'ok    %-20s %s runs, %s, slowest %s s\n' "fuzz-$t" "$runs" "$cover" "${slowest:-?}"; return; fi
  printf 'FAIL  %-20s %s runs, %s, rc %s\n' "fuzz-$t" "${runs:-no}" "$cover" $rc
  if [ -n "$text" ]; then echo "$text"; else tail -15 "$log/$t.txt" | tr -cd '\n -~' | grep . | cut -c1-200; fi
  ls "$found/$t" | sed 's/^/      /' | head -20
  return 1
}
pids=(); fail=0; said=$(mktemp -d)
for t in "${targets[@]}"; do fuzz "$t" >"$said/$t" & pids+=($!); done
for p in "${!pids[@]}"; do wait "${pids[$p]}" || fail=1; cat "$said/${targets[$p]}"; done
exit $fail
