# rtop: btop++ rebuilt in Rust

default:
    @just --list

# Format, lint, test
check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test

# Build the release binary into bin/
build:
    RTOP_COMMIT=$(git rev-parse --short HEAD 2>/dev/null || true) cargo build --release
    mkdir -p bin && cp target/release/rtop bin/rtop.new && mv -f bin/rtop.new bin/rtop

# Put bin/rtop into ~/.local/bin
install: build
    mkdir -p ~/.local/bin && cp bin/rtop ~/.local/bin/rtop.new && mv -f ~/.local/bin/rtop.new ~/.local/bin/rtop

# Compare rtop (bin/rtop) with btop 1.4.8 cell by cell at SIZE (needs tmux, uv and btop). ARGS: --borders, --exact, --set K=V, --show-mask
[positional-arguments]
fidelity SIZE="120x40" *ARGS:
    @size="$1"; shift; tools/fidelity/fidelity.py run "cap/fidelity-$size" --size "$size" --conf tools/fidelity/btop.conf --ref-cmd 'btop -c {conf}' --got-cmd 'bin/rtop -c {conf}' "$@"

# btop against btop: must give 0
[positional-arguments]
fidelity-self SIZE="120x40" *ARGS:
    @size="$1"; shift; tools/fidelity/fidelity.py run "cap/self-$size" --size "$size" --conf tools/fidelity/btop.conf --ref-cmd 'btop -c {conf}' --got-cmd 'btop -c {conf}' "$@"

# Five sizes, with btop's defaults and with the GPU box
fidelity-all:
    #!/usr/bin/env bash
    set -u; mkdir -p cap; fail=0
    for conf in btop ac; do for size in 80x24 120x40 160x50 125x49 158x57; do
      tools/fidelity/fidelity.py run "cap/all-$conf-$size" --size "$size" --conf "tools/fidelity/$conf.conf" \
        --ref-cmd 'btop -c {conf}' --got-cmd 'bin/rtop -c {conf}' >"cap/all-$conf-$size.out" 2>&1; rc=$?; [ $rc -eq 0 ] || fail=1
      printf '%-5s %-7s rc=%s  %s\n' "$conf" "$size" "$rc" "$(head -1 "cap/all-$conf-$size.out")"
    done; done; exit $fail

# Tests of the comparison itself
fidelity-test:
    uv run -q --with pytest python -B -m pytest -q -p no:cacheprovider tools/fidelity tools/perf

# CPU time and memory of rtop and btop, side by side (macOS)
perf UPDATE_MS="2000" SECONDS="60" SIZE="125x49":
    tools/perf/perf.py --conf tools/fidelity/ac.conf --size {{SIZE}} --update-ms {{UPDATE_MS}} --seconds {{SECONDS}}

# rtop and btop side by side for hours, and what grows (macOS)
soak *ARGS:
    tools/perf/soak.py {{ARGS}}

# Re-record btop's own outputs (tests/golden) from a btop v1.4.8 checkout (macOS)
golden-tools BTOP_SRC:
    tools/golden/build.sh {{BTOP_SRC}}
