"""Provider-only aspects follow the selected edges without leaking to other attributes."""
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('module(name="example")\nregister_toolchains("//:registered")')
    (src / "input.txt").write_text("data")
    (src / "metadata.bzl").write_text('''
Tag = provider(fields=["text"])
Collected = provider(fields=["tags"])
def _tool(ctx):
    return [platform_common.ToolchainInfo(text="ready")]
tool = rule(implementation=_tool)
def _node(ctx):
    out = ctx.actions.declare_file(ctx.label.name + ".meta")
    ctx.actions.write(out, ctx.attr.text)
    return [Tag(text=ctx.attr.text), OutputGroupInfo(first=depset([out]))]
node = rule(implementation=_node, attrs={"text":attr.string(), "deps":attr.label_list(), "other":attr.label()})

def _visit(target, ctx):
    if ctx.attr._input.label.name != "input.txt" or ctx.file._input.basename != "input.txt":
        fail("bad private aspect dependency")
    if len(target.actions) != 1 or target.actions[0].mnemonic != "Write":
        fail("bad aspect action list")
    if [f.basename for f in target.actions[0].outputs.to_list()] != [ctx.label.name + ".meta"]:
        fail("bad aspect action outputs")
    if ctx.toolchains["//:kind"].text != "ready" or ctx.toolchains[Label("//:kind")].text != "ready":
        fail("missing aspect toolchain")
    direct = [target[Tag].text]
    transitive = []
    for name in dir(ctx.rule.attr):
        attr = getattr(ctx.rule.attr, name)
        for dep in (attr if type(attr) == "list" else [attr]):
            if type(dep) == "Target" and Collected in dep:
                transitive.append(dep[Collected].tags)
    return [Collected(tags=depset(direct, transitive=transitive)), OutputGroupInfo(second=target.actions[0].outputs.to_list())]
collect = aspect(implementation=_visit, fragments=["cpp", "apple"], attrs={"_input":attr.label(default=":input.txt",allow_single_file=True)}, toolchains=["//:kind"], required_providers=[[Tag]], attr_aspects=["deps"], provides=[Collected])

def _report(ctx):
    if hasattr(ctx.attr, "_input") or any([k.startswith("_forge_aspect_input_") for k in dir(ctx.attr)]):
        fail("aspect attribute leaked")
    if "//:kind" in ctx.toolchains:
        fail("aspect toolchain leaked to rule")
    groups = ctx.attr.target[OutputGroupInfo]
    if groups.first.to_list() != groups.second.to_list() or hasattr(ctx.attr.unrelated[OutputGroupInfo], "second"):
        fail("bad aspect output groups")
    if Collected in ctx.attr.unrelated:
        fail("leaked provider")
    ctx.actions.write(ctx.outputs.out, ",".join(ctx.attr.target[Collected].tags.to_list()))
report = rule(implementation=_report, attrs={
    "target": attr.label(aspects=[collect]),
    "unrelated": attr.label(),
    "out": attr.output(),
})
''')
    (src / "BUILD").write_text('''
load(":metadata.bzl", "node", "report", "tool")
toolchain_type(name="kind")
tool(name="implementation")
toolchain(name="registered", toolchain_type=":kind", toolchain=":implementation")
node(name="leaf", text="leaf")
node(name="skipped", text="ignored")
filegroup(name="plain", srcs=[])
node(name="middle", text="middle", deps=[":leaf", ":plain"])
node(name="top", text="top", deps=[":middle",":leaf"], other=":skipped")
report(name="licenses",target=":top",unrelated=":top",out="collected")
''')
    cmd = [forge, "build", "//:licenses", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd, text=True).strip())
    assert (result / "collected").read_text() == "leaf,middle,top"
    # Propagated providers must survive multiple batches of aspect nodes.
    with (src / "BUILD").open("a") as out:
        previous = "leaf"
        for i in range(135):
            out.write(f'node(name="more{i}",text="{i}",deps=[":{previous}"])\n')
            previous = f"more{i}"
        out.write(f'report(name="large",target=":{previous}",unrelated=":top",out="large.txt")\n')
    large = Path(subprocess.check_output([*cmd[:2], "//:large", *cmd[3:]], text=True).strip())
    assert (large / "large.txt").read_text().split(",") == ["leaf", *map(str, range(135))]
    bzl = src / "metadata.bzl"
    bzl.write_text(bzl.read_text().replace('attr_aspects=["deps"]', 'attr_aspects=["*"]'))
    result = Path(subprocess.check_output(cmd, text=True).strip())
    assert (result / "collected").read_text() == "leaf,middle,ignored,top"
print("Transitive aspect tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "metadata.bzl").write_text('''
Tag = provider(fields=["text"])
Result = provider(fields=["values"])
def _license(ctx):
    return [Tag(text=ctx.attr.text)]
license_rule = rule(implementation=_license, attrs={"text":attr.string()})
def _collect(target, ctx):
    direct = [dep[Tag].text for dep in getattr(ctx.rule.attr, "package_metadata", []) if Tag in dep]
    return [Result(values=direct)]
licenses = aspect(implementation=_collect, attr_aspects=["*"])
def _report(ctx):
    ctx.actions.write(ctx.outputs.out, ",".join([v for dep in ctx.attr.srcs for v in dep[Result].values]))
report = rule(implementation=_report, attrs={
    "srcs": attr.label_list(aspects=[licenses]),
    "out": attr.output(),
})
''')
    (src / "BUILD").write_text('''
load(":metadata.bzl", "report", "license_rule")
package(default_package_metadata=[":default"])
license_rule(name="default", text="first", package_metadata=[])
license_rule(name="extra", text="second", package_metadata=[])
filegroup(name="included")
filegroup(name="overridden",package_metadata=[":extra"])
filegroup(name="ignored",package_metadata=[])
report(name="report",srcs=[":included",":overridden",":ignored"],out="metadata")
''')
    cmd = [forge, "build", "//:report", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd, text=True).strip())
    assert (result / "metadata").read_text() == "first,second"
print("Package metadata tests passed")

# Distinct target applications may declare the same basename. The consumer
# must see the real files and run after the actions that create them.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text("""
Notes = provider(fields=["files"])
def _notes(target, ctx):
    if ctx.build_file_path != "BUILD" or ctx.rule.files.srcs:
        fail("bad aspect rule context")
    marker = ctx.actions.declare_file("name.txt")
    ctx.actions.write(marker, ctx.label.name + "\\n")
    return [Notes(files=depset([marker], transitive=[d[Notes].files for d in ctx.rule.attr.srcs]))]
notes = aspect(implementation=_notes, attr_aspects=["srcs"])
def _summary(ctx):
    if ctx.build_file_path != "BUILD" or ctx.fragments.proto.experimental_protoc_opts != []:
        fail("bad build file", ctx.build_file_path)
    files = ctx.attr.target[Notes].files.to_list()
    ctx.actions.run_shell(inputs=files, outputs=[ctx.outputs.out],
        arguments=[ctx.outputs.out] + files, command='dest=$1; shift; cat "$@" > "$dest"')
summary = rule(implementation=_summary, attrs={"target":attr.label(aspects=[notes]), "out":attr.output()})
""")
    (src / "BUILD").write_text('''load(":rules.bzl", "summary")
filegroup(name="one", srcs=[])
filegroup(name="two", srcs=[":one"])
summary(name="summary", target=":two", out="result")
''')
    cmd = [forge, "build", "//:summary", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd, text=True).strip())
    assert (result / "result").read_text() == "one\ntwo\n"
    # The same action-producing aspect reaches :one both directly and
    # transitively. Both users must see the same generated File identity.
    with (src / "rules.bzl").open("a") as f:
        f.write('''
def _forward_notes(ctx):
    return [ctx.attr.target[Notes]]
forward_notes = rule(implementation=_forward_notes, attrs={"target":attr.label(aspects=[notes])})
def _compare(ctx):
    files = depset(transitive=[d[Notes].files for d in ctx.attr.deps]).to_list()
    if len(files) != 2:
        fail("duplicated aspect outputs", files)
    ctx.actions.run_shell(inputs=files, outputs=[ctx.outputs.out],
        arguments=[ctx.outputs.out] + files, command='dest=$1; shift; cat "$@" > "$dest"')
compare = rule(implementation=_compare, attrs={"deps":attr.label_list(), "out":attr.output()})
''')
    with (src / "BUILD").open("a") as f:
        f.write('''
load(":rules.bzl", "forward_notes", "compare")
forward_notes(name="leaf", target=":one")
forward_notes(name="parent", target=":two")
compare(name="compare", deps=[":leaf", ":parent"], out="joined")
compare(name="reverse", deps=[":parent", ":leaf"], out="reverse-joined")
''')
    for target, output in [("compare", "joined"), ("reverse", "reverse-joined")]:
        cmd[2] = "//:" + target
        root = Path(subprocess.check_output(cmd, text=True).strip())
        assert sorted((root / output).read_text().splitlines()) == ["one", "two"]
print("Aspect action dependencies passed")
