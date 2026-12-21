#!/usr/bin/env bash
# Build one of the workspace's rules_rs targets. Print only its result directory.
set -euo pipefail
cd "$(dirname "$0")"
tools=$(cd ../scratch && pwd -P)
export PATH="$tools/rust/bin:$PATH" CARGO_HOME="$tools/cargo"
jobs=${FORGE_JOBS:-${CARGO_BUILD_JOBS:-4}}
seed=${FORGE_BOOTSTRAP:-"$PWD/forge-host"}
if [[ -z ${FORGE_BOOTSTRAP:-} ]] && {
    [[ ! -x $seed ]] || ! "$seed" --help 2>/dev/null | grep -q '//:forge-standalone'
}; then
    # Stage zero is the only Cargo compilation in the self-build path.
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/host/target}"
    cargo build --manifest-path host/Cargo.toml --release --locked -j "$jobs" >&2
    seed="$CARGO_TARGET_DIR/release/forge-host"
fi
target=${1:?expected a BUILD label}
shift
exec "$seed" build "$target" --src "$PWD" --tools "$tools" \
    --cache "${FORGE_SELF_CACHE:-$PWD/.self/cache}" -j "$jobs" "$@"
