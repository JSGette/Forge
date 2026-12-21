"""Workspace rc expansion, precedence and argument boundaries."""
from pathlib import Path
import tempfile
import subprocess
import sys

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "BUILD").write_text("""
sh_test(name="demo", srcs=["demo.sh"])
genrule(name="out", outs=["file"], cmd="echo '$(COMPILATION_MODE) $(MSG)' > $@")
""")
    (src / "demo.sh").write_text('#!/bin/sh\necho "$MODE:$*"\n')
    rc = src / ".bazelrc"
    rc.write_text(r"""
# comments and continuations
test --test_env=MODE=test --test_arg="first one" \
     --test_arg=second # trailing comment
build -c dbg --define MSG=before
import %workspace%/sub/defaults.rc
try-import %workspace%/absent.rc
common --define MSG=common
common:ci --config=base
build:base --define MSG="two words" -c opt
test:ci --test_arg='third # literal'
test:ci --test_env=MODE=ci
build:linux --define MSG=linux
build:macos --define MSG=macos
build:loop --config=loop
query --output=label_kind
run --not_used
""")
    (src / "sub").mkdir()
    (src / "sub/defaults.rc").write_text('import more.rc\n')
    (src / "sub/more.rc").write_text('build --define MSG=after --incompatible_new_actions_api\n')

    def cli(*args, ok=True, core=True):
        opts = ["--adapters=none"] if core else []
        r = subprocess.run([forge, *opts, "--src", src, "--cache", src / ".cache",
                            "--offline", *args], text=True, capture_output=True, timeout=30)
        assert (r.returncode == 0) == ok, r
        return r.stdout.strip() if ok else r.stderr

    def build(*opts):
        return (Path(cli("build", "//:out", *opts)) / "file").read_text().strip()

    assert build() == "dbg after"
    assert build("--config=ci") == "opt two words"
    assert build("--config", "ci", "-c", "dbg", "--define=MSG=last") == "dbg last"
    assert build("--define=MSG=earlier", "--config=ci") == "opt two words"
    assert build("--enable_platform_specific_config") == "dbg " + ("macos" if sys.platform == "darwin" else "linux")
    assert cli("query", "//:demo") == "sh_test //:demo"
    assert cli("test", "//:demo", "--config=ci", "--", "--config=loop") == "ci:first one second third # literal --config=loop"
    assert cli("test", "//:demo", "--test_arg", "--config=ci") == "test:first one second --config=ci"
    assert cli("test", "//:demo", "--test_env=MODE=explicit") == "explicit:first one second"
    assert cli("test", "//:demo", "--noworkspace_rc") == ":"
    assert cli("test", "//:demo", core=False) == ":"
    assert cli("--workspace_rc", "test", "//:demo", core=False) == "test:first one second"
    assert "config cycle" in cli("build", "//:out", "--config=loop", ok=False)
    assert "undefined rc config" in cli("test", "//:demo", "--config=x", ok=False)
    extra = src / "extra"
    extra.write_text('build --define MSG=extra\n')
    assert build("--bazelrc", extra) == "dbg extra"
    assert build("--bazelrc=/dev/null", "--bazelrc", extra) == "dbg after"
    rc.write_text("import .bazelrc\n")
    assert "import cycle" in cli("test", "//:demo", ok=False)
    assert cli("test", "//:demo", "--ignore_all_rc_files", "--bazelrc", src / "missing") == ":"
    rc.write_text("import missing.rc\n")
    assert "missing.rc" in cli("test", "//:demo", ok=False)
    rc.write_text('test --test_arg="unclosed\n')
    assert "quoting" in cli("test", "//:demo", ok=False)
print("Workspace rc tests passed")
