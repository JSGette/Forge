"""Named output groups, private intermediates and provider-only rules."""
import json
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text('''
Flags = provider(fields=["words"])
def _flags(ctx):
    shared = depset(["shared"], order="topological")
    words = depset(["first"], transitive=[
        depset(["left"], transitive=[shared], order="topological"),
        depset(["right"], transitive=[shared], order="topological"),
    ], order="topological")
    return [Flags(words=words)]
flags = rule(implementation=_flags)

def _generate(ctx):
    primary = ctx.actions.declare_file("primary")
    detail = ctx.outputs.report
    meta = ctx.actions.declare_file("extra/meta")
    tmp = ctx.actions.declare_file("temp")
    ctx.actions.write(primary, "main")
    ctx.actions.write(tmp, ",".join(ctx.attr.opts[Flags].words.to_list()))
    ctx.actions.run_shell(inputs=[tmp], outputs=[detail], arguments=[tmp, detail], command='cp "$1" "$2"')
    ctx.actions.write(meta, "meta")
    unused = ctx.actions.declare_file("unused")
    ctx.actions.run_shell(outputs=[unused], command="exit 9", mnemonic="Unused")
    return [
        DefaultInfo(files=depset([primary])),
        OutputGroupInfo(report=depset([detail]), debug=depset([detail, meta]), broken=depset([unused])),
    ]
generate = rule(implementation=_generate, attrs={"opts":attr.label(), "report":attr.output()})

def _consume(ctx):
    main = ctx.actions.declare_file("main")
    extra = ctx.actions.declare_file("optional")
    broken = ctx.attr.src[OutputGroupInfo].broken.to_list()[0]
    ctx.actions.write(main, "ok")
    ctx.actions.run_shell(inputs=[broken], outputs=[extra], arguments=[broken, extra],
                          command='cp "$1" "$2"')
    return [DefaultInfo(files=depset([main])), OutputGroupInfo(extra=depset([extra]))]
consume = rule(implementation=_consume, attrs={"src":attr.label()})

def _copy(ctx):
    source = ctx.attr.src[DefaultInfo].files.to_list()[0]
    ctx.actions.run_shell(inputs=[source], outputs=[ctx.outputs.out],
                          arguments=[source, ctx.outputs.out], command='cp "$1" "$2"')
copy = rule(implementation=_copy, attrs={"src":attr.label(), "out":attr.output()})

def _read(ctx):
    ctx.actions.write(ctx.outputs.out, ctx.attr.src[OutputGroupInfo].debug.to_list()[1].short_path)
read = rule(implementation=_read, attrs={"src":attr.label(), "out":attr.output()})
''')
    (src / "BUILD").write_text('''
load(":rules.bzl", "flags", "generate", "read", "consume", "copy")
flags(name="flags")
generate(name="gen", opts=":flags", report="detail")
alias(name="redirect",actual=":gen")
alias(name="report_alias", actual=":detail")
copy(name="copy", src=":report_alias", out="copied")
consume(name="consumer", src=":gen")
filegroup(name="nested", srcs=[":consumer"])
filegroup(name="debug", srcs=[":gen"],output_group="debug")
filegroup(name="default_files", srcs=[":gen"])
genrule(name="combine",srcs=[":debug"],outs=["combined"],cmd="cat $(SRCS) > $@")
genrule(name="base",srcs=[":gen"],outs=["base.txt"],cmd="cat $< > $@")
genrule(name="both",srcs=[":base",":combine"],outs=["both.txt"],cmd="cat $(SRCS) > $@")
read(name="read", src=":gen", out="info")
''')

    def invoke(*args, ok=True):
        result = subprocess.run([forge, *args, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline"], capture_output=True,
                                text=True, timeout=60)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip() if ok else result.stderr

    def files(label, *args):
        path = Path(invoke("build", label, *args))
        return {str(p.relative_to(path)): p.read_text() for p in path.rglob("*") if p.is_file()}

    detail = "first,left,right,shared"
    assert files("//:flags") == {}
    assert files("//:gen") == {"primary": "main"}
    assert files("//:redirect") == {"primary": "main"}
    assert files("//:detail") == {"detail": detail}
    assert files("//:report_alias") == {"detail": detail}
    assert files("//:copy") == {"copied": detail}
    assert files("//:consumer") == {"main": "ok"}
    assert files("//:nested") == {"main": "ok"}
    actions = json.loads(invoke("aquery", "deps(//:nested)"))
    assert next(a for a in actions if a["label"] == "//:gen")["commands"] == []
    assert "Unused" in invoke("build", "//:consumer", "--output_groups=extra", ok=False)
    assert files("//:consumer") == {"main": "ok"}
    assert files("//:gen", "--output_groups=report") == {"detail": detail}
    assert files("//:gen", "--output_groups=+debug", "--sandbox") == {
        "primary": "main", "detail": detail, "extra/meta": "meta"}
    assert files("//:gen", "--output_groups=+debug,-default") == {"detail": detail, "extra/meta": "meta"}
    assert files("//:gen", "--output_groups=-default") == {}
    assert files("//:debug") == {"detail": detail, "extra/meta": "meta"}
    assert files("//:default_files") == {"primary": "main"}
    assert files("//:combine") == {"combined":detail + "meta"}
    assert files("//:both", "--sandbox") == {"both.txt":"main" + detail + "meta"}
    assert files("//:read") == {"info": "extra/meta"}
    assert "Unused" in invoke("build", "//:gen", "--output_groups=broken", ok=False)
    assert "unknown output group" in invoke("build", "//:gen", "--output_groups=bogus", ok=False)
    graph, = json.loads(invoke("aquery", "//:gen", "--output_groups=report"))
    assert [a["mnemonic"] for a in graph["commands"]] == ["Write", "RunShell"]
print("Output group tests passed")
