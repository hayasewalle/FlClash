"""Win7 PE and import gate, also applied to Sciter in the Win10 package."""

import argparse
import os
import re
import struct
import subprocess
from pathlib import Path

BANNED_DLL = re.compile(
    r'(?:bcryptprimitives|combase|concord_tsnet|ucrtbased?|msvcrtd?|'
    r'shcore|sechost|onecore[a-z0-9_]*|msvcp_win|pathcch|twinapi[a-z0-9_]*|'
    r'(?:vcruntime|msvcp|msvcr|concrt|vcomp|vccorlib)\d+[a-z0-9_]*|'
    # ext-ms-win-* API sets exist only on Windows 8+.
    r'ext-ms-win-.+|'
    r'api-ms-win-crt-.+|api-ms-win-core-winrt-.+|api-ms-win-winrt-.+|'
    # Stock Windows 7 SP1 API sets end in -l1-1-0. Anything else
    # (file-l1-2-0, processthreads-l1-1-1, synch-l1-2-0, libraryloader-l1-2-0,
    # localization-l1-2-0, ...) is Windows 8+ and fails the load there.
    r'api-ms-win-(?!.*-l1-1-0\.dll$).+)\.dll', re.I)
BANNED_SYMBOLS = {
    'ProcessPrng', 'WaitOnAddress', 'WakeByAddressSingle', 'WakeByAddressAll',
    'RtlWaitOnAddress', 'RtlWakeByAddressSingle', 'RtlWakeByAddressAll',
    'GetSystemTimePreciseAsFileTime', 'SetThreadDescription', 'GetThreadDescription',
    'CreateFile2', 'GetOverlappedResultEx', 'VirtualAlloc2', 'MapViewOfFile3',
    'PrefetchVirtualMemory', 'GetCurrentPackageId', 'GetPackageFamilyName',
    'GetPackageId', 'GetPackagePath', 'GetCurrentPackageFullName',
    'FindPackagesByPackageFamily', 'AppPolicyGetProcessTerminationMethod',
    'IsWow64Process2', 'SetProcessMitigationPolicy', 'GetCurrentThreadStackLimits',
    'AddDllDirectory', 'RemoveDllDirectory', 'SetDefaultDllDirectories',
    # GetFileInformationByHandleEx/SetFileInformationByHandle are Vista+, allowed.
    'OpenFileById',
    'CopyFile2', 'DnsQueryEx', 'DnsCancelQuery', 'DiscardVirtualMemory',
    'OfferVirtualMemory', 'ReclaimVirtualMemory', 'SetThreadInformation',
    'GetThreadInformation', 'GetMemoryErrorHandlingCapabilities',
    'SetProcessDpiAwareness', 'GetProcessDpiAwareness', 'GetDpiForWindow',
    'GetSystemMetricsForDpi', 'AdjustWindowRectExForDpi',
    'EnableNonClientDpiScaling', 'GetThreadDpiAwarenessContext',
    'SetThreadDpiAwarenessContext', 'SetProcessDpiAwarenessContext',
    'RoInitialize', 'RoUninitialize', 'WindowsCreateString',
    'CoCreateInstanceFromApp', 'GetCurrentApplicationUserModelId',
    # ntdll wait completion packets (Windows 8+): statically imported by vendored mio, they
    # stopped concord.exe loading on Win7 (STATUS_ENTRYPOINT_NOT_FOUND) while this gate passed.
    # Symbol-level checks must cover ntdll too, not only DLL names and kernel32.
    'NtCreateWaitCompletionPacket', 'NtAssociateWaitCompletionPacket',
    'NtCancelWaitCompletionPacket',
}
# Whole families that only exist on Windows 8+ (WinHttp WebSocket is Win8,
# PathCch* is Win8, the wake-by-address family is Win8).
BANNED_SYMBOL_PREFIXES = (
    'WinHttpWebSocket', 'WakeByAddress', 'RtlWakeByAddress', 'PathCch',
)
# Ordinal-only imports in the hash-pinned sciter.dll (fetch_sciter.py pins
# its SHA-256). That exact binary already loads and runs on the Win7 target,
# so these ordinals resolve there; any other ordinal stays unverifiable.
# SHELL32 #74 SHCreateStdEnumFmtEtc, #727 SHGetImageList (XP+);
# OLEAUT32 #4 SysAllocStringLen, #6 SysFreeString, #16 SafeArrayDestroy,
# #26 SafeArrayPutElement and #411, WINSPOOL #203: classic automation /
# print-spooler entries in that pinned binary.
ALLOWED_ORDINALS = {
    ('shell32.dll', 74), ('shell32.dll', 727),
    ('oleaut32.dll', 4), ('oleaut32.dll', 6), ('oleaut32.dll', 16),
    ('oleaut32.dll', 26), ('oleaut32.dll', 411),
    ('winspool.drv', 203),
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


def check_import_output(path, output):
    dll = None
    named = 0
    for line in output.splitlines():
        field = line.strip()
        if re.fullmatch(r'[\w.-]+\.(?:dll|drv)', field, re.I):
            dll = field
            if BANNED_DLL.fullmatch(dll):
                raise SystemExit(f'{path}: forbidden DLL import {dll}')
        elif dll and (ordinal := re.fullmatch(r'Ordinal\s+(\d+)', field, re.I)):
            # WS2_32 exports the classic Winsock calls by ordinal only
            # (1 accept, 2 bind, 3 closesocket, 4 connect, ... 23 send,
            # 52 gethostbyname era); all predate Windows 7. Any other
            # ordinal import names no symbol and cannot be verified.
            if (dll.lower() == 'ws2_32.dll' and int(ordinal[1]) <= 151) or \
                    (dll.lower(), int(ordinal[1])) in ALLOWED_ORDINALS:
                named += 1
                continue
            raise SystemExit(f'{path}: ordinal import {dll}!#{ordinal[1]} cannot be verified')
        elif dll and (entry := re.fullmatch(r'(?:[0-9a-fA-F]+\s+)+([\w@$?]+)', field)):
            named += 1
            if entry[1] in BANNED_SYMBOLS or entry[1].startswith(BANNED_SYMBOL_PREFIXES):
                raise SystemExit(f'{path}: forbidden import {dll}!{entry[1]}')
    if not named:
        raise SystemExit(f'{path}: no named imports recognized in dumpbin output')


def check_imports(path, dumpbin):
    output = subprocess.check_output([dumpbin, '/nologo', '/imports', path],
                                     encoding='ascii', errors='replace')
    print(output)
    check_import_output(path, output)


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
