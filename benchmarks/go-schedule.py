"""Replay a full Go action trace through Forge's actual Rattle scheduler.

Usage: python3 benchmarks/go-schedule.py actions.json cold.log [-j 4]
The inputs are produced by a cold 'forge build ... --dump actions.json'.
This models fixed durations, without cache hits, CPU contention or memory limits.
"""
import argparse
import heapq
import json
import subprocess
from pathlib import Path


def replay(engine, graph, elapsed, jobs, timed):
    actions = graph["actions"]
    target = next(k for k, a in actions.items() if a["label"] == graph["root"])
    durations = {k: elapsed[a["label"]] for k, a in actions.items()}
    plan = [target, str(jobs), "timed" if timed else "build"]
    for k, a in actions.items():
        weight = f"{durations[k]} " if timed else ""
        plan.append(f"{weight}{k} {' '.join(a['deps'])} |")
    longest = max(durations, key=durations.get)
    running = []
    completed = set()
    started = {}
    now = 0
    with subprocess.Popen([engine], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True) as process:
        def reply(data):
            process.stdin.write(data + "\n")
            process.stdin.flush()

        reply("\n".join(plan + ["."]))
        try:
            for line in process.stdout:
                op, *args = line.split()
                if op == "probe":
                    reply("-\n-")
                elif op == "start":
                    k, = args
                    assert k not in started and len(running) < jobs
                    assert completed.issuperset(actions[k]["deps"])
                    started[k] = now
                    heapq.heappush(running, (now + durations[k], len(started), k))
                elif op == "wait":
                    now, _, k = heapq.heappop(running)
                    completed.add(k)
                    reply(k + "\nok")
                elif op == "done":
                    assert args == [target] and len(completed) == len(actions)
                    break
                else:
                    raise RuntimeError(line)
            else:
                raise RuntimeError("planner stopped before completion")
        finally:
            process.stdin.close()
        if process.wait():
            raise RuntimeError("planner failed")
    return {"mode": plan[2], "jobs": jobs, "simulated_seconds": now / 1000,
            "actions": len(actions), "longest_action": actions[longest]["label"],
            "longest_start_seconds": started[longest] / 1000}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("graph", type=Path)
    parser.add_argument("log", type=Path)
    parser.add_argument("-j", type=int, default=4)
    parser.add_argument("--engine", type=Path,
                        default=Path(__file__).resolve().parents[1] / "engine")
    args = parser.parse_args()
    graph = json.loads(args.graph.read_text())
    elapsed = {}
    for line in args.log.read_text().splitlines():
        if line.startswith("elapsed "):
            _, t, label = line.split()
            elapsed[label] = max(1, round(float(t.removesuffix("s")) * 1000))
    print(json.dumps([replay(args.engine.resolve(), graph, elapsed, args.j, mode)
                      for mode in (False, True)], indent=2))
