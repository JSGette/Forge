#!/usr/bin/env bash
# Exercises the Rust loader and executor directly, without the launcher.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/tree"/{tools,pkg}
cat >"$tmp/tree/tools/inner.bzl" <<'BZL'
def define(name):
    native.genrule(name = name, srcs = native.glob(["*.in"]), outs = [name + ".txt"], cmd = "cat $(SRCS) > $@")
BZL
cat >"$tmp/tree/tools/macros.bzl" <<'BZL'
load(":inner.bzl", emit = "define")
def make(name):
    emit(name)
BZL
cat >"$tmp/tree/pkg/BUILD" <<'BZL'
load("//tools:macros.bzl", "make")
load("@rules_cc//cc:cc_binary.bzl", "cc_binary")
make(name = "generated")
cc_binary(name = "shared.so", srcs = ["shared.cc"], linkshared = 1)
BZL
echo 'expected' >"$tmp/tree/pkg/f.in"
echo 'extern "C" int get_value() { return 7; }' >"$tmp/tree/pkg/shared.cc"
build() {
    ./forge-host --src "$tmp/tree" --cache "$tmp/cache" "$@" 2>"$tmp/log" || { cat "$tmp/log" >&2; return 1; }
}
out=$(build //pkg:generated)
test "$(cat "$out/generated.txt")" = expected
out=$(build //pkg:shared.so)
test -s "$out/shared.so"
echo 'load(":macros.bzl", "make")' >"$tmp/tree/tools/inner.bzl"
if build //pkg:generated --graph 2>"$tmp/error"; then exit 1; fi
grep -q 'load cycle through' "$tmp/error"
echo 'Rust loader and shared linking tests passed'
