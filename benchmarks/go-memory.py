"""Use the published process-tree monitor on both releases. Run from this directory.
Arguments match go-link.py. The results directory must be new."""
import argparse,runpy,tempfile,os
from pathlib import Path
import monitor
base = Path(__file__).resolve().parent
link = runpy.run_path(str(base/'go-link.py'))
parser=argparse.ArgumentParser(description=__doc__)
for key in ['before','after','before-cache','after-cache','src','tools','results']:
    parser.add_argument('--'+key,type=lambda s:Path(s).resolve(),required=True)
cfg=parser.parse_args()
monitor.logs=cfg.results
monitor.src=cfg.src
monitor.logs.mkdir(parents=True,exist_ok=False)
change=cfg.src/'cmd/agent/subcommands/version/command.go'
needle=link['NEEDLE']
old=change.read_bytes()
assert old.count(needle)==1 and not change.is_symlink()
names=('before','after')
with tempfile.TemporaryDirectory(dir=cfg.results) as tmp:
    for name in names:
        link['mirror'](getattr(cfg,name+'_cache'),Path(tmp)/name)
    def run(name,case):
        monitor.cache=Path(tmp)/name
        monitor.cli=getattr(cfg,name)
        monitor.tools=cfg.tools
        monitor.bench(name,case)
        out=Path((monitor.logs/f'{name}-{case}.out').read_text().strip())
        steps=[s for s in (monitor.logs/f'{name}-{case}.log').read_text().splitlines() if s.startswith('run ')]
        if case.startswith('edit'):
            assert out.parent.parent==monitor.cache and not out.parent.is_symlink()
            assert len(steps)==3,steps
            import shutil
            shutil.rmtree(out.parent)
        else:
            assert not steps
    for name in names: run(name,'prime')
    last=old
    try:
        for i in range(1,5):
            if last!=change.read_bytes():raise RuntimeError('concurrent modification')
            last=old.replace(needle,f'MakeCommand("AgentMem{i}")'.encode())
            change.write_bytes(last)
            for name in (names if i%2 else names[::-1]): run(name,'edit'+str(i))
    finally:
        if change.read_bytes()==last:change.write_bytes(old)
    for name in names:run(name,'restore')
