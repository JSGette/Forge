"""Exercise the static Forge distribution with no host programs or libraries.
Usage: python3 tests/standalone.py dist/forge EMPTY_WORK [EMPTY_TOOLS]
Bubblewrap is a test dependency only. Run on Linux x86-64 with network access.
"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def empty(path):
    path.mkdir(parents=True, exist_ok=True)
    assert not any(path.iterdir()), f"choose an empty directory for {path}"
    return path


def invoke(*args, check=True):
    return subprocess.run([*prefix, "/forge", *args], text=True, stdout=subprocess.PIPE,
                          stderr=None if check else subprocess.PIPE, check=check)


def trace(name, hit):
    spans = json.loads((work / name).read_text())["resourceSpans"][0]["scopeSpans"][0]["spans"]
    assert len({span["traceId"] for span in spans}) == 1
    assert "forge.bzlmod.bootstrap" in {span["name"] for span in spans}
    actions = [span for span in spans if span["name"] == "forge.action"]
    assert len(actions) == 3766
    for span in actions:
        attrs = {item["key"]: item["value"] for item in span["attributes"]}
        assert attrs["forge.cache.hit"]["boolValue"] == hit
        assert span["status"]["code"] == 1


binary = Path(sys.argv[1]).resolve(strict=True)
work = empty(Path(sys.argv[2]).resolve())
tools = empty(Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else work / ".forge/tools")
prefix = ["bwrap", "--die-with-parent", "--proc", "/proc", "--dev", "/dev",
          "--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf",
          "--ro-bind-try", "/etc/hosts", "/etc/hosts",
          "--ro-bind", binary, "/forge", "--bind", work, "/work",
          "--bind", tools, "/work/.forge/tools", "--chdir", "/work", "--clearenv",
          "--setenv", "PATH", "/nonexistent", "--setenv", "CC", "/no/gcc",
          "--setenv", "CFLAGS", "-include /no/such/header"]
for name, value in os.environ.items():
    if name.upper() in ("HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "GOPROXY"):
        prefix += ["--setenv", name, value]
if cert := os.environ.get("SSL_CERT_FILE"):
    prefix += ["--ro-bind", cert, "/roots.pem", "--setenv", "SSL_CERT_FILE", "/roots.pem"]

target = "//cmd/agent:agent"
options = ["build", target, "-j4"]
with tempfile.TemporaryDirectory(dir=work) as tmp:
    failure = invoke(*options, "--offline", "--cache", Path(tmp).name, check=False)
    assert failure.returncode and "offline bootstrap cache miss" in failure.stderr, failure

out = invoke(*options, "--dump", "graph.json", "--trace", "trace.json",
             "--log-json", "log.jsonl", "--profile", "profile.json",
             "--build_event_json_file", "bep.jsonl").stdout.strip()
result = work / Path(out).relative_to("/work")
graph = json.loads((work / "graph.json").read_text())
assert graph["root"] == target
assert len(graph["go_repositories"]) == 448
assert graph["bzlmod"]["mode"] == "native-agent"
bootstrap = graph["bzlmod"]["bootstrap"]
assert bootstrap["registration"] == "@linux_amd64//:all"
assert len(bootstrap["packages"]) == 136
assert bootstrap["source"]["name"] == "datadog_agent"
downloads = work / ".forge/cache/bzlmod/bootstrap/downloads"
for pin, filename in bootstrap["packages"] + [[bootstrap["source"]["sha256"], "agent-source"]]:
    assert hashlib.sha256((downloads / pin).read_bytes()).hexdigest() == pin, filename
# The bootstrap lock and compiler references belong to the isolated root.
assert bootstrap["extension"]["sha256"] == hashlib.sha256(
    "".join(f"{pin} {path}\n" for pin, path in bootstrap["packages"]).encode()
).hexdigest()
assert bootstrap["llvm"]["host"] == "linux-amd64-musl"
assert graph["toolchains"]["executables"]["cc"] == "/opt/forge/llvm/bin/cc"
assert graph["toolchains"]["executables"]["cxx"] == "/opt/forge/llvm/bin/c++"
assert all(path.startswith(("/usr/", "/tools/", "/opt/forge/llvm/")) for path in graph["toolchains"]["executables"].values())
trace("trace.json", False)
version = subprocess.check_output([result / "agent", "version"], text=True)
assert "7.88.0-localbuild" in version and "go1.27.5" in version
subprocess.run([result / "agent", "--help"], check=True, stdout=subprocess.DEVNULL)
assert invoke(*options, "--offline", "--trace", "warm.json").stdout.strip() == out
trace("warm.json", True)
data = json.loads(invoke("mod", "resolve", target, "--offline").stdout)
assert data["bootstrap"] == bootstrap
assert data["go_repositories"] == graph["go_repositories"]
# Prove offline operation can run a real action, independently of snapshot reuse.
fast = invoke(*options, "--offline", "--fast-link").stdout.strip()
assert fast != out
relinked = work / Path(fast).relative_to("/work")
assert subprocess.check_output([relinked / "agent", "version"], text=True) == version
print(version.strip(), result)
