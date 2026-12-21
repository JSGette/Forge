"""Offline BUILD integration checks for the seven rules_rs Rust wrappers."""
import ctypes
import json
import sys
from pathlib import Path
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[1]
module = (repo / "MODULE.bazel").read_text().split("crate = use_extension")[0]
module = module.replace('use_repo(rust, "rs")', 'use_repo(rust, compiler = "rs")')
module = module.replace("@rs//...", "@compiler//...")


def write(name, content):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content)


def build(target, error=None):
    cmd = [repo / "forge", "build", target, "--src", root, "--cache", root / "cache",
           "--offline", "--dump", root / "graph.json"]
    p = subprocess.run(cmd, text=True, capture_output=True)
    if error:
        assert p.returncode and error in p.stderr, p.stderr
        return
    assert not p.returncode, p.stderr
    return Path(p.stdout.strip()), p.stderr


def output(target):
    result, _ = build(target)
    return subprocess.check_output([result / target.split(":")[1]], text=True).strip()


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    write("MODULE.bazel", module)
    rules = ["rust_binary", "rust_library", "rust_proc_macro", "rust_test",
             "rust_static_library", "rust_shared_library", "cargo_build_script"]
    loads = "".join(f'load("@rules_rs//rs:{r}.bzl", "{r}")\n' for r in rules)
    write("BUILD.bazel", loads + """
rust_proc_macro(name = "answer", srcs = ["answer.rs"])
cargo_build_script(
    name = "generate",
    srcs = ["build.rs"],
    data = ["value"],
    build_script_env = {"ADD": "2"},
)
filegroup(name = "sources", srcs = ["lib.rs", "extra.rs"])
rust_library(
    name = "inner-lib",
    srcs = [":sources"],
    proc_macro_deps = [":answer"],
    deps = [":generate"],
    rustc_env_files = ["vars"],
    rustc_env = {"EXTRA": "5"},
)
alias(name = "forward", actual = ":inner-lib")
rust_binary(
    name = "example", srcs = ["main.rs"], deps = [":forward"],
    aliases = {":forward": "renamed"},
)
rust_static_library(name = "stat", srcs = ["ffi.rs"])
rust_shared_library(name = "shared", srcs = ["ffi.rs"])
rust_test(name = "check", crate = ":inner-lib")
rust_binary(name = "wrong", srcs = ["main.rs"], proc_macro_deps = [":forward"])
""")
    write("answer.rs", """
use proc_macro::TokenStream;
#[proc_macro]
pub fn answer(_: TokenStream) -> TokenStream { "7".parse().unwrap() }
""")
    write("build.rs", """
fn main() {
    let path = std::env::var("OUT_DIR").unwrap() + "/generated.rs";
    let n: u32 = std::fs::read_to_string("value").unwrap().parse().unwrap();
    let add: u32 = std::env::var("ADD").unwrap().parse().unwrap();
    std::fs::write(&path, format!("const N:u32 = {};", n+add)).unwrap();
    println!("cargo::rustc-cfg=generated");
    println!("cargo:rustc-env=GENERATED_FILE={path}");
}
""")
    write("value", "25")
    write("vars", "PREFIX=total\n")
    write("extra.rs", "pub const THREE:u32 = 3;")
    write("lib.rs", """
mod extra;
include!(env!("GENERATED_FILE"));
#[cfg(generated)]
pub fn message() -> String {
    format!("{}={}", env!("PREFIX"), N + answer::answer!() + extra::THREE + env!("EXTRA").parse::<u32>().unwrap())
}
#[test]
fn verify() { assert_eq!(message(), "total=42"); }
""")
    write("main.rs", 'fn main(){println!("{}", renamed::message());}')
    write("ffi.rs", '#[unsafe(no_mangle)] pub extern "C" fn number() -> i32 { 42 }')
    assert output("//:example") == "total=42"
    assert "run " not in build("//:example")[1]
    check = [repo / "forge", "test", "//:check", "--src", root, "--cache", root / "cache",
             "--offline"]
    passed = subprocess.run(check, text=True, capture_output=True)
    assert passed.returncode == 0 and "1 passed" in passed.stdout, passed.stderr
    wrong = subprocess.run([*check[:2], "//:example", *check[3:]], text=True, capture_output=True)
    assert wrong.returncode and "requires a rust_test" in wrong.stderr, wrong.stderr
    result, _ = build("//:shared")
    shared = "libshared.dylib" if sys.platform == "darwin" else "libshared.so"
    assert ctypes.CDLL(str(result / shared)).number() == 42
    result, _ = build("//:stat")
    assert (result / "libstat.a").read_bytes()[:8] == b"!<arch>\n"
    write("value", "33")
    result, log = build("//:example")
    assert "run //:generate " in log and "run //:answer " not in log, log
    assert output("//:example") == "total=50"
    failed = subprocess.run(check, text=True, capture_output=True)
    assert failed.returncode and "1 failed" in failed.stdout, failed.stderr
    write("vars", "PREFIX=updated\n")
    assert output("//:example") == "updated=50"
    build("//:wrong", "not a proc macro")
    print("Rust rules, script relocation, tests, native libraries and invalidation passed")


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    write("MODULE.bazel", module + """
crate = use_extension("@rules_rs//rs:extensions.bzl", "crate")
crate.from_cargo(
    name = "workspace",
    cargo_toml = "//:Cargo.toml",
    cargo_lock = "//:Cargo.lock",
    platform_triples = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin"],
)
crate.from_cargo(
    name = "second",
    cargo_toml = "//other:Cargo.toml",
    cargo_lock = "//other:Cargo.lock",
    platform_triples = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin"],
)
crate.annotation(crate = "raw", version = "1.0.0", repositories = ["workspace"],
                 crate_features = ["custom"], rustc_flags = ["--cfg", "annotated"],
                 build_script_env_files = ["//:raw.env"])
crate.annotation(crate = "app", crate_features = ["member_feature"])
crate.annotation_select(crate = "raw", triples = ["wasm32-unknown-unknown"],
                        rustc_flags = ["--wrong-flag"])
crate.annotation(crate = "other", gen_binaries = ["other-tool"])
use_repo(crate, "second", deps = "workspace")
""")
    write("Cargo.toml", """
[workspace]
members = ["app", "lib", "raw", "testonly", "buildonly"]
exclude = ["other"]
resolver = "2"
""")
    for package in ["app", "lib", "raw", "testonly", "buildonly", "other"]:
        deps = """
[dependencies]
new_name = { package="lib", path="../lib" }
renamed = { package="raw", path="../raw" }
[dev-dependencies]
testonly = { path="../testonly" }
[build-dependencies]
buildonly = { path="../buildonly" }
""" if package == "app" else ""
        write(package + "/Cargo.toml", f"""
[package]
name = "{package}"
version = "1.0.0"
edition = "2024"
{deps}
""")
        if package != "app":
            write(package + "/src/lib.rs", "pub fn value() -> usize { 10 }")
    write("raw.env", "RAW_VALUE=22\n")
    write("raw/build.rs", """
fn main(){println!("cargo:rustc-env=IMPORTED={}", std::env::var("RAW_VALUE").unwrap());}
""")
    write("raw/src/lib.rs", """
#[cfg(all(annotated, feature="custom"))]
pub fn value() -> usize { env!("IMPORTED").parse().unwrap() }
""")
    write("lib/BUILD.bazel", """
load("@rules_rs//rs:rust_library.bzl", "rust_library")
load("@deps//:defs.bzl", "crate_name", "edition")
rust_library(name = "lib", crate_name = crate_name(), edition = edition(), srcs = ["src/lib.rs"])
""")
    write("app/src/main.rs", """
#[cfg(feature="member_feature")]
fn main(){println!("{}", new_name::value()+renamed::value()+other::value());}
#[test]
fn dev(){assert_eq!(testonly::value()+buildonly::value(),20);}
""")
    write("app/BUILD.bazel", """
load("@rules_rs//rs:rust_binary.bzl", "rust_binary")
load("@rules_rs//rs:rust_test.bzl", "rust_test")
load("@deps//app:data.bzl", "crate_data", "all_crate_deps", "aliases")
load("@deps//:packages.bzl", "PACKAGES")
load("@deps//:defs.bzl", test_deps = "all_crate_deps")
rust_binary(
    name = PACKAGES["app"], crate_name = crate_data()["crate_name"],
    crate_features = crate_data()["crate_features"],
    srcs = [crate_data()["binaries"]["app"]], aliases = aliases(),
    deps = all_crate_deps() + ["@second//:other"],
)
rust_test(
    name = "unit", crate = ":app",
    deps = test_deps(normal_dev = True, build = True, cargo_only = True),
)
""")
    write("other/src/bin/other-tool.rs", 'fn main(){println!("{}={}", env!("CARGO_BIN_NAME"), other::value());}')
    for directory in [root, root / "other"]:
        subprocess.run([repo.parent / "scratch/rust/bin/cargo", "generate-lockfile", "--offline"],
                       cwd=directory, check=True)
    assert output("//app:app") == "42"
    graph = json.loads((root / "graph.json").read_text())
    assert len(graph["actions"]) == 4 and len(graph["bzlmod"]["hubs"]) == 2
    command = [repo / "forge", "mod", "show_repo", "@deps", "--src", root,
               "--cache", root / "cache", "--offline"]
    hub = json.loads(subprocess.check_output(command))
    assert hub["packages"]["app"] == "app"
    assert hub["members"]["app"]["aliases"]["//lib"] == "new_name"
    result, _ = build("@second//other__other-tool")
    assert subprocess.check_output([result / "other-tool"], text=True).strip() == "other-tool=10"
    build("@second//other__no-such-tool", "undeclared crate binary")
    result, _ = build("//app:unit")
    subprocess.run([result / "unit"], check=True)
    write("lib/src/lib.rs", "pub fn value() -> usize { 50 }")
    assert output("//app:app") == "82"
    write("raw.env", "RAW_VALUE=23\n")
    assert output("//app:app") == "83"
    print("Multiple hubs, workspace helpers, aliases, path crates, annotations and test deps passed")
