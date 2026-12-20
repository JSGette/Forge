#!/usr/bin/env python3
"""Replay PackageZipper on exactly the inputs used by the measured delta."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def digest(path):
    with open(path, 'rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def check(cache, graph, logs, jdk):
    # Use the same actions, including the identical Rust library and JDK.
    # A separate clean checkout could choose different embedded bytes.
    entries = {}
    for run in ('cold', 'body'):
        for line in (logs / (run+'.log')).read_text().splitlines():
            if line.startswith('run //'):
                _, label, prefix = line.split()
                folder, = cache.glob(prefix+'*')
                entries[label] = folder / 'out'
    actions = json.loads(graph.read_text())['actions']
    spec, = [v for v in actions.values() if v['kind']=='package_zip']
    cmd, = spec['commands']
    assert cmd['mnemonic'] == 'PackageZip'
    inputs = {path: entries[actions[name]['label']] / Path(path).name
              for name,path in spec['deps'].items()}
    package = entries[spec['label']] / Path(spec['out']).name
    binary = Path((logs/'body.log').read_text().splitlines()[-1]) / 'bazel'
    with tempfile.TemporaryDirectory(dir=logs) as tmp:
        original = Path(tmp)/'reference.zip'
        argv = [original if p == spec['out'] else inputs[p] for p in cmd['argv']]
        subprocess.run([jdk/'bin/java', '-Xmx4g', '-jar', *argv], check=True,
                       env={**os.environ,'TZ':'UTC','LC_ALL':'C'})
        with zipfile.ZipFile(original) as a, zipfile.ZipFile(package) as b, zipfile.ZipFile(binary) as c:
            assert a.namelist() == b.namelist() == c.namelist()
            for name in a.namelist():
                sums = []
                for z in [a,b,c]:
                    with z.open(name) as stream:
                        sums.append(hashlib.file_digest(stream, 'sha256').digest())
                assert len(set(sums)) == 1, name
            assert b.read('install_base_key') == inputs[spec['inputs']['install_base_key'][0]].read_bytes()
            print(f'All {len(a.namelist())} members match upstream and SFX, including A-server.jar')
        print('Original package bytes', original.stat().st_size)
        print('Segmented package bytes', package.stat().st_size)
        subprocess.run([ROOT/"forge-host", "__seed", original], check=True)
        assert digest(original) == digest(package)
        print('Clean and incremental segmented ZIP match', digest(package))


if __name__ == '__main__':
    args = argparse.ArgumentParser()
    args.add_argument('--cache', type=Path, default=Path('cache'))
    args.add_argument('--graph', type=Path, default=Path('graph.json'))
    args.add_argument('--logs', type=Path, default=Path('.'))
    args.add_argument('--jdk', type=Path, default=ROOT.parent/'scratch/jdk')
    check(**vars(args.parse_args()))
