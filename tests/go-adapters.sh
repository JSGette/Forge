#!/usr/bin/env bash
# Needs only the tools directory from prepare-go.sh and a local filesystem.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -r "$tmp"' EXIT
tools="${1:-../scratch}"
mkdir -p "$tmp"/{cmd,lib}
touch "$tmp/go.work"
cat > "$tmp/cmd/BUILD.bazel" <<'BZL'
load("@rules_go//go:def.bzl", "go_binary", "go_library")
go_library(name="main", srcs=["main.go"], importpath="example.org/cmd", deps=["//lib"])
go_binary(name="demo", embed=[":main"], x_defs={"example.org/cmd.val":"ok"}, gotags=["demo"])
BZL
cat > "$tmp/cmd/main.go" <<'GO'
//go:build demo
package main
import ("fmt"; "example.org/lib")
var val = "unset"
func main() { fmt.Println(val, lib.Msg) }
GO
cat > "$tmp/lib/BUILD.bazel" <<'BZL'
load("@rules_go//go:def.bzl", "go_library")
go_library(name="lib", srcs=glob(["*.go"]), embedsrcs=["msg"], importpath="example.org/lib")
BZL
cat > "$tmp/lib/lib.go" <<'GO'
package lib
import _ "embed"
//go:embed msg
var Msg string
GO
printf 'first' > "$tmp/lib/msg"
build() {
    ./forge build //cmd:demo --src "$tmp" --tools "$tools" --cache "$tmp/cache" "$@" 2>"$tmp/log" || { cat "$tmp/log" >&2; return 1; }
}
a=$(build)
[[ $("$a/demo") == 'ok first' ]]
[[ $(build) == "$a" && $(grep -c '^hit ' "$tmp/log") == 3 ]]
grep -q '^Go: snapshot hit' "$tmp/log"
touch -r "$tmp/lib/msg" "$tmp/original-time"
printf 'other' > "$tmp/lib/msg"
touch -r "$tmp/original-time" "$tmp/lib/msg"
changed=$(build)
[[ $("$changed/demo") == 'ok other' ]]
grep -q '^Go: analysis hit' "$tmp/log"
# The embed payload is present in the object, not the package export data.
[[ $(grep -c '^run //cmd:main ' "$tmp/log") == 0 ]]
printf 'second' > "$tmp/lib/msg"
b=$(build)
[[ $("$b/demo") == 'ok second' && "$a" != "$b" ]]
sed -i 's/"ok"/"updated"/' "$tmp/cmd/BUILD.bazel"
c=$(build)
[[ $("$c/demo") == 'updated second' && $(grep -c '^hit ' "$tmp/log") == 2 ]]
echo "Go adapter tests passed"
# Link policy is part of the binary key only.
dev=$(build --fast-link)
[[ "$dev" != "$c" && $("$dev/demo") == 'updated second' ]]
[[ $(grep -c '^run ' "$tmp/log") == 1 ]]
[[ $(build --fast-link) == "$dev" ]]
grep -q '^Go: snapshot hit' "$tmp/log"
[[ $(build) == "$c" ]]
grep -q '^Go: snapshot hit' "$tmp/log"
# Stale metadata and corrupt artifacts must fail closed and self-heal.
printf bad >"$tmp/cache"/go-graph-*
printf broken >"$(find "$tmp/cache" -name 'go-snapshot-*-0-*-3' -print -quit)"
[[ $(build) == "$c" ]]
[[ $(grep -c '^Go: .*hit' "$tmp/log") == 0 ]]
printf damaged >"$c/demo"
repaired=$(build)
grep -q '^corrupt ' "$tmp/log"
[[ $("$repaired/demo") == 'updated second' ]]
[[ $(build --verify) == "$repaired" ]]
[[ $(grep -c '^Go: .*hit' "$tmp/log") == 0 ]]
# Adding a source to a glob changes both analysis and the final program.
printf 'package lib\nfunc init() { Msg += "!" }\n' >"$tmp/lib/extra.go"
with_extra=$(build)
[[ $("$with_extra/demo") == 'updated second!' ]]
rm "$tmp/lib/extra.go"
[[ $(build) == "$repaired" ]]
# A symlink retarget must be noticed even if no glob membership changes.
mv "$tmp/lib/msg" "$tmp/one"
echo -n third >"$tmp/two"
ln -s "$tmp/one" "$tmp/lib/msg"
first=$(build)
[[ $("$first/demo") == 'updated second' ]]
ln -sfn "$tmp/two" "$tmp/lib/msg"
second=$(build)
[[ $("$second/demo") == 'updated third' ]]
# Changing a public constant must rebuild its consumer and alter the binary.
printf 'package lib\nconst Prefix = "p1"\n' >"$tmp/lib/prefix.go"
sed -i 's/val, lib.Msg/val, lib.Prefix, lib.Msg/' "$tmp/cmd/main.go"
with_const=$(build)
[[ $("$with_const/demo") == 'updated p1 third' ]]
sed -i 's/p1/p2/' "$tmp/lib/prefix.go"
with_new_const=$(build)
[[ $("$with_new_const/demo") == 'updated p2 third' ]]
grep -q '^run //cmd:main ' "$tmp/log"
# Removing a digest must also invalidate the direct snapshot path.
rm "$(dirname "$with_new_const")/digest"
rebuilt=$(build)
grep -q '^run //cmd:demo ' "$tmp/log"
[[ $("$rebuilt/demo") == 'updated p2 third' ]]
echo 'Go snapshot and link profile tests passed'
[[ $(build) == "$rebuilt" ]]
grep -q '^Go: snapshot hit' "$tmp/log"
# The packaged linker is optional. Its absence must not break legacy kits.
mkdir "$tmp/standalone"
cp ./engine ./forge-host "$tmp/standalone/"
standalone() {
    "$tmp/standalone/forge-host" build //cmd:demo --src "$tmp" --tools "$tools" \
        --cache "$tmp/cache" "$@" 2>"$tmp/standalone.log"
}
if standalone --go-linker lld; then exit 1; fi
grep -q 'incomplete LLD kit' "$tmp/standalone.log"
if standalone --go-linker something; then exit 1; fi
grep -q 'expected --go-linker' "$tmp/standalone.log"
portable=$(standalone)
[[ $("$portable/demo") == 'updated p2 third' ]]
[[ $(standalone --go-linker system) == "$portable" ]]
grep -q '^Go: snapshot hit' "$tmp/standalone.log"
if [[ -x llvm/bin/ld.lld ]]; then
    # Ensure both choices reuse package outputs but never each other's link.
    system=$(build --go-linker=system)
    [[ "$system" != "$rebuilt" && $("$system/demo") == 'updated p2 third' ]]
    [[ $(build --go-linker lld) == "$rebuilt" ]]
    grep -q '^Go: snapshot hit' "$tmp/log"
    readelf -p .comment "$rebuilt/demo" >"$tmp/comment"
    grep -q 'Linker: LLD' "$tmp/comment"
    single=$(build -j1)
    grep -q '^Go link: lld, threads=1' "$tmp/log"
    [[ $(grep -c '^run ' "$tmp/log") == 1 ]]
    [[ $("$single/demo") == 'updated p2 third' ]]
    four=$(build -j4)
    [[ $(grep -c '^run ' "$tmp/log") == 1 ]]
    [[ $(build -j8) == "$four" ]]
    grep -q '^Go: snapshot hit' "$tmp/log"
    # Same standalone host and graph, now with the optional kit.
    ln -s "$PWD/llvm" "$tmp/standalone/llvm"
    [[ $(standalone) != "$portable" ]]
    grep -q '^Go link: lld' "$tmp/standalone.log"
    [[ $(grep -c '^run ' "$tmp/standalone.log") == 1 ]]
    [[ $(standalone --go-linker system) == "$portable" ]]
fi
echo 'Go linker selection tests passed'
# A registered adapter can supply a replacement executable. The wrapper and
# its target are tracked even if no Go source or BUILD input changes.
mkdir -p "$tmp/kit"
cat > "$tmp/kit/BUILD" <<'BZL'
toolchain_type(name = "go_builder")
forge_toolchain(name = "impl", executables = {"builder": ":wrapper"})
toolchain(name = "custom", toolchain_type = ":go_builder", toolchain = ":impl",
          exec_compatible_with = ["@platforms//cpu:x86_64"])
toolchain(name = "wrong", toolchain_type = ":go_builder", toolchain = ":impl",
          exec_compatible_with = ["@platforms//cpu:arm64"])
BZL
printf '#!/bin/sh\necho custom-builder >&2\nexec "%s" "$@"\n' "$(realpath "$tools/go-tools/builder")" > "$tmp/kit/wrapper"
chmod +x "$tmp/kit/wrapper"
custom=$(build --extra_toolchains=//kit:custom)
grep -q '^custom-builder' "$tmp/log"
[[ $("$custom/demo") == 'updated p2 third' ]]
[[ $(build --extra_toolchains=//kit:custom) == "$custom" ]]
grep -q '^Go: snapshot hit' "$tmp/log"
sed -i 's/custom-builder/changed-builder/' "$tmp/kit/wrapper"
updated=$(build --extra_toolchains=//kit:custom)
grep -q '^changed-builder' "$tmp/log"
[[ "$updated" != "$custom" ]]
if build --extra_toolchains=//kit:wrong 2>/dev/null; then exit 1; fi
grep -q 'no compatible toolchains' "$tmp/log"
echo 'Go toolchain registration tests passed'
# Keep large compile actions below the execve argument size limit.
printf -v prefix '%0150d' 0
for i in {1..900}; do
    printf 'package lib\n' > "$tmp/lib/generated_${prefix}_$i.go"
done
sed -i 's/echo changed-builder/echo changed-builder "$@"/' "$tmp/kit/wrapper"
large=$(build --extra_toolchains=//kit:custom)
grep -q '^changed-builder compilepkg -param=compile.params' "$tmp/log"
[[ $("$large/demo") == 'updated p2 third' ]]
echo 'Go compile parameter file test passed'
