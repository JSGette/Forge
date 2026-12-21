"""Network integration test. Usage: python3 tests/standalone-self.py dist/forge EMPTY_WORK"""
import hashlib
import json
import os
import platform
from pathlib import Path
import subprocess
import sys

binary = Path(sys.argv[1]).resolve(strict=True)
work = Path(sys.argv[2]).resolve()
work.mkdir(parents=True, exist_ok=True)
target = "//:forge"
cache = work / ".forge/cache"
darwin = sys.platform == "darwin"
arch = {"arm64": "aarch64"}.get(platform.machine(), platform.machine())
triple = arch + ("-apple-darwin" if darwin else "-unknown-linux-gnu")


def linux_command(driver, args, source):
    cmd = ["bwrap", "--die-with-parent", "--proc", "/proc", "--dev", "/dev",
           "--ro-bind", driver, "/forge", "--bind", work, "/work", "--chdir", "/work",
           "--clearenv", "--setenv", "PATH", "/missing", "--setenv", "CC", "/missing/gcc",
           "--setenv", "CARGO_HOME", "/missing/cargo", "--setenv", "RUSTC", "/missing/rustc"]
    if "--offline" in args:
        cmd += ["--unshare-net"]
    else:
        cmd += ["--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf",
                "--ro-bind-try", "/etc/hosts", "/etc/hosts"]
        for key, value in os.environ.items():
            if key.upper() in ("HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"):
                cmd += ["--setenv", key, value]
        if cert := os.environ.get("SSL_CERT_FILE"):
            cmd += ["--ro-bind", cert, "/roots.pem", "--setenv", "SSL_CERT_FILE", "/roots.pem"]
    if source:
        cmd += ["--ro-bind", source, "/project"]
    return cmd + ["/forge", *args]


def invoke(driver, *args, ok=True, source=None):
    if darwin:
        cmd = [driver, *(str(source) if arg == "/project" else arg for arg in args)]
        env = {k: v for k, v in os.environ.items()
               if k.upper() in ("HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "SSL_CERT_FILE")}
        env.update(PATH="/missing", HOME=str(work), CC="/missing/cc", RUSTC="/missing/rustc")
        p = subprocess.run(cmd, cwd=work, env=env, text=True, capture_output=True)
    else:
        p = subprocess.run(linux_command(driver, args, source), text=True, capture_output=True)
    if (p.returncode == 0) != ok:
        raise AssertionError(f"{args} returned {p.returncode}\n{p.stderr[-3000:]}\n{p.stdout[-500:]}")
    return p


def result(p):
    path = work / Path(p.stdout.strip()).relative_to(work if darwin else "/work") / "forge"
    assert path.is_file()
    return path


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_graph():
    graph = json.loads((work / "graph.json").read_text())
    assert graph["root"] == target
    assert all(a["adapter"] == "rules_rs" for a in graph["actions"].values())
    assert any(a["kind"] == "cargo_build_script" for a in graph["actions"].values())
    mod = graph["bzlmod"]
    bootstrap = mod["bootstrap"]
    assert bootstrap["source"]["embedded"]
    assert bootstrap["rust"]["triple"] == triple
    llvm = bootstrap["llvm"]
    assert llvm["cpu"] == arch
    assert llvm["os"] == ("macos" if darwin else "linux")
    assert llvm["registration"] == "@llvm_toolchains//:all"
    tools = work / ".forge/tools/hermetic-llvm"
    for dep in llvm["archives"].values():
        assert sha(tools / "downloads" / dep["sha256"]) == dep["sha256"]
    install = next(tools.glob("*/distribution.sha256")).parent
    assert (install / "bin/llvm-ar").is_file()
    assert triple in (install / "bin/cc").read_text()
    if darwin:
        assert (install / "sdk/usr/lib/libSystem.tbd").is_file()
        assert (install / "bin/ld64.lld").is_file()
    else:
        assert (install / "bin/ld.lld").is_file()
        assert bootstrap["extension"]["cpu"] == arch
        assert bootstrap["extension"]["profile"] == "rust"
        names = {Path(path).name.split("_")[0] for _, path in bootstrap["packages"]}
        assert {"libc6", "libc6-dev", "dash"} <= names
        assert names.isdisjoint({"gcc", "g++", "python3", "git", "make", "binutils"})
    assert bootstrap["rust"]["registration"] == mod["toolchains"][0]
    assert bootstrap["rust"]["version"] == mod["rust"]["version"]
    assert mod["hubs"]["crates"]["registry"]["mode"] == "locked-directory"
    tools = work / ".forge/tools/rules_rs"
    for component in bootstrap["rust"]["components"].values():
        pin = component["sha256"]
        assert sha(tools / "downloads" / pin) == pin
    registry = next(tools.glob("*/registry/downloads"))
    archives = list(registry.iterdir())
    assert len(archives) == mod["hubs"]["crates"]["registry"]["crates"]
    assert all(sha(p) == p.name for p in archives)
    spans = json.loads((work / "trace.json").read_text())["resourceSpans"][0]["scopeSpans"][0]["spans"]
    if not darwin:
        assert {"key": "forge.flags.sandbox", "value": {"boolValue": True}} in spans[0]["attributes"]
    actions = [s for s in spans if s["name"] == "forge.action"]
    assert len(actions) == len(graph["actions"])
    assert all(s["status"]["code"] == 1 for s in actions)
    print(len(actions), "actions,", len(archives), "pinned crates", flush=True)


def reject_bad_pins(driver):
    # A missing registered linker must not fall through to a system linker.
    linker = "ld64.lld" if darwin else "ld.lld"
    path = next((work / ".forge/tools/hermetic-llvm").glob(f"*/bin/{linker}"))
    saved = path.rename(path.with_suffix(".missing"))
    try:
        error = invoke(driver, "build", target, "--offline", ok=False)
        assert "incomplete hermetic-llvm" in error.stderr, error.stderr
    finally:
        saved.rename(path)
    project = work / "invalid"
    project.mkdir()
    module = next((cache / "bzlmod/bootstrap").glob("forge-*/MODULE.bazel")).read_text()
    (project / "MODULE.bazel").write_text(module.replace('version = "1.100.1"', 'version = "9.0.0"'))
    args = ["mod", "resolve", target, "--src", "/project", "--offline"]
    error = invoke(driver, *args, source=project, ok=False)
    assert "no pinned Rust toolchain for 9.0.0" in error.stderr, error.stderr
    (project / "MODULE.bazel").write_text(module)
    (project / "host").mkdir()
    (project / "host/Cargo.lock").write_text(
        'version = 4\n[[package]]\nname = "dummy"\nversion = "1.0.0"\n'
        'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
        f'checksum = "{"0" * 64}"\n'
    )
    archives = next((work / ".forge/tools/rules_rs").glob("*/registry/downloads"))
    bad = archives / ("0" * 64)
    bad.write_bytes(b"bad")
    try:
        error = invoke(driver, *args, source=project, ok=False)
        assert "bootstrap checksum mismatch" in error.stderr and "dummy-1.0.0" in error.stderr, error.stderr
    finally:
        bad.unlink()


def verify_rebuild(first):
    # Force a real recompile, even if stage one is still present in the action cache.
    stage = work / "stage1"
    first.parent.parent.rename(stage)
    driver = stage / "out/forge"
    second = invoke(driver, "build", target, "--offline", "-j4")
    assert [l.split()[1] for l in second.stderr.splitlines() if l.startswith("run ")] == [target]
    rebuilt = result(second)
    assert sha(driver) == sha(rebuilt)
    warm = invoke(rebuilt, "build", target, "--offline")
    assert result(warm) == rebuilt and not any(l.startswith("run ") for l in warm.stderr.splitlines())
    tests = invoke(rebuilt, "test", "//:forge-tests", "--offline")
    assert "test result: ok" in tests.stdout
    # Change a source in an explicit checkout and build it with the same toolchain.
    project = work / "example"
    project.mkdir()
    module = next((cache / "bzlmod/bootstrap").glob("forge-*/MODULE.bazel")).read_text()
    (project / "MODULE.bazel").write_text(module.split("crate = use_extension")[0])
    (project / "BUILD.bazel").write_text('''load("@rules_rs//rs:rust_test.bzl", "rust_test")
rust_test(name = "example", srcs = ["example.rs"])
''')
    (project / "example.rs").write_text("#[test] fn check() { assert_eq!(6 * 7, 42); }")
    p = invoke(rebuilt, "test", "//:example", "--src", "/project", "--offline", source=project)
    assert "1 passed" in p.stdout
    print(sha(rebuilt), rebuilt, flush=True)


if __name__ == "__main__":
    assert not any(work.iterdir()), f"expected an empty directory: {work}"
    failed = invoke(binary, "build", target, "--offline", ok=False)
    assert "offline bootstrap cache miss" in failed.stderr, failed.stderr
    cold = invoke(binary, "build", target, "-j4", "--dump", "graph.json", "--trace", "trace.json")
    verify_graph()
    reject_bad_pins(binary)
    verify_rebuild(result(cold))
