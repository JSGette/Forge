"""Custom test rules use normal suite selection, sandbox, data and caching."""
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "pkg"
    pkg.mkdir()
    (pkg / "word").write_text("data")
    (pkg / "test.bzl").write_text('''
def _check_impl(ctx):
    exe = ctx.actions.declare_file(ctx.label.name + ".sh")
    marker = ctx.actions.declare_file("extra/" + ctx.label.name)
    ctx.actions.write(marker, ctx.attr.name)
    ctx.actions.write(exe, """#!/bin/sh
set -eu
test "$TEST_WORKSPACE" = _main
test "$TEST_SIZE" = small
test "$TEST_TIMEOUT" = 60
echo "$(cat "$1") $(cat pkg/generated) $(cat pkg/extra/$2) $MODE"
""", is_executable = True)
    files = ctx.runfiles(files = [marker])
    files = files.merge(ctx.runfiles(transitive_files = depset(ctx.files.data)))
    files = files.merge_all([ctx.attr.word[DefaultInfo].default_runfiles])
    return DefaultInfo(executable=exe, runfiles=files)

check_test = rule(implementation=_check_impl, test=True, attrs={
    "word":attr.label(allow_single_file=True), "data":attr.label_list(allow_files=True)})
def _invalid_impl(ctx):
    ctx.actions.write(ctx.outputs.out, "not a test")
invalid_test = rule(implementation=_invalid_impl, test=True, attrs={"out":attr.output()})
''')
    (pkg / "BUILD").write_text('''
load(":test.bzl", "check_test", "invalid_test")
genrule(name="gen", outs=["generated"], cmd="echo generated > $@")
check_test(name="demo", data=[":gen"], word="word", args=["$(rootpath :word)", "demo"],
    size="small", tags=["unit"], env={"MODE":"rule"})
test_suite(name="quick", tags=["small"])
invalid_test(name="bad", out="bad.txt", tags=["manual"])
''')

    def invoke(*args, ok=True):
        result = subprocess.run([forge, *args, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline"], capture_output=True,
                                text=True, timeout=60)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip(), result.stderr

    assert invoke("query", "tests(//pkg:quick)")[0] == "//pkg:demo"
    assert invoke("test", "//pkg:quick", "--sandbox")[0] == "data generated demo rule"
    assert "(cached)" in invoke("test", "//pkg:demo", "--sandbox")[1]
    assert invoke("test", "//...", "--test_tag_filters=unit", "--test_env=MODE=cli")[0] == "data generated demo cli"
    (pkg / "word").write_text("changed")
    assert invoke("test", "//pkg:demo", "--sandbox")[0] == "changed generated demo rule"
    assert "requires DefaultInfo(executable" in invoke("test", "//pkg:bad", ok=False)[1]
print("Custom Starlark test rules passed")
