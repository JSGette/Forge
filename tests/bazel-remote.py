"""Integration with a local bazel-remote binary. Requires openssl and Python 3."""
import base64
import hashlib
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

forge = Path(__file__).resolve().parents[1] / "forge"
server = Path(sys.argv[1]).resolve(strict=True)


def certificate(root):
    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=root, check=True, stderr=subprocess.PIPE)

    openssl("req", "-x509", "-nodes", "-newkey", "rsa:2048", "-keyout", "ca.key",
            "-out", "ca.pem", "-days", "1", "-subj", "/CN=Forge Test CA")
    openssl("req", "-nodes", "-newkey", "rsa:2048", "-keyout", "server.key",
            "-out", "server.csr", "-subj", "/CN=localhost")
    (root / "extensions").write_text("subjectAltName=DNS:localhost,IP:127.0.0.1\n")
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-out", "server.pem", "-days", "1", "-extfile", "extensions")


def address():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return f"127.0.0.1:{sock.getsockname()[1]}"


def verify(root, scheme):
    endpoint = address()
    cmd = [server, "--dir", root / "store", "--max_size", "1", "--http_address", address(),
           "--grpc_address", endpoint, "--enable_ac_key_instance_mangling"]
    env = dict(os.environ)
    if scheme == "grpcs":
        certificate(root)
        cmd.extend(["--tls_cert_file", root / "server.pem", "--tls_key_file", root / "server.key"])
        env["SSL_CERT_FILE"] = str(root / "ca.pem")
    password = os.urandom(16).hex().encode()
    encoded = base64.b64encode(hashlib.sha1(password).digest())
    (root / "users").write_bytes(b"test:{SHA}" + encoded + b"\n")
    cmd.extend(["--htpasswd_file", root / "users"])
    env["TEST_AUTH"] = base64.b64encode(b"test:" + password).decode()
    helper = root / "helper"
    helper.write_text("""#!/bin/sh
test "$1" = get || exit 1
cat >> ../calls
printf '{"headers":{"Authorization":["Basic %s"]}}' "$TEST_AUTH"
""")
    helper.chmod(0o700)
    src = root / "src"
    src.mkdir()
    (src / "BUILD").write_text('''
genrule(name="small",outs=["file"],cmd="echo hello > $@ && chmod +x $@")
genrule(name="large",srcs=["input"],outs=["file.big"],cmd="cat $(SRCS) > $@")
genrule(name="empty",outs=["zero"],cmd="touch $@")
''')
    data = os.urandom(5 * 1024 * 1024 + 7)
    (src / "input").write_bytes(data)

    def build(target, cache, instance, hit):
        p = subprocess.run([forge, "build", "//:" + target, "--src", src, "--cache", root / cache,
                            f"--credential_helper=127.0.0.1={helper}",
                            "--remote_instance_name", instance, "--remote_cache", f"{scheme}://{endpoint}"],
                           text=True, capture_output=True, timeout=30, env=env)
        assert env["TEST_AUTH"] not in p.stderr + p.stdout
        assert p.returncode == 0, p.stderr
        assert ("run //" in p.stderr) != hit, p.stderr
        return Path(p.stdout.strip())

    log = root / "server.log"
    with log.open("w") as out:
        proc = subprocess.Popen(cmd, stdout=out, stderr=out)
    try:
        for _ in range(100):
            assert proc.poll() is None, log.read_text()
            try:
                socket.create_connection(("127.0.0.1", int(endpoint.split(":")[1])), 0.1).close()
                break
            except OSError:
                time.sleep(0.05)
        for target in ["small", "large", "empty"]:
            build(target, "cold", "team/ci", False)
            dest = build(target, "new", "team/ci", True)
            if target == "small":
                assert (dest / "file").read_text() == "hello\n" and os.access(dest / "file", os.X_OK)
            if target == "large":
                assert (dest / "file.big").read_bytes() == data
            if target == "empty":
                assert (dest / "zero").read_bytes() == b""
        build("small", "other", "team/other", False)
        if len(sys.argv) > 2:
            standalone, work = (Path(arg).resolve(strict=True) for arg in sys.argv[2:])
            bootstrap = work / ".forge/cache/bzlmod/bootstrap"
            module = next(bootstrap.glob("forge-*/MODULE.bazel"))
            project = root / "rust"
            project.mkdir()
            (project / "MODULE.bazel").write_text(module.read_text().split("crate = use_extension")[0])
            (project / "BUILD.bazel").write_text(
                'load("@rules_rs//rs:rust_test.bzl", "rust_test")\nrust_test(name="demo", srcs=["demo.rs"])')
            (project / "demo.rs").write_text(
                '#[test] fn check() { assert!(std::env::var("TEST_AUTH").is_err()); }')
            for name in ["compile", "restore"]:
                cache = root / name
                shutil.copytree(bootstrap, cache / "bzlmod/bootstrap", symlinks=True)
                result = subprocess.run(
                    [standalone, "test", "//:demo", "--src", project, "--cache", cache,
                     f"--remote_cache={scheme}://{endpoint}", f"--credential_helper=127.0.0.1={helper}"],
                    cwd=work, text=True, capture_output=True, timeout=40, env=env)
                assert result.returncode == 0 and "1 passed" in result.stdout, result.stderr
                assert ("run //:demo" in result.stderr) == (name == "compile"), result.stderr
            print(scheme, "standalone sandboxed Rust test restored and executed")
        calls = (root / "calls").read_text()
        assert "v2.ActionCache" in calls and "v2.ContentAddressableStorage" in calls
        assert "google.bytestream.ByteStream" in calls and "v2.Execution" not in calls
        print(scheme, "bazel-remote cold, restore and instance tests passed")
    except Exception:
        print(log.read_text()[-2500:], file=sys.stderr)
        raise
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=10)


for scheme in ["grpc", "grpcs"]:
    with tempfile.TemporaryDirectory() as work:
        verify(Path(work), scheme)
