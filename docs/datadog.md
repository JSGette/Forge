# Building Datadog Agent with Forge

The supported profile targets [DataDog/datadog-agent c5aebd27aec2](https://github.com/DataDog/datadog-agent/tree/c5aebd27aec2f3175bfa467ec20d1110291465c5) on Linux amd64. Rust loads local Starlark rules and external Gazelle BUILD files. Rattle checks cycles, groups inputs and schedules work. Forge runs package compilers and generators. The build needs no existing Agent, compiled project libraries, exported aquery data or handwritten action graph.

## Prepare a source checkout

Start in the Forge checkout after [setup](../README.md#build-bazel-from-source). The tested environment used Debian 13, 4 CPUs and 16 GiB RAM. Install gcc, g++, binutils, glibc development headers and static libraries, `/usr/bin/python3` with the system python3-yaml package, zstd, tar and Git. Use paths without spaces. Allow another 8 GiB for sources, tools, cache and temporary files when using a prepared kit. Provisioning from scratch through Bazelisk also needs space for its output base and downloads.

```bash
git init ../datadog-agent
git -C ../datadog-agent fetch --depth=1 https://github.com/DataDog/datadog-agent.git c5aebd27aec2f3175bfa467ec20d1110291465c5
git -C ../datadog-agent checkout --detach FETCH_HEAD
./prepare-go.sh ../datadog-agent ../scratch
./install-lld.sh
```

[prepare-go.sh](../prepare-go.sh) needs network access and Bazelisk using the version in the project's .bazelversion. It runs Bazel with `--nobuild` to fetch external repositories and separately builds four tool and library targets. It never imports Bazel's action graph. Keep the Bazel output base since `go-tools` includes links into `external`. To reuse an already provisioned output base, supply its path as the third argument. The destination must have no existing `go-tools` directory.

The kit includes Go SDK 1.27.5, the standard library, rules_go builder and pack, Protobuf and LLVM BPF tools, libpython, libseccomp, headers, source files and Gazelle BUILD files for the required modules. It excludes compiled Agent and third-party Go packages. Resolve modules again when versions or dependencies change. Recheck flags, platform and macros before changing the source revision.

### Using previously exported archives

If you already have the experimental binary and tool archives, the Linux x86-64 bundle includes the LLD kit. These large archives are distributed separately from the Git source tree. Run the following in a fresh parent directory, using the same pinned Agent checkout as above. Skip the provisioning scripts in this case.

```bash
tar --zstd -xf forge-datadog-lld-linux-amd64.tar.zst
mkdir -p scratch
tar --zstd -xf forge-datadog-tools-linux-amd64.tar.zst -C scratch
cd forge
```

## Build and validate

Run from the Forge checkout. After provisioning, the build itself runs locally without Bazel or network access.

```bash
result=$(./forge build //cmd/agent:agent --src ../datadog-agent \
    --tools ../scratch --cache ../agent-cache -j4 --dump agent-actions.json)
"$result/agent" version
"$result/agent" --help
```

Keep the adjacent `lib/` directory with `agent`. ELF RUNPATH resolves these libraries at `$ORIGIN/lib`. The target does not install configuration, services, a complete Python runtime or Datadog integration packages. CLI validation covers neither daemon operation nor integrations.

## Repeated builds

Use the same cache directory between builds. Forge saves the graph, observations of inputs and outputs, and action timings. An unchanged build checks files, directories, symlinks, digest markers and previously absent paths. A `Go: snapshot hit` skips Starlark loading and Rattle traversal. Changes to BUILD files, modules, glob membership or tools may trigger analysis. After an ordinary source edit `Go: analysis hit` indicates reuse of the saved graph.

This assumes trusted local storage with reliable inode numbers and ctime. `--verify` repeats analysis and content hashing while retaining valid action results. `--graph` and `--dump` request fresh analysis.

Ordinary compilation edges use the compiler's `pkg.x` export data. Changes to exported constants and inlining data appear in this file. The linker consumes the full `pkg.a` archives. Generators and embedded files depend on the complete producer result.

## Linker and debug options

Go produces an object file and GCC invokes the native linker. This preserves cgo support for dependencies such as SQLite. The finished Agent can run without `forge/llvm`.

| Option | Behavior |
|---|---|
| `--go-linker auto` | Default. Use the local driver if `llvm/bin/ld.lld` exists. Otherwise use GCC's system linker. An incomplete local kit causes an error. |
| `--go-linker lld` | Require Forge's local LLD 23.1.5 and LLVM library. |
| `--go-linker system` | Use GCC's default linker even if the local kit is installed. |
| `--fast-link` | Independently pass `-w` to Go to drop DWARF. Keep the symbol table. Debuggers such as Delve lose information. |

```bash
build=(./forge build //cmd/agent:agent --src ../datadog-agent --tools ../scratch --cache ../agent-cache -j4)
"${build[@]}" --go-linker lld
"${build[@]}" --fast-link
"${build[@]}" --go-linker system
```

The default profile retains Go debug data. The linker choice, tool digests, debug mode and thread limit affect the final action and snapshot lookup. Switching these options in one Forge version can reuse compiled packages. Updating Forge itself changes cache keys and can rebuild all packages.

Link concurrency is capped at the smaller of `-j` and four. Only the final action uses `GOGC=250`. Go's soft memory limit remains 8 GiB. Less frequent collection can raise peak memory. This limit excludes child processes and memory mappings. Changing the native linker may alter size, section layout and executable checksums.

[install-lld.sh](../install-lld.sh) stages the driver, library and license notices from the pinned Rust 1.100.1 distribution after setup and checks the executable. Running without the kit only requires the standard GCC and binutils linker tools.

## Scheduling

Rattle indexes names and prioritizes ready actions by the estimated cost of the longest remaining path to the target. Ties use arrival order, which also applies without history. The Rust host records successful Go action durations in milliseconds. The first estimate is the measured time. Subsequent estimates weight the latest observation by one quarter. Priorities do not enter action keys. CPU contention and cache hits affect prediction quality.

```bash
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../scratch \
    --cache ../new-agent-cache -j4 --dump actions.json 2>cold.log
python3 benchmarks/go-schedule.py actions.json cold.log -j4
```

Use an empty cache to capture the trace. The replay exercises the actual Rattle scheduler at fixed action durations and assumes all actions run. Measure wall time in separate builds to evaluate a scheduling change.

## Graph and integration checks

```bash
./forge inspect //cmd/agent:agent --src ../datadog-agent > local-targets.json
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../scratch --graph > actions.txt
python3 tests/datadog.py ../datadog-agent
./tests/go-adapters.sh "$(realpath ../scratch)"
python3 tests/datadog-build.py ../datadog-agent ../scratch ../agent-cache
```

The build test checks every action against the trace, profile, logs and build events. It repeats these checks on snapshot reuse. To require [registry verification](modules.md) during the same test, append `--offline --lockfile_mode=error` to the last command after populating the registry cache.

`inspect` emits the local graph before external package resolution. `build --graph` emits the resolved action order and `--dump` exports diagnostic parameters. The 3,766 actions cover 3,750 Go package compilations, six Python tool runs, two zstd compressions, one Protobuf generation, one CO-RE build, one C binary, two file copies, two shared libraries and one final link. An action can spawn multiple processes.

The rules_go builder selects sources by platform and gotags. Each package produces `pkg.x` for consumers, `pkg.a` for linking and an import list. Macros and release.json supply `x_defs`. The local profile uses `/opt/datadog-agent`, the version from AgentVersion and `Commit=dev`. Forge validates inputs before publishing outputs.

## Scope

This is a single-target profile. Forge can perform [transitive Bzlmod selection](modules.md) and bind the LLVM BPF toolchain. It still uses prepared Gazelle repositories and a prepared Go SDK. Full configuration transitions, providers, packaging and rules_go test rules remain unsupported. Some eBPF and packaging macros are recognized by signature. The compilation and generation adapters implement the attribute forms used at the pinned revision. Host headers and libraries assume GNU/Linux. Use trusted inputs and a private cache.

See [paired benchmark instructions](../benchmarks/README.md#comparing-go-linkers) and [Agent measurements](agent-benchmarks.md).
