"""Fresh-process query comparison. Use the fixture from graphbench.py and compile measure.c first."""
from pathlib import Path
import argparse
import json
import os
import statistics
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
for name in ["forge", "bazel", "zabel", "registry", "repository_cache"]:
    parser.add_argument("--" + name, type=Path, required=True)
parser.add_argument("--rounds", type=int, default=5)
args = parser.parse_args()
root = Path.cwd()
workspace = root / "fixture"
topology = json.loads((root / "topology.json").read_text())
expr = "deps(" + topology["root"] + ")"
tools = {
    "Forge": [args.forge.resolve(), "query", expr, "--src", workspace, "--cache", root / "query-cache"],
    "Zabel": [args.zabel.resolve(), "--ignore_all_rc_files", "query", "--cpu-workers=4",
              "--lockfile_mode=off", "--registry=" + args.registry.resolve().as_uri(), expr,
              "--workspace", workspace],
    "Bazel": [args.bazel.resolve(), "--batch", "--ignore_all_rc_files",
              "--host_jvm_args=-Djavax.net.ssl.trustStore=/etc/ssl/certs/java/cacerts", "--host_jvm_args=-XX:ActiveProcessorCount=4", "--output_user_root=" + str(root / "query-bazel"),
              "query", "--repository_cache=" + str(args.repository_cache.resolve()), "--output=label", expr],
}
home = root / "home"
home.mkdir(exist_ok=True)
env = dict(os.environ, HOME=str(home), XDG_CACHE_HOME=str(home / ".cache"))
rows = []
for iteration in range(args.rounds + 1):
    names = list(tools)
    order = iteration % len(names)
    for name in names[order:] + names[:order]:
        result = subprocess.run([root / "measure", root / "usage", *tools[name]],
                                cwd=workspace, env=env, text=True, capture_output=True)
        if result.returncode:
            raise RuntimeError(f"{name} failed {result.stderr[-1800:]}")
        labels = sorted(result.stdout.splitlines())
        if labels != topology["labels"]:
            raise ValueError(f"{name} returned {len(labels)} labels")
        wall, cpu, rss = (root / "usage").read_text().split()
        row = dict(tool=name, iteration=iteration, wall_s=float(wall), cpu_s=float(cpu), rss_kib=int(rss))
        print(row, flush=True)
        rows.append(row)
        Path("query-runs.json").write_text(json.dumps(rows, indent=2) + "\n")
for name in tools:
    samples = [r for r in rows if r["iteration"] and r["tool"] == name]
    print(name, {k: statistics.median(r[k] for r in samples) for k in ("wall_s", "cpu_s", "rss_kib")})
