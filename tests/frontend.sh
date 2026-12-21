#!/usr/bin/env bash
# Regression tests never invoke Bazel and do not require its source tree.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/src/nested"
echo from_glob >"$tmp/src/a.in"
echo ignored >"$tmp/src/nested/b.in"
touch "$tmp/src/nested/BUILD"
cat >"$tmp/src/macro.bzl" <<'BZL'
def _emit(ctx):
    ctx.actions.write(output = ctx.outputs.out, content = "from_bzl")
emit = rule(implementation = _emit, attrs = {"out": attr.output(mandatory = True)})

def combine(name, srcs):
    native.genrule(name = name, srcs = srcs, outs = ["bazel"], cmd = "cat $(SRCS) > $@")
BZL
cat >"$tmp/src/BUILD" <<'BUILD'
load(":macro.bzl", "combine", "emit")
emit(name = "generated", out = "gen")
filegroup(name = "files", srcs = glob(["**/*.in"]))
combine(name = "producer", srcs = [":files"] + select({
    "//src/conditions:linux": [":gen"],
    "//src/conditions:darwin": [":gen"],
    "//conditions:default": [":missing"],
}))
genrule(name = "unused", srcs = [":absent"], outs = ["unused.txt"], cmd = "exit 1")
BUILD
run() {
    ./forge build //src:bazel --src "$tmp" --cache "$tmp/cache" "$@" 2>"$tmp/log"
}
first=$(run)
[[ $(cat "$first/bazel") == $'from_glob\nfrom_bzl' ]]
[[ $(run) == "$first" ]]
grep -q '^hit ' "$tmp/log"
sed -i.bak s/from_bzl/modified/ "$tmp/src/macro.bzl"
second=$(run)
[[ $(cat "$second/bazel") == $'from_glob\nmodified' ]]
echo added >"$tmp/src/c.in"
third=$(run)
[[ $(cat "$third/bazel") == $'from_glob\nadded\nmodified' ]]
sed -i.bak 's/":gen"/":unknown"/' "$tmp/src/BUILD"
if run --graph; then exit 1; fi
grep -q 'missing target //src:unknown' "$tmp/log"
sed -i.bak 's/":unknown"/":producer"/' "$tmp/src/BUILD"
if run --graph; then exit 1; fi
grep -q 'cycle through' "$tmp/log"
echo 'Starlark frontend tests passed'
