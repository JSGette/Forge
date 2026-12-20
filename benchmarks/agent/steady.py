"""Measure command time without memory sampling. Supply a warm Forge cache path."""
from measure import *
tool=sys.argv[1]
bz=tool=='bazel'
cmd=[str(here/'bz')] if bz else [str(ws/'forge/forge'),'build',target,'--src',str(src),'--cache',str(Path(sys.argv[2]).resolve()),'--tools',str(ws/'scratch'),'-j4']
assert not bz or daemon()
results=[]
for i in range(11):
    name=f'{tool}-steady{i:02}'
    server=daemon() if bz else None
    d0=sum(daemon_cpu(server))
    before=resource.getrusage(resource.RUSAGE_CHILDREN)
    with (logs/(name+'.log')).open('wb') as err:
        t=time.monotonic()
        out=subprocess.check_output(cmd,stderr=err,text=True)
        elapsed=time.monotonic()-t
    after=resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu=sum(daemon_cpu(server))-d0+after.ru_utime+after.ru_stime-before.ru_utime-before.ru_stime
    details=(logs/(name+'.log')).read_text()
    exe=src/'bazel-bin/cmd/agent/agent_/agent' if bz else Path(out.strip())/'agent'
    v=subprocess.check_output([exe,'version'],text=True,timeout=30)
    assert v.startswith('Agent 7.88.0-localbuild ')
    if i:assert ('up-to-date:' in details and 'linux-sandbox' not in details) if bz else ('\nrun ' not in details and details.count('hit ')==3766)
    results.append(dict(iteration=i,wall_s=round(elapsed,4),cpu_s=round(cpu,4),version=v.strip()))
    (logs/(tool+'-steady.json')).write_text(json.dumps(results,indent=2))
    print(name,elapsed,flush=True)
