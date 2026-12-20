# Forge and Zabel v0.0.11

**There is no head-to-head Datadog Agent build time.** Forge built `//cmd/agent:agent` from its original BUILD files. [Zabel v0.0.11](https://github.com/hermeticbuild/zabel_releases/releases/tag/v0.0.11) failed while loading Starlark. The common benchmark below measures graph queries only. See the [offline report](zabel.html) and [input measurements](../benchmarks/data/zabel).

## Graph traversal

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

To exercise the expected failure, stay in the temporary directory and run the command below. The [recorded error](../benchmarks/data/zabel/minimal.log) mentions the missing `difference` method.

```bash
./zabel --ignore_all_rc_files query --lockfile_mode=off --cpu-workers=4 \
    --registry="file://$PWD/registry" //:top --workspace "$PWD/minimal"
```
