"""Fetch the Sciter.JS engine and SDK notice for both x86 packages."""

import hashlib
import struct
import subprocess
import sys
from pathlib import Path

COMMIT = 'e3f9580f25a2ca09eca8b7a725c0af7ec4e80f54'
BASE = f'https://raw.githubusercontent.com/c-smile/sciter-js-sdk/{COMMIT}'
FILES = (
    ('bin/windows/x32/sciter.dll', 'sciter.dll', '08ea16fb3f0889a42a7d6654e8bb1332f248c115a82195bfa5e27eed7ec26687'),
    ('LICENSE', 'sciter-sdk-LICENSE.txt', 'a335f6eb77736ae8b1f304b1ab8b1a465867c75af0e2600e7753477612ef6034'),
)


def fetch(output):
    for source, name, expected in FILES:
        data = subprocess.check_output([
            'curl', '-fsSL', '--retry', '3', '--connect-timeout', '20', '--max-time', '180', f'{BASE}/{source}',
        ])
        digest = hashlib.sha256(data).hexdigest()
        if digest != expected:
            raise SystemExit(f'{name}: SHA-256 {digest} != {expected}')
        if name.endswith('.dll'):
            pe, = struct.unpack_from('<I', data, 0x3c) if len(data) >= 64 else (0,)
            machine, = struct.unpack_from('<H', data, pe + 4) if pe else (0,)
            magic, = struct.unpack_from('<H', data, pe + 24) if pe else (0,)
            if data[:2] != b'MZ' or data[pe:pe + 4] != b'PE\0\0' or (machine, magic) != (0x14c, 0x10b):
                raise SystemExit(f'{name}: not a PE32 i386 DLL')
        staging = output / f'{name}.tmp'
        staging.write_bytes(data)
        staging.replace(output / name)
        print(f'{name}: {len(data)} bytes, SHA-256 {digest}')


if __name__ == '__main__':
    fetch(Path(sys.argv[1]))
