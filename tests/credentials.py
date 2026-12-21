"""Loopback credential helper contract, scope selection, expiry and confidentiality."""
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread
import time

forge = Path(__file__).resolve().parents[1] / "forge"
secret = "opaque-test-header-private"
requests = []
payload = b"private input\n"


class Server(BaseHTTPRequestHandler):
    def do_GET(self):
        requests.append((self.path, self.headers.get("Authorization"), self.headers.get_all("X-Tag")))
        if self.path.startswith("/denied/") or (self.path.startswith("/refresh/") and len(requests) == 1):
            self.send_error(401)
        elif self.path == "/modules/private/1/MODULE.bazel":
            if len(requests) == 1:
                self.send_error(503)
            else:
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'module(name="private",version="1")')
        elif self.path == "/archive":
            self.send_response(302)
            self.send_header("Location", f"http://localhost:{self.server.server_port}/target")
            self.end_headers()
        elif self.path == "/target":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(payload)
        else:
            self.send_error(404)

    def do_PUT(self):
        requests.append((self.path, self.headers.get("Authorization"), self.headers.get_all("X-Tag")))
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Server)
Thread(target=server.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{server.server_port}"
try:
    with tempfile.TemporaryDirectory() as work:
        root = Path(work).resolve()
        calls = root / "calls"
        helper = root / "get-credentials"
        def install(code):
            helper.write_text(f"#!{sys.executable}\n" + code)
            helper.chmod(0o700)

        install('''import json, os, sys
assert sys.argv[1:] == ["get"]
assert os.getcwd() == os.environ["EXPECT_WORKSPACE"]
request = json.load(sys.stdin)
assert set(request) == {"uri"}
with open("calls", "a") as log:
    print(request["uri"], file=log)
reply = {"headers": {"Authorization": ["Bearer " + os.environ["FAKE_TOKEN"]], "X-Tag": ["a", "b"]}}
if "EXPIRY" in os.environ:
    reply["expires"] = os.environ["EXPIRY"]
print(json.dumps(reply))
''')
        env = dict(os.environ, EXPECT_WORKSPACE=str(root), FAKE_TOKEN=secret,
                   PATH=str(root) + ":" + os.environ["PATH"])
        (root / "BUILD").write_text('genrule(name="x",outs=["out"],cmd="test -z \\"${FAKE_TOKEN-}\\" && echo ok > $@")')
        reports = [root / name for name in ("log", "trace", "dump", "events")]
        opts = ["--src", root, "--log-json", reports[0], "--trace", reports[1], "--dump", reports[2],
                "--build_event_json_file", reports[3]]
        def build(name, *extra, ok=True, cache=True):
            calls.write_text("")
            requests.clear()
            args = [forge, "build", "//:x", *opts, "--cache", root / name, *extra]
            if cache:
                args.extend(["--remote_cache", base])
            result = subprocess.run(args, text=True, capture_output=True, env=env, timeout=8)
            assert secret not in result.stderr + result.stdout
            assert all(secret not in file.read_text() for file in reports if file.exists())
            assert (result.returncode == 0) == ok, result.stderr
            return result.stderr

        exact = "--credential_helper=127.0.0.1=%workspace%/get-credentials"
        build("exact", "--credential_helper=/bin/false", "--credential_helper=*.0.0.1=/bin/false", exact)
        assert calls.read_text().splitlines() == [base]
        assert len(requests) == 3 and all(r[1:] == ("Bearer " + secret, ["a", "b"]) for r in requests)
        build("refresh", exact, "--remote_cache=" + base + "/refresh", cache=False)
        assert calls.read_text().splitlines() == [base + "/refresh"] * 2
        build("denied", exact, "--remote_cache=" + base + "/denied", cache=False, ok=False)
        assert calls.read_text().splitlines() == [base + "/denied"] * 2 and len(requests) == 2
        build("wild", "--credential_helper=*.0.1=/bin/false", "--credential_helper=*.0.0.1=get-credentials")
        assert calls.read_text().splitlines() == [base]
        build("legacy", "--experimental_credential_helper=" + str(helper),
              "--experimental_credential_helper_cache_duration=1h",
              "--experimental_credential_helper_timeout=5s")
        assert calls.read_text().splitlines() == [base]
        build("none", "--credential_helper=*.example.org=/bin/false")
        assert all(r[1] is None for r in requests)
        build("uncached", "--credential_helper", helper, "--credential_helper_cache_duration=0s")
        assert calls.read_text().splitlines() == [base] * 3
        env["EXPIRY"] = "2100-01-01T04:05:06.1+02:00"
        build("expiry", exact, "--credential_helper_cache_duration=0")
        assert calls.read_text().splitlines() == [base]
        env["EXPIRY"] = "2001-01-01T00:00:00Z"
        build("expired", exact)
        assert calls.read_text().splitlines() == [base] * 3
        del env["EXPIRY"]
        (root / "MODULE.bazel").write_text('module(name="example")\nbazel_dep(name="private",version="1")')
        requests.clear()
        calls.write_text("")
        graph = subprocess.run([forge, "mod", "graph", "--src", root, "--cache", root / "metadata",
                                "--registry", base, exact], text=True, capture_output=True, env=env, timeout=8)
        assert graph.returncode == 0 and "private" in graph.stdout, graph.stderr
        assert calls.read_text().splitlines() == [base + "/modules/private/1/MODULE.bazel"]
        assert len(requests) == 2 and all(r[1] == "Bearer " + secret for r in requests)
        assert secret not in graph.stdout + graph.stderr
        (root / "MODULE.bazel").write_text('module(name="example")\nmake=use_repo_rule("//:repo.bzl","make")\nmake(name="dep")\n')
        (root / "repo.bzl").write_text(f'''
def _repo(ctx):
    ctx.download("{base}/archive","input",sha256="{hashlib.sha256(payload).hexdigest()}")
    ctx.file("BUILD",'exports_files(["input"])')
make = repository_rule(implementation=_repo)
''')
        (root / "BUILD").write_text('genrule(name="x",srcs=["@dep//:input"],outs=["out"],cmd="cat $(SRCS) > $@")')
        build("archive", exact, cache=False)
        assert calls.read_text().splitlines() == [base + "/archive"]
        assert requests == [("/archive", "Bearer " + secret, ["a", "b"]), ("/target", None, None)], requests
        build("archive", exact, "--offline", cache=False)
        assert not requests and not calls.read_text()
        install('import os,sys\nprint(os.environ["FAKE_TOKEN"],file=sys.stderr)\nprint(os.environ["FAKE_TOKEN"])')
        assert "invalid credential helper JSON" in build("invalid", exact, ok=False)
        assert not requests
        install('import time\ntime.sleep(10)')
        start = time.monotonic()
        assert "timed out" in build("timeout", exact, "--credential_helper_timeout=100ms", ok=False)
        assert time.monotonic() - start < 3 and not requests
        assert "scope" in build("bad", "--credential_helper=a.*.com=get-credentials", ok=False)
finally:
    server.shutdown()
print("Credential helper tests passed")
