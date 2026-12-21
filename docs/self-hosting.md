# Building Forge with Forge

Forge runs the Starlark loader, analysis, scheduler, cache and telemetry in one Rust process. Individual actions still execute in child processes. The previous Rattle compiler, executable and scheduler protocol have been removed.

## Rebuild from a single executable

Use a native `forge` executable in an empty writable directory that permits execution. The initial bootstrap needs HTTPS and DNS. On Linux the default [action sandbox](execution.md#local-isolation) needs nested user, mount, PID and network namespaces. Offline mode also isolates the outer network. [Credential helpers](credentials.md) run outside these namespaces. The binary includes public TLS roots. If the network uses a private certificate authority, set `SSL_CERT_FILE` to a PEM trust bundle.

```bash
out=$(./forge build //:forge -j4 --dump graph.json --trace trace.json)
"$out/forge" test //:forge-tests --offline
"$out/forge" build //:forge --offline
```

The [source packaging action](../host/build.rs) embeds the build inputs declared in [BUILD.bazel](../BUILD.bazel), including the module file, Rust sources, dependency lock, upstream Starlark and test fixture. It embeds no precompiled dependency artifacts. Omitting `--src` rebuilds the exact source snapshot shipped in the executable. Use `--src /absolute/path/to/checkout` to build edited sources. Without a label or explicit source path the default is the Datadog Agent on Linux x86-64 and `//:forge` elsewhere.

1. Forge evaluates its [bootstrap module](../host/src/bzlmod/linux/MODULE.bazel) and provisions [hermetic-llvm](modules.md#hermetic-llvm) for the running OS and CPU. The same Clang, LLD and LLVM archive tool selection applies to build scripts and native linking. Linux uses a private, read-only sysroot with [nine pinned packages](modules.md#standalone-linux-toolchain). On macOS, Forge extracts the pinned Apple SDK with the matching hermetic-llvm extractor.
2. The [rules_rs selector](../host/src/rules_rs/mod.rs) reads the project's `rust.toolchain`, `use_repo` and `register_toolchains` declarations. The [installer](../host/src/bzlmod/linux/rust.rs) fetches rustc, Cargo and rust-std from static.rust-lang.org using the release dates and SHA-256 values in the matching lockfile below. Each distribution has its own directory. The lock lists thirteen Rust versions. Self-hosting uses 1.100.1, and a separate test workspace also ran with 1.92.0. Installation uses Rust archive readers and atomic publication.
3. For crates.io lockfiles Forge downloads the archives listed in `Cargo.lock`, including platform-specific packages, checks their hashes and publishes a Cargo directory source. The bundled Cargo runs `metadata --locked --offline` against that source. This step does not contact the sparse index. Git sources, alternate registries and explicit Cargo configuration use Cargo's own resolver and may require extra credentials or tools.
4. Forge schedules the reachable crates, build scripts and source packaging action, then links the next native driver. It records the toolchain, package pins and source identity in `graph.json`. The output is a directory under `.forge/cache`. Retain that directory and `.forge/tools` to rebuild without networking.

Use a private cache and only run trusted projects. Build scripts execute project code. The toolchain installation and extracted registry are persistent local state, not a sandbox against malicious code in a previous build.

## Native platform selection

The [platform module](../host/src/platform.rs) supplies the host constraints, BUILD `select` conditions, Cargo metadata filter and Rust build script environment. The compiler host triple must match the running executable. The native toolchain is recorded under `bzlmod.bootstrap` in the graph dump. Each toolchain has a separate cache identity.

| Rust distribution lock | hermetic-llvm host archive | Dynamic libraries |
| --- | --- | --- |
| [x86_64-unknown-linux-gnu](../host/src/bzlmod/linux/rust.lock) | `linux-amd64-musl` | `.so` |
| [aarch64-unknown-linux-gnu](../host/src/bzlmod/linux/rust-aarch64-unknown-linux-gnu.lock) | `linux-arm64-musl` | `.so` |
| [aarch64-apple-darwin](../host/src/bzlmod/linux/rust-aarch64-apple-darwin.lock) | `darwin-arm64` | `.dylib` |
| [x86_64-apple-darwin](../host/src/bzlmod/linux/rust-x86_64-apple-darwin.lock) | `darwin-amd64` | `.dylib` |

Linux produces static executables. The macOS build targets version 13 and links against `libSystem`. Running the pinned compiler and SDK extractor requires macOS 14 or later. Run the matching slice on a Universal 2 installation. A self-build outputs only the active architecture. Apple Developer ID signing and notarization are separate release steps. macOS may require approval for a downloaded binary.

On macOS, the compiler wrappers use the system shell. By default, build actions have a controlled PATH but retain normal user access to the filesystem and network. Select `--sandbox` to request the experimental Seatbelt profile. `--offline` disables bootstrap downloads and uses offline Cargo metadata. It cannot block network calls made by arbitrary build scripts. The macOS ports have been cross-linked on Linux and still need native validation. See the [verification matrix](../README.md#native-platforms).

## Bootstrap from a development checkout

From a trusted checkout on the target machine, run the following commands.

```bash
./setup.sh --forge
./forge build //:forge --offline
./forge build //:forge --graph --offline
./forge build //:forge --dump /tmp/forge-actions.json --trace /tmp/forge-trace.json
./forge test //:forge-tests --offline
./build-standalone.sh --offline
```

[Setup](../setup.sh) installs the pinned Rust distribution in `../scratch/rust` and uses `../scratch/cargo` for registry data. It requires the development tools listed in the [README](../README.md#build-forge). A compatible `forge-host` acts as the seed. Set `FORGE_BOOTSTRAP=/absolute/path/to/forge-host` to use a different seed. When none is installed or the local executable predates self-hosting, [self-build.sh](../self-build.sh) runs one locked Cargo build to obtain a stage-zero compiler driver. Use a seed built with the rules_rs adapter.

| Target | Build rule | Result |
|---|---|---|
| `//:forge` | `rust_binary` | Native self-hosting driver named `forge`. Linux x86-64 also supports Agent builds. |
| `//:forge-dev` | `rust_binary` | Development driver. `./build-host.sh` installs it atomically as `forge-host` beside the launcher. |
| `//:forge-standalone` | `alias` | Compatibility label for `//:forge`. `./build-standalone.sh` checks ELF program headers or Mach-O library dependencies and installs `dist/forge`. |
| `//:forge-tests` | `rust_test` | Inherits the development binary’s crate, sources and dependencies. Run it with `./forge test //:forge-tests` or `./tests/host.sh`. The archive test builds its ZIP fixture in Rust. |

The launcher prints the directory containing the requested output. The wrappers use `.self/cache` by default. Set `FORGE_SELF_CACHE` and `FORGE_JOBS` to change their cache and concurrency. Use the development driver for the Bazel bootstrap and general local development.

## rules_rs compatibility

[MODULE.bazel](../MODULE.bazel) declares [hermeticbuild/rules_rs 0.2.7](https://github.com/hermeticbuild/rules_rs/tree/v0.2.7), registers `@rs//...` and configures `crate.from_cargo`. [BUILD.bazel](../BUILD.bazel) calls `all_crate_deps(normal = True)` from the generated `@crates//forge-host:data.bzl`. The [vendored Starlark](../host/src/rules_rs/upstream) comes from the [BCR release](https://bcr.bazel.build/modules/rules_rs/0.2.7/source.json) under Apache 2.0. It includes the seven public wrappers, the dependency and select helpers and templates extracted from `rs/extensions.bzl`.

The [adapter](../host/src/rules_rs/mod.rs) evaluates these wrappers with native Rust implementations of the underlying rules. It selects a registered toolchain, verifies the installed compiler version and host triple, and checks each Cargo manifest and lockfile. A project with only local BUILD targets can omit the crate extension, Cargo manifests and Cargo itself. To try that setup, keep the toolchain declaration and registration from Forge's MODULE file, then add a BUILD file like this one.

```starlark
load("@rules_rs//rs:rust_library.bzl", "rust_library")
load("@rules_rs//rs:rust_test.bzl", "rust_test")

rust_library(name = "math", srcs = ["lib.rs"])
rust_test(name = "math_test", crate = ":math")
```

Run `./forge test //:math_test --src /path/to/project --offline` from the Forge checkout. Tests run from the source root, including on cache hits. The exit status reflects test failures. Use `build` to produce the executable without running it.

| Rule | Native behavior |
| --- | --- |
| `rust_binary` | Compiles an executable with the target name. |
| `rust_library` | Produces an rlib and exposes it to direct Rust consumers. |
| `rust_proc_macro` | Compiles a compiler plugin, usable through `proc_macro_deps`. |
| `rust_static_library` | Produces a C-compatible static archive. |
| `rust_shared_library` | Produces a cdylib shared object. |
| `rust_test` | Compiles standalone test sources or inherits another crate's compilation inputs. |
| `cargo_build_script` | Compiles and runs a separate producer. Its generated files and Cargo directives survive cache publication and reuse. |

[Graph analysis](../host/src/rules_rs/graph.rs) follows local labels, aliases, filegroups, library edges and procedural macros. It handles `crate_root` inference, `crate_name`, `edition`, `crate_features`, `rustc_flags`, `rustc_env`, environment files and compile data. The [executor](../host/src/rules_rs/rustc.rs) gives rustc direct dependencies through `--extern` and passes transitive library search paths separately. Source contents, compiler and standard library, action definitions, executor source and dependency results contribute to cache keys.

### Cargo workspaces

Each `crate.from_cargo` declaration creates a hub. The [resolver](../host/src/rules_rs/cargo.rs) invokes `cargo metadata --locked --all-features --filter-platform <host-triple>` for each one. The lockfile must be beside the workspace manifest. After the initial registry fetch, `--offline` allows a fresh action cache. Forge schedules reachable crates and runs rustc directly. Cargo build scripts from package metadata run inside their crate's action.

- Load `all_crate_deps`, `aliases` and `crate_data` from `@hub//package-name:data.bzl`. The normal, development and build sets are separate. Use `aliases = aliases()` for renamed dependencies.
- `@hub//:packages.bzl` maps BUILD package paths to Cargo package names. Root `defs.bzl` and `data.bzl` are available unless disabled with `incompatible_no_root_crate_data`.
- Workspace path dependencies with a BUILD file resolve to the package's default target. Other path dependencies use their Cargo library targets. Unambiguous crate aliases, versioned labels and renamed `use_repo` imports are supported.
- Supported annotation fields include additional features, rustc flags and environment, build script environment and environment files, `gen_build_script` and selected `gen_binaries`. A generated executable can be requested as `@hub//crate__binary`. Selectors support repository names, exact versions or `*`, and the host triple.
- Inspect resolution with `./forge mod show_repo @crates --src . --offline` and `./forge toolchains --src . --offline`. Use `--dump` with a build for the resolved actions.

### Boundaries

The adapter implements native compilation rules. It does not implement all upstream attributes, arbitrary module extension code, rules_rust integrations such as bindgen, Prost and PyO3, Miri, toolchain redistribution, target transitions or cross compilation. The adapter uses Cargo's all-features graph and one platform. Full host/target feature separation, arbitrary annotation patches and lint generation are unsupported. Build scripts consume selected Cargo directives. Runtime runfiles, native link providers and generated inputs from arbitrary Bazel rules are incomplete.

Development builds provision the same LLVM distribution. The initial Cargo seed uses host tools. Development builds on Linux use host system headers and runtimes. They also use the local Cargo registry and filesystem. Build scripts execute trusted code. Use a fresh cache when changing system tools outside the recorded inputs. The standalone driver supports versions in the corresponding host lockfile. It uses official Rust archives, including when a project prefers a redistributed toolchain.

## Verification

- `python3 tests/standalone-self.py dist/forge EMPTY_WORK` runs the standalone driver inside an empty Bubblewrap filesystem on Linux. On macOS it runs in an empty working directory with a cleared PATH. Python runs the outer verification harness only. The test needs network access for the first build. It checks hashes, rejects a bad archive and an unknown compiler version, checks telemetry, removes the root artifact from the cache, recompiles with the generated executable offline and compares the two generations. It also executes the Forge tests and a separate Rust project. Bubblewrap is only a test dependency.

- `./tests/self-host.sh` starts with an empty action cache and an offline Cargo wrapper that only accepts metadata queries. It builds Forge, moves the root output aside and uses the new executable to build Forge again. It checks that only the root rebuilt, compares binary bytes and verifies the next invocation is a cache hit.
- `python3 tests/hermetic-llvm.py` runs an offline Rust build script that compiles C, archives the object with LLVM, links C++ with LLD and runs the result.
- `python3 tests/rules-rs.py` checks compile data, feature flags, registration, versions, repository imports and lockfiles.
- `python3 tests/rules-rs-workspace.py` exercises the seven wrappers, successful and failing tests, script output relocation, incremental changes, two hubs, local and metadata-derived crates, annotations and generated binaries.
- `python3 tests/rules-rs-upstream.py /path/to/rules_rs-0.2.7` copies six fixture trees from an extracted upstream release into a temporary workspace. It supplies a multi-platform MODULE file and builds the original targets without editing their BUILD files, manifests, lockfiles or Rust sources. The fixtures cover renamed and hyphenated dependencies, a self dev-dependency, an unversioned package, a vendored override and a workspace path dependency.
