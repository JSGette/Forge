# Incremental Bazel packaging

These measurements predate the [Rust migration](rust.md). Forge built `//src:bazel` from the original BUILD files at [master 1d29529090d6](https://github.com/bazelbuild/bazel/tree/1d29529090d6bd00f701a6b752df43e5868f3a63). An edit to `Bazel.main` preserving the signature took a median of **3.67 s with Forge and 14.39 s with Bazel 9.3.3**. The first such edit in the previous Forge implementation took 40.55 s and 1,722 MiB PSS because it repackaged the entire server after javac.

## Measurements

| Scenario | Forge, s | Bazel, s | Forge peak PSS, MiB | Bazel peak PSS, MiB |
|---|---:|---:|---:|---:|
| Empty action cache | 127.61 | 763.52 | 3,139.1 | 4,984.2 |
| No change | 0.425 | 0.842 | 33.9 | 3,541.9 |
| Comment in Bazel.java | 1.383 | 0.718 | 291.9 | 3,560.4 |
| Method body edit | 3.671 | 14.392 | 297.5 | 2,606.5 |

This series measured all Forge scenarios and both builders' method edits. The other three Bazel rows come from the [earlier series](incremental.md) on the same commit. Unchanged builds and body edits use separate medians of three measurements for time and peak memory. Empty-cache and comment tests each ran once. With `--worker`, three further comment edits had medians of 0.795 s and 380.0 MiB. The first run including JVM creation took 1.662 s.

Each body edit inserted `System.err.println` with a distinct marker. Timing stopped when the build command exited. We ran each resulting binary with `--batch … version`. All six printed the expected marker. Both source copies were restored.

| Marker on stderr | Forge, s | Bazel, s | Forge peak, MiB | Bazel peak, MiB |
|---|---:|---:|---:|---:|
| forge body probe | 3.5749 | 15.3222 | 297.49 | 2,506.14 |
| forge body probe number 2 | 4.5138 | 14.3915 | 299.03 | 2,606.48 |
| forge body probe number 3 | 3.6713 | 13.0746 | 291.82 | 2,680.94 |

Two series shared the same caches. Between the first edit and the remaining two, we restored the source and restarted and warmed the Bazel server. Forge ran without `--worker`. We sampled /proc every 50 ms for body edits, 100 ms for full builds and 20 ms otherwise. PSS covered build processes, the Bazel server, JVMs and descendants. Brief peaks could escape sampling.

The host ran Debian 13 on x86-64 with 4 CPUs, 16 GiB and up to three concurrent actions. Tools and dependencies were prepared. The OS page cache was retained. Bazel used its default sandbox and persistent server. Forge used a shared Java classpath and grouped actions without sandboxing. The amount of work differed. These results apply to the measured configuration and edits.

## What Forge reused

Saving by rename can change directory timestamps. Forge compares entry names and types with the previous snapshot. If they match, BUILD analysis stays valid and the edited source is checked independently. All three measured edits reused the analysis and 37 of 42 action results.

1. JavaDelta compiles one source and checks class membership and signatures. Forge replaces class entries in two JARs and recalculates offsets. ABI changes require a full Java target compile.
2. [The archive planner](../host/src/adapters/bazel/archives.rs) selects groups of 128 entries inside the server JAR. The [ZIP adapter](../host/src/adapters/bazel/archives.rs) preserves a DEFLATE stream with independent compression boundaries. Changing one class recompressed one of 454 groups and the central directory. zlib combines group CRCs into the JAR CRC.
3. A regular graph action recomputes the installation key. Forge then updates the ZIP and executable. For the first edit, the Java action took 1.27 s, packaging 0.74 s and executable assembly 0.64 s. Each new key still writes full results to disk.

On the first build PackageZipper took 17.43 s. Preparing blocks added 3.32 s. For the first edit, upstream ZIP size was 86,874,727 bytes and segmented ZIP size was 87,782,954 bytes (+1.05%). The outer compressed stream differs. The ZIP format and uncompressed entry data are preserved.

## Checks and limitations

- [PackageZipper comparison](../benchmarks/check_package.py) uses the same inputs including JDK and native libraries. Names, order and uncompressed SHA-256 matched for all 358 entries in the upstream, incremental and executable-embedded archives, including A-server.jar and install_base_key. Identical segmentation gave byte-identical full and incremental archives. The first edited archive had SHA-256 `d456a00d0cf3e9508a1130909e347e006d9677c6fa9dbbb747c4acff76e808bb`.
- The clean executable weighed 108,268,016 bytes with SHA-256 `589436850b6d76fca1c6e01f65e6c469538f892e772a4939484af9ced2995dcb`. Batch, server and JDK selection tests passed. The variant without a JDK used 40 actions instead of 42 and weighed 84,809,555 bytes.
- This optimization requires the tested ZIP32 profile and PackageZipper version. Changes to other resources, incompatible commands, missing verified baselines and unsupported archive structures trigger full packaging. The cache requires trusted inputs. `--verify` refreshes analysis and hashing while allowing matching results.
- Follow the [benchmark guide](../benchmarks/README.md). `./benchmarks/incremental.sh` performs one edit and verifies archives. `./benchmarks/run.sh` makes three consecutive edits per builder.
