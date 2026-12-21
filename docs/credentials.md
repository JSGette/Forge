# Credential helpers

Forge supports the [credential helper protocol](https://github.com/EngFlow/credential-helper-spec) used by [Bazel](https://github.com/bazelbuild/bazel/blob/1d29529090d6bd00f701a6b752df43e5868f3a63/src/main/java/com/google/devtools/build/lib/authandtls/AuthAndTLSOptions.java). Pass the flags directly to Forge. The following example uses two existing executables.

```bash
./forge build //:output --src /path/to/project \
    --registry=https://registry.example.org \
    --remote_cache=https://cache.example.org/team \
    --credential_helper='*.example.org=%workspace%/tools/get-credentials' \
    --credential_helper=cache.example.org=/opt/bin/cache-credentials \
    --credential_helper_timeout=10s --credential_helper_cache_duration=30m
```

The cache uses `/opt/bin/cache-credentials`. The registry uses the project's `tools/get-credentials`. Only run helpers from trusted sources. A workspace-relative helper runs with your host permissions.

## Selection and lifetime

- Repeat `--credential_helper=[scope=]PATH`. An exact host wins, followed by the longest matching `*.domain` suffix, then an unscoped default. A wildcard covers the domain itself and its subdomains. The last definition of the same scope wins. Matching ignores case, scheme and port. Use ASCII DNS names or punycode.
- Use an absolute executable path, a command name on the caller's PATH or a path starting with `%workspace%/`. The workspace is the source root, or the invocation directory for embedded sources. Forge checks executables on startup.
- The timeout defaults to 10 seconds. The default cache lifetime is 30 minutes. Use an integer followed by `ns`, `us`, `ms`, `s`, `m`, `h` or `d`. Setting the lifetime to `0` disables caching for replies without an explicit expiry. The older `--experimental_credential_helper` prefix works for all three options.
- Forge keeps responses in memory per request URI for the duration of one invocation. An explicit `expires` overrides the default lifetime. A past expiry prevents reuse. An authenticated HTTP 401 invalidates that entry and triggers one retry with fresh credentials. A helper failure aborts the request. gRPC calls have no automatic authentication retry.

## Wire format

Forge runs the executable with one argument, `get`, in the workspace with the client's environment. It writes one JSON object to stdin and closes the pipe.

```json
{"uri":"https://registry.example.org/modules/example/1.0/MODULE.bazel"}
```

The helper writes one JSON object to stdout and exits successfully. Header values are arrays of strings. Both fields are optional. Use an RFC 3339 timestamp for expiry and return `{}` for an anonymous request.

```json
{"headers":{"Authorization":["Bearer example"],"X-Tag":["one","two"]},"expires":"2030-01-02T03:04:05Z"}
```

Forge rejects responses over 1 MiB, invalid JSON, malformed headers and unsafe transport headers such as `Host` and `Content-Length`. It discards helper stderr. Helper output stays out of command arguments, action keys and telemetry. The trace records only the boolean `forge.flags.credential_helper` for this option. Keep credentials out of URLs and ordinary build output.

## Network coverage

| Client | URI sent to the helper |
| --- | --- |
| Forge bootstrap, Bzlmod registry requests and repository downloads | Full HTTP(S) URL. Each redirect selects credentials again. HTTPS downgrades are rejected. |
| HTTP action cache and CAS | Configured cache base URL without a trailing slash. Cache redirects are disabled. |
| gRPC action cache | `https://AUTHORITY/build.bazel.remote.execution.v2.ActionCache` |
| gRPC CAS and large blob transfers | `https://AUTHORITY/build.bazel.remote.execution.v2.ContentAddressableStorage` and `https://AUTHORITY/google.bytestream.ByteStream` |
| Remote execution | `https://AUTHORITY/build.bazel.remote.execution.v2.Execution` plus the CAS services above |
| Build Event Service | `https://AUTHORITY/google.devtools.build.v1.PublishBuildEvent` |

**Use HTTPS and `grpcs://` for secrets.** The gRPC service URI passed to the helper always starts with `https://`, even for a plaintext `grpc://` endpoint. Plaintext connections expose headers on the network. A default helper receives every matching request URI, including redirected destinations. Scope helpers narrowly and check the URI inside the helper.

The standalone Linux driver runs helpers outside the build root. A private socket connects the driver to the host helper process. Remote execution workers can request credentials for the configured authority. Local actions receive no credential socket. This does not isolate a malicious workspace or protect secrets printed by build scripts.

Forge does not read these settings from `.bazelrc`, implement Bazel's other credential providers, inject credentials into external Git, Go or Cargo subprocesses, or apply them to OTLP exports. gRPC supports textual metadata only. For tests see [HTTP and redirects](../tests/credentials.py), [standalone isolation](../tests/credentials-standalone.py), [REAPI](../tests/remote.py), [authenticated bazel-remote](../tests/bazel-remote.py) and [BES](../tests/telemetry.py).
