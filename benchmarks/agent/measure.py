"""Linux process-tree benchmark. Python 3 + psutil, including detached Bazel server."""
import os,sys,json,time,subprocess,resource,csv,threading,psutil
from pathlib import Path
here=Path(__file__).resolve().parent
os.chdir(here)
base=here.parent
ws=base.parent.parent
logs=here/'results'
logs.mkdir(exist_ok=True)
src=here/'src'
cache=here/'forge-out'
target='//cmd/agent:agent'
root=base/'root'
cg=Path('/sys/fs/cgroup')
def usage():
    return int((cg/'cpu.stat').read_text().split()[1])/1e6
def daemon():
    for path in root.glob('*/server/server.pid.txt'):
        try:
            p=psutil.Process(int(path.read_text().strip()))
            if p.status() != psutil.STATUS_ZOMBIE and (p.name()=='java' or p.name().startswith('bazel')):return p
        except (ValueError,OSError,psutil.Error):pass
def daemon_cpu(p):
    if not p:return (0,0)
    t=p.cpu_times()
    return t.user+t.children_user,t.system+t.children_system
def snapshot(client, server):
    procs={}
    for p in (client,server):
        if p is None:continue
        try:
            procs[p.pid]=p
            procs.update({q.pid:q for q in p.children(recursive=True)})
        except psutil.Error:pass
    rss=pss=big=manager=compiled=0
    name=''
    for pid,p in procs.items():
        try:
            nm=p.name()
            vals=(Path('/proc')/str(pid)/'smaps_rollup').read_text().splitlines()
            r,s=(int(k.split()[1]) for k in vals[1:3])
        except (OSError,ValueError,psutil.Error,IndexError):continue
        rss+=r;pss+=s
        if p==server or nm in ('java','forge-host','engine','bazel','bazelisk'):manager+=s
        if nm=='compile':compiled=max(s,compiled)
        if s>big:big,name=s,nm
    return (len(procs),rss,pss,manager,compiled,big,name)
def bench(tool,case):
    label=tool+'-'+case
    bz=tool=='bazel'
    period=.20 if case=='cold' else (.04 if case.startswith('warm') else .10)
    path=logs/label
    cmd=[str(here/'bz')] if bz else [str(ws/'forge/forge'),'build',target,'--src',str(src),'--cache',str(cache),'--tools',str(ws/'scratch'),'-j4']
    stop=threading.Event()
    samples=[]
    server=daemon() if bz else None
    d0=daemon_cpu(server)
    u0=resource.getrusage(resource.RUSAGE_CHILDREN)
    monitor0=time.process_time()
    cg0=usage()
    with open(str(path)+'.out','wb') as out,open(str(path)+'.log','wb') as err,open(str(path)+'.csv','w',buffering=1) as data:
        writer=csv.writer(data)
        writer.writerow(['seconds','N','rss_KiB','pss_KiB','manager_pss_KiB','largest_compile_pss_KiB','largest_pss_KiB','largest'])
        start=time.monotonic()
        proc=subprocess.Popen(cmd,cwd=here,stdout=out,stderr=err)
        client=psutil.Process(proc.pid)
        def record():
            nonlocal server
            while not stop.is_set():
                t=time.monotonic()
                if bz and server is None:server=daemon()
                v=snapshot(client,server)
                samples.append(v)
                writer.writerow([round(t-start,5),*v])
                stop.wait(max(0,period-(time.monotonic()-t)))
        th=threading.Thread(target=record)
        th.start()
        code=proc.wait()
        elapsed=time.monotonic()-start
        stop.set()
        if bz:server=daemon()
        d1=daemon_cpu(server)
        u1=resource.getrusage(resource.RUSAGE_CHILDREN)
        cg1=usage()
        th.join()
    user=u1.ru_utime-u0.ru_utime+d1[0]-d0[0]
    system=u1.ru_stime-u0.ru_stime+d1[1]-d0[1]
    result=dict(tool=tool,scenario=case,exit=code,wall_s=round(elapsed,4),cpu_user_s=round(user,4),
      cpu_sys_s=round(system,4),cpu_s=round(user+system,4),avg_cores=round((user+system)/elapsed,3),
      monitor_cpu_s=round(time.process_time()-monitor0,4),cgroup_cpu_s=round(cg1-cg0,4),samples=len(samples),period_s=period,
      server_pid=server.pid if server else None,
      peak_rss_MiB=round(max(v[1] for v in samples)/1024,2),peak_pss_MiB=round(max(v[2] for v in samples)/1024,2),
      manager_peak_MiB=round(max(v[3] for v in samples)/1024,2),go_compile_peak_MiB=round(max(v[4] for v in samples)/1024,2),
      retained_MiB=round(snapshot(None,server)[2]/1024,2))
    print(json.dumps(result),flush=True)
    Path(str(path)+'.json').write_text(json.dumps(result,indent=2))
    if code:sys.exit(code)
    exe=src/'bazel-bin/cmd/agent/agent_/agent' if bz else Path(Path(str(path)+'.out').read_text().strip())/'agent'
    v=subprocess.check_output([exe,'version'],text=True,timeout=30)
    print(v.strip(),flush=True)
    Path(str(path)+'.version').write_text(v)
    prefix='AgentPerf'+case[-1] if case.startswith('edit') else 'Agent'
    assert v.startswith(prefix+' 7.88.0-localbuild '),v
    if case=='cold':
        paths=[src/'bazel-out',src/'bazel-repo/external'] if bz else [cache,ws/'scratch/go-tools']
        if bz:paths=[(src/'bazel-out').resolve(),next(root.glob('*/execroot/_main')).parent.parent/'external']
        with open(str(path)+'.disk','w') as f:
            print(exe.stat().st_size,exe,file=f)
            for p in paths:subprocess.run(['du','-sk',p],stdout=f,check=True)
if __name__=='__main__':
    tool=sys.argv[1]
    change=src/'cmd/agent/subcommands/version/command.go'
    old=change.read_bytes()
    needle=b'MakeCommand("Agent")'
    assert old.count(needle)==1
    try:
        for case in sys.argv[2:]:
            if case.startswith('edit'):
                change.write_bytes(old.replace(needle,b'MakeCommand("AgentPerf'+case[-1].encode()+b'")'))
            elif change.read_bytes()!=old:change.write_bytes(old)
            bench(tool,case)
    finally:
        if change.read_bytes()!=old:change.write_bytes(old)
