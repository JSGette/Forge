"""Compare two graph-reading CLIs on a filegroup projection of a Forge --dump.
The projection is only a benchmark input and cannot build Agent."""
import argparse,os,json,subprocess,hashlib,time,statistics
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--dump',type=Path)
p.add_argument('--forge',type=Path,required=True)
p.add_argument('--rounds',type=int,default=10)
p.add_argument('--out',type=Path,default=Path('times'))
p.add_argument('--layout',choices=['fixture','graph','compact'],default='fixture')
args=p.parse_args()
w=Path(args.layout)
if args.dump:
    assert args.layout=='fixture'
    w.mkdir()
    (w/'MODULE.bazel').write_text('module(name = "action_shapes")\n')
    doc=json.loads(args.dump.read_text())
    actions=doc['actions']
    packages={}
    labels={}
    for i,(k,row) in enumerate(actions.items()):
        pkg=row['label'].split(':')[0]
        dest=packages.setdefault(pkg,'p'+str(len(packages)))
        labels[k]=f'//{dest}:n{i}'
    files={}
    for k,row in actions.items():
        dest,rule=labels[k][2:].split(':')
        srcs=[labels[d] for d in row['deps']]
        files.setdefault(dest,[]).append('filegroup(name = '+json.dumps(rule)+', srcs = '+json.dumps(srcs)+', visibility = ["//visibility:public"])')
    for folder,lines in files.items():
        (w/folder).mkdir()
        (w/folder/'BUILD.bazel').write_text('\n'.join(lines)+'\n')
    root=next(labels[k] for k,r in actions.items() if r['label']==doc['root'])
    meta=dict(root=root,nodes=len(labels),edges=sum(len(r['deps']) for r in actions.values()),packages=len(files),labels=sorted(labels.values()))
    Path('topology.json').write_text(json.dumps(meta))
meta=json.loads(Path('topology.json' if args.layout=='fixture' else args.layout+'.json').read_text())
print({k:v for k,v in meta.items() if k!='labels'},flush=True)
target=meta['root']
home=Path('bench-home').resolve()
home.mkdir(exist_ok=True)
env=dict(os.environ, HOME=str(home),XDG_CACHE_HOME=str(home/'.cache'))
cmds={'Forge':[str(args.forge.resolve()),'inspect',target,'--src',str(w.resolve())],
      'Zabel':['./zabel','--ignore_all_rc_files','query','--cpu-workers=4','--lockfile_mode=off','--registry='+Path('registry').resolve().as_uri(),'deps('+target+')','--workspace',str(w.resolve())]}
out=args.out
out.mkdir(exist_ok=False)
def run(name,i):
    data=out/(name+'.out')
    with data.open('wb') as stdout,(out/(name+'.err')).open('wb') as stderr:
        metric=out/(name+'.usage')
        ret=subprocess.run(['./measure',str(metric),*cmds[name]],stdout=stdout,stderr=stderr,env=env)
        if ret.returncode:raise RuntimeError((out/(name+'.err')).read_text()[:250])
        wall,cpu,rss=map(float,metric.read_text().split())
    raw=data.read_bytes()
    nodes=sorted(json.loads(raw)) if name=='Forge' else sorted(raw.decode().splitlines())
    if nodes!=meta['labels']:
        raise RuntimeError((len(nodes),list(set(nodes)^set(meta['labels']))[:6]))
    row=dict(name=name,i=i,wall_s=wall,cpu_s=cpu,peak_rss_MiB=rss/1024,output_bytes=len(raw),labels_sha256=hashlib.sha256('\n'.join(nodes).encode()).hexdigest())
    print(name,i,round(wall,4),round(row['peak_rss_MiB'],2),flush=True)
    with (out/'runs.jsonl').open('a') as f:print(json.dumps(row),file=f)
    return row
rows=[]
for i in range(args.rounds+1):
    for name in (list(cmds) if i%2 else list(cmds)[::-1]):
        row=run(name,i)
        if i:rows.append(row)
if rows:
    summary={}
    for name in cmds:
        summary[name]={}
        for key in ['wall_s','cpu_s','peak_rss_MiB','output_bytes']:
            values=[r[key] for r in rows if r['name']==name]
            summary[name][key]=dict(n=len(values),median=statistics.median(values),low=min(values),high=max(values))
    (out/'summary.json').write_text(json.dumps(summary,indent=2))
    print(summary)
