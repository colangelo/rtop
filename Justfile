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
