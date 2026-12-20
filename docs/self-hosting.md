# Building Forge with Forge

Forge runs the Starlark loader, analysis, scheduler, cache and telemetry in one Rust process. Individual actions still execute in child processes. The previous Rattle compiler, executable and scheduler protocol have been removed.

## Bootstrap

From a trusted checkout on Linux x86-64, run the following commands.

```bash
./setup.sh --forge
./forge build //:forge --offline
./forge build //:forge --graph --offline
./forge build //:forge --dump /tmp/forge-actions.json --trace /tmp/forge-trace.json
./tests/host.sh
./build-standalone.sh --offline
```

[Setup](../setup.sh) installs the pinned Rust distribution in `../scratch/rust` and uses `../scratch/cargo` for registry data. It requires the development tools listed in the [README](../README.md#build-forge). A compatible `forge-host` acts as the seed. Set `FORGE_BOOTSTRAP=/absolute/path/to/forge-host` to use a different seed. When none is installed or the local executable predates self-hosting, [self-build.sh](../self-build.sh) runs one locked Cargo build to obtain a stage-zero compiler driver. Use a seed built with the rules_rs adapter.

| Target | Build rule | Result |
|---|---|---|
| `//:forge` | `rust_binary` | Development driver named `forge`. `./build-host.sh` installs it atomically as `forge-host` beside the launcher. |
| `//:forge-standalone` | `rust_binary` | Static Linux Agent distribution. `./build-standalone.sh` checks the ELF program headers and installs `dist/forge`. |
| `//:forge-tests` | `rust_test` | Rust test executable run by `./tests/host.sh`. The archive integration test uses Python and the checkout. |

The launcher prints the directory containing the requested output. The wrappers use `.self/cache` by default. Set `FORGE_SELF_CACHE` and `FORGE_JOBS` to change their cache and concurrency. The static distribution remains dedicated to the Agent profile. Use the development driver for self-builds.

## How rules_rs is used

[MODULE.bazel](../MODULE.bazel) declares [hermeticbuild/rules_rs 0.2.7](https://github.com/hermeticbuild/rules_rs/tree/v0.2.7), registers `@rs//...` and configures `crate.from_cargo`. [BUILD.bazel](../BUILD.bazel) loads the upstream binary and test wrappers and calls `all_crate_deps(normal = True)` through the package's generated `data.bzl`. The [vendored files](../host/src/rules_rs/upstream) include the upstream wrappers, dependency helper, select utilities and the package template from `rs/extensions.bzl`, under the upstream Apache 2.0 license. They come from the [BCR release](https://bcr.bazel.build/modules/rules_rs/0.2.7/source.json). The template substitutes one package's dependency labels. Cargo already filters the dependency set to a single platform, leaving no select branches.

The [native adapter](../host/src/rules_rs/mod.rs) implements the supported extension tags. It validates the registration, local compiler version, host triple and manifest/lock pair, then runs `cargo metadata --locked --all-features --filter-platform x86_64-unknown-linux-gnu`. The all-features dependency closure is shared by the targets. Only the standalone target enables the local `standalone` feature. After the initial registry fetch, `--offline` allows the same workspace to build from a new action cache.

Forge creates an action for each reachable registry crate and the requested target. The [Rust executor](../host/src/rules_rs/rustc.rs) invokes `rustc` directly for libraries, procedural macros, build scripts and executables. A crate's build script runs inside its action. The executor supplies Cargo environment variables and consumes the cfg, environment and native-link directives used here. Registry crate sources, the Rust compiler and libraries, build arguments and dependency results contribute to cache keys. Rust actions hash the executor source embedded in the running seed so upgrading the driver can reuse unchanged crate artifacts.

## Verification and limits

- `./tests/self-host.sh` uses an empty action cache and an offline Cargo wrapper that only accepts metadata queries. It builds Forge, moves the root output aside, then uses that executable to compile Forge again. It checks that only the root rebuilt, compares binary bytes and verifies the next invocation is a cache hit.
- `python3 tests/rules-rs.py` builds a different package, changes compile data and feature flags, and checks rejection of mismatched registration, Rust version, repository and lockfile settings.
- This profile supports one Cargo root and one registered Linux GNU Rust toolchain. It uses a native implementation of the extension tags and the Rust rules behind the wrappers. Arbitrary upstream module extensions, Cargo workspaces, crate annotations, Git or path dependencies, cross builds and complete Cargo feature separation between host and target are outside its scope.
- Self-builds use the host C toolchain, linker, system headers, Cargo registry and local filesystem. Build scripts execute trusted code. Use a fresh cache when changing system tools outside the recorded inputs. The Agent's isolated toolchain is separate.
