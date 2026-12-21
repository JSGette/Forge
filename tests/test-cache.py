"""Local test result reuse, invalidation and output modes."""
import os
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    calls = src / "calls"
    fail = src / "fail"
    data = src / "word"
    data.write_text("first")
    (src / "BUILD").write_text("""
genrule(name="copy", srcs=["word"], outs=["generated"], cmd="cp $< $@")
sh_test(name="demo", srcs=["run.sh"], data=[":copy"], env_inherit=["INHERITED"])
sh_test(name="split", srcs=["run.sh"], data=[":copy"], shard_count=2)
sh_test(name="always", srcs=["run.sh"], data=[":copy"], tags=["external"])
""")
    (src / "run.sh").write_text("""#!/bin/sh
set -eu
shard=${TEST_SHARD_INDEX:-0}
if test -n "${TEST_SHARD_STATUS_FILE:-}"; then touch "$TEST_SHARD_STATUS_FILE"; fi
if test -n "${LOG_DIR:-}"; then echo "$shard" >> "$LOG_DIR/calls"; fi
echo "$(cat generated):${INHERITED:-}:${MSG:-}:$*"
echo log >&2
if test "$shard" = 0 && test -f "${LOG_DIR:-.}/fail"; then exit 1; fi
""")

    def test(*opts, name="demo", ok=True, host="host", sandbox=False):
        args = [forge, "--src", src, "--cache", src / ".cache", "--offline",
                "--adapters=none", "test", "//:" + name]
        if sandbox:
            args.append("--sandbox")
        result = subprocess.run([*args, *opts], env=dict(os.environ, LOG_DIR=work, INHERITED=host),
                                text=True, capture_output=True, timeout=30)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip(), result.stderr

    assert test()[0] == "first:host::"
    out, err = test()
    assert out == "first:host::" and "PASSED (cached)" in err and "log\n" in err
    assert test("--test_output=errors")[0] == ""
    assert calls.read_text() == "0\n"
    entry, = (src / ".cache/test-results").iterdir()
    entry.write_bytes(b"corrupt")
    assert "(cached)" not in test()[1]
    assert "(cached)" not in test("--nocache_test_results")[1]
    assert "(cached)" not in test("--cache_test_results", "no")[1]
    assert "(cached)" not in test()[1]
    assert test("--test_arg=arg", "--test_env=MSG=x")[0] == "first:host:x:arg"
    assert test(host="different")[0] == "first:different::"
    data.write_text("second")
    assert test()[0] == "second:host::"
    assert "(cached)" not in test(sandbox=True)[1]
    assert "(cached)" in test(sandbox=True)[1]
    assert "(cached)" not in test(sandbox=True, host="changed")[1]
    assert "(cached)" not in test("--test_output=streamed")[1]
    assert "(cached)" not in test("--cache_test_results=yes", name="always")[1]
    assert "(cached)" not in test("-t", name="always")[1]
    fail.touch()
    assert "FAILED" in test("--test_output=errors", ok=False)[1]
    assert "(cached)" not in test(ok=False)[1]
    assert "(cached)" not in test("--cache_test_results=yes", ok=False)[1]
    assert "FAILED (cached)" in test("-t", ok=False)[1]
    assert "(cached)" not in test("--cache_test_results=auto", ok=False)[1]
    assert test("--test_output=summary", ok=False)[0] == ""
    calls.write_text("")
    test(name="split", ok=False)
    fail.unlink()
    assert "shard 1: PASSED (cached)" in test(name="split")[1]
    assert calls.read_text() == "0\n1\n0\n"
    for _ in range(2):
        assert "(cached)" not in test("--runs_per_test=2")[1]
    test("--runs_per_test=2", "-t")
    assert test("--runs_per_test=2", "-t")[1].count("(cached)") == 2
    assert "cache_test_results" in test("--cache_test_results=invalid", ok=False)[1]
print("Test cache checks passed")
