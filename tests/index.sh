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
# Recursive glob membership must track directories reached through symlinks.
mkdir -p "$tmp/other/sub"
ln -s "$tmp/other" "$src/pkg/link"
echo d >"$tmp/other/sub/d.in"
check $'c\nd\nb' rebuilt
check $'c\nd\nb' hit
echo e >"$tmp/other/sub/e.in"
check $'c\nd\ne\nb' rebuilt
rm "$tmp/other/sub/d.in"
check $'c\ne\nb' rebuilt
ln -s "$tmp/later" "$src/pkg/missing"
check $'c\ne\nb' rebuilt
mkdir -p "$tmp/later/nested"
echo z >"$tmp/later/nested/z.in"
check $'c\ne\nz\nb' rebuilt
ln -s "$tmp/other" "$tmp/other/sub/loop"
if ./forge //pkg:files --src "$src" --cache "$cache" >"$tmp/log" 2>&1; then exit 1; fi
grep -qi 'loop' "$tmp/log"
# A literal prefix does not walk the directory containing the package marker.
# Its directory stamp stays unchanged as the linked BUILD appears and disappears.
cat >"$src/pkg/BUILD" <<'BZL'
genrule(name="files", srcs=glob(["*.in", "nested/more/*.in"]), outs=["combined"], cmd="cat $(SRCS) > $@")
BZL
ln -s "$tmp/marker" "$src/pkg/nested/BUILD"
check $'c\nb' rebuilt
check $'c\nb' hit
touch "$tmp/marker"
check c rebuilt
check c hit
rm "$tmp/marker"
check $'c\nb' rebuilt
echo 'Persistent index tests passed'
