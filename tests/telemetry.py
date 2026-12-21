"""Exercise trace correlation, OTLP/HTTP and, optionally, real BES wire types."""
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from threading import Thread

forge = Path(__file__).resolve().parents[1] / "forge"
trace_id = "1234567890abcdef" * 2
parent_id = "def0000000000001"
received = {}
events = []


class Receiver(BaseHTTPRequestHandler):
    def do_POST(self):
        received[self.path] = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.send_response(200)
        self.end_headers()

    def log_message(self, *args):
        pass


def bes(descriptor):
    import grpc
    from google.protobuf import descriptor_pb2, descriptor_pool, message_factory
    from google.protobuf.json_format import ParseDict

    pool = descriptor_pool.DescriptorPool()
    for file in descriptor_pb2.FileDescriptorSet.FromString(Path(descriptor).read_bytes()).file:
        pool.Add(file)

    def proto(name):
        return message_factory.GetMessageClass(pool.FindMessageTypeByName(name))

    request = proto("google.devtools.build.v1.PublishBuildToolEventStreamRequest")
    reply = proto("google.devtools.build.v1.PublishBuildToolEventStreamResponse")
    build_event = proto("build_event_stream.BuildEvent")

    def accept(messages, context):
        assert dict(context.invocation_metadata()).get("authorization") == "Bearer bes-test"
        for i, message in enumerate(messages, 1):
            order = message.ordered_build_event
            if message.project_id == "bad_ack":
                yield reply(stream_id=order.stream_id, sequence_number=i + 1)
                return
            assert message.project_id == "demo" and order.sequence_number == i
            assert order.stream_id.component == 3
            if order.event.HasField("bazel_event"):
                event = build_event()
                assert order.event.bazel_event.Unpack(event)
                events.append(event)
            else:
                assert order.event.component_stream_finished.type == 1
                events.append(None)
            yield reply(stream_id=order.stream_id, sequence_number=i)

    server = grpc.server(ThreadPoolExecutor(max_workers=1))
    handler = grpc.stream_stream_rpc_method_handler(accept, request_deserializer=request.FromString,
                                                   response_serializer=reply.SerializeToString)
    server.add_generic_rpc_handlers([grpc.method_handlers_generic_handler(
        "google.devtools.build.v1.PublishBuildEvent", {"PublishBuildToolEventStream":handler})])
    port = server.add_insecure_port("127.0.0.1:0")
    server.start()
    def read_binary(path):
        result = []
        with path.open("rb") as stream:
            while byte := stream.read(1):
                length = byte[0] & 127
                shift = 7
                while byte[0] & 128:
                    byte = stream.read(1)
                    length |= (byte[0] & 127) << shift
                    shift += 7
                result.append(build_event.FromString(stream.read(length)))
        return result

    return server, port, lambda value: ParseDict(value, build_event()), read_binary


def validate_otlp():
    # OTLP/JSON encodes byte identifiers in hex. The generic Protobuf JSON
    # decoder expects base64 for those fields.
    from base64 import b64encode
    from google.protobuf.json_format import ParseDict
    from opentelemetry.proto.collector.logs.v1.logs_service_pb2 import ExportLogsServiceRequest
    from opentelemetry.proto.collector.trace.v1.trace_service_pb2 import ExportTraceServiceRequest

    def convert(item):
        if isinstance(item, list):
            return [convert(v) for v in item]
        if isinstance(item, dict):
            return {k: (b64encode(bytes.fromhex(v)).decode()
                        if k in {"traceId", "spanId", "parentSpanId"} else convert(v))
                    for k, v in item.items()}
        return item

    traces = ParseDict(convert(received["/v1/traces"]), ExportTraceServiceRequest())
    logs = ParseDict(convert(received["/v1/logs"]), ExportLogsServiceRequest())
    spans = traces.resource_spans[0].scope_spans[0].spans
    ids = {span.span_id for span in spans}
    records = logs.resource_logs[0].scope_logs[0].log_records
    assert all(r.trace_id.hex() == trace_id and r.span_id in ids for r in records)


with tempfile.TemporaryDirectory() as folder:
    tmp = Path(folder)
    (tmp / "BUILD").write_text('''
genrule(name="live", outs=["live.txt"], cmd="echo ready; while ! test -f $SRC/release; do sleep .05; done; echo done > $@")
genrule(name="ok", outs=["good"], cmd="echo hello; echo warning >&2; echo 42 > $@")
genrule(name="fail", outs=["bad"], cmd="echo failure >&2; exit 2")
''')
    http = HTTPServer(("127.0.0.1", 0), Receiver)
    Thread(target=http.serve_forever, daemon=True).start()
    args = ["--src", tmp, "--cache", tmp / "cache", "-j2", "--verify",
            "--trace", tmp / "trace", "--profile", tmp / "profile",
            "--log-json", tmp / "logs", "--build_event_json_file", tmp / "bep",
            "--build_event_binary_file", tmp / "bin"]
    publish = ["--otel-endpoint", f"http://127.0.0.1:{http.server_port}"]
    if len(sys.argv) > 1:
        grpc_server, port, decode, read_binary = bes(sys.argv[1])
        helper = tmp / "helper"
        helper.write_text("""#!/bin/sh
grep -q 'google.devtools.build.v1.PublishBuildEvent' || exit 1
echo '{"headers":{"Authorization":["Bearer bes-test"]}}'
""")
        helper.chmod(0o700)
        publish.extend(["--credential_helper=127.0.0.1=%workspace%/helper", "--bes_backend", f"grpc://127.0.0.1:{port}", "--bes_project_id=demo"])

    def invoke(target, *extra, ok=True):
        env = dict(os.environ, TRACEPARENT=f"00-{trace_id}-{parent_id}-01")
        result = subprocess.run([forge, "build", target, *args, *extra],
                                text=True, capture_output=True, env=env)
        assert (result.returncode == 0) == ok, result.stderr
        trace = json.loads((tmp / "trace").read_text())
        spans = trace["resourceSpans"][0]["scopeSpans"][0]["spans"]
        ids = {span["spanId"] for span in spans}
        assert len(ids) == len(spans)
        assert all(span["traceId"] == trace_id for span in spans)
        assert all(span["parentSpanId"] in ids for span in spans[1:])
        assert spans[0]["parentSpanId"] == parent_id
        assert spans[0]["status"]["code"] == (1 if ok else 2)
        assert {"key":"forge.flags.jobs", "value":{"intValue":"2"}} in spans[0]["attributes"]
        assert {"key":"forge.flags.credential_helper", "value":{"boolValue":any(str(a).startswith("--credential_helper=") for a in extra)}} in spans[0]["attributes"]
        assert "bes-test" not in json.dumps(trace)
        logs = [json.loads(line) for line in (tmp / "logs").read_text().splitlines()]
        assert all(log["trace_id"] == trace_id and log["span_id"] in ids for log in logs)
        profile = json.loads((tmp / "profile").read_text())["traceEvents"]
        assert {p["args"]["span_id"] for p in profile} == ids
        bep = [json.loads(line) for line in (tmp / "bep").read_text().splitlines()]
        metadata = bep[1]["buildMetadata"]["metadata"]
        assert metadata["OTEL_TRACE_ID"] == trace_id
        assert metadata["OTEL_SPAN_ID"] == spans[0]["spanId"]
        assert bep[-1]["lastMessage"] and bep[-1]["finished"]["overallSuccess"] == ok
        assert (tmp / "bin").stat().st_size
        for event in bep[2:-1]:
            key = event["id"]["actionCompleted"]["primaryOutput"]
            assert metadata[f"forge.action.{key}.span_id"] in ids
        if extra:
            assert trace == received["/v1/traces"]
            records = received["/v1/logs"]["resourceLogs"][0]["scopeLogs"][0]["logRecords"]
            assert len(records) == len(logs)
            if len(sys.argv) > 1:
                validate_otlp()
                assert events == [decode(event) for event in bep] + [None]
                assert read_binary(tmp / "bin") == events[:-1]
        return logs, result.stdout.strip()

    live = subprocess.Popen([forge, "build", "//:live", *args], stdout=subprocess.PIPE)
    try:
        for _ in range(150):
            if (tmp / "logs").exists() and '"message":"ready"' in (tmp / "logs").read_text():
                break
            time.sleep(.02)
        else:
            raise AssertionError("action log was not streamed")
        assert live.poll() is None
    finally:
        (tmp / "release").touch()
        live.wait(timeout=10)
    assert live.returncode == 0
    stats = next(row["args"] for row in json.loads((tmp / "profile").read_text())["traceEvents"]
                 if "process.cpu.user_us" in row["args"])
    assert stats["process.memory.max_rss_bytes"] > 0
    assert stats["process.io.input_blocks"] >= 0
    logs, out = invoke("//:ok", *publish)
    assert (Path(out) / "good").read_text().strip() == "42"
    assert {"stdout", "stderr"} <= {log["category"] for log in logs}
    logs, cached = invoke("//:ok")
    assert out == cached and any(log["category"] == "cache" for log in logs)
    invoke("//:fail", ok=False)
    invoke("//:missing", ok=False)
    if len(sys.argv) > 1:
        rejected = subprocess.run([forge, "build", "//:ok", *args, *publish[:-1],
                                   "--bes_project_id=bad_ack"], text=True, capture_output=True)
        assert rejected.returncode and "invalid BES acknowledgement" in rejected.stderr, rejected
        grpc_server.stop(0)
    http.shutdown()
    print("Telemetry correlation and export tests passed")
