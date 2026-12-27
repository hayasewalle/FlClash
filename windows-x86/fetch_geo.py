"""Stage the standalone Concord geo databases for both Windows x86 packages."""

import hashlib
import re
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

BASE_URL = 'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest'
ASSETS = {
    'geoip.metadb': 'geoip.metadb',
    'geosite.dat': 'GeoSite.dat',
    'GeoLite2-ASN.mmdb': 'ASN.mmdb',
}


def validate(path, data):
    if len(data) < 1024 * 1024:
        raise SystemExit(f'{path}: geo file too small ({len(data)} bytes)')
    if re.search(rb'<(?:!doctype\s+html|html|head|body|title)\b', data[:4096], re.I):
        raise SystemExit(f'{path}: received HTML instead of geo data')
    if path.suffix in ('.metadb', '.mmdb') and b'\xab\xcd\xefMaxMind.com' not in data[-131072:]:
        raise SystemExit(f'{path}: missing MaxMind DB metadata marker')


def fetch(output):
    output.mkdir(parents=True, exist_ok=True)
    manifest = ['File\tSource URL\tBytes\tSHA256\tDownloaded (UTC)']
    for source, name in ASSETS.items():
        url = f'{BASE_URL}/{source}'
        path = output / name
        subprocess.run([
            'curl', '-fsSL', '--retry', '3', '--connect-timeout', '20', '--max-time', '180',
            '-o', path, url,
        ], check=True)
        downloaded = datetime.now(timezone.utc).isoformat(timespec='seconds')
        data = path.read_bytes()
        validate(path, data)
        digest = hashlib.sha256(data).hexdigest()
        manifest.append(f'{name}\t{url}\t{len(data)}\t{digest}\t{downloaded}')
    (output / 'GEO-DATA.txt').write_text('\n'.join(manifest) + '\n', encoding='utf-8')


if __name__ == '__main__':
    fetch(Path(sys.argv[1]))
