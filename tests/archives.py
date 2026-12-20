#!/usr/bin/env python3
"""Compare cold and patched ZIPs, including growth across compression boundaries."""
import io
from pathlib import Path
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def zip_bytes(files, method=zipfile.ZIP_STORED):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, 'w') as archive:
        for name, data in files.items():
            archive.writestr(zipfile.ZipInfo(name), data, compress_type=method)
    return stream.getvalue()


def package(files, key):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, 'w') as archive:
        archive.writestr(zipfile.ZipInfo('A-server.jar'), zip_bytes(files), compress_type=8)
        archive.writestr(zipfile.ZipInfo('embedded_tools/data'), b'unchanged')
        archive.writestr(zipfile.ZipInfo('install_base_key'), key)
    return stream.getvalue()


def fixtures(folder):
    old = {f'p/C{i:03}.class': (b'abcde' * (100+i)) for i in range(390)}
    key = b'0123456789abcdef0123456789abcdef'
    (folder/'base.zip').write_bytes(package(old, key))
    for i, edits in enumerate(({0:b'first',127:b'boundary',389:b'last'*4096},
                               {128:b'next'*512,129:b'new'}, {256:b'smaller'})):
        changed = {f'p/C{k:03}.class': data for k,data in edits.items()}
        old.update(changed)
        (folder/f'names{i}').write_text('\n'.join(changed))
        (folder/f'jar{i}').write_bytes(zip_bytes(old, 8))
        (folder/f'expected{i}').write_bytes(package(old, bytes(range(32))))


if __name__ == '__main__':
    if len(sys.argv) == 1:
        import subprocess
        subprocess.run([ROOT/'tests/host.sh'], check=True)
    else:
        fixtures(Path(sys.argv[1]))
