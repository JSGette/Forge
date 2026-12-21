#!/bin/sh
set -eu
bin=${0%/*}
case "${0##*/}" in
    c++|g++) driver=clang++ ;;
    *) driver=clang ;;
esac
# Pin the linker even if rustc passes a -B directory containing rust-lld.
case "@TARGET@" in
    *-apple-darwin)
        set -- -isysroot "$bin/../sdk" -mmacosx-version-min=13.0 "$@"
        linker=ld64.lld ;;
    *) linker=ld.lld ;;
esac
exec "$bin/$driver" --target=@TARGET@ -fuse-ld=lld -Wno-unused-command-line-argument \
    "--ld-path=$bin/$linker" "$@"
