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

`mod graph` prints selected modules, repository mappings by owner, input hashes, root directives and ordered registrations. `_main` identifies the root in `modules` and the empty string identifies it in `mappings`. `mod resolve` also attempts native materialization. `mod show_repo` accepts an apparent name. `toolchains` reports compatible implementations per registered type in native projects. During analysis each rule requests its own set of types. All mandatory types must be available on one execution platform. Unmatched optional types declared with `config_common.toolchain_type(..., mandatory = False)` yield `None`.

The [Rust evaluator](../host/src/bzlmod/mod.rs) runs each included file through Starlark and expands `include` in source order. The [selector](../host/src/bzlmod/resolve.rs) discovers versions, selects the highest requested version per module, and traverses the resulting graph again to prune unreachable dependencies. Dependencies with `repo_name = None` can affect versions after a regular dependency introduces that module. They do not add a visible repository name. Compatibility levels are informational, following the [current upstream implementation](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/main/java/com/google/devtools/build/lib/bazel/bzlmod/ModuleFileGlobals.java).

| Option | Behavior |
| --- | --- |
| `--registry URL` | Repeat for ordered registries. Accepts directories, file URLs and HTTP(S). Defaults to the Bazel Central Registry. |
| `--credential_helper [scope=]PATH` | Select a [credential helper](credentials.md) for registry, bootstrap and repository HTTP requests. External Git processes use their own configuration. |
| `--repo_env=NAME[=VALUE]` | Expose a variable to trusted repository rules. Omit the value to inherit it from the caller if set. Rules can write values to generated files. |
| `--download_sha256=URL=SHA256` | Pin a repository download or archive to a verified SHA-256 digest. Repeat for additional URLs. An exact URL match pins the bytes for all mirrors of that download. Conflicts with existing checksums fail resolution. |
| `--offline` | Prevent registry, archive and Git network fetches from the resolver. See [action isolation](execution.md#local-isolation) for separate network controls. |
| `--lockfile_mode read` | Default outside native Agent builds and resolution. Verify available `registryFileHashes` in `MODULE.bazel.lock`. |
| `--lockfile_mode error` | Require pins for all registry metadata fetched. Missing or changed content fails resolution. |
| `--lockfile_mode off` | Ignore lock metadata. Archive integrity checks still apply. |
| `--ignore_dev_dependency` | Exclude root development dependencies and registrations. Non-root development dependencies are always excluded. |
| `--override_module name=DIR` | Use a checkout containing `MODULE.bazel` for discovery and source resolution. |
| `--override_repository name=DIR` | Substitute the root-visible repository directory after version selection. |
| `--platforms LABEL` | Set one target platform for toolchain matching. |
| `--extra_execution_platforms LABELS` | Consider comma-separated execution platforms before registered platforms and the host. |
| `--extra_toolchains LABELS` | Consider comma-separated registrations before the module graph. |

The [registry client](../host/src/bzlmod/registry.rs) handles local paths, SHA-256 pinned tar or ZIP archives, patches and Git checkouts at full commit IDs. Forge verifies SHA-256 integrity pins for [registry overlays](../tests/registry-overlay.py) and installs them before applying patches. Registry data uses `modules/NAME/VERSION/MODULE.bazel` and `source.json`. The client can read the content-addressed repository cache under `--tools/deps/derived/repository_cache`. Forge stores its own downloads and materialized repositories under `--cache/bzlmod`. Keep this cache private. Use trusted module files, registries, archives, patches and toolchains.

Root overrides support `local_path_override`, `single_version_override`, `multiple_version_override`, `archive_override` and `git_override`. Native external BUILD and .bzl files use owner-specific mappings. Inside the action graph a path under `_forge_external/REPO` resolves through the repository roots in the graph dump. Module metadata and registrations participate in analysis snapshot keys. Action keys include the selected providers or executable paths and file content where used.

### Extension surface

The [extension evaluator](../host/src/bzlmod/extension.rs) loads Starlark helpers and groups tags by extension. It implements `module_extension`, `tag_class`, `module_ctx.modules`, `use_repo` aliases, simple repository injection and overrides, `use_repo_rule`, `local_repository`, `http_archive`, `http_file` and generated repositories using `repository_rule`. The `build_file` and `files` attributes of `http_archive` can reference other visible repositories. Forge resolves those labels on demand and includes their file digests in the archive cache key. See the [extension fixture](../tests/extensions.py) for a complete example.

For a single explicit build target, Forge defers repository rules and module extensions until analysis requests their repositories. For a multi-platform extension, this limits file and archive downloads to requested repositories. Custom Starlark repository implementations run on demand too. Forge can re-evaluate the extension when another declared repository is requested. Module sources, target patterns, tests and `mod resolve` can still require eager downloads.

The `http_file` rule exposes `@name//file` and supports `downloaded_file_path` and `executable`. For `http_archive`, local `build_file` and `files` labels refer to the main workspace. Forge copies them into the extracted tree and includes their contents in the cache key.

Extensions can read files with `module_ctx.read` and explicit environment variables with `module_ctx.getenv`. For UTF-8 metadata, `module_ctx.download` accepts a SHA-256 pin or HTTPS metadata under the registry lock policy. The extension can read the downloaded text for the duration of its evaluation. Shared extensions can consult their canonical entry in the lockfile through `module_ctx.facts`. Downloads with `block = False` run synchronously and return a handle with a `wait()` method. A `//pkg:file` label in a tag belongs to the calling module. A default for `attr.label` belongs to the defining module. Repository rules support `ctx.file`, `ctx.read`, `ctx.template`, text patches with `ctx.patch`, pinned `ctx.download` and `ctx.download_and_extract`. File and template inputs participate in invalidation. For text inputs, `ctx.symlink` publishes a regular copy. Authenticated downloads are unsupported. The repository context exposes `ctx.os.name`, `ctx.os.arch`, `ctx.os.environ`, `ctx.getenv` and `ctx.which`. Only explicitly supplied repository variables are visible. Tool lookup uses absolute directories in the repository PATH, defaulting to `/usr/bin:/bin`. The workspace's `.bazelversion` supplies `native.bazel_version` for feature detection. The `ctx.path` helper resolves labels and exposes `exists`, `basename`, `dirname` and `get_child`. The `ctx.watch` method tracks individual file inputs. Local tool discovery can read OS metadata from `/etc/os-release` or `/usr/lib/os-release`. Other absolute host paths remain unsupported.

When a repository rule reads an input label from another repository, Forge resolves its owner and materializes that dependency on demand. For inputs containing invalid UTF-8, `ctx.read` maps each byte to a character in the range U+0000 through U+00FF. Passing this string to `ctx.file` with `legacy_utf8 = False` restores the bytes. This supports stripping a zipapp shebang before extraction. The current `ctx.extract` subset uses `unzip` in the repository sandbox for ZIP files and Python wheels. It accepts an output directory and a `rename_files` mapping and checks the resulting relative paths for collisions. Use `path.readdir()` to list staged children and `ctx.delete` to remove a staged file or directory. SDK archives can contain links to regular files within the extracted root. Forge snapshots their targets and preserves the executable bit.

When an extension declares several repositories, a single-target build saves the Starlark rule and arguments for each one. The first request for a repository runs its rule. This allows rules to read sibling repositories without repeating module selection. `ctx.name` and `ctx.attr.name` expose the canonical extension repository name, and `ctx.original_name` preserves its local name.

To expose a local file mirror inside the sandbox, declare the directory with `--override_repository` and use the exact same absolute path in a `file://` repository variable. For example, `--override_repository=mirror=/data/modules --repo_env=GOPROXY=file:///data/modules` provides read-only access to the mirror. Forge hashes the directory for cache invalidation. An environment variable alone does not grant filesystem access.

For Debian repository inputs, `download_and_extract(type = "deb")` verifies the archive pin and stages the ar members. `ctx.extract` can unpack a staged `data.tar.zst`. It keeps absolute package symlinks inside the extraction root and rejects links that traverse above it. This supports assembling a tree from several packages without running their installation scripts.

The [repository test](../tests/repository.py) also runs `ctx.execute` in an isolated temporary directory with explicit environment values. Module extensions can also stage files with `module_ctx.file` and run commands with `module_ctx.execute`. Commands can read files previously read or watched by the rule. Passing a tool from a resolved external repository as an absolute command argument mounts that repository read-only. Commands can choose a working directory inside the staged tree or a resolved repository. They inherit explicit `--repo_env` variables, with command-specific environment values taking precedence. The evaluator captures the resulting files, stdout, stderr and exit code. Commands cannot assume access to arbitrary host tools, network services or the caller's environment.

Forge does not update Bazel lockfiles, replay recorded extension inputs, check yanked versions or support the complete repository and extension APIs. Module graph inspection skips extension implementations. Shell patch commands, arbitrary Git refs and full Bazel version syntax remain outside the supported subset. Some operations eagerly materialize unused repositories. A missing implementation can prevent native resolution even when the final target does not need that repository.

## Toolchain binding

The [resolver](../host/src/toolchains.rs) reads `register_toolchains` and `register_execution_platforms` in module order. It loads declaration packages, checks target and execution constraints, supports a single platform parent, and chooses the first compatible registration for each type. It supports explicit targets, `:all` and recursive package patterns. Toolchain type names use the repository mapping of the module declaring the rule. Execution constraints can refer to aliases. The host constraints come from the running executable. The resolver accepts `arm64` and `aarch64` for ARM64, and `osx` and `macos` for macOS. The resolver stops expanding registrations once the first eligible platform has bindings for every requested type, including optional types. Execution platform selection does not provide emulation or remote execution.

Starlark rules can declare `toolchains = ["//tools:type"]` and read `ctx.toolchains["//tools:type"]`. A toolchain implementation can return `platform_common.ToolchainInfo` with scalar fields and source executables. The [registration fixture](../tests/bzlmod.py) switches execution platforms, resolves an external toolchain and checks the resulting file. The [provider and platform test](../tests/providers.py) passes a custom provider across Starlark modules and uses a rule transition on `//command_line_option:platforms`. Forge checks constraint-only `target_settings`. Rules can query a declared constraint with `ctx.target_platform_has_constraint(ctx.attr.constraint[platform_common.ConstraintValueInfo])` even when they request no toolchains. Generated executable targets, arbitrary build setting transitions and split transitions remain incomplete. Platform matching does not change all existing `select` branches.

The [transition test](../tests/transitions.py) covers single-configuration rule and attribute transitions over typed build settings. Rules can read label flags, change string lists and pass settings to providers. Local `config_setting(flag_values = ...)` branches are re-evaluated with changed settings. Selects can follow condition aliases across packages, including aliases that choose a target with another select. Constraint settings may declare a default value. A label attribute with a Starlark setting transition exposes a list of targets through `ctx.attr` even for one configuration. Toolchain target settings can use a computed `config_common.FeatureFlagInfo` value when the setting implementation reads only attributes and setting values. Provider-only dependencies can use multiple configurations in a graph. Forge rejects conflicting action-producing variants of the same label. Split transitions and simultaneous changes to the platform and build settings are unsupported.

Rules can also declare named execution groups. Each group resolves its own toolchains on one platform satisfying its `exec_compatible_with` constraints. Optional toolchains are exposed as `None` if no registration matches. Use `ctx.exec_groups["link"].toolchains` to read a named selection. The [execution group test](../tests/exec-groups.py) uses the same type on two platforms and checks the graph for `ctx.actions.run_shell(exec_group = "link", ...)`. The action graph records the group and selected execution platform. The local scheduler still runs commands on the host. Attribute transitions to another execution configuration and automatic execution groups are outside this subset.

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

The JSON fields `mode` and `discovery` distinguish profile-specific behavior from general Starlark evaluation. `mod graph` always runs transitive selection. The Bazel bootstrap keeps the pinned Java classpath and native inputs. Pass `--lockfile_mode=error` or an explicit registry to run transitive selection during that build. The built-in `bazel_tools` metadata follows the bootstrap versions in `.bazelversion`.

### Standalone Linux toolchain

The standalone distribution first evaluates an embedded [bootstrap MODULE.bazel](../host/src/bzlmod/linux/MODULE.bazel) with the Forge Starlark evaluator. A [native extension](../host/src/bzlmod/linux/mod.rs) selects a registered `linux.sysroot` matching the profile, OS and CPU. The extension requires the matching `use_repo` and `register_toolchains` declarations. Rust builds use nine packages from [sysroot.lock](../host/src/bzlmod/linux/sysroot.lock) or [sysroot-arm64.lock](../host/src/bzlmod/linux/sysroot-arm64.lock). These supply dash, CA roots, glibc, Linux headers, GCC runtime support and zlib. The Agent profile retains a larger tool set. The SHA-256 of [debian.lock](../host/src/bzlmod/linux/debian.lock) pins 136 Debian 13 package paths and hashes for x86-64. The [ARM64 lock](../host/src/bzlmod/linux/debian-arm64.lock) pins 135 packages. The bootstrap module also declares the optional Agent source archive and its hash. The upstream checkout stays unchanged.

Rust downloads the packages over HTTPS, verifies SHA-256, extracts the XZ tar members and publishes a complete sysroot by rename. Package maintainer scripts never run. Extraction and selection use neither apt nor a host package database. The Linux namespace exposes the pinned toolchain as read-only `/usr`, its lock as `/var/lib/dpkg/status`, a read-only `/src`, and the two private writable stores at `/tools` and `/cache`. Paths in the action dump are inside this filesystem. The registration, package pins and source appear under `bzlmod.bootstrap` and in `mod resolve`. The package lock replaces host package state in action keys.

The bootstrap implements this specific extension and archive format. Upstream mirrors can retire files. Updating Debian packages requires refreshing the package paths and hashes, updating the module's lock hash and rebuilding the binary. The read-only mounts isolate build inputs from ambient host software. Use trusted sources and storage. This is not a security boundary for hostile projects or a guarantee of byte-identical output across kernels.

### hermetic-llvm

The [bootstrap module](../host/src/bzlmod/linux/MODULE.bazel) declares `bazel_dep(name = "llvm", version = "0.8.28")`, execution and target pairs for Linux and macOS, `use_repo` and `register_toolchains("@llvm_toolchains//:all")`. The [native adapter](../host/src/bzlmod/llvm.rs) checks those directives and selects a matching native pair. It implements the prebuilt path for these four pairs. It does not evaluate arbitrary LLVM extension code, build compiler runtimes from source or implement cross-compilation.

Forge uses [hermeticbuild/hermetic-llvm](https://github.com/hermeticbuild/hermetic-llvm/tree/v0.8.28)'s minimal LLVM 23.1.8 release. The [lock](../host/src/bzlmod/llvm.lock.json) contains the host archives, Darwin extractor packages and Apple SDK. To refresh it, update the version and trusted release integrity in [tools/lock-llvm.py](../tools/lock-llvm.py) together with the bootstrap module, then run `python3 tools/lock-llvm.py`. The script reads the release's minimal toolchain index and MODULE file. Builds only need the resulting lock.

Forge verifies SHA-256 before extraction and publishes the selected distribution atomically under `<tools>/hermetic-llvm`. It records the registration, release, host, archive digests and compiler wrapper digest under `bzlmod.bootstrap.llvm` in the action dump. These inputs affect cache keys. If a registered linker is missing, Forge reports an incomplete installation. Keep the tool directory private.

* On Linux, the minimal LLVM executable is statically linked against musl. The compiler targets GNU/Linux. Standalone Forge mounts LLVM read-only at `/opt/forge/llvm` and uses the pinned Debian headers, glibc, GCC runtime libraries and startup objects. The development launcher uses host headers and runtimes.
* On macOS, Forge downloads Apple's Command Line Tools SDK package directly from Apple and extracts the SDK subset using the pinned hermetic-llvm `pkgutil`. The deployment target is macOS 13, while the prebuilt tools require a **macOS 14 or newer host**. The SDK and tools are downloaded on demand. The binary contains the pins. See [native platform selection](self-hosting.md#native-platform-selection) for isolation limits.

### Native Agent resolution

For the supported [Agent checkout](datadog.md), `build` and `mod resolve //cmd/agent:agent` use `native-agent` mode. Forge checks transitive registry metadata against `MODULE.bazel.lock` by default. These commands bypass the Bazel distribution cache even when it exists. The [Agent adapter](../host/src/adapters/datadog/agent.rs) implements the extension tags needed by this profile.

1. Match `go_sdk.from_file` and `go_deps.from_file` to the same `go.work` and check the `@go_toolchains//:all` registration. Select Go 1.27.5 from the workspace and verify its Linux amd64 archive against a pinned SHA-256. Resolve rules_go, Gazelle and protobuf from the selected registry sources and apply their patches.
2. Build the rules_go builder using its BUILD source list, then build pack, Gazelle, protoc-gen-go and the netcgo standard library. The [workspace reader](../host/src/bzlmod/gowork.go) uses the selected Gazelle distribution's vendored x/mod parser. It records local module paths, selects the highest explicit requirements from workspace modules, applies replacements, and collects checksums from go.sum and go.work.sum. This assumes the workspace already records the necessary indirect requirements.
3. Read the upstream BPF configuration, verify Clang against the extension checksum and select protoc from the protobuf release integrity table. Use the Agent archive declarations to obtain systemd headers, build libseccomp from the overlay BUILD file and compile the CPython shared library. `forge toolchains` reports the BPF registration. The action dump records the resolved Go and BPF tools.
4. Traverse BUILD edges from the requested target. For each missing group of repositories, use the selected SDK's `go mod download -json` in private module caches. Check path, version and h1 checksum before running Gazelle with static import mappings for both local and external modules. Apply the requested patches, publish the repository and resume traversal. The pinned target reaches 448 external Go modules. The Go command builds bootstrap tools only. Forge drives Agent package compilation and linking.

The resolution report includes `agent_toolchain_id`, `agent_tools`, `toolchain_inputs` and `go_repositories`. In a build dump the first three are under `bzlmod`. The repository table lists the original import, effective path, version, checksum and generation options. Tool preparation is serialized per workspace fingerprint. The tools and generated sources are trusted local state after publication.

This profile supports one target configuration. It does not evaluate arbitrary rules_go or Gazelle extensions, implement general Go module version selection from transitive module files or support arbitrary module overrides. Other registrations remain visible in the graph. Use `--prepared-go` only for historical tool snapshots.

### Checking pinned versions

To check both lockfiles offline, the corresponding pinned metadata and archive overrides must be available in the repository cache. A standalone tool kit may lack these files.

```bash
python3 tests/pinned-modules.py ../scratch/bazel ../datadog-agent
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../agent-tools \
    --offline --lockfile_mode=error --cache ../agent-cache -j4
```

At the pinned revisions the test found exact agreement with every registry name/version pair that has a `source.json` pin, 88 for Bazel and 70 for Agent. This check covers version selection. It excludes local and archive overrides and does not certify the contents of every prepared third-party library.
