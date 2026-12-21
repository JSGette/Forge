# Forge and Zabel v0.0.11

**There is no head-to-head Datadog Agent build time.** Forge built `//cmd/agent:agent` from its original BUILD files. [Zabel v0.0.11](https://github.com/hermeticbuild/zabel_releases/releases/tag/v0.0.11) failed while loading Starlark. The common benchmark below measures graph queries only. See the [offline report](zabel.html) and [input measurements](../benchmarks/data/zabel).

## Dependency query

All three tools ran `query 'deps(//p3750:n3765)'` on the same local filegroup projection of the Agent graph. The fixture has 3,766 rules, 23,323 edges and 3,751 packages. The [driver](../benchmarks/zabel/query.py) checked the sorted labels against the entire expected list after every run.

| Tool | Median wall time | Median CPU time | Median peak RSS |
| --- | ---: | ---: | ---: |
| Forge [276d794](https://github.com/JSGette/Forge/commit/276d7940b6b01b096ad5e773f68b773608d7873be31e8c3a3cafe83e0adafc6c) | 0.134 s | 0.133 s | 50.7 MiB |
| Zabel v0.0.11 | 1.613 s | 1.859 s | 48.8 MiB |
| Bazel 9.3.3, batch mode | 2.276 s | 7.231 s | 287.0 MiB |

[Raw samples](../benchmarks/data/zabel/query-runs.json) include one discarded warm-up per tool and five measured runs in rotating order. The Linux x86-64 host had four CPUs. Each run started a fresh process with warm repository and tool caches and a tmpfs workspace. The timer includes JVM startup for Bazel. Linux `wait4` provides CPU time and peak single-process RSS. Forge had the shortest elapsed time and used slightly more peak memory than Zabel. This test excludes compilation, the original project macros and persistent Bazel servers.

## Earlier graph traversal experiment

The test projects the [actual Forge action graph](../benchmarks/data/go-cache/actions.json) onto local filegroups. Each action becomes one rule, each dependency becomes an edge and every label receives a numeric ID. Neither compiler invocations nor the original Datadog macros run in this fixture. Forge builds the real Agent from upstream BUILD files independently of this projection.

| Nodes | Packages | Forge median | Zabel median | Forge peak RSS | Zabel peak RSS |
|---:|---:|---:|---:|---:|---:|
| 2 | 1 | 7.7 ms | 48.3 ms | 9.8 MiB | 26.6 MiB |
| 3,766 | 1 | 116.7 ms | **90.7 ms** | 28.8 MiB | 47.5 MiB |
| 3,766 | 3,751 | **181.9 ms** | 2,067.0 ms | 28.1 MiB | 48.7 MiB |

Both large fixtures have 23,323 edges. Forge completed the many-package query 11.4× faster by median wall time. Zabel was faster with one BUILD file. Package count, label length and loading order change together. Results depend on this layout.

Each program ran in a new process. [graphbench.py](../benchmarks/zabel/graphbench.py) excludes one warm-up, alternates the order over ten pairs and checks every returned label against the expected set. The timer includes writing the result to a regular file. Forge `inspect` emits JSON with attributes and edges (1,609,834 bytes on the large split graph). Zabel `query deps` returns labels (50,496 bytes) and uses a local Bzlmod registry. These are different workloads. [measure.c](../benchmarks/zabel/measure.c) uses a monotonic clock and Linux wait4 to exclude the Python driver from peak single-process RSS.

## Why the real target failed

1. With the repository settings and `--lockfile_mode=error`, Zabel reported [UnsupportedLockFileVersion](../benchmarks/data/zabel/matrix/yes-error-build.log) for lock format 28.
2. Ignoring project settings required `--experimental_isolated_extension_usages`. With lockfile mode off and a local registry mirror using verified archives, the build reached [tasks/build_tags.bzl](https://github.com/DataDog/datadog-agent/blob/c5aebd27aec2f3175bfa467ec20d1110291465c5/tasks/build_tags.bzl#L132). Both [build](../benchmarks/data/zabel/mirror-agent.log) and [query](../benchmarks/data/zabel/check.log) failed because `set.difference()` was unavailable.
3. In a separate diagnostic checkout we [replaced two calls](../benchmarks/data/zabel/experiment.patch) with set subtraction. The next error was [UnsupportedNativeFlag](../benchmarks/data/zabel/alternative.log). The experiment was reverted and the source tree checked with Git.

The [minimal example](../benchmarks/zabel/minimal/tags.bzl) reproduces the Starlark error without Agent or Forge. Time to failure is excluded.

## Reproduce on Linux x86-64

Run from the Forge checkout. These commands create a separate working directory and download the pinned release and public registry metadata. The [registry manifest](../benchmarks/zabel/registry.sha256) lists the 214 files needed by this query fixture. The full Agent dependency mirror is separate.

```bash
forge_root=$PWD
work=$(mktemp -d)
cp -R benchmarks/zabel/. "$work/"
cd "$work"
curl -fL https://github.com/hermeticbuild/zabel_releases/releases/download/v0.0.11/zabel-v0.0.11-linux-x86_64.tar.gz -o zabel.tar.gz
grep '  zabel.tar.gz$' zabel.sha256 | sha256sum -c -
tar -xzf zabel.tar.gz
sha256sum -c zabel.sha256
python3 registry.py
gcc -O2 -o measure measure.c
python3 graphbench.py --forge "$forge_root/forge" \
    --dump "$forge_root/benchmarks/data/go-cache/actions.json" --out times
python3 layouts.py
python3 graphbench.py --forge "$forge_root/forge" --layout graph --out graph-times
python3 graphbench.py --forge "$forge_root/forge" --layout compact --out compact-times
```

To repeat the three-way dependency query, use the same working directory after generating the fixture. Provide a Bazel 9.3.3 binary and a repository cache. The recorded command assumes Debian's Java trust store. The driver writes `query-runs.json`.

```bash
python3 query.py --forge "$forge_root/forge-host" --zabel ./zabel --registry ./registry \
    --bazel /path/to/bazel-9.3.3 --repository_cache /path/to/repository_cache
```

To exercise the expected failure, stay in the temporary directory and run the command below. The [recorded error](../benchmarks/data/zabel/minimal.log) mentions the missing `difference` method.

```bash
./zabel --ignore_all_rc_files query --lockfile_mode=off --cpu-workers=4 \
    --registry="file://$PWD/registry" //:top --workspace "$PWD/minimal"
```
