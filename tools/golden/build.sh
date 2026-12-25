#!/usr/bin/env bash
# Rebuild tests/golden/{tools,graph,cpu,gpu,cpu_draw,memnet,memnet_draw,proc,proc_draw}.tsv and src/widechar_width.rs from a btop v1.4.8 checkout: build.sh BTOP_SRC
set -euo pipefail
btop=${1:?usage: build.sh BTOP_SRC}; here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
want=cf1da5900b1e9eaa1c20fd7148dd812b43340b8a
if git -C "$btop" rev-parse HEAD >/dev/null 2>&1; then
  have=$(git -C "$btop" rev-parse HEAD)
  [ "$have" = "$want" ] || { echo "btop checkout is at $have, want v1.4.8 ($want)" >&2; exit 1; }
  git -C "$btop" diff --quiet HEAD -- src include themes || { echo "btop checkout has local changes in src, include or themes" >&2; exit 1; }
else # a copy without git: the files of src and include must be v1.4.8's
  sum=$(cd "$btop" && find src include -type f | LC_ALL=C sort | xargs shasum | shasum | cut -d' ' -f1)
  [ "$sum" = 1f02172c8df4a526c8e21c10050c7c8fd1ebbdeb ] || { echo "btop copy in $btop is not v1.4.8 (sources hash to $sum)" >&2; exit 1; }
fi
cap="$here/capped.sh 2048 300"  # MB, seconds: each probe needs under 20 MB and a minute
tmp=$(mktemp -d); flags=(-std=c++23 -O1 -DFMT_HEADER_ONLY -DGPU_SUPPORT "-DBTOP_THEMES=\"$btop/themes\"" "-I$btop/src" "-I$btop/include")
pids=()
mapfile -t probes < <(find "$here" -name '*_probe.cpp' ! -name '*_linux_probe.cpp')  # linux.sh builds Linux's
for src in "$btop/src/btop_tools.cpp" "$btop/src/btop_draw.cpp" "$btop/src/btop_shared.cpp" \
  "$btop/src/btop_theme.cpp" "$btop/src/btop_config.cpp" "$btop/src/btop_input.cpp" "$btop/src/btop_menu.cpp" \
  "$btop/src/osx/btop_collect.cpp" "$btop/src/osx/sensors.cpp" "$btop/src/osx/smc.cpp" "${probes[@]}"; do
  clang++ "${flags[@]}" -c "$src" -o "$tmp/$(basename "$src" .cpp).o" & pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid"; done
clang++ -Wl,-dead_strip "$tmp/btop_tools.o" "$tmp/tools_probe.o" -o "$tmp/probe"
clang++ -Wl,-dead_strip "$tmp/btop_tools.o" "$tmp/btop_draw.o" "$tmp/graph_probe.o" -o "$tmp/graph"
clang++ -Wl,-dead_strip "$tmp/btop_tools.o" "$tmp/btop_shared.o" "$tmp/btop_collect.o" "$tmp/sensors.o" "$tmp/smc.o" \
  "$tmp/cpu_probe.o" -framework IOKit -framework CoreFoundation -lIOReport -o "$tmp/cpu"
clang++ -Wl,-dead_strip "$tmp/btop_tools.o" "$tmp/btop_shared.o" "$tmp/btop_collect.o" "$tmp/sensors.o" "$tmp/smc.o" \
  "$tmp/gpu_probe.o" -framework IOKit -framework CoreFoundation -o "$tmp/gpu"
clang++ -Wl,-dead_strip "$tmp/btop_tools.o" "$tmp/btop_shared.o" "$tmp/btop_collect.o" "$tmp/sensors.o" "$tmp/smc.o" \
  "$tmp/proc_probe.o" -framework IOKit -framework CoreFoundation -lIOReport -o "$tmp/proc"
clang++ -Wl,-dead_strip "$tmp"/btop_{tools,draw,theme,config}.o "$tmp/cpu_draw_probe.o" -o "$tmp/cpu_draw"
clang++ -Wl,-dead_strip "$tmp"/btop_{tools,shared,collect,input,draw,theme,config}.o "$tmp/sensors.o" "$tmp/smc.o" \
  "$tmp/memnet_probe.o" -framework IOKit -framework CoreFoundation -lIOReport -o "$tmp/memnet"
clang++ -Wl,-dead_strip "$tmp"/btop_{tools,draw,theme,config}.o "$tmp/memnet_draw_probe.o" -o "$tmp/memnet_draw"
clang++ -Wl,-dead_strip "$tmp"/btop_{tools,draw,theme,config,input,menu}.o "$tmp/proc_draw_probe.o" -o "$tmp/proc_draw"
# build.sh BTOP_SRC CASE STEP BOX: print that frame (BOX cpu, gpu0, gpu1, proc; mem or net prints both of that case)
if [ $# -gt 1 ]; then
  case ${4:-} in
    mem|net) $cap "$tmp/memnet_draw" "$2" "$3" ;;
    proc) $cap "$tmp/proc_draw" "$2" "$3" ;;
    *) $cap "$tmp/cpu_draw" "${@:2}" ;;
  esac; exit
fi
mkdir -p "$root/tests/golden"
$cap "$tmp/probe" > "$tmp/tools.tsv"; $cap "$tmp/probe" widths > "$tmp/widechar_width.rs"
for name in graph cpu gpu cpu_draw memnet memnet_draw proc proc_draw; do $cap "$tmp/$name" > "$tmp/$name.tsv"; done
mv "$tmp"/*.tsv "$root/tests/golden/"; mv "$tmp/widechar_width.rs" "$root/src/widechar_width.rs"
wc -l "$root/tests/golden/"*.tsv "$root/src/widechar_width.rs"
