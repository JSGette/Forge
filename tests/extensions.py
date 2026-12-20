"""Module extensions, repository rules and verified archive overrides."""
import base64
import hashlib
from pathlib import Path
import subprocess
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
def _repo(ctx):
    ctx.file("BUILD.bazel", 'exports_files(["value"])', executable = False)
    ctx.file("value",ctx.attr.text + "\\n", executable = False)
write_repo = repository_rule(implementation=_repo, attrs={"text":attr.string()})
''')
    (src / "ext.bzl").write_text('''
load(":repo.bzl","write_repo")
def _impl(ctx):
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
    git("add", "BUILD", "MODULE.bazel", "value")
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
