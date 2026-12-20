"""Integration check for DataDog/datadog-agent c5aebd27aec2, Linux amd64."""
import collections
import json
from pathlib import Path
import subprocess
import sys
import tempfile

cli = Path(__file__).resolve().parents[1] / "forge"
target = "//cmd/agent:agent"
args = [cli, "inspect", target, "--src", sys.argv[1]]
raw = subprocess.check_output(args)
assert raw == subprocess.check_output(args), "unstable traversal"
nodes = json.loads(raw)
seen = set()
counts = collections.Counter()
for name, node in nodes.items():
    counts[node["kind"]] += 1
    for field, labels in node["edges"].items():
        for dep in labels:
            assert dep in seen, (name, field, dep)
    seen.add(name)
    if node["kind"] == "run_binary":
        tool, = node["edges"]["tool"]
        assert nodes[tool]["kind"] == "py_binary"
        assert node["attrs"]["args"] and node["attrs"]["outs"]
assert next(reversed(nodes)) == target
assert nodes[target]["kind"] == "go_binary"
assert nodes[target]["edges"]["embed"] == ["//cmd/agent:agent_lib"]
assert len(nodes[target]["attrs"]["gotags"]) == 28
assert counts["go_library"] == 1435 and counts["run_binary"] == 6
assert nodes["//rtloader:_rtloader_shared"]["edges"]["shared_library"] == ["//rtloader:rtloader_pkg"]
assert nodes["//rtloader:rtloader_pkg"]["edges"]["input"] == ["//rtloader:datadog-agent-rtloader"]
print(len(nodes), counts)
with tempfile.TemporaryDirectory() as root:
    Path(root, "BUILD").write_text('filegroup(name="loop", srcs=[":loop"])')
    result = subprocess.run([cli, "inspect", "//:loop", "--src", root], capture_output=True)
    assert result.returncode and b"cycle through //:loop" in result.stderr, result
