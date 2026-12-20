#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
result=$(./self-build.sh //:forge-dev "$@")
tmp=$(mktemp "$PWD/.forge-host.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
install -m 755 "$result/forge-dev" "$tmp"
"$tmp" --help >/dev/null
mv -f "$tmp" forge-host
