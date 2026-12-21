"""Offline contract checks for Agent bootstrap, without any real SDK or registry."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

forge = Path(__file__).resolve().parents[1] / "forge"
tags = """
go_sdk = use_extension("@rules_go//go:extensions.bzl", "go_sdk")
go_sdk.from_file(name = "go_work_sdk", go_work = "//:go.work")
use_repo(go_sdk, "go_toolchains")
go_deps = use_extension("@gazelle//:extensions.bzl", "go_deps")
go_deps.from_file(go_work = "//:go.work")
register_toolchains("@go_toolchains//:all")
"""

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    src = root / "src"
    tools = root / "tools"
    cache = root / "cache"
    (src / "deps/libseccomp").mkdir(parents=True)
    (src / "deps/libseccomp/configure.h").touch()
    (src / "deps/libseccomp/overlay.BUILD.bazel").touch()
    (src / "MODULE.bazel").write_text('module(name = "agent")\ninclude("//deps:go.MODULE.bazel")\n')
    (src / "MODULE.bazel.lock").write_text("{}")
    (src / "go.work").write_text("go 1.27.5\nuse .\n")
    (src / "go.mod").write_text("module example.org/agent\n")
    # Stale tools in the legacy layout must never mask a resolution error.
    (tools / "go-tools").mkdir(parents=True)
    (tools / "go-tools/builder").touch()
    options = ["--src", src, "--tools", tools, "--cache", cache, "--offline"]

    def reject(content, expected, command=("mod", "resolve")):
        (src / "deps/go.MODULE.bazel").write_text(content)
        result = subprocess.run([forge, *command, *options], cwd=root,
                                capture_output=True, text=True, env=dict(os.environ, GOPROXY="off"))
        assert result.returncode and expected in result.stderr, result
        assert not list(tools.glob("forge-agent/*/go.json"))

    reject(tags.replace('register_toolchains("@go_toolchains//:all")', ""),
           "missing Go toolchain registration")
    reject(tags.replace('go_deps.from_file(go_work = "//:go.work")',
                        'go_deps.from_file(go_work = "//:different.work")'),
           "must use the same workspace")
    reject(tags, "offline bootstrap cache miss for https://go.dev/dl/go1.27.5.linux-amd64.tar.gz",
           ("build", "//cmd/agent:agent", "--graph"))
    url = "https://go.dev/dl/go1.27.5.linux-amd64.tar.gz"
    pin = "174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91"
    downloads = cache / "bzlmod/downloads"
    downloads.mkdir(parents=True, exist_ok=True)
    (downloads / hashlib.sha256(f"{url}\0{pin}".encode()).hexdigest()).write_bytes(b"corrupt")
    reject(tags, "checksum mismatch for " + url)
    (src / "go.work").write_text("go 1.27.6\nuse .\n")
    reject(tags, "no Linux amd64 SDK checksum for Go 1.27.6")
    assert len(list(tools.glob("forge-agent/*"))) == 4
    print("Agent bootstrap rejection tests passed")
