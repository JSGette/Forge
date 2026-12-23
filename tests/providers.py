"""Preserve provider identity across modules and resolve a transitioned toolchain."""
import json
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('module(name="example")\nregister_toolchains("//:all")')
    (src / "producer.bzl").write_text('''
Text = provider(fields=["value"])
def _make(ctx):
    ctx.actions.write(ctx.outputs.out, "source")
    return [Text(value="hello")]
make = rule(implementation=_make,attrs={"out":attr.output()})
''')
    (src / "consumer.bzl").write_text('''
load(":producer.bzl","Text")
def _tool(ctx):
    return [platform_common.ToolchainInfo(text=ctx.attr.text)]
tool = rule(implementation=_tool,attrs={"text":attr.string()})
def _arm(settings, attr):
    return {"//command_line_option:platforms": ["//:arm"]}
shift = transition(implementation=_arm,inputs=["//command_line_option:platforms"],outputs=["//command_line_option:platforms"])
def _combine(ctx):
    value = ctx.attr.src[Text].value + ctx.toolchains["//:type"].text
    ctx.actions.write(ctx.outputs.out, value)
combine = rule(implementation=_combine,attrs={"src":attr.label(),"out":attr.output()},cfg=shift,toolchains=["//:type"])
''')
    (src / "BUILD").write_text('''
load(":producer.bzl","make")
load(":consumer.bzl","combine","tool")
platform(name="arm",constraint_values=["@platforms//cpu:aarch64"])
platform(name="intel",constraint_values=["@platforms//cpu:x86_64"])
toolchain_type(name="type")
tool(name="amd",text=" intel")
tool(name="aarch",text=" arm")
config_setting(name="intel_target",constraint_values=["@platforms//cpu:x86_64"])
toolchain(name="a",toolchain_type=":type",toolchain=":amd",target_settings=[":intel_target"])
toolchain(name="b",toolchain_type=":type",toolchain=":aarch",target_compatible_with=["@platforms//cpu:aarch64"])
make(name="input",out="input.txt")
combine(name="out",src=":input",out="result")
''')
    cmd = [forge, "build", "//:out", "--src", src, "--cache", src / "cache",
           "--platforms=//:intel", "--dump", src / "graph"]
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "result").read_text() == "hello arm"
    graph = json.loads((src / "graph").read_text())
    assert graph["toolchains"]["//:out"]["target_platform"] == "//:arm"

    # A linked package can appear without changing the registered directory.
    override = src / "overrides" / "preferred"
    override.mkdir(parents=True)
    marker = src / "registration"
    (override / "BUILD.bazel").symlink_to(marker)
    cmd.append("--extra_toolchains=//overrides/...")
    def result():
        return (Path(subprocess.check_output(cmd, text=True).strip()) / "result").read_text()

    assert result() == "hello arm"
    marker.write_text('''
load("//:consumer.bzl", "tool")
tool(name="override", text=" preferred")
toolchain(name="chosen", toolchain_type="//:type", toolchain=":override")
''')
    assert result() == "hello preferred"
    marker.unlink()
    assert result() == "hello arm"
print("Provider and transition tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('module(name="example")')
    (src / "defs.bzl").write_text('''
def _initialize(text):
    return {"text": "configured-" + text}
Info, raw_info = provider(fields=["text"], init=_initialize)
def _setting(ctx):
    return [Info(ctx.build_setting_value)]
setting = rule(implementation=_setting, build_setting=config.string(flag=True))
def _out(ctx):
    if ctx.toolchains["//:optional"] != None:
        fail("unexpected toolchain")
    ctx.actions.write(ctx.outputs.out, ctx.attr.src[Info].text + raw_info(text="-raw").text)
out = rule(implementation=_out, attrs={"src":attr.label(), "out":attr.output()},
           toolchains=[config_common.toolchain_type("//:optional", mandatory=False)])
''')
    (src / "BUILD").write_text('''
load(":defs.bzl", "setting", "out")
toolchain_type(name="optional")
setting(name="flag", build_setting_default="value")
out(name="out", src=":flag", out="result")
''')
    cmd = [forge, "build", "//:out", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "result").read_text() == "configured-value-raw"
    defs = src / "defs.bzl"
    defs.write_text(defs.read_text().replace("mandatory=False", "mandatory=True"))
    failed = subprocess.run(cmd, text=True, capture_output=True)
    assert failed.returncode and "no compatible toolchains" in failed.stderr, failed
print("Settings, provider constructors and optional toolchain tests passed")

# A macro loaded from a dependency retains its defining repository on labels
# and can remove a mandatory inherited attribute before forwarding the rest.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    dep = src / "dep"
    dep.mkdir()
    (src / "MODULE.bazel").write_text('''module(name="example")
bazel_dep(name="fixture",version="1")
local_path_override(module_name="fixture",path="dep")
''')
    (dep / "MODULE.bazel").write_text('module(name="fixture",version="1")')
    (dep / "BUILD").write_text('exports_files(["value.py","other.txt"])')
    (dep / "value.py").write_text("dep")
    (dep / "other.txt").write_text("ignored")
    (dep / "defs.bzl").write_text(r'''
def _impl(ctx):
    files = coverage_common.instrumented_files_info(ctx, source_attributes=["srcs"], extensions=["py"])
    if not py_internal.regex_match("módulo", "(?U)\\w+") or py_internal.regex_match("bad.name", "(?U)\\w+"):
        fail("bad module match")
    ctx.actions.write(ctx.outputs.out, ctx.attr.text + files.instrumented_files.to_list()[0].basename)
base = rule(implementation=_impl, attrs={
    "srcs": attr.label_list(mandatory=True),
    "text": attr.string(mandatory=True),
    "out": attr.output(mandatory=True),
})
_INPUTS = [Label("//:value.py"), Label(":other.txt")]
def _wrapped(name, visibility, tags, **kw):
    base(name=name, srcs=_INPUTS, **kw)
wrapped = macro(implementation=_wrapped, inherit_attrs=base, attrs={"srcs":None})
''')
    (src / "BUILD").write_text('''load("@fixture//:defs.bzl","wrapped")
wrapped(name="output", text="selected-", out="result")
''')
    cmd = [forge, "build", "//:output", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "result").read_text() == "selected-value.py"
print("External macro inheritance tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "downloaded").write_text("archive")
    (src / "other").write_text("extra")
    (src / "defs.bzl").write_text('''
def _rename(ctx):
    if ctx.attr.selected["primary"] != ctx.attr.src:
        fail("string-keyed label identity lost")
    if ctx.attr.renames[ctx.attr.src] != "dd_traps_db.json.gz":
        fail("label identity lost")
    for target, name in ctx.attr.renames.items():
        if DefaultInfo not in target or type(target) != "Target":
            fail("missing file provider")
        source = target[DefaultInfo].files.to_list()[0]
        dest = ctx.actions.declare_file(name)
        ctx.actions.expand_template(template=source, output=dest, substitutions={})
rename = rule(implementation=_rename, attrs={"src":attr.label(), "selected":attr.string_keyed_label_dict(), "renames":attr.label_keyed_string_dict()})
''')
    (src / "BUILD").write_text('''
load(":defs.bzl", "rename")
rename(name="bundle", src=":downloaded", selected={"primary":"downloaded"}, renames={"other":"second", "downloaded":"dd_traps_db.json.gz"})
''')
    cmd = [forge, "build", "//:bundle", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "dd_traps_db.json.gz").read_text() == "archive"
    assert (out / "second").read_text() == "extra"
print("Label-keyed attribute tests passed")

# A packaging rule can return existing files in DefaultInfo. Both source
# and generated files must remain available through further wrapper rules.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "input").write_text("one")
    (src / "defs.bzl").write_text('''
def _forward(ctx):
    return [DefaultInfo(files=depset(ctx.files.srcs))]
forward = rule(implementation=_forward, attrs={"srcs":attr.label_list()})
''')
    (src / "BUILD").write_text('''
load(":defs.bzl", "forward")
genrule(name="generated", outs=["made"], cmd="printf two > $@")
forward(name="first", srcs=["input",":generated"])
forward(name="next", srcs=[":first"])
genrule(name="result", srcs=[":next"], outs=["final"], cmd="cat $(SRCS) > $@")
''')
    def build(target):
        return Path(subprocess.check_output([forge, "build", "//:" + target, "--src", src,
                    "--cache", src / "cache", "--offline", "--adapters=none"], text=True).strip())
    out = build("next")
    assert (out / "input").read_text() == "one"
    assert (out / "made").read_text() == "two"
    assert (build("result") / "final").read_text() == "onetwo"
    (src / "input").write_text("three")
    assert (build("result") / "final").read_text() == "threetwo"
print("Forwarded default file tests passed")

# Cross-platform rule modules inspect the Java API and bind Objective-C
# helpers at load time, including on hosts with no Apple toolchain.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "defs.bzl").write_text('''
sdk = apple_common.apple_toolchain()
legacy = java_common.internal_DO_NOT_USE().google_legacy_api_enabled()
def _check(ctx):
    if legacy:
        fail("unexpected Google legacy API")
    ctx.actions.write(ctx.outputs.out, sdk.sdk_dir() if ctx.attr.apple else "linux")
check = rule(implementation=_check, attrs={"apple":attr.bool(), "out":attr.output()})
''')
    (src / "BUILD").write_text('''
load(":defs.bzl", "check")
check(
\tname="linux",
\tout="platform",
)
check(name="apple", apple=True, out="sdk")
''')
    cmd = [forge, "build", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output(cmd + ["//:linux"], text=True).strip())
    assert (out / "platform").read_text() == "linux"
    failed = subprocess.run(cmd + ["//:apple"], text=True, capture_output=True)
    assert failed.returncode and "Apple SDK paths are unsupported" in failed.stderr, failed
print("Cross-platform rule loading tests passed")

# Computed defaults receive the declared attributes by name, including
# implicit booleans. Explicit values take precedence over the callback.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules").mkdir()
    (src / "rules" / "data").write_text("private")
    (src / "rules" / "BUILD").write_text('exports_files(["data"])')
    (src / "rules" / "defs.bzl").write_text('''
def _default(enabled, name, tags):
    if (name, tags) not in [("a", []), ("b", ["manual"])]:
        fail("bad implicit attributes", name, tags)
    return "on" if enabled else "off"
def _impl(ctx):
    ctx.actions.write(ctx.outputs.out, ctx.attr.msg + ":" + ctx.file._data.basename)
check = rule(implementation=_impl, attrs={
    "enabled": attr.bool(),
    "msg": attr.string(default=_default),
    "_data": attr.label(default=":data"),
    "out": attr.output(),
})
''')
    (src / "BUILD").write_text('''
load("//rules:defs.bzl", "check")
check(name="a", out="one")
check(name="b", out="two", enabled=True, tags=["manual"])
check(name="c", out="three", msg="manual")
''')
    for target, path, value in [("a", "one", "off"), ("b", "two", "on"), ("c", "three", "manual")]:
        result = subprocess.check_output([forge, "build", "//:" + target, "--src", src,
                    "--cache", src / "cache", "--offline", "--adapters=none"], text=True)
        assert (Path(result.strip()) / path).read_text() == value + ":data"
print("Computed attribute tests passed")

# A generated output label can be a prerequisite even when the generating
# rule has no explicit attr.output parameter.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "defs.bzl").write_text('''
def _bundle(ctx):
    ctx.actions.write(ctx.outputs.archive, "content")
bundle = rule(implementation=_bundle, outputs={"archive": "%{name}_deploy.jar"})
''')
    (src / "BUILD").write_text('''
load(":defs.bzl", "bundle")
bundle(name="tool")
genrule(name="out",srcs=[":tool_deploy.jar"],outs=["result"],cmd="cat $(SRCS) > $@")
''')
    result = subprocess.check_output([forge, "build", "//:out", "--src", src,
                    "--cache", src / "cache", "--offline", "--adapters=none"], text=True)
    assert (Path(result.strip()) / "result").read_text() == "content"
print("Implicit rule output tests passed")

# Legacy macro libraries distinguish Label values from string flag names
# and inspect callable names before creating their own rules.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "macros.bzl").write_text('''
def legacy(name):
    native.genrule(name=name, outs=["done"], cmd="printf ok > $@")
''')
    (src / "defs.bzl").write_text('''
load(":macros.bzl", "legacy")
def _unused(settings, attr):
    fail("transition should not be evaluated during package loading")
shift = transition(implementation=_unused, inputs=["//:flag"], outputs=["//:flag"])
def _impl(ctx):
    return []
other = rule(implementation=_impl, cfg=shift)
def emit(name):
    value = Label("@other_repo//pkg:setting")
    if type(value) != "Label" or type(value) == type("strip") or value.repo_name != "other_repo":
        fail("bad label")
    if value.workspace_root != "external/other_repo" or Label("//pkg:local").workspace_root != "":
        fail("bad workspace root")
    if value.package != "pkg" or value.name != "setting" or str(value) != "@other_repo//pkg:setting":
        fail("bad label fields")
    if not str(legacy).startswith("<function legacy from ") or str("text") != "text":
        fail("bad function name " + str(legacy))
    legacy(name)
''')
    (src / "BUILD").write_text('load(":defs.bzl", "emit", "other")\nemit(name="ready")\nother(name="pending")')
    cmd = [forge, "build", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd + ["//:ready"], text=True).strip())
    assert (result / "done").read_text() == "ok"
    pending = subprocess.run(cmd + ["//:pending"], text=True, capture_output=True)
    assert pending.returncode and "unsupported configuration transition" in pending.stderr, pending
print("Legacy macro and transition loading tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "flag.bzl").write_text('''
def _impl(ctx):
    if type(ctx.build_setting_value) != "bool" or ctx.build_setting_value != (ctx.attr.name == "on"):
        fail("expected normalized boolean flag")
    return []
flag = rule(implementation=_impl, build_setting=config.bool(flag=True))
''')
    build = src / "BUILD"
    build.write_text('''load(":flag.bzl","flag")
flag(name="off", build_setting_default=0)
flag(name="on", build_setting_default=1)
filegroup(name="flags", srcs=[":off",":on"])
''')
    cmd = [forge, "build", "//:flags", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    subprocess.run(cmd, check=True)
    build.write_text(build.read_text().replace("default=1", "default=2"))
    bad = subprocess.run(cmd, capture_output=True, text=True)
    assert bad.returncode and "expected bool build_setting_default" in bad.stderr, bad
print("Boolean build setting tests passed")
