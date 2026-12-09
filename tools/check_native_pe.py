"""Read bounded PE64 import metadata. Never load or execute the inspected binary."""
import argparse
import json
import pathlib
import re
import struct

MAX_BYTES = 64 * 1024 * 1024
MAX_DESCRIPTORS = 256
MAX_NAME = 128
SYSTEM_DLLS = frozenset('''
advapi32 avrt authz bcrypt bcryptprimitives bluetoothapis cabinet cfgmgr32
clbcatq comctl32 comdlg32 combase credui crypt32 cryptbase cryptnet cryptsp
d2d1 d3d9 d3d11 d3d12 dbghelp dhcpcsvc dnsapi dplayx dsound duser dwmapi
dwrite dxgi faultrep fwpuclnt gdi32 gdiplus hid imm32 iphlpapi kernel32
kernelbase mpr msacm32 msimg32 msvcrt mswsock ncrypt netapi32 normaliz
ntdll ole32 oleacc oleaut32 opengl32 pdh powrprof profapi propsys psapi
rasapi32 rpcrt4 secur32 setupapi shcore shell32 shlwapi srvcli sspicli
ucrtbase uiautomationcore urlmon user32 userenv usp10 uxtheme version
wevtapi windowscodecs winhttp wininet winmm winspool winsta wintrust
winusb wldap32 ws2_32 wtsapi32
'''.split())
DLL_NAME = re.compile(r'[A-Za-z0-9][A-Za-z0-9_.+-]*\.dll', re.IGNORECASE | re.ASCII)


def parse_imports(data):
    """Return sorted lowercase ordinary and delay-load DLL imports, or raise ValueError."""
    if not isinstance(data, bytes) or len(data) > MAX_BYTES:
        raise ValueError('PE exceeds the bounded file size')

    def unpack(fmt, offset):
        size = struct.calcsize(fmt)
        if offset < 0 or offset + size > len(data):
            raise ValueError('Truncated PE structure')
        return struct.unpack_from(fmt, data, offset)

    if len(data) < 64 or data[:2] != b'MZ':
        raise ValueError('Missing DOS header')
    pe, = unpack('<I', 0x3c)
    if pe < 64 or data[pe:pe + 4] != b'PE\0\0':
        raise ValueError('Missing PE signature')
    machine, count, _, _, _, optional_size, _ = unpack('<HHIIIHH', pe + 4)
    if machine != 0x8664 or not 1 <= count <= 96:
        raise ValueError('Expected bounded AMD64 PE sections')
    optional = pe + 24
    if optional_size < 112 or optional + optional_size > len(data):
        raise ValueError('Truncated PE optional header')
    if unpack('<H', optional)[0] != 0x20b:
        raise ValueError('Expected PE32+ optional header')
    header_size, = unpack('<I', optional + 60)
    directory_count, = unpack('<I', optional + 108)
    section_start = optional + optional_size
    if not section_start + count * 40 <= header_size <= len(data):
        raise ValueError('Invalid PE header extent')
    if directory_count > 16 or 112 + directory_count * 8 > optional_size:
        raise ValueError('Invalid PE directory extent')
    sections = []
    for i in range(count):
        size, rva, raw_size, raw_offset = unpack('<IIII', section_start + i * 40 + 8)
        span = max(size, raw_size)
        if rva + span > 0x100000000 or raw_offset + raw_size > len(data):
            raise ValueError('Invalid PE section extent')
        if span and rva < header_size:
            raise ValueError('PE section overlaps headers')
        if any(span and end > rva and rva + span > start for start, end, _, _ in sections):
            raise ValueError('Ambiguous overlapping PE sections')
        sections.append((rva, rva + span, raw_offset, raw_size))

    def offset(rva, size):
        if rva < 0 or size < 0 or rva + size > 0x100000000:
            raise ValueError('Invalid PE RVA')
        if rva < header_size and rva + size <= header_size:
            return rva
        for start, end, raw, raw_size in sections:
            if start <= rva < end and rva + size <= end:
                delta = rva - start
                if delta + size > raw_size:
                    raise ValueError('PE RVA points into unbacked section data')
                return raw + delta
        raise ValueError('PE RVA is outside mapped file data')

    def dll_name(rva):
        name = bytearray()
        for i in range(MAX_NAME):
            value = data[offset(rva + i, 1)]
            if value == 0:
                try:
                    name = name.decode('ascii')
                except UnicodeDecodeError as error:
                    raise ValueError('Non-ASCII DLL import name') from error
                if not DLL_NAME.fullmatch(name):
                    raise ValueError('Invalid DLL import basename')
                return name.lower()
            name.append(value)
        raise ValueError('DLL import name exceeds bounded length')

    imports = set()
    for index, stride in [(1, 20), (13, 32)]:
        if directory_count <= index:
            continue
        rva, size = unpack('<II', optional + 112 + index * 8)
        if not rva and not size:
            continue
        if not rva or not stride <= size <= MAX_BYTES or rva + size > 0x100000000:
            raise ValueError('Invalid import directory extent')
        terminated = False
        for i in range(min(size // stride, MAX_DESCRIPTORS)):
            fields = unpack('<' + 'I' * (stride // 4), offset(rva + i * stride, stride))
            if not any(fields):
                terminated = True
                break
            if index == 13 and fields[0] != 1:
                raise ValueError('Unsupported non-RVA delay import descriptor')
            imports.add(dll_name(fields[3] if index == 1 else fields[1]))
        if not terminated:
            raise ValueError('Unterminated or excessive import descriptors')
    return sorted(imports)


def non_system_imports(imports):
    """Fail closed for unknown DLLs, including compiler redistributable runtimes."""
    return [name for name in imports if not (
        name.removesuffix('.dll') in SYSTEM_DLLS
        or name.startswith(('api-ms-win-', 'ext-ms-win-'))
    )]


def inspect_file(path, require_system_runtime=False):
    with pathlib.Path(path).open('rb') as stream:
        data = stream.read(MAX_BYTES + 1)
    imports = parse_imports(data)
    external = non_system_imports(imports)
    return {'passed': not (require_system_runtime and external),
            'format': 'PE32+ AMD64', 'imports': imports,
            'nonSystemImports': external}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--require-system-runtime', action='store_true')
    parser.add_argument('path', type=pathlib.Path)
    args = parser.parse_args(argv)
    try:
        result = inspect_file(args.path, args.require_system_runtime)
    except (ValueError, OSError) as error:
        result = {'passed': False, 'error': str(error) if isinstance(error, ValueError)
                  else 'Cannot read native executable'}
    print(json.dumps(result, sort_keys=True))
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
