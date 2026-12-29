"""Stage the standalone Concord geo databases for both Windows x86 packages.

The upstream ``latest`` release rolls, so no fixed hash can be pinned here.
Integrity instead comes from (a) the release asset digest GitHub publishes
for the exact asset downloaded, when the API answers, and (b) format
validation strict enough to reject an HTML error page, a truncated file or
a different database: MaxMind metadata for the .mmdb/.metadb files and a
full protobuf walk for GeoSite.dat.
"""

import hashlib
import json
import os
import re
import subprocess
import sys
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

BASE_URL = 'https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest'
API_URL = 'https://api.github.com/repos/MetaCubeX/meta-rules-dat/releases/tags/latest'
ASSETS = {
    'geoip.metadb': 'geoip.metadb',
    'geosite.dat': 'GeoSite.dat',
    'GeoLite2-ASN.mmdb': 'ASN.mmdb',
}
MAX_BYTES = 256 * 1024 * 1024


def _varint(data, pos):
    value = shift = 0
    while True:
        if pos >= len(data) or shift > 63:
            raise ValueError('truncated varint')
        byte = data[pos]
        pos += 1
        value |= (byte & 0x7f) << shift
        if not byte & 0x80:
            return value, pos
        shift += 7


def _fields(data):
    """Yield (field_number, wire_type, payload) for one protobuf message."""
    pos = 0
    while pos < len(data):
        tag, pos = _varint(data, pos)
        number, wire = tag >> 3, tag & 7
        if not number:
            raise ValueError('field number 0')
        if wire == 0:
            value, pos = _varint(data, pos)
            yield number, wire, value
        elif wire == 2:
            length, pos = _varint(data, pos)
            if pos + length > len(data):
                raise ValueError('length-delimited field overruns message')
            yield number, wire, data[pos:pos + length]
            pos += length
        elif wire == 1:
            yield number, wire, data[pos:pos + 8]
            pos += 8
        elif wire == 5:
            yield number, wire, data[pos:pos + 4]
            pos += 4
        else:
            raise ValueError(f'unsupported wire type {wire}')
    if pos != len(data):
        raise ValueError('trailing bytes')


def validate_geosite(path, data):
    # v2ray GeoSiteList: repeated field 1 = GeoSite { 1: country_code,
    # 2: repeated Domain { 1: type, 2: value } }. Walk every entry so a
    # truncated or foreign protobuf cannot pass on size alone.
    try:
        entries = 0
        domains = 0
        for number, wire, entry in _fields(data):
            if (number, wire) != (1, 2):
                raise ValueError(f'unexpected top-level field {number}/{wire}')
            code = None
            for sub, sub_wire, payload in _fields(entry):
                if (sub, sub_wire) == (1, 2):
                    code = payload.decode('ascii')
                elif (sub, sub_wire) == (2, 2):
                    domains += 1
                    for dsub, dwire, dpayload in _fields(payload):
                        if dsub == 2 and dwire == 2:
                            dpayload.decode('utf-8')
                else:
                    raise ValueError(f'unexpected GeoSite field {sub}/{sub_wire}')
            if not code or not re.fullmatch(r'[A-Za-z0-9!@#._-]{1,64}', code):
                raise ValueError(f'bad country_code {code!r}')
            entries += 1
    except (ValueError, UnicodeDecodeError) as error:
        raise SystemExit(f'{path}: not a valid GeoSite.dat protobuf ({error})')
    if entries < 100 or domains < 1000:
        raise SystemExit(f'{path}: GeoSite.dat too small ({entries} entries, {domains} domains)')
    print(f'{path}: GeoSite.dat ok ({entries} entries, {domains} domains)')


def validate(path, data):
    if len(data) < 1024 * 1024:
        raise SystemExit(f'{path}: geo file too small ({len(data)} bytes)')
    if len(data) > MAX_BYTES:
        raise SystemExit(f'{path}: geo file too large ({len(data)} bytes)')
    if re.search(rb'<(?:!doctype\s+html|html|head|body|title)\b', data[:4096], re.I):
        raise SystemExit(f'{path}: received HTML instead of geo data')
    if path.suffix in ('.metadb', '.mmdb'):
        tail = data[-131072:]
        if b'\xab\xcd\xefMaxMind.com' not in tail:
            raise SystemExit(f'{path}: missing MaxMind DB metadata marker')
        for key in (b'binary_format_major_version', b'database_type', b'node_count'):
            if key not in tail:
                raise SystemExit(f'{path}: MaxMind metadata lacks {key.decode()}')


def release_digests():
    """Asset name -> sha256 hex from the GitHub release API, or {}."""
    request = urllib.request.Request(API_URL, headers={
        'Accept': 'application/vnd.github+json',
        'User-Agent': 'flclash32-fetch-geo',
    })
    token = os.environ.get('GH_TOKEN') or os.environ.get('GITHUB_TOKEN')
    if token:
        request.add_header('Authorization', f'Bearer {token}')
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            release = json.load(response)
    except Exception as error:  # API down/rate-limited: format checks still apply.
        print(f'warning: release digest lookup failed ({error}); '
              'falling back to format validation only', file=sys.stderr)
        return {}
    digests = {}
    for asset in release.get('assets', []):
        digest = asset.get('digest') or ''
        if re.fullmatch(r'sha256:[0-9a-f]{64}', digest):
            digests[asset['name']] = digest[7:]
    return digests


def fetch(output):
    output.mkdir(parents=True, exist_ok=True)
    digests = release_digests()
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
        if name == 'GeoSite.dat':
            validate_geosite(path, data)
        digest = hashlib.sha256(data).hexdigest()
        expected = digests.get(source)
        if expected is not None and digest != expected:
            raise SystemExit(f'{name}: SHA-256 {digest} != release asset digest {expected}')
        if expected is None:
            print(f'warning: no published digest for {source}; format validation only',
                  file=sys.stderr)
        manifest.append(f'{name}\t{url}\t{len(data)}\t{digest}\t{downloaded}')
    (output / 'GEO-DATA.txt').write_text('\n'.join(manifest) + '\n', encoding='utf-8')


if __name__ == '__main__':
    fetch(Path(sys.argv[1]))
