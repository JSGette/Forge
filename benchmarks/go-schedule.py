"""Replay a full Go action trace through Forge's in-process Rust scheduler.

Usage: python3 benchmarks/go-schedule.py actions.json cold.log [-j 4]
The inputs are produced by a cold 'forge build ... --dump actions.json'.
This models fixed durations, without cache hits, CPU contention or memory limits.
"""
import argparse
import json
import subprocess
from pathlib import Path


def replay(engine, graph, elapsed, jobs, timed):
    actions = graph["actions"]
    target = next(k for k, a in actions.items() if a["label"] == graph["root"])
    durations = {k: elapsed[a["label"]] for k, a in actions.items()}
    request = dict(target=target, jobs=jobs, timed=timed, actions=actions, durations=durations)
    result = json.loads(subprocess.check_output([engine, "__replay"], input=json.dumps(request), text=True))
    longest = max(durations, key=durations.get)
    started, now = result["started"], result["elapsed"]
    assert set(started) == set(actions)
    for k, action in actions.items():
        assert all(started[d] + durations[d] <= started[k] for d in action["deps"])
    return {"mode": "timed" if timed else "build", "jobs": jobs, "simulated_seconds": now / 1000,
            "actions": len(actions), "longest_action": actions[longest]["label"],
            "longest_start_seconds": started[longest] / 1000}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("graph", type=Path)
    parser.add_argument("log", type=Path)
    parser.add_argument("-j", type=int, default=4)
    parser.add_argument("--engine", type=Path,
                        default=Path(__file__).resolve().parents[1] / "forge-host")
    args = parser.parse_args()
    graph = json.loads(args.graph.read_text())
    elapsed = {}
    for line in args.log.read_text().splitlines():
        if line.startswith("elapsed "):
            _, t, label = line.split()
            elapsed[label] = max(1, round(float(t.removesuffix("s")) * 1000))
    print(json.dumps([replay(args.engine.resolve(), graph, elapsed, args.j, mode)
                      for mode in (False, True)], indent=2))
