"""Shell runfiles, shard protocol, and independent test attempts."""
import os
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "pkg"
    pkg.mkdir()
    (pkg / "BUILD").write_text("""
genrule(name="pair", outs=["a/item", "b/item"],
        cmd="echo yes > $(location :a/item) && echo no > $(location :b/item)")
filegroup(name="pick", srcs=[":a/item"])
sh_library(name="lib", srcs=["lib.sh"], data=["word"])
sh_test(name="demo", srcs=["demo.sh"], data=[":pick"], deps=[":lib"],
        env={"FILE": "$(rootpath :pick)", "WORD": "rule"}, env_inherit=["INHERIT"],
        args=["$(rlocationpath :pick)", "$(location :pick)"], shard_count=2)
sh_binary(name="script", srcs=["show.sh"], data=[":pick"], args=["$(rootpath :pick)"])
sh_binary(name="helper", srcs=["helper.sh"], data=["word", ":pick"])
sh_test(name="caller", srcs=["call.sh"], data=[":helper"])
sh_test(name="flaky", srcs=["retry.sh"], flaky=True)
sh_test(name="flaky_shards", srcs=["retry.sh"], flaky=True, shard_count=2)
sh_test(name="unsupported", srcs=["show.sh"], data=[":pick"], args=["$(location :pick)"], shard_count=2)
sh_test(name="invalid", srcs=["show.sh"], args=["$(rootpath :pick)"])
""")
    (pkg / "word").write_text("ok")
    (pkg / "lib.sh").write_text('test "$(cat pkg/word)" = ok\n')
    (pkg / "demo.sh").write_text("""#!/bin/sh
set -eu
. ./pkg/lib.sh
test "$TEST_SRCDIR" = "$RUNFILES_DIR"
test "$TEST_WORKSPACE" = _main
test "$FILE" = "$2"
test "$INHERIT" = from_host
test "$WORD" = from_cli
test "$(cat "$RUNFILES_DIR/$1")" = yes
test "$(cat "$2")" = yes
test ! -e pkg/b/item
test ! -e "$TEST_TMPDIR/used"
touch "$TEST_TMPDIR/used" "$TEST_SHARD_STATUS_FILE"
echo "$TEST_RUN_NUMBER/$TEST_SHARD_INDEX/$TEST_TOTAL_SHARDS"
""")
    (pkg / "show.sh").write_text('#!/bin/sh\ncat "$1"\n')
    (pkg / "helper.sh").write_text('#!/bin/sh\nset -eu\ntest ! -e pkg/b/item\ncat pkg/word\necho\ncat pkg/a/item\n')
    (pkg / "call.sh").write_text('#!/bin/sh\nexec ./pkg/helper\n')
    (pkg / "retry.sh").write_text("""#!/bin/sh
set -eu
test ! -e "$TEST_TMPDIR/used"
touch "$TEST_TMPDIR/used"
if ! test -f "$MARKER"; then
    touch "$MARKER"
    echo failed
    exit 2
fi
if test -n "${TEST_SHARD_STATUS_FILE:-}"; then
    touch "$TEST_SHARD_STATUS_FILE"
    echo "passed $TEST_SHARD_INDEX"
else
    echo passed
fi
""")
    def cli(*args, ok=True):
        r = subprocess.run([forge, *args, "--src", src, "--cache", src / ".cache",
                            "--adapters=none", "--offline"], capture_output=True,
                           env=dict(os.environ, INHERIT="from_host", MARKER=str(src / "flag")),
                           timeout=30, text=True)
        assert (r.returncode == 0) == ok, r
        return r.stdout.splitlines() if ok else r.stderr

    for opts in [[], ["--sandbox"]]:
        assert cli("test", "//pkg:demo", "--runs_per_test=2", "--test_env=WORD=from_cli",
                   *opts) == ["1/0/2", "1/1/2", "2/0/2", "2/1/2"]
        assert cli("run", "//pkg:script", *opts) == ["yes"]
        assert cli("run", "//pkg:helper", *opts) == ["ok", "yes"]
        assert cli("test", "//pkg:caller", *opts) == ["ok", "yes"]
    assert cli("test", "//pkg:flaky") == ["failed", "passed"]
    (src / "flag").unlink()
    assert "attempt 1" in cli("test", "//pkg:flaky", "--flaky_test_attempts=1", ok=False)
    (src / "flag").unlink()
    assert cli("test", "//pkg:flaky_shards") == ["failed", "passed 0", "passed 1"]
    (src / "flag").unlink()
    once = ["test", "//pkg:flaky_shards", "--flaky_test_attempts=1", "-t"]
    assert "TEST_SHARD_STATUS_FILE" in cli(*once, ok=False)
    assert cli(*once) == ["passed 0", "passed 1"]
    assert "TEST_SHARD_STATUS_FILE" in cli("test", "//pkg:unsupported", ok=False)
    assert "undeclared location" in cli("test", "//pkg:invalid", ok=False)
    assert "positive count" in cli("test", "//pkg:flaky", "--runs_per_test=0", ok=False)
    assert "1..10" in cli("test", "//pkg:flaky", "--flaky_test_attempts=12", ok=False)
print("Runfiles tests passed")

# A generated executable needs the same declared runtime tree under run
# and as an action tool, even if its direct outputs contain other files.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "seed").write_text("first\n")
    (src / "lib/sub").mkdir(parents=True)
    (src / "lib/sub/main.py").write_text("pass")
    (src / "lib/__init__.py").write_text("real")
    (src / "rules.bzl").write_text(r'''
def _tool(ctx):
    f = ctx.actions.declare_file(ctx.label.name + ".sh")
    other = ctx.actions.declare_file(ctx.label.name + ".marker")
    ctx.actions.write(other, "unused")
    alias = ctx.actions.declare_symlink(ctx.label.name + "/alias")
    ctx.actions.symlink(output=alias, target_path=ctx.attr.dest)
    ctx.actions.write(f, """#!/bin/sh
set -eu
if [ "$#" -gt 0 ]; then
    test -f "$(dirname "$0")/tool.marker"
    exec > "$1"
fi
RUNFILES_DIR=${RUNFILES_DIR:-$0.runfiles}
test -f "$RUNFILES_DIR/_main/lib/sub/__init__.py"
test ! -s "$RUNFILES_DIR/_main/lib/sub/__init__.py"
test ! -e "$RUNFILES_DIR/_main/__init__.py"
grep -qx real "$RUNFILES_DIR/_main/lib/__init__.py"
cat "$RUNFILES_DIR/_main/tool/alias"
""", is_executable=True)
    runtime = py_internal.merge_runfiles_with_generated_inits_empty_files_supplier(
        ctx=ctx, runfiles=ctx.runfiles(files=ctx.files.modules))
    if runtime.empty_filenames.to_list() != ["lib/sub/__init__.py"]:
        fail("bad implicit Python packages")
    merged = ctx.runfiles(files=[ctx.file.src,alias]).merge_all([runtime])
    return [DefaultInfo(files=depset([other, f]), executable=f, default_runfiles=merged, data_runfiles=ctx.runfiles(files=[ctx.file.src]))]
make_tool = rule(implementation=_tool, executable=True, attrs={"src":attr.label(allow_single_file=True), "dest":attr.string(), "modules":attr.label_list(allow_files=True, default=["lib/__init__.py","lib/sub/main.py"])})
def _use(ctx):
    collected = ctx.runfiles(collect_default=True).files.to_list()
    if [f.path for f in collected] != ["lib/__init__.py"]:
        fail("expected only data files in the runtime: " + str(collected))
    default = ctx.attr.tool.default_runfiles.files.to_list()
    data = ctx.attr.tool.data_runfiles.files.to_list()
    if len(data) != 1 or len(default) <= len(data) or data[0] not in default:
        fail("target must expose separate default and data runfiles")
    if ctx.attr.tool.files_to_run.executable.path != ctx.executable.tool.path:
        fail("missing executable on target")
    ctx.actions.run(executable=ctx.executable.tool, outputs=[ctx.outputs.out], arguments=[ctx.outputs.out])
use = rule(implementation=_use, attrs={
    "tool":attr.label(executable=True,cfg="exec"), "out":attr.output(),
    "srcs":attr.label_list(allow_files=True, default=["lib/sub/main.py"]),
    "data":attr.label_list(allow_files=True, default=["lib/__init__.py"]),
})
''')
    (src / "BUILD").write_text('''load(":rules.bzl", "make_tool", "use")
make_tool(name="tool",src="seed",dest="../seed")
make_tool(name="escape",src="seed",dest="../../../seed")
make_tool(name="missing",src="seed",dest="../missing")
use(name="render",tool=":tool",out="result")
genrule(name="via_shell",tools=[":tool"],outs=["rendered"],cmd="$(execpath :tool) $@")
''')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none", "--sandbox"]
    for word in ["first", "next"]:
        (src / "seed").write_text(word + "\n")
        out = Path(subprocess.check_output([forge, "build", "//:render", *opts], text=True).strip())
        assert (out / "result").read_text() == word + "\n"
        shell = Path(subprocess.check_output([forge, "build", "//:via_shell", *opts], text=True).strip())
        assert (shell / "rendered").read_text() == word + "\n"
        assert subprocess.check_output([forge, "run", "//:tool", *opts], text=True).strip() == word
    for target, error in [("escape", "escapes runfiles"), ("missing", "undeclared runfile link")]:
        result = subprocess.run([forge, "build", "//:" + target, *opts], capture_output=True, text=True)
        assert result.returncode and error in result.stderr, result.stderr
print("Action tool runfiles tests passed")
