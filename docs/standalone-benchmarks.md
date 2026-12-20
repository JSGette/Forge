# Building Datadog Agent with standalone Forge and Bazel

[Interactive charts](standalone.html) · [Raw JSON and CSV](../benchmarks/data/standalone) · [Measurement script](../benchmarks/standalone.py)

This experiment measures the local cost of building `//cmd/agent:agent` from an existing checkout of [Datadog Agent c5aebd27](https://github.com/DataDog/datadog-agent/tree/c5aebd27aec2f3175bfa467ec20d1110291465c5). It compares [standalone Forge 972d788](https://github.com/JSGette/Forge/commit/972d788b6c5b935e9a0510473c25edc1500c54e72b27a3f1dcdbcb8fba908a2d) with the project's Bazel 9.4.0 via Bazelisk. The [earlier series](agent-benchmarks.md) used prepared tools and an older Forge.

## Results

| Scenario | Forge time | Bazel time | Forge CPU | Bazel CPU | Forge peak PSS | Bazel peak PSS |
|---|---:|---:|---:|---:|---:|---:|
| **First result (sum)** | 576.19 s | 1,109.19 s | 1,293.99 s | 2,006.42 s | 9.85 GiB | 11.61 GiB |
| Preparation | 294.96 s | 636.29 s | 271.91 s | 330.05 s | 0.49 GiB | 2.52 GiB |
| Full build after preparation | 281.23 s | 472.90 s | 1,022.09 s | 1,676.37 s | 9.85 GiB | 11.61 GiB |
| No source change, median | 0.50 s | 1.49 s | 0.50 s | 4.29 s | 0.05 GiB | 1.98 GiB |
| Version string edit, median | 13.94 s | 14.26 s | 16.64 s | 21.50 s | 3.92 GiB | 5.55 GiB |

| Other measurements | Forge | Bazel |
|---|---:|---:|
| Repeat range, 7 runs | 0.45–0.86 s | 1.03–1.96 s |
| Edit range, 3 runs | 13.67–14.05 s | 13.85–16.36 s |
| Idle PSS at 10 s | 0.00 GiB | 2.01 GiB |
| Build storage including downloads | 7.92 GiB | 14.79 GiB |
| Agent executable alone | 168.73 MiB | 173.07 MiB |

### What changed the most

Forge used 48% less elapsed time and 36% fewer CPU seconds across the two cold phases in this experiment. Preparation accounted for 341 s of the 533 s elapsed gap. Forge repeated an unchanged build in about one third of the time. For edits, the median gap was only 0.33 s and the ranges overlapped. These three edits give little evidence of a consistent latency advantage. Forge used 29% less peak PSS on the median edit.

The source of the memory peak matters. At each full build's highest sampled PSS, the largest Go compiler used 7.99 GiB for Forge and 8.01 GiB for Bazel. The build managers in those same samples used 221 MiB and 3.07 GiB respectively. Parallel work differed at the two peaks. A lighter manager helps, but a large Go compilation still sets a high floor for this target.

Both binaries reported Agent 7.88.0-localbuild, serialization v5.0.218 and Go 1.27.5. All three edited prefixes and the restored version passed for both. The [binary hashes](../benchmarks/data/standalone/SHA256SUMS) differ. Forge executed 3,766 actions on the full build and three per edit. [Bazel reported](../benchmarks/data/standalone/bazel-actions.txt) 566 internal and 4,263 Linux sandbox processes with no action cache hits on the successful full build. Both analyses loaded 4,483 packages and configured 207,752 targets in Bazel.

## Recovery and comparability

The Bazel first result is **a sum of measured phases**. With an empty output root and download caches, analysis and dependency provisioning succeeded in 636.29 s. The first compilation hit the VM's disk limit after 432.01 s. Its [measurements](../benchmarks/data/standalone/interrupted) are excluded. After making room, I ran `bazelisk clean` in the same output root and repeated `build --nobuild` to re-establish analysis state in a new server. This [warm-up](../benchmarks/data/standalone/bazel-warmup.json) took 30.76 s. The sum uses only the original cold preparation and the successful full build. It excludes the interruption, cleanup, and repeated analysis. The second build had warmer filesystem caches and a different JVM history. A continuous cold run could differ.

The VM had a 32 GiB filesystem shared with existing projects. I temporarily archived other build caches to make room and moved a 1.23 GiB backup to tmpfs. For Bazel I also temporarily packed 2,190,556 KiB of redundant extracted Go modules after provisioning, leaving their download archives and Bazel's external repositories available. A checksum-verified copy of this temporary archive moved between tmpfs and disk during the successful build, so elapsed time includes possible I/O contention. Storage counts the original allocation of these modules once. The measurement script records this adjustment in `parked_KiB` and the remaining stored size in `resident_storage_MiB`. Use a larger disk to avoid these steps in a new experiment.

After the last idle reading, the Bazel shutdown client timed out waiting for the server PID. The JVM had exited and was listed as a zombie with zero RSS under PID 1. Shutdown time is outside all measurements.

## How to read the measurements

- **First result** sums two timed commands for each tool. Forge runs `mod resolve`, then `build`. Bazel runs `build --nobuild`, then `build`. Resolution includes network downloads and toolchain provisioning. Forge compiles some tools during resolution. Bazel still has tools to build after analysis. The combined time is the useful comparison. It excludes cloning, installing the two build systems, checking outputs and measuring storage between commands.
- **No change** uses seven timed invocations without memory sampling. Three separate invocations with sampling precede these and supply the median memory peak. Bazel keeps its server and analysis state throughout. Forge starts a fresh process for every command.
- **Version edit** changes `MakeCommand("Agent")` in `cmd/agent/subcommands/version/command.go` to three distinct strings in succession. Every result must print the new prefix when run with `version`. The script restores the source and checks the original output after one additional build. This exercises package reuse and relinking for a small edit near the final binary. A change to a widely used library could have a very different cost.
- **Memory** is the peak sampled sum of proportional set size (PSS) across the client, the detached Bazel server and descendants, with duplicate PIDs removed. PSS apportions shared pages. Sampling `/proc/*/smaps_rollup` every 300 ms for cold phases, 150 ms for edits and 50 ms for warm repeats can miss short spikes. Idle PSS is one reading after ten seconds. These figures exclude the monitor, kernel allocations and unassigned file cache. The largest Go compiler and manager series are subsets with independent peaks.
- **CPU** counts user and system seconds for child processes plus the change in Bazel server CPU and its reaped children. Parallel work can use several CPU seconds per second. The JSON includes monitor CPU separately and a whole-cgroup sanity check. Monitoring overhead still affects elapsed time. The observer used 42 CPU seconds across Forge’s two cold phases and 161 across Bazel’s. This can bias elapsed times, especially on a CPU-limited VM.
- **Storage** sums allocated space (`du -sk`) for private tools, dependencies, caches, intermediate and final outputs after the first build. It excludes the source checkout and preinstalled launchers. Because of disk limits, the Bazel repository download cache and Go module and build caches used tmpfs. Before temporary packing, these caches occupied 3.61 GiB. During compilation the retained downloads accounted for 1.52 GiB of tmpfs space, with up to 0.45 GiB more for the temporary compressed copy. All tmpfs allocations count toward the VM's memory limit. Unmapped tmpfs bytes do not appear in process PSS. Materialized external repositories and action outputs used disk. Forge used disk throughout.

The runs were sequential, Forge first, on Debian 13 x86-64, AMD EPYC 9V45, with a cgroup quota of four CPUs and 16 GiB RAM. Both used four jobs. The operating system page cache and upstream network caches were uncontrolled. Each first result is a single observation. Bazel's Gazelle extension runs `go list -m -json all`. Forge follows the [pinned Agent profile](modules.md) and fetches Go repositories reached through BUILD edges. The two tools differ in analysis coverage, sandboxing, toolchain setup and action definitions. Matching CLI output checks the selected scenario only. It does not establish byte-for-byte equivalence or validate every Agent feature.

## Reproduce

Use a disposable checkout, a [standalone Forge build](datadog.md#standalone-forge), Bazelisk with Bazel 9.4.0 already downloaded, Linux cgroup v2, Python 3 and psutil (7.2.2 here). The script uses a Java trust store at `/etc/ssl/certs/java/cacerts` by default. Pass `--trust PATH` if needed. Run from the Forge repository. Allow enough space for both stores or move the Forge store after its run.

```bash
./setup.sh --standalone
work=$(mktemp -d)
git init "$work/src"
git -C "$work/src" fetch --depth=1 https://github.com/DataDog/datadog-agent.git c5aebd27aec2f3175bfa467ec20d1110291465c5
git -C "$work/src" checkout --detach FETCH_HEAD
python3 benchmarks/standalone.py forge dist/forge "$work"
downloads=$(mktemp -d /dev/shm/agent-downloads.XXXXXX)
python3 benchmarks/standalone.py bazel "$(command -v bazelisk)" "$work" --downloads "$downloads"
git -C "$work/src" diff --exit-code
python3 benchmarks/standalone_report.py "$work/results" "$work/report.html"
```

Omit `--downloads` to put the Bazel download caches on disk. The script disables remote caching, sets `--lockfile_mode=error`, caps the JVM heap at 6 GiB and uses four active processors. Run each tool once per fresh workspace. Reusing the same directories changes the cold case and overwrites measurements. The report template identifies the pinned versions in this experiment.
