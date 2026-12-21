"""Offline repository_ctx operations, isolation and input tracking."""
from pathlib import Path
import hashlib
import subprocess
import tarfile
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as tmp:
    src = Path(tmp).resolve()
    data = src / "payload"
    data.write_text("data")
    tar = src / "fixture.tar.gz"
    with tarfile.open(tar, "w:gz") as archive:
        archive.add(data, arcname="root/nested")
    def pin(file):
        return hashlib.sha256(file.read_bytes()).hexdigest()

    (src / "MODULE.bazel").write_text('''module(name="demo")
repo = use_repo_rule("//:demo.bzl", "repo")
repo(name="dep")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@dep//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    definition = src / "demo.bzl"
    definition.write_text(f'''
def _make(ctx):
    ctx.download("{data.as_uri()}", "file", sha256="{pin(data)}")
    ctx.download_and_extract("{tar.as_uri()}", output="dest", sha256="{pin(tar)}", stripPrefix="root")
    ctx.template("text", Label("//:template"), {{"@VALUE@": ctx.read("file")}})
    result = ctx.execute(["/bin/sh","-c","cat text dest/nested > value && echo $MSG"], environment={{"MSG":"ok"}})
    if result.return_code != 0 or result.stdout.strip() != "ok":
        fail(result.stderr)
    ctx.file("BUILD", 'exports_files(["value"])')
repo = repository_rule(implementation=_make)
''')
    cmd = [forge, "build", "//:out", "--src", src, "--cache", src / "cache", "--offline"]
    for prefix in ["one", "two"]:
        (src / "template").write_text(prefix + "@VALUE@")
        out = Path(subprocess.check_output(cmd, text=True).strip())
        assert (out / "result").read_text() == prefix + "datadata"
    definition.write_text(definition.read_text().replace(pin(data), "0" * 64))
    p = subprocess.run(cmd, text=True, capture_output=True)
    assert p.returncode and "checksum mismatch" in p.stderr, p
print("Repository context tests passed")
