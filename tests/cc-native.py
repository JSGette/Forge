"""Integration with upstream rules_cc and the system C compiler on Linux."""
import argparse
import ctypes
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser()
parser.add_argument("--cache", type=Path)
parser.add_argument("--offline", action="store_true")
parser.add_argument("--lockfile", type=Path)
args = parser.parse_args()
forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as work:
    src = Path(work) / "src"
    src.mkdir()
    (Path(work) / "tools").mkdir()
    (src / ".bazelversion").write_text("9.4.0\n")
    (src / "MODULE.bazel").write_text("""
module(name="example")
bazel_dep(name="rules_cc",version="0.2.27")
bazel_dep(name="apple_support",version="2.14.0")
bazel_dep(name="bazel_features",version="1.59.0")
bazel_dep(name="bazel_skylib",version="1.9.2")
bazel_dep(name="platforms",version="1.1.0")
bazel_dep(name="protobuf",version="35.1")
single_version_override(module_name="rules_cc",version="0.2.27")
""")
    if args.lockfile:
        (src / "MODULE.bazel.lock").write_bytes(args.lockfile.read_bytes())
    (src / "BUILD").write_text("""
load("@rules_cc//cc:defs.bzl","cc_library","cc_binary","cc_shared_library")
cc_library(name="lib",srcs=["sum" + select({"@@//:linux_arm64":".c","@@//:linux_x86_64":".c","@@//:macos_x86_64":".other"})],hdrs=["sum.h"],linkstatic=True,alwayslink=True)
cc_shared_library(name="shared", deps=[":lib"], shared_lib_name="libsum.so")
cc_binary(name="run",srcs=["main.c"],deps=[":lib"], linkopts=["-static"])
""")
    (src / "sum.c").write_text('#include "sum.h"\nint sum(int a,int b){return a+b+OFFSET;}\n')
    (src / "main.c").write_text('#include "sum.h"\n#include <stdio.h>\nint main(void){printf("%d\\n",sum(4,8));return 0;}\n')
    cmd = [forge, "build", "//:run", "--src", src, "--cache", args.cache or Path(work) / "cache",
           "--tools", Path(work) / "tools", "--adapters=none", "--ignore_all_rc_files"]
    if args.offline:
        cmd.append("--offline")
    for offset in (0, 7):
        (src / "sum.h").write_text(f"#define OFFSET {offset}\nint sum(int a,int b);\n")
        out = Path(subprocess.check_output(cmd, text=True).strip())
        assert subprocess.check_output([out / "run"], text=True).strip() == str(12 + offset)
    cmd[2] = "//:shared"
    shared = Path(subprocess.check_output(cmd, text=True).strip())
    library = ctypes.CDLL(str(shared / "libsum.so"))
    library.sum.argtypes = [ctypes.c_int, ctypes.c_int]
    library.sum.restype = ctypes.c_int
    assert library.sum(4, 8) == 19
print("Native C compile, archive, static and shared links, and header invalidation passed")
