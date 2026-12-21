# Benchmark guide

Start in a checkout named `forge` after [setup](../README.md#build-bazel-from-source). The harnesses use Linux /proc, Python 3 and psutil (7.2.2 in the measurements). The test machine ran Debian 13 on an AMD EPYC 9V45 VM limited to 4 CPUs and 16 GiB. Use disposable checkouts of trusted projects. Several scripts temporarily change source files.

## Results by experiment

| Experiment | Read the report | Measurement files |
|---|---|---|
| Standalone Forge vs Bazel 9.4.0, Datadog Agent from empty caches | [Method and results](../docs/standalone-benchmarks.md) · [Interactive report](../docs/standalone.html) | [JSON and CSV](data/standalone) |
| Original Forge vs Bazel 9.3.3, Bazel and C++ targets | [Interactive report](../docs/benchmark.html) | [JSON and CSV](data/bazel) |
| Java recompilation | [Eligibility and results](../docs/incremental.md) | [Java runs](data/java) |
| Java packaging | [Entry checks](../docs/packaging.md) · [Interactive report](../docs/packaging.html) | [Package runs](data/packaging) |
| Rust host migration | [Graph equivalence](../docs/rust.md) | [Loader and build runs](data/rust) |
| Datadog Agent vs Bazel 9.4.0 | [Interactive report](../docs/agent.html) | [Traces](data/agent) |
| Go cache and scheduling | [Before and after](../docs/go-cache.html) | [Runs and replay graph](data/go-cache) |
| Go linking | [Paired trials](../docs/go-link.html) | [Trials and memory samples](data/go-link) |
| Forge, Zabel and Bazel | [Dependency query](../docs/zabel.md#dependency-query) · [Driver](zabel/query.py) | [Query samples](data/zabel/query-runs.json) |
| Zabel v0.0.11 | [Graph traversal](../docs/zabel.md) · [Reproduction](../docs/zabel.html) | [Measurements and failure logs](data/zabel) |

Open HTML files locally after cloning. Charts work offline. Read the [Agent results](../docs/agent-benchmarks.md) for the differences between series. Historical figures describe successive implementations. Repeating a test with current HEAD measures the current implementation. Older executables and their full build caches are outside Git. Machine-local prefixes in exported measurements have been normalized to `/example`.

## Rebuild interactive reports

```bash
python3 benchmarks/standalone_report.py benchmarks/data/standalone standalone.html
python3 benchmarks/report.py benchmarks/data/bazel > baseline.html
python3 benchmarks/report.py benchmarks/data/packaging > packaging.html
mkdir -p ../scratch/report
cp -R benchmarks/data/agent/results ../scratch/report/
python3 benchmarks/agent/report.py ../scratch/report
```

The last command checks the sample counts, version markers and PSS peaks and writes `summary.json` and `report.html` beside the copied results. Use a fresh directory when repeating. The other HTML reports are snapshots with their inputs in the table above.

## Bazel and the C++ control

Run `./benchmarks/run.sh`. It downloads the [official Bazel 9.3.3](https://releases.bazel.build/9.3.3/release/bazel-9.3.3-linux-x86_64) from the pinned checkout's .bazelversion and verifies the checksum. The source revision is `1d29529090d6bd00f701a6b752df43e5868f3a63`. Allow network access and about 10 GiB beyond the provisioned environment. The script prints a new `../scratch/comparison.*` directory and leaves the tools, results and isolated `tree` copy there. Pass this directory to [report.py](report.py) to visualize new measurements.

- `bazel-full` and `isolated-full` use empty action caches, prepared dependencies and the normal OS page cache. Bazel starts a new server after fetch. Full runs are sequential. Both builders allow three concurrent actions. Compiler thread limits differ.
- `*-warm-1..3` are consecutive unchanged invocations. Bazel keeps its server and workers. Forge checks its saved analysis and file index. `forge-graph-*` measures graph construction separately.
- `bazel-edit` and `forge-edit` append the same comment to Bazel.java, build with the previous cache and restore the file.
- `*-cc-*` measures `//src/tools/simple_catter:simple_catter`, one C++ source with no third-party BUILD dependencies. Bazel uses `--ignore_all_rc_files` to select the system compiler. Three edited builds append different comments. Both tools' outputs are checked on identical data.
- [measure.py](measure.py) records monotonic wall time, PSS and RSS samples in KiB and peaks in MiB. PSS apportions shared pages. The monitor deduplicates processes across the client tree and the detached Bazel server, including JVMs, compilers and workers. It excludes the monitor, kernel memory and unassigned OS cache. Sampling typically runs at 100 ms and at 20 ms for short C++ tests and Bazel repeats. Very short processes and peaks can be missed.

Dependencies, execution strategies, toolchains, flags, validation, packaging and version labels differ. An action can group multiple compilations in Forge. Neither action counts nor total runtime isolate the cost of a programming language.

### Java incremental builds and archive validation

Run `./benchmarks/incremental.sh` for Forge alone. The script creates an isolated checkout and cache under scratch. Three unchanged calls precede a comment edit without a persistent JVM. Four different comments exercise `--worker`. The first includes startup, and the next three supply the warm median. Memory includes the running JavaDelta process. The script restores the source, stops the worker and verifies by rereading files.

For a method edit the harness checks the printed marker and [check_package.py](check_package.py) invokes upstream PackageZipper on identical inputs. It compares all entries in the reference, patched ZIP and executable, and checks byte equality after equal segmentation. Rerun `python3 /path/to/forge/benchmarks/check_package.py` inside the results directory with its cache, graph.json, cold.log and body.log intact.

In the full comparison [body](body) changes `Bazel.main` three times per builder. Running the new program to check stderr and restoring the checkout are outside the timer. The report uses medians of the three builds. Each edit leaves a separate output in the cache.

### Comparing loaders

Run `./benchmarks/loader.sh /path/to/old/forge`. This historical comparison requires the old host's Python modules and Starlark interpreter in the shared tool directory. The script runs each host three times with `--graph --verify --dump` and compares JSON with sorted object keys. Timing includes process startup and JSON writing, excluding compiler execution.

## Datadog Agent and Bazel

For standalone Forge starting with empty caches, use the [current measurement procedure](../docs/standalone-benchmarks.md#reproduce).

### Earlier experiments with prepared tools

First follow the [Agent guide](../docs/datadog.md). Use a new benchmark directory directly beneath `../scratch` so the scripts can find the tools and the sibling Forge checkout. Install Bazelisk on PATH. The comparison needs ample additional space for Bazel repositories, outputs and both caches. The scripts use Linux cgroup v2 and the Debian CA trust store.

```bash
work=$(mktemp -d "$(realpath ../scratch)/agent-bench.XXXXXXXX")
mkdir -p "$work/perf" "$work/dist"
cp benchmarks/agent/{bz,*.py,template.html} "$work/perf/"
git clone --no-local ../datadog-agent "$work/perf/src"
git -C "$work/perf/src" checkout --detach c5aebd27aec2f3175bfa467ec20d1110291465c5
(
  cd "$work/perf"
  python3 measure.py forge cold warm1 warm2 warm3 warm4 warm5 edit1 edit2 edit3 restore
  python3 steady.py forge "$PWD/forge-out"
  ./bz fetch
  ./bz tools
  touch extra-series
  python3 timed.py
  git -C src diff --exit-code
  python3 report.py
)
```

The [Bazel launcher](agent/bz) disables the remote cache and configured downloader, pins lockfile mode and prepares external dependencies. [timed.py](agent/timed.py) includes the detached Bazel server and takes an idle sample. The `extra-series` marker enables the unsampled repeats before shutdown. [steady.py](agent/steady.py) excludes one warm-up. For the historical unsampled Forge series a separate populated cache was used. This example reuses the measured cache.

### Comparing Go linkers

Use two prepared Forge executables, the same dedicated Agent checkout, identical tools and one cache per version. Allow at least 12 GiB free beyond sources and tools for the two caches and edits. The archived comparison used the previous incremental release and the LLD release. To compare two current builds, put the LLD kit beside only one executable and use the same Forge executable. That tests the linker choice alone. Both variants of each executable must be warm before measurement.

```bash
before=/path/to/previous/forge
after="$PWD/forge"
for executable in "$before" "$after"; do
  cache=../new-cache
  if test "$executable" = "$before"; then cache=../old-cache; fi
  args=(build //cmd/agent:agent --src ../datadog-agent --tools ../scratch --cache "$cache" -j4)
  "$executable" "${args[@]}"
  "$executable" "${args[@]}" --fast-link
done
pair=(--before "$before" --after "$after" --before-cache ../old-cache \
  --after-cache ../new-cache --tools ../scratch --src ../datadog-agent)
python3 benchmarks/go-link.py "${pair[@]}" --results ../pairs
python3 benchmarks/go-memory.py "${pair[@]}" --results ../memory
```

Result directories must be new. The scripts temporarily edit the version command, alternate execution order, verify the built marker and restore the file. Do not edit that checkout concurrently. The linker experiment uses Python 3, readelf and Linux wait4. `runs.jsonl` records wall time, CPU, peak RSS of the largest process, actions and ELF metadata. `link_s` covers the whole final action, including checks and publication. The independent [memory test](go-memory.py) uses psutil and samples process-tree PSS every 100 ms.

### Replay the scheduler

```bash
python3 benchmarks/go-schedule.py benchmarks/data/go-cache/actions.json \
  benchmarks/data/go-cache/after/cold.log -j4
```

This uses a reduced graph and original durations. The [scheduler replay](go-schedule.py) models a full build with fixed durations and no cache hits. The [Zabel experiment](../docs/zabel.md) reuses the same graph as a test fixture. Forge builds the real Agent directly from its BUILD files.
