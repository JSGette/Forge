"""Paired Datadog Agent link measurements on Linux. Use a disposable checkout."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time

TARGET = "//cmd/agent:agent"
NEEDLE = b'MakeCommand("Agent")'


def mirror(cache, directory):
    # The experiment owns the index and all new actions. Use the existing
    # artifacts read-only through their per-action directory symlinks.
    directory.mkdir()
    for entry in cache.iterdir():
        if re.fullmatch('[a-f0-9]{64}', entry.name) and entry.is_dir():
            (directory / entry.name).symlink_to(entry, target_is_directory=True)


def check(binary, marker, fast):
    version = subprocess.check_output([binary, 'version'], text=True).strip()
    if not version.startswith(marker + ' 7.88.0-localbuild '):
        raise RuntimeError(f'unexpected version {version}')
    sections = subprocess.check_output(['readelf', '-SW', binary], text=True)
    dynamic = subprocess.check_output(['readelf', '-d', binary], text=True)
    comments = subprocess.check_output(['readelf', '-p', '.comment', binary], text=True)
    if (' .debug_info ' in sections) == fast or ' .symtab ' not in sections:
        raise RuntimeError('wrong ELF debug or symbol table profile')
    if '[$ORIGIN/lib]' not in dynamic or '[libdatadog-agent-rtloader.so]' not in dynamic:
        raise RuntimeError('missing runtime search path or rtloader')
    return dict(version=version, binary_bytes=binary.stat().st_size,
                lld='Linker: LLD' in comments, dwarf=not fast,
                needed=sorted(re.findall(r'NEEDED.*?\[([^]]+)\]', dynamic)))


def measure(cfg, directory, name, tag, fast, marker, phase):
    cache = directory / name
    exe = getattr(cfg, name)
    cmd = [exe, 'build', TARGET, '--src', cfg.src, '--tools', cfg.tools,
           '--cache', cache, '-j4']
    if fast:
        cmd.append('--fast-link')
    logfile = cfg.results / (tag + '-' + name + '.log')
    with logfile.open('wb') as err:
        start = time.monotonic()
        with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=err) as proc:
            raw = proc.stdout.read()
            _, status, usage = os.wait4(proc.pid, 0)
            elapsed = time.monotonic() - start
            proc.returncode = os.waitstatus_to_exitcode(status)
            if proc.returncode:
                raise RuntimeError('build failed, see ' + str(logfile))
    log = logfile.read_text()
    out = Path(raw.decode().strip())
    row = check(out / 'agent', marker, fast)
    steps = re.findall(r'^run (\S+) ', log, re.M)
    final = re.findall(r'^elapsed ([0-9.]+)s //cmd/agent:agent$', log, re.M)
    row.update(tag=tag, name=name, phase=phase, fast=fast, wall_s=elapsed,
               cpu_s=usage.ru_utime + usage.ru_stime, peak_rss_MiB=usage.ru_maxrss/1024,
               actions=steps, link_s=float(final[0]) if final else None)
    if phase == 'edit':
        if len(final)!=1 or not any('subcommands/version:' in s for s in steps):
            raise RuntimeError('edit did not force a new compilation and link')
        if out.parent.parent != cache or out.parent.is_symlink() or out.name!='out':
            raise RuntimeError('expected a new private link action')
        # Only the temporary action for the synthetic marker is discarded.
        shutil.rmtree(out.parent)
    elif steps:
        raise RuntimeError(f'expected a hot cache for {name}, got {len(steps)} actions')
    print(tag, name, round(elapsed, 3), row['link_s'], row['lld'], flush=True)
    with (cfg.results/'runs.jsonl').open('a') as f:
        print(json.dumps(row), file=f)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ['before','after','before-cache','after-cache','src','tools','results']:
        parser.add_argument('--'+key, type=lambda s: Path(s).resolve(), required=True)
    cfg = parser.parse_args()
    change = cfg.src/'cmd/agent/subcommands/version/command.go'
    old = change.read_bytes()
    if old.count(NEEDLE) != 1 or change.is_symlink():
        raise ValueError('expected an unmodified Agent version command')
    cfg.results.mkdir(parents=True, exist_ok=False)
    names = ('before','after')
    with tempfile.TemporaryDirectory(dir=cfg.results) as tmp:
        directory = Path(tmp)
        for name in names:
            mirror(getattr(cfg, name+'_cache'),directory/name)
            for fast in [False, True]:
                measure(cfg, directory, name, 'prime'+str(int(fast)), fast, 'Agent','prime')
        last = old
        try:
            for i, letter in enumerate('ABCDEFGH'):
                fast = bool(i%2)
                marker = 'AgentLink'+letter
                if change.read_bytes() != last:
                    raise RuntimeError('file edited concurrently')
                last = old.replace(NEEDLE, f'MakeCommand("{marker}")'.encode())
                change.write_bytes(last)
                run_order = names if i%4 in (0,3) else names[::-1]
                a,b = [measure(cfg, directory, name, letter, fast, marker, 'edit') for name in run_order]
                if a['version']!=b['version'] or a['needed']!=b['needed']:
                    raise RuntimeError('different version or dynamic dependencies')
        finally:
            if change.read_bytes() == last and last != old:
                change.write_bytes(old)
        for name in names:
            measure(cfg, directory, name, 'restore', False, 'Agent', 'restore')


if __name__ == '__main__':
    main()
