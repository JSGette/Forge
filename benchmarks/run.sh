#!/bin/bash
# Run from a standalone Forge checkout after setup.sh. Results stay in the new directory.
set -euo pipefail
cd "$(dirname "$0")/.."
test -x ./forge-host
python3 -c 'import psutil'
mkdir -p ../scratch
bench=$(mktemp -d ../scratch/comparison.XXXXXXXX)
echo "Results in $(realpath "$bench")"
cp benchmarks/{bz,fg,small,small-test,measure.py,edit,body,suite,finish,shutdown,bazel-*.sha256} "$bench/"
cd "$bench"
git clone -q --no-local ../bazel tree
test "$(git -C tree rev-parse HEAD)" = "$(cat ../../forge/revision)"
file=bazel-9.3.3-linux-x86_64
curl -fLsS --retry 3 "https://releases.bazel.build/9.3.3/release/$file" -o "$file"
sha256sum --check "$file.sha256"
chmod +x "$file"
./bz fetch //src:bazel >fetch.log 2>&1
timeout -k 2 6 ./shutdown >shutdown.log 2>&1 || true
./suite
./finish
git -C tree diff --exit-code HEAD
