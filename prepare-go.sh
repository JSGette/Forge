#!/usr/bin/env bash
# Populate Forge's native Agent toolchain and the repositories reachable
# from the target. Normal builds already do this on demand.
set -euo pipefail
root=$(cd "$(dirname "$0")" && pwd)
if (( $# < 1 || $# > 2 )); then
    echo "Usage: ./prepare-go.sh AGENT_CHECKOUT [TOOLS_DIRECTORY]" >&2
    exit 2
fi
dump=$(mktemp)
trap 'rm "$dump"' EXIT
"$root/forge" build //cmd/agent:agent --src "$1" --tools "${2:-$root/../scratch}" \
    --cache "${FORGE_CACHE:-$root/.cache}" -j"${JOBS:-4}" --graph --dump "$dump" >/dev/null
python3 - "$dump" <<'PY'
import json
from pathlib import Path
import sys
print(Path(json.loads(Path(sys.argv[1]).read_text())["toolchains"]["executables"]["builder"]).parent.parent)
PY
