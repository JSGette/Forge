#!/usr/bin/env bash
# The new Bazel is first invoked here, only after Forge has finished.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$(realpath "${1:-out/bazel}")
rev=$(cut -c1-12 revision)
src=$(realpath ../scratch/bazel)
cache=$(realpath ../scratch)/deps/derived/repository_cache
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/project"
cd "$tmp/project"
cp "$src/src/test/tools/bzlmod/MODULE.bazel.lock" .
echo 'module(name="example")' >MODULE.bazel
cat >hello.bzl <<'BZL'
def _impl(ctx):
    f = ctx.actions.declare_file(ctx.label.name + ".txt")
    ctx.actions.run_shell(
        inputs = [ctx.file.src],
        outputs = [f],
        arguments = [ctx.file.src.path, f.path],
        command = 'tr a-z A-Z < "$1" > "$2"',
    )
    return [DefaultInfo(files = depset([f]))]

upper = rule(implementation = _impl, attrs = {"src": attr.label(allow_single_file = True)})
BZL
cat >BUILD <<'BUILD'
load(":hello.bzl", "upper")
upper(name = "hello", src = "input")
BUILD
jvm=()
if [[ -r /etc/ssl/certs/java/cacerts ]]; then
    jvm+=(--host_jvm_args=-Djavax.net.ssl.trustStore=/etc/ssl/certs/java/cacerts)
fi
run_bazel() {
    "$bin" --batch "${jvm[@]}" --ignore_all_rc_files --output_user_root="$tmp/cache" "$@" \
        --repository_cache="$cache" --noshow_progress
}
"$bin" --version | grep -F "$rev"
run_bazel version | grep -F "$rev"
echo hello >input
run_bazel query //:hello | grep -Fx //:hello
run_bazel build //:hello --spawn_strategy=local
test "$(cat bazel-bin/hello.txt)" = HELLO
echo changed >input
run_bazel build //:hello --spawn_strategy=local
test "$(cat bazel-bin/hello.txt)" = CHANGED
echo "Bazel smoke test passed"
