#!/usr/bin/env bash
# Build the host with the toolchain provisioned by setup.sh.
set -euo pipefail
cd "$(dirname "$0")"
tools=$(realpath ../scratch)
export PATH="$tools/rust/bin:$PATH" CARGO_HOME="$tools/cargo"
export CARGO_TARGET_DIR="$PWD/host/target"
cargo build --locked --release --manifest-path host/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}"
tmp=$(mktemp "$PWD/.forge-host.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
install -m 755 "$CARGO_TARGET_DIR/release/forge-host" "$tmp"
mv -f "$tmp" forge-host
