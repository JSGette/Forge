"""Resolve named groups independently and validate action bindings."""
import json
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('''module(name="example")
register_execution_platforms("//:first", "//:second")
register_toolchains("//:all")
''')
    (src / "defs.bzl").write_text('''
def _flavor(ctx):
    return [config_common.FeatureFlagInfo(value="standard" if ctx.build_setting_value == "auto" else ctx.build_setting_value)]
flavor = rule(implementation=_flavor, build_setting=config.string(flag=True))
def _tool(ctx):
    return [platform_common.ToolchainInfo(text=ctx.attr.text)]
tool = rule(implementation=_tool, attrs={"text":attr.string()})
def _emit(ctx):
    special = ctx.exec_groups["link"].toolchains
    if special["//:optional"] != None:
        fail("unexpected toolchain")
    text = ctx.toolchains["//:type"].text + special["//:type"].text
    ctx.actions.run_shell(
        outputs=[ctx.outputs.out], command="printf " + text + " > " + ctx.outputs.out.path,
        exec_group=ctx.attr.group, toolchain=ctx.attr.ty,
    )
emit = rule(implementation=_emit, attrs={
    "out":attr.output(), "group":attr.string(default="link"), "ty":attr.string(default="//:type"),
}, toolchains=["//:type"], exec_groups={
    "link":exec_group(toolchains=[
        "//:type", config_common.toolchain_type("//:optional", mandatory=False),
    ], exec_compatible_with=["//:two"]),
})
def _empty(ctx):
    values = [str(ctx.target_platform_has_constraint(c[platform_common.ConstraintValueInfo])) for c in ctx.attr.constraints]
    ctx.actions.write(ctx.outputs.out, ",".join(values))
empty = rule(implementation=_empty, attrs={"out":attr.output(), "constraints":attr.label_list()},
             exec_groups={"empty":exec_group(exec_compatible_with=["//:two"])})
''')
    graph = src / "graph.json"
    build = src / "BUILD"
    declarations = '''
load(":defs.bzl","emit","tool","empty","flavor")
flavor(name="flavor", build_setting_default="auto")
config_setting(name="standard",flag_values={":flavor":"standard"})
alias(name="default_flavor",actual=":standard")
constraint_setting(name="setting")
constraint_value(name="one",constraint_setting=":setting")
constraint_value(name="two",constraint_setting=":setting")
alias(name="alias_one",actual=":one")
platform(name="first",constraint_values=[":one"])
platform(name="second",constraint_values=[":two"])
toolchain_type(name="type")
toolchain_type(name="optional")
tool(name="a",text="A")
tool(name="b",text="B")
toolchain(name="reg_a",toolchain_type=":type",toolchain=":a",target_settings=[":default_flavor"],exec_compatible_with=[":alias_one"])
toolchain(name="reg_b",toolchain_type=":type",toolchain=":b",exec_compatible_with=[":two"])
emit(name="good",out="result")
emit(name="bad",out="bad.txt",group="absent")
emit(name="wrong",out="wrong.txt",ty="//:wrong")
empty(name="plain",out="simple",constraints=[":one",":two"])
'''
    build.write_text(declarations)
    def run(target, error=None, *flags):
        p = subprocess.run([forge, "build", "//:" + target, "--src", src, "--cache", src / "cache",
                            "--offline", "--adapters=none", "--dump", graph, *flags], capture_output=True, text=True)
        if error:
            assert p.returncode and error in p.stderr, p
        else:
            assert p.returncode == 0, p
            return Path(p.stdout.strip())
    assert (run("good") / "result").read_text() == "AB"
    data = json.loads(graph.read_text())
    selected = data["toolchains"]["//:good"]
    assert selected["execution_platform"] == "//:first"
    assert selected["exec_groups"]["link"]["execution_platform"] == "//:second"
    step = next(a for a in data["actions"].values() if a["label"] == "//:good")["commands"][0]
    assert step["execution_platform"] == "//:second" and step["exec_group"] == "link"
    assert (run("plain") / "simple").read_text() == "False,False"
    assert (run("plain", None, "--platforms=//:second") / "simple").read_text() == "False,True"
    # The same registration alias can match one configuration and miss another.
    with (src / "defs.bzl").open("a") as out:
        out.write('''
def _set_flavor(settings, attr):
    return {"//:flavor": attr.variant}
_set = transition(implementation=_set_flavor, inputs=[], outputs=["//:flavor"])
def _pick(ctx):
    ctx.actions.write(ctx.outputs.out, ctx.toolchains["//:type"].text)
pick = rule(implementation=_pick, cfg=_set, toolchains=["//:type"],
            attrs={"variant":attr.string(), "out":attr.output()})
''')
    build.write_text('load(":defs.bzl","pick")\n' + declarations + '''
pick(name="auto_pick",variant="auto",out="auto.txt")
pick(name="other_pick",variant="other",out="other.txt")
filegroup(name="picks",srcs=[":auto_pick",":other_pick"])
''')
    picks = run("picks")
    assert (picks / "auto.txt").read_text() == "A"
    assert (picks / "other.txt").read_text() == "B"
    # ConstraintValueInfo exposes canonical Starlark labels for external values.
    dep = src / "hardware"
    dep.mkdir()
    (dep / "MODULE.bazel").write_text('module(name="hardware",version="1.0")')
    (dep / "BUILD").write_text('constraint_setting(name="chip")\nconstraint_value(name="x",constraint_setting=":chip")')
    module = src / "MODULE.bazel"
    module.write_text(module.read_text() + '''
bazel_dep(name="hardware",version="1.0",repo_name="hw")
local_path_override(module_name="hardware",path="hardware")
''')
    build.write_text(declarations + '''
platform(name="external",constraint_values=["@hw//:x"])
empty(name="external_probe",out="detected",constraints=["@hw//:x",":two"])
''')
    assert (run("external_probe", None, "--platforms=//:external") / "detected").read_text() == "True,False"
    run("bad", "unknown execution group absent")
    run("wrong", "not declared in execution group link")
    build.write_text(declarations.replace('name="second",constraint_values=[":two"]', 'name="second",constraint_values=[]'))
    run("good", "execution group link")
    # Once all required and optional types are bound, subsequent registrations
    # cannot affect the chosen execution platform or toolchains.
    build.write_text(declarations)
    (src / "MODULE.bazel").write_text((src / "MODULE.bazel").read_text() + 'register_toolchains("//unused:all")\n')
    (src / "unused").mkdir()
    (src / "unused/BUILD").write_text('fail("unexpected toolchain resolution")')
    (src / "defs.bzl").write_text((src / "defs.bzl").read_text().replace('config_common.toolchain_type("//:optional", mandatory=False),', '').replace('if special["//:optional"] != None:', 'if "//:optional" in special:'))
    assert (run("good") / "result").read_text() == "AB"

    # Toolchain implementations can consume generated files, retain a depset
    # provider, and require a second toolchain of their own.
    with (src / "defs.bzl").open("a") as out:
        out.write("""
def _chain(ctx):
    return [platform_common.ToolchainInfo(files=depset(ctx.files.source), text=ctx.toolchains["//:type"].text)]
chain=rule(implementation=_chain, attrs={"source":attr.label()}, toolchains=["//:type"])
def _consume(ctx):
    tc=ctx.toolchains["//:chain_type"]
    item=tc.files.to_list()[0]
    ctx.actions.run_shell(inputs=[item],outputs=[ctx.outputs.out],command="cat " + item.path + " > " + ctx.outputs.out.path + " && printf " + tc.text + " >> " + ctx.outputs.out.path)
consume=rule(implementation=_consume, attrs={"out":attr.output()}, toolchains=["//:chain_type"])
""")
    with build.open("a") as out:
        out.write("""
load(":defs.bzl","chain","consume")
toolchain_type(name="chain_type")
alias(name="type_alias",actual=":chain_type")
genrule(name="gen",outs=["generated"],cmd="printf tool > $@")
chain(name="nested",source=":gen")
alias(name="chain_alias",actual=":nested")
toolchain(name="chain_reg",toolchain_type=":type_alias",toolchain=":chain_alias")
consume(name="use_generated",out="combined")
""")
    assert (run("use_generated") / "combined").read_text() == "toolA"
print("Execution group tests passed")

# The declaring module uses its self-name. Only the public alias is visible
# from the BUILD file instantiating the rule.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    dep = src / "dep"
    dep.mkdir()
    (src / "MODULE.bazel").write_text('''module(name="example")
bazel_dep(name="tool_rules",version="1.0",repo_name="public")
local_path_override(module_name="tool_rules",path="dep")
register_toolchains("@public//:registration")
''')
    (dep / "MODULE.bazel").write_text('module(name="tool_rules",version="1.0",repo_name="internal")')
    (dep / "defs.bzl").write_text('''
TYPE = "@internal//:compiler"
TYPE_LABEL = Label(TYPE)
def _tool(ctx):
    return [platform_common.ToolchainInfo(text="ready")]
tool = rule(implementation=_tool)
def _emit(ctx):
    if ctx.toolchains["//:compiler"].text != "ready":
        fail("missing local toolchain key")
    if Label(TYPE) != TYPE_LABEL or Label(":compiler") != TYPE_LABEL:
        fail("analysis label must use the declaring repository")
    if ctx.package_relative_label(":alias_check") != ctx.label:
        fail("expected instantiating package")
    if ctx.toolchains[TYPE].text != ctx.exec_groups["link"].toolchains[TYPE_LABEL].text:
        fail("mismatched type labels")
    ctx.actions.run_shell(outputs=[ctx.outputs.out], command="printf ready > $1",
                          arguments=[ctx.outputs.out.path], exec_group="link", toolchain=TYPE_LABEL)
emit = rule(implementation=_emit, attrs={"out":attr.output()}, toolchains=[TYPE],
            exec_groups={"link":exec_group(toolchains=[TYPE])})
''')
    (dep / "BUILD").write_text('''
load(":defs.bzl","tool")
toolchain_type(name="compiler")
tool(name="impl")
toolchain(name="registration",toolchain_type=":compiler",toolchain=":impl")
''')
    (src / "BUILD").write_text('''
load("@public//:defs.bzl","emit")
emit(name="alias_check",out="result")
''')
    out = Path(subprocess.check_output([forge, "build", "//:alias_check", "--src", src,
                                       "--cache", src / "cache", "--offline", "--adapters=none"], text=True).strip())
    assert (out / "result").read_text() == "ready"
print("Toolchain declaration repository mapping passed")
