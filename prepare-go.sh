#!/usr/bin/env bash
# Optional bootstrap for the pinned Linux amd64 Datadog checkout.
# Usage: prepare-go.sh <checkout> [tools directory] [existing Bazel output_base]
set -euo pipefail
shopt -s nullglob
src=$(realpath "${1:?expected a Datadog Agent checkout}")
dst=${2:-$(dirname "$0")/../scratch}
mkdir -p "$dst"
dst=$(realpath "$dst")
if [[ -n ${3:-} ]]; then
    base=$(realpath "$3")
else
    cd "$src"
    export DD_BAZEL_REMOTE_CACHE=off
    options=(--config=no-remote-cache --downloader_config= --lockfile_mode=error
             --repo_env=HTTPS_PROXY --repo_env=HTTP_PROXY --repo_env=NO_PROXY)
    # Fetch the Go module repositories and generated Gazelle BUILD files.
    # No Agent actions are run and no analysis result is exported to Forge.
    bazelisk build "${options[@]}" --nobuild //cmd/agent:agent
    bazelisk build "${options[@]}" --jobs="${JOBS:-4}" \
        @org_golang_google_protobuf//cmd/protoc-gen-go @cpython//:libpython \
        @libseccomp//:libseccomp @rules_go//:stdlib --@rules_go//go/config:tags=netcgo
    base=$(bazelisk info output_base)
fi
if [[ -e "$dst/go-tools" ]]; then
    echo "Use a fresh destination. $dst/go-tools already exists." >&2
    exit 1
fi
stage=$(mktemp -d "$dst/.tools-XXXXXXXX")
trap 'chmod -R u+w "$stage" && rm -r "$stage"' EXIT
out="$base/execroot/_main/bazel-out"
ext="$base/external"
sdk=rules_go++go_sdk+go_work_sdk
test -d "$ext/gazelle++go_deps+org_golang_x_sys"
ln -s "$ext" "$stage/external"
ln -s "$ext/$sdk" "$stage/sdk"
ln -s "$ext/+llvm_bpf_extension+llvm_bpf_amd64/bin/clang-bpf" "$stage/clang-bpf"
ln -s "$ext/protobuf++protoc+prebuilt_protoc.linux_x86_64/bin/protoc" "$stage/protoc"
for tool in clang-bpf protoc sdk/bin/go; do test -x "$stage/$tool"; done
install -m 755 "$out/linux_x86_64-opt-exec/bin/external/$sdk"/{builder,pack.exe,packages.txt} "$stage/"
host="$out/linux_x86_64-fastbuild/bin/external"
install -m 755 "$host/gazelle++go_deps+org_golang_google_protobuf/cmd/protoc-gen-go/protoc-gen-go_/protoc-gen-go" "$stage/"
install -m 644 "$host/+http_archive+libseccomp/liblibseccomp.a" "$stage/libseccomp.a"
install -m 644 "$host/+http_archive+cpython"/{pyconfig.h,libpython3.13.so.1.0} "$stage/"
mkdir "$stage/stdlib"
cp -aL "$host/rules_go+/stdlib_/pkg" "$stage/stdlib/"
(cd "$src" && sha256sum go.work MODULE.bazel MODULE.bazel.lock deps/go.MODULE.bazel) > "$stage/workspace.sha256"
mv -T "$stage" "$dst/go-tools"
trap - EXIT
