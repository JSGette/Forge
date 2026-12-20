"""Measure a standalone Forge and Bazel pair in a private Agent checkout.

Run one tool at a time. See docs/standalone-benchmarks.md. Linux, psutil.
"""
import argparse
import csv
import ctypes
import json
import os
from pathlib import Path
import resource
import subprocess
import sys
import threading
import time
import psutil

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("tool", choices=["forge", "bazel"])
parser.add_argument("binary", type=Path)
parser.add_argument("work", type=Path)
parser.add_argument("--downloads", type=Path)
parser.add_argument("--distdir", type=Path)
parser.add_argument("--parked-kib", type=int, default=0,
                    help="Allocated KiB of extracted Go modules moved out of the store after resolution")
parser.add_argument("--trust", default="/etc/ssl/certs/java/cacerts")
parser.add_argument("--phases", nargs="+", choices=["resolve", "warmup", "build", "repeat", "edit"],
                    default=["resolve", "build", "repeat", "edit"])
args = parser.parse_args()
bazel = args.tool == "bazel"
work = args.work.resolve()
src = work / "src"
store = work / args.tool
downloads = args.downloads.resolve() if args.downloads else store / "downloads"
results = work / "results"
results.mkdir(exist_ok=True)
store.mkdir(exist_ok=True)
target = "//cmd/agent:agent"
binary = str(args.binary.resolve())
env = dict(os.environ, DD_BAZEL_REMOTE_CACHE="off", GOMODCACHE=str(downloads / "gomod"),
           GOCACHE=str(downloads / "gocache"))
startup = [binary, "--output_user_root=" + str(store / "root"),
           "--host_jvm_args=-Djavax.net.ssl.trustStore=" + args.trust,
           "--host_jvm_args=-XX:ActiveProcessorCount=4", "--host_jvm_args=-Xmx6g", "--max_idle_secs=900"]
flags = ["--downloader_config=", "--config=no-remote-cache", "--lockfile_mode=error",
         "--repo_env=HTTPS_PROXY", "--repo_env=HTTP_PROXY", "--repo_env=NO_PROXY",
         "--jobs=4", "--repository_cache=" + str(downloads / "repos"), "--repo_contents_cache="]
if args.distdir:
    flags.append("--distdir=" + str(args.distdir.resolve()))
fopts = [target, "--src", str(src), "--tools", str(store / "tools"), "--cache", str(store / "cache"), "-j4"]


def server():
    if bazel:
        for path in store.glob("root/*/server/server.pid.txt"):
            try:
                p = psutil.Process(int(path.read_text().strip()))
                if p.status() != psutil.STATUS_ZOMBIE and p.name().startswith(("java", "bazel")):
                    return p
            except (OSError, ValueError, psutil.Error):
                pass


def usage(proc):
    if not proc:
        return 0
    t = proc.cpu_times()
    return t.user + t.children_user + t.system + t.children_system


def cg_cpu():
    return int(Path("/sys/fs/cgroup/cpu.stat").read_text().split()[1]) / 1e6


def memory(roots):
    tree = {}
    for p in roots:
        if p:
            tree[p.pid] = p
            try:
                tree.update({q.pid: q for q in p.children(recursive=True)})
            except psutil.Error:
                pass
    rss = pss = manager = compiler = denied = 0
    for p in tree.values():
        try:
            name = p.name()
            text = Path(f"/proc/{p.pid}/smaps_rollup").read_text()
            r, s = (int(line.split()[1]) for line in text.splitlines()[1:3])
        except PermissionError:
            denied += 1
            continue
        except (OSError, psutil.Error, IndexError, ValueError):
            continue
        rss += r
        pss += s
        if p in roots or name in ("engine", "forge", "forge-host", "forge-linux-amd64", "java"):
            manager += s
        if name == "compile":
            compiler = max(compiler, s)
    return len(tree), rss, pss, manager, compiler, denied


def disk():
    dirs = [store]
    if bazel and not downloads.is_relative_to(store):
        dirs.append(downloads)
    return sum(int(line.split()[0]) for line in subprocess.check_output(
        ["du", "-sk", *dirs], text=True).splitlines()) / 1024


def run(case, interval, marker="Agent"):
    base = results / (args.tool + "-" + case)
    prep = case in ("resolve", "warmup")
    cmd = (startup + ["build", target] + flags + (["--nobuild"] if prep else [])) if bazel else (
        [binary] + (["mod", "resolve"] if prep else ["build"]) + fopts)
    daemon = server()
    stop = threading.Event()
    samples = []
    with base.with_suffix(".out").open("wb") as out, base.with_suffix(".log").open("wb") as err:
        d0 = usage(daemon)
        u0 = resource.getrusage(resource.RUSAGE_CHILDREN)
        cg0, mon0 = cg_cpu(), time.process_time()
        start = time.monotonic()
        child = subprocess.Popen(cmd, cwd=src, env=env, stdout=out, stderr=err)
        client = psutil.Process(child.pid)

        def sample():
            nonlocal daemon
            while not stop.is_set():
                ts = time.monotonic()
                if bazel and daemon is None:
                    daemon = server()
                samples.append((round(ts-start, 5), *memory([client, daemon])))
                stop.wait(max(0, interval - (time.monotonic() - ts)))

        if interval:
            thread = threading.Thread(target=sample)
            thread.start()
        code = child.wait()
        elapsed = time.monotonic() - start
        stop.set()
        if bazel:
            daemon = server()
        u1 = resource.getrusage(resource.RUSAGE_CHILDREN)
        dcpu = usage(daemon) - d0
        cg = cg_cpu() - cg0
        if interval:
            thread.join()
    cpu = dcpu + u1.ru_utime + u1.ru_stime - u0.ru_utime - u0.ru_stime
    result = dict(tool=args.tool, phase=case, code=code, wall_s=round(elapsed, 4), cpu_s=round(cpu, 4),
                  observer_s=round(time.process_time()-mon0, 4), cgroup_s=round(cg, 4),
                  server_pid=daemon.pid if daemon else None)
    if samples:
        with base.with_suffix(".csv").open("w") as f:
            writer = csv.writer(f, lineterminator="\n")
            writer.writerow(["s","n","rss_KiB","pss_KiB","manager_KiB","compiler_KiB","denied"])
            writer.writerows(samples)
        for i, key in enumerate(["rss", "pss", "manager", "compiler"], 2):
            result[key+"_MiB"] = round(max(s[i] for s in samples)/1024, 2)
        result.update(interval_s=interval, samples=len(samples), denied=sum(s[-1] for s in samples))
    if not code and case in ("resolve", "build"):
        stored = disk()
        if bazel and args.parked_kib:
            result["parked_KiB"] = args.parked_kib
            result["resident_storage_MiB"] = round(stored, 2)
            stored += args.parked_kib / 1024
        result["disk_MiB"] = round(stored, 2)
    if not code and not prep:
        exe = (src / "bazel-bin/cmd/agent/agent_/agent" if bazel else
               Path(base.with_suffix(".out").read_text().strip()) / "agent")
        version = subprocess.check_output([exe, "version"], text=True).strip()
        if not version.startswith(marker + " 7.88.0-localbuild") or "go1.27.5" not in version:
            raise RuntimeError(f"Unexpected Agent version for {case} — {version}")
        result.update(version=version, executable_bytes=exe.stat().st_size)
        if not bazel:
            lines = base.with_suffix(".log").read_text().splitlines()
            result["actions"] = sum(line.startswith("run ") for line in lines)
            result["hits"] = sum(line.startswith("hit ") for line in lines)
    print(json.dumps(result), flush=True)
    base.with_suffix(".json").write_text(json.dumps(result, indent=2)+"\n")
    if code:
        raise SystemExit(code)


def main():
    if bazel:
        # PR_SET_CHILD_SUBREAPER lets the runner reap a detached server it starts.
        if ctypes.CDLL(None).prctl(36, 1, 0, 0, 0):
            raise RuntimeError("Cannot act as a child subreaper")
    if "resolve" in args.phases:
        run("resolve", .30)
    if "warmup" in args.phases:
        run("warmup", .30)
    if "build" in args.phases:
        run("build", .30)
    if "repeat" in args.phases:
        for i in range(3):
            run(f"sample{i+1}", .05)
        for i in range(7):
            run(f"repeat{i+1}", 0)
    if "edit" in args.phases:
        change = src / "cmd/agent/subcommands/version/command.go"
        original = change.read_bytes()
        needle = b'MakeCommand("Agent")'
        if original.count(needle) != 1:
            raise RuntimeError(f"Expected exactly one version label in {change}")
        try:
            for i in range(1, 4):
                marker = f"AgentPair{i}"
                change.write_bytes(original.replace(needle, f'MakeCommand("{marker}")'.encode()))
                run(f"edit{i}", .15, marker)
        finally:
            change.write_bytes(original)
        run("restore", .15)
    if "repeat" in args.phases or "edit" in args.phases:
        time.sleep(10)
        daemon = server()
        idle = dict(pss_MiB=memory([daemon])[2]/1024, delay_s=10)
        (results / (args.tool+"-idle.json")).write_text(json.dumps(idle)+"\n")


if __name__ == "__main__":
    try:
        main()
    finally:
        if bazel and (p := server()):
            if p.ppid() == os.getpid():
                threading.Thread(target=os.waitpid, args=(p.pid, 0), daemon=True).start()
            shutdown = subprocess.run(startup + ["shutdown"], cwd=src, env=env)
            if shutdown.returncode:
                if server():
                    raise RuntimeError("Bazel server is still running after shutdown")
                print("Shutdown returned an error after the server exited.", file=sys.stderr)
