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
    (pkg / "seed").write_text("first")
    (pkg / "helper.sh").write_text("#!/bin/sh\ncat pkg/word\n")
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

def _bundle(ctx):
    return DefaultInfo(files=depset([]), runfiles=ctx.runfiles(files=ctx.files.srcs))
bundle = rule(implementation=_bundle, attrs={"srcs":attr.label_list(allow_files=True)})

def _forward(ctx):
    return DefaultInfo(files=depset([]), runfiles=ctx.attr.src[DefaultInfo].default_runfiles)
forward = rule(implementation=_forward, attrs={"src":attr.label()})

def _runtime_test(ctx):
    exe = ctx.actions.declare_file(ctx.label.name + ".sh")
    ctx.actions.write(exe, """#!/bin/sh
set -eu
test ! -e pkg/other/item
cat "$1"
grep -qx "$2" "$1"
""", is_executable=True)
    return DefaultInfo(executable=exe, runfiles=ctx.attr.src[DefaultInfo].default_runfiles)
runtime_test = rule(implementation=_runtime_test, test=True, attrs={"src":attr.label()})
''')
    (pkg / "BUILD").write_text('''
load(":test.bzl", "check_test", "invalid_test", "bundle", "forward", "runtime_test")
genrule(name="gen", outs=["generated"], cmd="echo generated > $@")
check_test(name="demo", data=[":gen"], word="word", args=["$(rootpath :word)", "demo"],
    size="small", tags=["unit"], env={"MODE":"rule"})
test_suite(name="quick", tags=["small"])
invalid_test(name="bad", out="bad.txt", tags=["manual"])
bundle(name="source", srcs=["word"])
sh_binary(name="helper", srcs=["helper.sh"], data=["word"])
alias(name="helper_alias", actual=":helper")
runtime_test(name="native", src=":helper_alias", args=["pkg/word", "data"])
sh_test(name="shell", srcs=["helper.sh"], data=[":source"])
forward(name="forwarded", src=":source")
runtime_test(name="deep", src=":forwarded", args=["pkg/word", "data"])
genrule(name="pair", srcs=["seed"], outs=["one/item", "other/item"],
        cmd="cat $< > $(location :one/item) && echo second > $(location :other/item)")
bundle(name="generated_files", srcs=[":gen", ":one/item"])
runtime_test(name="single", src=":generated_files", args=["pkg/generated", "generated"])
runtime_test(name="multiple", src=":generated_files", args=["pkg/one/item", "first"])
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
    for opts in [[], ["--sandbox"]]:
        assert invoke("test", "//pkg:native", *opts)[0] == "data"
        assert invoke("test", "//pkg:shell", *opts)[0] == "data"
        assert invoke("test", "//pkg:single", *opts)[0] == "generated"
        assert invoke("test", "//pkg:multiple", *opts)[0] == "first"
        assert invoke("test", "//pkg:deep", *opts)[0] == "data"
        assert "PASSED (cached)" in invoke("test", "//pkg:deep", *opts)[1]
    (pkg / "word").write_text("changed")
    (pkg / "seed").write_text("second")
    for opts in [[], ["--sandbox"]]:
        out, err = invoke("test", "//pkg:deep", *opts, ok=False)
        assert out == "changed" and "(cached)" not in err
        out, err = invoke("test", "//pkg:multiple", *opts, ok=False)
        assert out == "second" and "(cached)" not in err
    assert invoke("test", "//pkg:demo", "--sandbox")[0] == "changed generated demo rule"
    assert "requires DefaultInfo(executable" in invoke("test", "//pkg:bad", ok=False)[1]
print("Custom Starlark test rules passed")
