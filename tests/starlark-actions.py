"""Declared outputs, command dependencies and providers without project adapters."""
import json
from pathlib import Path
import tempfile
import subprocess

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "pkg"
    pkg.mkdir()
    (pkg / "demo.in").write_text("name=@name@;mode=@mode@\n")
    (pkg / "rules.bzl").write_text('''
Info = provider(fields = ["list"])
def _pair(ctx):
    data = {"z":1, "a":2}
    formatted = json.encode_indent(data, prefix=" ", indent="  ")
    if formatted.splitlines()[1] != '   "a": 2,' or json.decode(formatted) != data:
        fail("bad json formatting", formatted)
    if ctx.var["TARGET_CPU"] not in ["k8", "aarch64", "darwin_x86_64", "darwin_arm64"]:
        fail("bad target CPU")
    if ctx.expand_make_variables("args", "$@ $< $(@)$(<) $(@D)/$@ $$@ $$<", {"@":"out", "<":"in", "@D":"dir"}) != "out in outin dir/out $@ $<":
        fail("bad short make variables")
    if ctx.expand_make_variables("cmd", "$$(LITERAL) $(COMPILATION_MODE) $(CUSTOM)", {"CUSTOM":"ok"}) != "$(LITERAL) " + ctx.var["COMPILATION_MODE"] + " ok":
        fail("bad make variable expansion")
    f = ctx.outputs.header
    g, log = ctx.outputs.parts
    if type(ctx.attr.header) != "Label" or ctx.attr.header.name != "a/file" or ctx.attr.header.package != "pkg":
        fail("expected output label")
    if [v.name for v in ctx.attr.parts] != ["b/file", "build.log"]:
        fail("expected output labels")
    tmp = ctx.actions.declare_file("generated.in", sibling=f)
    if tmp.dirname != f.dirname or tmp.is_source or ctx.file.src.extension != "in":
        fail("bad file metadata")
    ctx.actions.run_shell(inputs=depset([tmp]), outputs=[f, g],
        arguments=[tmp, f, g], command='cat "$1" > "$2"; echo second > "$3"')
    if ctx.attr.src.label.name != "demo.in" or ctx.attr.src.label.package != "pkg":
        fail("bad source label")
    computed = ctx.actions.template_dict()
    computed.add_joined("@mode@", depset([ctx.var["COMPILATION_MODE"]]), join_with=" ", map_each=lambda item: item)
    ctx.actions.expand_template(template=ctx.file.src, output=tmp,
        substitutions={"@name@":ctx.attr.name}, computed_substitutions=computed)
    ctx.actions.write(log, "hidden")
    return [DefaultInfo(files=depset([f,g,f])), Info(list=depset([g]))]
pair = rule(implementation=_pair, attrs={
    "src":attr.label(allow_single_file=True), "header":attr.output(mandatory=True),
    "parts":attr.output_list()})

def _manifest(ctx):
    deps = [t[DefaultInfo].files for t in ctx.attr.srcs]
    all = depset(transitive=deps)
    if ctx.expand_location("$(locations :pair)", short_paths=True) != "pkg/a/file pkg/b/file":
        fail("bad location expansion")
    if ctx.expand_location("$(execpaths :pair)", short_paths=True) != " ".join([f.path for f in ctx.attr.srcs[0][DefaultInfo].files.to_list()]):
        fail("expected execution paths")
    if ctx.expand_location("$(rootpaths :pair)") != "pkg/a/file pkg/b/file":
        fail("expected runfiles paths")
    if ctx.expand_location("$(execpath " + ctx.outputs.list.basename + ")") != ctx.outputs.list.path:
        fail("expected predeclared output path")
    lines = ctx.actions.args().add("--mode", ctx.var["COMPILATION_MODE"], format="mode=%s")
    lines.add_all("--items", all, map_each=lambda f: f.basename,
        before_each="-f", uniquify=True, terminate_with="--")
    lines.add_joined(all, map_each=lambda f: f.basename, join_with=",", format_joined="files=%s")
    lines.add(ctx.attr.other[Info].list.to_list()[0].basename)
    ctx.actions.write(ctx.outputs.list, lines)
manifest = rule(implementation=_manifest, attrs={
    "srcs":attr.label_list(allow_files=True), "other":attr.label(), "list":attr.output()})

def _scripts(ctx):
    script = ctx.actions.declare_file("scripts/run.sh")
    text = ctx.actions.declare_file("text.txt")
    ctx.actions.write(text, "hello", execution_requirements={"supports-path-mapping":""})
    ctx.actions.write(script, "#!/bin/sh\\necho script\\n", is_executable=True)
    return DefaultInfo(files=depset([text,script]), executable=script)
scripts = rule(implementation=_scripts)

def _bad(ctx):
    one = ctx.actions.declare_file("one")
    two = ctx.actions.declare_file("two")
    if ctx.attr.name == "duplicate":
        ctx.actions.write(one,"first")
        ctx.actions.write(one,"second")
    elif ctx.attr.name == "missing":
        ctx.actions.write(one,"only")
    else:
        ctx.actions.run_shell(inputs=[one], outputs=[two], command="exit 9")
        ctx.actions.run_shell(inputs=[two], outputs=[one], command="exit 9")
bad = rule(implementation=_bad)
def _overwrite(ctx):
    f = ctx.actions.declare_file("a/file")
    ctx.actions.write(f, "bad")
overwrite = rule(implementation=_overwrite,attrs={"src":attr.label()})

def _hidden(ctx):
    ctx.actions.write(ctx.outputs.out, "named")
    return DefaultInfo(files=depset([]))
hidden = rule(implementation=_hidden, attrs={"out":attr.output()})

def _inspect(ctx):
    if ctx.files.src != ctx.attr.src[DefaultInfo].files.to_list():
        fail("inconsistent output label")
    ctx.actions.write(ctx.outputs.out, ctx.file.src.short_path)
inspect_files = rule(implementation=_inspect, attrs={"src":attr.label(), "out":attr.output()})

def _pass_info(ctx):
    return [ctx.attr.src[Info]]
pass_info = rule(implementation=_pass_info, attrs={"src":attr.label()})

def _render(ctx):
    template = ctx.attr.src[Info].list.to_list()[0]
    ctx.actions.expand_template(template=template, output=ctx.outputs.out, substitutions={"second":"rendered"})
render = rule(implementation=_render, attrs={"src":attr.label(), "out":attr.output()})
''')
    (pkg / "BUILD").write_text('''
load(":rules.bzl","pair","manifest","scripts","bad","overwrite","hidden","inspect_files","pass_info","render")
hidden(name="hidden",out="named")
alias(name="named_alias",actual=":named")
filegroup(name="picked",srcs=[":named"])
filegroup(name="defaults",srcs=[":hidden"])
inspect_files(name="inspect",src=":named",out="path")
genrule(name="copy_named",srcs=[":named_alias"],outs=["copied"],cmd="cat $< > $@")
pair(name="pair", src="demo.in", header="a/file", parts=["b/file","build.log"])
pass_info(name="info",src=":pair")
render(name="render",src=":info",out="rendered")
alias(name="redirect",actual=":pair")
genrule(name="joined",srcs=[":pair"],outs=["combined"],cmd="cat $(locations :pair) > $@")
filegroup(name="pick",srcs=[":build.log"])
manifest(name="manifest",srcs=[":pair",":pick",":demo.in",":a/file"],other=":redirect",list="report")
scripts(name="scripts")
bad(name="duplicate")
bad(name="cycle")
bad(name="missing")
overwrite(name="overwrite",src=":pair")
''')

    def cli(*args, ok=True):
        result = subprocess.run([forge, *args, "--src", src, "--cache", src / ".cache",
                                 "--adapters=none", "--offline"], capture_output=True,
                                text=True, timeout=60)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip() if ok else result.stderr

    assert (Path(cli("build", "//pkg:picked")) / "pkg/named").read_text() == "named"
    assert not list(Path(cli("build", "//pkg:defaults")).iterdir())
    assert (Path(cli("build", "//pkg:inspect")) / "path").read_text() == "pkg/named"
    assert (Path(cli("build", "//pkg:copy_named", "--sandbox")) / "copied").read_text() == "named"
    result = Path(cli("build", "//pkg:pair", "--sandbox"))
    assert (result / "pkg/a/file").read_text() == "name=pair;mode=fastbuild\n"
    assert (result / "pkg/b/file").read_text() == "second\n"
    assert (result / "pkg/build.log").read_text() == "hidden"
    assert not (result / "pkg/a/generated.in").exists()
    assert Path(cli("build", "//pkg:a/file", "--sandbox")) == result
    assert (Path(cli("build", "//pkg:pick")) / "pkg/build.log").read_text() == "hidden"
    assert (Path(cli("build", "//pkg:render", "--sandbox")) / "rendered").read_text() == "rendered\n"
    assert cli("query", "labels(srcs, //pkg:pick)") == "//pkg:build.log"
    assert cli("query", "labels(generator, //pkg:build.log)") == "//pkg:pair"
    joined = Path(cli("build", "//pkg:joined", "-c", "opt"))
    assert (joined / "combined").read_text() == "name=pair;mode=opt\nsecond\n"
    report = Path(cli("build", "//pkg:manifest"))
    assert (report / "report").read_text().splitlines() == [
        "--mode","mode=fastbuild","--items","-f","file","-f","build.log","-f","demo.in","--",
        "files=file,file,build.log,demo.in","file"]
    assert cli("run", "//pkg:scripts", "--sandbox") == "script"
    assert "multiple actions generate" in cli("//pkg:duplicate", ok=False)
    assert "cycle through" in cli("//pkg:cycle", ok=False)
    assert "overwrites dependency" in cli("//pkg:overwrite", ok=False)
    assert "missing declared output" in cli("//pkg:missing", ok=False)
    graph, = json.loads(cli("aquery", "//pkg:pair"))
    assert [a["mnemonic"] for a in graph["commands"]] == ["TemplateExpand", "RunShell", "Write"]
    (pkg / "demo.in").write_text("changed\n")
    assert (Path(cli("//pkg:joined")) / "combined").read_text() == "changed\nsecond\n"
    with (pkg / "BUILD").open("a") as out:
        out.write('pair(name="incomplete")\n')
    assert "missing mandatory attribute header" in cli("//pkg:incomplete", ok=False)
print("Starlark action tests passed")

# External File.short_path uses the repository name, independently of
# the internal execution path or the apparent name at the call site.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    dep = src / "dep"
    (dep / "pkg").mkdir(parents=True)
    (dep / "MODULE.bazel").write_text('module(name="example",version="1")')
    (dep / "pkg/data").write_text("ok")
    (dep / "pkg/BUILD").write_text('exports_files(["data"])\ngenrule(name="header", outs=["include/auto.h"],cmd="echo ok > $@")')
    (src / "MODULE.bazel").write_text('''
module(name="root")
bazel_dep(name="example",repo_name="alias",version="1")
local_path_override(module_name="example",path="dep")
''')
    (src / "BUILD").write_text('load(":defs.bzl","check")\ncheck(name="probe",src="@alias//pkg:data",header="@alias//pkg:header",out="result")')
    (src / "defs.bzl").write_text('''
def _check(ctx):
    f = ctx.file.src
    if not f.is_source or f.owner.package != "pkg" or not f.owner.workspace_name:
        fail("bad owner " + str(f.owner))
    if f.path != f.owner.workspace_root + "/pkg/data" or f.root.path != "":
        fail("bad source execution path " + f.path)
    expected = "../" + f.owner.workspace_name + "/pkg/data"
    if f.short_path != expected or ctx.expand_location("$(location @alias//pkg:data)", short_paths=True) != expected:
        fail("bad short path " + f.short_path)
    header = ctx.file.header
    # External include paths are formed by joining the bin and workspace roots.
    include_dir = header.root.path + "/" + header.owner.workspace_root + "/pkg/include"
    if header.is_source or header.root.path != ctx.bin_dir.path or header.path != include_dir + "/auto.h":
        fail("bad generated artifact root " + header.root.path)
    if header.short_path != "../" + f.owner.workspace_name + "/pkg/include/auto.h":
        fail("bad generated short path " + header.short_path)
    ctx.actions.run_shell(inputs=[header], outputs=[ctx.outputs.out],
                          arguments=[include_dir, ctx.outputs.out],
                          command='printf %s "$(cat "$1/auto.h")" > "$2"')
check = rule(implementation=_check, attrs={"src":attr.label(), "header":attr.label(), "out":attr.output()})
''')
    out = Path(subprocess.check_output([forge, "build", "//:probe", "--src", src,
               "--cache", src / "cache", "--offline", "--adapters=none"], text=True).strip())
    assert (out / "result").read_text() == "ok"
print("External file path tests passed")

# Linked source tools resolve back to the original source in a consumer.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    script = src / "program.sh"
    script.write_text("#!/bin/sh\necho linked\n")
    script.chmod(0o755)
    (src / "links.bzl").write_text("""
def _link(ctx):
    f = ctx.actions.declare_file(ctx.label.name + ".sh")
    if type(ctx.file.src) != "File" or type(depset()) != "depset" or type(ctx.runfiles()) != "runfiles":
        fail("bad build types")
    ctx.actions.symlink(output=f, target_file=ctx.file.src, is_executable=True)
    return [DefaultInfo(executable=f)]
make_link = rule(implementation=_link, executable=True, attrs={"src":attr.label(allow_single_file=True)})
""")
    (src / "BUILD").write_text('''load(":links.bzl","make_link")
make_link(name="alias",src="program.sh")
genrule(name="out",srcs=[":alias","program.sh"],outs=["value"],cmd="test $(location :alias) -ef $(location program.sh) && $(location :alias) > $@")
''')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//:alias", *opts], text=True).strip())
    assert (out / "alias.sh").read_bytes() == script.read_bytes()
    out = Path(subprocess.check_output([forge, "build", "//:out", *opts], text=True).strip())
    assert (out / "value").read_text() == "linked\n"
    script.chmod(0o644)
    result = subprocess.run([forge, "build", "//:alias", *opts], capture_output=True, text=True)
    assert result.returncode and "not executable" in result.stderr, result.stderr
print("Symlink action tests passed")

# A response file is an internal prerequisite of the consuming step.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "params.bzl").write_text("""
def _params(ctx):
    f = ctx.actions.declare_file("sub/result")
    args = ctx.actions.args().use_param_file("@%s", use_always=True)
    args.set_param_file_format("multiline").add("--name", "a b").add_all(["", "end"])
    ctx.actions.run_shell(arguments=[args, f], outputs=[f], command='cat "${1#@}" > "$2"')
    return [DefaultInfo(files=depset([f]))]
params = rule(implementation=_params)
""")
    (src / "BUILD").write_text('load(":params.bzl","params")\nparams(name="p")\n')
    opts = ["--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    out = Path(subprocess.check_output([forge, "build", "//:p", *opts], text=True).strip())
    assert (out / "result").read_bytes() == b"--name\na b\n\nend\n"
    assert not list(out.rglob("*.params-*"))
    rule = src / "params.bzl"
    rule.write_text(rule.read_text().replace(
        'args.set_param_file_format("multiline").add("--name", "a b").add_all(["", "end"])',
        """args.add_all(["out/p+kg/file.crf", ".lib,.so", "foo=bar", "", "a b", "a'b", "$HOME"])""",
    ))
    out = Path(subprocess.check_output([forge, "build", "//:p", *opts], text=True).strip())
    assert (out / "result").read_text().splitlines() == [
        "out/p+kg/file.crf", ".lib,.so", "foo=bar", "''", "'a b'", r"'a'\''b'", "'$HOME'",
    ]
    rule.write_text(rule.read_text().split("    args.add_all(")[0] + """
    args.add("--file", "a b").add("--verbose").add("input")
    args.add_joined("--list", ["a","b"], join_with=",")
    args.add_all(["x","y"], before_each="--item")
    args.set_param_file_format("flag_per_line")
    ctx.actions.run_shell(arguments=[args, f], outputs=[f], command='test "$1" = input && cat "${2#@}" > "$3"')
    return [DefaultInfo(files=depset([f]))]
params = rule(implementation=_params)
""")
    out = Path(subprocess.check_output([forge, "build", "//:p", *opts], text=True).strip())
    assert (out / "result").read_text().splitlines() == [
        "--file=a b", "--verbose", "--list=a,b", "--item=x", "--item=y",
    ]
print("Parameter file tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "tree.bzl").write_text('''
def _make(ctx):
    tree = ctx.actions.declare_directory("tree")
    if not tree.is_directory:
        fail("tree expected")
    ctx.actions.run_shell(outputs=[tree], command="mkdir $1/nested && " + ctx.attr.command, arguments=[tree.path])
    return [DefaultInfo(files=depset([tree]))]
produce = rule(implementation=_make, attrs={"command":attr.string()})
def _read(ctx):
    if not ctx.file.tree.is_directory or not ctx.files.tree[0].is_directory:
        fail("lost directory type")
    ctx.actions.run_shell(outputs=[ctx.outputs.out], inputs=[ctx.file.tree], arguments=[ctx.file.tree.path, ctx.outputs.out.path], command="cat $1/nested/value > $2")
read_tree = rule(implementation=_read, attrs={"tree":attr.label(allow_single_file=True), "out":attr.output()})
''')
    def declare(command):
        (src / "BUILD").write_text(f'''load(":tree.bzl", "produce", "read_tree")
produce(name="make", command="{command}")
read_tree(name="read", tree=":make", out="result")
''')
    def build(target):
        return subprocess.run([forge, "build", "--src", src, "--cache", src / "cache",
                               "--offline", "--adapters=none", "//:" + target], capture_output=True, text=True)
    for value in ("one", "two"):
        declare("printf " + value + " > $1/nested/value")
        run = build("read")
        assert run.returncode == 0, run.stderr
        assert (Path(run.stdout.strip()) / "result").read_text() == value
        cached = build("make")
        assert cached.returncode == 0 and "hit " in cached.stderr, cached.stderr
        assert (Path(cached.stdout.strip()) / "tree/nested/value").read_text() == value
    declare("ln -s /etc/passwd $1/nested/value")
    bad = build("make")
    assert bad.returncode and "unsupported tree entry" in bad.stderr, bad.stderr
print("Declared directory tests passed")

with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    pkg = src / "pkg"
    pkg.mkdir()
    (pkg / "rules.bzl").write_text('''
def _impl(ctx):
    linked = ctx.actions.declare_shareable_artifact(ctx.attr.dest)
    stamped = ctx.actions.declare_file("data")
    ctx.actions.run_shell(
        inputs=[ctx.info_file, ctx.version_file],
        outputs=[stamped],
        arguments=[ctx.info_file.path, ctx.version_file.path, stamped.path],
        command="cat $1 $2 > $3 && printf done >> $3",
    )
    ctx.actions.symlink(output=linked, target_file=stamped, use_exec_root_for_source=False)
    repeated = ctx.actions.declare_shareable_artifact(ctx.attr.dest)
    ctx.actions.symlink(output=repeated, target_file=ctx.info_file if ctx.attr.name == "conflict" else stamped)
    return [DefaultInfo(files=depset([linked]))]
link_rule = rule(implementation=_impl, attrs={"dest":attr.string()})
''')
    (pkg / "BUILD").write_text('''load(":rules.bzl", "link_rule")
link_rule(name="ok", dest="_solib/test.so")
link_rule(name="outside", dest="../../bad")
link_rule(name="conflict", dest="_solib/test.so")
''')
    cmd = [forge, "build", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd + ["//pkg:ok"], text=True).strip())
    assert [f.read_text() for f in result.rglob("*") if f.is_file()] == ["done"]
    bad = subprocess.run(cmd + ["//pkg:conflict"], text=True, capture_output=True)
    assert bad.returncode and "conflicting symlinks" in bad.stderr, bad.stderr
    bad = subprocess.run(cmd + ["//pkg:outside"], text=True, capture_output=True)
    assert bad.returncode and "invalid output name" in bad.stderr, bad.stderr
print("Unstamped action inputs and shared link outputs passed")

# A generated file can reach multiple consumers through a provider, even
# though it is absent from the producer's DefaultInfo and output groups.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "rules.bzl").write_text('''
Manifest = provider(fields=["file"])
def _make(ctx):
    f = ctx.actions.declare_file("metadata")
    ctx.actions.write(f, "imports")
    ctx.actions.write(ctx.outputs.out, "public")
    return [Manifest(file=f), DefaultInfo(files=depset([ctx.outputs.out]))]
make = rule(implementation=_make, attrs={"out":attr.output()})
def _relay(ctx):
    return [ctx.attr.source[Manifest], platform_common.TemplateVariableInfo({"DIR":"prefix"})]
relay = rule(implementation=_relay, attrs={"source":attr.label()})
def _read(ctx):
    f = ctx.attr.source[Manifest].file
    prefix = ctx.expand_make_variables("args", "$(DIR)", {})
    if ctx.var["DIR"] != prefix or len(ctx.attr.toolchains) != 1:
        fail("missing toolchain variable")
    ctx.actions.run_shell(inputs=[f], outputs=[ctx.outputs.out],
                          arguments=[f.path, ctx.outputs.out.path, prefix],
                          command="printf $3 > $2 && cat $1 >> $2")
read = rule(implementation=_read, attrs={"source":attr.label(), "out":attr.output()})
''')
    (src / "BUILD").write_text('''
load(":rules.bzl", "make", "relay", "read")
make(name="producer",out="visible")
relay(name="middle",source=":producer")
read(name="one",source=":middle",out="first",toolchains=[":middle"])
read(name="two",source=":middle",out="second",toolchains=[":middle"])
genrule(name="joined",srcs=[":one",":two"],outs=["both"],cmd="cat $(SRCS) > $@")
''')
    cmd = [forge, "build", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd + ["//:joined"], text=True).strip())
    assert (result / "both").read_text() == "prefiximportsprefiximports"
    result = Path(subprocess.check_output(cmd + ["//:producer"], text=True).strip())
    assert [f.name for f in result.iterdir()] == ["visible"]
print("Provider-only generated inputs and template variables passed")

# A configure script may invoke a compiler from a nested working directory.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    dep = src / "sdk"
    dep.mkdir()
    (src / "MODULE.bazel").write_text('''module(name="example")
bazel_dep(name="fixture",version="1")
local_path_override(module_name="fixture",path="sdk")
''')
    (dep / "MODULE.bazel").write_text('module(name="fixture",version="1")')
    (dep / "input.h").write_text("source\n")
    (dep / "BUILD").write_text('exports_files(["input.h"])\ngenrule(name="header", outs=["header.h"], cmd="echo ready > $@")')
    (src / "BUILD").write_text('''load(":rules.bzl","configure")
configure(name="check",sdk="@fixture//:header",src="@fixture//:input.h",out="result")
''')
    (src / "rules.bzl").write_text('''
def _configure(ctx):
    header = ctx.bin_dir.path + "/external/" + ctx.attr.sdk.label.repo_name + "/header.h"
    ctx.actions.run_shell(tools=[ctx.files.src[0], depset(ctx.files.sdk)], outputs=[ctx.outputs.out],
        arguments=[header,ctx.outputs.out.path,"external/" + ctx.attr.src.label.repo_name + "/input.h"],
        command='root="$PWD"; mkdir sub; cd sub; cat "$root/$1" "$root/$3" > "$root/$2"')
configure = rule(implementation=_configure, attrs={"sdk":attr.label(), "src":attr.label(), "out":attr.output()})
''')
    cmd = [forge, "build", "//:check", "--src", src, "--cache", src / "cache",
           "--offline", "--adapters=none"]
    result = Path(subprocess.check_output(cmd, text=True).strip())
    assert (result / "result").read_text() == "ready\nsource\n"
print("Canonical source and generated input paths passed")

# rules_java asks for JavaPluginInfo even when no global plugins were
# configured. The flag provider must match the one from the loaded module.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "config.bzl").write_text("""
Plugin = provider(fields=["runtime_deps"])
def _options(ctx):
    env = RunEnvironmentInfo({"LANG":"C"})
    if env.environment != {"LANG":"C"} or env.inherited_environment:
        fail("bad run environment")
    internal = java_common.internal_DO_NOT_USE()
    plugins = ctx.attr._plugins[Plugin]
    internal.check_provider_instances([plugins], "plugins", Plugin)
    if plugins.runtime_deps or ctx.attr._optimizer:
        fail("unexpected configured compiler extensions")
    opts = internal.expand_java_opts(ctx, "javacopts", tokenize=True)
    if internal.target_kind(ctx.attr.src) != "source":
        fail("missing Java dependency kind")
    included = depset([ctx.file.src, ctx.file.exclude])
    filtered = internal.get_runtime_classpath_for_archive(included, depset([ctx.file.exclude]))
    if filtered.to_list() != [ctx.file.src]:
        fail("wrong archive classpath")
    ctx.actions.write(ctx.outputs.out, "|".join(opts))
options = rule(implementation=_options, fragments=["java"], attrs={
    "src":attr.label(allow_single_file=True),
    "exclude":attr.label(allow_single_file=True),
    "javacopts":attr.string_list(),
    "out":attr.output(),
    "_plugins":attr.label(default="@bazel_tools//tools/jdk:java_plugins_flag_alias",providers=[Plugin]),
    "_optimizer":attr.label(default=configuration_field(fragment="java",name="java_toolchain_bytecode_optimizer")),
})
""")
    (src / "src").write_text("source")
    (src / "exclude").write_text("dependency")
    (src / "BUILD").write_text("""load(":config.bzl","options")
options(name="opts",src="src",exclude="exclude",out="args",javacopts=["-source 11","'-Dname=two words'","$(COMPILATION_MODE)"])
""")
    out = Path(subprocess.check_output([forge, "build", "//:opts", "--src", src, "--cache", src / "cache",
        "--offline", "--adapters=none", "-c", "opt"], text=True).strip())
    assert (out / "args").read_text() == "-source|11|-Dname=two words|opt"
print("Java configuration tests passed")

# A rule can use an implicit file label to select an input from srcs
# supplied by another package. Reading a missing input must still fail.
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "other").mkdir()
    (src / "other/BUILD").write_text('exports_files(["entry.py"])')
    (src / "other/entry.py").write_text("foreign")
    (src / "rule.bzl").write_text("""
def _select(ctx):
    f = ctx.file.main if ctx.attr.direct else [x for x in ctx.files.srcs if x.basename == ctx.attr.main.label.name][0]
    ctx.actions.run_shell(inputs=[f], outputs=[ctx.outputs.out], arguments=[f.path, ctx.outputs.out.path], command="cat $1 > $2")
pick = rule(implementation=_select, attrs={
    "main":attr.label(allow_single_file=True), "direct":attr.bool(),
    "srcs":attr.label_list(allow_files=True), "out":attr.output(),
})
""")
    (src / "BUILD").write_text("""load(":rule.bzl","pick")
pick(name="indirect", main="entry.py", srcs=["//other:entry.py"], out="value")
pick(name="direct", main="entry.py", direct=True, out="local")
""")
    cmd = [forge, "build", "--src", src, "--cache", src / "cache", "--offline", "--adapters=none"]
    indirect = Path(subprocess.check_output([*cmd, "//:indirect"], text=True).strip())
    assert (indirect / "value").read_text() == "foreign"
    missing = subprocess.run([*cmd, "//:direct"], capture_output=True, text=True)
    assert missing.returncode and "entry.py" in missing.stderr, missing
    (src / "entry.py").write_text("local")
    direct = Path(subprocess.check_output([*cmd, "//:direct"], text=True).strip())
    assert (direct / "local").read_text() == "local"
print("Implicit file labels tested")
