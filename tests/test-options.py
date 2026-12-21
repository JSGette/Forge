"""Test selection, timeouts, retries and sharding overrides."""
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "BUILD").write_text("""
sh_test(name="fast", size="small", srcs=["check"])
sh_test(name="medium", srcs=["check"], timeout="long")
sh_test(name="slow", size="enormous", srcs=["check"], shard_count=2)
test_suite(name="suite", tests=[":fast", ":medium", ":slow"])
sh_test(name="sleep", srcs=["sleep.sh"], tags=["manual"])
""")
    (src / "check").write_text("""#!/bin/sh
set -eu
if test -n "${TEST_SHARD_STATUS_FILE:-}"; then touch "$TEST_SHARD_STATUS_FILE"; fi
echo "$TEST_SIZE:$TEST_TIMEOUT:${TEST_SHARD_INDEX:-none}"
""")
    (src / "sleep.sh").write_text("#!/bin/sh\nsleep 30 &\nwait\n")
    def test(*args, target="//:suite", ok=True):
        result = subprocess.run([forge, "test", target, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline", *args], text=True,
                                capture_output=True, timeout=10)
        assert (result.returncode == 0) == ok, result
        return result.stdout.splitlines() if ok else result.stderr

    assert test() == ["small:60:none", "medium:900:none", "enormous:3600:0", "enormous:3600:1"]
    assert test("--test_size_filters=small,medium,-medium") == ["small:60:none"]
    assert test("--test_timeout_filters=long", "--test_timeout=-1,2,3,4") == ["medium:3:none"]
    assert test("--test_lang_filters=sh,-rust", "--test_timeout=7", "--test_timeout_filters=-eternal") == ["small:7:none", "medium:7:none"]
    assert test("--test_sharding_strategy=disabled", target="//:slow") == ["enormous:3600:none"]
    assert test("--test_sharding_strategy=forced=3", target="//:fast") == ["small:60:0", "small:60:1", "small:60:2"]
    assert "no supported tests" in test("--test_lang_filters=rust", ok=False)
    assert "invalid --test_size_filters" in test("--test_size_filters=unknown", ok=False)
    assert "one or four" in test("--test_timeout=1,2", ok=False)
    assert "positive" in test("--test_sharding_strategy=forced=0", ok=False)
    for opts in [[], ["--sandbox"]]:
        assert "timed out after 1s" in test("--test_timeout=1", *opts, target="//:sleep", ok=False)
print("Test options passed")
