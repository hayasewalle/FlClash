"""Win7 PE and import gate, also applied to Sciter in the Win10 package."""

import argparse
import os
import re
import struct
import subprocess
from pathlib import Path

BANNED_DLL = re.compile(
    r'(?:bcryptprimitives|combase|concord_tsnet|ucrtbased?|msvcrtd?|'
    r'(?:vcruntime|msvcp|msvcr|concrt|vcomp|vccorlib)\d+[a-z0-9_]*|'
    r'api-ms-win-crt-.+|api-ms-win-core-winrt-.+|'
    r'api-ms-win-core-(?:libraryloader|synch)-(?!l1-1-0\.)l\d+-\d+-\d+)\.dll', re.I)
BANNED_SYMBOLS = {
    'ProcessPrng', 'WaitOnAddress', 'WakeByAddressSingle', 'WakeByAddressAll',
    'GetSystemTimePreciseAsFileTime', 'SetThreadDescription', 'GetThreadDescription',
    'CreateFile2', 'GetOverlappedResultEx', 'VirtualAlloc2', 'MapViewOfFile3',
    'PrefetchVirtualMemory', 'GetCurrentPackageId', 'GetPackageFamilyName',
    'IsWow64Process2', 'SetProcessMitigationPolicy', 'GetCurrentThreadStackLimits',
    'AddDllDirectory', 'RemoveDllDirectory', 'SetDefaultDllDirectories',
    # ntdll wait completion packets (Windows 8+): statically imported by vendored mio, they
    # stopped concord.exe loading on Win7 (STATUS_ENTRYPOINT_NOT_FOUND) while this gate passed.
    # Symbol-level checks must cover ntdll too, not only DLL names and kernel32.
    'NtCreateWaitCompletionPacket', 'NtAssociateWaitCompletionPacket',
    'NtCancelWaitCompletionPacket',
}


def check_pe(path, subsystem):
    data = path.read_bytes()
    if len(data) < 64 or data[:2] != b'MZ':
        raise SystemExit(f'{path}: missing DOS header')
    pe, = struct.unpack_from('<I', data, 0x3c)
    opt = pe + 24
    if pe < 64 or opt > len(data) or data[pe:pe+4] != b'PE\0\0':
        raise SystemExit(f'{path}: missing PE header')
    machine, = struct.unpack_from('<H', data, pe + 4)
    size, = struct.unpack_from('<H', data, pe + 20)
    if size < 70 or opt + size > len(data):
        raise SystemExit(f'{path}: truncated optional header')
    magic, = struct.unpack_from('<H', data, opt)
    version = struct.unpack_from('<HH', data, opt + 48)
    kind, = struct.unpack_from('<H', data, opt + 68)
    print(f'{path}: machine={machine:#x} magic={magic:#x} subsystem={kind} version={version}')
    if (machine, magic) != (0x14c, 0x10b) or version > (6, 1):
        raise SystemExit(f'{path}: expected PE32 i386, subsystem version <= 6.1')
    if subsystem is not None and kind != subsystem:
        raise SystemExit(f'{path}: expected subsystem {subsystem}, got {kind}')


def check_imports(path, dumpbin):
    output = subprocess.check_output([dumpbin, '/nologo', '/imports', path],
                                     encoding='ascii', errors='replace')
    print(output)
    dll = None
    named = 0
    for line in output.splitlines():
        field = line.strip()
        if re.fullmatch(r'[\w.-]+\.dll', field, re.I):
            dll = field
            if BANNED_DLL.fullmatch(dll):
                raise SystemExit(f'{path}: forbidden DLL import {dll}')
        elif dll and (entry := re.fullmatch(r'(?:[0-9a-fA-F]+\s+)+([\w@$?]+)', field)):
            named += 1
            if entry[1] in BANNED_SYMBOLS:
                raise SystemExit(f'{path}: forbidden import {dll}!{entry[1]}')
    if not named:
        raise SystemExit(f'{path}: no named imports recognized in dumpbin output')


def audit(root, sciter_only):
    vswhere = Path(os.environ['ProgramFiles(x86)']) / 'Microsoft Visual Studio/Installer/vswhere.exe'
    paths = subprocess.check_output([
        vswhere, '-utf8', '-latest', '-products', '*', '-requires',
        'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-find',
        r'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe'
    ], encoding='utf-8-sig').splitlines()
    if not paths:
        raise SystemExit('No dumpbin in the Visual Studio C++ toolset')
    dumpbin = max(map(Path, paths), key=lambda p: tuple(map(int, p.parents[3].name.split('.'))))
    print(f'Using {dumpbin}')

    if sciter_only:
        check_pe(root / 'sciter.dll', 2)
        check_imports(root / 'sciter.dll', dumpbin)
        return
    for name in ('geoip.metadb', 'GeoSite.dat', 'ASN.mmdb', 'GEO-DATA.txt'):
        if not (root / name).is_file() or not (root / name).stat().st_size:
            raise SystemExit(f'Missing or empty packaged geo file: {name}')
    expected = {'flclash32.exe': 2, 'concord.exe': 3, 'helper.exe': 3, 'sciter.dll': 2}
    binaries = {p.relative_to(root).as_posix().lower(): p for p in root.rglob('*')
                if p.is_file() and p.suffix.lower() in ('.exe', '.dll')}
    if binaries.keys() != expected.keys():
        raise SystemExit(f'Expected only three EXEs and sciter.dll (no tsnet or CRT DLLs), found {list(binaries)}')

    wintun = Path('concord/assets/wintun/x86/wintun.dll')
    for path in [*binaries.values(), wintun]:
        check_pe(path, expected.get(path.name.lower()))
        check_imports(path, dumpbin)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--sciter-only', action='store_true')
    audit(Path('dist/FlClash32'), parser.parse_args().sciter_only)
