"""Summarize measured trials and embed process memory series in a portable HTML file."""
import csv
import json
from pathlib import Path
from statistics import median
import sys

data = Path(sys.argv[1])
output = Path(sys.argv[2])
tools = ["forge", "bazel"]
rows = {}
plots = {}
for tool in tools:
    def get(label):
        return json.loads((data / f"{tool}-{label}.json").read_text())

    single = ["resolve", "build"]
    repetitions = [f"repeat{i}" for i in range(1,8)]
    sampled = [f"sample{i}" for i in range(1,4)]
    edits = [f"edit{i}" for i in range(1,4)]
    all_runs = {k:get(k) for k in single + repetitions + sampled + edits + ["restore"]}
    for case, run in all_runs.items():
        if run["code"] or run["tool"] != tool or run["phase"] != case:
            raise ValueError(f"Invalid or failed trial {tool}-{case}")
        if run.get("denied"):
            raise ValueError(f"Missing memory readings in {tool}-{case}")

    def aggregate(runs, mem, once=False):
        result = {}
        for key in ["wall_s", "cpu_s"]:
            values = [all_runs[run][key] for run in runs]
            result[key] = round((sum if once else median)(values),4)
            if len(values) > 1 and not once:
                result[key + "_range"] = [min(values), max(values)]
        for key in ["pss_MiB", "rss_MiB", "manager_MiB", "compiler_MiB"]:
            result[key] = (max if once else median)(all_runs[run][key] for run in mem)
        return result

    rows[tool] = {"first": aggregate(single, single, True),
                  **{k:aggregate([k],[k]) for k in single},
                  "noop":aggregate(repetitions, sampled),
                  "edit":aggregate(edits, edits),
                  "idle_MiB":get("idle")["pss_MiB"],
                  "disk_MiB":get("build")["disk_MiB"],
                  "exe_bytes":get("build")["executable_bytes"]}
    series = {}
    for case in single + sampled + edits:
        with (data/f"{tool}-{case}.csv").open() as f:
            series[case] = [[round(float(r["s"]),3), *(round(int(r[key+"_KiB"])/1048576,4)
                             for key in ["pss","manager","compiler"])] for r in csv.DictReader(f)]
    plots[tool] = series

(data/"summary.json").write_text(json.dumps(rows, indent=2)+"\n")
html = Path(__file__).with_name("standalone.html").read_text()
output.write_text(html.replace("__RESULTS__",json.dumps(rows)).replace("__SAMPLES__",json.dumps(plots, separators=(",",":"))))
