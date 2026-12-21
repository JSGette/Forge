"""Refresh Forge's native slice of hermetic-llvm from an authenticated BCR archive."""
import ast
import base64
import hashlib
import io
import json
from pathlib import Path
import re
import tarfile
import urllib.request

VERSION = "0.8.28"
INTEGRITY = "sha256-iCulRlDk7YfSb7YHYVmZulVls93ouqZf1Iw6z+e7C6o="
base = f"https://github.com/hermeticbuild/hermetic-llvm/releases/download"
url = f"{base}/v{VERSION}/hermetic-llvm-v{VERSION}.tar.gz"
archive = urllib.request.urlopen(url).read()
if hashlib.sha256(archive).digest() != base64.b64decode(INTEGRITY.removeprefix("sha256-")):
    raise ValueError(f"Incorrect digest for {url}")
with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
    prefix = f"hermetic-llvm-{VERSION}/"
    index = json.load(tar.extractfile(prefix + "extensions/llvm_toolchain_minimal_index.json"))
    module = tar.extractfile(prefix + "MODULE.bazel").read().decode()
llvm = index["default_prebuilt_llvm_version"]
release = index["latest_by_llvm_version"][llvm]
extras = ast.literal_eval(re.search(r"TOOLCHAIN_EXTRAS_SHA256 = (\{.*?\})", module, re.S)[1])
version = re.search(r'TOOLCHAIN_EXTRAS_VERSION = "(.+?)"', module)[1]
sdk = re.search(r"osx.from_archive\((.*?)\n\)", module, re.S)[1]
fields = {kw.arg: ast.literal_eval(kw.value) for kw in ast.parse(f"archive({sdk})").body[0].value.keywords}
pins = dict(module=VERSION, integrity=INTEGRITY, version=llvm, release=release, hosts={})
for host in ["linux-amd64-musl", "linux-arm64-musl", "darwin-amd64", "darwin-arm64"]:
    info = dict(compiler=index["releases"][release][host])
    if host.startswith("darwin"):
        info["extras"] = dict(
            url=f"{base}/prebuilts-extras-{version}/toolchain-extra-prebuilts-{version}-{host}.tar.zst",
            sha256=extras[host],
        )
    pins["hosts"][host] = info
pins["sdk"] = dict(url=fields["urls"][0], sha256=fields["sha256"], prefix=fields["strip_prefix"])
dest = Path(__file__).resolve().parents[1] / "host/src/bzlmod/llvm.lock.json"
dest.write_text(json.dumps(pins, indent=2) + "\n")
