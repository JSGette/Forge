"""Queries must not execute actions. Arguments after -- must be passed verbatim."""
import json
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    opts = ["--src", src, "--cache", src / "cache"]
    (src / "BUILD").write_text("""
genrule(name="in", srcs=["data"], outs=["intermediate"], cmd="exit 6")
genrule(name="out", srcs=[":in"], outs=["output"], cmd="exit 7")
genrule(name="exe", executable=True, outs=["generated.sh"],
        cmd="echo '#!/bin/sh' > $@ && echo 'echo generated' >> $@")
sh_binary(name="script", srcs=["demo.sh"])
sh_test(name="demo", srcs=["demo.sh"], args=["expected"])
""")
    (src / "demo.sh").write_text('#!/bin/sh\nset -eu\necho "$1"\n')
    (src / "data").write_text("no action")
    def cli(*args):
        return subprocess.check_output([forge, *opts, *args], text=True).strip()

    assert cli("query", "deps(//:out, 1)").splitlines() == ["//:in", "//:out"]
    assert cli("query", 'kind("source", deps(//:out))') == "//:data"
    assert cli("cquery", 'filter("in$", deps(//:out))', "--output=label_kind") == "genrule //:in"
    rows = json.loads(cli("aquery", "deps(//:out)"))
    assert [row["label"] for row in rows] == ["//:in", "//:out"]
    assert rows[-1]["attrs"]["cmd"] == "exit 7"
    assert cli("run", "//:script", "--", "--arg=two words") == "--arg=two words"
    assert cli("run", "//:exe") == "generated"
    assert cli("run", "//:exe") == "generated"  # cache hit
    assert cli("test", "//:demo") == "expected"
    assert cli("test", "//:demo", "--sandbox") == "expected"
    assert cli("run", "//:script", "--sandbox", "--", "--arg=x") == "--arg=x"
    nested = src / "pkg"
    nested.mkdir()
    (nested / "BUILD").write_text('sh_test(name="other", srcs=["other.sh"])')
    (nested / "other.sh").write_text("#!/bin/sh\necho nested\n")
    assert cli("query", 'kind("sh_test", //...)').splitlines() == ["//:demo", "//pkg:other"]
    assert cli("query", "//pkg:all") == "//pkg:other"
    assert cli("cquery", 'kind("sh_test", //...)').splitlines() == ["//:demo", "//pkg:other"]
    assert cli("test", "//...", "--sandbox").splitlines() == ["expected", "nested"]
    with (src / "BUILD").open("a") as build:
        build.write('sh_test(name="forward", srcs=["forward.sh"])\n')
        build.write('sh_binary(name="nested", srcs=["forward.sh"])\n')
    (src / "forward.sh").write_text('#!/bin/sh\nexec "$@"\n')
    assert cli("test", "//:forward", "--test_arg", "echo", "--test_arg", "--mode=fast",
               "--test_filter=--expr=a=b") == "--mode=fast --expr=a=b"
    # Both commands must release the cache lock before waiting on a child.
    for command, label in [("run", "//:nested"), ("test", "//:forward")]:
        result = subprocess.check_output(
            [forge, *opts, command, label, "--", forge, *opts, "build", "//:exe"],
            text=True, timeout=15)
        assert (Path(result.strip()) / "generated.sh").is_file()
print("Command tests passed")
