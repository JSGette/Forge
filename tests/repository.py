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
        alias = tarfile.TarInfo("root/alias")
        alias.type = tarfile.SYMTYPE
        alias.linkname = "nested"
        archive.addfile(alias)
        archive.add(data, arcname="root/sub/file")
        directory = tarfile.TarInfo("root/other")
        directory.type = tarfile.SYMTYPE
        directory.linkname = "sub"
        archive.addfile(directory)
    def pin(file):
        return hashlib.sha256(file.read_bytes()).hexdigest()

    (src / "MODULE.bazel").write_text('''module(name="demo")
repo = use_repo_rule("//:demo.bzl", "repo")
repo(name="dep")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@dep//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    definition = src / "demo.bzl"
    definition.write_text(f'''
load("@bazel_tools//tools/build_defs/repo:cache.bzl", "get_default_canonical_id")
load("@bazel_tools//tools/build_defs/repo:utils.bzl", "get_auth")
def _make(ctx):
    ctx.download("{data.as_uri()}", "file", sha256="{pin(data)}")
    ctx.download_and_extract("{tar.as_uri()}", output="dest", sha256="{pin(tar)}", stripPrefix="root",
                             canonical_id=get_default_canonical_id(ctx, ["{tar.as_uri()}"]),
                             auth=get_auth(ctx, ["{tar.as_uri()}"]))
    ctx.symlink("dest/alias", "linked")
    if not ctx.delete("dest") or ctx.path("dest/nested").exists:
        fail("bad directory delete")
    ctx.template("text", Label("//:template"), {{"@VALUE@": ctx.read("file")}})
    result = ctx.execute(["/bin/sh","-c","cat text linked > value && echo $MSG"], environment={{"MSG":"ok"}})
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
    original = definition.read_text()
    flag = "--download_sha256=" + tar.as_uri() + "="
    mismatch = subprocess.run(cmd + [flag + "0"*64], text=True, capture_output=True)
    assert mismatch.returncode and "conflicting download pins" in mismatch.stderr, mismatch
    definition.write_text(original.replace(f'sha256="{pin(tar)}", ', ""))
    missing = subprocess.run(cmd, text=True, capture_output=True)
    assert missing.returncode and "integrity pin" in missing.stderr, missing
    mismatch = subprocess.run(cmd + [flag + "0"*64], text=True, capture_output=True)
    assert mismatch.returncode and "checksum mismatch" in mismatch.stderr, mismatch
    out = Path(subprocess.check_output(cmd + [flag + pin(tar)], text=True).strip())
    assert (out / "result").read_text() == "twodatadata"
    definition.write_text(original.replace(f', sha256="{pin(data)}"', ""))
    out = Path(subprocess.check_output(cmd + ["--download_sha256=" + data.as_uri() + "=" + pin(data)], text=True).strip())
    assert (out / "result").read_text() == "twodatadata"
    definition.write_text(original.split('    ctx.symlink("dest/alias"')[0] +
        """    ctx.file("BUILD", 'filegroup(name="value",srcs=["dest/other/file"])')
repo = repository_rule(implementation=_make)
""")
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "result").read_text() == "data"
    definition.write_text(original)
    outside = src / "outside.tar.gz"
    with tarfile.open(outside, "w:gz") as archive:
        archive.add(data, arcname="other")
        alias.linkname = "../other"
        archive.addfile(alias)
    good = definition.read_text()
    definition.write_text(good.replace(tar.as_uri(), outside.as_uri()).replace(pin(tar), pin(outside)))
    p = subprocess.run(cmd, text=True, capture_output=True)
    assert p.returncode and "invalid archive symlink" in p.stderr, p
    definition.write_text(good.replace(pin(data), "0" * 64))
    p = subprocess.run(cmd, text=True, capture_output=True)
    assert p.returncode and "checksum mismatch" in p.stderr, p
print("Repository context tests passed")

# Repository environment is opt-in. Track keys as digests, including empty values.
with tempfile.TemporaryDirectory() as work:
    import os
    import json
    src = Path(work)
    (src / ".bazelversion").write_text("9.4.0\n")
    (src / "MODULE.bazel").write_text('''module(name="demo")
repo = use_repo_rule("//:demo.bzl", "repo")
repo(name="dep")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@dep//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    (src / "template").write_text("value=@VALUE@")
    (src / "demo.bzl").write_text('''
def _make(ctx):
    if not ctx.os.name or not ctx.os.arch or native.bazel_version != "9.4.0":
        fail("missing host information")
    if ctx.which("sh") == None or ctx.which("not-on-path-forge") != None:
        fail("unexpected tool lookup")
    value = ctx.getenv("FORGE_TEST_VAR", "fallback")
    if ctx.os.environ.get("FORGE_TEST_VAR", "fallback") != value:
        fail("inconsistent repository environment")
    ctx.report_progress(value)
    template = ctx.path(Label("@@//:template"))
    if not template.exists or template.basename != "template" or ctx.path("value").exists:
        fail("bad repository input")
    ctx.watch(template)
    ctx.symlink(template, ctx.path("copy"))
    ctx.template(ctx.path("value"), ctx.path("copy"), {"@VALUE@": value})
    if not ctx.delete(ctx.path("copy")):
        fail("bad path deletion")
    if not ctx.path("value").exists or ctx.read(ctx.path("value")) != "value=" + value:
        fail("bad staged file")
    opaque = ctx.path("/etc/passwd")
    if str(opaque) != "/etc/passwd" or opaque.exists:
        fail("undeclared host path exposed")
    release = ctx.path("/etc/os-release")
    if release.exists:
        ctx.watch(release)
        if not ctx.read(release):
            fail("empty OS metadata")
    ctx.file("BUILD", 'exports_files(["value"])')
repo = repository_rule(implementation=_make)
''')
    dump = src / "dump.json"
    cmd = [forge, "build", "//:out", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none", "--dump", dump]
    env = dict(os.environ, FORGE_TEST_VAR="inherited-example")
    seen = set()
    for args, expected in [([], "fallback"), (["--repo_env=FORGE_TEST_VAR"], "inherited-example"),
                           (["--repo_env", "FORGE_TEST_VAR=literal=example"], "literal=example"),
                           (["--repo_env=FORGE_TEST_VAR="], "")]:
        p = subprocess.run(cmd + args, env=env, text=True, capture_output=True, check=True)
        assert (Path(p.stdout.strip()) / "result").read_text() == "value=" + expected
        if expected:
            assert expected not in p.stderr and expected not in dump.read_text()
        seen.add(json.loads(dump.read_text())["bzlmod"]["inputs"]["repo_env:FORGE_TEST_VAR"])
    assert len(seen) == 4
print("Repository environment tests passed")

# SDK extensions apply pinned workspace patches to files in the private
# repository tree. Changing the patch must invalidate the generated files.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "MODULE.bazel").write_text('''module(name="example")
repo = use_repo_rule("//:sdk.bzl", "repo")
repo(name="sdk", patches=["//:update.patch"])
''')
    (src / "sdk.bzl").write_text(r'''
load("@bazel_tools//tools/build_defs/repo:utils.bzl", "patch", "read_user_netrc", "use_netrc")
def _impl(ctx):
    if use_netrc(read_user_netrc(ctx), [], {}):
        fail("unexpected credentials")
    ctx.file("BUILD", 'exports_files(["value"])')
    ctx.file("value", "old\n", executable=False)
    patch(ctx, patch_args=["-p1"])
repo = repository_rule(implementation=_impl, attrs={"patches": attr.label_list()})
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@sdk//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    cmd = [forge, "build", "//:out", "--src", src, "--offline", "--cache", src / "cache", "--adapters=none"]
    for value in ["one", "two"]:
        (src / "update.patch").write_text("--- a/value\n+++ b/value\n@@ -1 +1 @@\n-old\n+" + value + "\n")
        out = Path(subprocess.check_output(cmd, text=True).strip())
        assert (out / "result").read_text() == value + "\n"
print("Repository patch tests passed")

# A repository rule may consume a pinned file from a different, deferred
# repository. Preserve every byte while slicing a Python zipapp's shebang.
with tempfile.TemporaryDirectory() as work:
    import io
    import zipfile
    src = Path(work)
    archive = io.BytesIO()
    payload = bytes(range(256)) + b"\x00\xff"
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as z:
        z.writestr("lib/data", payload)
        z.writestr("notice", "license")
    data = src / "program"
    data.write_bytes(b"#!/usr/bin/python3\n" + archive.getvalue())
    (src / "MODULE.bazel").write_text(f'''module(name="example")
http_file = use_repo_rule("@bazel_tools//tools/build_defs/repo:http.bzl", "http_file")
http_file(name="program", url="{data.as_uri()}", sha256="{hashlib.sha256(data.read_bytes()).hexdigest()}")
unpack = use_repo_rule("//:unpack.bzl", "unpack")
unpack(name="archive", src="@program//file:downloaded")
''')
    definition = src / "unpack.bzl"
    definition.write_text(r'''
def _unpack(ctx):
    content = ctx.read(ctx.path(ctx.attr.src))
    ctx.file("tmp.zip", content[content.index("\n") + 1:], legacy_utf8=False)
    out = ctx.path("site-packages")
    ctx.file("tmp.whl", content[content.index("\n") + 1:], legacy_utf8=False)
    ctx.extract("tmp.whl", output=out, type="zip")
    if [(item.basename, item.is_dir) for item in out.readdir()] != [("lib", True), ("notice", False)]:
        fail("bad directory entries")
    if not out.get_child("lib", "data").exists or out.get_child("missing").exists:
        fail("bad child path")
    if ctx.read(out.get_child("notice")) != "license":
        fail("bad wheel")
    ctx.extract("tmp.zip", rename_files={"lib/data":"result"})
    if not ctx.delete("tmp.zip") or ctx.delete("tmp.zip"):
        fail("bad delete")
    for key in "notice", "notice":
        if ctx.read(key) != "license":
            fail("bad notice")
    ctx.file("BUILD", 'exports_files(["result"])')
unpack = repository_rule(implementation=_unpack, attrs={"src":attr.label(mandatory=True)})
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@archive//:result"],outs=["value"],cmd="cat $(SRCS) > $@")')
    cmd = [forge, "build", "//:out", "--src", src, "--offline", "--cache", src / "cache", "--adapters=none"]
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "value").read_bytes() == payload
    for target, msg in [("../escape", "invalid relative path"), ("notice", "duplicate archive output")]:
        original = definition.read_text()
        definition.write_text(original.replace('"lib/data":"result"', f'"lib/data":"{target}"'))
        failed = subprocess.run(cmd, text=True, capture_output=True)
        assert failed.returncode and msg in failed.stderr, failed
        definition.write_text(original)
print("Chained repository ZIP tests passed")

# A local mirror is visible only with both the caller's file URL and an
# explicit override. A repository command may use a different working directory.
with tempfile.TemporaryDirectory() as work:
    src = Path(work) / "src"
    src.mkdir()
    mirror = Path(work) / "mirror"
    mirror.mkdir()
    (src / "MODULE.bazel").write_text('''module(name="demo")
repo = use_repo_rule("//:tool.bzl","repo")
repo(name="dep")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@dep//:value"],outs=["result"],cmd="cat $(SRCS) > $@")')
    (src / "tool.bzl").write_text('''
def _make(ctx):
    ctx.file("BUILD", 'exports_files(["value"])')
    ctx.file("subdir/msg", "!")
    output = ctx.path("").get_child("value")
    cmd = 'cat "${MIRROR#file://}/data" msg > "$1" && ! touch "${MIRROR#file://}/written"'
    result = ctx.execute(["/bin/sh", "-ec", cmd, "test", str(output)], working_directory = "subdir", timeout = 20)
    if result.return_code:
        fail("mirror unavailable: " + result.stderr)
repo = repository_rule(implementation=_make)
''')
    command = [forge, "build", "//:out", "--src", src, "--cache", src.parent / "cache",
               "--offline", "--adapters=none", "--repo_env=MIRROR=" + mirror.as_uri()]
    (mirror / "data").write_text("one")
    p = subprocess.run(command, capture_output=True, text=True)
    assert p.returncode and "mirror unavailable" in p.stderr, p
    command.append("--override_repository=mirror=" + str(mirror))
    for value in ["one", "two"]:
        (mirror / "data").write_text(value)
        p = subprocess.run(command, capture_output=True, text=True)
        assert not p.returncode, p.stderr
        assert (Path(p.stdout.strip()) / "result").read_text() == value + "!"
        assert not (mirror / "written").exists()
print("Read-only repository mirror tests passed")

# A small Debian archive with a single raw Zstandard block. This does not
# require Debian tools or a system compressor to run the test.
with tempfile.TemporaryDirectory() as work:
    import io
    src = Path(work)
    def member(name, data):
        header = f"{name:<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}`\n"
        return header.encode() + data + b"\n" * (len(data) % 2)

    def package(target, kind="deb", compression="zst"):
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w") as archive:
            item = tarfile.TarInfo("./usr/src/header")
            item.size = 4
            archive.addfile(item, io.BytesIO(b"demo"))
            item = tarfile.TarInfo("./lib/link")
            item.type = tarfile.SYMTYPE
            item.linkname = target
            archive.addfile(item)
        data = buf.getvalue()
        frame = b"\x28\xb5\x2f\xfd\x60" + (len(data)-256).to_bytes(2, "little")
        frame += (len(data)*8 + 1).to_bytes(3, "little") + data
        if compression == "xz":
            import lzma
            frame = lzma.compress(data)
        elif compression == "gz":
            import gzip
            frame = gzip.compress(data)
        archive = src / "payload.deb"
        archive.write_bytes(b"!<arch>\n" + member("debian-binary", b"2.0\n") + member("data.tar." + compression, frame))
        (src / "repo.bzl").write_text(f'''
def _make(ctx):
    ctx.download_and_extract("{archive.as_uri()}", output="deb", type="{kind}", sha256="{pin(archive)}")
    ctx.extract("deb/data.tar.{compression}")
    ctx.delete("deb")
    ctx.file("BUILD", 'exports_files(["lib/link"])')
pkg = repository_rule(implementation=_make)
''')

    (src / "MODULE.bazel").write_text('''module(name="example")
pkg = use_repo_rule("//:repo.bzl", "pkg")
pkg(name="headers")
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@headers//:lib/link"],outs=["value"],cmd="cat $(SRCS) > $@")')
    cmd = [forge, "build", "//:out", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    for target, kind, compression in [
        ("/usr/src/header", "deb", "zst"),
        ("../usr/src/header", "ar", "xz"),
        ("../usr/src/header", ".ar", "gz"),
        ("../usr/src/header", "deb", "zst"),
    ]:
        package(target, kind, compression)
        path = Path(subprocess.check_output(cmd, text=True).strip())
        assert (path / "value").read_bytes() == b"demo"
    # Reuse the virtual symlink on a warm extraction. A damaged private
    # index is a miss, and is replaced after successful extraction.
    index = src / "cache/bzlmod/tar-index"
    manifests = list(index.iterdir())
    assert len(manifests) == 4
    cached = {p: p.stat().st_ino for p in manifests}
    path = Path(subprocess.check_output(cmd, text=True).strip())
    assert (path / "value").read_bytes() == b"demo"
    assert all(p.stat().st_ino == ino for p, ino in cached.items())
    for p in manifests:
        p.write_bytes(b"invalid")
    path = Path(subprocess.check_output(cmd, text=True).strip())
    assert (path / "value").read_bytes() == b"demo"
    assert sum(p.read_bytes() != b"invalid" for p in manifests) == 1
    definition = src / "repo.bzl"
    original = definition.read_text()
    definition.write_text(original.replace('type="deb"', 'type=".deb"').replace(
        'ctx.extract("deb/data.tar.zst")', 'ctx.extract("deb/data.tar.zst", output="lib", stripPrefix="usr/src")').replace('lib/link', 'lib/header'))
    (src / "BUILD").write_text((src / "BUILD").read_text().replace('lib/link', 'lib/header'))
    path = Path(subprocess.check_output(cmd, text=True).strip())
    assert (path / "value").read_bytes() == b"demo"
    definition.write_text(original.replace('ctx.extract("deb/data.tar.zst")', 'ctx.extract("deb/data.tar.zst", strip_prefix="lib")'))
    bad = subprocess.run(cmd, text=True, capture_output=True)
    assert bad.returncode and "link escaped stripped archive directory" in bad.stderr, bad
    (src / "BUILD").write_text((src / "BUILD").read_text().replace('lib/header', 'lib/link'))
    package("../../escape")
    bad = subprocess.run(cmd, text=True, capture_output=True)
    assert bad.returncode and "link escaped archive root" in bad.stderr, bad
print("Debian repository extraction tests passed")

# Registry endpoints may be provided by HTTPS JSON metadata. Strict
# lockfile mode still requires and validates its recorded checksum.
with tempfile.TemporaryDirectory() as tmp:
    import json
    src = Path(tmp)
    url = "https://example.invalid/config.json"
    payload = b'{"value":"registry"}'
    digest = hashlib.sha256(payload).hexdigest()
    downloads = src / "cache/bzlmod/downloads"
    downloads.mkdir(parents=True)
    (downloads / hashlib.sha256((url + "\0" + digest).encode()).hexdigest()).write_bytes(payload)
    (src / "MODULE.bazel").write_text('''module(name="example")
repo = use_repo_rule("//:demo.bzl", "repo")
repo(name="dep")
''')
    (src / "demo.bzl").write_text(f'''
def _impl(ctx):
    ctx.download("{url}", "config.json", headers={{}})
    ctx.file("value", json.decode(ctx.read("config.json"))["value"])
    ctx.file("BUILD", 'exports_files(["value"])')
repo = repository_rule(implementation=_impl)
''')
    (src / "BUILD").write_text('genrule(name="out",srcs=["@dep//:value"],outs=["value"],cmd="cp $< $@")')
    cmd = [forge, "build", "//:out", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none", "--lockfile_mode=error"]
    (src / "MODULE.bazel.lock").write_text("{}")
    result = subprocess.run(cmd, capture_output=True, text=True)
    assert result.returncode and "missing registry pin" in result.stderr, result
    (src / "MODULE.bazel.lock").write_text(json.dumps({"registryFileHashes": {url: digest}}))
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "value").read_text() == "registry"
    (src / "MODULE.bazel.lock").write_text(json.dumps({"registryFileHashes": {url: digest.upper()}}))
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "value").read_text() == "registry"
    # Repository rules can supply uppercase pins for an already cached
    # executable, regardless of the casing used by the original download.
    store = downloads / "sha256"
    store.mkdir(exist_ok=True)
    (store / digest).write_bytes(payload)
    rule = src / "demo.bzl"
    rule.write_text(rule.read_text().replace(
        f'ctx.download("{url}", "config.json", headers={{}})',
        f'ctx.download("https://example.invalid/program", "config.json", executable=True, sha256="{digest.upper()}")',
    ))
    out = Path(subprocess.check_output(cmd, text=True).strip())
    assert (out / "value").read_text() == "registry"
    (store / digest).write_bytes(b"corrupt")
    result = subprocess.run(cmd, text=True, capture_output=True)
    assert result.returncode and "checksum mismatch" in result.stderr, result
print("Repository JSON metadata tests passed")
