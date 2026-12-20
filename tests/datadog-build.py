"""Integration test against DataDog/datadog-agent c5aebd27aec2 on Linux amd64."""
from collections import Counter
import json
from pathlib import Path
import subprocess
import sys
import tempfile

forge = Path(__file__).resolve().parents[1] / 'forge'
target = '//cmd/agent:agent'
source, tools, cache = map(Path, sys.argv[1:4])
command = [forge, 'build', target, '--src', source, '--tools', tools,
           '--cache', cache, '-j4', *sys.argv[4:]]


def check_reports(actions, directory):
    trace = json.loads((directory / "trace").read_text())
    spans = trace["resourceSpans"][0]["scopeSpans"][0]["spans"]
    trace_id = spans[0]["traceId"]
    ids = {span["spanId"] for span in spans}
    assert all(span["traceId"] == trace_id and span["status"]["code"] == 1 for span in spans)
    profile = json.loads((directory / "profile").read_text())
    assert {event["args"]["span_id"] for event in profile["traceEvents"]} == ids
    for line in (directory / "logs").read_text().splitlines():
        log = json.loads(line)
        assert log["trace_id"] == trace_id and log["span_id"] in ids
    bep = [json.loads(line) for line in (directory / "bep").read_text().splitlines()]
    metadata = bep[1]["buildMetadata"]["metadata"]
    assert metadata["OTEL_TRACE_ID"] == trace_id
    by_id = {}
    for span in spans:
        if span["name"] == "forge.action":
            attrs = {item["key"]: item["value"] for item in span["attributes"]}
            key = attrs["forge.action.id"]["stringValue"]
            assert attrs["forge.action.kind"]["stringValue"] == actions[key]["kind"]
            assert attrs["forge.action.label"]["stringValue"] == actions[key]["label"]
            assert metadata[f"forge.action.{key}.span_id"] == span["spanId"]
            by_id[key] = span
    assert len(bep) == len(actions) + 3 and set(by_id) == set(actions)


with tempfile.TemporaryDirectory() as work:
    dump = Path(work) / 'actions.json'
    reports = Path(work)
    outputs = ["--trace", reports / "trace", "--profile", reports / "profile",
               "--log-json", reports / "logs", "--build_event_json_file", reports / "bep"]
    result = Path(subprocess.check_output([*command, "--dump", dump, *outputs], text=True).strip())
    graph = json.loads(dump.read_text())
    actions = graph['actions']
    check_reports(actions, reports)
    kind = "//bazel/toolchains/llvm_bpf:llvm_bpf_toolchain_type"
    assert graph["toolchains"]["ebpf"]["types"][kind]["implementation"] == "@llvm_bpf_amd64//:llvm_bpf"
    assert graph["toolchains"]["go"]["registration"] == "@go_toolchains//:all"
    counts = Counter(a['kind'] for a in actions.values())
    assert graph['root'] == target
    assert counts == {
        'go_library': 3750, 'go_binary': 1, 'run_binary': 6,
        'cc_shared_library': 2, 'cc_binary': 1, 'ebpf_prog': 1,
        'go_proto_library': 1, 'zstd_compress': 2, 'copy_file': 2,
    }, counts
    for action in actions.values():
        assert set(action['deps']) <= set(actions)
        assert not any('bazel-out/' in p or 'bazel-bin/' in p
                       for p in action['sources'] + action['tools'])
    executable = result / 'agent'
    assert executable.is_file()
    version = subprocess.check_output([executable, 'version'], cwd=work, text=True,
                                      env={'PATH': '/usr/bin:/bin', 'HOME': work})
    assert '7.88.0-localbuild' in version and 'go1.27.5' in version, version
    subprocess.run([executable, '--help'], check=True, stdout=subprocess.DEVNULL, cwd=work)
    second = subprocess.run([*command, *outputs], capture_output=True, text=True, check=True)
    check_reports(actions, reports)
    assert Path(second.stdout.strip()) == result
    assert sum(line.startswith('hit ') for line in second.stderr.splitlines()) == len(actions)
    print(version.strip(), counts)
