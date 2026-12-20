#!/usr/bin/env bash
# Build the one-file Linux Agent distribution from the provisioned Rust and Rattle tools.
set -euo pipefail
cd "$(dirname "$0")"
tools=$(realpath ../scratch)
export PATH="$tools/rust/bin:$PATH" CARGO_HOME="$tools/cargo"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/host/target}"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+crt-static"
export ZLIB_STATIC=1
"$tools/rtc/bin/rattlec" src/main.rt -o engine
cargo build --manifest-path host/Cargo.toml --release --locked --features standalone \
    --target x86_64-unknown-linux-gnu -j "${CARGO_BUILD_JOBS:-4}"
mkdir -p dist
tmp=$(mktemp dist/.forge.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
install -m 755 "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/forge-host" "$tmp"
strip "$tmp"
if readelf -lW "$tmp" | grep -q INTERP; then
    echo "Expected a statically linked executable" >&2
    exit 1
fi
mv "$tmp" dist/forge
sha256sum dist/forge
