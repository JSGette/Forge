#!/usr/bin/env bash
# Run once in a trusted, private workspace.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p ../scratch
export TOOLS="$(cd ../scratch && pwd -P)"
t=$TOOLS
mkdir -p "$t"/{deb,api,platforms}
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) triple=x86_64-unknown-linux-gnu ;;
    Linux-aarch64|Linux-arm64) triple=aarch64-unknown-linux-gnu ;;
    Darwin-arm64|Darwin-aarch64) triple=aarch64-apple-darwin ;;
    Darwin-x86_64) triple=x86_64-apple-darwin ;;
    *) echo "Unsupported Forge host" >&2; exit 2 ;;
esac
pins=host/src/bzlmod/linux/rust-$triple.lock
if [[ $triple == x86_64-unknown-linux-gnu ]]; then
    pins=host/src/bzlmod/linux/rust.lock
elif [[ ${1:-} != --forge && ${1:-} != --standalone ]]; then
    echo "The Bazel and Agent profiles require Linux x86-64. Use --forge or --standalone." >&2
    exit 2
fi
checksum() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1"
    else
        shasum -a 256 "$1"
    fi
}
fetch() {
    local file=$t/$1
    if [[ ! -f $file || $(checksum "$file") != "$2  "* ]]; then
        curl -fLsS --retry 3 "$3" -o "$file.part"
        [[ $(checksum "$file.part") == "$2  "* ]] || { echo "Checksum mismatch for $1" >&2; exit 1; }
        mv "$file.part" "$file"
    fi
}
checkout() {
    local dest=$t/$1 sha=$2
    if [[ ! -e $dest ]]; then
        git init -q "$dest"
        git -C "$dest" fetch --depth=1 "https://github.com/$3.git" "$sha"
        git -C "$dest" checkout -q --detach FETCH_HEAD
    fi
    [[ $(git -C "$dest" rev-parse HEAD) == "$sha" ]] || { echo "Expected $dest at $sha" >&2; exit 1; }
}
case "${1:-}" in
    ""|--forge|--agent|--standalone) ;;
    *) echo "Usage: ./setup.sh [--forge|--agent|--standalone]" >&2; exit 2 ;;
esac
if [[ ! -x $t/rust/bin/cargo || ! -x $t/rust/bin/rustc ]]; then
    # Share the release pins with the single-binary bootstrap.
    while read -r version date name sha; do
        [[ $version == 1.100.1 ]] || continue
        file=$name-$version-$triple
        fetch "$file.tar.xz" "$sha" "https://static.rust-lang.org/dist/$date/$file.tar.xz"
        tar -C "$t" -xf "$t/$file.tar.xz"
        "$t/$file/install.sh" --prefix="$t/rust" --disable-ldconfig
    done < "$pins"
fi
export PATH="$t/rust/bin:$PATH" CARGO_HOME="$t/cargo"
if [[ ${1:-} == --standalone ]]; then
    exec ./build-standalone.sh
fi
if [[ ${1:-} == --agent || ${1:-} == --forge ]]; then
    exec ./build-host.sh
fi
# Native JNI dependency and the Bash runfiles library.
fetch blake.tar.gz 6b51aefe515969785da02e87befafc7fdc7a065cd3458cf1141f29267749e81f \
    https://github.com/BLAKE3-team/BLAKE3/archive/refs/tags/1.8.2.tar.gz
tar -C "$t" -xf "$t/blake.tar.gz"
fetch runfiles.bash c66029f99768bc24eb0e65a9120d321a6982221e554f5720a2268885dc4edf76 \
    https://raw.githubusercontent.com/bazelbuild/rules_shell/v0.6.1/shell/runfiles/runfiles.bash
checkout bazel "$(cat revision)" bazelbuild/bazel
fetch jdk.tgz 8d2be3f035dbdb7f7475e2f7009b7dc20683bfc351ad41064218c8de596c9644 \
    https://corretto.aws/downloads/resources/25.0.5.1.2/amazon-corretto-25.0.5.1.2-linux-x64.tar.gz
mkdir -p "$t/jdk"
tar -xf "$t/jdk.tgz" -C "$t/jdk" --strip-components=1
fetch dist.zip 7cf729e7659fe977429d9f146bb8e5537154b2272c856330fc481e9d70a1aa27 \
    https://releases.bazel.build/10.0.0/rc4/bazel-10.0.0rc4-dist.zip
api=9d7739f5a9157bfaf0a7ed1916337192f37ecca98ec7a58c878fb03baf3e3354
unzip -qo "$t/dist.zip" 'derived/jars/*' 'derived/maven/*' \
    "derived/repository_cache/content_addressable/sha256/$api/file" -d "$t/deps"
unzip -qo "$t/deps/derived/repository_cache/content_addressable/sha256/$api/file" '*.proto' -d "$t/api"
fetch deps/derived/maven/bitmap.jar db39cb8c71709e22d6746fc6c7588f6531a7ead0e253f671d4942f8857a56eb3 \
    https://repo.maven.apache.org/maven2/org/roaringbitmap/RoaringBitmap/1.6.29/RoaringBitmap-1.6.29.jar
fetch grpc-core.jar 03099494c60cb9fea5802ebba8d767e44697062ec05e5207b5ae897e09bd38e9 \
    https://repo.maven.apache.org/maven2/io/grpc/grpc-core/1.71.0/grpc-core-1.71.0.jar
fetch protoc.zip 121f6c7afe1d4d0e3ea6aab9432038599250134cbf4474cb1167d2c7decd4278 \
    https://github.com/protocolbuffers/protobuf/releases/download/v36.2/protoc-36.2-linux-x86_64.zip
unzip -qo "$t/protoc.zip" -d "$t/proto"
fetch proto/bin/protoc-gen-grpc 50cf1f126c07a7b775808211087b537cc0482f79e9207e7a14110e5e3536c12f \
    https://repo.maven.apache.org/maven2/io/grpc/protoc-gen-grpc-java/1.71.0/protoc-gen-grpc-java-1.71.0-linux-x86_64.exe
chmod +x "$t"/proto/bin/*
fetch platforms.tgz dbad4a23abcca6171e47b79edc53bd6a41067a3b75f9e8b104656b459ff25046 \
    https://github.com/bazelbuild/platforms/releases/download/1.1.0/platforms-1.1.0.tar.gz
tar -C "$t/platforms" -xf "$t/platforms.tgz"
while read -r sha name; do
    fetch "deb/${name##*/}" "$sha" "https://deb.debian.org/debian/$name"
    dpkg-deb -x "$t/deb/${name##*/}" "$t/sysroot"
done <debian.lock
cargo vendor --locked --manifest-path ffi/Cargo.toml "$t/vendor" >/dev/null
./build-host.sh
