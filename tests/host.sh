#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
result=$(./self-build.sh //:forge-tests)
exec "$result/forge-tests" "$@"
