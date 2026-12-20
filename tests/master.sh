#!/usr/bin/env bash
# Build the pinned checkout and change only src/BUILD in a private clone.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
src=$(realpath ../scratch/bazel)
test "$(git -C "$src" rev-parse HEAD)" = "$(cat revision)"
test -z "$(git -C "$src" status --porcelain)"
git clone -q --no-local "$src" "$tmp/tree"
first=$(./forge build //src:bazel --src "$src" --dump "$tmp/first.json")
sed -i 's/("", "_jdk_minimal"),/("", "_nojdk"),/' "$tmp/tree/src/BUILD"
test "$(git -C "$tmp/tree" diff --name-only)" = src/BUILD
second=$(./forge build //src:bazel --src "$tmp/tree" --dump "$tmp/second.json")
test "$first" != "$second"
python3 - "$tmp" "$first" "$second" <<'PY'
import json
from pathlib import Path
import sys
import zipfile

tmp, first, second = map(Path, sys.argv[1:])
for name, suffix, out in (("first", "_jdk_minimal", first), ("second", "_nojdk", second)):
    graph = json.loads((tmp / (name + ".json")).read_text())
    root = graph["root"]
    assert root == "//src:bazel-bin"
    assert graph["packages"]["src"] == "src/BUILD"
    assert graph["targets"][root]["edges"]["package_zip"] == ["//src:package-zip" + suffix]
    actions = {a["label"]: a for a in graph["actions"].values()}
    assert "//src/main/cpp:client" in actions
    assert [c["mnemonic"] for c in actions[root]["commands"]] == ["ConcatClientAndZip", "AdjustSfx"]
    with zipfile.ZipFile(out / "bazel") as z:
        assert "A-server.jar" in z.namelist()
        assert ("embedded_tools/jdk/bin/java" in z.namelist()) == (out == first)
    print(suffix, len(actions), "actions,", (out / "bazel").stat().st_size, "bytes")
PY
test -z "$(git -C "$src" status --porcelain)"
echo 'Master BUILD mutation test passed'
