"""Scoped Starlark settings and shared provider configurations."""
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "factory.bzl").write_text("""
def factory(impl):
    keys = ["//:tags","//command_line_option:extra_toolchains",
            "//command_line_option:enable_runfiles","//command_line_option:build_runfile_links","//command_line_option:stamp"]
    return transition(implementation=impl, inputs=keys, outputs=keys)
""")
    (src / "rules.bzl").write_text('''
load(":factory.bzl","factory")
Info = provider(fields=["tags"])
def _major(ctx):
    ver = ctx.attr.version[config_common.FeatureFlagInfo].value
    return config_common.FeatureFlagInfo(value=ver.split(".")[0])
major = rule(implementation=_major, build_setting=config.string(flag=False), attrs={"version":attr.label()})
def _version(ctx):
    return [config_common.FeatureFlagInfo(value=ctx.build_setting_value)]
version = rule(implementation=_version, build_setting=config.string(flag=True))
def _setting(ctx):
    return [Info(tags=ctx.build_setting_value)]
setting = rule(implementation=_setting,build_setting=config.string_list(flag=True))
def _change(settings, attr):
    if type(settings["//:profile"]) != "Label" or settings["//:profile"].name != "empty":
        fail("bad label input")
    return {"//:tags": sorted(settings["//:tags"] + attr.extra), "//:profile":settings["//:profile"], "//command_line_option:platforms":settings["//command_line_option:platforms"]}
keys = ["//:profile", "//:tags", "//command_line_option:platforms"]
shift = transition(implementation=_change,inputs=keys,outputs=keys)
def _reset(settings, attr):
    if attr.platform != None or attr.extra_flags or attr.mode != "" or attr.enabled:
        fail("bad implicit transition defaults")
    if settings["//command_line_option:extra_toolchains"] != []:
        fail("bad toolchain defaults")
    return settings | {"//:tags": []}
reset = factory(_reset)
_MODE = select({"@@//settings:debug":"debug","@@//settings:fast":"fast"})
def _show(ctx):
    if ctx.attr.build_mode != "fast":
        fail("bad module-level select",ctx.attr.build_mode)
    ctx.actions.write(ctx.outputs.out, ctx.attr.branch + ":" + ",".join(ctx.attr.tags_input[Info].tags))
show = rule(implementation=_show, cfg=shift, attrs={
    "build_mode":attr.string(default=_MODE),
    "branch": attr.string(), "tags_input":attr.label(default="//:tags"),
    "out":attr.output(),"extra":attr.string_list(),
})
def _pair(ctx):
    left = ctx.file.left
    right = ctx.file.right
    if left.short_path != "base" or right.short_path != "base" or left.root.path == right.root.path:
        fail("configured files need distinct roots and the same logical name")
    ctx.actions.run_shell(inputs=[left,right], outputs=[ctx.outputs.out],
                          arguments=[right,left,ctx.outputs.out], command='cat "$1" "$2" > "$3"')
pair = rule(implementation=_pair, attrs={"left":attr.label(allow_single_file=True),
                                        "right":attr.label(allow_single_file=True), "out":attr.output()})
def _link(ctx):
    linked = ctx.actions.declare_shareable_artifact("_solib/" + ctx.label.name)
    ctx.actions.symlink(output=linked, target_file=ctx.file.src)
    return [DefaultInfo(files=depset([linked]))]
link = rule(implementation=_link, attrs={"src":attr.label(allow_single_file=True)})
def _outer(ctx):
    if ctx.configuration.host_path_separator != ":":
        fail("unexpected Unix PATH separator")
    if ctx.label.name == "cleared" and (type(ctx.attr.dep) != "list" or len(ctx.attr.dep) != 1):
        fail("transitioned label must be a singleton list")
    return [DefaultInfo(files=depset(ctx.files.dep))]
pass_through = rule(implementation=_outer, cfg=shift, attrs={"extra":attr.string_list(), "dep":attr.label()})
outer = rule(implementation=_outer, cfg=shift, attrs={"extra":attr.string_list(), "dep":attr.label(cfg=reset), "platform":attr.label(), "extra_flags":attr.string_list(), "mode":attr.string(), "enabled":attr.bool()})
''')
    (src / "unrelated").mkdir()
    (src / "unrelated/BUILD").write_text('fail("unrelated package evaluated")')
    (src / "proxy").mkdir()
    (src / "proxy/BUILD").write_text("""
alias(name="fast", actual=select({"//:has_fast":"//:has_fast", "//conditions:default":"//settings:v2"}))
""")
    (src / "settings").mkdir()
    (src / "settings/BUILD").write_text("""
load("//:rules.bzl","major","version")
version(name="version", build_setting_default="3.12")
major(name="major", build_setting_default="", version=":version")
config_setting(name="debug", values={"compilation_mode":"dbg"})
config_setting(name="fast", values={"compilation_mode":"fastbuild"})
config_setting(name="v3", flag_values={":major":"3"})
config_setting(name="v2", flag_values={":major":"2"})
alias(name="current", actual=select({":v3":":v3","//conditions:default":":v2"}))
""")
    (src / "BUILD").write_text('''
load(":rules.bzl","setting","show","outer","pass_through","link","pair")
link(name="same",src="a")
link(name="different",src=select({":has_fast":"b","//conditions:default":"a"}))
pass_through(name="same_fast", extra=["fast"], dep=":same")
pass_through(name="different_fast", extra=["fast"], dep=":different")
filegroup(name="identical_links",srcs=[":same",":same_fast"])
filegroup(name="conflicting_links",srcs=[":different",":different_fast"])
filegroup(name="empty")
alias(name="unrelated",actual=select({"@@//unrelated:condition":":empty"}))
alias(name="selected",actual=select({"@@//settings:v3":":remote"}))
label_flag(name="profile", build_setting_default=":empty")
setting(name="tags", build_setting_default=[])
config_setting(name="has_fast",flag_values={":tags":"fast"})
show(name="remote", extra=[], branch=select({"//settings:current":"current","//settings:v2":"old"}), out="remote.txt")
show(name="on", extra=["log","fast"], branch=select({"//proxy:fast":"fast", "//conditions:default":"slow"}), out="result")
show(name="off", extra=[], branch=select({":has_fast":"fast", "//conditions:default":"slow"}), out="base")
outer(name="cleared", extra=["fast"], dep=":off")
filegroup(name="shared",srcs=[":on",":off"])
pass_through(name="again", extra=["fast"], dep=":off")
filegroup(name="variants",srcs=[":off",":again"])
pair(name="both",left=":off",right=":again",out="joined")
''')
    (src / "a").write_text("a")
    (src / "b").write_text("b")
    def build(target, fail=False):
        result = subprocess.run([forge, "build", "//:" + target, "--src", src,
                    "--cache", src / "cache", "--offline", "--adapters=none"],
                    text=True, capture_output=True)
        if fail:
            expected = "conflicting shared output"
            assert result.returncode and expected in result.stderr, result
        else:
            assert result.returncode == 0, result
            return Path(result.stdout.strip())
    assert (build("selected")/"remote.txt").read_text() == "current:"
    assert (build("remote")/"remote.txt").read_text() == "current:"
    assert (build("on")/"result").read_text() == "fast:fast,log"
    assert (build("off")/"base").read_text() == "slow:"
    assert (build("cleared")/"base").read_text() == "slow:"
    variants = build("variants")
    assert (variants / "base").read_text() == "slow:"
    assert [p.read_text() for p in (variants / "_forge_cfg").rglob("base")] == ["fast:fast"]
    assert (build("both")/"joined").read_text() == "fast:fastslow:"
    links = build("identical_links")
    assert [p.read_text() for p in links.rglob("*") if p.is_file()] == ["a"]
    build("conflicting_links", fail=True)
    shared = build("shared")
    assert (shared/"result").read_text() == "fast:fast,log"
    assert (shared/"base").read_text() == "slow:"
print("Rule and attribute transitions passed")
