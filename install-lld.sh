#!/usr/bin/env bash
# Stage the linker from the pinned Rust distribution alongside Forge.
set -euo pipefail
cd "$(dirname "$0")"
rust=$(realpath "${1:-../scratch/rust}")
driver="$rust/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld"
library=libLLVM.so.23.1-rust-1.100.1-stable
if [ -e llvm ]; then
    cmp llvm/bin/ld.lld "$driver"
    cmp "llvm/lib/$library" "$rust/lib/$library"
    llvm/bin/ld.lld --version
    exit 0
fi
stage=$(mktemp -d "$PWD/.lld.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
install -Dm755 "$driver" "$stage/bin/ld.lld"
install -Dm644 "$rust/lib/$library" "$stage/lib/$library"
cp -R "$rust/share/doc/rust/licenses" "$rust/share/doc/rust/COPYRIGHT.html" "$stage/"
"$stage/bin/ld.lld" --version
mv -T "$stage" llvm
trap - EXIT
