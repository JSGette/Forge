#!/bin/sh
set -eu
zig=${0%/*}/../dist/zig
tool=${0##*/}
case "$tool" in
    ar|ranlib) exec "$zig" "$tool" "$@" ;;
esac
# cc-rs requests Apple's target spelling. Use Zig's explicit Darwin target
# instead, so Zig uses its bundled headers and linker without invoking Xcode.
# Rust also adds -liconv even when the binary has no iconv references.
for arg do
    shift
    case "$arg" in
        --target=*|-mmacosx-version-min=*|-gfull|-liconv) ;;
        *) set -- "$@" "$arg" ;;
    esac
done
exec "$zig" "$tool" -target @ARCH@-macos "$@"
