#!/usr/bin/env bash
# Run after setup.sh. Never edit the user's working copy.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
python3 -c 'import psutil'
bench=$(mktemp -d "$(realpath ../scratch)/incremental.XXXXXXXX")
echo "Results in $bench"
git clone -q --no-local ../scratch/bazel "$bench/tree"
test "$(git -C "$bench/tree" rev-parse HEAD)" = "$(cat revision)"
cd "$bench"
measure=$root/benchmarks/measure.py
build=("$root/forge" build //src:bazel --src "$bench/tree" --cache "$bench/cache" -j 3)
file=tree/src/main/java/com/google/devtools/build/lib/bazel/Bazel.java
cp "$file" original
cleanup() {
    cp original "$file"
    "${build[@]}" --stop-worker
}
trap cleanup EXIT
python3 "$measure" cold "${build[@]}"
for i in 1 2 3; do
    python3 "$measure" --period .02 "warm-$i" "${build[@]}"
done
printf '\n// Benchmark: invalidate this source without changing the class.\n' >>"$file"
python3 "$measure" --period .02 edit "${build[@]}"
for i in 1 2 3 4; do
    echo "// extra comment $i" >>"$file"
    python3 "$measure" --worker-root cache --period .02 "worker-$i" "${build[@]}" --worker
done
cleanup
python3 "$measure" --period .02 restored "${build[@]}"
"${build[@]}" --verify --dump graph.json >verify.log 2>&1
git -C tree diff --exit-code HEAD
for log in edit.log worker-*.log; do
    grep -q 'javac delta: 1 source(s), same' "$log"
    test "$(tail -1 "$log")" = "$(tail -1 cold.log)"
done

# A method-body change must reach the running binary and the install key.
sed -i '/public static void main(String\[\] args) {/a\    System.err.println("forge body probe");' "$file"
python3 "$measure" --period .05 body "${build[@]}"
grep -q 'javac delta: 1 source(s), patch' body.log
grep -q 'package: recompressed 1/' body.log
binary="$(tail -1 body.log)/bazel"
test "$binary" != "$(tail -1 cold.log)/bazel"
"$binary" --batch --ignore_all_rc_files --output_user_root="$bench/runtime" version >body-check.log 2>&1
grep -F 'forge body probe' body-check.log
cleanup
git -C tree diff --exit-code HEAD
python3 "$root/benchmarks/check_package.py" >reference.log
cat reference.log
