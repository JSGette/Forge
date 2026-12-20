"""Integration test against DataDog/datadog-agent c5aebd27aec2 on Linux amd64."""
from collections import Counter
import json
from pathlib import Path
import subprocess
import sys
import tempfile

forge = Path(__file__).resolve().parents[1] / 'forge'
target = '//cmd/agent:agent'
source, tools, cache = map(Path, sys.argv[1:])
command = [forge, 'build', target, '--src', source, '--tools', tools,
           '--cache', cache, '-j4']
with tempfile.TemporaryDirectory() as work:
    dump = Path(work) / 'actions.json'
    result = Path(subprocess.check_output([*command, '--dump', dump], text=True).strip())
    graph = json.loads(dump.read_text())
    actions = graph['actions']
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
    second = subprocess.run(command, capture_output=True, text=True, check=True)
    assert Path(second.stdout.strip()) == result
    assert sum(line.startswith('hit ') for line in second.stderr.splitlines()) == len(actions)
    print(version.strip(), counts)
