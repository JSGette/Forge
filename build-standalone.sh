#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
result=$(./self-build.sh //:forge "$@")
mkdir -p dist
tmp=$(mktemp dist/.forge.XXXXXXXX)
trap 'rm -f "$tmp"' EXIT
install -m 755 "$result/forge" "$tmp"
if [[ $(uname -s) == Darwin ]]; then
    otool -L "$tmp" | grep -q '/usr/lib/libSystem'
else
    headers=$(readelf -lW "$tmp")
    if grep -q INTERP <<<"$headers"; then
        echo "Expected a statically linked executable" >&2
        exit 1
    fi
fi
"$tmp" --help >/dev/null
mv -f "$tmp" dist/forge
if command -v sha256sum >/dev/null; then
    sha256sum dist/forge
else
    shasum -a 256 dist/forge
fi
