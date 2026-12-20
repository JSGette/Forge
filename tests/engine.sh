#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/rules"
echo one >"$tmp/input"
cat >"$tmp/Build" <<'PLAN'
# Unreachable broken targets must not block the requested subgraph.
unused absent |
root left right |
left leaf |
right leaf |
leaf | input
PLAN
echo 'tr -d " " <"$SRC/input" >"$OUT/value"' >"$tmp/rules/leaf"
echo 'cat "$DEP_leaf/value" >"$OUT/value"' >"$tmp/rules/left"
cp "$tmp/rules/left" "$tmp/rules/right"
echo 'cat "$DEP_left/value" "$DEP_right/value" >"$OUT/value"' >"$tmp/rules/root"
build() {
    ./forge --plan "$tmp/Build" --src "$tmp" --cache "$tmp/cache" "$@" 2>"$tmp/log"
}
out=$(build root -j2)
[[ $(cat "$out/value") == $'one\none' ]]
[[ $(grep -c '^run leaf ' "$tmp/log") == 1 ]]
build root -j1 >/dev/null
[[ $(grep -c '^hit ' "$tmp/log") == 4 ]]
echo 'o ne' >"$tmp/input"
build root >/dev/null
[[ $(grep -c '^run ' "$tmp/log") == 1 ]]
grep -q '^run leaf ' "$tmp/log"
echo two >"$tmp/input"
out=$(build root)
[[ $(cat "$out/value") == $'two\ntwo' ]]
echo damaged >"$out/value"
build root >/dev/null
grep -q '^corrupt root' "$tmp/log"
[[ $(cat "$out/value") == $'two\ntwo' ]]
rm "$(dirname "$out")/digest"
build root >/dev/null
grep -q '^run root ' "$tmp/log"
echo 'exit 1' >>"$tmp/rules/leaf"
if build root; then exit 1; fi
grep -q 'failed leaf' "$tmp/log"
! grep -q '^run root' "$tmp/log"
echo 'echo changed >>"$SRC/input"; echo bad >"$OUT/value"' >"$tmp/rules/leaf"
if build root; then exit 1; fi
grep -q 'inputs changed during leaf' "$tmp/log"
for pattern in 'a b |;b a |' 'a b |' 'a |;a |' 'a b b |;b |' 'a' 'a | |'; do
    tr ';' '\n' <<<"$pattern" >"$tmp/Build"
    if build a --graph; then exit 1; fi
    grep -q '^forge:' "$tmp/log"
done
echo 'engine tests passed'
# The short prerequisite of a long chain precedes an expensive independent
# task. Equal costs retain FIFO order, ignoring the unreachable heavy task.
schedule=$(./engine <<'PLAN'
root
1
timed
1 root independent chain last |
10 independent |
1 chain first |
10 first |
10 last |
999 unused |
.
ok
ok
ok
ok
ok
ok
ok
ok
ok
ok
PLAN
)
[[ $(awk '/^probe /{print $2}' <<<"$schedule") == $'first\nindependent\nlast\nchain\nroot' ]]
echo "Weighted scheduling passed"
