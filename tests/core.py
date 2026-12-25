"""Small workspaces that use no Forge project adapters or network access."""
from pathlib import Path
import tempfile
import json
import subprocess
import sys

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    def cli(*args, ok=True):
        p = subprocess.run([forge, "--src", src, "--cache", src / ".cache",
                            "--offline", "--adapters=none", *args],
                           text=True, capture_output=True, timeout=30)
        assert (p.returncode == 0) == ok, p
        return p.stdout.strip() if ok else p.stderr

    (src / "BUILD").write_text("""
genrule(name="broken_one", outs=["a"], cmd="echo FAIL_ONE >&2; exit 1")
genrule(name="broken_two", outs=["b"], cmd="echo FAIL_TWO >&2; exit 2")
genrule(name="blocked", srcs=[":broken_one"], outs=["c"], cmd="echo MUST_NOT_RUN >&2; exit 3")
genrule(name="independent", outs=["d"], cmd="echo OK_INDEPENDENT >&2; touch $@")
filegroup(name="all_branches", srcs=[":blocked",":broken_two",":independent"])
""")
    errors = cli("build", "//:all_branches", "-j1", "--keep_going", ok=False)
    assert all(s in errors for s in ["FAIL_ONE", "FAIL_TWO", "OK_INDEPENDENT", "failed actions:"]), errors
    assert "MUST_NOT_RUN" not in errors
    errors = cli("build", "//:all_branches", "-j1", "--nokeep_going", ok=False)
    assert ("FAIL_ONE" in errors) != ("FAIL_TWO" in errors), errors
    # The shared output must survive both consumers, including a cache hit.
    (src / "BUILD").write_text('''
genrule(name="base", outs=["seed"], cmd="echo seed > $@")
genrule(name="shared", srcs=[":base"], outs=["common"], cmd="cat $< > $@")
genrule(name="left", srcs=[":shared"], outs=["l"], cmd="cat $< > $@")
genrule(name="right", srcs=[":shared"], outs=["r"], cmd="cat $< > $@")
genrule(name="result", srcs=[":left",":right"], outs=["joined"], cmd="cat $(SRCS) > $@")
genrule(name="fail", srcs=[":shared"], outs=["oops"], cmd="exit 1")
''')
    cache = src / ".cache"
    base = Path(cli("build", "//:base"))
    before = set(cache.glob("*/digest"))
    for jobs in ("-j1", "-j2"):
        result = Path(cli("build", "//:result", "--discard_intermediates", jobs))
        assert (result / "joined").read_text() == "seed\nseed\n"
        assert set(cache.glob("*/digest")) == before | {result.parent / "digest"}
        index = json.loads((cache / "file-index").read_bytes().split(b"\n", 1)[1])
        assert str(result / "joined") in index
        assert not any(key.startswith(str(cache / ".tmp")) for key in index)
    cli("build", "//:fail", "--discard_intermediates", "--keep_going", ok=False)
    assert (base / "seed").read_text() == "seed\n"
    assert not list(cache.glob(".tmp*"))
    assert set(cache.glob("*/digest")) == before | {result.parent / "digest"}
    (src / "BUILD").unlink()

    if sys.platform == "linux":
        assert "requires --discard_intermediates" in cli(
            "build", "//:base", "--deduplicate_intermediates", ok=False)
        (src / "BUILD").write_text("""
genrule(name="one", outs=["first"], cmd="head -c 65536 /dev/zero > $@")
genrule(name="two", outs=["second"], cmd="head -c 65536 /dev/zero > $@")
genrule(name="combine", srcs=[":one", ":two"], outs=["data"], cmd="cat $(SRCS) > $@")
""")
        out = Path(cli("build", "--deduplicate_intermediates", "//:combine",
                       "--discard_intermediates", "-j2", "--verify"))
        assert (out / "data").read_bytes() == bytes(131072)
        assert not list(cache.glob(".tmp*"))
        (src / "BUILD").unlink()

    # Action environment changes invalidate the action cache even on a
    # graph hit. An explicit rule environment wins over the CLI default.
    (src / "env.bzl").write_text('''
def _env(ctx):
    f = ctx.actions.declare_file("observed")
    ctx.actions.run_shell(outputs=[f], arguments=[f.path], env={"FIXED": "rule"},
        command='echo "$VALUE/$FIXED" > "$1"')
    return DefaultInfo(files=depset([f]))
read_env = rule(implementation=_env)
''')
    (src / "BUILD").write_text('''
load(":env.bzl", "read_env")
read_env(name="observe")
genrule(name="capture", srcs=[":observe"], outs=["env.txt"],
    cmd='cat $< > $@ && echo "$$VALUE/$$FIXED" >> $@')
''')
    packed = Path(cli("build", "//:capture", "--discard_intermediates",
                      "--action_env=VALUE=one", "--action_env=FIXED=flag"))
    assert (packed / "env.txt").read_text().splitlines() == ["one/rule", "one/flag"]
    for value in ("one", "two=words", "one"):
        out = Path(cli("build", "//:capture", "--action_env=VALUE=old",
                       "--action_env", "VALUE=" + value, "--action_env=FIXED=flag"))
        if value == "one":
            assert packed == out, "compression must not change the cache key"
        assert (out / "env.txt").read_text().splitlines() == [value + "/rule", value + "/flag"]
    assert "missing environment variable" in cli("build", "//:capture", "--action_env==bad", ok=False)
    (src / "BUILD").unlink()

    pkg = src / "pkg"
    pkg.mkdir()
    (pkg / "input").write_text("first\n")
    (pkg / "BUILD").write_text("""
genrule(name="pair", srcs=["input"], outs=["a/item", "b/item"],
        cmd_bash="cp $< $(location :a/item) && echo second > $(location :b/item)")
filegroup(name="pick", srcs=[":b/item"])
genrule(name="join", srcs=[":pair"], outs=["both"],
        cmd="cat $(locations :pair) > $@ && test $(@D) = $(RULEDIR)")
genrule(name="single", srcs=[":pick"], outs=["one"],
        cmd="cat $(execpath :pick) > $@ && echo $(rootpath :pick) >> $@")
alias(name="pkg", actual=":join")
genrule(name="ambiguous", srcs=[":pair"], outs=["bad"], cmd="cat $< > $@")
genrule(name="incomplete", outs=["x","y"], cmd="touch $(location :x)")
genrule(name="shell", outs=["escaped"], cmd="echo $$(echo ok) > $@")
""")
    pair = Path(cli("build", "//pkg:pair"))
    assert (pair / "pkg/a/item").read_text() == "first\n"
    assert (pair / "pkg/b/item").read_text() == "second\n"
    assert (Path(cli("build", "//pkg")) / "both").read_text() == "first\nsecond\n"
    assert (Path(cli("//pkg:single")) / "one").read_text() == "second\npkg/b/item\n"
    (pkg / "input").write_text("updated\n")
    assert (Path(cli("//pkg:join", "--sandbox")) / "both").read_text() == "updated\nsecond\n"
    assert (Path(cli("//pkg:shell")) / "escaped").read_text() == "ok\n"
    assert "requires one source" in cli("//pkg:ambiguous", ok=False)
    assert "missing regular file" in cli("//pkg:incomplete", ok=False)

    (src / "rules.bzl").write_text("""
def _upper(ctx):
    f = ctx.actions.declare_file(ctx.label.name + ".txt")
    args = ctx.actions.args()
    args.add_all([ctx.file.src, f])
    ctx.actions.run_shell(inputs=[ctx.file.src], outputs=[f], arguments=[args],
                          command='tr a-z A-Z < "$1" > "$2"')
    return [DefaultInfo(files=depset([f]))]
upper = rule(implementation=_upper, attrs={"src": attr.label(allow_single_file=True)})

def _generate(ctx):
    f = ctx.actions.declare_file("sub/start")
    ctx.actions.write(f, "#!/bin/sh\\necho executable\\n", is_executable=True)
generate = rule(implementation=_generate)
""")
    (src / "BUILD").write_text("""
load(":rules.bzl", "upper", "generate")
upper(name="hello", src="//pkg:input")
genrule(name="consume", srcs=[":hello"], outs=["final"], cmd="cat $< > $@")
generate(name="script")
""")
    assert (Path(cli("//:consume")) / "final").read_text() == "UPDATED\n"
    assert cli("run", "//:script") == "executable"

    (src / "test.sh").write_text('#!/bin/sh\necho "$TEST_TARGET=${VALUE:-none}"\n')
    with (src / "BUILD").open("a") as out:
        out.write("""
sh_test(name="fast",srcs=["test.sh"],size="small",tags=["unit"])
sh_test(name="slow",srcs=["test.sh"],tags=["integration"])
sh_test(name="hidden",srcs=["test.sh"],tags=["manual"])
test_suite(name="quick", tags=["unit","small","-slow"])
test_suite(name="all_tests",tests=[":quick",":slow",":fast"])
test_suite(name="explicit",tests=[":hidden"],tags=["manual"])
""")
    assert cli("test","//:quick") == "//:fast=none"
    assert cli("test","//:quick","//:all_tests","--test_env=VALUE=ok").splitlines() == [
        "//:fast=ok", "//:slow=ok"]
    assert cli("test","//:all","--test_tag_filters=unit,-integration") == "//:fast=none"
    assert cli("test","//:explicit") == "//:hidden=none"
    assert cli("test","//:fast","--incompatible_new_actions_api",
               "--noincompatible_enable_cc_toolchain_resolution", "--host_compiler", "old",
               "--java_toolchain=unused") == "//:fast=none"
    assert "unexpected argument" in cli("//:consume","--incompatible_unknown",ok=False)
    with (src / "BUILD").open("a") as out:
        out.write('test_suite(name="loop",tests=[":loop"])\n')
    assert "test_suite cycle" in cli("test","//:loop",ok=False)

    with (src / "BUILD").open("a") as out:
        out.write("""
config_setting(name="proto_defaults", values={
    "strict_public_imports":"off", "strict_proto_deps":"error",
    "experimental_proto_descriptor_sets_include_source_info":"false",
})
config_setting(name="strict_imports", values={"strict_public_imports":"error"})
genrule(name="proto_config", outs=["proto_flags"], cmd=select({
    ":proto_defaults":"echo defaults > $@",
    ":strict_imports":"echo strict > $@",
}))
config_setting(name="debug", values={"compilation_mode":"dbg"})
config_setting(name="special", values={"compilation_mode":"dbg"},define_values={"kind":"new"})
genrule(name="choose",outs=["config"],cmd=select({
    ":debug":"echo debug > $@",
    ":special":"echo special > $@",
    "//conditions:default":"echo default > $@",
}))
""")
    assert (Path(cli("build", "//:proto_config")) / "proto_flags").read_text().strip() == "defaults"
    # rules_go selects its linker mode using two cross-package conditions.
    (src / "private").mkdir()
    (src / "private/BUILD").write_text("""
config_setting(name="always", values={"strip":"always"})
config_setting(name="fast", values={"strip":"sometimes", "compilation_mode":"fastbuild"})
""")
    with (src / "BUILD").open("a") as out:
        out.write("""
genrule(name="link_mode", outs=["mode"], cmd=select({
    "//private:always":"echo strip > $@",
    "//private:fast":"echo strip > $@",
    "//conditions:default":"echo keep > $@",
}))
""")
    def link_mode(*args):
        return (Path(cli("build", "//:link_mode", *args)) / "mode").read_text().strip()
    assert link_mode() == "strip"
    assert link_mode("--strip=never") == "keep"
    assert link_mode("--strip", "sometimes") == "strip"
    assert link_mode("-c", "dbg") == "keep"
    assert link_mode("-c", "opt") == "keep"
    assert link_mode("-c", "dbg", "--strip=always") == "strip"
    assert "expected --strip" in cli("build", "//:link_mode", "--strip=bad", ok=False)

    def configured(*args):
        return (Path(cli("build", "//:choose", *args)) / "config").read_text().strip()
    assert configured() == "default"
    assert configured("-c", "dbg") == "debug"
    assert configured("--compilation_mode=dbg", "--define=kind=new") == "special"
    assert configured("--define", "kind=old", "-c", "dbg") == "debug"
    assert configured() == "default"
    with (src / "BUILD").open("a") as out:
        out.write("""
alias(name="debug_only",actual=select({":debug": Label("//:choose")}, no_match_error="requires debug"))
config_setting(name="other",define_values={"other":"1"})
genrule(name="amb",outs=["a"],cmd=select({
    ":debug":"echo debug > $@",
    ":other":"echo other > $@",
    "//conditions:default":"echo default > $@",
}))
""")
    assert configured() == "default"
    assert "requires debug" in cli("//:debug_only", ok=False)
    assert (Path(cli("build", "//:debug_only", "-c", "dbg")) / "config").read_text().strip() == "debug"
    assert "ambiguous select" in cli("//:amb","-c","dbg","--define=other=1",ok=False)
    assert cli("query", 'attr("tags", "unit", tests(//:all_tests))') == "//:fast"
    assert cli("query", "tests(//:all_tests)").splitlines() == ["//:fast", "//:slow"]
    built = cli("build", "//pkg:join", "//pkg:single", "//pkg:join").splitlines()
    assert len(built) == 2 and (Path(built[1]) / "one").exists()
    assert "failed targets: //pkg:ambiguous" in cli(
        "build", "-k", "//pkg:ambiguous", "//pkg:single", ok=False)
    (src / "empty").mkdir()
    (src / "empty/BUILD").write_text('filegroup(name="empty",srcs=glob(["*.in"],allow_empty=False))')
    assert "glob matched no files" in cli("query", "//empty", ok=False)
    (src / "forward").mkdir()
    (src / "forward/BUILD").write_text("""
genrule(name="choose", outs=["selected"],cmd=select({
    ":later":"echo $(COMPILATION_MODE)-$(FLAVOR) > $@",
    "//conditions:default":"echo fallback > $@",
}))
config_setting(name="later", values={"define":"FLAVOR=green"})
""")
    assert (Path(cli("//forward:choose")) / "selected").read_text() == "fallback\n"
    assert (Path(cli("//forward:choose","-c","opt","--define=FLAVOR=green")) / "selected").read_text() == "opt-green\n"
    with (src / "forward/BUILD").open("a") as out:
        out.write("""
config_setting(name="debug", values={"compilation_mode":"dbg"})
genrule(name="specific", outs=["result"], cmd=select({
    ":later":"echo green > $@",
    ":debug":"echo debug > $@",
    ":both":"echo both > $@",
    "//conditions:default":"echo fallback > $@",
}))
config_setting(name="both", values={"compilation_mode":"dbg"}, define_values={"FLAVOR":"green"})
""")
    assert (Path(cli("//forward:specific", "-c", "dbg", "--define=FLAVOR=green")) / "result").read_text() == "both\n"
    (src / "files/sub").mkdir(parents=True)
    (src / "files/top.txt").touch()
    (src / "files/sub/nested.txt").touch()
    (src / "files/BUILD").write_text("""
filegroup(name="nested", srcs=glob(["**/*.txt"], exclude=["*.txt"]))
filegroup(name="empty", srcs=glob(["**/*.txt"], exclude=["**/*.txt"]))
""")
    nested = Path(cli("//files:nested"))
    assert (nested / "files/sub/nested.txt").is_file()
    assert not (nested / "files/top.txt").exists()
    assert not list(Path(cli("//files:empty")).iterdir())
    for subdir in ["alpha", "alpha/child", "middle/leaf", "exclude_me"]:
        folder = src / "tree" / subdir
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "BUILD").touch()
    (src / "tree/BUILD").write_text("""
names = native.subpackages(include=["**"], exclude=["exclude_me"])
genrule(name="dirs", outs=["dirs.txt"], cmd="echo " + ",".join(glob(["m*"], exclude_directories=0)) + " > $@")
genrule(name="list", outs=["list.txt"], cmd="echo " + ",".join(names) + " > $@")
""")
    assert (Path(cli("//tree:list")) / "list.txt").read_text() == "alpha,middle/leaf\n"
    assert (Path(cli("//tree:dirs")) / "dirs.txt").read_text().strip() == "middle"
    (src / "tree/middle/BUILD.bazel").touch()
    assert (Path(cli("//tree:dirs")) / "dirs.txt").read_text().strip() == ""
    assert (Path(cli("//tree:list")) / "list.txt").read_text() == "alpha,middle\n"
    (src / "tree/BUILD").write_text("""
constraint_setting(name="libc", default_constraint_value=":unspecified")
constraint_value(name="unspecified", constraint_setting=":libc")
constraint_value(name="custom", constraint_setting=":libc")
config_setting(name="standard", constraint_values=[":unspecified"])
alias(name="variant", actual=select({":unspecified":":standard", "//conditions:default":":custom"}))
genrule(name="choose", outs=["choice"], cmd="echo " + select({":variant":"default",":custom":"other"}) + " > $@")
""")
    assert (Path(cli("//tree:choose")) / "choice").read_text().strip() == "default"
print("Core tests passed")
