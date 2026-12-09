"""Synthetic PE byte fixtures only. No binary is loaded or executed by this suite."""
import importlib.util
import pathlib
import struct
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('native_pe_under_test', ROOT / 'tools/check_native_pe.py')
pe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pe)


def fixture(names=('KERNEL32.dll',), delay=False):
    data = bytearray(0x1000)
    data[:2] = b'MZ'
    struct.pack_into('<I', data, 0x3c, 0x80)
    data[0x80:0x84] = b'PE\0\0'
    struct.pack_into('<HHIIIHH', data, 0x84, 0x8664, 1, 0, 0, 0, 240, 2)
    optional = 0x98
    struct.pack_into('<H', data, optional, 0x20b)
    struct.pack_into('<I', data, optional + 60, 0x200)
    struct.pack_into('<I', data, optional + 108, 16)
    stride = 32 if delay else 20
    struct.pack_into('<II', data, optional + 112 + (13 if delay else 1) * 8,
                     0x1000, stride * (len(names) + 1))
    section = optional + 240
    data[section:section + 8] = b'.rdata\0\0'
    struct.pack_into('<IIII', data, section + 8, 0xe00, 0x1000, 0xe00, 0x200)
    for i, name in enumerate(names):
        rva = 0x1400 + i * 128
        if delay:
            struct.pack_into('<8I', data, 0x200 + i * stride, 1, rva, 0, 0, 0, 0, 0, 0)
        else:
            struct.pack_into('<5I', data, 0x200 + i * stride, 0, 0, 0, rva, 0)
        encoded = name.encode('ascii') + b'\0'
        data[0x600 + i * 128:0x600 + i * 128 + len(encoded)] = encoded
    return data


class NativePETests(unittest.TestCase):
    def test_system_imports_and_cli_contract(self):
        data = fixture(('KERNEL32.dll', 'api-ms-win-core-synch-l1-2-0.dll', 'ucrtbase.dll'))
        names = pe.parse_imports(bytes(data))
        self.assertEqual(len(names), 3)
        self.assertEqual(pe.non_system_imports(names), [])
        with tempfile.TemporaryDirectory() as name:
            path = pathlib.Path(name) / 'fixture.exe'
            path.write_bytes(data)
            self.assertTrue(pe.inspect_file(path, True)['passed'])

    def test_redistributable_and_unknown_dlls_fail_closed(self):
        for name in ['VCRUNTIME140.dll', 'MSVCP140.dll', 'libgcc_s_seh-1.dll',
                     'libstdc++-6.dll', 'libwinpthread-1.dll', 'unknown-vendor.dll']:
            with self.subTest(name=name):
                data = fixture((name,))
                names = pe.parse_imports(bytes(data))
                self.assertEqual(pe.non_system_imports(names), [name.lower()])

    def test_delay_imports_are_checked(self):
        self.assertEqual(pe.non_system_imports(pe.parse_imports(bytes(fixture(('VCRUNTIME140.dll',), True)))),
                         ['vcruntime140.dll'])
        data = fixture(delay=True)
        struct.pack_into('<I', data, 0x200, 0)
        with self.assertRaises(ValueError):
            pe.parse_imports(bytes(data))

    def test_truncation_and_invalid_rvas_rejected(self):
        for data in [b'', b'MZ', bytes(fixture())[:100], bytes(fixture())[:0x210]]:
            with self.assertRaises(ValueError):
                pe.parse_imports(data)
        for location in [0x98 + 112 + 8, 0x200 + 12]:
            data = fixture()
            struct.pack_into('<I', data, location, 0xfffffff0)
            with self.assertRaises(ValueError):
                pe.parse_imports(bytes(data))

    def test_names_are_bounded_ascii_basenames(self):
        for name in ['a' * 128, '../outside.dll', 'folder/file.dll', 'bad:name.dll', '']:
            with self.assertRaises(ValueError):
                pe.parse_imports(bytes(fixture((name,))))
        data = fixture()
        data[0x600] = 255
        with self.assertRaises(ValueError):
            pe.parse_imports(bytes(data))

    def test_unbacked_rva_and_missing_terminator_rejected(self):
        data = fixture()
        struct.pack_into('<I', data, 0x98 + 240 + 8, 0x2000)
        struct.pack_into('<I', data, 0x200 + 12, 0x2000)
        with self.assertRaises(ValueError):
            pe.parse_imports(bytes(data))
        data = fixture()
        struct.pack_into('<I', data, 0x98 + 112 + 8 + 4, 20)
        with self.assertRaises(ValueError):
            pe.parse_imports(bytes(data))


if __name__ == '__main__':
    unittest.main()
