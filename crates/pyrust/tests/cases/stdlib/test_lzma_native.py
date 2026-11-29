# CPython 3.12.3 parity for the native `lzma` / `_lzma` port (issue #3537).

import _compression
import _lzma
import array
import builtins
import gc
import io
import lzma
import os
import pathlib
import pickle
import sys
import tempfile


def show(label, fn, *args, **kwargs):
    try:
        result = fn(*args, **kwargs)
    except Exception as exc:
        print(label, "!!", type(exc).__name__, exc)
    else:
        print(label, "->", repr(result)[:120])


def kind(label, fn, *args, **kwargs):
    # Only the exception type (platform-specific OSError messages).
    try:
        fn(*args, **kwargs)
    except Exception as exc:
        print(label, "!!", type(exc).__name__)
    else:
        print(label, "-> ok")


def text_bytes(n, seed):
    words = [b"alpha", b"beta", b"gamma", b"delta", b"epsilon", b"zeta", b"eta", b"\n"]
    out = bytearray()
    x = seed
    while len(out) < n:
        x = (x * 1103515245 + 12345) % (1 << 31)
        out += words[x % len(words)] + b" "
    return bytes(out[:n])


def lcg_bytes(n, seed):
    out = bytearray()
    x = seed
    while len(out) < n:
        x = (x * 6364136223846793005 + 1442695040888963407) % (1 << 64)
        out.append(x >> 56)
    return bytes(out)


# Payloads compressed by CPython 3.12.3 (liblzma).
CPY_BIG_XZ = bytes.fromhex(
    "fd377a585a000004e6d6b4460200210116000000742fe5a3e3ffff01535d00000052500a84f99bb28021a969d627e03e"
    "065a5f048d53d404ba39570509c15524de9db871593160a19ff96f4973f2c8ea8cba1a8b29692180fe338366af466dec"
    "9e898a0b83f03c0e898e3fed5fe79e90d91cff32f4b2e03951b2d21415b4c571badb06e3799a9fbb38c1b000ac930baa"
    "0619031208155b9bc848f0322efe2da087c8f0a4e0d251eb8d675692b24d84c5f18631df6a625bc2792dd9f73c73ba74"
    "7407d83ca9562224a166f85a845f3067d2f64b492e7f20ebdbf8100e947877c73f6befb4cd95e26ff6446e06cf0b821a"
    "cbdb7af0578d98ff90c03ee6c1124175ee032896eb13fba728ccaf32bba40e25f258b0ded8561c66f0e21b3976f997ff"
    "8fa3c82ff4adf2db3831307ac077222485ea020402a13c44e52133eb78bcfe6295566a782d83ff4b2648520731d73f75"
    "bd95d3a2e90294589b3625742d601abd2e5faa0f3e4b664290130efef9b3b099000000006d4893c144c44f740001ef02"
    "8080100000912918b1c467fb020000000004595a"
)
CPY_TEXT_XZ = bytes.fromhex(
    "fd377a585a00000ae1fb0ca10200210114000000ffe7ec09e0176f00445d00339849feab4fbe1009ebd229d9f78ef7ac"
    "4be1997d14a587f74b02472de814359bb8ea45d7d62de33a19cef4df986dd5dd7d81eb988cf6a44ad3f056d8499f75d4"
    "2f8100008c429d154e4cd92aaea9c1656b1bcd93c09015c9d2d75bc0c0d7d1ebbf3121f5000178f02e00000021d3fd2c"
    "b6e9df1c02000000000a595a"
)
CPY_TEXT_ALONE = bytes.fromhex(
    "5d00002000ffffffffffffffff00339849feab4fbe1009ebd229d9f78ef7ac4be1997d14a587f74b02472de814359bb8"
    "ea45d7d62de33a19cef4df986dd5dd7d81eb988cf6a44ad3f056d8499f75d5d27fc6bfff60a00000"
)
CPY_RAW_LZMA2 = bytes.fromhex(
    "e0176f00445d0033984a118e943ef8a39c6c4ab9be927076ca18c200c0bd9288d31c21f01682dbffc0d475e13af69862"
    "09054a6ce966cb0f1e438137c3ccaf6481e1b6a2b5a1266b779f0000"
)
CPY_RAW_LZMA1 = bytes.fromhex(
    "0033984a2662ef50e8f1ab490e0b96048635aee1671b4b1a5b8f3168cef7538daa7a0733576a5c863f364a89d896a8eb"
    "0d3b98a2f0a4c581ab054267fb8477b6a8df4ffc4d74ffd5c33000"
)
CPY_RAW_DELTA = bytes.fromhex(
    "e007ff00165d00000052500aa0ef9c54aa09dfd501d3ad987824d5000000"
)
CPY_XZ_X86 = bytes.fromhex(
    "fd377a585a000004e6d6b4460201040021010c00d67c18afe001b700915d0074017c1938b715c1ce317565eecc6c1abf"
    "d294a11e9fe7e1992a2a300d4e7bc0d368891ec6741b462ecfbcac33c9b33c6ee3450198d037acd7bb0e9602cfb35df9"
    "8182d5271684033893d3b21e665a22f8cbb10753e04116a6da9799006dbbff52dd11fa5e0b7dc84286362c09033b4c89"
    "7e3a0becb31a93c20f894bf6e34b6c4109717b6b6cbbf24b10fe489bcf79e02c000000002783e15ff02cb8e80001ad01"
    "b803000071273781b1c467fb020000000004595a"
)
CPY_MULTI_PAD = bytes.fromhex(
    "fd377a585a0000016922de360200210116000000742fe5a301000a73747265616d206f6e657c00002b32e48d00011f0b"
    "3d620e7a9042990d010000000001595a00000000fd377a585a000000ff12d9410200210116000000742fe5a301000973"
    "747265616d2074776f00000000011a0aeea67e7006729e7a010000000000595a0000000000000000"
)
CPY_ALONE_EMPTY = bytes.fromhex("5d00008000ffffffffffffffff0083fffbffffc0000000")

BIG = bytes(range(256)) * 1024
TEXT = text_bytes(6000, 5)
CODE = bytes([0xE8, 1, 0, 0, 0, 0x90, 0xE9, 0x10, 0, 0, 0]) * 40
RAW2 = [{"id": lzma.FILTER_LZMA2, "dict_size": 1 << 20}]
RAW1 = [{"id": lzma.FILTER_LZMA1, "dict_size": 1 << 16, "lc": 0, "lp": 2, "pb": 1}]
RAWD = [{"id": lzma.FILTER_DELTA, "dist": 4}, {"id": lzma.FILTER_LZMA2, "preset": 1}]

# ── 1. Module surface ────────────────────────────────────────────────────────
print("__all__:", lzma.__all__)
print("_lzma names:", sorted(n for n in dir(_lzma) if not n.startswith("__")))
print("lzma names:", sorted(n for n in dir(lzma) if not n.startswith("__")))
print(
    "shared:",
    lzma.LZMACompressor is _lzma.LZMACompressor,
    lzma.LZMADecompressor is _lzma.LZMADecompressor,
    lzma.LZMAError is _lzma.LZMAError,
    lzma.is_check_supported is _lzma.is_check_supported,
    lzma._encode_filter_properties is _lzma._encode_filter_properties,
    lzma._decode_filter_properties is _lzma._decode_filter_properties,
)
print("imports:", lzma.io is io, lzma.os is os, lzma.builtins is builtins, lzma._compression is _compression)
print("modes:", lzma._MODE_CLOSED, lzma._MODE_READ, lzma._MODE_WRITE)
print("class reprs:", repr(lzma.LZMACompressor), repr(lzma.LZMADecompressor), repr(lzma.LZMAError), repr(lzma.LZMAFile))
print("modules:", lzma.LZMACompressor.__module__, lzma.LZMADecompressor.__module__, lzma.LZMAError.__module__, lzma.LZMAFile.__module__)
print("LZMAError mro:", [c.__name__ for c in lzma.LZMAError.__mro__])
print("LZMAFile base:", lzma.LZMAFile.__bases__[0].__name__, lzma.LZMAFile.__bases__[0].__module__)
print("LZMAFile is BufferedIOBase:", issubclass(lzma.LZMAFile, io.BufferedIOBase), issubclass(lzma.LZMAFile, io.IOBase))
print("module doc:", lzma.__doc__.splitlines()[0])
print("class docs:", lzma.LZMAFile.__doc__.splitlines()[0], "|", lzma.LZMACompressor.__doc__.splitlines()[0], "|", lzma.LZMADecompressor.__doc__.splitlines()[0], "|", lzma.LZMAError.__doc__)
print("function docs:", lzma.open.__doc__.splitlines()[0], "|", lzma.compress.__doc__.splitlines()[0], "|", lzma.decompress.__doc__.splitlines()[0])
print("native docs:", lzma.is_check_supported.__doc__.splitlines()[0], "|", lzma._encode_filter_properties.__doc__.splitlines()[0][:40])
print("method docs:", lzma.LZMAFile.read.__doc__.splitlines()[0], "|", lzma.LZMAFile.seek.__doc__.splitlines()[0], "|", lzma.LZMACompressor.compress.__doc__.splitlines()[0], "|", lzma.LZMADecompressor.decompress.__doc__.splitlines()[0])
print(
    "constants:",
    [lzma.FORMAT_AUTO, lzma.FORMAT_XZ, lzma.FORMAT_ALONE, lzma.FORMAT_RAW],
    [lzma.CHECK_NONE, lzma.CHECK_CRC32, lzma.CHECK_CRC64, lzma.CHECK_SHA256, lzma.CHECK_ID_MAX, lzma.CHECK_UNKNOWN],
    [lzma.FILTER_LZMA1, lzma.FILTER_LZMA2, lzma.FILTER_DELTA, lzma.FILTER_X86, lzma.FILTER_IA64, lzma.FILTER_ARM, lzma.FILTER_ARMTHUMB, lzma.FILTER_SPARC, lzma.FILTER_POWERPC],
    [lzma.MF_HC3, lzma.MF_HC4, lzma.MF_BT2, lzma.MF_BT3, lzma.MF_BT4, lzma.MODE_FAST, lzma.MODE_NORMAL, lzma.PRESET_DEFAULT, lzma.PRESET_EXTREME],
)
print("constant types:", {type(getattr(_lzma, n)).__name__ for n in dir(_lzma) if n.isupper()})
print("is_check_supported:", [lzma.is_check_supported(i) for i in range(-1, 18)])
show("is_check_supported str", lzma.is_check_supported, "x")
show("is_check_supported kw", lzma.is_check_supported, check_id=1)
show("is_check_supported none", lzma.is_check_supported)
show("is_check_supported bool", lzma.is_check_supported, True)

# ── 2. One-shot compress / decompress ───────────────────────────────────────
print("cpy big xz:", lzma.decompress(CPY_BIG_XZ) == BIG)
print("cpy text xz:", lzma.decompress(CPY_TEXT_XZ) == TEXT, lzma.decompress(CPY_TEXT_XZ, format=lzma.FORMAT_XZ) == TEXT)
print("cpy text alone:", lzma.decompress(CPY_TEXT_ALONE) == TEXT, lzma.decompress(CPY_TEXT_ALONE, format=lzma.FORMAT_ALONE) == TEXT)
print("cpy raw lzma2:", lzma.decompress(CPY_RAW_LZMA2, format=lzma.FORMAT_RAW, filters=RAW2) == TEXT)
print("cpy raw lzma1:", lzma.decompress(CPY_RAW_LZMA1, format=lzma.FORMAT_RAW, filters=RAW1) == TEXT)
print("cpy raw delta:", lzma.decompress(CPY_RAW_DELTA, format=lzma.FORMAT_RAW, filters=RAWD) == bytes(range(256)) * 8)
print("cpy xz x86:", lzma.decompress(CPY_XZ_X86) == CODE)
print("cpy multi pad:", lzma.decompress(CPY_MULTI_PAD))
print("cpy alone empty:", lzma.decompress(CPY_ALONE_EMPTY))
print("cpy concatenated:", lzma.decompress(CPY_TEXT_XZ + CPY_TEXT_ALONE + CPY_BIG_XZ) == TEXT + TEXT + BIG)
print("cpy trailing garbage:", lzma.decompress(CPY_MULTI_PAD + b"garbage!!"))

payloads = {
    "empty": b"",
    "one": b"x",
    "text": TEXT,
    "random": lcg_bytes(5000, 7),
    "zeros": bytes(70000),
    "big": BIG,
}
for name, data in payloads.items():
    row = []
    for preset in (0, 1, 6, 9, 3 | lzma.PRESET_EXTREME):
        for fmt in (lzma.FORMAT_XZ, lzma.FORMAT_ALONE):
            comp = lzma.compress(data, format=fmt, preset=preset)
            row.append(lzma.decompress(comp) == data and lzma.decompress(comp, format=fmt) == data)
    print("roundtrip", name, all(row))
for check in (lzma.CHECK_NONE, lzma.CHECK_CRC32, lzma.CHECK_CRC64, lzma.CHECK_SHA256):
    comp = lzma.compress(TEXT, check=check)
    d = lzma.LZMADecompressor()
    print("check", check, comp[:6] == b"\xfd7zXZ\x00", comp[7], d.decompress(comp) == TEXT, d.check, d.eof)
print("default check crc64:", lzma.compress(b"abc")[6:8].hex(), lzma.compress(b"abc", check=-1)[6:8].hex())
print("alone header:", lzma.compress(b"x", format=lzma.FORMAT_ALONE)[:13].hex())
print("alone header preset 0/9:", lzma.compress(b"x", format=lzma.FORMAT_ALONE, preset=0)[:13].hex(), lzma.compress(b"x", format=lzma.FORMAT_ALONE, preset=9)[:13].hex())
print(
    "alone header filters:",
    lzma.compress(b"x", format=lzma.FORMAT_ALONE, filters=[{"id": lzma.FILTER_LZMA1, "dict_size": 100000, "lc": 1, "lp": 2, "pb": 0}])[:13].hex(),
)
for label, filters in [
    ("lzma2", [{"id": lzma.FILTER_LZMA2}]),
    ("lzma2 opts", [{"id": lzma.FILTER_LZMA2, "preset": 2, "dict_size": 1 << 16, "lc": 2, "lp": 1, "pb": 3, "mode": lzma.MODE_NORMAL, "nice_len": 100, "mf": lzma.MF_BT2, "depth": 10}]),
    ("hc3", [{"id": lzma.FILTER_LZMA2, "mf": lzma.MF_HC3, "mode": lzma.MODE_FAST}]),
    ("delta+lzma2", [{"id": lzma.FILTER_DELTA, "dist": 2}, {"id": lzma.FILTER_LZMA2, "preset": 1}]),
    ("x86+lzma2", [{"id": lzma.FILTER_X86}, {"id": lzma.FILTER_LZMA2, "preset": 1}]),
    ("arm+lzma2", [{"id": lzma.FILTER_ARM, "start_offset": 16}, {"id": lzma.FILTER_LZMA2, "preset": 1}]),
    ("sparc+lzma2", [{"id": lzma.FILTER_SPARC}, {"id": lzma.FILTER_LZMA2, "preset": 1}]),
]:
    comp = lzma.compress(CODE + TEXT, filters=filters)
    print("xz filters", label, lzma.decompress(comp) == CODE + TEXT)
for label, filters in [
    ("lzma1", RAW1),
    ("lzma2", RAW2),
    ("delta", RAWD),
    ("x86", [{"id": lzma.FILTER_X86}, {"id": lzma.FILTER_LZMA2, "preset": 0}]),
    ("ia64", [{"id": lzma.FILTER_IA64}, {"id": lzma.FILTER_LZMA1}]),
    ("powerpc", [{"id": lzma.FILTER_POWERPC}, {"id": lzma.FILTER_LZMA2}]),
    ("armthumb", [{"id": lzma.FILTER_ARMTHUMB}, {"id": lzma.FILTER_LZMA2}]),
]:
    comp = lzma.compress(CODE + TEXT, format=lzma.FORMAT_RAW, filters=filters)
    print("raw filters", label, lzma.decompress(comp, format=lzma.FORMAT_RAW, filters=filters) == CODE + TEXT)
print("raw empty:", lzma.decompress(lzma.compress(b"", format=lzma.FORMAT_RAW, filters=RAW2), format=lzma.FORMAT_RAW, filters=RAW2))
print("filters tuple:", lzma.decompress(lzma.compress(TEXT, filters=tuple(RAWD))) == TEXT)
print(
    "bytes-like:",
    lzma.decompress(bytearray(lzma.compress(bytearray(b"ba-lzma")))),
    lzma.decompress(memoryview(lzma.compress(memoryview(b"mv-lzma")))),
    lzma.decompress(array.array("B", lzma.compress(array.array("B", b"arr-lzma")))),
)
multi = lzma.compress(b"a") + lzma.compress(b"", format=lzma.FORMAT_ALONE) + lzma.compress(b"bc", check=lzma.CHECK_NONE) + lzma.compress(b"def" * 100, preset=0)
print("multi-stream:", lzma.decompress(multi)[:12], len(lzma.decompress(multi)))
print("multi-stream xz only:", lzma.decompress(lzma.compress(b"one") + lzma.compress(b"two"), format=lzma.FORMAT_XZ))
print("multi-stream alone:", lzma.decompress(lzma.compress(b"one", format=lzma.FORMAT_ALONE) + lzma.compress(b"two", format=lzma.FORMAT_ALONE), format=lzma.FORMAT_ALONE))
print("trailing garbage:", lzma.decompress(lzma.compress(b"data") + b"garbage!!"))
show("trailing zeros", lzma.decompress, lzma.compress(b"data") + bytes(8))
show("empty", lzma.decompress, b"")
show("truncated", lzma.decompress, CPY_TEXT_XZ[:-3])
show("truncated alone", lzma.decompress, CPY_TEXT_ALONE[:40])
show("garbage auto", lzma.decompress, b"garbage data here")
show("garbage xz", lzma.decompress, b"garbage data here", format=lzma.FORMAT_XZ)
show("garbage alone", lzma.decompress, b"\xff" * 20, format=lzma.FORMAT_ALONE)
bad = bytearray(CPY_TEXT_XZ)
bad[8] ^= 1
show("bad header crc", lzma.decompress, bytes(bad))
bad = bytearray(CPY_TEXT_XZ)
bad[40] ^= 0x55
show("bad payload", lzma.decompress, bytes(bad))
bad = bytearray(CPY_TEXT_XZ)
bad[-1] ^= 1
show("bad footer magic", lzma.decompress, bytes(bad))
show("memlimit", lzma.decompress, CPY_TEXT_XZ, memlimit=100)
show("memlimit alone", lzma.decompress, CPY_TEXT_ALONE, memlimit=1000)
print("memlimit roomy:", lzma.decompress(CPY_TEXT_XZ, memlimit=1 << 30) == TEXT)
show("decompress str", lzma.decompress, "text")
show("compress str", lzma.compress, "text")
show("compress int", lzma.compress, 5)
show("compress kw", lambda: lzma.decompress(lzma.compress(data=b"x", preset=1)))
show("decompress kw", lzma.decompress, data=b"", format=lzma.FORMAT_XZ)
show("compress raw no filters", lzma.compress, b"x", format=lzma.FORMAT_RAW)
show("decompress raw no filters", lzma.decompress, b"x", format=lzma.FORMAT_RAW)

# ── 3. LZMACompressor ───────────────────────────────────────────────────────
C = lzma.LZMACompressor
for label, kwargs in [
    ("fmt auto", {"format": lzma.FORMAT_AUTO}),
    ("fmt 7", {"format": 7}),
    ("fmt str", {"format": "x"}),
    ("check 2", {"check": 2}),
    ("check 16", {"check": 16}),
    ("check -2", {"check": -2}),
    ("check str", {"check": "x"}),
    ("alone crc", {"format": lzma.FORMAT_ALONE, "check": lzma.CHECK_CRC32}),
    ("raw crc", {"format": lzma.FORMAT_RAW, "check": lzma.CHECK_CRC32, "filters": RAW2}),
    ("preset 10", {"preset": 10}),
    ("preset -1", {"preset": -1}),
    ("preset str", {"preset": "1"}),
    ("preset float", {"preset": 1.0}),
    ("preset big", {"preset": 1 << 33}),
    ("preset huge", {"preset": 1 << 70}),
    ("alone preset 10", {"format": lzma.FORMAT_ALONE, "preset": 10}),
    ("preset 0x40", {"preset": 0x40}),
    ("preset+filters", {"preset": 1, "filters": []}),
    ("raw nofilters", {"format": lzma.FORMAT_RAW}),
    ("raw preset", {"format": lzma.FORMAT_RAW, "preset": 1}),
    ("filters empty", {"filters": []}),
    ("raw filters empty", {"format": lzma.FORMAT_RAW, "filters": []}),
    ("filters 5", {"filters": [{"id": lzma.FILTER_DELTA}] * 4 + [{"id": lzma.FILTER_LZMA2}]}),
    ("filters int", {"filters": 5}),
    ("filters dict", {"filters": {"id": lzma.FILTER_LZMA2}}),
    ("filters [5]", {"filters": [5]}),
    ("filters [{}]", {"filters": [{}]}),
    ("filter id 99", {"filters": [{"id": 99}]}),
    ("filter id -1", {"filters": [{"id": -1}]}),
    ("filter id str", {"filters": [{"id": "x"}]}),
    ("filter bad key", {"filters": [{"id": lzma.FILTER_LZMA2, "foo": 1}]}),
    ("delta bad key", {"filters": [{"id": lzma.FILTER_DELTA, "foo": 1}, {"id": lzma.FILTER_LZMA2}]}),
    ("bcj bad key", {"filters": [{"id": lzma.FILTER_X86, "dist": 1}, {"id": lzma.FILTER_LZMA2}]}),
    ("lzma2 preset 10", {"filters": [{"id": lzma.FILTER_LZMA2, "preset": 10}]}),
    ("lzma2 preset str", {"filters": [{"id": lzma.FILTER_LZMA2, "preset": "x"}]}),
    ("lzma2 dict str", {"filters": [{"id": lzma.FILTER_LZMA2, "dict_size": "x"}]}),
    ("lzma2 dict small", {"filters": [{"id": lzma.FILTER_LZMA2, "dict_size": 100}]}),
    ("lzma2 dict big", {"filters": [{"id": lzma.FILTER_LZMA2, "dict_size": 1 << 40}]}),
    ("lzma2 lc 5", {"filters": [{"id": lzma.FILTER_LZMA2, "lc": 5}]}),
    ("lzma2 lc+lp", {"filters": [{"id": lzma.FILTER_LZMA2, "lc": 3, "lp": 2}]}),
    ("lzma2 pb 5", {"filters": [{"id": lzma.FILTER_LZMA2, "pb": 5}]}),
    ("lzma2 mode 3", {"filters": [{"id": lzma.FILTER_LZMA2, "mode": 3}]}),
    ("lzma2 nice 1", {"filters": [{"id": lzma.FILTER_LZMA2, "nice_len": 1}]}),
    ("lzma2 nice 300", {"filters": [{"id": lzma.FILTER_LZMA2, "nice_len": 300}]}),
    ("lzma2 mf 1", {"filters": [{"id": lzma.FILTER_LZMA2, "mf": 1}]}),
    ("lzma1 in xz", {"filters": [{"id": lzma.FILTER_LZMA1}]}),
    ("delta only", {"filters": [{"id": lzma.FILTER_DELTA}]}),
    ("lzma2 first", {"filters": [{"id": lzma.FILTER_LZMA2}, {"id": lzma.FILTER_DELTA}]}),
    ("delta dist 0", {"filters": [{"id": lzma.FILTER_DELTA, "dist": 0}, {"id": lzma.FILTER_LZMA2}]}),
    ("delta dist 257", {"filters": [{"id": lzma.FILTER_DELTA, "dist": 257}, {"id": lzma.FILTER_LZMA2}]}),
    ("alone lzma2", {"format": lzma.FORMAT_ALONE, "filters": [{"id": lzma.FILTER_LZMA2}]}),
    ("alone two", {"format": lzma.FORMAT_ALONE, "filters": [{"id": lzma.FILTER_DELTA}, {"id": lzma.FILTER_LZMA1}]}),
    ("alone lc 5", {"format": lzma.FORMAT_ALONE, "filters": [{"id": lzma.FILTER_LZMA1, "lc": 5}]}),
    ("raw delta only", {"format": lzma.FORMAT_RAW, "filters": [{"id": lzma.FILTER_DELTA}]}),
    ("bad kw", {"foo": 1}),
]:
    try:
        C(**kwargs)
    except Exception as exc:
        print("C", label, "!!", type(exc).__name__, exc)
    else:
        print("C", label, "-> ok")
show("C too many", C, 1, -1, None, None, 5)
show("C dup", C, 1, format=1)
show("C positional", lambda: type(C(lzma.FORMAT_ALONE, -1, 2)).__name__)
show("C check none alone", lambda: type(C(format=lzma.FORMAT_ALONE, check=lzma.CHECK_NONE)).__name__)

comp = C(preset=1)
pieces = [comp.compress(b"seg1 "), comp.compress(memoryview(b"seg2 " * 300)), comp.compress(bytearray(b"")), comp.compress(TEXT), comp.flush()]
print("streamed:", all(type(p) is bytes for p in pieces), lzma.decompress(b"".join(pieces)) == b"seg1 " + b"seg2 " * 300 + TEXT)
show("compress after flush", comp.compress, b"x")
show("flush after flush", comp.flush)
c2 = C()
show("compress str", c2.compress, "abc")
show("compress kw", c2.compress, data=b"abc")
show("compress no arg", c2.compress)
show("compress two args", c2.compress, b"a", b"b")
show("flush arg", c2.flush, 1)
print("first xz piece:", c2.compress(b"abc").hex(), c2.compress(b"def").hex())
print("first alone piece:", C(format=lzma.FORMAT_ALONE).compress(b"abc").hex())
print("first raw piece:", C(format=lzma.FORMAT_RAW, filters=RAW2).compress(b"abc").hex())
print("flush only:", lzma.decompress(C().flush()), lzma.decompress(C(format=lzma.FORMAT_ALONE).flush()))
print("empty xz stream:", C(check=lzma.CHECK_NONE).flush().hex())
show("pickle compressor", pickle.dumps, C())
show("setattr compressor", setattr, C(), "foo", 1)
show("subclass compressor", type, "Sub", (C,), {})
show("subclass decompressor", type, "Sub", (lzma.LZMADecompressor,), {})
print("subclass error:", issubclass(type("E", (lzma.LZMAError,), {}), Exception))
print("subclass file:", type("F", (lzma.LZMAFile,), {})(io.BytesIO(lzma.compress(b"sub"))).read())

# ── 4. LZMADecompressor ─────────────────────────────────────────────────────
D = lzma.LZMADecompressor
for label, kwargs in [
    ("fmt 7", {"format": 7}),
    ("fmt str", {"format": "x"}),
    ("memlimit str", {"memlimit": "x"}),
    ("memlimit neg", {"memlimit": -1}),
    ("memlimit float", {"memlimit": 1.5}),
    ("memlimit big", {"memlimit": 1 << 70}),
    ("raw nofilters", {"format": lzma.FORMAT_RAW}),
    ("raw memlimit", {"format": lzma.FORMAT_RAW, "memlimit": 1, "filters": RAW2}),
    ("xz filters", {"format": lzma.FORMAT_XZ, "filters": RAW2}),
    ("auto filters", {"filters": RAW2}),
    ("alone filters", {"format": lzma.FORMAT_ALONE, "filters": []}),
    ("raw empty filters", {"format": lzma.FORMAT_RAW, "filters": []}),
    ("raw delta only", {"format": lzma.FORMAT_RAW, "filters": [{"id": lzma.FILTER_DELTA}]}),
    ("raw lzma1 lc 5", {"format": lzma.FORMAT_RAW, "filters": [{"id": lzma.FILTER_LZMA1, "lc": 5}]}),
    ("bad kw", {"foo": 1}),
]:
    try:
        D(**kwargs)
    except Exception as exc:
        print("D", label, "!!", type(exc).__name__, exc)
    else:
        print("D", label, "-> ok")
show("D too many", D, 0, None, None, 1)

d = D()
print("init:", d.check, d.eof, d.needs_input, d.unused_data)
print("alone init:", D(lzma.FORMAT_ALONE).check, "raw init:", D(lzma.FORMAT_RAW, filters=RAW2).check, "xz init:", D(lzma.FORMAT_XZ).check)
show("decompress str", d.decompress, "abc")
show("decompress none", d.decompress)
show("max_length str", d.decompress, b"", "x")
show("max_length float", d.decompress, b"", 1.5)
show("bad kw", d.decompress, b"", foo=5)
show("kw call", d.decompress, data=b"", max_length=5)
show("max_length -5", d.decompress, b"", -5)
for attr in ("check", "eof", "needs_input", "unused_data"):
    show("set " + attr, setattr, d, attr, 1)
show("set foo", setattr, d, "foo", 1)
show("pickle decompressor", pickle.dumps, D())

d = D()
out = d.decompress(CPY_TEXT_XZ + b"TAIL", max_length=15)
print("max_length=15:", out, d.check, d.eof, d.needs_input, d.unused_data)
acc = bytearray(out)
steps = 0
while not d.eof:
    acc += d.decompress(b"", max_length=997)
    steps += 1
print("drained:", bytes(acc) == TEXT, steps, d.check, d.eof, d.needs_input, d.unused_data)
show("after eof", d.decompress, b"x")
show("after eof empty", d.decompress, b"")

d = D()
print("exact length:", d.decompress(CPY_TEXT_XZ, max_length=len(TEXT)) == TEXT, d.eof, d.needs_input)
show("exact length next", d.decompress, b"")
d = D()
print("max_length 0:", d.decompress(CPY_TEXT_XZ, 0), d.eof, d.needs_input, d.check)
print("max_length 0 again:", d.decompress(b"", 0), d.eof, d.needs_input)
print("after 0:", d.decompress(b"") == TEXT, d.eof, d.needs_input)
d = D()
print("header only:", d.decompress(CPY_TEXT_XZ[:12]), d.check, d.needs_input)
d = D()
print("partial header:", d.decompress(CPY_TEXT_XZ[:5]), d.check, d.needs_input)

for label, blob, fmt, expected in [
    ("xz", CPY_TEXT_XZ, lzma.FORMAT_AUTO, TEXT),
    ("alone", CPY_TEXT_ALONE, lzma.FORMAT_AUTO, TEXT),
    ("alone explicit", CPY_TEXT_ALONE, lzma.FORMAT_ALONE, TEXT),
    ("big", CPY_BIG_XZ, lzma.FORMAT_XZ, BIG),
]:
    d = D(format=fmt)
    acc = bytearray()
    checks = set()
    for i in range(len(blob)):
        acc += d.decompress(blob[i : i + 1])
        checks.add(d.check)
    print("byte-by-byte", label, bytes(acc) == expected, d.eof, d.needs_input, d.unused_data, sorted(checks))

for label, blob, kwargs, expected in [
    ("raw lzma2", CPY_RAW_LZMA2, {"format": lzma.FORMAT_RAW, "filters": RAW2}, TEXT),
    ("raw lzma1", CPY_RAW_LZMA1, {"format": lzma.FORMAT_RAW, "filters": RAW1}, TEXT),
    ("raw delta", CPY_RAW_DELTA, {"format": lzma.FORMAT_RAW, "filters": RAWD}, bytes(range(256)) * 8),
    ("big", CPY_BIG_XZ, {}, BIG),
]:
    d = D(**kwargs)
    acc = bytearray()
    pos = 0
    calls = 0
    while not d.eof:
        chunk = blob[pos : pos + 50] if d.needs_input else b""
        pos += len(chunk)
        acc += d.decompress(chunk, max_length=4096)
        calls += 1
        if calls > 10000:
            break
    print("chunked", label, bytes(acc) == expected, d.eof, d.check, d.unused_data, pos == len(blob))

d = D()
d.decompress(CPY_MULTI_PAD)
print("multi unused:", d.unused_data[:16].hex(), len(d.unused_data), d.check)
d = D()
d.decompress(CPY_TEXT_ALONE + b"\x00\x01rest")
print("alone unused:", d.unused_data, d.check, d.eof)
d = D(lzma.FORMAT_RAW, filters=RAW1)
d.decompress(CPY_RAW_LZMA1 + b"after")
print("raw lzma1 unused:", d.unused_data, d.eof)
d = D(lzma.FORMAT_RAW, filters=RAW2)
d.decompress(CPY_RAW_LZMA2 + b"after")
print("raw lzma2 unused:", d.unused_data, d.eof)

for label, kwargs, data in [
    ("garbage auto", {}, b"garbage data here"),
    ("garbage auto short", {}, b"gar"),
    ("garbage xz", {"format": lzma.FORMAT_XZ}, b"garbage data here"),
    ("garbage xz short", {"format": lzma.FORMAT_XZ}, b"garbage"),
    ("garbage alone", {"format": lzma.FORMAT_ALONE}, b"garbage data here"),
    ("alone dict odd explicit", {"format": lzma.FORMAT_ALONE}, bytes.fromhex("5d01020304ffffffffffffffff00")),
    ("alone dict odd auto", {}, bytes.fromhex("5d01020304ffffffffffffffff00")),
    ("alone size big auto", {}, bytes.fromhex("5d0000800000000000ffffffff00")),
    ("alone size big explicit", {"format": lzma.FORMAT_ALONE}, bytes.fromhex("5d0000800000000000ffffffff00")),
    ("alone dict 0 auto", {}, bytes.fromhex("5d00000000ffffffffffffffff00")),
    ("alone lclp auto", {}, bytes([4 + 9 * 1]) + b"\x00\x00\x80\x00"),
    ("zeros auto", {}, bytes(8)),
    ("memlimit", {"memlimit": 100}, CPY_TEXT_XZ),
    ("memlimit 0", {"memlimit": 0}, CPY_BIG_XZ),
    ("memlimit alone", {"memlimit": 100}, CPY_TEXT_ALONE),
    ("corrupt payload", {}, CPY_TEXT_XZ[:40] + bytes([CPY_TEXT_XZ[40] ^ 0x55]) + CPY_TEXT_XZ[41:]),
    ("corrupt check", {}, CPY_TEXT_XZ[:-40] + bytes([CPY_TEXT_XZ[-40] ^ 0xFF]) + CPY_TEXT_XZ[-39:]),
]:
    d = D(**kwargs)
    try:
        r = d.decompress(data)
    except Exception as exc:
        print("err", label, "!!", type(exc).__name__, exc)
    else:
        print("err", label, "->", r[:10], d.eof, d.needs_input, d.check)

# ── 5. Filter properties ────────────────────────────────────────────────────
E = lzma._encode_filter_properties
P = lzma._decode_filter_properties
show("enc lzma1", E, {"id": lzma.FILTER_LZMA1})
show("enc lzma1 opts", E, {"id": lzma.FILTER_LZMA1, "lc": 0, "lp": 1, "pb": 3, "dict_size": 12345})
show("enc lzma1 lc 5", E, {"id": lzma.FILTER_LZMA1, "lc": 5})
show("enc lzma2", E, {"id": lzma.FILTER_LZMA2})
for ds in (0, 4096, 4097, 6000, 1 << 20, (1 << 20) + 1, 3 << 20, 0xFFFFFFFF, 0xFFFFFFFE, 1 << 31, (1 << 31) + 1, 3 << 30):
    show("enc lzma2 dict %d" % ds, E, {"id": lzma.FILTER_LZMA2, "dict_size": ds})
for preset in (0, 1, 5, 9, 9 | lzma.PRESET_EXTREME):
    show("enc lzma2 preset %d" % preset, E, {"id": lzma.FILTER_LZMA2, "preset": preset})
show("enc delta", E, {"id": lzma.FILTER_DELTA})
show("enc delta 7", E, {"id": lzma.FILTER_DELTA, "dist": 7})
show("enc delta 0", E, {"id": lzma.FILTER_DELTA, "dist": 0})
show("enc delta 300", E, {"id": lzma.FILTER_DELTA, "dist": 300})
show("enc x86", E, {"id": lzma.FILTER_X86})
show("enc x86 offset", E, {"id": lzma.FILTER_X86, "start_offset": 0x1234})
show("enc arm offset 0", E, {"id": lzma.FILTER_ARM, "start_offset": 0})
show("enc bad id", E, {"id": 99})
show("enc not dict", E, 5)
show("enc no id", E, {})
show("enc list", E, [1])
show("enc no arg", E)
show("enc kw", E, filter={"id": 3})
show("dec lzma1", P, lzma.FILTER_LZMA1, b"]\x00\x00\x80\x00")
show("dec lzma1 short", P, lzma.FILTER_LZMA1, b"]\x00\x00")
show("dec lzma1 bad", P, lzma.FILTER_LZMA1, b"\xff\x00\x00\x80\x00")
show("dec lzma1 lclp", P, lzma.FILTER_LZMA1, bytes([4 + 9 * 1]) + b"\x00\x00\x80\x00")
show("dec lzma2", P, lzma.FILTER_LZMA2, b"\x16")
show("dec lzma2 40", P, lzma.FILTER_LZMA2, b"\x28")
show("dec lzma2 41", P, lzma.FILTER_LZMA2, b"\x29")
show("dec lzma2 0", P, lzma.FILTER_LZMA2, b"\x00")
show("dec lzma2 0x13", P, lzma.FILTER_LZMA2, b"\x13")
show("dec lzma2 0xc0", P, lzma.FILTER_LZMA2, b"\xc0")
show("dec lzma2 empty", P, lzma.FILTER_LZMA2, b"")
show("dec delta", P, lzma.FILTER_DELTA, b"\x06")
show("dec delta 2 bytes", P, lzma.FILTER_DELTA, b"\x06\x00")
show("dec x86", P, lzma.FILTER_X86, b"")
show("dec x86 offset", P, lzma.FILTER_X86, b"\x34\x12\x00\x00")
show("dec x86 offset 0", P, lzma.FILTER_X86, b"\x00\x00\x00\x00")
show("dec x86 bad", P, lzma.FILTER_X86, b"\x00\x00")
show("dec bad id", P, 99, b"")
show("dec neg id", P, -1, b"")
show("dec str id", P, "x", b"")
show("dec str props", P, lzma.FILTER_X86, "x")
show("dec bytearray", P, lzma.FILTER_DELTA, bytearray(b"\x01"))
show("dec memoryview", P, lzma.FILTER_DELTA, memoryview(b"\x01"))
show("dec kw", P, filter_id=3, encoded_props=b"\x01")
props = E({"id": lzma.FILTER_LZMA1, "dict_size": 1 << 20, "lc": 2, "lp": 1, "pb": 1})
spec = P(lzma.FILTER_LZMA1, props)
print("props roundtrip:", props.hex(), spec, list(spec))
zcomp = lzma.LZMACompressor(lzma.FORMAT_RAW, filters=[spec])
zdata = zcomp.compress(TEXT) + zcomp.flush()
print("zipfile-style raw:", lzma.LZMADecompressor(lzma.FORMAT_RAW, filters=[P(lzma.FILTER_LZMA1, props)]).decompress(zdata) == TEXT)

# ── 6. LZMAFile over BytesIO ────────────────────────────────────────────────
bio = io.BytesIO()
with lzma.LZMAFile(bio, "wb", preset=1) as f:
    print("write props:", f.writable(), f.readable(), f.seekable(), f.closed)
    print("write returns:", f.write(b"row1\nrow2\n"), f.write(memoryview(b"row3\n")), f.write(bytearray(b"")), f.write(array.array("B", b"row4")))
    print("writelines:", f.writelines([b"\nrow5\n", bytearray(b"row6\n")]))
    print("write tell:", f.tell())
    show("write read", f.read)
    show("write read1", f.read1)
    show("write peek", f.peek)
    show("write readline", f.readline)
    show("write readlines", f.readlines)
    show("write seek", f.seek, 0)
    show("write str", f.write, "text")
    show("write int", f.write, 5)
print("after ctx:", f.closed, bio.closed)
show("closed tell", f.tell)
show("closed read", f.read)
show("closed write", f.write, b"x")
show("closed readable", f.readable)
show("closed writable", f.writable)
show("closed seekable", f.seekable)
show("closed fileno", f.fileno)
show("closed readlines", f.readlines)
show("closed writelines", f.writelines, [])
show("closed iter", iter, f)
show("closed enter", f.__enter__)
show("closed flush", f.flush)
show("closed isatty", f.isatty)
print("close again:", f.close())
written = bio.getvalue()
print("written decompress:", lzma.decompress(written))

with lzma.LZMAFile(io.BytesIO(written)) as f:
    print("read props:", f.readable(), f.writable(), f.seekable(), f.closed, f.isatty())
    print("peek:", f.peek()[:5], f.tell())
    print("read(3):", f.read(3), f.tell())
    print("read1(4):", f.read1(4), f.tell())
    print("readline:", f.readline(), f.readline(2), f.readline(None), f.tell())
    print("readlines(5):", f.readlines(5))
    print("readlines:", f.readlines())
    print("eof reads:", f.read(), f.read(5), f.read1(), f.readline(), f.peek(), f.tell())
    print("seek 0:", f.seek(0), f.read(4))
    print("seek cur:", f.seek(2, 1), f.read(4))
    print("seek end:", f.seek(-5, 2), f.read())
    print("seek past:", f.seek(1000), f.read(), f.tell())
    print("seek neg:", f.seek(-1000, 1), f.tell())
    print("iter:", list(f), list(f))
    f.seek(0)
    buf = bytearray(7)
    print("readinto:", f.readinto(buf), bytes(buf))
    mv = memoryview(bytearray(4))
    print("readinto1:", f.readinto1(mv), bytes(mv))
    show("readinto bytes", f.readinto, b"abc")
    print("read(-1):", f.read(-1)[:8], f.read(None))
    show("read -2", f.read, -2)
    show("read str", f.read, "x")
    show("read1 none", f.read1, None)
    show("seek whence 3", f.seek, 0, 3)
    show("seek float", f.seek, 1.5)
    show("readline str", f.readline, "x")
    show("write on reader", f.write, b"x")
    show("writelines on reader", f.writelines, [b"x"])
    show("truncate", f.truncate)
    show("detach", f.detach)
    print("flush:", f.flush())
    print("next:", next(iter(lzma.LZMAFile(io.BytesIO(written)))))

with lzma.LZMAFile(io.BytesIO(CPY_MULTI_PAD + lzma.compress(b"|three", format=lzma.FORMAT_ALONE) + b"junk!!")) as f:
    print("multi-stream file:", f.read())
with lzma.LZMAFile(io.BytesIO(CPY_BIG_XZ * 3)) as f:
    print("big multi lines:", len(f.readlines()), f.tell())
    print("big seek back:", f.seek(1000), f.read(4).hex(), f.seek(-3, 2), f.read().hex())
with lzma.LZMAFile(io.BytesIO(CPY_RAW_LZMA2), format=lzma.FORMAT_RAW, filters=RAW2) as f:
    print("raw file:", f.read() == TEXT)
with lzma.LZMAFile(io.BytesIO(CPY_TEXT_ALONE), "r", format=lzma.FORMAT_ALONE) as f:
    print("alone file:", f.read(10))
with lzma.LZMAFile(io.BytesIO(CPY_TEXT_XZ[:-10])) as f:
    show("truncated file", f.read)
with lzma.LZMAFile(io.BytesIO(b"not an xz file at all")) as f:
    show("garbage file", f.read)
with lzma.LZMAFile(io.BytesIO(b"")) as f:
    show("empty file", f.read)

bio = io.BytesIO()
f = lzma.LZMAFile(bio, "w", format=lzma.FORMAT_ALONE, preset=0)
f.write(b"alone payload")
f.close()
print("write alone:", bio.getvalue()[:13].hex(), lzma.decompress(bio.getvalue()))
bio = io.BytesIO()
with lzma.LZMAFile(bio, "w", format=lzma.FORMAT_RAW, filters=RAW1) as f:
    f.write(TEXT)
print("write raw:", lzma.decompress(bio.getvalue(), format=lzma.FORMAT_RAW, filters=RAW1) == TEXT)
bio = io.BytesIO()
with lzma.LZMAFile(bio, "x", check=lzma.CHECK_SHA256, filters=RAWD) as f:
    f.write(TEXT)
d = lzma.LZMADecompressor()
print("write x filters:", d.decompress(bio.getvalue()) == TEXT, d.check)
bio = io.BytesIO(lzma.compress(b"first|"))
bio.seek(0, 2)
with lzma.LZMAFile(bio, "a") as f:
    f.write(b"second")
print("append fileobj:", lzma.decompress(bio.getvalue()))


class WriteOnly:
    def __init__(self):
        self.chunks = []

    def write(self, data):
        self.chunks.append(bytes(data))
        return len(data)


class ReadOnly:
    def __init__(self, data):
        self.data = data
        self.pos = 0
        self.calls = 0

    def read(self, n=-1):
        self.calls += 1
        chunk = self.data[self.pos : self.pos + n]
        self.pos += len(chunk)
        return chunk


wo = WriteOnly()
with lzma.LZMAFile(wo, "w") as f:
    f.write(b"custom writer")
    show("custom seekable", f.seekable)
print("custom writer:", lzma.decompress(b"".join(wo.chunks)), len(wo.chunks) >= 1)
ro = ReadOnly(CPY_BIG_XZ)
with lzma.LZMAFile(ro) as f:
    print("custom reader:", f.read(10).hex(), ro.calls)
    show("custom reader seekable", f.seekable)
    show("custom reader seek", f.seek, 0)
    show("custom reader fileno", f.fileno)

for label, args, kwargs in [
    ("mode bad", (io.BytesIO(), "z"), {}),
    ("mode empty", (io.BytesIO(), ""), {}),
    ("mode rt", (io.BytesIO(), "rt"), {}),
    ("mode wb+", (io.BytesIO(), "wb+"), {}),
    ("mode int", (io.BytesIO(), 5), {}),
    ("read preset", (io.BytesIO(), "r"), {"preset": 1}),
    ("read check", (io.BytesIO(), "r"), {"check": lzma.CHECK_CRC64}),
    ("read check -1.0", (io.BytesIO(), "r"), {"check": -1.0}),
    ("read filters xz", (io.BytesIO(), "r"), {"format": lzma.FORMAT_XZ, "filters": RAW2}),
    ("read raw no filters", (io.BytesIO(), "r"), {"format": lzma.FORMAT_RAW}),
    ("read bad format", (io.BytesIO(), "r"), {"format": 9}),
    ("write bad format", (io.BytesIO(), "w"), {"format": lzma.FORMAT_AUTO}),
    ("write bad check", (io.BytesIO(), "w"), {"format": lzma.FORMAT_ALONE, "check": lzma.CHECK_CRC32}),
    ("write preset+filters", (io.BytesIO(), "w"), {"preset": 1, "filters": RAW2}),
    ("filename int", (5,), {}),
    ("filename none", (None,), {}),
    ("filename object", (object(),), {}),
    ("positional format", (io.BytesIO(), "r", 1), {}),
    ("bad kw", (io.BytesIO(),), {"compresslevel": 9}),
]:
    try:
        lzma.LZMAFile(*args, **kwargs)
    except Exception as exc:
        print("LZMAFile", label, "!!", type(exc).__name__, exc)
    else:
        print("LZMAFile", label, "-> ok")

# ── 7. Files on disk and lzma.open ──────────────────────────────────────────
with tempfile.TemporaryDirectory(prefix="pyrust_lzma_native_") as tmp:
    path = os.path.join(tmp, "data.xz")
    with lzma.open(path, "wb", preset=1) as f:
        print("open wb:", type(f).__name__, f.write(TEXT))
        print("fileno is int:", isinstance(f.fileno(), int))
    with lzma.LZMAFile(pathlib.Path(path), "a", format=lzma.FORMAT_ALONE) as f:
        f.write(b"|appended")
    with lzma.open(path.encode()) as f:
        data = f.read()
        print("open bytes path:", data == TEXT + b"|appended", f.seekable())
    with open(path, "rb") as raw:
        with lzma.LZMAFile(raw) as f:
            print("wrapped fileobj:", f.read(5))
        print("fileobj left open:", raw.closed)
    kind("x existing", lzma.open, path, "xb")
    kind("x existing LZMAFile", lzma.LZMAFile, path, "x")
    kind("open missing", lzma.open, os.path.join(tmp, "missing.xz"))
    xpath = pathlib.Path(tmp) / "new.xz"
    with lzma.open(xpath, "x") as f:
        f.write(b"exclusive")
    print("x new:", lzma.decompress(xpath.read_bytes()))

    tpath = os.path.join(tmp, "text.xz")
    with lzma.open(tpath, "wt", encoding="utf-8", newline="\n") as f:
        print("text write:", type(f).__name__, f.write("héllo 日本\nsecond line\r\nthird\n"), f.encoding)
    with lzma.open(tpath, "at", encoding="utf-8", newline="\n") as f:
        f.write("appended line\n")
    with lzma.open(tpath, "rt", encoding="utf-8") as f:
        print("text lines:", f.readlines())
    with lzma.open(tpath, "rt", encoding="utf-8", newline="") as f:
        print("text newline='':", list(f))
    with lzma.open(tpath, "rt", encoding="utf-8") as f:
        print("text read(4):", repr(f.read(4)), repr(f.readline()))
        print("text rest:", repr(f.read()))
    with lzma.open(tpath, "rt", encoding="latin-1", errors="replace") as f:
        print("text latin-1:", repr(f.read(8)))
    with lzma.open(tpath, "rb") as f:
        print("binary of text:", f.read(8))
    xt = os.path.join(tmp, "xt.xz")
    with lzma.open(xt, "xt", encoding="ascii", newline="\n") as f:
        f.write("exclusive text\n")
    print("xt:", lzma.decompress(open(xt, "rb").read()))
    tbio = io.BytesIO()
    with lzma.open(tbio, "wt", encoding="utf-8", newline="\n", format=lzma.FORMAT_ALONE, preset=0) as f:
        f.write("alone text\n")
    print("text alone fileobj:", lzma.decompress(tbio.getvalue()))
    with lzma.open(io.BytesIO(tbio.getvalue()), "rt", encoding="utf-8") as f:
        print("text read fileobj:", f.read())

show("open rtb", lzma.open, io.BytesIO(), "rtb")
show("open bad mode", lzma.open, io.BytesIO(), "q")
show("open encoding in binary", lzma.open, io.BytesIO(), "rb", encoding="utf-8")
show("open errors in binary", lzma.open, io.BytesIO(), "wb", errors="strict")
show("open newline in binary", lzma.open, io.BytesIO(), "r", newline="\n")
show("open read preset", lzma.open, io.BytesIO(), "rb", preset=1)
show("open text read check", lzma.open, io.BytesIO(), "rt", check=1)
show("open kw", lambda: type(lzma.open(filename=io.BytesIO(), mode="wb", check=lzma.CHECK_NONE)).__name__)
show("open bad kw", lzma.open, io.BytesIO(), compresslevel=1)
show("open too many", lzma.open, io.BytesIO(), "rb", 1)

# ── 8. Finalization ─────────────────────────────────────────────────────────
bio = io.BytesIO()
leaked = lzma.LZMAFile(bio, "w")
leaked.write(b"flushed by __del__")
del leaked
gc.collect()
print("__del__ flush:", lzma.decompress(bio.getvalue()), bio.closed)
reader = lzma.LZMAFile(io.BytesIO(CPY_TEXT_XZ))
reader.read(3)
del reader
gc.collect()
print("reader collected")
print("done")
