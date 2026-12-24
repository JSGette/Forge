"""Offline end-to-end resolution, registration and invalidation."""
import hashlib
import json
import platform
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"


def write(file, text):
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(text)


with tempfile.TemporaryDirectory() as folder:
    tmp = Path(folder)
    src, registry = tmp / "src", tmp / "registry"
    dump = tmp / "graph.json"

    def run(*args, ok=True):
        proc = subprocess.run([forge, *args, "--src", src, "--registry", registry.as_uri(),
                               "--cache", tmp / "cache", "--offline"],
                              text=True, capture_output=True)
        assert (proc.returncode == 0) == ok, (args, proc.stderr)
        return proc.stdout.strip() if ok else proc.stderr

    def module(name, version, deps=""):
        path = registry / "modules" / name / version
        repo = tmp / (name + "-" + version)
        write(path / "MODULE.bazel", f'module(name="{name}",version="{version}")\n' + deps)
        write(path / "source.json", json.dumps({"type": "local_path", "path": str(repo)}))
        repo.mkdir()
        return repo

    old = module("common", "1.2")
    new = module("common", "1.10")
    middle = module("middle", "1", '''
bazel_dep(name="common", version="1.10", repo_name="other")
bazel_dep(name="invisible",version="3",dev_dependency=True)
register_toolchains("//:all")
''')
    for path in old, new:
        write(path / "BUILD", 'filegroup(name="all_text",srcs=glob(["*.in"]))\n')
        write(path / "value.in", path.name + "\n")
    write(middle / "defs.bzl", '''
def _info(ctx):
    return [platform_common.ToolchainInfo(text = ctx.attr.text)]
info = rule(implementation = _info, attrs = {"text":attr.string()})
''')
    write(middle / "BUILD", '''
load(":defs.bzl","info")
genrule(name="pass",srcs=["@other//:all_text"],outs=["middle.txt"],cmd="cat $(SRCS) > $@")
toolchain_type(name="type")
info(name="host",text="host")
info(name="arm",text="arm")
toolchain(name="a",toolchain_type=":type",toolchain=":arm",exec_compatible_with=["@platforms//cpu:arm64"])
toolchain(name="b",toolchain_type=":type",toolchain=":host",exec_compatible_with=["@platforms//cpu:x86_64"])
''')
    write(src / "MODULE.bazel", '''
module(name="demo")
include("//:deps.MODULE.bazel")
bazel_dep(name="missing",version="2",dev_dependency=True)
''')
    write(src / "deps.MODULE.bazel", '''
bazel_dep(name="common", version="1.2", repo_name="alias")
bazel_dep(name="middle",version="1")
''')
    write(src / "defs.bzl", '''
def _emit(ctx):
    ctx.actions.write(ctx.outputs.out, ctx.toolchains["@middle//:type"].text)
emit = rule(implementation=_emit, attrs={"out":attr.output()}, toolchains=["@middle//:type"])
''')
    write(src / "BUILD", '''
load(":defs.bzl","emit")
platform(name="arm",constraint_values=["@platforms//cpu:aarch64"])
platform(name="intel",constraint_values=["@platforms//cpu:x86_64"])
emit(name="chosen",out="tool.txt")
genrule(name="out",srcs=["@alias//:all_text","@middle//:pass",":chosen"],outs=["out.txt"],cmd="cat $(SRCS) > $@")
''')
    assert "missing@2" in run("mod", "graph", ok=False)
    opts = ["--ignore_dev_dependency"]
    graph = json.loads(run("mod", "graph", *opts))
    assert graph["modules"]["common+"]["version"] == "1.10"
    assert graph["mappings"]["middle+"]["other"] == graph["mappings"][""]["alias"]
    build = ["build", "//:out", *opts, "--dump", dump]

    def content(*extra):
        return (Path(run(*build, *extra)) / "out.txt").read_text()

    native = "arm" if platform.machine() in ("arm64", "aarch64") else "host"
    assert content() == "common-1.10\ncommon-1.10\n" + native
    assert content("--extra_execution_platforms=//:arm").endswith("arm")
    assert content("--extra_execution_platforms=//:intel").endswith("host")
    write(new / "value.in", "changed\n")
    assert content() == "changed\nchanged\n" + native
    write(old / "MODULE.bazel", 'module(name="common")\n')
    assert content("--override_module", f"common={old}") == "common-1.2\ncommon-1.2\n" + native
    assert content("--override_repository", f"alias={old}") == "common-1.2\ncommon-1.2\n" + native
    module_file = src / "MODULE.bazel"
    original = module_file.read_text()
    write(module_file, original + 'multiple_version_override(module_name="common",versions=["1.2","1.10"])\n')
    assert content() == "common-1.2\nchanged\n" + native
    write(module_file, original + 'single_version_override(module_name="common",version="1.2")\n')
    assert content() == "common-1.2\ncommon-1.2\n" + native
    write(module_file, original)
    hashes = {p.as_uri(): hashlib.sha256(p.read_bytes()).hexdigest()
              for p in registry.rglob("*") if p.is_file()}
    write(src / "MODULE.bazel.lock", json.dumps({"registryFileHashes":hashes}))
    assert content("--lockfile_mode=error").endswith(native)
    write(registry / "modules/middle/1/MODULE.bazel", "corrupt")
    assert "checksum mismatch" in run(*build, "--lockfile_mode=error", ok=False)
    print("Bzlmod and toolchain tests passed")

# Legacy C++ loads must use the rules_cc dependency visible to the caller.
with tempfile.TemporaryDirectory() as work:
    src = Path(work) / "src"
    cc = Path(work) / "cc"
    write(src / "MODULE.bazel", '''module(name="example")
bazel_dep(name="rules_cc", version="1")
local_path_override(module_name="rules_cc", path="../cc")
''')
    write(cc / "MODULE.bazel", 'module(name="rules_cc", version="1")')
    write(cc / "cc/action_names.bzl", 'ACTION_NAMES = struct(cpp_link_executable="link-from-module")')
    write(cc / "cc/cc_toolchain_config_lib.bzl", 'def feature(name):\n    return struct(name=name)')
    write(src / "BUILD", '''
load("@bazel_tools//tools/build_defs/cc:action_names.bzl","ACTION_NAMES")
load("@bazel_tools//tools/cpp:cc_toolchain_config_lib.bzl","feature")
genrule(name="out",outs=["data"],cmd="echo " + feature(ACTION_NAMES.cpp_link_executable).name + " > $@")
''')
    result = subprocess.check_output([forge, "build", "//:out", "--offline", "--adapters=none",
        "--src", src, "--cache", Path(work) / "cache"], text=True)
    assert (Path(result.strip()) / "data").read_text() == "link-from-module\n"
    write(cc / "cc/runfiles/BUILD", 'filegroup(name="runfiles", srcs=["runfiles.h"])')
    write(cc / "cc/runfiles/runfiles.h", "runtime header")
    write(cc / "cc/cc_library.bzl", '''
def _forward(ctx):
    if ctx.label != Label("@bazel_tools//tools/cpp/runfiles"):
        fail("legacy header label mismatch")
    return [DefaultInfo(files=depset(ctx.files.hdrs + ctx.files.deps))]
cc_library = rule(implementation=_forward, attrs={"hdrs":attr.label_list(allow_files=True), "deps":attr.label_list()})
''')
    write(src / "BUILD", '''
genrule(name="headers", srcs=["@bazel_tools//tools/cpp/runfiles"], outs=["collected"], cmd="cat $(SRCS) > $@")
''')
    result = subprocess.check_output([forge, "build", "//:headers", "--offline", "--adapters=none",
        "--src", src, "--cache", Path(work) / "cache"], text=True)
    headers = (Path(result.strip()) / "collected").read_text()
    assert "rules_cc/cc/runfiles/runfiles.h" in headers and "runtime header" in headers
print("C++ module forwarding passed")
