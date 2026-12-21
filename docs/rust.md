# Moving the Forge host to Rust

The migration test built `//src:bazel` from the original BUILD files at [Bazel master 1d29529090d6](https://github.com/bazelbuild/bazel/tree/1d29529090d6bd00f701a6b752df43e5868f3a63) on Linux x86-64 with 4 CPUs and 16 GiB. The old graph served only as a comparison after analysis.

See [self-hosting](self-hosting.md) for the current Rust-only implementation. The measurements below describe the earlier host migration.

## Rust components

- [bzlmod](../host/src/bzlmod/mod.rs) evaluates module files and resolves registry dependencies, overrides, repository mappings and simple extensions. [toolchains.rs](../host/src/toolchains.rs) selects compatible registrations and adapter executables.
- [telemetry](../host/src/telemetry/mod.rs) records invocation, phase and action spans and exports correlated logs, profiles, OTLP and build events.

- [loader.rs](../host/src/loader.rs) loads packages and frozen modules through starlark-rust 0.14.3. [prelude.star](../host/src/prelude.star) defines the supported `native`, `attr`, `rule`, `select` and `ctx.actions` interfaces for macros and local rules.
- [analysis.rs](../host/src/analysis.rs) groups dependencies in memory, constructs actions and calls .bzl implementations to record commands.
- [main.rs](../host/src/main.rs) serves the CLI and drives the [Rust scheduler](../host/src/scheduler.rs). [state.rs](../host/src/state.rs) manages analysis snapshots, hashes and metadata publication. [history.rs](../host/src/adapters/bazel/history.rs) selects verified Java and ZIP baselines.
- [execute.rs](../host/src/execute.rs) runs generic actions. The [Bazel adapter](../host/src/adapters/bazel) handles native compilation, Java and packaging for the Bazel source tree. The [Datadog adapter](../host/src/adapters/datadog) handles the Agent SDK, Go actions and snapshots. [archives.rs](../host/src/adapters/bazel/archives.rs) updates JAR and ZIP files with compression boundaries selected in Rust.

The old Python host has been removed. `./forge` launches `forge-host`. JavaDelta remains a Java helper for javac. Python runs some upstream Bazel commands, independent archive checks and benchmarks. Host dependencies are pinned in [Cargo.lock](../host/Cargo.lock). Run `./build-host.sh` to recompile after setup.

## Measurements

| Fresh analysis | Median time | Median peak PSS |
|---|---:|---:|
| Previous Python host | 2.986 s | 38.73 MiB |
| Rust host | 0.304 s | 44.92 MiB |

The [loader benchmark](../benchmarks/loader.sh) ran each host three times with `--graph --verify --dump` and identical sources, Rattle engine and tools. Fresh analysis including JSON export ran 9.8× faster. Observed peak PSS increased by 6.19 MiB. Sorting JSON object keys produced identical graphs, including array order, 287 packages, 13 modules, 6,234 targets and 42 fully specified actions.

| Rust build | Time | Peak PSS |
|---|---:|---:|
| Full build, all 42 actions executed | 133.95 s | 3,139.85 MiB |
| Unchanged, all 42 results cached | 0.232 s | 42.47 MiB |
| Comment in Bazel.java | 1.755 s | 287.88 MiB |
| Method body edit in Bazel.java | 3.975 s | 287.22 MiB |

The unchanged row shows medians of three runs with a warm index. Other rows are single measurements with no persistent javac. Process-tree PSS was sampled every 10 ms for analysis and repeats, 20 ms for the comment, 50 ms for the method edit and 100 ms for the full build. The full build had prepared dependencies and a warm OS cache but no reusable action keys. The [previous series](packaging.md) took 127.61 s for a full build. The analysis speedup did not translate into a faster full build in these individual runs.

## Validation

- Batch and server modes passed. The clean `bazel` was 108,267,940 bytes with SHA-256 `b9e05cb57f0283a5cd12e8190facab2f8ecaec983e6666be669b56447d068b07`.
- In a disposable checkout, a line added to main appeared when invoking version. One source was recompiled and one of 454 blocks was updated. Restoring the file left the checkout clean.
- [Comparison with PackageZipper](../benchmarks/check_package.py) verified names, order and data for all 358 entries, including A-server.jar and the installation key. Identical segmentation produced byte-identical full and incremental archives. Outer compression differs from upstream PackageZipper.
- [Changing src/BUILD](../tests/master.sh) selected a build without an embedded JDK and reduced the action count from 42 to 40. [Rust host tests](../tests/rust-host.sh) cover nested loads, import cycles, glob in macros and numeric `linkshared`.
- The prototype still requires pinned Linux x86-64 dependencies, trusted inputs and a private cache. Full Bzlmod and process isolation remain unsupported.
