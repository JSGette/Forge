# Building Forge with Forge

Forge runs the Starlark loader, analysis, scheduler, cache and telemetry in one Rust process. Individual actions still execute in child processes. The previous Rattle compiler, executable and scheduler protocol have been removed.

## Bootstrap

From a trusted checkout on Linux x86-64, run the following commands.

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
| `//:forge` | `rust_binary` | Development driver named `forge`. `./build-host.sh` installs it atomically as `forge-host` beside the launcher. |
| `//:forge-standalone` | `rust_binary` | Static Linux Agent distribution. `./build-standalone.sh` checks the ELF program headers and installs `dist/forge`. |
| `//:forge-tests` | `rust_test` | Inherits the development binary’s crate, sources and dependencies. Run it with `./forge test //:forge-tests` or `./tests/host.sh`. The archive integration test uses Python and the checkout. |

The launcher prints the directory containing the requested output. The wrappers use `.self/cache` by default. Set `FORGE_SELF_CACHE` and `FORGE_JOBS` to change their cache and concurrency. The static distribution remains dedicated to the Agent profile. Use the development driver for self-builds.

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

| Rule | Behavior on Linux x86-64 GNU |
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

Each `crate.from_cargo` declaration creates a hub. The [resolver](../host/src/rules_rs/cargo.rs) invokes `cargo metadata --locked --all-features --filter-platform x86_64-unknown-linux-gnu` for each one. The lockfile must be beside the workspace manifest. After the initial registry fetch, `--offline` allows a fresh action cache. Forge schedules reachable crates and runs rustc directly. Cargo build scripts from package metadata run inside their crate's action.

- Load `all_crate_deps`, `aliases` and `crate_data` from `@hub//package-name:data.bzl`. The normal, development and build sets are separate. Use `aliases = aliases()` for renamed dependencies.
- `@hub//:packages.bzl` maps BUILD package paths to Cargo package names. Root `defs.bzl` and `data.bzl` are available unless disabled with `incompatible_no_root_crate_data`.
- Workspace path dependencies with a BUILD file resolve to the package's default target. Other path dependencies use their Cargo library targets. Unambiguous crate aliases, versioned labels and renamed `use_repo` imports are supported.
- Supported annotation fields include additional features, rustc flags and environment, build script environment and environment files, `gen_build_script` and selected `gen_binaries`. A generated executable can be requested as `@hub//crate__binary`. Selectors support repository names, exact versions or `*`, and the host triple.
- Inspect resolution with `./forge mod show_repo @crates --src . --offline` and `./forge toolchains --src . --offline`. Use `--dump` with a build for the resolved actions.

### Boundaries

This is a Linux implementation of the compilation rules. It does not implement all upstream attributes, arbitrary module extension code, rules_rust integrations such as bindgen, Prost and PyO3, Miri, toolchain redistribution, target transitions or cross compilation. The adapter uses Cargo's all-features graph and one platform. Full host/target feature separation, arbitrary annotation patches and lint generation are unsupported. Build scripts consume selected Cargo directives. Runtime runfiles, native link providers and generated inputs from arbitrary Bazel rules are incomplete.

Self-builds use the host C toolchain, linker, system headers, Cargo registry and local filesystem. Build scripts execute trusted code. Use a fresh cache when changing system tools outside the recorded inputs. The static Agent distribution has a separate isolated toolchain and is specific to Agent builds.

## Verification

- `./tests/self-host.sh` starts with an empty action cache and an offline Cargo wrapper that only accepts metadata queries. It builds Forge, moves the root output aside and uses the new executable to build Forge again. It checks that only the root rebuilt, compares binary bytes and verifies the next invocation is a cache hit.
- `python3 tests/rules-rs.py` checks compile data, feature flags, registration, versions, repository imports and lockfiles.
- `python3 tests/rules-rs-workspace.py` exercises the seven wrappers, successful and failing tests, script output relocation, incremental changes, two hubs, local and metadata-derived crates, annotations and generated binaries.
- `python3 tests/rules-rs-upstream.py /path/to/rules_rs-0.2.7` copies six fixture trees from an extracted upstream release into a temporary workspace. It supplies a Linux MODULE file and builds the original targets without editing their BUILD files, manifests, lockfiles or Rust sources. The fixtures cover renamed and hyphenated dependencies, a self dev-dependency, an unversioned package, a vendored override and a workspace path dependency.
