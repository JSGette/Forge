# Incremental Java builds before packaging improvements

These historical measurements isolate the first incremental javac implementation. [Later tests](packaging.md) include partial JAR and ZIP updates and saves by file replacement.

The target was `//src:bazel` on [master 1d29529090d6](https://github.com/bazelbuild/bazel/tree/1d29529090d6bd00f701a6b752df43e5868f3a63). Each cell gives wall time and maximum observed process-tree PSS, including JVMs and compilers.

| Scenario | Original Forge | Incremental javac | Bazel 9.3.3 |
|---|---:|---:|---:|
| Empty action cache | 134.60 s · 3,145.2 MiB | 131.78 s · 3,033.5 MiB | 763.52 s · 4,984.2 MiB |
| No change | 11.35 s · 29.1 MiB | 0.39 s · 33.8 MiB | 0.84 s · 3,541.9 MiB |
| Comment in Bazel.java | 66.74 s · 3,455.2 MiB | 1.74 s · 297.2 MiB | 0.72 s · 3,560.4 MiB |

By default Forge starts a fresh JVM when recompiling. With `--worker` the first edit including JVM startup took 1.89 s and 290.1 MiB. Three more distinct edits had medians of 0.83 s and 374.0 MiB. The worker exits after 120 idle seconds. The unchanged run used the default mode without a JVM.

## Behavior checks

- The empty cache ran all 42 actions. The repeat reused all 42 results. Compare a fresh graph with `--verify --dump graph.json`.
- After appending a comment, Rattle selected a single-source library. javac produced identical bytes, leaving the other 41 results reusable. Five different edits passed. Restoring the source gave a cache hit.
- In a separate checkout, printing a message to stderr from main took 40.55 s and 1,722.0 MiB to rebuild. Forge compiled one source and repackaged the server and executable. Batch mode printed the new message. The edit was reverted. The main artifact came from a clean checkout.
- In the [two-target Java test](../tests/incremental.sh), a method body change affects the computed result, a constant change forces full compilation and updates a consumer, and removing a method produces a javac error. [Index tests](../tests/index.sh) cover content replacement with unchanged mtime, BUILD.bazel precedence, nested package boundaries and corrupt graphs, indexes and results.

The measurement archive included logs and memory samples. The clean executable weighed 107,359,556 bytes with SHA-256 `b8c2fcaa93ab6af5eb6345d19533e034d0923969b520d147486e4981677d7437`. Batch and server checks passed. Changing the JDK choice in a copy of src/BUILD reduced the graph from 42 to 40 actions and the executable to 83,901,095 bytes.

## Eligibility

The analysis snapshot tracks the Git revision, loaded BUILD and .bzl files, source existence, glob directories, analyzer and engine. Changes invalidate analysis. The index tracks path, device, inode, size, permissions, mtime and ctime. Use a trusted local Linux filesystem. Avoid editing the tree while a build is running. These tests appended comments. At this stage an editor saving by rename could change directory metadata and trigger reanalysis.

For Java binaries, Forge keeps a class archive from before external libraries are merged. The baseline key covers target settings, source lists, tools, other inputs and dependency results. With a matching key Forge compares source hashes and expands affected libraries to their entire `srcs` lists. Shared files can extend the selection. This prototype falls back to full compilation above 64 files or when a group exceeds one third of a target with at least nine sources.

In the measured graph, 1,128 of 2,995 server Java files passed the single-edit precheck based on library structure and annotations. Only Bazel.java was measured. The filter recognizes the processors in this profile. Unknown annotations, ABI changes, ambiguous class ownership, missing baselines and large groups trigger full compilation. An ABI change invalidates the whole Java binary. C++, Rust, protobuf generation and Java plugins retain their original granularity.

## Method

The experiments used the same commit, 4 CPUs, 16 GiB, Debian 13, three concurrent actions and prepared dependencies. The new implementation had its own fresh run and edit series. The earlier Forge and Bazel figures come from the [previous measurements](benchmark.html) under the same limits. Runs were sequential. Unchanged builds and warm worker edits show separate medians of three runs for each metric. All other figures are single measurements. PSS sampling at 20–100 ms can miss brief peaks. Forge used prebuilt dependencies while Bazel compiled more libraries. Full build times include that difference in work.

Run `./benchmarks/incremental.sh` after `./setup.sh` with Python and psutil. The original message-printing experiment was checked separately.
