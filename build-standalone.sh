#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
result=$(./self-build.sh //:forge-standalone "$@")
mkdir -p dist
tmp=$(mktemp dist/.forge.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
install -m 755 "$result/forge-standalone" "$tmp"
headers=$(readelf -lW "$tmp")
if grep -q INTERP <<<"$headers"; then
    echo "Expected a statically linked executable" >&2
    exit 1
fi
"$tmp" --help >/dev/null
mv -f "$tmp" dist/forge
sha256sum dist/forge
