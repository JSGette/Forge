"""Adapter choices must not leak into unrelated workspaces or cached graphs."""
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work)
    (src / "go.work").touch()
    (src / "BUILD").write_text('genrule(name="x", outs=["file"], cmd="echo ok > $@")')

    def check(*args, ok=True):
        result = subprocess.run([forge, "--src", src, "--cache", src / "cache",
                                 "--offline", *args], capture_output=True, text=True)
        assert (result.returncode == 0) == ok, result
        return result.stdout.strip() if ok else result.stderr

    for adapters in [[], ["--adapters=none"], ["--adapters=bazel"], ["--adapters=datadog"]]:
        assert (Path(check("build", "//:x", *adapters)) / "file").read_text() == "ok\n"
    assert "unknown adapter" in check("//:x", "--adapters=bad", ok=False)
    assert "datadog adapter" in check("//:x", "--adapters=bazel", "--prepared-go", ok=False)
    (src / "deps").mkdir()
    (src / "deps/go.MODULE.bazel").touch()
    assert check("//:x", "--adapters=none")
    (src / "BUILD").write_text('load(":verify.bzl","emit")\nemit(name="x")')
    (src / "verify.bzl").write_text(
        'def emit(name):\n    native.genrule(name=name, outs=["file"], cmd="echo loaded > $@")')
    assert (Path(check("//:x", "--adapters=none")) / "file").read_text() == "loaded\n"
    (src / "deps/go.MODULE.bazel").unlink()
    assert "unsupported rule emit" in check("//:x", "--adapters=datadog", ok=False)
    assert check("//:x", "--adapters=bazel")
print("Project adapter tests passed")
