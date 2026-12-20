"""Fetch the pinned public Bazel Central Registry subset for the query fixtures."""
import hashlib
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent
SOURCES = (
    "https://bcr.bazel.build/",
    "https://raw.githubusercontent.com/bazelbuild/bazel-central-registry/main/",
)


def fetch(line):
    expected, name = line.split()
    relative = Path(name)
    if relative.is_absolute() or ".." in relative.parts:
        raise ValueError(name)
    dest = ROOT / "registry" / relative
    if dest.is_file() and hashlib.sha256(dest.read_bytes()).hexdigest() == expected:
        return
    for base in SOURCES:
        result = subprocess.run(
            ["curl", "-fsSL", "--retry", "2", "--max-time", "30", base + name],
            stdout=subprocess.PIPE,
        )
        if result.returncode == 0 and hashlib.sha256(result.stdout).hexdigest() == expected:
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(result.stdout)
            return
    raise RuntimeError(f"No source supplied the expected SHA-256 for {name}")


if __name__ == "__main__":
    entries = (ROOT / "registry.sha256").read_text().splitlines()
    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(fetch, entries))
    print(f"Verified {len(entries)} registry files.")
