"""Verify the selected registry modules using an independent lockfile projection."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from urllib.parse import urlparse

forge = Path(__file__).resolve().parents[1] / "forge"
if len(sys.argv) < 2:
    raise SystemExit("usage: python3 tests/pinned-modules.py SOURCE [SOURCE ...]")

with tempfile.TemporaryDirectory() as work:
    for source in map(Path, sys.argv[1:]):
        lock = json.loads((source / "MODULE.bazel.lock").read_text())
        expected = set()
        for url, digest in lock["registryFileHashes"].items():
            parts = urlparse(url).path.split("/")
            if digest and parts[-1] == "source.json":
                expected.add(tuple(parts[-3:-1]))
        args = ["--src", source, "--cache", work, "--offline", "--lockfile_mode=error"]
        data = json.loads(subprocess.check_output([forge, "mod", "graph", *args]))
        assert data["discovery"] == "transitive"
        selected = {(m["name"], m["version"]) for m in data["modules"].values() if m["registry"]}
        assert selected == expected, (source, selected - expected, expected - selected)
        print(f"{source}: {len(selected)} registry modules match the lockfile")
        if (source / "deps/go.MODULE.bazel").exists():
            tools = json.loads(subprocess.check_output([forge, "toolchains", *args]))
            kind = "//bazel/toolchains/llvm_bpf:llvm_bpf_toolchain_type"
            assert tools["types"][kind]["implementation"] == "@llvm_bpf_amd64//:llvm_bpf"
            assert "@go_toolchains//:all" in data["toolchains"]
