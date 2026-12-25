"""Module extensions, repository rules and verified archive overrides."""
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    tmp = Path(work)
    src = tmp / "workspace"
    src.mkdir()
    dep = tmp / "dep"
    dep.mkdir()
    (dep / "MODULE.bazel").write_text('module(name = "dep", version = "2")')
    (dep / "BUILD").write_text('exports_files(["value"])\n')
    (dep / "value").write_text("archive\n")
    archive = tmp / "dep.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(dep, arcname="root")
    sha = hashlib.sha256(archive.read_bytes()).hexdigest()
    (src / "MODULE.bazel").write_text(f'''
module(name = "root")
bazel_dep(name = "dep", version = "1")
archive_override(module_name="dep",urls=["{archive.as_uri()}"],strip_prefix="root",integrity="sha256-{base64.b64encode(bytes.fromhex(sha)).decode()}")
local = use_repo_rule("@bazel_tools//tools/build_defs/repo:local.bzl", "local_repository")
local(name = "local", path = "../dep")
ext = use_extension("//:ext.bzl", "data")
ext.make(name = "greeting", text = "hello")
use_repo(ext, renamed = "greeting")
direct = use_repo_rule("//:repo.bzl", "write_repo")
direct(name="direct", text="direct")
''')
    (src / "repo.bzl").write_text('''
load("@bazel_tools//tools/build_defs/repo:utils.bzl", "update_attrs", "workspace_and_buildfile")
def _repo(ctx):
    if update_attrs(ctx.attr, ["text"], {"text": "new"}) != {"name":ctx.name,"text":"new"}:
        fail("bad replay attributes")
    workspace_and_buildfile(ctx)
    ctx.file("value",ctx.attr.text + "\\n", executable = False)
write_repo = repository_rule(implementation=_repo, attrs={"text":attr.string(), "build_file_content":attr.string(default='exports_files(["value"])')})
''')
    (src / "ext.bzl").write_text('''
load(":repo.bzl","write_repo")
def _impl(ctx):
    if not ctx.root_module_has_non_dev_dependency:
        fail("expected non-dev use")
    for mod in ctx.modules:
        for tag in mod.tags.make:
            write_repo(name=tag.name, text=tag.text + " " + mod.name)
data = module_extension(implementation=_impl, tag_classes={
    "make": tag_class(attrs={"name":attr.string(mandatory=True),"text":attr.string()})
})
''')
    (src / "BUILD").write_text('''
genrule(name="out",srcs=["@dep//:value","@local//:value","@renamed//:value","@direct//:value"],outs=["result"],cmd="cat $(SRCS) > $@")
''')
    command = [forge, "build", "//:out", "--src", src, "--cache", tmp / "cache", "--offline"]
    def result():
        path = Path(subprocess.check_output(command, text=True).strip())
        return (path / "result").read_text()

    assert result() == "archive\narchive\nhello root\ndirect\n"
    # Recreate lazy roots and aliases on a graph hit, including for --dump.
    cached_dump = tmp / "cached.json"
    cached = subprocess.run([*command, "--dump", cached_dump], text=True, capture_output=True)
    assert cached.returncode == 0 and "analysis: hit" in cached.stderr, cached
    replayed = json.loads(cached_dump.read_text())
    assert replayed["bzlmod"]["repositories"]
    for action in replayed["actions"].values():
        repos = {p.split("/")[1] for p in action["sources"] if p.startswith("external/")}
        assert set(action.get("repository_roots", {})) == repos
    assert (Path(cached.stdout.strip()) / "result").read_text() == "archive\narchive\nhello root\ndirect\n"
    # A changed recipe must invalidate the hit even if no BUILD file changed.
    ext = src / "ext.bzl"
    original = ext.read_text()
    ext.write_text(original.replace('tag.text + " "', 'tag.text + " changed "'))
    assert "hello changed root" in result()
    ext.write_text(original)
    assert "hello root" in result()
    replacement = tmp / "replacement"
    replacement.mkdir()
    (replacement / "BUILD").write_text('genrule(name="copy", srcs=["@renamed//:value"], outs=["value"], cmd="cat $< > $@")')
    graph = tmp / "graph.json"
    overridden = subprocess.check_output([*command, "--dump", graph, "--override_repository=direct=" + str(replacement)], text=True)
    for action in json.loads(graph.read_text())["actions"].values():
        repos = {p.split("/")[1] for p in action["sources"] if p.startswith("external/")}
        assert set(action.get("repository_roots", {})) == repos
    assert (Path(overridden.strip()) / "result").read_text() == "archive\narchive\nhello root\nhello root\n"
    ext = src / "ext.bzl"
    ext.write_text(ext.read_text().replace('tag.text + " "', 'tag.text + " from "'))
    assert "hello from root" in result()
    archive.write_bytes(b"corrupt")
    failed = subprocess.run(command, capture_output=True, text=True)
    assert failed.returncode and "checksum mismatch" in failed.stderr, failed
    print("Repository and extension tests passed")
    # A local Git override resolves a pinned commit even when the working tree
    # has moved on. No network or global Git configuration is needed.
    def git(*args):
        return subprocess.check_output(["git", "-C", dep, *args], text=True).strip()

    git("init", "-q")
    (dep / "docs").mkdir()
    (dep / "docs/example").write_text("ok")
    (dep / "alias").symlink_to("docs")
    git("add", "BUILD", "MODULE.bazel", "value", "docs", "alias")
    git("-c", "user.name=Forge tests", "-c", "user.email=tests@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")
    revision = git("rev-parse", "HEAD")
    (dep / "value").write_text("dirty\n")
    (src / "MODULE.bazel").write_text(f'''
module(name="demo")
bazel_dep(name="dep",version="2")
git_override(module_name="dep", remote="{dep.as_uri()}", commit="{revision}")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@dep//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    assert result() == "archive\n"
    print("Git override test passed")
    (src / "checkout.bzl").write_text('''
load("@bazel_tools//tools/build_defs/repo:git_worker.bzl", "git_repo")
def _checkout(ctx):
    state = git_repo(ctx, ctx.path("."))
    if state.commit != ctx.attr.commit or ctx.path(".git/config").exists:
        fail("bad checkout")
    for _ in range(2):
        result = ctx.execute(["cat","alias/example"])
        if result.return_code != 0 or result.stdout != "ok":
            fail("lost checkout alias")
    ctx.file("BUILD", 'exports_files(["value"])')
checkout = repository_rule(implementation=_checkout, attrs={"remote":attr.string(), "commit":attr.string()})
''')
    module = f'''
module(name="demo")
checkout = use_repo_rule("//:checkout.bzl", "checkout")
checkout(name="dep",remote="{dep.as_uri()}",commit="{revision}")
'''
    (src / "MODULE.bazel").write_text(module)
    assert result() == "archive\n"
    (src / "MODULE.bazel").write_text(module.replace(revision, "HEAD"))
    invalid = subprocess.run(command, capture_output=True, text=True)
    assert invalid.returncode and "full commit ID" in invalid.stderr, invalid
    (dep / "metadata").symlink_to(".git/config")
    git("add", "metadata")
    git("-c", "user.name=Forge tests", "-c", "user.email=tests@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Metadata symlink")
    (src / "MODULE.bazel").write_text(module.replace(revision, git("rev-parse", "HEAD")))
    invalid = subprocess.run(command, capture_output=True, text=True)
    assert invalid.returncode and "git symlink to repository metadata" in invalid.stderr, invalid
    print("Pinned git_worker test passed")

# Unused repository declarations must not trigger fetches or extension execution.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    data = src / "payload"
    data.write_bytes(b"file-data")
    digest = hashlib.sha256(data.read_bytes()).hexdigest()
    pin = "sha256-" + base64.b64encode(bytes.fromhex(digest)).decode()
    (src / "MODULE.bazel").write_text(f'''
module(name = "root")
http_file = use_repo_rule("@bazel_tools//tools/build_defs/repo:http.bzl", "http_file")
http_file(name="unused", url="https://invalid.invalid/file", sha256="{'0'*64}")
http_file(name="wanted", urls=["{data.as_uri()}"], integrity="{pin}", executable=True, downloaded_file_path="nested/tool")
ext = use_extension("//:ext.bzl", "unused")
use_repo(ext, "broken")
''')
    (src / "ext.bzl").write_text('''
def _impl(ctx):
    fail("broken extension selected")
unused = module_extension(implementation=_impl)
''')
    (src / "BUILD").write_text('''
genrule(name="out",srcs=["@wanted//file"],outs=["result"],cmd="test -x $(SRCS) && cat $(SRCS) > $@")
genrule(name="bad",srcs=["@broken//:missing"],outs=["bad.out"],cmd="touch $@")
genrule(name="fetch",srcs=["@unused//file"],outs=["fetch.out"],cmd="touch $@")
sh_test(name="check", srcs=["check.sh"], data=[":out"])
test_suite(name="suite", tests=[":check"])
''')
    def build(target):
        return subprocess.run([forge, "build", "//:" + target, "--src", src, "--offline",
                               "--adapters=none", "--cache", src / "cache"],
                              capture_output=True, text=True)

    (src / "check.sh").write_text('#!/bin/sh\ntest "$(cat result)" = file-data\n')
    for test in ["check", "suite"]:
        trial = subprocess.run([forge, "test", "//:" + test, "--src", src, "--offline",
                                "--adapters=none", "--cache", src / "cache"],
                               capture_output=True, text=True)
        assert trial.returncode == 0, trial

    actions = subprocess.run([forge, "aquery", "deps(//:out)", "--src", src, "--offline",
                              "--adapters=none", "--cache", src / "cache", "--output=label"],
                             capture_output=True, text=True)
    assert actions.returncode == 0 and "//:out" in actions.stdout, actions
    success = build("out")
    assert success.returncode == 0, success
    assert (Path(success.stdout.strip()) / "result").read_bytes() == data.read_bytes()
    repeated = build("out")
    assert repeated.returncode == 0 and "analysis: hit" in repeated.stderr, repeated
    assert repeated.stdout == success.stdout
    for target, msg in [("bad", "broken extension selected"), ("fetch", "offline")]:
        result = build(target)
        assert result.returncode and msg in result.stderr, result
    data.write_text("changed")
    failure = build("out")
    assert failure.returncode and "checksum mismatch" in failure.stderr, failure
print("Deferred repository tests passed")

# A single extension can define a repository per platform. Fetch only the
# selected repository and track both kinds of workspace-supplied overlay.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('''module(name="example")
ext = use_extension("//:repos.bzl", "multi")
use_repo(ext, "current", "other")
''')
    (src / "recipe").write_text('filegroup(name="bundle",srcs=["data","metadata/value"])')
    meta = src / "selected"
    meta.write_text("first")
    payload = src / "payload"
    payload.write_text("archive-")
    archive = src / "fixture.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(payload, arcname="data")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    index = src / "index"
    index.write_text("version 1")
    pin = hashlib.sha256(index.read_bytes()).hexdigest()
    (src / "repos.bzl").write_text(f'''
load("@bazel_tools//tools/build_defs/repo:http.bzl", "http_archive")
def _impl(ctx):
    if json.decode("bad", default = None) != None or json.decode("true", default = False) != True:
        fail("bad json.decode fallback")
    version = ctx.download(url=["{index.as_uri()}"], output="versions", sha256="{pin}")
    if not version.success or version.sha256 != "{pin}" or ctx.read("versions") != "version 1":
        fail("bad metadata")
    if ctx.download(url="https://invalid.invalid/optional", output="optional", allow_fail=True).success:
        fail("unexpected offline network access")
    http_archive(name="current", url="{archive.as_uri()}", sha256="{digest}",
                 build_file="//:recipe", files={{"metadata/value": "//:selected"}})
    http_archive(name="other", url="https://invalid.invalid/other.tar.gz", sha256="{'0'*64}")
multi = module_extension(implementation=_impl)
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@current//:bundle"],outs=["result"],cmd="cat $(SRCS) > $@")')
    cmd = [forge, "build", "--src", src, "--offline", "--cache", src / "cache", "--adapters=none"]
    for value in ["first", "second"]:
        meta.write_text(value)
        out = Path(subprocess.check_output(cmd + ["//:out"], text=True).strip())
        assert (out / "result").read_text() == "archive-" + value
    failed = subprocess.run(cmd + ["@other//:bundle"], text=True, capture_output=True)
    assert failed.returncode and "offline" in failed.stderr, failed
    # Resolve a forward reference from the archive to a separate file repository.
    (src / "MODULE.bazel").write_text(f'''module(name="example")
http_archive = use_repo_rule("@bazel_tools//tools/build_defs/repo:http.bzl", "http_archive")
http_file = use_repo_rule("@bazel_tools//tools/build_defs/repo:http.bzl", "http_file")
http_archive(name="current", url="{archive.as_uri()}", sha256="{digest}",
             build_file="//:recipe", files={{"metadata/value": "@license//file:LICENSE.md"}})
http_file(name="license", url="{index.as_uri()}", sha256="{pin}", downloaded_file_path="LICENSE.md")
''')
    out = Path(subprocess.check_output(cmd + ["//:out"], text=True).strip())
    assert (out / "result").read_text() == "archive-version 1"
print("Extension archive selection tests passed")

# A template label default belongs to the defining module. Multiple repositories
# emitted by the same extension must not run each other's implementations.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    dep = src / "dep"
    dep.mkdir()
    (src / "MODULE.bazel").write_text('''module(name="example")
bazel_dep(name="rules", version="1")
local_path_override(module_name="rules", path="dep")
ext = use_extension("@rules//:defs.bzl", "multi")
use_repo(ext, "current", "other")
''')
    (dep / "MODULE.bazel").write_text("""module(name="rules", version="1")
ext = use_extension("//:defs.bzl", "multi")
ext.files(src="//:caller")
""")
    (dep / "caller").write_text("dep input")
    (src / "caller").write_text("wrong input")
    (dep / "defs.bzl").write_text('''
def _generate(ctx):
    if ctx.original_name == "other":
        fail("other was requested")
    if ctx.name != "rules++multi+current" or ctx.attr.name != ctx.name:
        fail("bad canonical name: " + ctx.name)
    ctx.file("BUILD", 'exports_files(["value"])')
    if ctx.read(Label("//:caller")) != "dep input":
        fail("bad callback owner")
    ctx.template("value", ctx.attr._template, {"TOKEN": json.encode(ctx.attr.data)})
generate = repository_rule(implementation = _generate, attrs = {
    "_template": attr.label(default = "//:template"),
    "data": attr.string_list_dict(default = {"z": ["b"], "a": ["c"]}),
})
def _impl(ctx):
    inputs = [ctx.read(t.src) for m in ctx.modules for t in m.tags.files
              if t.src.name == "caller" and t.src.package == "" and t.src.repo_name]
    if inputs != ["dep input"]:
        fail("bad input", inputs)
    generate(name="other")
    generate(name="current", data=None)
multi = module_extension(implementation=_impl, tag_classes={
    "files": tag_class(attrs={"src": attr.label(mandatory=True)}),
})
''')
    (src / "template").write_text("wrong repository")
    (src / "BUILD").write_text('genrule(name="out",srcs=["@current//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    cmd = [forge, "build", "--src", src, "--offline", "--cache", src / "cache", "--adapters=none"]
    for prefix in ["one", "two"]:
        (dep / "template").write_text(prefix + "TOKEN")
        out = Path(subprocess.check_output(cmd + ["//:out"], text=True).strip())
        assert (out / "result").read_text() == prefix + '{"a":["c"],"z":["b"]}'
    failed = subprocess.run(cmd + ["@other//:value"], text=True, capture_output=True)
    assert failed.returncode and "other was requested" in failed.stderr, failed
print("Extension input ownership tests passed")

# A module extension may use a tool from a resolved dependency. Its inputs
# must be readable, tracked and protected from writes by the repository sandbox.
with tempfile.TemporaryDirectory() as work:
    tmp = Path(work)
    src, sdk = tmp / "workspace", tmp / "sdk"
    src.mkdir()
    sdk.mkdir()
    (sdk / "MODULE.bazel").write_text('module(name="sdk", version="1")')
    (sdk / "BUILD").write_text('exports_files(["ROOT", "tool"])')
    (sdk / "ROOT").touch()
    (sdk / "bin").mkdir()
    (sdk / "bin/version").write_text("1.0")
    tool = sdk / "tool"
    tool.write_text('#!/bin/sh\nif touch "$0.modified" 2>/dev/null; then exit 1; fi\ncat input > output\n')
    tool.chmod(0o755)
    (src / "MODULE.bazel").write_text('''
module(name="demo")
bazel_dep(name="sdk",version="1")
local_path_override(module_name="sdk",path="../sdk")
ext = use_extension("//:tools.bzl", "tools", dev_dependency=True)
ext.make(name="result", bindings={"//:message":"input"})
use_repo(ext,"result")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@result//:value"],outs=["data"],cmd="cat $(SRCS) > $@")')
    extension = src / "tools.bzl"
    extension.write_text('''
def _repo(ctx):
    ctx.file("BUILD", 'exports_files(["value"])')
    ctx.file("value",ctx.attr.value)
repo = repository_rule(implementation=_repo, attrs={"value": attr.string()})
def _ext(ctx):
    tag = ctx.modules[0].tags.make[0]
    labels = [key.name for key in tag.bindings if tag.bindings[key] == "input"]
    if labels != ["message"]:
        fail("bad label dictionary")
    if ctx.root_module_has_non_dev_dependency or not ctx.is_dev_dependency(tag):
        fail("missing dev dependency")
    tool = ctx.path(Label("@sdk//:ROOT")).dirname.get_child("tool")
    values = set([1, 2, 3])
    alias = values
    values.difference_update([2])
    alias.intersection_update(set([1, 2]))
    values.symmetric_difference_update([1, 4])
    if alias != set([4]) or struct(difference_update = str).difference_update(5) != "5":
        fail("bad set update", values)
    bins = tool.dirname.get_child("bin")
    if not bins.is_dir or [(x.basename,x.is_dir) for x in bins.readdir()] != [("version",False)]:
        fail("bad directory listing")
    ctx.watch(tool)
    version = ctx.execute(["env", "-i", "SDK=" + str(tool.dirname), "/bin/sh", "-ec", 'cat "$SDK/bin/version"'])
    if version.return_code or version.stdout != "1.0":
        fail("missing SDK",version.stderr)
    sibling = ctx.path(Label("@@//:MODULE.bazel")).dirname.get_child("message")
    if not sibling.exists or not tool.exists:
        fail("missing input")
    read = ctx.execute(["cat", Label("//:message")], working_directory=str(sibling.dirname))
    check = ctx.execute(["/bin/sh", "-ec", "test -f message && test ! -e undeclared"], working_directory=str(sibling.dirname))
    if check.return_code:
        fail("bad workspace mount", check.stderr)
    if read.return_code or read.stdout != ctx.read(sibling):
        fail("missing label input", read.stderr)
    ctx.file("input", read.stdout)
    result = ctx.execute(["env", "-i", Label("@sdk//:tool")])
    if result.return_code != 0:
        fail(result.stderr)
    repo(name=tag.name,value=ctx.read("output"))
tools = module_extension(implementation=_ext, tag_classes={"make": tag_class(attrs={"name":attr.string(),"bindings":attr.label_keyed_string_dict()})})
''')
    command = [forge, "build", "//:out", "--src", src, "--cache", tmp / "cache",
               "--offline", "--adapters=none"]
    (src / "undeclared").touch()
    for message in ["first", "second"]:
        (src / "message").write_text(message)
        result = subprocess.run(command, capture_output=True, text=True)
        assert not result.returncode, result.stderr
        assert (Path(result.stdout.strip()) / "data").read_text() == message
        assert not (sdk / "tool.modified").exists()
    (src / "message").unlink()
    (src / "message").symlink_to("/etc/passwd")
    result = subprocess.run(command, capture_output=True, text=True)
    assert result.returncode and "escaped workspace" in result.stderr, result
print("Module extension tool and path tests passed")

# Extension facts belong to the canonical extension ID. A deferred download
# goes to the private module directory and is available to ctx.execute.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    payload = src / "payload"
    payload.write_text("verified")
    digest = hashlib.sha256(payload.read_bytes()).hexdigest()
    (src / "MODULE.bazel").write_text('''module(name="demo")
ext = use_extension("//:metadata.bzl", "metadata")
use_repo(ext,"result")
''')
    (src / "MODULE.bazel.lock").write_text(json.dumps({
        "lockFileVersion": 26,
        "facts": {"//:metadata.bzl%metadata": {"digest": digest, "url": payload.as_uri()}},
    }))
    (src / "BUILD").write_text('genrule(name="out",srcs=["@result//:value"],outs=["data"],cmd="cat $(SRCS) > $@")')
    (src / "metadata.bzl").write_text('''
def _repo(ctx):
    ctx.file("BUILD", 'exports_files(["value"])')
    ctx.file("value",ctx.attr.value)
repo = repository_rule(implementation=_repo, attrs={"value": attr.string()})
def _ext(ctx):
    text = "a.elems()[:]"
    chars = text.elems()[:]
    chars.append("!")
    if text.elems()[1] != "." or "".join(chars) != "a." + "elems()[:]!":
        fail("string elements changed")
    formatted = json.encode_indent({"z":2,"a":1}, prefix=">", indent="  ")
    if formatted.splitlines() != ["{", '>  "a": 1,', '>  "z": 2', ">}"]:
        fail(formatted)
    item = ctx.path("cache").get_child("mod", "@v", "version.mod")
    fetch = ctx.download(ctx.facts["url"], output=item, sha256=ctx.facts["digest"], block=False)
    if not fetch.wait().success:
        fail("download failed")
    check = ctx.execute(["cat", str(item)])
    if check.return_code or check.stdout != ctx.read(item):
        fail("missing or changed staged download")
    repo(name="result",value=check.stdout)
metadata = module_extension(implementation=_ext)
''')
    command = [forge, "build", "//:out", "--src", src, "--cache", src / "cache",
               "--offline", "--adapters=none"]
    result = subprocess.run(command, capture_output=True, text=True)
    assert not result.returncode, result.stderr
    assert (Path(result.stdout.strip()) / "data").read_text() == "verified"
    payload.write_text("tampered")
    result = subprocess.run(command, capture_output=True, text=True)
    assert result.returncode and "checksum" in result.stderr, result
print("Module extension facts and staged download tests passed")

# A generated rule may request a sibling declared later by the same extension.
# Neither that dependency nor a second consumer should repeat module evaluation.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('''module(name="demo")
ext = use_extension("//:multi.bzl", "multi")
use_repo(ext,"first","last")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@first//:value","@last//:value"],outs=["data"],cmd="cat $(SRCS) > $@")')
    (src / "multi.bzl").write_text('''
def _make(ctx):
    ctx.file("BUILD", 'exports_files(["value"])')
    value = ctx.attr.text
    if ctx.attr.reference:
        value += ctx.read(ctx.attr.reference)
    if ctx.attr.sibling:
        sibling = ctx.name[:-len(ctx.original_name)] + ctx.attr.sibling
        value += ctx.read(Label("@@" + sibling + "//:value"))
    ctx.file("value",value)
make = repository_rule(implementation=_make,attrs={"text":attr.string(),"sibling":attr.string(),"reference":attr.label()})
def _ext(ctx):
    print("evaluating sibling extension")
    make(name="first",text="A",sibling="inner")
    make(name="inner",text="B")
    make(name="last",text="C",reference="@inner//:value")
multi = module_extension(implementation=_ext)
''')
    command = [forge, "build", "//:out", "--src", src, "--cache", src / "cache",
               "--offline", "--adapters=none"]
    result = subprocess.run(command, capture_output=True, text=True)
    assert not result.returncode, result.stderr
    assert (Path(result.stdout.strip()) / "data").read_text() == "ABCB"
    assert result.stderr.count("evaluating sibling extension") == 1, result.stderr
    replacement = src / "override"
    replacement.mkdir()
    (replacement / "BUILD").write_text('alias(name="value", actual="@inner//:value")')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@last//:value"],outs=["data"],cmd="cat $(SRCS) > $@")')
    result = subprocess.run([*command, "--override_repository=last=" + str(replacement)], capture_output=True, text=True)
    assert not result.returncode, result.stderr
    assert (Path(result.stdout.strip()) / "data").read_text() == "B"
print("Deferred sibling repository tests passed")

# Repository path strings can be embedded in generated BUILD files. Incidental
# writes to the command's private home must not become repository outputs.
if sys.platform == "linux":
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        src = tmp / "src"
        src.mkdir()
        (src / "MODULE.bazel").write_text("""
module(name="example")
tool = use_repo_rule("//:tool.bzl", "tool")
tool(name="local_tool")
""")
        (src / "tool.bzl").write_text("""
def _tool(ctx):
    result = ctx.execute(["/bin/sh", "-ec", 'echo $$ > "$HOME/telemetry"; echo $$ > "$TMPDIR/scratch"'])
    if result.return_code:
        fail(result.stderr)
    ctx.file("BUILD.bazel", 'exports_files(["value"])')
    ctx.file("value", str(ctx.path("absent")))
tool = repository_rule(implementation=_tool)
""")
        (src / "BUILD").write_text("""
genrule(name="out", srcs=["@local_tool//:value"], outs=["data"], cmd="cat $< > $@")
""")
        dump = tmp / "graph.json"
        command = [forge, "build", "//:out", "--src", src, "--cache", tmp / "cache",
                   "--dump", dump, "--offline", "--adapters=none"]
        first = subprocess.run(command, capture_output=True, text=True, check=True)
        roots = json.loads(dump.read_text())["bzlmod"]["repositories"]
        repo = next(Path(v) for k, v in roots.items() if k.endswith("local_tool"))
        assert not (repo / "telemetry").exists() and not (repo / "scratch").exists()
        second = subprocess.run(command, capture_output=True, text=True, check=True)
        assert "analysis: hit" in second.stderr and first.stdout == second.stdout
        assert repo in map(Path, json.loads(dump.read_text())["bzlmod"]["repositories"].values())
    print("Repository staging path and scratch file tests passed")
