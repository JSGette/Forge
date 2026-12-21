"""Linux standalone integration. Pass a driver and the directory from standalone-self.py."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread

driver = Path(sys.argv[1]).resolve(strict=True)
work = Path(sys.argv[2]).resolve(strict=True)
module = next((work / ".forge/cache/bzlmod/bootstrap").glob("forge-*/MODULE.bazel"))
observed = []

# A missing bootstrap archive must consult the host helper before any download.
with tempfile.TemporaryDirectory() as empty:
    helper = Path(empty) / "reject"
    helper.write_text('#!/bin/sh\ntest "$1" = get && cat > "request.$$"\nexit 1\n')
    helper.chmod(0o700)
    denial = subprocess.run([driver, "build", "//:forge", "--credential_helper=" + str(helper)],
                            cwd=empty, capture_output=True, text=True, timeout=15)
    assert denial.returncode and "credential helper" in denial.stderr, denial.stderr
    requests = list(Path(empty).glob("request.*"))
    assert requests and all('"uri":"https://' in path.read_text() for path in requests)


class Cache(BaseHTTPRequestHandler):
    def do_GET(self):
        observed.append(self.headers.get("Authorization"))
        self.send_error(404)

    def do_PUT(self):
        observed.append(self.headers.get("Authorization"))
        self.rfile.read(int(self.headers["Content-Length"]))
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Cache)
Thread(target=server.serve_forever, daemon=True).start()
try:
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        src = root / "project"
        src.mkdir()
        (src / "MODULE.bazel").write_text(module.read_text().split("crate = use_extension")[0])
        (src / "BUILD.bazel").write_text('''load("@rules_rs//rs:rust_test.bzl", "rust_test")
rust_test(name="demo", srcs=["demo.rs"])
''')
        (src / "demo.rs").write_text(f'''
#[test] fn private() {{
    assert!(option_env!("ONLY_FOR_HELPER").is_none());
    assert!(std::env::var("ONLY_FOR_HELPER").is_err());
    assert!(!std::path::Path::new("{root}/helper").exists());
}}
''')
        helper = root / "helper"
        helper.write_text('''#!/bin/sh
test "$1" = get && test -f MODULE.bazel || exit 1
cat >> ../calls
printf '{"headers":{"Authorization":["Bearer %s"]}}' "$ONLY_FOR_HELPER"
''')
        helper.chmod(0o700)
        p = subprocess.run([driver, "test", "//:demo", "--src", src, "--sandbox",
                            f"--remote_cache=http://127.0.0.1:{server.server_port}",
                            f"--credential_helper=127.0.0.1={helper}"],
                           text=True, capture_output=True, timeout=40, cwd=work,
                           env=dict(os.environ, ONLY_FOR_HELPER="fake-outer-token"))
        assert p.returncode == 0 and "1 passed" in p.stdout, p.stderr
        assert "fake-outer-token" not in p.stderr + p.stdout
        assert observed == ["Bearer fake-outer-token"] * 3, observed
        assert (root / "calls").read_text().count('"uri"') == 1
finally:
    server.shutdown()
print("Standalone credential isolation passed")
