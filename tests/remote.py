"""Loopback HTTP and gRPC AC/CAS and a REAPI worker using the upstream Python protobufs."""
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from threading import Thread
import hashlib
import subprocess
import tempfile

import grpc
from build.bazel.remote.execution.v2 import remote_execution_pb2 as api
from google.longrunning.operations_pb2 import Operation

forge = Path(__file__).resolve().parents[1] / "forge"
cache = {}
blobs = {}
runs = []
actions = {}


def store(data):
    digest = hashlib.sha256(data).hexdigest()
    blobs[digest] = data
    return api.Digest(hash=digest, size_bytes=len(data))


class Cache(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path not in cache:
            self.send_error(404)
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(cache[self.path])

    def do_PUT(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path.startswith("/ac/"):
            result = api.ActionResult.FromString(data)
            assert "/cas/" + result.output_files[0].digest.hash in cache
        else:
            assert self.path == "/cas/" + hashlib.sha256(data).hexdigest()
        cache[self.path] = data
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


def upload(request, context):
    assert dict(context.invocation_metadata()).get("authorization") == "Bearer reapi-test"
    assert request.instance_name == "test"
    reply = api.BatchUpdateBlobsResponse()
    for part in request.requests:
        assert store(part.data) == part.digest
        reply.responses.add(digest=part.digest)
    return reply.SerializeToString()


def read(request, context):
    assert dict(context.invocation_metadata()).get("authorization") == "Bearer reapi-test"
    assert request.instance_name == "test"
    reply = api.BatchReadBlobsResponse()
    for digest in request.digests:
        if digest.hash not in blobs:
            reply.responses.add(digest=digest).status.code = 5
        else:
            reply.responses.add(digest=digest, data=blobs[digest.hash])
    return reply.SerializeToString()


def get_action(request, context):
    assert dict(context.invocation_metadata()).get("authorization") == "Bearer reapi-test"
    if request.instance_name == "denied":
        context.abort(grpc.StatusCode.PERMISSION_DENIED, "access denied")
    assert request.instance_name == "test"
    if request.action_digest.hash not in actions:
        context.abort(grpc.StatusCode.NOT_FOUND, "miss")
    return actions[request.action_digest.hash]


def update_action(request, context):
    assert dict(context.invocation_metadata()).get("authorization") == "Bearer reapi-test"
    assert request.instance_name == "test"
    key = request.action_digest
    assert len(blobs[key.hash]) == key.size_bytes
    action = api.Action.FromString(blobs[key.hash])
    command = api.Command.FromString(blobs[action.command_digest.hash])
    file, = request.action_result.output_files
    assert command.output_paths == [file.path]
    assert len(blobs[file.digest.hash]) == file.digest.size_bytes
    actions[key.hash] = request.action_result.SerializeToString()
    return actions[key.hash]


def unpack(digest, root):
    d = api.Directory.FromString(blobs[digest.hash])
    for f in d.files:
        (root / f.name).write_bytes(blobs[f.digest.hash])
    for sub in d.directories:
        path = root / sub.name
        path.mkdir()
        unpack(sub.digest, path)


def execute(request, context):
    assert dict(context.invocation_metadata()).get("authorization") == "Bearer reapi-test"
    assert request.instance_name == "test"
    action = api.Action.FromString(blobs[request.action_digest.hash])
    cmd = api.Command.FromString(blobs[action.command_digest.hash])
    runs.append(cmd.output_paths[0])
    yield Operation(name="running").SerializeToString()
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        unpack(action.input_root_digest, root)
        out = root / cmd.output_paths[0]
        out.parent.mkdir(parents=True, exist_ok=True)
        p = subprocess.run(cmd.arguments, cwd=root, capture_output=True)
        response = api.ExecuteResponse()
        response.result.exit_code = p.returncode
        response.result.stderr_raw = p.stderr
        if not p.returncode:
            response.result.output_files.add(path=cmd.output_paths[0], digest=store(out.read_bytes()))
        op = Operation(name="running", done=True)
        op.response.Pack(response)
        yield op.SerializeToString()


http = HTTPServer(("127.0.0.1", 0), Cache)
Thread(target=http.serve_forever, daemon=True).start()
server = grpc.server(ThreadPoolExecutor(max_workers=2))
server.add_generic_rpc_handlers([
    grpc.method_handlers_generic_handler("build.bazel.remote.execution.v2.ActionCache", {
        "GetActionResult": grpc.unary_unary_rpc_method_handler(
            get_action, request_deserializer=api.GetActionResultRequest.FromString),
        "UpdateActionResult": grpc.unary_unary_rpc_method_handler(
            update_action, request_deserializer=api.UpdateActionResultRequest.FromString),
    }),
    grpc.method_handlers_generic_handler("build.bazel.remote.execution.v2.ContentAddressableStorage", {
        "BatchUpdateBlobs": grpc.unary_unary_rpc_method_handler(
            upload, request_deserializer=api.BatchUpdateBlobsRequest.FromString),
        "BatchReadBlobs": grpc.unary_unary_rpc_method_handler(
            read, request_deserializer=api.BatchReadBlobsRequest.FromString),
    }),
    grpc.method_handlers_generic_handler("build.bazel.remote.execution.v2.Execution", {
        "Execute": grpc.unary_stream_rpc_method_handler(
            execute, request_deserializer=api.ExecuteRequest.FromString),
    })])
port = server.add_insecure_port("127.0.0.1:0")
server.start()
try:
    with tempfile.TemporaryDirectory() as folder:
        src = Path(folder)
        (src / "input").write_text("ok")
        (src / "BUILD").write_text("""
genrule(name="first",srcs=["input"],outs=["one"],cmd="cat $(SRCS) > $@")
genrule(name="end",executable=True,srcs=[":first"],outs=["two"],cmd="cat $(SRCS) > $@ && echo ! >> $@")
""")
        def build(name, *args, ok=True):
            cmd = [forge, "build", "//:end", "--src", src, "--cache", src / name, *args]
            p = subprocess.run(cmd, text=True, capture_output=True)
            assert (p.returncode == 0) == ok, p.stderr
            if ok:
                result = Path(p.stdout.strip()) / "two"
                assert result.read_text() == "ok!\n"
                assert result.stat().st_mode & 0o111
            return p.stderr

        endpoint = f"--remote_cache=http://127.0.0.1:{http.server_port}"
        build("cold", endpoint)
        assert len(cache) == 4
        assert "run //" not in build("warm", endpoint)
        cache["/cas/" + hashlib.sha256(b"ok").hexdigest()] = b"no"
        assert "digest mismatch" in build("bad", endpoint, ok=False)
        helper = src / "helper"
        helper.write_text("""#!/bin/sh
cat >> requests
echo '{"headers":{"Authorization":["Bearer reapi-test"]}}'
""")
        helper.chmod(0o700)
        remote = [f"--remote_cache=grpc://127.0.0.1:{port}", "--remote_instance_name=test",
                  "--credential_helper=127.0.0.1=%workspace%/helper"]
        assert "run //" in build("cache-new", *remote)
        assert len(actions) == 2 and not runs
        calls = (src / "requests").read_text()
        assert calls.count('"uri"') == 2 and "v2.ActionCache" in calls and "v2.ContentAddressableStorage" in calls
        assert "run //" not in build("cache-hit", *remote)
        blob = hashlib.sha256(b"ok").hexdigest()
        del blobs[blob]
        assert "run //:first" in build("cache-missing", *remote)
        assert blobs[blob] == b"ok"
        blobs[blob] = b"no"
        assert "digest mismatch" in build("cache-corrupt", *remote, ok=False)
        assert "access denied" in build("cache-denied", *remote, "--remote_instance_name=denied", ok=False)
        assert "online BUILD" in build("cache-offline", *remote, "--offline", ok=False)
        assert not runs
        (src / "requests").write_text("")
        build("grpc", f"--remote_executor=grpc://127.0.0.1:{port}", "--remote_instance_name=test",
              "--credential_helper=127.0.0.1=%workspace%/helper")
        calls = (src / "requests").read_text()
        assert calls.count('"uri"') == 2, calls
        assert "v2.ContentAddressableStorage" in calls and "v2.Execution" in calls
        assert [Path(path).name for path in runs] == ["one", "two"]

        # A shell command can use a prepared tool via PATH without a tools label.
        (src / "BUILD").write_text(
            'genrule(name="version",outs=["v"],cmd="protoc --version > $@")')
        def version(tools, local, expected, hit):
            proc = subprocess.run(
                [forge, "build", "//:version", "--src", src, "--cache", src / local,
                 "--tools", tools, endpoint], capture_output=True, text=True, check=True)
            assert (Path(proc.stdout.strip()) / "v").read_text().strip() == expected
            assert ("run //:version" not in proc.stderr) == hit, proc.stderr

        def install(tools, subdir, value):
            program = tools / subdir / "bin/protoc"
            program.parent.mkdir(parents=True, exist_ok=True)
            program.write_text("#!/bin/sh\necho " + value + "\n")
            program.chmod(0o755)

        first, second = src / "tools-a", src / "tools-b"
        install(first, "proto", "v1")
        install(second, "proto", "v2")
        version(first, "local", "v1", False)
        version(second, "local", "v2", False)
        version(second, "fresh", "v2", True)
        install(second, "proto", "v3")
        version(second, "fresh", "v3", False)
        install(second, "jdk", "v4")
        version(second, "fresh", "v4", False)
finally:
    server.stop(0)
    http.shutdown()
print("Remote AC, CAS and REAPI tests passed")
