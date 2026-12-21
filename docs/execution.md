# Action execution and command reference

These examples use the development driver with a prepared tools directory. The standalone driver resolves the Rust or Agent bootstrap profile before loading BUILD files. Its supported workspaces are narrower.

## Inspect without building

```bash
./forge query 'kind("rust_.*", //:all)' --src . --offline
./forge cquery 'deps(//:forge, 1)' --src . --output=json --offline
./forge aquery 'kind("cargo_build_script", deps(//:forge))' --src . --offline
```

- `query` reads the loader's target graph. It evaluates macros and host selections. It can expand `//pkg:all`, `//pkg:*` and `//pkg/...` over declared rules. Implicit files appear through dependency edges.
- `cquery` adds toolchain selections for general Starlark targets. Rust and Go use their adapter's analyzed action graph. A Rust dependency closure may include transitive search paths. Configuration information is limited to the data Forge actually resolves.
- `aquery` returns the analyzed actions as JSON. It can provision dependencies and toolchains. It stops before scheduling compilation. Each action can represent several low-level commands.
- Use one root expression with an optional `deps(label[, depth])` and outer `kind("regex", ...)` or `filter("regex", ...)` filters. Patterns are supported by the loader queries. Action queries require a single buildable root. Output formats are `label`, `label_kind` and `json`. Regular expressions match Forge kind names or full labels. Set algebra, arbitrary nesting, reverse dependency queries and Bazel's complete configuration graph are outside this subset.

## Run programs and tests

```bash
./forge run //:forge-dev --src . --offline -- --help
./forge test //:forge-tests --src . --offline --test_filter repeated_updates
./forge test //... --src . --offline --sandbox
```

Forge executes the root binary after compilation, including on a local cache hit. Arguments following `--` retain their spelling. Tests support `sh_test` and `rust_test`. Patterns run each matching test sequentially and report failures after all matching targets have run. The two test argument flags `--test_arg` and `--test_filter` pass an argument directly to the program. Rust's default test harness interprets a positional argument as a substring filter. Test result caching, suites, sharding, retries and complete runfiles trees are pending.

## Local isolation

Linux standalone Rust builds enable `--sandbox` by default. Use `--no-sandbox` to retain only bootstrap isolation. Development builds, the Agent profile and macOS require an explicit `--sandbox`. The action key includes the isolation mode. A persistent Java worker and legacy shell plans cannot run in this mode.

Linux action workers create new user, PID, network and mount namespaces before executing tools. Each sees a private root, a fresh procfs, a writable scratch directory, read-only inputs, dependency results, tools and selected OS paths. The development driver exposes host system directories such as `/usr`. Standalone Linux uses the provisioned system tree. Network isolation applies during actions even when the parent needs network access for provisioning. Tests and programs run in separate work directories with declared input paths. Builds fail if the required namespaces cannot be created.

On macOS the optional Seatbelt profile allows system reads, declared inputs, tools and writes to the action directory. It uses `/usr/bin/sandbox-exec` and still needs native validation. The bootstrap process itself runs outside that profile. Use trusted workspaces, tools and caches. This prototype does not protect against hostile builds.

## HTTP action cache

```bash
./forge build //:output --src /path/to/project --remote_cache https://cache.example.org/forge
```

The client uses GET and PUT on `/ac/<key>` and `/cas/<sha256>`. It uploads regular single-file results up to 128 MiB, preserves executability and writes a protobuf `ActionResult` after the CAS upload. Reads validate the declared output name, digest and byte count before publishing to local storage. Missing blobs trigger execution. Errors and digest mismatches fail the invocation. Forge uses private action keys. Sharing the same protocol with Bazel does not imply matching keys. Use a dedicated namespace and a trusted server. The server can supply executable code.

## Remote execution

```bash
./forge build //:output --src /path/to/project \
    --remote_executor grpcs://worker.example.org:443 --remote_instance_name demo
```

The [client](../host/src/remote/executor.rs) supports graphs consisting of single-output native `genrule` actions. It uploads SHA-256 Merkle directories, commands, actions and file data via REAPI v2 `BatchUpdateBlobs`. It waits for the final `Execution.Execute` operation and reads the declared output via `BatchReadBlobs`. The worker image must supply `/bin/bash` and required shell tools. Inputs are limited to 3 MiB per file. The gRPC decoder uses its default 4 MiB response limit. The timeout is five minutes per action. Forge rejects an unsupported action instead of silently executing it locally.

Only configure endpoints you trust. Remote execution sends source files and commands to the configured endpoint. Use TLS outside a private test network. Explicit offline mode rejects remote services. The worker controls remote isolation. Local `--sandbox` and remote execution are mutually exclusive. Use [credential helpers](credentials.md) for the HTTP cache, CAS and Execution services. There is no ByteStream transfer, worker image selection, gRPC retry or reconnect support. The integration test uses a local worker and the upstream Protobuf definitions. Production service interoperability remains unverified.

### Protocol test

Use checkouts of [remote-apis](https://github.com/bazelbuild/remote-apis) and [googleapis](https://github.com/googleapis/googleapis) with the following commands in a Python virtual environment.

```bash
python3 -m pip install grpcio grpcio-tools googleapis-common-protos
gen=$(mktemp -d)
python3 -m grpc_tools.protoc -I../remote-apis -I../googleapis --python_out="$gen" \
    build/bazel/semver/semver.proto build/bazel/remote/execution/v2/remote_execution.proto
PYTHONPATH="$gen" python3 tests/remote.py
```

The test checks credential metadata, decodes HTTP cache entries, rejects a corrupt blob and runs two dependent shell actions in fresh directories.
