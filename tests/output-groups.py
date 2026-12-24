"""Named output groups, private intermediates and provider-only rules."""
import json
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text('''
Artifact = provider(fields=["file"])
def _produce(ctx):
    file = ctx.actions.declare_file("private.txt")
    ctx.actions.write(file, "private")
    return [Artifact(file=file), DefaultInfo(files=depset())]
produce = rule(implementation=_produce)
def _hide(ctx):
    return [Artifact(file=ctx.file.src), DefaultInfo(files=depset())]
hide = rule(implementation=_hide, attrs={"src":attr.label(allow_single_file=True)})
def _export_file(ctx):
    return [DefaultInfo(files=depset([ctx.attr.src[Artifact].file]))]
export_file = rule(implementation=_export_file, attrs={"src":attr.label()})

Flags = provider(fields=["words"])
_SHARED = depset(["shared"], transitive=None, order="topological")
_EMPTY = depset()
def _flags(ctx):
    shared = _SHARED
    if _EMPTY or type(_EMPTY) != "depset":
        fail("bad frozen empty depset")
    if depset() or depset(transitive=[depset()]) or not shared or not depset(transitive=[shared]):
        fail("bad depset truth value")
    if depset(direct=None, transitive=[shared]).to_list() != ["shared"]:
        fail("None should be treated as an omitted depset argument")
    first = struct(name="shared", values=[1])
    same = struct(values=[1], name="shared")
    other = struct(name="shared", values=[2])
    left = depset([first, struct(x=1)])
    right = depset([first, same, other, struct(x=1), struct(x=2)])
    merged = depset(transitive=[left, right]).to_list()
    if merged != [first, struct(x=1), other, struct(x=2)]:
        fail("bad structural equality or ordering", merged)
    path = struct(path="x", tag="first")
    if depset([path, struct(path="x", tag="second"), "x"]).to_list() != [path]:
        fail("file identity should use paths")
    words = depset(["first"], transitive=[
        depset(["left"], transitive=[shared], order="topological"),
        depset(["right"], transitive=[shared], order="topological"),
    ], order="topological")
    return [Flags(words=words)]
flags = rule(implementation=_flags)

def _generate(ctx):
    primary = ctx.actions.declare_file("primary")
    detail = ctx.outputs.report
    meta = ctx.actions.declare_file("extra/meta")
    tmp = ctx.actions.declare_file("temp")
    ctx.actions.write(primary, "main")
    ctx.actions.write(tmp, ",".join(ctx.attr.opts[Flags].words.to_list()))
    ctx.actions.run_shell(inputs=[tmp], outputs=[detail], arguments=[tmp, detail], command='cp "$1" "$2"')
    ctx.actions.write(meta, "meta")
    unavailable = ctx.actions.declare_file("unavailable")
    ctx.actions.run(executable=None, arguments=["true"], outputs=[unavailable], mnemonic="OptionalTool")
    unused = ctx.actions.declare_file("unused")
    ctx.actions.run_shell(outputs=[unused], command="exit 9", mnemonic="Unused")
    return [
        DefaultInfo(files=depset([primary])),
        OutputGroupInfo(report=depset([detail]), debug=depset([detail, meta]), broken=depset([unused]), unavailable=depset([unavailable])),
    ]
generate = rule(implementation=_generate, attrs={"opts":attr.label(), "report":attr.output()})

def _consume(ctx):
    main = ctx.actions.declare_file("main")
    extra = ctx.actions.declare_file("optional")
    broken = ctx.attr.src[OutputGroupInfo].broken.to_list()[0]
    ctx.actions.write(main, "ok")
    ctx.actions.run_shell(inputs=[broken], outputs=[extra], arguments=[broken, extra],
                          command='cp "$1" "$2"')
    return [DefaultInfo(files=depset([main])), OutputGroupInfo(extra=depset([extra]))]
consume = rule(implementation=_consume, attrs={"src":attr.label()})

def _copy(ctx):
    source = ctx.attr.src[DefaultInfo].files.to_list()[0]
    ctx.actions.run_shell(inputs=[source], outputs=[ctx.outputs.out],
                          arguments=[source, ctx.outputs.out], command='cp "$1" "$2"')
copy = rule(implementation=_copy, attrs={"src":attr.label(), "out":attr.output()})

def _read(ctx):
    ctx.actions.write(ctx.outputs.out, ctx.attr.src[OutputGroupInfo].debug.to_list()[1].short_path)
read = rule(implementation=_read, attrs={"src":attr.label(), "out":attr.output()})

Bundle = provider(fields=["files", "tool", "unused"])
def _bundle(ctx):
    groups = ctx.attr.gen[OutputGroupInfo]
    if "report" not in groups or "unknown" in groups or groups["report"] != groups.report:
        fail("bad output group lookup")
    return [Bundle(files=depset(ctx.files.srcs, transitive=[groups.report]),
                   tool=ctx.file.tool, unused=groups.broken)]
bundle = rule(implementation=_bundle, attrs={
    "srcs":attr.label_list(allow_files=True), "gen":attr.label(), "tool":attr.label()})

def _relay(ctx):
    return [ctx.attr.src[Bundle]]
relay = rule(implementation=_relay, attrs={"src":attr.label()})

def _collect(ctx):
    data = ctx.attr.src[Bundle]
    out = ctx.actions.declare_file("collected")
    other = ctx.actions.declare_file("other")
    ctx.actions.run_shell(inputs=data.files, tools=[data.tool], outputs=[out],
        arguments=[out, data.tool] + data.files.to_list(),
        command='dest=$1; shift; "$@" > "$dest"')
    ctx.actions.run_shell(inputs=data.unused, outputs=[other], command="exit 8")
    return [DefaultInfo(files=depset([out])), OutputGroupInfo(extra=depset([other]))]
collect = rule(implementation=_collect, attrs={"src":attr.label()})
''')
    (src / "word").write_text("one")
    (src / "seed").write_text("two")
    (src / "join.sh").write_text("""#!/bin/sh
set -eu
test ! -e bazel-out/forge/bin/unselected
test ! -e bazel-out/forge/bin/primary
cat "$@"
""")
    (src / "BUILD").write_text('''
load(":rules.bzl", "flags", "generate", "read", "consume", "copy", "bundle", "relay", "collect", "produce", "export_file", "hide")
genrule(name="header", outs=["include/header.h"], cmd="printf header > $@")
genrule(name="headers", outs=["two.h","three.h"], cmd="for f in $(OUTS); do printf multi > $f; done")
hide(name="private_header",src=":header")
hide(name="private_multi",src=":three.h")
export_file(name="public_header",src=":private_header")
export_file(name="public_multi",src=":private_multi")
genrule(name="read_header", srcs=[":public_header"], outs=["read.txt"], cmd="cat $< > $@")
produce(name="private")
export_file(name="public",src=":private")
genrule(name="copied_file", srcs=[":public"], outs=["copy.txt"], cmd="cp $< $@")
flags(name="flags")
generate(name="gen", opts=":flags", report="detail")
alias(name="redirect",actual=":gen")
alias(name="report_alias", actual=":detail")
copy(name="copy", src=":report_alias", out="copied")
consume(name="consumer", src=":gen")
filegroup(name="nested", srcs=[":consumer"])
filegroup(name="debug", srcs=[":gen"],output_group="debug")
filegroup(name="default_files", srcs=[":gen"])
genrule(name="combine",srcs=[":debug"],outs=["combined"],cmd="cat $(SRCS) > $@")
genrule(name="base",srcs=[":gen"],outs=["base.txt"],cmd="cat $< > $@")
genrule(name="both",srcs=[":base",":combine"],outs=["both.txt"],cmd="cat $(SRCS) > $@")
read(name="read", src=":gen", out="info")
sh_binary(name="join", srcs=["join.sh"])
genrule(name="single", srcs=["seed"], outs=["generated"], cmd="cp $< $@")
genrule(name="pair", outs=["selected","unselected"],
        cmd="printf three > $(location :selected); touch $(location :unselected)")
bundle(name="bundle", srcs=["word", ":single", ":selected"], gen=":gen", tool=":join")
relay(name="relay", src=":bundle")
collect(name="collect", src=":relay")
''')

    def invoke(*args, ok=True):
        result = subprocess.run([forge, *args, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline"], capture_output=True,
                                text=True, timeout=60)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip() if ok else result.stderr

    def files(label, *args):
        path = Path(invoke("build", label, *args))
        return {str(p.relative_to(path)): p.read_text() for p in path.rglob("*") if p.is_file()}

    detail = "first,left,right,shared"
    assert files("//:public_header") == {"include/header.h": "header"}
    assert files("//:public_multi") == {"three.h": "multi"}
    assert files("//:read_header") == {"read.txt": "header"}
    assert files("//:public") == {"private.txt": "private"}
    assert files("//:copied_file") == {"copy.txt": "private"}
    assert files("//:flags") == {}
    assert files("//:gen") == {"primary": "main"}
    assert files("//:redirect") == {"primary": "main"}
    assert files("//:detail") == {"detail": detail}
    assert files("//:report_alias") == {"detail": detail}
    assert files("//:copy") == {"copied": detail}
    assert files("//:consumer") == {"main": "ok"}
    assert files("//:nested") == {"main": "ok"}
    actions = json.loads(invoke("aquery", "deps(//:nested)"))
    assert next(a for a in actions if a["label"] == "//:gen")["commands"] == []
    assert "Unused" in invoke("build", "//:consumer", "--output_groups=extra", ok=False)
    assert files("//:consumer") == {"main": "ok"}
    assert files("//:gen", "--output_groups=report") == {"detail": detail}
    assert files("//:gen", "--output_groups=+debug", "--sandbox") == {
        "primary": "main", "detail": detail, "extra/meta": "meta"}
    assert files("//:gen", "--output_groups=+debug,-default") == {"detail": detail, "extra/meta": "meta"}
    assert files("//:gen", "--output_groups=-default") == {}
    assert files("//:debug") == {"detail": detail, "extra/meta": "meta"}
    assert files("//:default_files") == {"primary": "main"}
    assert files("//:combine") == {"combined":detail + "meta"}
    assert files("//:both", "--sandbox") == {"both.txt":"main" + detail + "meta"}
    assert files("//:read") == {"info": "extra/meta"}
    assert files("//:collect", "--sandbox") == {"collected": detail + "onetwothree"}
    (src / "word").write_text("new")
    assert files("//:collect", "--sandbox") == {"collected": detail + "newtwothree"}
    (src / "seed").write_text("seed")
    assert files("//:collect", "--sandbox") == {"collected": detail + "newseedthree"}
    assert invoke("aquery", "deps(//:collect, 1)", "--output=label").splitlines() == [
        "//:collect", "//:gen", "//:join", "//:pair", "//:relay", "//:single"]
    assert invoke("aquery", "deps(//:collect, 1)", "--output=label", "--output_groups=extra").splitlines() == [
        "//:collect", "//:gen", "//:relay"]
    assert "Unused" in invoke("build", "//:collect", "--output_groups=extra", ok=False)
    assert "Unused" in invoke("build", "//:gen", "--output_groups=broken", ok=False)
    assert "missing executable for OptionalTool" in invoke("build", "//:gen", "--output_groups=unavailable", ok=False)
    assert "unknown output group" in invoke("build", "//:gen", "--output_groups=bogus", ok=False)
    graph, = json.loads(invoke("aquery", "//:gen", "--output_groups=report"))
    assert [a["mnemonic"] for a in graph["commands"]] == ["Write", "RunShell"]
print("Output group tests passed")

# A rule may return its original source and produce optional debug files.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "input").write_text("original")
    (src / "rules.bzl").write_text('''
def _split(ctx):
    f = ctx.actions.declare_file("debug")
    ctx.actions.write(f, "symbols")
    return [DefaultInfo(files=depset(ctx.files.srcs)), OutputGroupInfo(debug=depset([f]), sources=depset(ctx.files.srcs))]
split = rule(implementation=_split, attrs={"srcs":attr.label_list()})
''')
    (src / "BUILD").write_text('''
load(":rules.bzl","split")
genrule(name="gen", outs=["made"], cmd="echo generated > $@")
split(name="splitter", srcs=["input", ":gen"])
genrule(name="concat", srcs=[":splitter"], outs=["both"], cmd="cat $(SRCS) > $@")
filegroup(name="symbols", srcs=[":splitter"], output_group="debug")
filegroup(name="original", srcs=[":splitter"], output_group="sources")
''')
    def build(target, *args):
        path = Path(subprocess.check_output([forge, "build", "//:" + target,
            "--src", src, "--cache", src / "cache", "--offline", "--adapters=none", *args], text=True).strip())
        return {f.name:f.read_text() for f in path.rglob("*") if f.is_file()}
    assert build("splitter") == {"input":"original","made":"generated\n"}
    assert build("splitter", "--output_groups=+debug") == {"input":"original","made":"generated\n","debug":"symbols"}
    assert build("splitter", "--output_groups=debug") == {"debug":"symbols"}
    assert build("concat") == {"both":"originalgenerated\n"}
    assert build("symbols") == {"debug":"symbols"}
    assert build("splitter", "--output_groups=sources") == build("original") == {"input":"original","made":"generated\n"}
print("Forwarded defaults with output groups passed")

# A tree selected via an output group keeps its type across filegroups.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text('''
def _tree(ctx):
    out = ctx.actions.declare_directory("tree")
    ctx.actions.run_shell(outputs=[out], arguments=[out.path], command='mkdir -p "$1" && echo value > "$1/data"')
    return [DefaultInfo(files=depset()), OutputGroupInfo(trees=depset([out]))]
tree = rule(implementation=_tree)
def _check(ctx):
    if not ctx.files.src[0].is_directory or not ctx.attr.src.files.to_list()[0].is_directory:
        fail("tree became a regular file")
    out = ctx.actions.declare_file("result")
    ctx.actions.run_shell(inputs=ctx.files.src, outputs=[out], arguments=[ctx.files.src[0].path, out.path], command='cat "$1/data" > "$2"')
    return [DefaultInfo(files=depset([out]))]
check = rule(implementation=_check, attrs={"src":attr.label()})
''')
    (src / "BUILD").write_text('''
load(":rules.bzl", "tree", "check")
tree(name="producer")
filegroup(name="picked", srcs=[":producer"], output_group="trees")
filegroup(name="forwarded", srcs=[":picked"])
check(name="reader", src=":forwarded")
''')
    result = subprocess.check_output([forge, "build", "//:reader", "--adapters=none", "--offline",
                                      "--src", src, "--cache", src / "cache"], text=True)
    assert (Path(result.strip()) / "result").read_text() == "value\n"
print("Forwarded tree artifact tests passed")

# Analysis still needs the provider when no command requests its artifact.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text('''
Data = provider(fields=["text", "artifact"])
def _produce(ctx):
    f = ctx.actions.declare_file("optional")
    ctx.actions.run_shell(outputs=[f], command="echo requested >&2; exit 17", mnemonic="OptionalArtifact")
    return [Data(text="ready", artifact=f), DefaultInfo(files=depset([f]))]
produce = rule(implementation=_produce)
def _consume(ctx):
    data = ctx.attr.dep[Data]
    out = ctx.actions.declare_file(ctx.label.name + ".txt")
    if ctx.attr.copy_file:
        ctx.actions.run_shell(inputs=[data.artifact], outputs=[out], arguments=[data.artifact.path, out.path], command='cp "$1" "$2"')
    else:
        ctx.actions.write(out, data.text)
    return [DefaultInfo(files=depset([out]))]
consume = rule(implementation=_consume, attrs={"dep":attr.label(), "copy_file":attr.bool()})
''')
    (src / "BUILD").write_text('''
load(":rules.bzl", "produce", "consume")
produce(name="dep")
consume(name="metadata", dep=":dep")
consume(name="artifact", dep=":dep", copy_file=True)
''')
    cmd = [forge, "build", "--adapters=none", "--offline", "--src", src, "--cache", src / "cache"]
    path = subprocess.check_output([*cmd, "//:metadata"], text=True).strip()
    assert (Path(path) / "metadata.txt").read_text() == "ready"
    result = subprocess.run([*cmd, "//:artifact"], capture_output=True, text=True)
    assert result.returncode and "OptionalArtifact" in result.stderr, result
print("Provider-only execution dependency tests passed")

# Validation stamps are implicit build requirements, even behind a provider
# edge. They must never appear among the package's ordinary outputs.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text('''
Tag = provider(fields=["value"])
def _check(ctx):
    stamp = ctx.actions.declare_file(ctx.label.name + ".stamp")
    ctx.actions.run_shell(inputs=[ctx.file.src], outputs=[stamp], mnemonic="ValidatePayload",
                          arguments=[ctx.file.src.path, stamp.path], command='grep -qx valid "$1" && touch "$2"')
    return [Tag(value="payload"), DefaultInfo(files=depset([ctx.file.src])),
            OutputGroupInfo(_validation=depset([stamp]))]
check = rule(implementation=_check, attrs={"src":attr.label(allow_single_file=True)})
def _consumer(ctx):
    out = ctx.actions.declare_file("result")
    ctx.actions.write(out, ctx.attr.dep[Tag].value)
    return [DefaultInfo(files=depset([out]))]
consumer = rule(implementation=_consumer, attrs={"dep":attr.label()})
''')
    (src / "BUILD").write_text('''
load(":rules.bzl", "check", "consumer")
check(name="gate", src="input")
consumer(name="package", dep=":gate")
''')
    cmd = [forge, "build", "--adapters=none", "--offline", "--src", src, "--cache", src / "cache"]
    (src / "input").write_text("valid\n")
    for label in ["//:gate", "//:package"]:
        path = Path(subprocess.check_output([*cmd, label], text=True).strip())
        assert not list(path.rglob("*.stamp"))
        assert (path / ("result" if label == "//:package" else "input")).is_file()
    (src / "input").write_text("invalid\n")
    for label in ["//:gate", "//:package"]:
        result = subprocess.run([*cmd, label], text=True, capture_output=True)
        assert result.returncode and "ValidatePayload" in result.stderr, result
print("Transitive validation tests passed")
