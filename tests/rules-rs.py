"""Verify that rules_rs declarations control a separate, offline Rust package."""
from pathlib import Path
import json
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / "host/src").mkdir(parents=True)
    (root / "host/Cargo.toml").write_text("""
[package]
name = "hello"
version = "1.0.0"
edition = "2024"
[features]
loud = []
""")
    (root / "host/Cargo.lock").write_text("""
version = 4
[[package]]
name = "hello"
version = "1.0.0"
""")
    (root / "host/src/main.rs").write_text("""
fn main() {
    let msg = include_str!("message");
    if cfg!(feature="loud") { println!("{}", msg.to_uppercase()) }
    else { println!("{msg}") }
}
""")
    manifest = (repo / "MODULE.bazel").read_text().replace('name = "forge"', 'name = "hello"')
    (root / "MODULE.bazel").write_text(manifest)
    build = """
load("@rules_rs//rs:rust_binary.bzl", "rust_binary")
load("@crates//hello:data.bzl", "all_crate_deps")
rust_binary(
    name = "tool",
    crate_name = "hello",
    srcs = glob(["host/src/*.rs"]),
    compile_data = ["host/src/message"],
    crate_root = "host/src/main.rs",
    crate_features = [],
    deps = all_crate_deps(normal = True),
)
"""
    (root / "BUILD.bazel").write_text(build)
    message = root / "host/src/message"
    message.write_text("first")
    dump = root / "graph.json"
    cmd = [repo / "forge", "build", "//:tool", "--src", root, "--cache", root / "cache",
           "--offline", "--dump", dump]

    def run(expected, hit=False):
        result = subprocess.run(cmd, check=True, text=True, capture_output=True)
        assert ("run //:tool " in result.stderr) != hit, result.stderr
        exe = Path(result.stdout.strip()) / "tool"
        assert subprocess.check_output([exe], text=True).strip() == expected
        graph = json.loads(dump.read_text())
        assert graph["bzlmod"]["mode"] == "rules_rs" and len(graph["actions"]) == 1

    run("first")
    run("first", hit=True)
    message.write_text("second")
    run("second")
    (root / "BUILD.bazel").write_text(build.replace("crate_features = []", 'crate_features = ["loud"]'))
    run("SECOND")
    for modified, expected in [
        (manifest.replace('register_toolchains("@rs//...")', ""), "missing toolchain registration"),
        (manifest.replace('version = "1.100.1"', 'version = "1.0.0"'), "registered Rust version"),
        (manifest.replace('use_repo(crate, "crates")', ""), "missing use_repo"),
        (manifest.replace("host/Cargo.lock", "other.lock"), "expected sibling"),
    ]:
        (root / "MODULE.bazel").write_text(modified)
        result = subprocess.run(cmd, text=True, capture_output=True)
        assert result.returncode and expected in result.stderr, result.stderr
    print("Rust BUILD, data, feature, cache, lock and registration checks passed")
