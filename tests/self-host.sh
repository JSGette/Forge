#!/usr/bin/env bash
# Requires the Rust toolchain and crate sources provisioned by ./setup.sh --forge.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -r "$tmp"' EXIT
tools=$(realpath ../scratch)
mkdir -p "$tmp/tools/rust/bin"
ln -s "$tools/rust/lib" "$tmp/tools/rust/lib"
ln -s "$tools/rust/bin/rustc" "$tmp/tools/rust/bin/rustc"
ln -s "$tools/hermetic-llvm" "$tmp/tools/hermetic-llvm"
ln -s "$tools/cargo" "$tmp/tools/cargo"
# Cargo can read the lockfile. Attempts to delegate compilation must fail.
cat >"$tmp/tools/rust/bin/cargo" <<'SH'
#!/bin/sh
set -eu
[ "$1" = metadata ] || { echo "unexpected Cargo invocation $*" >&2; exit 1; }
exec "$METADATA_CARGO" "$@"
SH
chmod +x "$tmp/tools/rust/bin/cargo"
export METADATA_CARGO="$tools/rust/bin/cargo"
args=(build //:forge-dev --src "$PWD" --tools "$tmp/tools" --cache "$tmp/cache" --offline -j4)
first=$(./forge-host "${args[@]}" --dump "$tmp/graph.json")
python3 - "$tmp/graph.json" <<'PY'
import json, sys
g = json.load(open(sys.argv[1]))
assert g["root"] == "//:forge-dev"
assert g["bzlmod"]["mode"] == "rules_rs"
actions = g["actions"]
assert all(a["adapter"] == "rules_rs" for a in actions.values())
assert {"rust_library", "rust_proc_macro", "rust_binary"} <= {a["kind"] for a in actions.values()}
assert any(a["script"] for a in actions.values())
print(len(actions), "Rust actions")
PY
# Preserve the dependency cache but force a real root compilation with stage one.
mv "$(dirname "$first")" "$tmp/stage1"
stage1="$tmp/stage1/out/forge-dev"
second=$("$stage1" "${args[@]}" 2>"$tmp/rebuild") || { tail -30 "$tmp/rebuild"; exit 1; }
grep -q '^run //:forge-dev ' "$tmp/rebuild"
test "$(grep -c '^run ' "$tmp/rebuild")" = 1
cmp "$stage1" "$second/forge-dev"
third=$("$second/forge-dev" "${args[@]}" 2>"$tmp/hit")
test "$third" = "$second"
if grep -q '^run ' "$tmp/hit"; then exit 1; fi
sha256sum "$second/forge-dev"
echo 'Self-host and repeat checks passed'
