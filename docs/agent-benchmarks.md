# Datadog Agent measurements

For the latest comparison including toolchain provisioning, see [standalone Forge and Bazel from empty caches](standalone-benchmarks.md).

The three earlier experiments below target [DataDog/datadog-agent c5aebd27aec2](https://github.com/DataDog/datadog-agent/tree/c5aebd27aec2f3175bfa467ec20d1110291465c5) on Linux amd64 with Go 1.27.5, 4 CPUs and 16 GiB. They ran at different times with different versions of Forge. Compare results **within a series**. See the [benchmark guide](../benchmarks/README.md) to reproduce them.

## 1. Forge and Bazel 9.4.0

This comparison predates the snapshot and linker changes. Read the [interactive report](agent.html) for memory traces, disk sizes and individual runs. The [raw measurements](../benchmarks/data/agent) include per-process-tree samples.

| Scenario | Runs per tool | Forge time | Bazel time | Forge peak PSS | Bazel peak PSS |
|---|---:|---:|---:|---:|---:|
| Full build | 1 | 304.13 s | 480.34 s | 9.47 GiB | 11.68 GiB |
| No change | 5 | 1.71 s | 2.13 s | 0.19 GiB | 3.24 GiB |
| Version string edit | 3 | 14.96 s | 15.66 s | 3.54 GiB | 6.77 GiB |

Both produced Agent 7.88.0-localbuild. The edit ranges overlapped. A separate ten-run series without memory sampling gave median repeat times of 1.64 s for Forge and 1.55 s for Bazel. Comparing the series cannot isolate the cost of the observer because cache warmth also differed. Bazel retained a server. Forge launched a fresh local process per command. The sample interval varied from 40 to 200 ms. PSS apportions shared pages, and the monitor can miss brief peaks.

The full builds ran once each with prepared dependencies and tools. Forge ran first, then Bazel. Bazel used linux-sandbox, with some tool and standard library configurations rebuilt. Forge used local adapters and a prepared kit. During the Bazel build a 210 MiB unused tool archive moved to tmpfs to free disk space. Monitor CPU was recorded separately, but observer and I/O effects on elapsed time were retained. These figures do not isolate the scheduler or language implementation.

## 2. Go snapshots, package reuse and scheduling

The [cache report](go-cache.html) covers the next implementation. Ten unchanged runs moved from 1.646 s to 0.273 s median wall time. Five further paired cache hits reduced median maximum single-process RSS from 189.16 MiB to 38.42 MiB. A valid snapshot lets Forge check metadata and skip graph loading.

The first three edited builds took 14.08 s before and 16.41 s after the change. Alternating the order across four additional matched edits gave 16.86 s before and 14.80 s after. The number of actions fell from four to three because stable export data let the main package stay cached. Separate `--fast-link` edits took a median 9.01 s, including 7.54 s in the final action. These results exclude changing only the link mode for an already compiled edit.

Replaying a trace at fixed durations moved the predicted start of the most expensive compile from 60.72 s to 29.99 s. The modeled full-build time fell from 326.39 s to 322.50 s. That estimate assumes no changes in contention or cache hits. See [trace and timings](../benchmarks/data/go-cache).

## 3. Native linking and Go runtime tuning

The [link report](go-link.html) compares the incremental Forge release with the LLD version. Four fresh edits per mode were paired by source content, with balanced execution order. Each edited command ran three actions. The new configuration changed the native linker, Go concurrency and garbage collection target together.

| Metric, median | Previous | With LLD |
|---|---:|---:|
| Command with DWARF | 15.62 s | 12.98 s |
| Final action with DWARF | 13.69 s | 10.96 s |
| CPU with DWARF | 17.82 s | 18.26 s |
| Command with `--fast-link` | 11.47 s | 10.64 s |
| Final action with `--fast-link` | 9.64 s | 9.21 s |

All four normal builds and three of four fast builds completed sooner. The improvement without DWARF varied across runs. An earlier exploratory series overlapped Zabel diagnostics and showed less than 1% difference in that mode. The primary paired series excluded those diagnostics.

In a **separate** instrumented series of four edits with DWARF, median peak process-tree PSS rose from 3.53 to 4.15 GiB. The manager processes stayed near 186 MiB. Linux wait4 in the primary series measures the peak of one process, which differs from the sum of PSS across a tree. The [paired trials and memory samples](../benchmarks/data/go-link) keep these measurements separate.

A full validation build ran all 3,766 actions in 382.92 s, retaining scheduling history only. It overlapped archive checks and some Zabel diagnostics. Switching to `--fast-link` reran one action. Returning to a cached profile reused the result. CLI checks verified version markers, help output and ELF dependencies. Full daemon behavior and integrations remain untested.
