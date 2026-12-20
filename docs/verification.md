# First build from BUILD files

This historical report predates the file index. See [Rust host verification](rust.md) for a later build.

At the time of the test, `git ls-remote https://github.com/bazelbuild/bazel.git refs/heads/master` returned [1d29529090d6bd00f701a6b752df43e5868f3a63](https://github.com/bazelbuild/bazel/tree/1d29529090d6bd00f701a6b752df43e5868f3a63). Both source checkouts remained clean. The host ran Debian 13.7 on Linux x86-64 with 4 CPUs and 16 GiB RAM.

## Measurements

We ran `setup.sh` in a separate Forge directory with no handwritten Build file, rules directory, previous outputs or action cache. Some tool downloads already existed in the sibling directory. Timings exclude provisioning.

```bash
time ./forge build //src:bazel --dump graph.json
time ./forge //src:bazel
```

| Run | Time | Executed | Cached |
|---|---:|---:|---:|
| [Empty cache](logs/clean.log) | 144.752 s | 42 | 0 |
| [Repeat](logs/warm.log) | 16.424 s | 0 | 42 |

The loader visited 287 packages and 13 local .bzl modules. The JSON contained 6,234 nodes, including 4,513 source files, 108 external labels and 1,220 `java_library` targets. The [action graph](graph.txt) came from these data. Repeat time included parsing packages and verifying input and output checksums. Each row represents one run.

The first executable weighed 107,363,802 bytes and reported `11.0.0-pre.master-1d29529090d6`. SHA-256 was `bc755d2dc422389deace9c0f19069997b4456048211f2dffbb3aa09ff940244c`. Reusing the cache returned identical bytes.

A second installation with a separate Rust toolchain and a partially copied cache produced identical graph JSON but different binary bytes. It reused 35 of 42 actions. The ZIP entries `A-server.jar` and `install_base_key` differed. Inside the JAR the difference was `main/native/librust_ffi.so`. The [second smoke test](logs/second-smoke.log) passed. Bit-for-bit reproducibility across environments remains open.

## Checks

- [Engine tests](../tests/engine.sh) cover shared dependencies, change pruning, cache corruption, edits during execution and graph errors.
- [Frontend tests](../tests/frontend.sh) create a different project with output `//src:bazel`. Changes to a macro and a glob change the output. Nested packages are excluded. Cycles and missing targets fail.
- [The master test](../tests/master.sh) changes only `("", "_jdk_minimal")` to `("", "_nojdk")` in a copy of `src/BUILD`. The [log](logs/master.log) shows five of 40 actions ran in the second build. The `package_zip` dependency changed, `embedded_tools/jdk/bin/java` disappeared and size dropped from 107,359,744 to 83,901,283 bytes. This ran in the second directory.
- After Forge exited, the built Bazel passed a [batch test](logs/smoke.log) covering version, query and two builds of a custom Starlark rule with different inputs. The [server test](logs/daemon.log) confirmed the same PID across two info requests separated by a genrule build.
- In a clean upstream checkout the resulting executable ran [query //src:bazel](logs/query.log) with `--lockfile_mode=off`. This checked the finished program independently. Its output never supplied Forge's graph.

The full upstream Bazel test suite and a self-build using the resulting Bazel were not run.
