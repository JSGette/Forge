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
