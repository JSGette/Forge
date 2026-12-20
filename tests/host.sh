#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tools=$(realpath ../scratch)
export PATH="$tools/rust/bin:$PATH" CARGO_HOME="$tools/cargo"
cargo test --release --locked --manifest-path host/Cargo.toml -j 4
