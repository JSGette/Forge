"""Registry overlays replace archive files before patches without following links."""
import base64
import hashlib
import json
from pathlib import Path
import subprocess
import tarfile
import tempfile


def integrity(path):
    digest = hashlib.sha256(path.read_bytes()).digest()
    return "sha256-" + base64.b64encode(digest).decode()


forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    tmp = Path(work)
    src = tmp / "src"
    src.mkdir()
    registry = tmp / "registry"
    repo = registry / "modules/fixture/1"
    overlay = repo / "overlay"
    (overlay / "nested").mkdir(parents=True)
    (repo / "patches").mkdir()
    (repo / "MODULE.bazel").write_text('module(name="fixture",version="1")')
    (src / "MODULE.bazel").write_text('module(name="demo")\nbazel_dep(name="fixture",version="1")')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@fixture//:files"],outs=["result"],cmd="cat $(SRCS) > $@")')
    archive = tmp / "fixture.tar.gz"
    (tmp / "original").write_text("before\n")
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(tmp / "original", arcname="root/text")
        link = tarfile.TarInfo("root/link")
        link.type = tarfile.SYMTYPE
        link.linkname = "."
        tar.addfile(link)
    (overlay / "BUILD.bazel").write_text('filegroup(name="files",srcs=["text","nested/extra"])')
    (overlay / "text").write_text("after\n")
    extra = overlay / "nested/extra"
    extra.write_text("one")
    patch = repo / "patches/change"
    patch.write_text("--- a/text\n+++ b/text\n@@ -1 +1 @@\n-after\n+patched\n")
    files = {f: integrity(overlay / f) for f in ["BUILD.bazel", "text", "nested/extra"]}

    def publish():
        (repo / "source.json").write_text(json.dumps({
            "url": archive.as_uri(), "integrity": integrity(archive), "strip_prefix": "root",
            "overlay": files, "patches": {"change": integrity(patch)}, "patch_strip": 1,
        }))

    def build(error=None):
        p = subprocess.run([forge, "build", "//:out", "--src", src, "--registry", registry.as_uri(),
                            "--cache", tmp / "cache", "--offline", "--adapters=none"],
                           text=True, capture_output=True)
        if error:
            assert p.returncode and error in p.stderr, p
        else:
            assert p.returncode == 0, p
            return (Path(p.stdout.strip()) / "result").read_text()

    publish()
    assert build() == "patched\none"
    extra.write_text("two")
    build("checksum mismatch")
    files["nested/extra"] = integrity(extra)
    publish()
    assert build() == "patched\ntwo"
    (overlay / "link").mkdir()
    (overlay / "link/bad").write_text("bad")
    files["link/bad"] = integrity(overlay / "link/bad")
    publish()
    build("symlink in overlay path")
    files["../bad"] = files.pop("link/bad")
    publish()
    build("invalid relative path")
print("Registry overlay tests passed")
