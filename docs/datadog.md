# Building Datadog Agent with Forge

The supported profile targets [DataDog/datadog-agent c5aebd27aec2](https://github.com/DataDog/datadog-agent/tree/c5aebd27aec2f3175bfa467ec20d1110291465c5) on Linux amd64. Rust loads local Starlark rules and external Gazelle BUILD files. The Rust scheduler checks cycles, groups inputs and schedules work. Forge runs package compilers and generators. The build needs no existing Agent, compiled project libraries, exported aquery data or handwritten action graph.

## Standalone Forge

The Linux x86-64 distribution is one statically linked executable. Copy `dist/forge` to an empty working directory on an executable filesystem. It fetches the pinned Agent sources when `--src` is absent. The command prints the host path of the result directory to stdout. Keep `lib/` beside `agent` when copying the output.

```bash
result=$(./forge build //cmd/agent:agent -j4 --dump graph.json --trace trace.json)
"$result/agent" version
"$result/agent" --help
./forge build //cmd/agent:agent -j4 --offline
```

The first invocation needs HTTPS and DNS. A direct connection uses embedded TLS trust roots for bootstrap and the pinned CA package inside the build. Managed networks can provide HTTP(S) proxy variables, `NO_PROXY`, a PEM bundle in `SSL_CERT_FILE` and a custom `GOPROXY`. Forge does not require a host shell, C library, package manager or preinstalled compiler. The resulting Agent is dynamically linked and needs a compatible runtime to execute.

Use a Linux kernel with unprivileged user, mount and PID namespaces, procfs, tmpfs and bind mounts enabled. Offline mode also creates an isolated network namespace. A container security profile can deny these operations. Forge reports the error and stops. It never silently switches to the host toolchain. Allow 16 GiB RAM and at least 12 GiB free disk space. Prefer local disk for the cache because RAM-backed files count against memory limits.

The private directories default to `.forge/cache` and `.forge/tools`. To separate provisioning from compilation, run `./forge mod resolve //cmd/agent:agent > modules.json` before the offline build. For source edits, pass the same `--src /absolute/path/to/datadog-agent` to both commands. Generated sources and tools stay outside the source tree. The [bootstrap module](modules.md#standalone-linux-toolchain) and the project module graph both contribute to build identity. Use fresh private directories if the extracted files have been modified.

### Producing and testing the distribution

Run these commands in the Forge repository on a development host with the build prerequisites below, including static libc and zlib. The packaging script checks for a static executable. The integration test additionally requires Python and Bubblewrap to start Forge in an empty filesystem with no host programs or libraries.

```bash
./setup.sh --standalone
python3 tests/standalone.py dist/forge ../empty-test
```

The standalone distribution targets the pinned Agent configuration. The Bazel bootstrap, prepared Go kits and development plans use the repository launcher.

## Development build with a source checkout

Use a trusted checkout and private build directories on Linux x86-64. The tested host used Debian 13 with AVX2, 4 CPUs and 16 GiB RAM. Allow 10 GiB of working space for tools, downloads, actions and temporary files in addition to the source trees and Forge setup. Choose paths without spaces or commas. Install Bash, Git, curl, GNU coreutils, findutils, make, GCC, G++, binutils, glibc development headers and static libraries, Linux headers, zlib and libffi development files, pkg-config, /usr/bin/python3 with python3-yaml, zstd, tar, gzip, xz, unzip, zip and patch.

Start in the Forge checkout. The Agent setup builds Forge through its own Rust target in isolation from the Bazel bootstrap. The first build needs network access to the module registry, upstream archives and the Go module proxy. It requires no Bazel installation, Bazelisk, Bazel output base, system Go SDK, Gazelle or protoc.

```bash
./setup.sh --agent
git init ../datadog-agent
git -C ../datadog-agent fetch --depth=1 https://github.com/DataDog/datadog-agent.git c5aebd27aec2f3175bfa467ec20d1110291465c5
git -C ../datadog-agent checkout --detach FETCH_HEAD
result=$(./forge build //cmd/agent:agent --src ../datadog-agent \
    --tools ../agent-tools --cache ../agent-cache -j4 --go-linker=system --dump agent-actions.json)
"$result/agent" version
"$result/agent" --help
```

Keep the adjacent `lib/` directory with `agent`. ELF RUNPATH resolves these libraries at `$ORIGIN/lib`. The target does not install configuration, services, a complete Python runtime or Datadog integration packages. CLI validation covers neither daemon operation nor integrations.

## Resolve first and build offline

The regular build runs [Bzlmod resolution](modules.md#pinned-upstream-builds) automatically. To separate provisioning from compilation, use the same source, tools and cache paths for both commands.

```bash
opts=(//cmd/agent:agent --src ../datadog-agent --tools ../agent-tools --cache ../agent-cache -j4)
./forge mod resolve "${opts[@]}" > agent-modules.json
./forge build "${opts[@]}" --offline --go-linker=system
```

Registry data and downloaded archives live under `--cache`. The SDK, compiled tools, generated BUILD files and external Go sources live in `forge-agent/<id>/go-tools` under the tools directory. Both locations are needed for offline use. The Go proxy defaults to `https://proxy.golang.org` and respects `GOPROXY`. An offline miss fails the command. Rerun online when adding dependencies. An incomplete or modified tool directory can be replaced by choosing a new `--tools` directory.

[prepare-go.sh](../prepare-go.sh) is an optional wrapper around `build --graph`. It prints the directory containing `go-tools` for standalone adapter tests. For an older exported tool directory, pass `--prepared-go --tools /path/to/parent` to opt into the legacy layout. That mode assumes all tools and repositories are already present.

## Repeated builds

Use the same cache directory between builds. Forge saves the graph, observations of inputs and outputs, and action timings. An unchanged build checks files, directories, symlinks, digest markers and previously absent paths. A `Go: snapshot hit` skips BUILD evaluation and graph traversal. Forge still checks the module graph and workspace fingerprint. Changes to BUILD files, modules, glob membership or tools may trigger analysis. After an ordinary source edit `Go: analysis hit` indicates reuse of the saved graph.

This assumes trusted local storage with reliable inode numbers and ctime. `--verify` repeats analysis and content hashing while retaining valid action results. `--graph` and `--dump` request fresh analysis.

Ordinary compilation edges use the compiler's `pkg.x` export data. Changes to exported constants and inlining data appear in this file. The linker consumes the full `pkg.a` archives. Generators and embedded files depend on the complete producer result.

## Linker and debug options

The Agent profile uses [hermetic-llvm](modules.md#hermetic-llvm) for cgo, C/C++ actions, libseccomp and CPython. Clang invokes LLD for the external Go link by default. The separate eBPF compiler still comes from the Agent's pinned BPF toolchain. The historical full Agent builds used GCC. The LLVM migration has been checked at graph level.

| Option | Behavior |
|---|---|
| `--go-linker auto` | Default. Use LLD from the registered LLVM distribution. |
| `--go-linker lld` | Use the registered LLD explicitly. |
| `--go-linker system` | Ask Clang to use `/usr/bin/ld` for the final Go link. |
| `--fast-link` | Independently pass `-w` to Go to drop DWARF. Keep the symbol table. Debuggers such as Delve lose information. |

```bash
build=(./forge build //cmd/agent:agent --src ../datadog-agent --tools ../agent-tools --cache ../agent-cache -j4)
"${build[@]}" --go-linker lld
"${build[@]}" --fast-link
"${build[@]}" --go-linker system
```

The default profile retains Go debug data. The linker choice, tool digests, debug mode and thread limit affect the final action and snapshot lookup. Switching these options in one Forge version can reuse compiled packages. Updating Forge itself changes cache keys and can rebuild all packages.

Link concurrency is capped at the smaller of `-j` and four. Only the final action uses `GOGC=250`. Go's soft memory limit remains 8 GiB. Less frequent collection can raise peak memory. This limit excludes child processes and memory mappings. Changing the native linker may alter size, section layout and executable checksums.

## Scheduling

The scheduler indexes names and prioritizes ready actions by the estimated cost of the longest remaining path to the target. Ties use arrival order, which also applies without history. The Rust host records successful Go action durations in milliseconds. The first estimate is the measured time. Subsequent estimates weight the latest observation by one quarter. Priorities do not enter action keys. CPU contention and cache hits affect prediction quality.

```bash
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../agent-tools \
    --cache ../new-agent-cache -j4 --dump actions.json 2>cold.log
python3 benchmarks/go-schedule.py actions.json cold.log -j4
```

Use an empty cache to capture the trace. The replay exercises the in-process Rust scheduler at fixed action durations and assumes all actions run. Measure wall time in separate builds to evaluate a scheduling change.

## Graph and integration checks

```bash
./forge inspect //cmd/agent:agent --src ../datadog-agent > local-targets.json
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../agent-tools --cache ../agent-cache --graph > actions.txt
python3 tests/datadog.py ../datadog-agent
kit=$(FORGE_CACHE=../agent-cache ./prepare-go.sh ../datadog-agent ../agent-tools)
./tests/go-adapters.sh "$kit"
python3 tests/datadog-build.py ../datadog-agent ../agent-tools ../agent-cache --offline --go-linker=system
python3 tests/agent-bootstrap.py ../datadog-agent ../empty-agent-test
```

The build test checks every action against the trace, profile, logs and build events. It repeats these checks on snapshot reuse. The separate bootstrap test needs an empty directory and network access. It isolates `HOME`, puts failing wrappers for Bazel, Bazelisk, Go, protoc and Gazelle on `PATH`, checks tool and dependency provenance, runs the CLI, then checks every action for an offline cache hit with `GOPROXY` disabled. It leaves the outputs and traces for inspection.

`inspect` emits the local graph before external package resolution. `build --graph` emits the resolved action order and `--dump` exports diagnostic parameters. The 3,766 actions cover 3,750 Go package compilations, six Python tool runs, two zstd compressions, one Protobuf generation, one CO-RE build, one C binary, two file copies, two shared libraries and one final link. An action can spawn multiple processes.

The rules_go builder selects sources by platform and gotags. Forge writes large compilation argument lists to a rules_go parameter file so packages with thousands of generated sources can build under long absolute paths. Each package produces `pkg.x` for consumers, `pkg.a` for linking and an import list. Macros and release.json supply `x_defs`. The local profile uses `/opt/datadog-agent`, the version from AgentVersion and `Commit=dev`. Forge validates inputs before publishing outputs.

## Experimental packaging checks without adapters

The pinned Linux checkout also has a Debian packaging target. Its complete build remains unsupported. To exercise native module resolution, Starlark and package providers independently of the Agent adapter, run each target separately from the Forge checkout.

```bash
native_build() {
  ./forge build "$1" --adapters=none --ignore_all_rc_files \
    --src ../datadog-agent --cache ../agent-native-cache --tools ../agent-native-tools
}

native_build //deps/compile_policy:all_files
native_build //deps/security_agent_policies:all_files
native_build //deps/snmp_traps:all_files
native_build //deps/cacerts:all_files
native_build //deps/nfsiostat:all_files
native_build //deps/gstatus:all_files
native_build //deps/agent_data_plane:all_files
native_build //packages/agent/linux:debian
```

The first six targets were verified on Linux amd64 with pinned downloads in the cache. The certificate bundle matched its SHA-256 pin. The `nfsiostat` output matched the archive source with the Python path substituted. For `gstatus`, the 26 Python files matched the pinned zipapp and the generated wrapper used `/opt/datadog-agent`. Their outputs are inputs to packaging. Package paths and permissions are carried by providers. The SNMP database and the Agent Data Plane archive normally require access to Datadog artifact servers or a cache containing the pinned files.

For Linux amd64, the Agent Data Plane check also passed with an explicit replacement for the unavailable `agent-data-plane-1.9.6-linux-amd64.tar.gz` archive. The [Saluki release job](https://github.com/DataDog/saluki/blob/1.9.6/.gitlab/release.yml) copies the executable and licenses from the release image. The test used `gcr.io/datadoghq/agent-data-plane@sha256:9c97040e1ad0f18e439ab22586c2f020f1276136e4373fbb87a636c53b5d67d5` and the BUILD template from `deps/agent_data_plane/agent_data_plane.MODULE.bazel`. It compared all 19 selected files against that payload. This verifies the image contents only. The original tarball digest remains unverified. The test added these options to the build command.

```bash
--override_repository=agent_data_plane_linux_amd64="$SALUKI_PAYLOAD" \
--override_repository=gnu_binutils="$STRIP_REPO" \
--extra_toolchains=@gnu_binutils//:strip
```

The local strip toolchain used the Linux script from `bazel/toolchains/dd_strip/configure.bzl` with GNU objcopy and strip. The stripped binary and debug output had matching ELF build IDs. Forge also built Gazelle's repository tools with the pinned SDK. For offline analysis, an explicit repository override exposed a local Go proxy mirror to the sandbox. The same directory was passed as `--repo_env=GOPROXY=file://...`. Forge also built `//pkg/config/setup/constants:codegen_constants` with adapters disabled. The Python settings generator used the pinned CPython 3.12 runtime, PyYAML wheel, host C++ toolchain and a separately registered launcher toolchain. The resulting `generated.go` matched the checked-in file byte for byte (SHA-256 `00efd644914a275ee0438ac241baae4245105aed72c953e27b7eb4820c981a5e`). Neither that analysis step nor the component checks establish a successful Debian package build.

## Standalone verification

The static executable built Agent 7.88.0-localbuild with Go 1.27.5 in a fresh Bubblewrap filesystem. The outer filesystem contained Forge, kernel devices, procfs, empty writable stores and the network configuration for the managed HTTPS proxy. No host executables, libraries, development headers, source checkout or prebuilt Go repositories were mounted. All 136 bootstrap package archives and the source archive matched their pins. Source inspection matched all 6,748 local nodes in a separate Git checkout of the same revision.

All 3,766 actions executed with zero hits. The OTel trace covered bootstrap and the build. The logs, profile and BEP stream shared the invocation trace. An offline repeat and an offline verification pass each reused 3,766 results. An offline build with `--fast-link` ran the final link again and reused 3,765 actions. The verification and relink also ran without host DNS or proxy settings. The unmodified executable and adjacent libraries passed `version` and `--help` after extraction into a different directory.

## Earlier development build verification

On Debian 13, the pinned checkout produced `Agent 7.88.0-localbuild` with Go 1.27.5 using the system linker. The bootstrap test started with an empty HOME, tools directory and cache. No blocked command ran. It found 198 local workspace modules and 448 reachable external modules. The graph had 32,376 nodes. All 3,766 actions ran on the first invocation. Four temporary archive extractions were evicted during compilation to free space on the test host's RAM-backed filesystem. The verified downloads were retained.

Both the offline repeat and a separate `--offline --verify` build reused all 3,766 results. Offline `mod resolve` reproduced the repository map. The executable passed `version` and `--help` after extracting the binary and the adjacent libraries into a new directory. The [build test](../tests/datadog-build.py) checked the correlated telemetry for all actions.

## Scope

This is a single-target profile. Forge implements the [extension tags and registrations](modules.md) consumed by this Linux configuration. Go SDK checksums currently cover Go 1.27.5 only. Full configuration transitions, providers, packaging and rules_go test rules remain unsupported. Some eBPF and packaging macros are recognized by signature. The compilation and generation adapters implement the attribute forms used at the pinned revision. Host headers and libraries assume GNU/Linux. Use trusted inputs and a private cache.

See [paired benchmark instructions](../benchmarks/README.md#comparing-go-linkers) and [Agent measurements](agent-benchmarks.md).
