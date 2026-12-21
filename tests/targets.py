"""Pattern expansion, ordered exclusions and aggregate output directories."""
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "pkg"
    pkg.mkdir()
    (src / ".bazelignore").write_text("# nested workspace\nvendor\n")
    (src / "vendor").mkdir()
    (src / "vendor/BUILD").write_text("invalid package!")
    (src / "BUILD").write_text("""
filegroup(name="all_files", srcs=["//pkg:group", "//pkg:b/item"])
filegroup(name="empty")
genrule(name="manual", outs=["wrong"], tags=["manual"], cmd="exit 1")
config_setting(name="debug", values={"compilation_mode":"dbg"})
sh_test(name="demo", srcs=["demo.sh"])
test_suite(name="quick", tests=[":demo"])
""")
    (src / "demo.sh").write_text('#!/bin/sh\necho "demo:$*"\n')
    (pkg / "input").write_text("input")
    (pkg / "BUILD").write_text("""
genrule(name="pair", outs=["a/item","b/item"], cmd="echo A > $(location :a/item) && echo B > $(location :b/item)")
filegroup(name="group", srcs=["input", ":a/item"])
sh_test(name="other", srcs=["other.sh"])
""")
    (pkg / "other.sh").write_text('#!/bin/sh\necho other\n')

    def cli(*args, ok=True):
        result = subprocess.run([forge, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline", *args], text=True,
                                capture_output=True, timeout=30)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip().splitlines() if ok else result.stderr

    def build(*args):
        return list(map(Path, cli("build", *args)))

    group, = build("//pkg:group", "--sandbox")
    assert (group / "pkg/a/item").read_text() == "A\n"
    assert (group / "pkg/input").read_text() == "input"
    assert not (group / "pkg/b").exists()
    root, empty = build("//:all_files", "//:empty")
    assert (root / "pkg/b/item").read_text() == "B\n"
    assert empty.is_dir() and not list(empty.iterdir())
    assert build("//:empty") == [empty]
    assert (build("//pkg:input")[0] / "pkg/input").read_text() == "input"
    suite, = build("//:quick", "--sandbox")
    assert (suite / "demo").read_text() == (src / "demo.sh").read_text()
    assert len(build("//...")) == 6
    assert len(build("--", "//...:all", "-//pkg/...")) == 3
    assert len(build("//pkg:*", "-//pkg:group", "//pkg:other")) == 2
    assert len(build("//pkg:all-targets", "-//pkg:all", "//pkg:pair")) == 1
    assert "no build targets" in cli("build", "//pkg:all", "-//pkg/...", ok=False)
    assert "no build targets" in cli("build", "//:quick", "-//:all", ok=False)
    assert build("//:quick", "-//...", "//:demo") == build("//:demo")
    assert cli("test", "--", "//...", "-//pkg/...") == ["demo:"]
    assert cli("test", "//...", "-//:quick") == ["other"]
    assert cli("test", "//:demo", "--", "-//pkg:other") == ["demo:-//pkg:other"]
    assert cli("query", 'kind("sh_test", //...:all)') == ["//:demo", "//pkg:other"]
    (pkg / "input").write_text("changed")
    assert (build("//:all_files")[0] / "pkg/input").read_text() == "changed"
    (pkg / "tool.sh").write_text("#!/bin/sh\necho from-tool\n")
    with (pkg / "BUILD").open("a") as out:
        out.write("""
sh_binary(name="tool", srcs=["tool.sh"])
genrule(name="uses_tool", tools=[":tool"], outs=["written"], cmd="$(location :tool) > $@")
""")
    assert (build("//pkg:uses_tool", "--sandbox")[0] / "written").read_text() == "from-tool\n"

    # The first argument must use the same recursive expansion as later ones.
    external = src / ".external"
    (external / "pkg").mkdir(parents=True)
    (external / "pkg/BUILD").write_text('sh_test(name="demo", srcs=["check"])')
    (external / "pkg/check").write_text("#!/bin/sh\necho external\n")
    repo = f"--override_repository=ext={external}"
    assert cli("query", "tests(@ext//...)", repo) == ["//_forge_external/ext/pkg:demo"]
    assert cli("test", "@ext//...", repo) == ["external"]
    assert cli("test", "//:demo", "@ext//...", "-@ext//pkg/...", repo) == ["demo:"]
    assert build("@ext//pkg/...", repo) == build("@ext//pkg:demo", repo)
print("Target expansion tests passed")
