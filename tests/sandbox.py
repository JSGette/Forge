"""Action isolation must fail closed on missing inputs and deny host writes."""
import subprocess
import tempfile
import socket
from pathlib import Path

forge = Path(__file__).resolve().parents[1] / "forge"
with tempfile.TemporaryDirectory() as folder:
    src = Path(folder).resolve()
    (src / "input").write_text("declared\n")
    (src / "secret").write_text("private\n")
    server = socket.socket()
    server.bind(("127.0.0.1",0))
    server.listen(1)
    (src / "BUILD").write_text(f"""
genrule(name="net", outs=["connection"], cmd="echo x > /dev/tcp/127.0.0.1/{server.getsockname()[1]} && echo ok > $@")
genrule(name="copy", srcs=["input"], outs=["data"], cmd="cat $(SRCS) > $@")
genrule(name="check", srcs=[":copy"], outs=["result"], cmd="cat $(SRCS) > $@")
genrule(name="leak", outs=["leaked"], cmd="cat $SRC/secret > $@")
genrule(name="write", srcs=["input"], outs=["written"], cmd="echo bad > $SRC/input && echo ok > $@")
""")
    args = ["--cache", src / "cache", "--src", src]
    def run(name, *flags, ok=True):
        p = subprocess.run([forge, "build", "//:" + name, *args, *flags], capture_output=True, text=True)
        assert (p.returncode == 0) == ok, p
        return Path(p.stdout.strip())
    assert (run("check", "--sandbox") / "result").read_text() == "declared\n"
    assert (run("leak") / "leaked").read_text() == "private\n"
    run("leak", "--sandbox", ok=False)
    assert (run("net") / "connection").exists()
    run("net", "--sandbox", ok=False)
    server.close()
    run("write", "--sandbox", ok=False)
    assert (src / "input").read_text() == "declared\n"
print("Action sandbox tests passed")
