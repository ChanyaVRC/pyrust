#!/usr/bin/env python3
"""Offline unit tests for tools/capi_inventory.py (#4353), on synthetic PE/ELF bytes."""

import contextlib
import io
import json
import struct
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS_DIR))
import capi_inventory  # noqa: E402


def build_pe(imports, wide=True):
    """Minimal PE with one section holding the import directory.

    `imports` maps DLL name -> symbol names (an int is an import by ordinal).
    """
    step = 8 if wide else 4
    base, raw = 0x1000, 0x200
    body = bytearray(20 * (len(imports) + 1))

    def alloc(blob):
        rva = base + len(body)
        body.extend(blob)
        return rva

    descs = []
    for dll, syms in imports.items():
        name = alloc(dll.encode() + b"\0")
        entries = [
            (1 << (step * 8 - 1)) | s if isinstance(s, int) else alloc(b"\0\0" + s.encode() + b"\0")
            for s in syms
        ]
        thunks = alloc(b"".join(e.to_bytes(step, "little") for e in entries + [0]))
        descs.append(struct.pack("<IIIII", thunks, 0, 0, name, thunks))
    body[: 20 * len(descs)] = b"".join(descs)

    pe, opt_size = 0x40, 240 if wide else 224
    ndirs_off, dirs_off = (108, 112) if wide else (92, 96)
    opt = bytearray(opt_size)
    struct.pack_into("<H", opt, 0, 0x20B if wide else 0x10B)
    struct.pack_into("<I", opt, ndirs_off, 16)
    struct.pack_into("<II", opt, dirs_off + 8, base, len(body))
    head = bytearray(raw)
    head[:2] = b"MZ"
    struct.pack_into("<I", head, 0x3C, pe)
    head[pe : pe + 4] = b"PE\0\0"
    struct.pack_into("<HHIIIHH", head, pe + 4, 0x8664, 1, 0, 0, 0, opt_size, 0x2022)
    head[pe + 24 : pe + 24 + opt_size] = opt
    sec = pe + 24 + opt_size
    head[sec : sec + 8] = b".idata\0\0"
    struct.pack_into("<IIII", head, sec + 8, len(body), base, len(body), raw)
    return bytes(head + body)


def build_elf(needed, undefined, defined=("PyInit_demo",)):
    """Minimal ELF64 LE with .dynstr, .dynsym and .dynamic sections."""
    strtab = bytearray(b"\0")

    def string(s):
        off = len(strtab)
        strtab.extend(s.encode() + b"\0")
        return off

    dynamic = b"".join(struct.pack("<qQ", 1, string(n)) for n in needed) + struct.pack("<qQ", 0, 0)
    dynsym = bytes(24)
    for name in undefined:
        dynsym += struct.pack("<IBBHQQ", string(name), 0x12, 0, 0, 0, 0)
    for name in defined:
        dynsym += struct.pack("<IBBHQQ", string(name), 0x12, 0, 1, 0x1000, 8)
    blobs = [bytes(strtab), dynsym, dynamic]
    offsets, pos = [], 64
    for blob in blobs:
        offsets.append(pos)
        pos += len(blob)

    def shdr(kind, off, size, link):
        return struct.pack("<IIQQQQIIQQ", 0, kind, 0, 0, off, size, link, 0, 8, 0)

    shdrs = bytes(64) + b"".join(
        shdr(kind, off, len(blob), link)
        for (kind, link), off, blob in zip([(3, 0), (11, 1), (6, 1)], offsets, blobs)
    )
    header = bytearray(64)
    header[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<Q", header, 0x28, pos)
    struct.pack_into("<HH", header, 0x3A, 64, 4)
    return bytes(header) + b"".join(blobs) + shdrs


class ParsePeTests(unittest.TestCase):
    def test_pe32_plus_imports(self):
        data = build_pe(
            {
                "python3.dll": ["PyType_FromSpec", "_Py_NoneStruct"],
                "KERNEL32.dll": ["GetLastError", 7],
            }
        )
        dlls, symbols = capi_inventory.parse_pe(data)
        self.assertEqual(dlls, ["python3.dll", "KERNEL32.dll"])
        self.assertEqual(symbols, ["PyType_FromSpec", "_Py_NoneStruct", "GetLastError", "#7"])

    def test_pe32_imports(self):
        data = build_pe({"python312.dll": ["PyLong_FromLong"]}, wide=False)
        self.assertEqual(
            capi_inventory.parse_pe(data), (["python312.dll"], ["PyLong_FromLong"])
        )

    def test_no_imports(self):
        self.assertEqual(capi_inventory.parse_pe(build_pe({})), ([], []))

    def test_rejects_bad_input(self):
        good = build_pe({"python3.dll": ["PyType_FromSpec"]})
        for bad in (b"", b"MZ", b"not a pe file" * 10, good[:0x100], good[:-3]):
            with self.assertRaises(ValueError, msg=repr(bad[:8])):
                capi_inventory.parse_pe(bad)


class ParseElfTests(unittest.TestCase):
    def test_needed_and_undefined_symbols(self):
        data = build_elf(["libc.so.6", "libpython3.12.so.1.0"], ["PyType_Ready", "_Py_Dealloc", "malloc"])
        needed, symbols = capi_inventory.parse_elf(data)
        self.assertEqual(needed, ["libc.so.6", "libpython3.12.so.1.0"])
        self.assertEqual(symbols, ["PyType_Ready", "_Py_Dealloc", "malloc"])  # PyInit_demo is defined

    def test_rejects_bad_input(self):
        good = build_elf([], ["PyType_Ready"])
        elf32 = bytearray(good)
        elf32[4] = 1
        for bad in (b"", b"\x7fELF", b"MZ" + bytes(100), bytes(elf32), good[:100]):
            with self.assertRaises(ValueError, msg=repr(bad[:8])):
                capi_inventory.parse_elf(bad)


class InspectTests(unittest.TestCase):
    def test_classification_and_groups(self):
        data = build_pe(
            {
                "python3.dll": [
                    "PyObject_GetAttr",
                    "PyObject_Call",
                    "PyErr_SetString",
                    "Py_DecRef",
                    "PyFoo_Bar",
                    "_Py_NoneStruct",
                    "_PyFoo",
                ],
                "VCRUNTIME140.dll": ["memcpy"],
            }
        )
        r = capi_inventory.inspect_binary("pkg/mod.pyd", data)
        self.assertEqual(r["format"], "pe")
        self.assertEqual(r["libraries"], ["python3.dll", "VCRUNTIME140.dll"])
        self.assertEqual(r["python_libraries"], ["python3.dll"])
        self.assertEqual(r["abi"], "abi3")
        self.assertEqual((r["public_count"], r["private_count"]), (5, 2))
        self.assertEqual(
            r["groups"],
            {
                "(other Py*)": 1,
                "(other _Py*)": 1,
                "PyErr_": 1,
                "PyObject_": 2,
                "Py_": 1,
                "_Py_": 1,
            },
        )
        self.assertEqual(r["symbols"], sorted(r["symbols"]))
        self.assertNotIn("memcpy", r["symbols"])

    def test_abi_tiers(self):
        tier = capi_inventory.abi_tier
        self.assertEqual(tier(["python312.dll"], "a.pyd"), "cp312")
        self.assertEqual(tier(["python312_d.dll"], "a.pyd"), "cp312")
        self.assertEqual(tier(["libpython3.13.so.1.0"], "a.so"), "cp313")
        self.assertEqual(tier(["libpython3.so"], "a.so"), "abi3")
        self.assertEqual(tier(["python3.dll", "python312.dll"], "a.pyd"), "mixed")
        self.assertEqual(tier([], "a.abi3.so"), "abi3")
        self.assertEqual(tier([], "a.cp312-win_amd64.pyd"), "cp312")
        self.assertEqual(tier([], "a.so"), "unknown")

    def test_elf_without_libpython_uses_filename_tag(self):
        data = build_elf(["libc.so.6"], ["PyType_FromSpec"])
        r = capi_inventory.inspect_binary("pkg/mod.abi3.so", data)
        self.assertEqual((r["format"], r["python_libraries"], r["abi"]), ("elf", [], "abi3"))
        self.assertEqual((r["public_count"], r["private_count"]), (1, 0))


class CliTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.pyd = build_pe({"python3.dll": ["PyType_FromSpec", "_Py_NoneStruct"]})
        self.so = build_elf(["libc.so.6"], ["PyType_FromSpec"])

    def run_main(self, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = capi_inventory.main([str(a) for a in args])
        return code, out.getvalue()

    def test_wheel_inspects_every_extension_member(self):
        whl = self.dir / "demo-1.0-cp312-cp312-win_amd64.whl"
        with zipfile.ZipFile(whl, "w") as zf:
            zf.writestr("demo/a.cp312-win_amd64.pyd", self.pyd)
            zf.writestr("demo/b.abi3.so", self.so)
            zf.writestr("demo/__init__.py", "")
        code, out = self.run_main("--json", whl)
        self.assertEqual(code, 0)
        results = json.loads(out)
        self.assertEqual(
            [(r["path"], r["format"], r["abi"]) for r in results],
            [
                (f"{whl.name}!demo/a.cp312-win_amd64.pyd", "pe", "abi3"),
                (f"{whl.name}!demo/b.abi3.so", "elf", "abi3"),
            ],
        )
        self.assertEqual(results[0]["symbols"], ["PyType_FromSpec", "_Py_NoneStruct"])

    def test_table_output(self):
        pyd = self.dir / "m.pyd"
        pyd.write_bytes(self.pyd)
        code, out = self.run_main(pyd)
        self.assertEqual(code, 0)
        header, row, groups = out.splitlines()
        self.assertEqual(header.split(), ["binary", "fmt", "abi", "python", "libs", "Py*", "_Py*"])
        self.assertEqual(row.split(), ["m.pyd", "pe", "abi3", "python3.dll", "1", "1"])
        self.assertEqual(groups, "m.pyd: PyType_=1 _Py_=1")

    def test_errors_are_reported_and_fail_the_run(self):
        bad = self.dir / "bad.pyd"
        bad.write_bytes(b"garbage")
        txt = self.dir / "notes.txt"
        txt.write_text("x")
        notzip = self.dir / "bad.whl"
        notzip.write_bytes(b"garbage")
        for path in (bad, txt, notzip, self.dir / "missing.so"):
            code, out = self.run_main("--json", path)
            self.assertEqual(code, 1, path.name)
            results = json.loads(out)
            self.assertEqual(len(results), 1)
            self.assertIn("error", results[0])


if __name__ == "__main__":
    unittest.main()
