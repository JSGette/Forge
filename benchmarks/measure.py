"""Measure command and optionally its Bazel daemon on Linux. Requires psutil."""
import argparse, csv, json, subprocess, threading, time
from pathlib import Path
import psutil

a = argparse.ArgumentParser()
a.add_argument('--root', type=Path, help='dedicated Bazel output_user_root')
a.add_argument('--worker-root', type=Path, help='dedicated Forge cache with javac workers')
a.add_argument('--period', type=float, default=0.1)
a.add_argument('name')
a.add_argument('cmd', nargs=argparse.REMAINDER)
args = a.parse_args()
stop = threading.Event()
samples = []

def sample(pid):
    while not stop.is_set():
        t = time.monotonic()
        roots = {pid}
        if args.root:
            for path in args.root.glob('*/server/server.pid.txt'):
                try:
                    roots.add(int(path.read_text().strip()))
                except (OSError,ValueError):
                    pass
        if args.worker_root:
            for path in args.worker_root.glob('javac-*/worker.pid'):
                try:
                    worker = psutil.Process(int(path.read_text().strip()))
                    if 'JavaDelta' in worker.cmdline() and worker.cwd() == str(path.parent.resolve()):
                        roots.add(worker.pid)
                except (psutil.Error, OSError, ValueError):
                    pass
        tree = {}
        for root in roots:
            try:
                p = psutil.Process(root)
                tree[root] = p
                tree.update((child.pid, child) for child in p.children(recursive=True))
            except psutil.Error:
                pass
        rss, pss, top, who = 0, 0, 0, ''
        for ident,p in tree.items():
            try:
                rows = Path(f'/proc/{ident}/smaps_rollup').read_text().splitlines()
                r,s = (int(k.split()[1]) for k in rows[1:3])
                rss += r
                pss += s
                if s > top:
                    top, who = s, p.name()
            except (OSError, ValueError, psutil.Error):
                pass
        samples.append((round(t-start,4),len(tree),rss,pss,top,who))
        stop.wait(max(0,args.period-(time.monotonic()-t)))

with open(args.name + '.log','wb') as out:
    start = time.monotonic()
    proc = subprocess.Popen(args.cmd,stdout=out,stderr=subprocess.STDOUT)
    thread = threading.Thread(target=sample,args=(proc.pid,))
    thread.start()
    code = proc.wait()
    end = time.monotonic()
    stop.set()
    thread.join()
with open(args.name+'.csv','w') as f:
    writer = csv.writer(f)
    writer.writerow(['seconds','processes','rss_KiB','pss_KiB','largest_pss_KiB','largest_process'])
    writer.writerows(samples)
res = dict(name=args.name,command=args.cmd,exit=code,seconds=round(end-start,4),
           peak_rss_MiB=round(max(s[2] for s in samples)/1024,2),
           peak_pss_MiB=round(max(s[3] for s in samples)/1024,2),
           samples=len(samples),period=args.period)
print(json.dumps(res),flush=True)
Path(args.name+'.json').write_text(json.dumps(res,indent=2)+'\n')
raise SystemExit(code)
