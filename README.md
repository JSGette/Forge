# Forge

Forge is an experimental local build system for Linux and macOS. The [Rust driver](host/src/main.rs) evaluates Starlark, resolves modules, constructs the action graph and runs compilers. The [scheduler](host/src/scheduler.rs) runs in the same process. Forge builds itself from [BUILD.bazel](BUILD.bazel) and [MODULE.bazel](MODULE.bazel) using the supported subset of [rules_rs](docs/self-hosting.md).

## Native platforms

Forge uses [hermetic-llvm 0.8.28](https://github.com/hermeticbuild/hermetic-llvm/releases/tag/v0.8.28) for Clang, LLD and LLVM archive tools on all four native platforms. See the [toolchain and SDK pins](docs/modules.md#hermetic-llvm). The Rust driver builds for its own platform. On Apple Silicon use the ARM64 slice of a Universal 2 executable to produce native ARM64 outputs.

| Host | Standalone Forge and `rules_rs` | Verification |
| --- | --- | --- |
| Linux x86-64 | Static ELF, Debian sysroot | Cold self-build and offline rebuild |
| Linux ARM64 | Static ELF, Debian ARM64 sysroot | ARM64 unit tests and C compile, link and execution under QEMU. Native self-build pending. |
| macOS 14+ Apple Silicon | Mach-O ARM64, Clang and Apple SDK | Cross-linked and checked the ad hoc signature. Native execution pending. |
| macOS 14+ Intel | Mach-O x86-64, Clang and Apple SDK | Cross-linked and checked library dependencies. Native execution pending. |

The Bazel and Datadog Agent profiles remain Linux x86-64 only. The verification results below refer to that platform unless indicated otherwise. The historical Bazel and Agent build results predate the LLVM migration. Both graphs were rechecked with the new toolchain selection.

## What works

| Target or feature | Verified behavior |
| --- | --- |
| [Forge itself](docs/self-hosting.md) | The static executable can rebuild itself from an empty directory with network access. The development launcher also builds both drivers and the Rust test binary. |
| [Rust targets](docs/self-hosting.md#rules_rs-compatibility) | Builds and runs Rust tests, compiles libraries and procedural macros, and runs Cargo build scripts. Tested with six original BUILD targets from rules_rs 0.2.7. |
| [Bazel upstream at 1d29529090d6](https://github.com/bazelbuild/bazel/tree/1d29529090d6bd00f701a6b752df43e5868f3a63) | Builds `//src:bazel` from BUILD files without an installed Bazel, Bazelisk, `aquery` export or `compile.sh`. The resulting Bazel passed batch and server smoke tests. |
| [Datadog Agent at c5aebd27aec2](https://github.com/DataDog/datadog-agent/tree/c5aebd27aec2f3175bfa467ec20d1110291465c5) | The [standalone binary](docs/datadog.md#standalone-forge) can fetch the checkout, provision the Linux toolchain through Bzlmod and run 3,766 actions without host programs, Bazel or Bazelisk. |
| Local builds | Target-driven package loading, dependency ordering, cycle detection, parallel execution, content-based reuse, corruption checks and atomic publication. |
| Incremental builds | Reuses unchanged Go packages and skips unchanged builds. Small Java edits can reuse class files and compressed ZIP blocks. Tests cover implementation edits and changes to exposed constants. |
| [Modules](docs/modules.md) | Resolves versions from registries and overrides. Offline checks matched all registry version pins in the two upstream lockfiles, 88 for Bazel and 70 for Agent. |
| [Telemetry](docs/telemetry.md) | Correlates OTLP traces and logs, a Chrome timeline and build events. Tests decode the binary BEP file and a local BES gRPC stream with upstream protobuf schemas. |
| Diagnostics | `inspect` emits reachable local targets. `--graph` lists actions. `--dump FILE` records the graph and action inputs. `--verify` repeats analysis and hashing. |

## What works with limitations

- **Bzlmod and toolchains.** Native projects support repository mappings, a subset of Starlark extensions and toolchain providers, and platform constraints. The Agent profile implements the extension tags needed for this target and checks registry pins by default. The Bazel bootstrap uses prepared dependencies and supports opt-in transitive checks with `--lockfile_mode=error`. [Scope and examples](docs/modules.md).
- **Telemetry.** Export happens when the command ends. The profile measures elapsed spans. BES sends the build tool stream with a subset of Bazel events.
- **Starlark and rules.** Forge implements the subset of macros, attributes, `select` branches, providers and `ctx.actions` signatures exercised by the supported profiles. Some unrelated rules only register names. External labels can be leaves in `inspect`. An unsupported configuration can produce an incorrect graph.
- **Bazel bootstrap.** The Java adapter groups libraries into a shared compilation and uses pinned dependencies. This reduces compiler launches and weakens strict dependency checks. ABI changes and unsupported edits fall back to full Java compilation. Incremental packaging requires a compatible ZIP32 layout.
- **Rust self-build.** The [rules_rs adapter](docs/self-hosting.md) supports Cargo workspaces and multiple hubs. The standalone executable provisions the native Rust distribution and the native LLVM tools with a Debian sysroot or Apple SDK. The development launcher uses host tools. Both use Cargo metadata for Cargo dependencies. Annotation support is partial. Cross builds and the full upstream extension suite are unsupported.
- **Go bootstrap.** The standalone Agent binary needs network access on the first build and Linux user, PID and mount namespaces. The development launcher uses host tools. Forge supports the pinned Linux amd64 configuration with Go 1.27.5. Keep both the tools directory and the cache to rebuild offline. The binary needs its adjacent `lib/` directory. The daemon and integrations have not been tested.
- **Linking.** The Agent profile defaults to hermetic-llvm's LLD. `--go-linker system` selects the sysroot linker for the final Go link. `--fast-link` drops Go DWARF data and limits debugging.
- **Reproducibility.** The measurements apply to the pinned commits and the tested toolchains. Separate environments have produced different native library bytes. Other upstream revisions need validation.

## What is unsupported

- General Bazel compatibility, arbitrary workspaces, arbitrary repository commands, Bazel lockfile updates, full extension replay, configuration transitions, aspects, visibility enforcement and execution groups.
- A general `bazel test` or `bazel query` replacement, building Bazel's entire test suite, or producing Datadog release packages and installing a service.
- Windows, cross-compilation with Forge, remote execution, shared remote caches, automatic cache eviction and per-action sandboxing.

**Use a trusted checkout and a private cache.** The standalone Linux driver isolates its toolchain and source tree. On macOS, build scripts have access to the host filesystem and network even with `--offline`. It can write to the specified cache, tools and report locations and access the network in online mode. Development builds use the host filesystem.

## Build Forge

Place the **standalone executable for your platform** in an empty writable directory, name it `forge` and give it execute permission. The first run needs network access. Linux must allow unprivileged user, PID and mount namespaces. Offline Linux runs also require network namespaces. On macOS the archive test requires Python 3. A self-build produces a single native executable, even when started from Universal 2.

```bash
./forge build //:forge -j4
./forge test //:forge-tests --offline
```

The build prints the directory containing the new `forge` executable. It uses the embedded source snapshot. Pass `--src /path/to/checkout` to build a different revision or another supported Rust project. Keep `.forge/tools` and `.forge/cache` for offline builds. [Bootstrap details and verification](docs/self-hosting.md).

### Bootstrap a development checkout

On Linux install Git, Bash, curl, tar, xz, a C/C++ toolchain, binutils, pkg-config, make and zlib development headers. For development on macOS install the Xcode Command Line Tools. Run these commands from a Forge checkout.

```bash
./setup.sh --forge
./forge build //:forge --offline
./forge test //:forge-tests --offline
./build-standalone.sh --offline
```

Setup provisions Rust 1.100.1 in the sibling `scratch/` directory. When no development Forge is installed, Cargo builds the initial seed. Set `FORGE_BOOTSTRAP` to an existing compatible Forge to skip that step. Forge schedules the actual [workspace targets](docs/self-hosting.md). Cargo metadata supplies the locked dependency graph. Run `./build-host.sh` after source edits to atomically replace `forge-host`. These steps require no Bazel installation.

## Build Bazel from source

The tested machine ran Debian 13 on x86-64 with AVX2, 4 CPUs and 16 GiB RAM. Allow at least 12 GiB free for setup and the Bazel build. Choose a dedicated parent directory without spaces or commas. Setup creates a sibling `scratch/` directory. Use the lowercase checkout name below for the benchmark scripts.

Install Bash, Git, curl, Python 3.11+, GCC and G++ with C++20 support, make, GNU coreutils, findutils, tar, gzip, xz, unzip, zip, patch, dpkg-deb, and the zlib and OpenSSL development headers.

```bash
git clone https://github.com/JSGette/Forge.git forge
cd forge
./setup.sh
./forge build //src:bazel --graph
result=$(./forge build //src:bazel --dump graph.json)
"$result/bazel" --version
./tests/smoke.sh "$result/bazel"
./tests/daemon.sh "$result/bazel"
```

[Setup](setup.sh) fetches the [pinned checkout](revision), verifies tool archives and builds Forge through its own Rust targets. Cargo uses crates.io and the [lockfile](host/Cargo.lock). After setup, Forge can build locally. The first invocation of the resulting Bazel may contact the module registry. Python is used by upstream generators, tests and measurements. The Starlark loader runs in Rust.

With no target, Forge builds `//src:bazel`. The result directory goes to stdout and progress goes to stderr. Use `--src` to override `../scratch/bazel`, `--cache` with a fresh directory for a full rebuild and `-j N` to limit parallel actions (default 3). Compilers may use additional threads.

The [upstream rule](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/BUILD#L323-L342) declares `bazel` as an output of `bazel-bin`. The JSON root is therefore `//src:bazel-bin`. The `targets` section records attribute dependencies and `actions` lists grouped actions, inputs and custom commands. Forge never needs this export as build input. See the [compact action graph](docs/graph.txt).

## Build Datadog Agent

Copy the single Linux x86-64 executable from `dist/forge` to an empty working directory. The first invocation downloads the pinned source tree, compilers, sysroot, Python, utilities and dependencies. Keep the resulting `.forge` directory for offline builds.

```bash
result=$(./forge build //cmd/agent:agent -j4)
"$result/agent" version
./forge build //cmd/agent:agent --offline -j4
```

See the [Agent guide](docs/datadog.md#standalone-forge) for kernel requirements and cache layout. To produce the standalone distribution from Forge source, run `./setup.sh --standalone` on a development machine. The repository's `./forge` shell script remains the development launcher. To use it with a local Agent checkout and host development packages, run the following from the Forge repository.

```bash
./setup.sh --agent
result=$(./forge build //cmd/agent:agent --src ../datadog-agent \
    --tools ../agent-tools --cache ../agent-cache -j4)
"$result/agent" version
"$result/agent" --help
```

## Inspect modules and trace a build

```bash
./forge mod graph --src ../datadog-agent > modules.json
./forge toolchains --src ../datadog-agent
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../agent-tools --cache ../agent-cache \
    --trace trace.json --profile profile.json --log-json logs.jsonl \
    --build_event_json_file events.jsonl
```

See [module resolution and toolchain selection](docs/modules.md) for registry caches, overrides and native rules. See [telemetry](docs/telemetry.md) for OTLP/HTTP, BES, trace context and output formats.

## Develop and test

```bash
./build-host.sh
./tests/engine.sh
./tests/frontend.sh
./tests/index.sh
./tests/incremental.sh
./tests/host.sh
./tests/self-host.sh
python3 tests/rules-rs.py
python3 tests/rules-rs-workspace.py
./tests/rust-host.sh
python3 tests/bzlmod.py
python3 tests/extensions.py
python3 tests/agent-resolution.py
python3 tests/telemetry.py
./tests/master.sh
```

The master test changes the JDK selection in a copy of `src/BUILD` and checks both the dependency edge and the packaged JVM. It uses the regular cache. Exercise the low-level scheduler separately with `./forge --plan example/Build --src example upper`. Plan mode accepts its own target names.

For small Java edits use `./forge build //src:bazel --worker`. The JVM starts on demand and exits after 120 idle seconds. Stop it early with `./forge --stop-worker` using the same cache. Without the flag the compiler exits after each command. `--verify` still reuses matching action results.

## Results and design

In the pre-migration measurements for [Datadog Agent on four CPUs](docs/standalone-benchmarks.md), preparation plus the first full build took 9 min 36 s with standalone Forge and 18 min 29 s with Bazel 9.4.0, summing measured phases. Bazel's compilation ran after a clean retry due to disk limits. Peak process PSS was 9.85 and 11.61 GiB respectively. The median time after a small version edit was similar at 13.94 and 14.26 s.

- [Benchmark guide and datasets](benchmarks/README.md) · [Standalone Forge vs Bazel on Agent](docs/standalone-benchmarks.md) · [Earlier Agent experiments](docs/agent-benchmarks.md) · [Forge vs Zabel](docs/zabel.md)
- [Architecture and design decisions](docs/architecture.md) · [Rust migration](docs/rust.md) · [Initial verification](docs/verification.md)
- [Java recompilation](docs/incremental.md) · [Incremental packaging](docs/packaging.md) · [Go and cgo implementation](docs/datadog.md)
