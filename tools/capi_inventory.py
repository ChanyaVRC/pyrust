#!/usr/bin/env python3
"""Inventory the CPython C-API symbols imported by extension binaries (#4353).

Reads .whl (every .pyd/.so member), .pyd (PE) and .so (ELF64 little-endian)
files with the standard library only and reports, per binary, the Python
runtime libraries it links, an ABI tier hint, and the Py*/_Py* symbols it needs.

shortcut: PE delay-load imports and Mach-O/ELF32/big-endian are not parsed
(delay-load imports are silently ignored; the other formats are reported as
errors), upgrade when a target wheel needs them.
"""

import argparse
import json
import re
import struct
import sys
import zipfile
from collections import Counter
from pathlib import Path

GROUP_PREFIXES = (
    "PyObject_",
    "PyType_",
    "PyLong_",
    "PyUnicode_",
    "PyBytes_",
    "PyTuple_",
    "PyList_",
    "PyDict_",
    "PyErr_",
    "PyModule_",
    "PyBuffer_",
    "PyMemoryView_",
    "PyEval_",
    "PyGILState_",
    "PyArg_",
    "Py_",
    "_Py_",
)
# python3.dll -> abi3, python312.dll / libpython3.12.so.1.0 -> cp312
_PY_LIB = re.compile(r"^(?:lib)?python3(?:\.?(\d+))?(?:_d)?\.")
_FILE_TAG = re.compile(r"\.(abi3|cp3\d+)[.-]")


def _cstr(data, off):
    if not 0 <= off < len(data):
        raise ValueError("string offset outside the file")
    end = data.find(b"\0", off)
    if end < 0:
        raise ValueError("unterminated string")
    return data[off:end].decode("latin-1")


def parse_pe(data):
    """Return (imported DLL names, imported symbol names; ordinals as '#N')."""
    try:
        return _parse_pe(data)
    except (struct.error, IndexError) as exc:
        raise ValueError(f"truncated PE file: {exc}") from None


def _parse_pe(data):
    if data[:2] != b"MZ" or len(data) < 0x40:
        raise ValueError("not a PE file (missing MZ header)")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file (missing PE signature)")
    nsec, opt_size = struct.unpack_from("<H12xH", data, pe + 6)
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    if magic not in (0x10B, 0x20B):
        raise ValueError(f"unknown PE optional header magic {magic:#x}")
    wide = magic == 0x20B
    ndirs_off, dirs_off = (opt + 108, opt + 112) if wide else (opt + 92, opt + 96)
    if struct.unpack_from("<I", data, ndirs_off)[0] < 2:
        return [], []
    import_rva = struct.unpack_from("<I", data, dirs_off + 8)[0]
    if import_rva == 0:
        return [], []
    sections = [
        struct.unpack_from("<IIII", data, opt + opt_size + 40 * i + 8) for i in range(nsec)
    ]  # (virtual size, virtual address, raw size, raw pointer)

    def offset(rva):
        for vsize, vaddr, rsize, rptr in sections:
            if vaddr <= rva < vaddr + max(vsize, rsize):
                return rptr + rva - vaddr
        raise ValueError(f"RVA {rva:#x} is not inside any section")

    dlls, symbols = [], []
    desc = offset(import_rva)
    step = 8 if wide else 4
    while True:
        oft, _, _, name_rva, ft = struct.unpack_from("<IIIII", data, desc)
        if not (oft or name_rva or ft):
            break
        dlls.append(_cstr(data, offset(name_rva)))
        thunk = offset(oft or ft)
        while True:
            if len(data) < thunk + step:
                raise ValueError("truncated PE import thunk table")
            entry = int.from_bytes(data[thunk : thunk + step], "little")
            if entry == 0:
                break
            if entry >> (step * 8 - 1):
                symbols.append(f"#{entry & 0xFFFF}")
            else:
                symbols.append(_cstr(data, offset(entry & 0x7FFFFFFF) + 2))
            thunk += step
        desc += 20
    return dlls, symbols


def parse_elf(data):
    """Return (DT_NEEDED names, undefined dynamic symbol names)."""
    try:
        return _parse_elf(data)
    except (struct.error, IndexError) as exc:
        raise ValueError(f"truncated ELF file: {exc}") from None


def _parse_elf(data):
    if data[:4] != b"\x7fELF":
        raise ValueError("not an ELF file")
    if data[4:6] != b"\x02\x01":
        raise ValueError("only ELF64 little-endian is supported")
    shoff = struct.unpack_from("<Q", data, 0x28)[0]
    shentsize, shnum = struct.unpack_from("<HH", data, 0x3A)
    sections = [
        struct.unpack_from("<II8x8xQQII", data, shoff + shentsize * i)
        for i in range(shnum)
    ]  # (name, type, offset, size, link, info)

    def table(index):
        _, _, off, size, _, _ = sections[index]
        return data[off : off + size]

    needed, symbols = [], []
    for _, kind, off, size, link, _ in sections:
        if kind not in (6, 11):  # SHT_DYNAMIC, SHT_DYNSYM
            continue
        strtab = table(link)
        body = data[off : off + size]
        if kind == 6:
            for pos in range(0, len(body) - 15, 16):
                tag, val = struct.unpack_from("<qQ", body, pos)
                if tag == 1:  # DT_NEEDED
                    needed.append(_cstr(strtab, val))
        else:
            for pos in range(0, len(body) - 23, 24):
                name, _, _, shndx = struct.unpack_from("<IBBH", body, pos)
                if shndx == 0 and name:  # SHN_UNDEF
                    symbols.append(_cstr(strtab, name))
    return needed, symbols


def abi_tier(python_libs, filename):
    tiers = set()
    for lib in python_libs:
        digits = _PY_LIB.match(lib.lower()).group(1)
        tiers.add("abi3" if digits is None else f"cp3{digits}")
    if len(tiers) > 1:
        return "mixed"
    if tiers:
        return tiers.pop()
    tag = _FILE_TAG.search(filename)
    return tag.group(1) if tag else "unknown"


def inspect_binary(label, data):
    """Inventory one binary; `label` is its name (also used for the filename tag)."""
    parse = parse_pe if data[:2] == b"MZ" else parse_elf
    libraries, imports = parse(data)
    py = sorted({s for s in imports if s.startswith(("Py", "_Py"))})
    python_libs = [lib for lib in libraries if _PY_LIB.match(lib.lower())]
    groups = Counter(
        next((p for p in GROUP_PREFIXES if s.startswith(p)), None)
        or ("(other _Py*)" if s.startswith("_") else "(other Py*)")
        for s in py
    )
    return {
        "path": label,
        "format": "pe" if data[:2] == b"MZ" else "elf",
        "libraries": libraries,
        "python_libraries": python_libs,
        "abi": abi_tier(python_libs, label.rsplit("/", 1)[-1]),
        "public_count": sum(not s.startswith("_") for s in py),
        "private_count": sum(s.startswith("_") for s in py),
        "groups": dict(sorted(groups.items())),
        "symbols": py,
    }


def _is_extension(name):
    return name.lower().endswith((".pyd", ".so"))


def inventory(path):
    """Yield one result dict per extension binary under `path`."""
    path = Path(path)
    if path.suffix.lower() == ".whl":
        with zipfile.ZipFile(path) as zf:
            members = [(f"{path.name}!{n}", n) for n in zf.namelist() if _is_extension(n)]
            blobs = [(label, zf.read(n)) for label, n in members]
    elif _is_extension(path.name):
        blobs = [(path.name, path.read_bytes())]
    else:
        raise ValueError("unsupported file type (expected .whl, .pyd or .so)")
    for label, data in blobs:
        try:
            yield inspect_binary(label, data)
        except ValueError as exc:
            yield {"path": label, "error": str(exc)}


def _table(results):
    rows = [("binary", "fmt", "abi", "python libs", "Py*", "_Py*")]
    for r in results:
        if "error" in r:
            rows.append((r["path"], "ERROR", r["error"], "", "", ""))
        else:
            rows.append(
                (
                    r["path"],
                    r["format"],
                    r["abi"],
                    ",".join(r["python_libraries"]) or "-",
                    str(r["public_count"]),
                    str(r["private_count"]),
                )
            )
    widths = [max(len(row[i]) for row in rows) for i in range(6)]
    lines = ["  ".join(c.ljust(w) for c, w in zip(row, widths)).rstrip() for row in rows]
    for r in results:
        if "groups" in r:
            groups = " ".join(f"{k}={v}" for k, v in r["groups"].items())
            lines.append(f"{r['path']}: {groups or '(no Py* imports)'}")
    return "\n".join(lines)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("paths", nargs="+", help=".whl, .pyd or .so files")
    ap.add_argument("--json", action="store_true", help="emit JSON instead of a table")
    args = ap.parse_args(argv)
    results = []
    for p in args.paths:
        try:
            results.extend(inventory(p))
        except (OSError, ValueError, zipfile.BadZipFile) as exc:
            results.append({"path": str(p), "error": str(exc)})
    print(json.dumps(results, indent=2) if args.json else _table(results))
    return 1 if any("error" in r for r in results) else 0


if __name__ == "__main__":
    sys.exit(main())
