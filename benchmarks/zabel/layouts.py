"""Generate two controls for graphbench.py, preserving numeric node IDs for the compact layout."""
from pathlib import Path
import json,re,shutil
meta=json.loads(Path('topology.json').read_text())
w=Path('fixture')
n=Path('compact')
n.mkdir(exist_ok=True)
shutil.copyfile(w/'MODULE.bazel',n/'MODULE.bazel')
def collapse(s):
    return re.sub(r'//p\d+:n','//:n',s)
lines=[]
for f in sorted(w.glob('*/BUILD.bazel')):
    lines.extend(collapse(f.read_text()).splitlines())
assert len(lines)==meta['nodes']==3766
assert sum(s.count('//:n') for s in lines)==meta['edges']==23323
(n/'BUILD.bazel').write_text('\n'.join(lines)+'\n')
meta['labels']=sorted(map(collapse,meta['labels']))
meta['root']=collapse(meta['root'])
meta['packages']=1
Path('compact.json').write_text(json.dumps(meta))
Path('graph.json').write_text(json.dumps(dict(root='//:top',nodes=2,edges=1,packages=1,labels=['//:bottom','//:top'])))
