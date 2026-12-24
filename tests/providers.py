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
    original = Text(value="hello")
    fields = {k: getattr(original, k) for k in dir(original)}
    if fields != {"value": "hello"} or dir(struct(_private=1)) != ["_private"]:
        fail("bad reflected fields", fields)
    return [Text(**fields)]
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
    if ctx.attr.platform[platform_common.PlatformInfo].label != ctx.attr.platform.label:
        fail("platform provider has wrong label")
    value = ctx.attr.src[Text].value + ctx.toolchains["//:type"].text
    ctx.actions.write(ctx.outputs.out, value)
combine = rule(implementation=_combine,attrs={"platform":attr.label(default=":arm", providers=[platform_common.PlatformInfo]),"src":attr.label(),"out":attr.output()},cfg=shift,toolchains=["//:type"])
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
    (dep / "owner.bzl").write_text("""
Owner = provider(fields=["label"])
def _owner(ctx):
    if ctx.label.workspace_root != "external/" + ctx.label.repo_name:
        fail("bad canonical workspace root", ctx.label.workspace_root)
    artifact = ctx.actions.declare_file("generated")
    if artifact.root.path != ctx.bin_dir.path or artifact.owner.workspace_root != ctx.label.workspace_root:
        fail("mismatched external file roots")
    if artifact.path != ctx.bin_dir.path + "/" + ctx.label.workspace_root + "/generated":
        fail("bad external execution path", artifact.path)
    if not artifact.short_path.startswith(ctx.label.workspace_root.replace("external/", "../") + "/"):
        fail("invalid external short path")
    ctx.actions.write(artifact, "test")
    return [Owner(label=ctx.label), DefaultInfo(files=depset())]
owner = rule(implementation=_owner)
""")
    (dep / "BUILD").write_text('''load(":owner.bzl", "owner")
owner(name="library")
alias(name="indirect", actual=":library")
exports_files(["value.py","other.txt"])''')
    (dep / "value.py").write_text("dep")
    (dep / "other.txt").write_text("ignored")
    (dep / "defs.bzl").write_text(r'''
load(":owner.bzl", "Owner")
def _impl(ctx):
    library = ctx.attr._library
    if library.label != library[Owner].label or library.label.package or not library.label.repo_name:
        fail("external provider and dependency labels disagree", library.label, library[Owner].label)
    files = coverage_common.instrumented_files_info(ctx, source_attributes=["srcs"], extensions=["py"])
    if not py_internal.regex_match("módulo", "(?U)\\w+") or py_internal.regex_match("bad.name", "(?U)\\w+"):
        fail("bad module match")
    ctx.actions.write(ctx.outputs.out, ctx.attr.text + files.instrumented_files.to_list()[0].basename)
base = rule(implementation=_impl, attrs={
    "_library": attr.label(default=Label("//:indirect")),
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
    if Label("@other_repo") != Label("@other_repo//:other_repo"):
        fail("repository shorthand did not resolve to a Label")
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

# Private C++ calls use the package of the calling .bzl, with component boundaries.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "consumer"
    pkg.mkdir()
    (pkg / "rules.bzl").write_text("""
def checked(prefix):
    api = cc_common.internal_DO_NOT_USE()
    api.check_private_api(allowlist=[("", prefix)])
    own = api.create_header_info(modular_public_headers=["a.h"])
    exported = api.create_header_info(modular_public_headers=["b.h"])
    dep = api.create_header_info(modular_public_headers=["c.h"])
    return api.create_header_info_with_deps(header_info=own, deps=[dep, exported], merged_deps=[exported])
def _headers(ctx):
    ctx.actions.write(ctx.outputs.out, ",".join(checked(ctx.attr.prefix).modular_public_headers))
headers = rule(implementation=_headers, attrs={"prefix":attr.string(), "out":attr.output()})
""")
    (pkg / "BUILD").write_text('''load(":rules.bzl", "headers")
config_feature_flag(name="flag",allowed_values=["on","off"],default_value="on")
config_setting(name="enabled", flag_values={":flag":"on"})
headers(name="allowed",out="list",prefix=select({":enabled":"consumer","//conditions:default":"wrong"}))
headers(name="denied",out="hidden",prefix="cons")
''')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//consumer:allowed", *opts], text=True).strip())
    assert (out / "list").read_text() == "a.h,b.h"
    bad = subprocess.run([forge, "build", "//consumer:denied", *opts], capture_output=True, text=True)
    assert bad.returncode and "private API is not visible" in bad.stderr, bad.stderr
print("Header provider and feature flag tests passed")

# Distinct closures returned by one factory must retain their captures.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text("""
def make(word):
    return rule(implementation=lambda ctx: ctx.actions.write(ctx.outputs.out, word), attrs={"out":attr.output()})
first, second = make("one"), make("two")
""")
    (src / "BUILD").write_text('''load(":rules.bzl", "first", "second")
first(name="a",out="x")
second(name="b",out="y")
genrule(name="both",srcs=[":a",":b"],outs=["xy"],cmd="cat $(SRCS) > $@")
''')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//:both", *opts], text=True).strip())
    assert (out / "xy").read_text() == "onetwo"
print("Captured rule implementation tests passed")

# Feature implications, alternate requirements, and tool restrictions.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "features.bzl").write_text("""
def feature(name, implies=[], requires=[]):
    return struct(name=name, implies=implies, requires=[struct(features=r) for r in requires], flag_sets=[], env_sets=[])
def tool(path, required):
    return struct(path=path, tool=None, with_features=[struct(features=required, not_features=[])], execution_requirements=[])
def _probe(ctx):
    f = feature("default", ["impl"])
    impl = feature("impl", requires=[["missing"], ["mode"]])
    common = dict(expand_if_not_available=None, expand_if_true=None, expand_if_false=None, expand_if_equal=None)
    child = struct(iterate_over=None, expand_if_available="includes.name", flags=["-I%{includes.name}", "%%"], flag_groups=[], **common)
    group = struct(iterate_over="includes", expand_if_available="includes", flags=[], flag_groups=[child], **common)
    flags = struct(with_features=[], flag_groups=[group])
    action = struct(action_name="compile", implies=[], tools=[tool("opt", ["impl"]), tool("base", [])], flag_sets=[flags])
    info = struct(_features_DO_NOT_USE=[f, impl, feature("mode")], _action_configs_DO_NOT_USE=[action])
    tc = cc_common.internal_DO_NOT_USE().cc_toolchain_features(toolchain_config_info=info, tools_directory="tools")
    enabled = tc.configure_features(requested_features=["compile", "default"] + ctx.features)
    if enabled.is_requested("impl") or not enabled.is_enabled("impl") or ctx.disabled_features != ["bad"]:
        fail("bad requested features")
    args = cc_common.get_memory_inefficient_command_line(feature_configuration=enabled, action_name="compile", variables={"includes":[struct(name="one"),struct(name="two")]})
    if args != ["-Ione", "%", "-Itwo", "%"]:
        fail("bad C++ flags " + str(args))
    disabled = tc.configure_features(requested_features=["compile", "default"])
    if disabled.is_enabled("default") or disabled.is_enabled("impl"):
        fail("unsatisfied feature enabled")
    ctx.actions.write(ctx.outputs.out, " ".join([cc_common.get_tool_for_action(feature_configuration=c, action_name="compile") for c in [enabled, disabled]]))
probe = rule(implementation=_probe, attrs={"out":attr.output()})
""")
    (src / "BUILD").write_text('load(":features.bzl","probe")\nprobe(name="probe",features=["mode","-bad"],out="tool")\n')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//:probe", *opts], text=True).strip())
    assert (out / "tool").read_text() == "tools/opt tools/base"
print("Native C++ tool selection tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "seed").write_text("ok")
    (src / "sub.bzl").write_text("""
def _copy(ctx, dst, *, _input):
    src = _input[DefaultInfo].files.to_list()[0]
    ctx.actions.run_shell(inputs=[src], outputs=[dst], arguments=[src,dst], command='cat "$1" > "$2"')
copy = subrule(implementation=_copy, attrs={"_input":attr.label(default=":seed",allow_single_file=True)})
def _emit(ctx):
    copy(ctx.outputs.out)
emit = rule(implementation=_emit, subrules=[copy], attrs={"out":attr.output()})
""")
    (src / "BUILD").write_text('load(":sub.bzl","emit")\nemit(name="copy",out="out")\n')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//:copy", *opts], text=True).strip())
    assert (out / "out").read_text() == "ok"
print("Subrule tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "pkg"
    pkg.mkdir()
    (src / "BUILD").write_text("")
    (src / "macro.bzl").write_text("""
def _wrap(name, visibility, input, deps):
    if input.package != "pkg" or input.same_package_label("other") != deps[0]:
        fail("bad macro label resolution")
    native.genrule(name=name, outs=["out"], cmd="echo " + input.name + " > $@")
wrap = macro(implementation=_wrap, attrs={"input":attr.label(), "deps":attr.label_list()})
""")
    (pkg / "BUILD").write_text('load("//:macro.bzl","wrap")\nwrap(name="target", input=":foo", deps=["other"])\n')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//pkg:target", *opts], text=True).strip())
    assert (out / "out").read_text() == "foo\n"
print("Typed macro label tests passed")

# A rule defined in the main repository keeps its implicit dependencies
# there, even when instantiated from a repository with the same file names.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    dep = src / "dep"
    dep.mkdir()
    (src / "MODULE.bazel").write_text('''module(name="example")
bazel_dep(name="fixture",version="1")
local_path_override(module_name="fixture",path="dep")
''')
    (dep / "MODULE.bazel").write_text('module(name="fixture",version="1")')
    (src / "BUILD").write_text('exports_files(["value"])')
    (src / "value").write_text("main")
    (dep / "value").write_text("external")
    (src / "defs.bzl").write_text('''
def _impl(ctx):
    files = [ctx.file._one, ctx.files._many[0], ctx.attr._table["key"].files.to_list()[0], ctx.file.src]
    ctx.actions.run_shell(inputs=files, outputs=[ctx.outputs.out], command="cat " + " ".join([f.path for f in files]) + " > " + ctx.outputs.out.path)
collect = rule(implementation=_impl, attrs={
    "_one":attr.label(default=":value"),
    "_many":attr.label_list(default=["//:value"]),
    "_table":attr.string_keyed_label_dict(default={"key":"//:value"}),
    "src":attr.label(),
    "out":attr.output(),
})
''')
    (dep / "identity.bzl").write_text('''
def check_module():
    if native.module_name() != "fixture" or native.module_version() != "1":
        fail("wrong module identity", native.module_name(), native.module_version())
''')
    (dep / "BUILD").write_text('''load("@@//:defs.bzl","collect")
load(":identity.bzl","check_module")
check_module()
collect(name="out",src="//:value",out="result")
''')
    cmd = [forge, "build", "@fixture//:out", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "result").read_text() == "mainmainmainexternal"
print("Main repository default labels passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "BUILD").write_text('''load(":flags.bzl","check")
package_group(name="extra",packages=["//tree/private/allowed"])
package_group(name="scope",packages=["//tree/...","-//tree/private/..."],includes=[":extra"])
check(name="check",scope=":scope",out="verified")
''')
    (src / "flags.bzl").write_text('''
def _check(ctx):
    allowed = ctx.attr.scope[PackageSpecificationInfo].contains
    for package in ["tree", "tree/node", "tree/private/allowed"]:
        if not allowed(Label("//" + package + ":item")):
            fail("expected inclusion", package)
    for package in ["trees", "tree/private", "tree/private/sub"]:
        if allowed(Label("//" + package + ":item")):
            fail("expected exclusion", package)
    ctx.actions.write(ctx.outputs.out,"ok")
check = rule(implementation=_check,attrs={"scope":attr.label(), "out":attr.output()})
''')
    out = Path(subprocess.check_output([forge, "build", "//:check", "--src", src,
                                       "--cache", src / "cache", "--offline", "--adapters=none"], text=True).strip())
    assert (out / "verified").read_text() == "ok"
print("Package group inclusion tests passed")

# Keep a provider and a closure alive across collections of temporary rule data.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "heap.bzl").write_text('''
Chain = provider(fields=["read"])
def _chain(ctx):
    parent = ctx.attr.parent
    value = parent[Chain].read() + 1 if parent else 1
    # Allocate temporary state without putting it into the provider.
    scratch = [ctx.attr.name + ("x" * 250000) for i in range(8)]
    if not scratch:
        fail("missing temporary state")
    out = ctx.actions.declare_file(ctx.attr.name + ".txt")
    ctx.actions.write(out, str(value))
    return [Chain(read=lambda: value), DefaultInfo(files=depset([out]))]
chain = rule(implementation=_chain, attrs={"parent": attr.label()})
''')
    (src / "BUILD").write_text('load(":heap.bzl", "chain")\nchain(name="n1")\n' +
        "".join(f'chain(name="n{i}",parent=":n{i-1}")\n' for i in range(2, 41)))
    cmd = [forge, "build", "//:n40", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd, text=True).strip())
    assert (result / "n40.txt").read_text() == "40"
print("Provider retention across analysis collections passed")
