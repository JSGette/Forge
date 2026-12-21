"""Queries traverse the selected universe, never executing BUILD commands."""
import json
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "data").write_text("data")
    (src / "demo.sh").write_text("#!/bin/sh\nexit 9\n")
    (src / "BUILD").write_text("""
genrule(name="left-node", srcs=["data"], outs=["l"], cmd="exit 1")
genrule(name="right", srcs=["data"], outs=["r"], cmd="exit 2")
genrule(name="top", srcs=[":left-node", ":right"], outs=["out"], cmd="exit 3", tags=["a","b"])
genrule(name="other", srcs=[":right"], outs=["unused"], cmd="exit 4")
sh_test(name="demo", srcs=["demo.sh"], data=[":top"])
test_suite(name="quick", tests=[":demo"])
""")
    def query(expr, command="query", *opts, ok=True):
        result = subprocess.run([forge, command, expr, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline", *opts], text=True,
                                capture_output=True, timeout=30)
        assert (result.returncode == 0) == ok, result
        assert "panicked" not in result.stderr
        return result.stdout.splitlines() if ok else result.stderr

    left, right, top, data = "//:left-node", "//:right", "//:top", "//:data"
    assert query("somepath(//:top, //:data)") == [top, left, data]
    assert query("somepath(//:data, //:top)") == []
    assert query("allpaths(//:top, //:data)") == [data, left, right, top]
    assert query("allpaths(//:top, //:right)") == [right, top]
    assert query("rdeps(//:top, //:data, 1)") == [data, left, right]
    assert query("rdeps(//:top, //:right)") == [right, top]
    assert query("rdeps(//:top, //:other)") == []
    assert query('kind("genrule", rdeps(//..., //:right))') == ["//:other", right, top]
    assert query("labels(srcs, //:top)") == [left, right]
    assert query("labels(data, tests(//:quick))") == [top]
    assert query("deps(//:top) except deps(//:left-node)") == [right, top]
    assert query("deps(//:top) ^ deps(//:other)", "cquery") == [data, right]
    assert query("set(//:top //:left-node //:top) union //:right") == [left, right, top]
    assert query("(//:top + //:right) - set(//:right)") == [top]
    assert query("set()") == []
    assert query('attr("tags", "a, b", //:all)') == [top]
    assert query('filter(":(right|top)$", deps(//:top))') == [right, top]
    assert query("deps(kind(genrule, //:all), 0) intersect //:top") == [top]
    rows = json.loads("\n".join(query("deps(//:top, 1)", "aquery")))
    assert [r["label"] for r in rows] == [left, right, top]
    for expr in ["(//:top", "deps(//:top, -1)", "rdeps(//:top)", "//:top +",
                 'filter("oops, //:top)', "unknown(//:top)", "set(//:top, //:right)"]:
        query(expr, ok=False)
    assert "one root" in query("//:top union //:right", "aquery", ok=False)

    # Each generated file should lead back to its own consumers.
    with (src / "BUILD").open("a") as out:
        out.write("""
genrule(name="pair", outs=["a","b"], cmd="exit 5")
alias(name="shortcut", actual=":a")
filegroup(name="only_a", srcs=[":shortcut"])
filegroup(name="only_b", srcs=[":b"])
""")
    for command in ["query", "cquery"]:
        assert query("set(//:a //:b)", command) == ["//:a", "//:b"]
        assert query("labels(actual, //:shortcut)", command) == ["//:a"]
        assert query("labels(srcs, //:only_b)", command) == ["//:b"]
        assert query("somepath(//:only_b, //:a)", command) == []
        assert query("somepath(//:only_a, //:pair)", command) == [
            "//:only_a", "//:shortcut", "//:a", "//:pair"]
        assert query("rdeps(//:all, //:a)", command) == ["//:a", "//:only_a", "//:shortcut"]
        assert query("deps(//:b, 1)", command, "--output=label_kind") == [
            "generated //:b", "genrule //:pair"]
    assert query("deps(//:only_b)", "aquery", "--output=label") == ["//:only_b", "//:pair"]
print("Query tests passed")
