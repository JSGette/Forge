"""Offline compiler, archiver and linker integration after ./setup.sh --forge."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory() as tmp:
    project = Path(tmp)
    module = (repo / "MODULE.bazel").read_text().split("crate = use_extension")[0]
    (project / "MODULE.bazel").write_text(module)
    (project / "BUILD.bazel").write_text("""
load("@rules_rs//rs:cargo_build_script.bzl", "cargo_build_script")
load("@rules_rs//rs:rust_test.bzl", "rust_test")
cargo_build_script(name = "native", srcs = ["build.rs"], data = ["f.c", "main.cc"])
rust_test(name = "check", srcs = ["check.rs"], deps = [":native"])
""")
    (project / "f.c").write_text("""
#ifndef __clang__
#error expected Clang
#endif
int f(void) { return 42; }
""")
    (project / "main.cc").write_text("""
#include <cstdio>
extern "C" int f();
int main() { std::printf("%d", f()); }
""")
    (project / "build.rs").write_text(r"""
use std::{env, path::PathBuf, process::Command};
fn main() {
    fn tool(name: &str) -> Command {
        let path = PathBuf::from(env::var(name).unwrap());
        assert!(path.is_absolute() && path.to_str().unwrap().contains("/hermetic-llvm/"));
        Command::new(path)
    }
    let dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let obj = dir.join("f.o");
    let lib = dir.join("libf.a");
    let bin = dir.join("probe");
    assert!(tool("CC").args(["-c", "f.c", "-o"]).arg(&obj).status().unwrap().success());
    assert!(tool("AR").arg("rcs").arg(&lib).arg(&obj).status().unwrap().success());
    let mut link = tool("CXX");
    link.arg("main.cc").arg(&lib).arg("-o").arg(&bin);
    assert!(link.status().unwrap().success());
    let trace = link.arg("-###").output().unwrap();
    let linker = if cfg!(target_os = "macos") { "ld64.lld" } else { "ld.lld" };
    assert!(String::from_utf8_lossy(&trace.stderr).contains(linker));
    assert_eq!(Command::new(bin).output().unwrap().stdout, b"42");
    println!("cargo:rustc-env=LLVM_PROBE=passed");
}
""")
    (project / "check.rs").write_text(
        '#[test] fn probe() { assert_eq!(env!("LLVM_PROBE"), "passed"); }'
    )
    dump = project / "graph.json"
    args = [repo / "forge", "test", "//:check", "--src", project, "--offline",
            "--cache", project / "cache", "--dump", dump]
    env = dict(os.environ, CC="/missing/cc", CXX="/missing/c++", AR="/missing/ar")
    subprocess.run(args, check=True, env=env)
    llvm = json.loads(dump.read_text())["bzlmod"]["bootstrap"]["llvm"]
    assert llvm["registration"] == "@llvm_toolchains//:all"
    assert llvm["archives"]["compiler"]["url"].endswith(llvm["host"] + ".tar.zst")
    print("Verified hermetic-llvm", llvm["version"], llvm["host"])
