# Modules and registered toolchains

Forge separates selection of dependency versions from creation of repositories. A successful `mod graph` checks module metadata. A successful build also needs the repository contents, a compatible toolchain and a supported rule implementation.

## Commands

```bash
./forge mod graph --src ../project --registry file:///opt/registry
./forge mod resolve --src ../project --registry https://bcr.bazel.build
./forge mod show_repo @example --src ../project
./forge toolchains --src ../project --extra_execution_platforms //platforms:linux
./forge build //app:main --src ../project --override_module example=/opt/example \
    --extra_toolchains //tools:local --dump graph.json
```

`mod graph` prints selected modules, repository mappings by owner, input hashes, root directives and ordered registrations. `_main` identifies the root in `modules` and the empty string identifies it in `mappings`. `mod resolve` also attempts native materialization. `mod show_repo` accepts an apparent name. `toolchains` reports compatible implementations per registered type in native projects. During analysis each rule requests its own set of types. They must be available on a single execution platform.

The [Rust evaluator](../host/src/bzlmod/mod.rs) runs each included file through Starlark and expands `include` in source order. The [selector](../host/src/bzlmod/resolve.rs) discovers versions, selects the highest requested version per module, and traverses the resulting graph again to prune unreachable dependencies. Dependencies with `repo_name = None` can affect versions after a regular dependency introduces that module. They do not add a visible repository name. Compatibility levels are informational, following the [current upstream implementation](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/main/java/com/google/devtools/build/lib/bazel/bzlmod/ModuleFileGlobals.java).

| Option | Behavior |
| --- | --- |
| `--registry URL` | Repeat for ordered registries. Accepts directories, file URLs and HTTP(S). Defaults to the Bazel Central Registry. |
| `--offline` | Prevent registry, archive and Git network fetches from the resolver. Actions are unsandboxed. |
| `--lockfile_mode read` | Default. Verify available `registryFileHashes` in `MODULE.bazel.lock`. |
| `--lockfile_mode error` | Require pins for all registry metadata fetched. Missing or changed content fails resolution. |
| `--lockfile_mode off` | Ignore lock metadata. Archive integrity checks still apply. |
| `--ignore_dev_dependency` | Exclude root development dependencies and registrations. Non-root development dependencies are always excluded. |
| `--override_module name=DIR` | Use a checkout containing `MODULE.bazel` for discovery and source resolution. |
| `--override_repository name=DIR` | Substitute the root-visible repository directory after version selection. |
| `--platforms LABEL` | Set one target platform for toolchain matching. |
| `--extra_execution_platforms LABELS` | Consider comma-separated execution platforms before registered platforms and the host. |
| `--extra_toolchains LABELS` | Consider comma-separated registrations before the module graph. |

The [registry client](../host/src/bzlmod/registry.rs) handles local paths, SHA-256 pinned tar or ZIP archives, patches and Git checkouts at full commit IDs. Registry data uses `modules/NAME/VERSION/MODULE.bazel` and `source.json`. The client can read the content-addressed repository cache under `--tools/deps/derived/repository_cache`. Forge stores its own downloads and materialized repositories under `--cache/bzlmod`. Keep this cache private. Use trusted module files, registries, archives, patches and toolchains.

Root overrides support `local_path_override`, `single_version_override`, `multiple_version_override`, `archive_override` and `git_override`. Native external BUILD and .bzl files use owner-specific mappings. Inside the action graph a path under `_forge_external/REPO` resolves through the repository roots in the graph dump. Module metadata and registrations participate in analysis snapshot keys. Action keys include the selected providers or executable paths and file content where used.

### Extension surface

The [extension evaluator](../host/src/bzlmod/extension.rs) loads Starlark helpers and groups tags by extension. It implements `module_extension`, `tag_class`, `module_ctx.modules`, `use_repo` aliases, simple repository injection and overrides, `use_repo_rule`, `local_repository`, `http_archive` and generated repositories using `repository_rule` with `ctx.file`. See the [extension fixture](../tests/extensions.py) for a complete example.

Forge does not update Bazel lockfiles, replay recorded extension inputs, check yanked versions, run arbitrary repository commands or support the complete repository and extension APIs. Module graph inspection skips extension implementations. Archive overlays, shell patch commands, arbitrary Git refs and full Bazel version syntax remain outside the supported subset. Some operations eagerly materialize unused repositories. A missing implementation can prevent native resolution even when the final target does not need that repository.

## Toolchain binding

The [resolver](../host/src/toolchains.rs) reads `register_toolchains` and `register_execution_platforms` in module order. It loads declaration packages, checks target and execution constraints, supports a single platform parent, and chooses the first compatible registration for each type. It supports explicit targets, `:all` and recursive package patterns. The host is Linux x86-64. Execution platform selection does not provide emulation or remote execution.

Starlark rules can declare `toolchains = ["//tools:type"]` and read `ctx.toolchains["//tools:type"]`. A toolchain implementation can return `platform_common.ToolchainInfo` with scalar fields and source executables. The [registration fixture](../tests/bzlmod.py) switches execution platforms, resolves an external toolchain and checks the resulting file. Generated executable targets, execution groups, optional types, `target_settings` and configuration transitions need more work. Platform matching does not change all existing `select` branches.

The Go profile accepts a Forge-specific executable map. For example, put this in `kit/BUILD` and supply an executable `kit/builder-wrapper` implementing the rules_go builder interface.

```python
toolchain_type(name = "builder_type")
forge_toolchain(name = "impl", executables = {"builder": ":builder-wrapper"})
toolchain(
    name = "local",
    toolchain_type = ":builder_type",
    toolchain = ":impl",
    exec_compatible_with = ["@platforms//cpu:x86_64"],
)
```

Pass `--extra_toolchains=//kit:local`. The supported names are `builder`, `pack`, `cc`, `cxx`, `python`, `protoc`, `protoc-gen-go`, `clang-bpf` and `zstd`. Forge tracks the replacement executable as an action input. The default SDK, standard library and native dependencies still come from the tool kit. The adapter [test](../tests/go-adapters.sh) checks a real wrapper, changing its contents and rejecting an incompatible CPU.

## Pinned upstream builds

Two profiles use prepared repositories. A normal build evaluates the root directives and includes. Pass `--lockfile_mode=error` or an explicit registry to run transitive selection during the build. `mod graph` always does transitive selection. The JSON fields `mode` and `discovery` distinguish these paths. The selected graph and prepared artifacts have different validation boundaries.

- The Bazel bootstrap keeps the pinned Java classpath and native inputs. Dependency metadata for the built-in `bazel_tools` module follows the bootstrap versions in `.bazelversion`.
- The Agent profile checks `go_sdk.from_file`, its registration and the prepared workspace manifest. It resolves the upstream LLVM BPF registration and verifies the selected Clang executable against the SHA-256 declared by the extension. `forge toolchains` reports the BPF choice. The action dump also records the Go SDK and executable map. The remaining platform-specific registrations stay visible in the module graph. The kit supplies external Go packages and host compilers. Native execution of every upstream extension, including Gazelle and rules_go, remains incomplete.

To check both lockfiles offline, the corresponding pinned metadata and archive overrides must be available in the repository cache. A standalone tool kit may lack these files.

```bash
python3 tests/pinned-modules.py ../scratch/bazel ../datadog-agent
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../scratch \
    --offline --lockfile_mode=error --cache ../agent-cache -j4
```

At the pinned revisions the test found exact agreement with every registry name/version pair that has a `source.json` pin, 88 for Bazel and 70 for Agent. This check covers version selection. It excludes local and archive overrides and does not certify the contents of every prepared third-party library.
