"""Run unmodified BUILD targets from the upstream 0.2.7 test directory."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

repo = Path(__file__).resolve().parents[1]
fixtures = Path(sys.argv[1]) / "test"
cases = {
    "workspace_renamed_path_dep_aliases": "/consumer:consumer_test",
    "workspace_hyphen_dep_aliases": "/consumer:consumer_test",
    "self_dev_dependency": "/mycrate:mycrate",
    "unversioned_path_dependency": ":unversioned_path_demo_test",
    "vendored_crate_override": ":vendored_crate_demo",
    "workspace_path_dependency": ":workspace_path_demo",
}
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    module = (repo / "MODULE.bazel").read_text().split("crate.from_cargo(")[0]
    for hub in cases:
        shutil.copytree(fixtures / hub, root / hub)
        module += f"""
crate.from_cargo(
    name = "{hub}",
    cargo_toml = "//{hub}:Cargo.toml",
    cargo_lock = "//{hub}:Cargo.lock",
    platform_triples = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin"],
)
use_repo(crate, "{hub}")
"""
    (root / "MODULE.bazel").write_text(module)
    for hub, suffix in cases.items():
        name = suffix.split(":")[1]
        run = subprocess.run([repo / "forge", "build", f"//{hub}{suffix}", "--offline",
                              "--src", root, "--cache", root / "cache"],
                             text=True, capture_output=True)
        assert not run.returncode, run.stderr
        out = Path(run.stdout.strip())
        if name == "mycrate":
            assert list(out.glob("libmycrate-*.rlib"))
        elif name.endswith("_test"):
            subprocess.run([out / name], check=True)
        else:
            expected = "vendored itoa says: 42" if name == "vendored_crate_demo" else "1234"
            assert subprocess.check_output([out / name], text=True).strip() == expected
        print(f"PASS //{hub}{suffix}")
