#!/usr/bin/env bash
# Compare two Forge checkouts using identical source, target and tool roots.
set -euo pipefail
cd "$(dirname "$0")/.."
before=$(realpath "${1:?pass the previous Forge executable}")
after=$PWD/forge
tools=$(realpath ../scratch)
bench=${2:-$(mktemp -d "$tools/loader.XXXXXXXX")}
bench=$(realpath "$bench")
echo "Results in $bench"
measure=$PWD/benchmarks/measure.py
cmp "$(dirname "$before")/engine" "$PWD/engine"
cd "$bench"
sample() {
    local label=$1 path=$2 n=$3
    python3 "$measure" --period .01 "$label-$n" "$path" build //src:bazel \
        --graph --verify --cache "$bench/$label-cache" --tools "$tools" --src "$tools/bazel" \
        --dump "$bench/$label-graph.json"
}
for n in 1 2 3; do
    if [[ $n == 2 ]]; then
        sample after "$after" "$n"
        sample before "$before" "$n"
    else
        sample before "$before" "$n"
        sample after "$after" "$n"
    fi
    python3 - <<'PY'
import json
a,b=[json.dumps(json.load(open(k+'-graph.json')),sort_keys=True) for k in ('before','after')]
assert a==b, 'different normalized BUILD graphs'
PY
done
python3 - <<'PY'
import json,statistics
for label in ['before','after']:
    runs=[json.load(open(f'{label}-{i}.json')) for i in [1,2,3]]
    print(label, {k:statistics.median(r[k] for r in runs) for k in ['seconds','peak_pss_MiB']})
PY
