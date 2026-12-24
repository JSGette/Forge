# Action execution and command reference

These examples use the development driver with a prepared tools directory. The standalone driver resolves the Rust or Agent bootstrap profile before loading BUILD files. Its supported workspaces are narrower.

## Project adapters

The development driver enables the [Bazel source adapter](../host/src/adapters/bazel) and [Datadog Agent adapter](../host/src/adapters/datadog) by default. Choose an allowlist with `--adapters=bazel`, `--adapters=datadog` or `--adapters=bazel,datadog`. Use `--adapters=none` for standard BUILD targets, local Starlark rules and the separate rules_rs language integration. This runtime switch does not remove code from the executable. Changing it invalidates analysis snapshots.

The Bazel adapter supplies the prepared repository layout, Java, native compilation and incremental packaging used to build Bazel itself. The Datadog adapter recognizes `go.work` together with `deps/go.MODULE.bazel`. A separate Go workspace can use the prepared Go tools with `--prepared-go` or an existing `go-tools/builder`. A lone `go.work` no longer requires Go tools. Standalone bootstrap is still limited to its supported Rust and Agent workspaces.

## Building with the core

Run the development driver from a workspace or pass `--src`. The [core integration test](../tests/core.py) contains complete BUILD and Starlark examples.

```bash
./forge build //pkg:pair //pkg:join --src ./project --adapters=none
./forge build //app -c opt --define FLAVOR=green --src ./project --adapters=none
./forge query 'attr("tags", "unit", tests(//:all_tests))' --src ./project --adapters=none
./forge test //:quick //pkg/... --test_tag_filters=unit,-slow --test_env=MODE=ci --src ./project --adapters=none
```

- **Action environment.** For local builds with `--adapters=none`, repeat `--action_env NAME=VALUE` to set defaults for genrules and Starlark commands. A bare name inherits its value from the invoking environment. An unset name clears a previous assignment. A rule’s explicit environment takes precedence. The effective inputs participate in action caching.
- **Temporary outputs.** For local builds with `--adapters=none`, add `--discard_intermediates` to save disk space and reduce memory usage during execution. Forge compresses queued actions in parallel after analysis and expands each action when it becomes ready. Forge keeps each requested result in the cache and releases newly built dependencies after their last consumer finishes. Existing cache hits stay available. Later builds may have to repeat intermediate actions. This option excludes tests, runs, plans and remote services.
- **Sharing temporary files on Linux.** With `--discard_intermediates`, add `--deduplicate_intermediates` to hard-link identical regular files of at least 64 KiB before publishing each temporary result. Forge compares bytes and requires matching permissions and ownership. It skips symbolic links, files with extended attributes and files with existing hard links as replacement targets. Use this only for actions that treat inputs as immutable and do not depend on inode numbers, timestamps or link counts. Requested outputs and existing cache entries are excluded.
- **Build roots.** `//pkg` expands to `//pkg:pkg`. The generic planner resolves root aliases and detects alias cycles. Build labels and patterns are deduplicated and run sequentially, with one result directory printed per successful label. Use `//pkg:all`, `//pkg:*`, `//pkg:all-targets` or `//pkg/...` for declared rules. Recursive discovery skips directory paths listed in `.bazelignore`. Wildcard builds skip manual rules and configuration declarations. Include and exclude patterns in order, e.g. `./forge build --adapters=none -- //... -//vendor/...`. A later explicit label can add a target back. Exclusions affect roots only. A local `filegroup`, `sh_library` or source label can also be a build root. Its result directory preserves workspace-relative paths and can be empty. In the generic planner, building a shell `test_suite` directly collects its executables without running tests. A `sh_binary` can be used as a `genrule` tool. The runfiles tree described below is created only for `run` and `test`. Use `-k` or `--keep_going` to try the remaining roots after a failure. The scheduler still stops on errors within a root. Native Agent setup and `--dump` require one root.
- **Generated files.** Local `genrule` supports `cmd_bash`, `cmd`, multiple outputs, individual output labels and filegroups. Single outputs keep the existing basename layout. Multiple outputs preserve package and relative paths under the result directory. The whole directory is cached locally. Remote caches skip these actions, remote execution rejects them and `run` requires one output.
- **Make variables.** Use `$<`, `$@`, `$(@D)`, `$(SRCS)`, `$(OUTS)`, `$(RULEDIR)`, `$(GENDIR)`, `$(BINDIR)` and the singular and plural forms of `location`, `execpath` and `rootpath`. Use `$$` for a literal dollar. Root paths for generated workspace files omit the Forge output prefix. External runfiles paths remain partial.
- **Configuration.** Package-local `config_setting` supports `define_values`, `values` for `define`, `compilation_mode` and `strip`, and host constraints. A more specific matching condition wins. Incomparable matches with different values fail. A package-local `config_setting` takes precedence over a built-in host condition with the same label, even when declared after `select`. General cross-package configuration dependencies, user-defined build settings and arbitrary transitions remain unsupported. `-c` selects `fastbuild` (default), `dbg` or `opt` for configuration and `$(COMPILATION_MODE)`. It does not change language compiler profiles. `--strip` accepts `always`, `sometimes` (default) or `never` for rule selection. Rules such as rules_go decide when to remove symbols. Repeated `--define NAME=VALUE` sets `$(NAME)` and `ctx.var`.
- **Starlark actions.** Local rules can produce multiple files, expose output groups and define tests. Use `glob(..., allow_empty=False)` to reject empty results.

For compatibility, the parser skips [known obsolete flags](../host/src/obsolete_flags.txt) marked both `DEPRECATED` and `NO_OP` in the pinned [BazelRulesModule](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/main/java/com/google/devtools/build/lib/bazel/rules/BazelRulesModule.java). A trailing equals sign in the list marks a flag that consumes a value. Other unknown flags fail, including unrecognized `--incompatible_*` switches. For `run` and `test` with a target before `--`, remaining arguments pass through unchanged. In `test -- //... -//pkg/...`, they are target patterns.

## Starlark rules and output groups

The [action examples](../tests/starlark-actions.py) cover `attr.output`, `attr.output_list`, `ctx.outputs` and `ctx.actions.declare_file` with an optional sibling. Predeclared files have individual BUILD labels. A rule can return a subset through `DefaultInfo(files=depset(...))`. That subset determines what a consumer sees through the rule label. An explicit file label still selects the named output even when the default set is empty. Private intermediate files stay in the action workspace. A generated file passed through a custom provider is published to the local cache when a downstream command explicitly requests it. It remains outside the default output set. A provider-only rule can have an empty result directory.

Use `ctx.actions.declare_directory` to publish a tree of regular files and directories. The action must create the directory. Forge validates the tree before publication and includes nested files in the local cache digest. Tree outputs cannot contain symlinks or overlap other declared outputs. Pass the tree path as a single argument with `expand_directories = False`. Automatic expansion into individual files is unsupported.

Forge checks that each declared file has one producer. It orders `write`, `expand_template`, `symlink`, `run` and `run_shell` by declared inputs and rejects cycles. All commands of a rule share one scheduler task and cache key. Single-file results use the basename layout. Local results with multiple files preserve package-relative paths under the workspace package directory. They bypass the remote action cache. For `run` on a multi-file rule, set `DefaultInfo(executable=...)`.

Use `ctx.actions.args()` with `add`, `add_all` and `add_joined` for argument lists. Calling `use_param_file("@%s", use_always=True)` creates a private response file for the command. Use `set_param_file_format("multiline")` for one literal argument per line. The default format uses shell quoting. Without `use_always`, Forge uses an inline argument list below 16 KiB.

`ctx.actions.symlink` accepts a declared `target_file` and verifies execute permissions when `is_executable=True`. The output cache stores a copy of the target contents. For links to source files Forge reconstructs the link in consuming action workspaces. For `declare_symlink` outputs, a relative `target_path` must resolve to another file in the declared runfiles tree. Forge rejects absolute paths and paths that escape this tree.

When a rule uses a generated program through `ctx.executable` or `DefaultInfo.files_to_run`, Forge stages that program’s runtime inputs beside the executable under `<executable>.runfiles`. Main-workspace files live in `_main/` and external files live under their canonical repository names. A change to a tool’s runfiles invalidates the consuming command.

`ctx.expand_make_variables` expands `$(NAME)` from `ctx.var` and the supplied substitutions. The common `toolchains` attribute on a rule instance can provide variables via `platform_common.TemplateVariableInfo`. `ctx.expand_location` resolves declared dependencies and predeclared outputs. It supports `short_paths=True` and the singular and plural forms of `location`, `execpath` and `rootpath`. Forge uses eager, deduplicated lists for `depset` and exposes `to_list()`. Use `ctx.attr.src[DefaultInfo].files` or `ctx.files.src` for the dependency's files.

For example, put the following in `generate.bzl`.

```python
def _generate(ctx):
    main = ctx.actions.declare_file("result.txt")
    details = ctx.actions.declare_file("details.txt")
    ctx.actions.write(main, "ready")
    ctx.actions.write(details, ctx.var["COMPILATION_MODE"])
    return [
        DefaultInfo(files = depset([main])),
        OutputGroupInfo(report = depset([details])),
    ]

generate = rule(implementation = _generate)
```

In `BUILD`, use a filegroup to make the report available under a separate label.

```python
load(":generate.bzl", "generate")

generate(name = "example")
filegroup(name = "report", srcs = [":example"], output_group = "report")
```

```bash
./forge build //:example --adapters=none
./forge build //:example --adapters=none --output_groups=report
./forge build //:example --adapters=none --output_groups=+report
./forge build //:report --adapters=none
```

An unprefixed group replaces the default selection. Use `+` or `-` to modify the selection, for example `--output_groups=+report,-default`. The core supports [named groups](../tests/output-groups.py) made of files generated by the current rule. For a rule with named groups, building a predeclared file directly or through an alias selects that file by default. Forge follows the selected commands' declared inputs through grouped dependencies. List files read by Starlark actions in `inputs` or `tools`, even when the command also references their paths in arguments. When a provider forwards a source file or a published output through intermediate rules, Forge stages the declared file for the consuming command and tracks it in the action cache.

Forge still schedules dependencies at rule granularity. Tree artifacts, arbitrary forwarded files in output groups and complete Bazel target objects remain unsupported.

### Rule factories and native toolchains

Rule factories may return implementations that capture module values. Rules can declare subrules with implicit label attributes. Forge binds these dependencies when analyzing the parent and adds the subrule's actions to the parent task. Implicit attribute names must be distinct across subrules on the same rule. A target's `label` exposes the repository, package and name. Named output groups can include both new artifacts and files from dependency providers.

The [C++ feature evaluator](../host/src/cc.star) processes implications, requirements and feature-dependent tool choices. It expands flag groups, per-action environment entries and nested variable sequences. This supports toolchain analysis, including the Linux host compiler used by the Python rules. On Linux, Forge runs compile, archive and link actions from the selected toolchain. The [native C integration test](../tests/cc-native.py) builds a static library and an executable with upstream rules_cc, then changes a header and checks the new result. Link arguments are expanded inline, so large links may hit the system argument limit. See [the provider tests](../tests/providers.py) for the supported cases.

## Workspace options

With `--adapters=none`, Forge reads `.bazelrc` in the workspace selected by `--src` (the current directory by default). With project adapters enabled, use `--workspace_rc` to opt in. Only load trusted files. RC options can configure remote services and credential helpers. Use `--noworkspace_rc` to skip automatic discovery or `--ignore_all_rc_files` to skip all files. Repeat `--bazelrc=FILE` for additional files in order. `--bazelrc=/dev/null` ends that list. Forge does not search for home or system rc files.

```text
common --jobs=4
build --compilation_mode=dbg
build:ci -c opt --define=FLAVOR=green
test:ci --test_env=MODE=ci
try-import %workspace%/local.bazelrc
```

Forge applies `common`, then `build` for builds, tests, runs and configured or action queries, then the matching command section, then command-line options. `--config=ci` expands matching named sections in place, including nested configurations. `--enable_platform_specific_config` adds the host's `linux` or `macos` configuration last when defined. File imports are read in place. Relative paths resolve against the importing file. `try-import` tolerates missing files. Quotes, comments, line continuations and `%workspace%` are supported. Startup options are outside this subset. Workspace selection, cache directories and project adapters must be specified on the command line. See [rc examples](../tests/rc.py).

## Inspect without building

```bash
./forge query 'kind("rust_.*", //:all)' --src . --offline
./forge cquery 'deps(//:forge, 1)' --src . --output=json --offline
./forge aquery 'kind("cargo_build_script", deps(//:forge))' --src . --offline
```

- `query` reads the loader's target graph. It evaluates macros and host selections. It can expand `//pkg:all`, `//pkg:*` and `//pkg/...` over declared rules. Implicit files appear through dependency edges.
- In `query` and loader-backed `cquery`, each referenced output file has kind `generated` and a `generator` edge to its rule. For example, `labels(srcs, //:consumer)` returns the exact file label when the consumer names a single output. `rdeps` can therefore distinguish consumers of different outputs of the same rule.
- `cquery` adds toolchain selections for general Starlark targets. Rust and Go use their adapter's analyzed action graph. A Rust dependency closure may include transitive search paths. Configuration information is limited to the data Forge actually resolves.
- `aquery` returns the analyzed actions as JSON. It can provision dependencies and toolchains. It stops before scheduling compilation. Each action can represent several low-level commands.
- Use `deps(expr[, depth])` for dependencies or `rdeps(universe, expr[, depth])` for reverse dependencies in the transitive closure of a universe. Depth zero selects only starting nodes. `labels(attr, expr)` follows the named dependency attribute. `somepath(from, to)` prints one shortest path in traversal order. `allpaths(from, to)` returns the set of nodes on any matching path.
- Combine operands with `union` (`+`), `intersect` (`^`) or `except` (`-`). Put spaces around operators. Operators are left associative and have equal precedence. Use parentheses for grouping and `set(//a //b)` for a collection of labels or patterns. Nest `kind`, `attr` and `filter` calls to select results. Quote regular expressions containing spaces, commas or parentheses. Output formats are `label`, `label_kind` and `json`.
- Multi-root expressions work with `query` and loader-backed `cquery`. Action queries and language-specific analyzed queries require one buildable root. `tests()` accepts one label or pattern in `query`. See [query examples](../tests/query.py).

```bash
./forge query 'rdeps(//..., //pkg:input, 2)' --src ./project --adapters=none
./forge query 'somepath(//app, //lib:util)' --src ./project --adapters=none
./forge query 'deps(//app) except deps(//lib:util)' --src ./project --adapters=none
```

## Run programs and tests

```bash
./forge run //:forge-dev --src . --offline -- --help
./forge test //:forge-tests --src . --offline --test_filter repeated_updates
./forge test //... --src . --offline --sandbox
```

`run` launches the root executable even on a compilation cache hit. `test` can reuse a previous result. Arguments following `--` retain their spelling. Tests support `sh_test`, `rust_test` and Starlark rules declared with `test=True`. Multiple labels, patterns and nested `test_suite` targets expand to a deduplicated list. Empty suites select the package’s non-manual tests. Suite tags filter direct tests by size and tags, requiring all positive tags. Patterns skip manual targets. An explicit label can still select a manual test. `--test_tag_filters` accepts comma-separated alternatives and minus-prefixed exclusions. Use `--test_env=NAME=VALUE` to set a variable or `--test_env=NAME` to copy it from the driver environment. Tests run sequentially and continue after failures unless `--nokeep_going` is set. Use `query 'tests(//:suite)'` to inspect members and `attr("tags", "unit", ...)` to filter loaded rules. The two test argument flags `--test_arg` and `--test_filter` pass an argument directly to the program. Rust's default test harness interprets a positional argument as a substring filter.

A [Starlark test](../tests/starlark-tests.py) must return `DefaultInfo(executable=...)`. Use `ctx.runfiles(files=..., transitive_files=...)` and its `merge` or `merge_all` methods to assemble runtime files. Pass the result through `DefaultInfo(runfiles=...)`. The generic planner supports sources, generated outputs and files produced by the test itself. A rule can forward a dependency’s runtime files through multiple levels using `ctx.attr.src[DefaultInfo].default_runfiles`, including through nested `filegroup` targets. When a custom provider passes a generated file to `ctx.runfiles`, Forge retains its producing command during output group selection for `run` and `test`.

Shell targets and Starlark executables with runfiles run in a temporary `_main` directory under `RUNFILES_DIR`. Their tree includes source files, `data`, generated files and transitive `sh_library` dependencies. Shell targets inherit runtime files from `sh_binary` and Starlark targets in `data`. Selecting a single output by label includes only that file. Use `$(location :file)` or `$(rootpath :file)` in rule `args` and `env` for a path relative to that directory. Use `$(rlocationpath :file)` with `RUNFILES_DIR`. Plural forms join paths with spaces. Rule `env` overrides `env_inherit` and `--test_env` overrides both. Command-line program arguments stay literal. External repository mappings, runfiles manifests and Rust runfiles trees remain unsupported.

For `sh_test`, a `shard_count` above one sets `TEST_SHARD_INDEX` (zero-based), `TEST_TOTAL_SHARDS` and `TEST_SHARD_STATUS_FILE`. The test must touch that file to acknowledge sharding. Each attempt gets its own `TEST_TMPDIR`. `--runs_per_test=N` repeats all shards with a one-based `TEST_RUN_NUMBER`. Failed executions get up to three attempts for `flaky=True` and one otherwise. Override this limit with `--flaky_test_attempts=1` through `10` or reset it with `default`. These flags accept global counts only. See [the shell integration tests](../tests/runfiles.py).

### Test selection and execution

`--test_size_filters`, `--test_timeout_filters` and `--test_lang_filters` take comma-separated alternatives with optional minus-prefixed exclusions. The filters apply together after expanding suites. Supported languages are `sh` and `rust`.

| Size | Default timeout class | Seconds |
| --- | --- | ---: |
| `small` | `short` | 60 |
| `medium` (default) | `moderate` | 300 |
| `large` | `long` | 900 |
| `enormous` | `eternal` | 3600 |

The rule's `timeout` overrides the class selected by `size`. Use `--test_timeout=30` to set every class to 30 seconds, or `--test_timeout=15,60,-1,-1` to keep the last two defaults. Each attempt receives `TEST_SIZE` and `TEST_TIMEOUT`. Forge stops the test process group on timeout. `--test_sharding_strategy=explicit` uses the declared count, `disabled` runs once per repetition and `forced=N` overrides the count. Multi-shard tests must implement the shard status protocol. If a process fails before acknowledging its shard, Forge applies the usual retry limit and skips caching that attempt. A successful exit without acknowledgment is a protocol error.

### Local test results

Forge stores test results separately from build outputs, under `test-results` in the private cache. Each shard and repetition has a separate entry. The key covers the action, executable, declared inputs, dependencies, test arguments, environment, timeout, sandbox and retry settings. Forge resolves runfiles before cache lookup and uses their paths and contents in the key. The same files are available under `--sandbox`. An unsandboxed test inherits the host environment, so changing an unrelated variable may cause a miss. Changes to undeclared inputs can go undetected. Tag tests that depend on external state with `external` or `no-cache` to bypass reuse.

| Option | Reuse policy |
| --- | --- |
| `--cache_test_results=auto` (default) | Reuse successes for a single requested run. Retry failures and execute repeated runs. |
| `--cache_test_results=yes` or `-t` | Also reuse repeated runs and failed exit statuses. |
| `--cache_test_results=no`, `--nocache_test_results` or `-t-` | Execute each test and invalidate its previous result. |

`--test_output=all` (Forge default) prints test logs on completion or replays cached logs. `errors` prints logs only for failing attempts. `summary` suppresses logs. `streamed` prints live output and bypasses the result cache. Logs can contain sensitive data. Entries include only the final attempt and are written locally with a checksum. Forge skips caching timeouts and logs larger than 1 MiB. See [cache checks](../tests/test-cache.py) and [test option examples](../tests/test-options.py).

Forge releases the build cache lock before launching a program or test. An unsandboxed program can invoke Forge again using the same cache. A single-output `genrule` with `executable = True` produces an executable file for both local and remote execution.

## Local isolation

Linux standalone Rust builds enable `--sandbox` by default. Use `--no-sandbox` to retain only bootstrap isolation. Development builds, the Agent profile and macOS require an explicit `--sandbox`. The action key includes the isolation mode. A persistent Java worker and legacy shell plans cannot run in this mode.

Linux action workers create new user, PID, network and mount namespaces before executing tools. Each sees a private root, a fresh procfs, a writable scratch directory, read-only inputs, dependency results, tools and selected OS paths. The development driver exposes host system directories such as `/usr`. Standalone Linux uses the provisioned system tree. Network isolation applies during actions even when the parent needs network access for provisioning. Tests and programs run in separate work directories with declared input paths. Builds fail if the required namespaces cannot be created.

On macOS the optional Seatbelt profile allows system reads, declared inputs, tools and writes to the action directory. It uses `/usr/bin/sandbox-exec` and still needs native validation. The bootstrap process itself runs outside that profile. Use trusted workspaces, tools and caches. This prototype does not protect against hostile builds.

## Remote action cache

Set `--remote_cache` to reuse outputs across machines while running cache misses locally. This works with `--sandbox` and requires network access. The local cache takes precedence. An explicit `--offline` invocation rejects remote caches. Use a trusted endpoint because a cache can supply executable code.

For local execution, Forge fingerprints the contents and presence of `jdk/bin`, `proto/bin` and `rust/bin` under `--tools` in search order. Changing any of these directories can invalidate cached actions even when a command does not use the changed tool. Keep the tool directories stable during a build. Remote execution uses the worker’s tools.

Both protocols publish single regular files up to 128 MiB and preserve the executable bit. Forge writes the blob to the content-addressable store (CAS) before publishing the action result (AC). Reads validate the output name, byte count and SHA-256 before atomic local publication. A missing result or blob triggers execution. Authentication failures, corrupt data and other service errors fail the build. Forge uses its own action fingerprints. Use a dedicated namespace. Bazel builds of the same target generally have different cache keys.

### gRPC cache

```bash
./forge build //:output --src /path/to/project \
    --remote_cache=grpcs://cache.example.org:443 --remote_instance_name=team/ci \
    --credential_helper='cache.example.org=%workspace%/tools/get-credentials'
```

For a local test server use `--remote_cache=grpc://127.0.0.1:9092`. Plaintext connections expose credentials. The TLS client trusts WebPKI roots and can load a PEM bundle from `SSL_CERT_FILE`. Supply the instance name separately from the endpoint. The default instance is empty. Server configuration determines whether instances share cache entries.

The [gRPC client](../host/src/remote/grpc.rs) calls REAPI v2 `ActionCache.GetActionResult` and `UpdateActionResult`. It uploads the command and action descriptors into CAS. The action salt contains the local Forge key, which includes inputs and toolchain identity. These cache descriptors use an empty input root and are separate from the executable action graph. A cache upload sends output data and descriptors containing labels and output paths. It does not upload the input tree or call `Execution.Execute`.

Blobs up to 3 MiB use `BatchUpdateBlobs` and `BatchReadBlobs`. Larger files use `google.bytestream.ByteStream.Write` and `Read` with 256 KiB upload chunks. Forge buffers the complete file in memory and checks the committed byte count. Each lookup, read or publication has a 60-second timeout. There is no capability negotiation, compressed transfer, resumable upload or automatic gRPC retry. [Credential helpers](credentials.md) can return different metadata for each service.

### HTTP action cache

```bash
./forge build //:output --src /path/to/project --remote_cache https://cache.example.org/forge
```

HTTP(S) uses GET and PUT on `/ac/<key>` and `/cas/<sha256>` under the supplied base URL. The HTTP AC key is the Forge key itself. The gRPC AC key is the digest of the REAPI descriptor. Switching protocols changes the action lookup key.

### Test with bazel-remote

The [integration test](../tests/bazel-remote.py) starts [bazel-remote 2.6.4](https://github.com/buchgr/bazel-remote/releases/tag/v2.6.4) on loopback with required authentication, then checks plaintext and TLS connections with separate local caches. It verifies executable permissions, empty files, a 5 MiB transfer and instance separation. The optional second command runs a Rust test twice with the standalone Linux driver and an existing toolchain from the [self-build test](self-hosting.md). Both commands require Python 3 and OpenSSL.

```bash
python3 tests/bazel-remote.py /path/to/bazel-remote
python3 tests/bazel-remote.py /path/to/bazel-remote dist/forge /path/to/standalone-work
```

## Remote execution

```bash
./forge build //:output --src /path/to/project \
    --remote_executor grpcs://worker.example.org:443 --remote_instance_name demo
```

The [client](../host/src/remote/executor.rs) supports graphs consisting of single-output native `genrule` actions. It uploads SHA-256 Merkle directories, commands, actions and file data via REAPI v2 `BatchUpdateBlobs`. It waits for the final `Execution.Execute` operation and reads the declared output via `BatchReadBlobs` or ByteStream. The worker image must supply `/bin/bash` and required shell tools. Inputs are limited to 3 MiB per file. The gRPC decoder uses its default 4 MiB limit per message. The timeout is five minutes per action. Forge rejects an unsupported action instead of silently executing it locally.

Only configure endpoints you trust. Remote execution sends source files and commands to the configured endpoint. Use TLS outside a private test network. Explicit offline mode rejects remote services. The worker controls remote isolation. Local `--sandbox` and remote execution are mutually exclusive. Use [credential helpers](credentials.md) for cache, CAS and Execution services. Worker image selection, automatic retries and resuming interrupted streams are unsupported. The integration test uses a local worker and the upstream Protobuf definitions. Production service interoperability remains unverified.

### Protocol test

Use checkouts of [remote-apis](https://github.com/bazelbuild/remote-apis) and [googleapis](https://github.com/googleapis/googleapis) with the following commands in a Python virtual environment.

```bash
python3 -m pip install grpcio grpcio-tools googleapis-common-protos
gen=$(mktemp -d)
python3 -m grpc_tools.protoc -I../remote-apis -I../googleapis --python_out="$gen" \
    build/bazel/semver/semver.proto build/bazel/remote/execution/v2/remote_execution.proto
PYTHONPATH="$gen" python3 tests/remote.py
```

The test checks credential metadata, decodes HTTP and gRPC cache entries, checks missing blobs, rejects corruption and permission errors and runs two dependent shell actions in fresh directories.
