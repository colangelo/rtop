#!/usr/bin/env bash
# Run PROG (btop or rtop) with -c CONF in a detached tmux pane, quit it with `q`, and leave CONF as it wrote it.
# config_run.sh PROG CONF [ARGS...]; exit 1 if it did not start or did not quit cleanly.  (rtop, Apache-2.0)
set -uo pipefail
prog=$1 conf=$2; shift 2
tmp=$(mktemp -d "${TMPDIR:-/tmp}/rtop-conf.XXXXXX"); sock=rtop-conf-$$-${tmp##*.}
trap 'tmux -L "$sock" kill-server 2>/dev/null; command -v trash >/dev/null && trash "$tmp"' EXIT
# XDG_CONFIG_HOME: neither program may touch the user's own config directory
cmd=$(printf '%q ' env "XDG_CONFIG_HOME=$tmp" TERM=xterm-256color COLORTERM=truecolor LC_ALL=en_US.UTF-8 TZ=UTC "$prog" -c "$conf" "$@")
tmux -L "$sock" -f /dev/null new-session -d -x 200 -y 60 "$cmd; echo \$? > $(printf %q "$tmp/rc")"
sleep 3
[ ! -e "$tmp/rc" ] || { echo "$prog exited by itself (rc $(cat "$tmp/rc"))"; exit 1; }
tmux -L "$sock" send-keys q
for _ in $(seq 50); do [ -s "$tmp/rc" ] && break; sleep 0.1; done
[ "$(cat "$tmp/rc" 2>/dev/null)" = 0 ] || { echo "$prog did not quit cleanly"; exit 1; }
