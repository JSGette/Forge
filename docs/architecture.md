# Forge architecture

Bazel records design decisions in [design documents](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/docs/contribute/design-documents.mdx) and [proposals](https://github.com/bazelbuild/proposals/tree/7b6fc2d20723489693c1a28f751c3f3ba33168f2/designs). The pinned tree has no separate ADR directory. These decisions describe Forge's local prototype. Forge groups work differently from Bazel, so end-to-end comparisons use different action graphs.

## ADR 1. Discover the graph from the requested target, then group actions

[Skyframe](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/docs/reference/skyframe.mdx) can discover dependencies while evaluating a node. Forge separates discovery and execution. All dependencies in a supported profile must be known by the end of analysis.

1. The loader finds `BUILD.bazel` or `BUILD` and evaluates Starlark on the first visit to a package. It respects package boundaries in `glob`, resolves supported `select` conditions for the [native host](self-hosting.md#native-platform-selection), loads local macros and maps outputs to their owners. Only reachable rules contribute edges. When an unmatched `select` supplies an attribute directly, Forge reports the missing branch on visiting that rule. A macro that operates on the value during package loading can still fail earlier. For instance, `//src:bazel-bin` produces `//src:bazel`.
2. [Graph analysis](../host/src/analysis.rs) receives node types and edges, detects cycles and partitions work. Starting at an executable or generated artifact, it groups reachable libraries until it reaches another such artifact, which becomes an input. Annotation processors build separately and feed javac. Server libraries compile together in a fresh build. This reduces 6,234 nodes to 42 actions and saves javac launches at the cost of coarse invalidation and missing strict dependency checks.
3. [Rust analysis](../host/src/analysis.rs) passes a `ctx` object to supported local rule implementations and records `ctx.actions` commands. For instance, [bazel_binary.bzl](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/bazel_binary.bzl) defines both `ConcatClientAndZip` and `AdjustSfx`. A `genrule` uses its BUILD command with expanded paths. Forge adapters implement language-specific rules.
4. The [scheduler](../host/src/scheduler.rs) maintains a count of unresolved results and a list of consumers. Cache hits and completed processes both unblock dependents. Each adapter constructs a working tree with symlinks to declared inputs and dependency outputs.

For [Agent](modules.md#native-agent-resolution), the BUILD loader defers references to known Go repositories that are absent locally. The resolver fetches those repositories in parallel, generates BUILD files and resumes traversal at the deferred labels. This repeats until all reachable packages are available. Bootstrap tools and generated repositories live outside the action cache. The action graph only contains work for the requested target.

Analysis snapshots are keyed by workspace and target. Changes to loader inputs invalidate analysis. For repositories discovered during analysis, the snapshot records the initial resolution digest, the ordered repository requests and the final digest. On a repeat build Forge checks local inputs, runs the requests against the current repository definitions, then verifies the resulting digest and external inputs before loading the graph. A failed replay falls back to fresh analysis.

A repository rule can embed its working path in a generated BUILD file. Forge derives the staging directory name from the rule and its arguments so that repeated invocations produce the same path. If the directory already exists, Forge uses a fresh temporary directory. On Linux, repository commands default to the sandbox's private `/tmp` for `HOME` and `TMPDIR` to keep tool scratch files out of the repository.

During a single analysis, rules and aspects share immutable input File values keyed by execution path, owner package and directory flag. Aspect batches account for the number of input files as well as the number of targets so that the interpreter can collect temporary values between large dependencies.

Recursive traversal and linear scans were adequate for the original small action graph. Changes to BUILD or .bzl files during execution can go unnoticed. Keep the checkout stable during builds.

## ADR 2. Separate action identity from result contents

Skyframe's change pruning can stop invalidation when a recomputed value matches the previous one. The [canonical ID proposal](https://github.com/bazelbuild/proposals/blob/7b6fc2d20723489693c1a28f751c3f3ba33168f2/designs/2019-04-29-cache.md) explains why request identity can differ from a file hash.

An action key covers the serialized action, host and executor code, inputs, tools, relevant Debian package state and dependency names paired with output digests. BUILD and .bzl changes affect keys through analysis. Forge checks stored result hashes against recomputed values. If an action reproduces the same bytes and executable permissions, consumers can reuse cached outputs. The [scheduler test](../tests/engine.sh) exercises this case. [Go compilation](datadog.md) can depend on a package's export data alone.

[Bazel issue 27226](https://github.com/bazelbuild/bazel/issues/27226) describes redundant hashing. The [file index](../host/src/state.rs) reuses a digest when device, inode, mode, size, mtime and ctime match at nanosecond precision. Forge loads each index on the first file lookup. Staged outputs enter the execution index under their published paths. Entries for private work directories and disposable intermediates are omitted when writing the index. Forge checksums the index and graph and replaces them atomically under a build lock. Corruption triggers recomputation. Use `--verify` to bypass metadata reuse.

## ADR 3. Publish complete results atomically

[Issue 32416](https://github.com/bazelbuild/bazel/issues/32416) discusses a race when recreating symlinks. [Issue 31197](https://github.com/bazelbuild/bazel/issues/31197) covers recovery of a missing input from the repository cache. Forge gives each action directory one owner. The adapter stages on the same filesystem, checks declared inputs and direct dependencies again after success and publishes the result and checksum together with `rename`. Builds sharing a cache serialize through `flock`. Independent actions in a build can run concurrently.

The local cache assumes trusted code. Unsandboxed actions can read accessible files or modify other results. [Per-action isolation](execution.md#local-isolation) limits filesystem and network access. The bootstrap process and [credential helpers](credentials.md) have separate access to the host. The index tracks symlink text and accessible target contents. Checking before and after cannot detect a change that reverts to the original bytes during execution. There is no workspace-wide snapshot, garbage collection or distributed recovery. Crashes can leave staging directories behind.

## ADR 4. Separate provisioning from execution

[Remote Downloads](https://github.com/bazelbuild/proposals/blob/7b6fc2d20723489693c1a28f751c3f3ba33168f2/designs/2020-01-14-remote-downloads.md) discusses access to sources and external service failures. Forge moves downloads to [setup.sh](../setup.sh). Build actions then use local data. The Bazel 10.0.0rc4 distribution supplies Java libraries and Google API schemas. Its `libcore_maven.jar` contains only a manifest, so the daemon requires a separate grpc-core 1.71.0 download. RoaringBitmap is checked against the digest from `maven_install.json`. No generated server classes or Bazel executable are taken from the distribution.

The [upstream bootstrap script](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/scripts/bootstrap/compile.sh) informed the tool selection. Forge derives local source membership from rule attributes. Adapters invoke protoc, javac with annotation processors, C++ with the Debian ABI and rustc for libraries in [rust_ffi.bzl](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/main/native/rust_ffi.bzl). Rust protobuf uses the Cargo template in `ffi/`. An upstream script creates a minimal JDK with jlink. PackageZipper and AdjustSfx build from source.

## ADR 5. Choose the Java recompilation unit

With an empty cache Forge runs javac once per binary target. For a small edit [the Java history adapter](../host/src/adapters/bazel/history.rs) selects libraries by `srcs`, including libraries sharing a file. [JavaDelta](../host/src/adapters/bazel/JavaDelta.java) hides the old definitions of those sources from the compiler. After compilation it compares class membership and class files with method bodies omitted and the constant pool rebuilt. The comparison conservatively includes private signatures. ABI changes require full target compilation. Byte-identical outputs can reference the verified old result. An implementation-only change replaces the affected classes in the JAR. See [measurements and eligibility](incremental.md).

## ADR 6. Reuse compressed data after Java edits

The first prototype recreated two JARs and recompressed the whole server for one changed class. The [incremental packager](packaging.md) places boundaries by entry order within the JAR. [The archive planner](../host/src/adapters/bazel/archives.rs) chooses groups of 128 entries. Changing the size of one class leaves the other groups intact. The [ZIP adapter](../host/src/adapters/bazel/archives.rs) updates offsets and checksums and generates a standard DEFLATE stream readable by regular ZIP decoders.

The [history index](../host/src/adapters/bazel/history.rs) binds recorded lengths and CRCs to the source JAR, previous archive, packaging command, tools and remaining dependencies. A missing baseline triggers full packaging. The optimization requires the supported PackageZipper version and command line. The index lives outside published result trees in the private cache.

## ADR 7. Run Starlark and system operations in one Rust host

The [host](../host/src/main.rs) handles scheduling, cache lookups, action launches and completion. A graph snapshot is checked first. On a miss, the [loader](../host/src/loader.rs) parses BUILD and .bzl files with starlark-rust. It freezes and reuses modules during analysis. `Evaluator.extra` carries the active package, allowing a macro to register rules in its caller's package. The embedded [prelude](../host/src/prelude.star) defines the supported rules and `ctx.actions` interface.

Each action runs in a separate host process with a private working directory and a restricted environment. Most action keys include the executable bytes. Self-build actions use the Rust executor implementation and toolchain identity so a new seed can reuse the same crate artifacts. The embedded JavaDelta helper retains access to the javac and classfile APIs. See [migration checks](rust.md).

## ADR 8. Keep scheduling in Rust and build Forge with Forge

The former separate Rattle program required a second compiler and synchronous line exchanges for each cache probe and completion. Typed tasks and result digests now stay in memory. An explicit DFS stack checks cycles in reachable subgraphs, and a priority queue orders ready tasks by the cost of the longest remaining path with FIFO ties. Cache hits and successful executions use the same completion method. The scheduler has no dependency on the filesystem or process launcher.

[Self-hosting](self-hosting.md) uses the same scheduler, cache publication and telemetry as other local builds. Cargo supplies locked metadata and can build a seed on a fresh machine. The Rust adapter compiles registry crates, build scripts, procedural macros and the final binaries directly.

## Compatibility boundaries

The Bazel and Agent adapters target Linux x86-64. Rust has a wider [native platform matrix](self-hosting.md#native-platform-selection). A small label set drives `select`. The [module and toolchain resolver](modules.md) supports registered types, platform constraints, selected providers and source executables. Rules can exchange custom providers and transition the target platform for toolchain selection. Provider-only aspects can follow named dependency attributes or `*` and read default or target-specific package metadata. See the [aspect tests](../tests/aspects.py). Aspect actions, extra aspect attributes, full `config_setting` semantics, arbitrary transitions, visibility enforcement and automatic execution groups remain unsupported. Named execution groups can select separate toolchains and execution platforms for local actions. `ctx.actions` supports only the signatures required here. Some platform and release extensions register names only. General multi-output rules are unsupported.

In the Bazel profile, 108 external labels remain leaves. Adapters handle external rules and Java uses a shared pinned classpath. For example, fastutil is included without ProGuard trimming. Forge can check the selected module versions against registry pins. The prepared classpath still lacks per-label verification of each third-party library. An external dependency error can escape detection. Revalidate the profile and toolchain before using another revision.
