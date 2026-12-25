#!/usr/bin/env bash
# Run a command with a memory and a time cap: capped.sh MAX_MB SECONDS CMD [ARGS...]. Its stdout is the command's.
# macOS has no working `ulimit -v`, so this polls the command's RSS every 0.2 s and kills it (exit 137) above MAX_MB, or
# when it still runs after SECONDS. It prints the peak RSS on stderr. Every golden probe runs under it: on 2026-12-24 one
# grew to 305 GB (a btop Graph of negative height loops about 2^32 times). (rtop, Apache-2.0; original)
set -uo pipefail
max_mb=${1:?usage: capped.sh MAX_MB SECONDS CMD [ARGS...]}; seconds=${2:?usage: capped.sh MAX_MB SECONDS CMD [ARGS...]}
shift 2
name=${1##*/}
"$@" &
pid=$!
peak=0; start=$SECONDS; why=""
while kill -0 "$pid" 2>/dev/null; do
  rss=$(ps -o rss= -p "$pid" 2>/dev/null | tr -d ' ')
  rss=${rss:-0}
  [ "$rss" -gt "$peak" ] && peak=$rss
  [ "$rss" -gt $((max_mb * 1024)) ] && why="its RSS of $((rss / 1024)) MB passed $max_mb MB"
  [ $((SECONDS - start)) -ge "$seconds" ] && why="it still ran after $seconds s"
  if [ -n "$why" ]; then
    kill -9 "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
    echo "capped: killed $name: $why (peak RSS $((peak / 1024)) MB)" >&2
    exit 137
  fi
  sleep 0.2
done
wait "$pid"; rc=$?
echo "capped: $name exit $rc, peak RSS $((peak / 1024)) MB ($peak KB)" >&2
exit $rc
