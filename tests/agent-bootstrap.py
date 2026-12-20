"""Cold Agent integration test. Requires network, the host prerequisites and a checkout.
Usage: python3 tests/agent-bootstrap.py AGENT_SOURCE EMPTY_DIRECTORY
Keep the directory to inspect the trace, module map, tools and executable.
"""
import json
import os
from pathlib import Path
import subprocess
import sys

forge = Path(__file__).resolve().parents[1] / "forge"
src, work = (Path(arg).resolve() for arg in sys.argv[1:])
work.mkdir(parents=True, exist_ok=True)
assert not any(work.iterdir()), "choose an empty directory"
assert not work.is_relative_to(src), "keep generated files outside the source tree"
home = work / "home"
home.mkdir()
blocked = work / "blocked"
blocked.mkdir()
for name in ("bazel", "bazelisk", "go", "gazelle", "protoc"):
    path = blocked / name
    path.write_text('#!/bin/sh\necho "$0" >> "$HOME/unexpected"\nexit 99\n')
    path.chmod(0o755)
env = {k: v for k, v in os.environ.items()
       if k.upper().endswith("_PROXY") or k in ("SSL_CERT_FILE", "CURL_CA_BUNDLE", "GOPROXY")}
env.update(HOME=str(home), PATH=f"{blocked}:/usr/bin:/bin", LC_ALL="C")
target = "//cmd/agent:agent"
options = ["--src", src, "--tools", work / "tools", "--cache", work / "cache",
           "--lockfile_mode=error", "-j4"]
command = [forge, "build", target, *options, "--go-linker=system"]


def run(*args, environment=env):
    return subprocess.check_output(args, cwd=work, text=True, env=environment).strip()


def check_trace(path, hit):
    spans = json.loads(path.read_text())["resourceSpans"][0]["scopeSpans"][0]["spans"]
    actions = [p for p in spans if p["name"] == "forge.action"]
    assert len(actions) == 3766, len(actions)
    for action in actions:
        attrs = {item["key"]: item["value"] for item in action["attributes"]}
        assert attrs["forge.cache.hit"]["boolValue"] == hit
        assert action["status"]["code"] == 1


output = Path(run(*command, "--dump", "graph.json", "--trace", "trace.json"))
assert output.is_relative_to(work / "cache")
assert not (home / "unexpected").exists()
graph = json.loads((work / "graph.json").read_text())
assert graph["root"] == target
assert len(graph["actions"]) == 3766
resolution = graph["bzlmod"]
assert resolution["mode"] == "native-agent" and resolution["discovery"] == "transitive"
tools = Path(resolution["agent_tools"])
assert tools.is_relative_to(work / "tools")
assert not (work / "tools" / "go-tools").exists()
for path in ("builder", "gazelle", "protoc", "protoc-gen-go", "pack.exe", "sdk/bin/go",
             "stdlib/pkg/linux_amd64/runtime.a", "clang-bpf", "libpython3.13.so.1.0", "libseccomp.a"):
    file = tools / path
    assert file.is_file() and file.resolve().is_relative_to(tools), path
assert graph["toolchains"]["go"]["version"] == "go1.27.5"
assert len(graph["go_repositories"]) == 448
assert (tools / "WORKSPACE").read_text().count(" name=@ ") == 198
assert resolution["toolchain_inputs"]["go"] and resolution["toolchain_inputs"]["native"]
assert graph["toolchains"]["go"]["registration"] == "@go_toolchains//:all"
for name, repo in graph["go_repositories"].items():
    assert repo["Sum"].startswith("h1:")
    root = tools / "external" / ("gazelle++go_deps+" + name)
    assert root.is_dir() and not root.is_symlink()
assert graph["go_repositories"]["com_github_aquasecurity_trivy"]["Path"] == "github.com/DataDog/trivy"
assert graph["go_repositories"]["org_golang_google_protobuf"]["Version"] == "v1.36.12"
assert not any("bazel-out/" in path or "bazel-bin/" in path
               for a in graph["actions"].values() for path in a["sources"] + a["tools"])
check_trace(work / "trace.json", False)
version = run(output / "agent", "version")
assert "7.88.0-localbuild" in version and "go1.27.5" in version, version
run(output / "agent", "--help")

offline = dict(env, GOPROXY="off")
assert Path(run(*command, "--offline", "--trace", "cached.json", environment=offline)) == output
check_trace(work / "cached.json", True)
data = json.loads(run(forge, "mod", "resolve", target, *options, "--offline", environment=offline))
assert data["go_repositories"] == graph["go_repositories"]
assert not (home / "unexpected").exists()
print(version)
print(len(data["go_repositories"]), "verified external Go repositories")
print(output)
