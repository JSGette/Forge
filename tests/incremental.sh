#!/usr/bin/env bash
# Real javac fixture with a library, a consumer and a compile-time constant.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
src=$tmp/tree
tools=$tmp/tools
cache=$tmp/cache
stop() { ./forge --cache "$cache" --stop-worker; }
cleanup() {
    stop
    rm -rf "$tmp"
}
trap cleanup EXIT
mkdir -p "$src/app" "$tools/deps/derived/"{jars,maven}
ln -s "$(realpath ../scratch/jdk)" "$tools/jdk"
"$tools/jdk/bin/jar" cf "$tools/grpc-core.jar" -C "$tools/deps/derived/jars" .
cat >"$src/app/BUILD" <<'BZL'
load("@rules_java//java:defs.bzl", "java_binary", "java_library")
java_library(name = "library", srcs = ["Value.java"])
java_binary(name = "main", srcs = ["Main.java"], deps = [":library"], main_class = "app.Main")
BZL
cat >"$src/app/Value.java" <<'JAVA'
package app;
public class Value {
  public static final int C = 10;
  public static int get() { return 1; }
}
JAVA
cat >"$src/app/Main.java" <<'JAVA'
package app;
public class Main {
  public static void main(String[] args) { System.out.println(Value.C + Value.get()); }
}
JAVA
build() {
    local expected=$1 result
    shift
    if ! result=$(./forge build //app:main --worker --src "$src" --tools "$tools" --cache "$cache" "$@" 2>"$tmp/log"); then
        cat "$tmp/log" >&2
        return 1
    fi
    test "$("$tools/jdk/bin/java" -jar "$result/main_deploy.jar")" = "$expected"
}
build 11
build 11
grep -q 'analysis: hit' "$tmp/log"
grep -q 'index: hashed 0 files' "$tmp/log"
echo '// harmless edit' >>"$src/app/Value.java"
build 11
grep -q '1 source(s), same' "$tmp/log"
pid=$(cat "$cache"/javac-*/worker.pid)
touch -r "$src/app/Value.java" "$tmp/stamp"
sed -i 's/return 1;/return 2;/' "$src/app/Value.java"
touch -r "$tmp/stamp" "$src/app/Value.java"
build 12
grep -q '1 source(s), patch' "$tmp/log"
test "$(cat "$cache"/javac-*/worker.pid)" = "$pid"
sed -i 's/C = 10/C = 15/' "$src/app/Value.java"
build 17
grep -q '1 source(s), abi' "$tmp/log"
# Verify a stale consumer cannot link to a removed method.
sed -i 's/int get()/int renamed()/' "$src/app/Value.java"
if ./forge //app:main --src "$src" --cache "$cache" --tools "$tools" >"$tmp/bad" 2>&1; then exit 1; fi
grep -q 'cannot find symbol' "$tmp/bad"
sed -i 's/Value.get()/Value.renamed()/' "$src/app/Main.java"
build 17
build 17 --verify
grep -q 'analysis: rebuilt' "$tmp/log"
echo 'Java incremental tests passed'
