#!/usr/bin/env bash
# Validate analysis snapshots independently of the action cache.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
src=$tmp/tree
cache=$tmp/cache
mkdir -p "$src/pkg/nested/more"
echo a >"$src/pkg/a.in"
echo b >"$src/pkg/nested/more/b.in"
cat >"$src/pkg/BUILD" <<'BZL'
genrule(name="files", srcs=glob(["**/*.in"]), outs=["combined"], cmd="cat $(SRCS) > $@")
BZL
check() {
    local expected=$1 mode=$2
    shift 2
    out=$(./forge //pkg:files --src "$src" --cache "$cache" "$@" 2>"$tmp/log")
    test "$(cat "$out/combined")" = "$expected"
    grep -q "^analysis: $mode" "$tmp/log"
}
check $'a\nb' rebuilt --dump "$tmp/first.json"
check $'a\nb' hit --dump "$tmp/hit.json"
cmp "$tmp/first.json" "$tmp/hit.json"
echo broken >"$cache"/graph-*
check $'a\nb' rebuilt
echo broken >"$cache/file-index"
check $'a\nb' hit
grep -Eq '^index: hashed [1-9]' "$tmp/log"
# Adding a BUILD file prevents the parent glob from crossing that boundary.
touch "$src/pkg/nested/BUILD"
check a rebuilt
mv "$src/pkg/nested/BUILD" "$tmp/saved"
check $'a\nb' rebuilt
sed 's/cat $(SRCS)/echo preferred/' "$src/pkg/BUILD" >"$src/pkg/BUILD.bazel"
check preferred rebuilt
mv "$src/pkg/BUILD.bazel" "$tmp/override"
check $'a\nb' rebuilt
touch -r "$src/pkg/a.in" "$tmp/t"
echo c >"$src/pkg/a.in"
touch -r "$tmp/t" "$src/pkg/a.in"
check $'c\nb' hit
# Atomic replacement preserves package membership but must invalidate the action.
echo e >"$tmp/replacement"
mv "$tmp/replacement" "$src/pkg/a.in"
check $'e\nb' hit
echo c >"$src/pkg/a.in"
check $'c\nb' hit
touch -r "$out/combined" "$tmp/t"
printf 'd\nb\n' >"$out/combined"
touch -r "$tmp/t" "$out/combined"
check $'c\nb' hit
grep -q '^corrupt ' "$tmp/log"
check $'c\nb' rebuilt --verify
# If two libraries share a source, selection expands through both of them.
test "$(printf '@java\n5\n0\n1 2\n0 1\n3 4\n.\n' | ./engine)" = $'0\n1\n2'
test "$(printf '@java\n12\n0\n0 1 2 3 4\n.\n' | ./engine)" = 'batch'
echo 'Persistent index tests passed'
