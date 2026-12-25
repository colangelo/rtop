#!/usr/bin/env bash
# Record tests/golden/config/*.out from btop itself: the file btop 1.4.8 writes back for each *.in, and its
# --default-config. Run on macOS; BTOP overrides the binary.  (rtop, Apache-2.0)
set -euo pipefail
cd "$(dirname "$0")/../.."
btop=${BTOP:-/opt/homebrew/bin/btop}; dir=tests/golden/config
"$btop" --default-config >"$dir/default-config.txt"
for in in "$dir"/*.in; do
  out=${in%.in}.out
  cp "$in" "$out"
  tools/golden/config_run.sh "$btop" "$PWD/$out"
  ! cmp -s "$in" "$out" || { echo "$btop did not rewrite $in"; exit 1; }
  echo "recorded $out"
done
