# Forge

Forge is an **alpha-stage local build system written in Rust**. It reads Bazel BUILD and MODULE files, evaluates Starlark and runs the resulting actions locally. Selected shell actions can also run on a remote worker. On Linux x86-64, a single standalone executable can [rebuild Forge](#build-forge) from its embedded sources with network access. No preinstalled Bazel, Bazelisk, Rust or C compiler is required for that workflow.

[Build Forge](#build-forge) · [Native platforms](#native-platforms) · [Commands and execution](docs/execution.md) · [Credential helpers](docs/credentials.md) · [Limitations](#what-works-with-limitations) · [Unsupported features](#what-is-unsupported) · [Results and design](#results-and-design)

## Build status

**Forge completed a cold Linux x86-64 self-build with hermetic-llvm and the reduced sysroot.** The current Bazel and Datadog Agent checks cover analysis of their original BUILD files. The end-to-end results for those two projects predate the [compiler migration](https://github.com/JSGette/Forge/commit/32eb958e6bc0e4a19d212b1e942c3fa6cadfdb5892a91b95e939aab5dc1af951).

| Target on Linux x86-64 | Actions | Verified with hermetic-llvm | Earlier end-to-end results |
| --- | ---: | --- | --- |
| [Forge `//:forge`](docs/self-hosting.md) | 255 | Cold self-build with 279 pinned crates. A forced offline recompile produced a byte-identical executable. | Self-hosting through `rules_rs` |
| [Bazel `//src:bazel`](https://github.com/bazelbuild/bazel/tree/1d29529090d6bd00f701a6b752df43e5868f3a63) | 42 | Graph verified at `1d29529090d6` | Built without an installed Bazel, Bazelisk, an `aquery` export or `compile.sh`. Passed batch and server smoke tests. |
| [Datadog Agent `//cmd/agent:agent`](https://github.com/DataDog/datadog-agent/tree/c5aebd27aec2f3175bfa467ec20d1110291465c5) | 3,766 | Graph verified at `c5aebd27aec2` with prepared Go tools | Standalone Forge fetched the source, provisioned the toolchains and built the Agent without host development tools, Bazel or Bazelisk. |

Counts refer to Forge actions. The Java adapter groups many Bazel targets into a single compilation, so action counts cannot be compared directly across build systems.

## Native platforms

The [bootstrap module](host/src/bzlmod/linux/MODULE.bazel) registers [hermetic-llvm 0.8.28](https://github.com/hermeticbuild/hermetic-llvm/releases/tag/v0.8.28) on all four hosts. Forge selects Clang, LLD and LLVM archive tools **23.1.8** by OS and CPU. The standalone driver downloads and verifies the [pinned archives](host/src/bzlmod/llvm.lock.json) and Rust 1.100.1. The Bazel and Agent profiles currently target **Linux x86-64 only**.

| Host | Standalone executable | Verification |
| --- | --- | --- |
| Linux x86-64 | Static ELF | Native self-build, offline rebuild and Rust tests passed. |
| Linux ARM64 | Static ELF | Eight tests passed under QEMU. ARM64 Clang and LLD compiled and linked a C program that ran under QEMU. Native self-build pending. |
| macOS 14+ Apple Silicon | Mach-O ARM64 | Cross-linked on Linux. Checked library dependencies and the ad hoc signature. Native execution pending. |
| macOS 14+ Intel | Mach-O x86-64 | Cross-linked on Linux. Checked library dependencies. Native execution pending. |

Standalone Linux Rust builds download nine pinned Debian packages for the shell, headers, glibc, startup objects, GCC runtime support, zlib and CA certificates. The Agent uses a separate, larger sysroot. On macOS, Forge downloads the Apple SDK and extracts it with the pinned `pkgutil`. The prebuilt tools require macOS 14 or newer. The output deployment target is macOS 13. A Universal 2 executable contains both Mac architectures. A self-build produces only the active architecture. [Toolchain details](docs/modules.md#hermetic-llvm)

## What works

Use [`--adapters=none`](docs/execution.md#project-adapters) with the development driver to build ordinary BUILD targets without either project adapter. The [core examples](docs/execution.md#building-with-the-core) cover multi-output genrules, configuration settings, Starlark actions and test suites.

| Area | Verified behavior |
| --- | --- |
| [Build engine](docs/architecture.md) | Loads reachable packages, detects cycles and schedules independent actions in parallel. The [scheduler](host/src/scheduler.rs) can prioritize the critical path using previous action timings. |
| Local cache | Reuses results by content, checks for corruption and publishes outputs atomically. Incremental tests cover Go package reuse, Java recompilation and ZIP updates. |
| [Rust and `rules_rs` 0.2.7](docs/self-hosting.md#rules_rs-compatibility) | Supports `rust_binary`, `rust_library`, `rust_proc_macro`, `rust_static_library`, `rust_shared_library`, `rust_test` and `cargo_build_script`. Six unmodified upstream BUILD targets passed. |
| [Bzlmod](docs/modules.md) | Reads `MODULE.bazel` and `include()`, resolves versions and repository mappings, checks registry pins and reuses downloaded dependencies offline. Earlier checks matched 88 registry pins for Bazel and 70 for Agent. |
| [Toolchains](docs/modules.md#toolchain-binding) | Reads `register_toolchains` and `register_execution_platforms` and matches platform constraints. An [offline integration test](tests/hermetic-llvm.py) compiled C, archived it with LLVM, linked C++ with LLD and ran the result. |
| [Telemetry](docs/telemetry.md) | A shared OpenTelemetry trace ID ties together phase and action spans, logs, the Chrome timeline and build events. Selected flags enrich the root span. Tests cover OTLP, JSON and binary BEP output and a local BES gRPC stream. |
| [Credential helpers](docs/credentials.md) | Bazel-style `get` helpers authenticate Forge downloads, HTTP and gRPC caches, remote execution and BES. Host selection, expiry, timeouts, redirects and HTTP 401 refresh have integration tests. |
| CLI and diagnostics | `build`, `inspect`, `mod graph`, `mod resolve` and `toolchains` cover the supported workflows. `--graph` lists actions, `--dump FILE` records inputs and `--verify` repeats analysis and hashing. |

## What works with limitations

| Area | Current boundary |
| --- | --- |
| [Commands](docs/execution.md) | `build` and `test` expand recursive patterns and exclusions. `query` supports set operations, paths and reverse dependencies. Analyzed action queries require one root. `run` and `test` prepare shell runfiles. Tests support suites, filters, sharding, timeouts, retries and a local result cache. [Workspace rc files](docs/execution.md#workspace-options) can define named configurations. |
| [Remote services](docs/execution.md#remote-action-cache) | HTTP(S) and gRPC(S) caches support single-file results up to 128 MiB using Forge keys. Authenticated gRPC cache tests passed with bazel-remote 2.6.4, including ByteStream transfers. Remote execution supports graphs of single-output native genrules. |
| Starlark | Local `load()`, macros and `glob()` work. The [generic planner](docs/execution.md#starlark-rules-and-output-groups) supports multiple outputs, named output groups, template expansion, custom providers and Starlark test rules. Rules can change the target platform for toolchain selection. Support for `select()`, configuration settings, custom rules, providers, `depset`, runfiles and `ctx.actions` is partial. Some rules only register names. External labels may be leaves in `inspect`. Unsupported configurations can produce incorrect graphs. |
| Bzlmod | Overrides, module extensions, repository rules, lockfile reading and toolchain providers cover selected use cases. `mod show_repo` can report only repositories known to the resolver. A successful `mod graph` does not guarantee a buildable project. |
| Rust | Cargo metadata supplies the locked, native dependency graph. Workspaces, multiple hubs, path dependencies and some annotations work. Host and target features are not fully separated. Bindgen, PyO3 and Miri integrations are missing. `forge test` runs supported Rust test targets. |
| [Bazel](#build-bazel-from-source) | Uses prepared dependencies and grouped Java compilation with weaker strict dependency checks. Some edits require a full recompile. Incremental packaging requires a compatible ZIP32 layout. The persistent worker is specific to Java. |
| [Datadog Agent](docs/datadog.md) | Targets the pinned Go 1.27.5 configuration. The profile handles the required Go, Gazelle, cgo, C/C++, Protobuf, gRPC, Python and eBPF actions. The eBPF compiler has its own pin. Keep the adjacent `lib/` directory. Daemon operation and integrations remain untested. |
| Linking | The Agent defaults to LLD. `--go-linker system` selects the sysroot linker for the final Go link. `--fast-link` drops Go DWARF data and limits debugging. |
| Observability | JSON Lines logs stream during execution. Action spans record subprocess CPU time, peak RSS and block I/O. OTLP and BES export at command completion. BES covers selected events. Stack sampling and heap profiling are missing. |
| Reproducibility | Identical self-build outputs were verified on one Linux x86-64 setup. Native library bytes have differed across environments. Other revisions and hosts need independent validation. |

### Isolation and trust

**Use trusted sources, helpers and a private cache.** Standalone Linux builds isolate the bootstrap filesystem. Standalone Linux Rust actions and tests also run in separate filesystem and network namespaces by default. Use `--sandbox` to opt in on development builds, the Agent profile or macOS. The macOS Seatbelt implementation still needs native validation. See [local isolation](docs/execution.md#local-isolation) for the exposed paths and restrictions.

## What is unsupported

- **General Bazel compatibility** including arbitrary workspaces and rulesets, full extension replay, Bazel lockfile updates, arbitrary transitions, aspect actions, automatic execution groups and visibility enforcement.
- **Complete Bazel command semantics** including full configuration graphs, remote test results, runfiles manifests and system or user rc files.
- **Distributed build features** including resumable ByteStream transfers, Remote Asset API and general language execution on remote workers. Local cache eviction is manual.
- **Other targets** including Windows, cross-compilation through Forge, Android, iOS, Swift, Objective-C, Kotlin and JavaScript/TypeScript rulesets.
- **Release workflows** including the complete Bazel test suite, Datadog release packaging and service installation.

## Build Forge

Place the **standalone executable for your platform** in an empty writable directory, name it `forge` and give it execute permission. The first run needs network access. Default Linux self-builds require unprivileged user, PID, mount and network namespaces, including nested namespaces for individual actions. A self-build produces a single native executable, even when started from Universal 2.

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

With no target, the development launcher builds `//src:bazel`. The result directory goes to stdout and progress goes to stderr. Use `--src` to override `../scratch/bazel`, `--cache` with a fresh directory for a full rebuild and `-j N` to limit parallel actions (default 3). Compilers may use additional threads.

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

Use a [Bazel credential helper](docs/credentials.md) for private downloads or services. Repeat the flag for multiple hosts. The example uses a [gRPC cache](docs/execution.md#grpc-cache) with local execution and a trusted helper in the project.

```bash
./forge build //:output --src /path/to/project \
    --remote_cache=grpcs://cache.example.org:443 --remote_instance_name=team \
    --credential_helper='cache.example.org=%workspace%/tools/get-credentials'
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
python3 tests/hermetic-llvm.py
python3 tests/rules-rs.py
python3 tests/rules-rs-workspace.py
./tests/rust-host.sh
python3 tests/bzlmod.py
python3 tests/extensions.py
python3 tests/repository.py
python3 tests/providers.py
python3 tests/exec-groups.py
python3 tests/transitions.py
python3 tests/commands.py
python3 tests/sandbox.py
python3 tests/credentials.py
python3 tests/agent-resolution.py
python3 tests/telemetry.py
./tests/master.sh
```

The master test changes the JDK selection in a copy of `src/BUILD` and checks both the dependency edge and the packaged JVM. It uses the regular cache. Exercise the low-level scheduler separately with `./forge --plan example/Build --src example upper`. Plan mode accepts its own target names.

For small Java edits use `./forge build //src:bazel --worker`. The JVM starts on demand and exits after 120 idle seconds. Stop it early with `./forge --stop-worker` using the same cache. Without the flag the compiler exits after each command. `--verify` still reuses matching action results.

## Next verification and development priorities

1. Reduce the remaining Linux sysroot dependencies and narrow the paths visible to isolated actions.
2. Expand extension replay, configured targets, provider and toolchain semantics. Replace more project-specific actions with upstream Starlark implementations.
3. Extend queries, test execution, remote artifact transfer and execution beyond genrules. Stream BES and OTLP during the build.

## Results and design

A [three-way query benchmark](docs/zabel.md#dependency-query) checks identical output labels on a projection of the Agent dependency graph. It measures fresh-process graph queries. The full compilation benchmarks predate the current Rust and LLVM changes.

In the earlier measurements for [Datadog Agent on four CPUs](docs/standalone-benchmarks.md), preparation plus the first full build took 9 min 36 s with standalone Forge and 18 min 29 s with Bazel 9.4.0, summing measured phases. Bazel's compilation ran after a clean retry due to disk limits. Peak process PSS was 9.85 and 11.61 GiB respectively. The median time after a small version edit was similar at 13.94 and 14.26 s.

- [Benchmark guide and datasets](benchmarks/README.md) · [Standalone Forge vs Bazel on Agent](docs/standalone-benchmarks.md) · [Earlier Agent experiments](docs/agent-benchmarks.md) · [Forge vs Zabel](docs/zabel.md)
- [Architecture and design decisions](docs/architecture.md) · [Rust migration](docs/rust.md) · [Initial verification](docs/verification.md)
- [Java recompilation](docs/incremental.md) · [Incremental packaging](docs/packaging.md) · [Go and cgo implementation](docs/datadog.md)
