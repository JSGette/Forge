#!/usr/bin/env bash
# Use a dedicated output base. Stop the test server after the last request.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=$(realpath "${1:-out/bazel}")
src=$(realpath ../scratch/bazel)
cache=$(realpath ../scratch)/deps/derived/repository_cache
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
mkdir "$tmp/project"
cd "$tmp/project"
options=(--ignore_all_rc_files --output_user_root="$tmp/cache" --max_idle_secs=15)
if [[ -r /etc/ssl/certs/java/cacerts ]]; then
    options+=(--host_jvm_args=-Djavax.net.ssl.trustStore=/etc/ssl/certs/java/cacerts)
fi
cleanup() {
    timeout 6s "$bin" "${options[@]}" shutdown || true
    rm -rf "$tmp"
}
trap cleanup EXIT
cp "$src/src/test/tools/bzlmod/MODULE.bazel.lock" .
echo 'module(name="example")' >MODULE.bazel
echo 'genrule(name="hello", outs=["hello.txt"], cmd="echo hello > $@")' >BUILD
server_pid() {
    "$bin" "${options[@]}" info server_pid --repository_cache="$cache"
}
before=$(server_pid)
"$bin" "${options[@]}" build //:hello --spawn_strategy=local --repository_cache="$cache"
test "$(cat bazel-bin/hello.txt)" = hello
test -n "$before"
test "$(server_pid)" = "$before"
echo "Bazel server $before handled all requests"
