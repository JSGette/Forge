#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
result=$(./self-build.sh //:forge "$@")
tmp=$(mktemp "$PWD/.forge-host.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
install -m 755 "$result/forge" "$tmp"
"$tmp" --help >/dev/null
mv -f "$tmp" forge-host
