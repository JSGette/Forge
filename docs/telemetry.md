# Build telemetry

The [Rust host](../host/src/telemetry/mod.rs) owns a trace for each instrumented invocation. Module resolution, analysis, execution, snapshot reuse and individual actions share its trace ID. Each action has a span ID. Failures after argument parsing produce error status on the invocation and the active phase. Completed action failures also carry error status. Enable any of the following outputs to collect telemetry.

```bash
mkdir -p ../reports
./forge build //cmd/agent:agent --src ../datadog-agent --tools ../scratch \
    --cache ../agent-cache -j4 \
    --trace ../reports/trace.json --profile ../reports/profile.json \
    --log-json ../reports/logs.jsonl \
    --build_event_json_file ../reports/events.jsonl \
    --build_event_binary_file ../reports/events.bin
```

| Output | Format | Correlation fields |
| --- | --- | --- |
| `--trace FILE` | OTLP/HTTP JSON trace request | `traceId`, `spanId`, `parentSpanId` |
| `--profile FILE` | Chrome Trace Event JSON, loadable in Perfetto | `args.trace_id`, `args.span_id`, `args.parent_span_id` |
| `--log-json FILE` | JSON Lines with time, level, category and message | `trace_id`, `span_id` |
| `--build_event_json_file FILE` | Bazel Build Event Protocol JSON Lines | `buildMetadata.metadata` |
| `--build_event_binary_file FILE` | Length-delimited `build_event_stream.BuildEvent` protobufs | Same metadata as JSON |

The root span has a unique `forge.invocation_id` and an allowlist of `forge.flags.*` attributes, including job count, linker policy, verification, worker mode, profiling, platforms, registry count, offline mode and lock policy. Neither the full command line nor the environment is recorded. A valid version-00 W3C `TRACEPARENT` environment variable supplies the upstream trace ID and parent span ID. The host generates fresh IDs otherwise. Sampling and baggage propagation are outside the current implementation.

Logs include invocation, phase, module, toolchain, analysis, scheduler, executor, cache, stdout and stderr categories. Each tool stream is copied to the terminal on stderr, with up to 256 KiB captured per stream per action. Treat reports as potentially sensitive. Build output and diagnostics can contain paths, arguments, URLs or secrets. Use separate output paths outside the source tree. No collector is contacted unless an endpoint is configured.

The profiler shows elapsed spans on logical action lanes. It does not sample CPU stacks or measure heap allocation. A cache hit emits a short action span with `forge.cache.hit=true`. The timeline and invocation flags are independent of action content keys. Forge writes `--log-json` as events arrive. Trace, timeline, OTLP and build event exports are buffered until the command ends. Abrupt termination can lose buffered events.

For executed subprocesses, Forge reads `wait4` counters into the action span. These include user and system CPU time in microseconds, peak RSS in bytes, input and output blocks, minor and major faults and voluntary and involuntary context switches. Peak RSS is a per-process statistic. Summing action peaks cannot recover concurrent build memory use. Block counts depend on the kernel and filesystem cache.

## Collectors

```bash
./forge build //src:bazel \
    --otel-endpoint http://127.0.0.1:4318 \
    --bes_backend grpc://127.0.0.1:8980 --bes_project_id demo
```

The HTTP exporter posts OTLP JSON to `/v1/traces` and `/v1/logs` under the supplied base URL. Forge sends each request in process using ureq with a 20-second timeout. The [BES client](../host/src/telemetry/bes.rs) sends the build tool stream through `google.devtools.build.v1.PublishBuildEvent/PublishBuildToolEventStream`. It supports plaintext gRPC and `grpcs://` with native certificate roots. It checks every acknowledgement against the stream ID and sequence number, including the final component stream marker. The gRPC exchange has a 60-second timeout.

Build events include start, metadata, action completion and finish. The keys `OTEL_TRACE_ID` and `OTEL_SPAN_ID` identify the invocation. For an action, read `id.actionCompleted.primaryOutput` as a Forge action ID and look up `forge.action.ID.span_id` in the metadata map. The trace contains the same ID in `forge.action.id`. The action label is in `forge.action.label`.

Use [credential helpers](credentials.md) to add gRPC metadata to BES. OTLP export does not use this flag. The root span records whether a helper was configured.

This is a subset of BEP and BES. Publication happens after the build. There is no separate lifecycle RPC, incremental streaming during execution, retry queue, artifact uploader or full Bazel UI event set. Server compatibility depends on those requirements. A failed exporter makes an otherwise successful command return an error. Cached outputs remain available. Exporters run sequentially, so a failed sink can prevent later publication. A build failure remains the primary error.

## Verification

`python3 tests/telemetry.py` uses only the Python standard library. It checks the HTTP requests, the trace tree, log and profile links, BEP identifiers, cache reuse, execution failure and analysis failure.

To also verify the gRPC stream, generate a descriptor set from checkouts of [googleapis](https://github.com/googleapis/googleapis) and [Bazel](https://github.com/bazelbuild/bazel). The test accepts the path as an optional argument. It parses the OTLP messages with OpenTelemetry schemas, decodes both the binary event file and the streamed events with the upstream schemas and checks rejection of an invalid acknowledgement.

```bash
python3 -m pip install grpcio grpcio-tools opentelemetry-proto
python3 -m grpc_tools.protoc -I../googleapis -I../scratch/bazel \
    --include_imports --descriptor_set_out=/tmp/forge-events.pb \
    google/devtools/build/v1/publish_build_event.proto \
    src/main/java/com/google/devtools/build/lib/buildeventstream/proto/build_event_stream.proto
python3 tests/telemetry.py /tmp/forge-events.pb
```
