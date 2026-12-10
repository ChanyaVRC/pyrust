# CPython 3.12.3 differential parity test for issue #4055 (N15b):
# Expose CPython `encodings.*` codec table constants, maps, imported module
# attributes, StreamConverter, and transform codec helper aliases natively.

import base64
import binascii
import bz2
import codecs
import encodings
import hashlib
import importlib
import io
import quopri
import re
import stringprep
import sys
import unicodedata
import zlib


def sha16(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()[:16]


def str_digest(s: str) -> str:
    return sha16(s.encode("utf-16-le", "surrogatepass"))


def dict_digest(d: dict) -> str:
    rows = [f"{k!r}:{v!r}" for k, v in sorted(d.items())]
    return sha16(",".join(rows).encode("utf-8"))


# 1. `encodings` package module-level bindings
print(
    "encodings pkg:",
    encodings.codecs is codecs,
    encodings.sys is sys,
    encodings.aliases is sys.modules["encodings.aliases"],
)

# 2. All 52 single-byte charmap modules with `decoding_table` + `encoding_table`
ENCODING_TABLE_MODS = [
    "cp037", "cp1006", "cp1026", "cp1140",
    "cp1250", "cp1251", "cp1252", "cp1253", "cp1254", "cp1255", "cp1256", "cp1257", "cp1258",
    "cp273", "cp424", "cp500", "cp720", "cp856", "cp874", "cp875",
    "hp_roman8",
    "iso8859_1", "iso8859_10", "iso8859_11", "iso8859_13", "iso8859_14", "iso8859_15", "iso8859_16",
    "iso8859_2", "iso8859_3", "iso8859_4", "iso8859_5", "iso8859_6", "iso8859_7", "iso8859_8", "iso8859_9",
    "koi8_r", "koi8_t", "koi8_u", "kz1048",
    "mac_croatian", "mac_cyrillic", "mac_farsi", "mac_greek", "mac_iceland",
    "mac_latin2", "mac_roman", "mac_romanian", "mac_turkish",
    "palmos", "ptcp154", "tis_620",
]

ALL_BYTES = bytes(range(256))

for name in ENCODING_TABLE_MODS:
    m = importlib.import_module("encodings." + name)
    for attr in (
        "Codec", "IncrementalEncoder", "IncrementalDecoder",
        "StreamReader", "StreamWriter", "codecs",
        "decoding_table", "encoding_table", "getregentry",
    ):
        assert hasattr(m, attr), f"encodings.{name} missing {attr}"
    assert not hasattr(m, "decoding_map"), f"encodings.{name} unexpected decoding_map"
    assert not hasattr(m, "encoding_map"), f"encodings.{name} unexpected encoding_map"
    assert m.codecs is codecs
    dt = m.decoding_table
    et = m.encoding_table
    assert isinstance(dt, str) and len(dt) == 256
    dec_rep, dec_len = codecs.charmap_decode(ALL_BYTES, "replace", dt)
    defined_chars = "".join(ch for ch in dt if ord(ch) != 0xFFFE)
    enc_bytes, enc_len = codecs.charmap_encode(defined_chars, "strict", et)
    try:
        codecs.charmap_encode("\ufffe", "strict", et)
        ufffe_ok = False
    except UnicodeEncodeError:
        ufffe_ok = True
    print(
        "et", name, len(dt), str_digest(dt), dec_len, str_digest(dec_rep),
        enc_len, sha16(enc_bytes), ufffe_ok,
    )

# 3. All 18 single-byte charmap modules with `decoding_table` + `decoding_map` + `encoding_map`
MAP_MODS = [
    "cp1125", "cp437", "cp737", "cp775",
    "cp850", "cp852", "cp855", "cp857", "cp858",
    "cp860", "cp861", "cp862", "cp863", "cp864", "cp865", "cp866", "cp869",
    "mac_arabic",
]

for name in MAP_MODS:
    m = importlib.import_module("encodings." + name)
    for attr in (
        "Codec", "IncrementalEncoder", "IncrementalDecoder",
        "StreamReader", "StreamWriter", "codecs",
        "decoding_table", "decoding_map", "encoding_map", "getregentry",
    ):
        assert hasattr(m, attr), f"encodings.{name} missing {attr}"
    assert not hasattr(m, "encoding_table"), f"encodings.{name} unexpected encoding_table"
    assert m.codecs is codecs
    dt = m.decoding_table
    dm = m.decoding_map
    em = m.encoding_map
    assert isinstance(dt, str) and len(dt) == 256
    assert type(dm) is dict and len(dm) == 256
    assert type(em) is dict
    dec_rep, dec_len = codecs.charmap_decode(ALL_BYTES, "replace", dm)
    defined_chars = "".join(chr(cp) for cp in sorted(em))
    enc_bytes, enc_len = codecs.charmap_encode(defined_chars, "strict", em)
    print(
        "map", name, str_digest(dt), len(dm), dict_digest(dm),
        len(em), dict_digest(em), dec_len, str_digest(dec_rep),
        enc_len, sha16(enc_bytes),
    )

# 4. `encodings.ascii` & `encodings.latin_1` (`StreamConverter`)
for name, dec_fn, enc_fn, sample_bytes, sample_text in [
    ("ascii", codecs.ascii_decode, codecs.ascii_encode, b"hello", "hello"),
    ("latin_1", codecs.latin_1_decode, codecs.latin_1_encode, b"caf\xe9", "caf\xe9"),
]:
    m = importlib.import_module("encodings." + name)
    assert m.codecs is codecs
    sc = m.StreamConverter
    print(
        "sc", name,
        issubclass(sc, m.StreamWriter),
        issubclass(sc, m.StreamReader),
        sc.encode is dec_fn,
        sc.decode is enc_fn,
        sc.encode(sample_bytes),
        sc.decode(sample_text),
    )
    buf = io.StringIO()
    writer = sc(buf)
    writer.write(sample_bytes)
    print("sc write", name, repr(buf.getvalue()))

# 5. `encodings.rot_13` (`rot13_map` & `rot13`)
import encodings.rot_13 as rot13_mod

assert rot13_mod.codecs is codecs
assert type(rot13_mod.rot13_map) is dict
print(
    "rot13_map:",
    len(rot13_mod.rot13_map),
    dict_digest(rot13_mod.rot13_map),
    "Hello, Python 3.12!".translate(rot13_mod.rot13_map),
)
out_sio = io.StringIO()
rot13_mod.rot13(io.StringIO("Hello, World!"), out_sio)
print("rot13 filter:", repr(out_sio.getvalue()))

# 6. Transform codecs (`base64_codec`, `bz2_codec`, `hex_codec`, `quopri_codec`, `uu_codec`, `zlib_codec`)
import encodings.base64_codec as b64_mod
import encodings.bz2_codec as bz2_mod
import encodings.hex_codec as hex_mod
import encodings.quopri_codec as qp_mod
import encodings.uu_codec as uu_mod
import encodings.zlib_codec as zlib_mod

sample = b"Hello, PyRust 4055!\tLine2\n\x00\xff"

print(
    "base64_codec:",
    b64_mod.codecs is codecs,
    b64_mod.base64 is base64,
    b64_mod.base64_encode is b64_mod.getregentry().encode,
    b64_mod.base64_decode is b64_mod.getregentry().decode,
)
b64_e, b64_n = b64_mod.base64_encode(sample)
b64_d, b64_dn = b64_mod.base64_decode(b64_e)
print("base64_rt:", b64_e, b64_n, b64_d == sample, b64_dn == len(b64_e))

print(
    "bz2_codec:",
    bz2_mod.codecs is codecs,
    bz2_mod.bz2 is bz2,
    bz2_mod.bz2_encode is bz2_mod.getregentry().encode,
    bz2_mod.bz2_decode is bz2_mod.getregentry().decode,
)
bz2_e, bz2_n = bz2_mod.bz2_encode(sample)
bz2_d, bz2_dn = bz2_mod.bz2_decode(bz2_e)
print("bz2_rt:", bz2_n, bz2_d == sample, bz2_dn == len(bz2_e))

print(
    "hex_codec:",
    hex_mod.codecs is codecs,
    hex_mod.binascii is binascii,
    hex_mod.hex_encode is hex_mod.getregentry().encode,
    hex_mod.hex_decode is hex_mod.getregentry().decode,
)
hex_e, hex_n = hex_mod.hex_encode(sample)
hex_d, hex_dn = hex_mod.hex_decode(hex_e)
print("hex_rt:", hex_e, hex_n, hex_d == sample, hex_dn == len(hex_e))

print(
    "quopri_codec:",
    qp_mod.codecs is codecs,
    qp_mod.quopri is quopri,
    qp_mod.BytesIO is io.BytesIO,
    qp_mod.quopri_encode is qp_mod.getregentry().encode,
    qp_mod.quopri_decode is qp_mod.getregentry().decode,
)
qp_e, qp_n = qp_mod.quopri_encode(sample)
qp_d, qp_dn = qp_mod.quopri_decode(qp_e)
print("quopri_rt:", qp_e, qp_n, qp_d == sample, qp_dn == len(qp_e))

print(
    "uu_codec:",
    uu_mod.codecs is codecs,
    uu_mod.binascii is binascii,
    uu_mod.BytesIO is io.BytesIO,
    uu_mod.uu_encode is uu_mod.getregentry().encode,
    uu_mod.uu_decode is uu_mod.getregentry().decode,
)
uu_e, uu_n = uu_mod.uu_encode(sample)
uu_d, uu_dn = uu_mod.uu_decode(uu_e)
uu_e2, uu_n2 = uu_mod.uu_encode(b"abc", "strict", "demo.bin", 0o644)
uu_d2, _ = uu_mod.uu_decode(uu_e2)
print("uu_rt:", uu_e, uu_n, uu_d == sample, uu_dn == len(uu_e), uu_e2, uu_n2, uu_d2 == b"abc")

print(
    "zlib_codec:",
    zlib_mod.codecs is codecs,
    zlib_mod.zlib is zlib,
    zlib_mod.zlib_encode is zlib_mod.getregentry().encode,
    zlib_mod.zlib_decode is zlib_mod.getregentry().decode,
)
zl_e, zl_n = zlib_mod.zlib_encode(sample)
zl_d, zl_dn = zlib_mod.zlib_decode(zl_e)
print("zlib_rt:", zl_n, zl_d == sample, zl_dn == len(zl_e))

# 7. UTF, escape, charmap, undefined, idna, punycode, CJK, and Windows-only codecs
for name in [
    "utf_8", "utf_8_sig", "utf_7",
    "utf_16", "utf_16_be", "utf_16_le",
    "utf_32", "utf_32_be", "utf_32_le",
]:
    m = importlib.import_module("encodings." + name)
    assert m.codecs is codecs
    if name in ("utf_16", "utf_32"):
        assert m.sys is sys
    enc_b, enc_n = m.encode("café")
    dec_s, dec_n = m.decode(enc_b)
    print("utf", name, enc_n, dec_s, dec_n)

for name in ("raw_unicode_escape", "unicode_escape", "charmap", "undefined"):
    m = importlib.import_module("encodings." + name)
    assert m.codecs is codecs
    for attr in ("Codec", "IncrementalEncoder", "IncrementalDecoder", "StreamReader", "StreamWriter", "getregentry"):
        assert hasattr(m, attr), f"encodings.{name} missing {attr}"
print("special_ok:", True)

import encodings.punycode as pc_mod
import encodings.idna as idna_mod

print(
    "punycode_surface:",
    pc_mod.codecs is codecs,
    pc_mod.digits,
    pc_mod.T(0, 72),
    pc_mod.adapt(100, True, 2),
    pc_mod.segregate("bücher"),
    pc_mod.selective_len("bücher", 0xFC),
    pc_mod.selective_find("bücher", "ü", -1, -1),
    pc_mod.insertion_unsort("bücher", ["ü"]),
    pc_mod.generate_generalized_integer(10, 72),
    pc_mod.generate_integers(5, [10]),
    pc_mod.decode_generalized_number("KVA", 0, 72, "strict"),
    pc_mod.insertion_sort("bcher", "KVA", "strict"),
    pc_mod.punycode_encode("bücher"),
    pc_mod.punycode_decode(b"bcher-kva", "strict"),
)

print(
    "idna_surface:",
    idna_mod.codecs is codecs,
    idna_mod.re is re,
    idna_mod.stringprep is stringprep,
    idna_mod.unicodedata is unicodedata.ucd_3_2_0,
    idna_mod.unicodedata.unidata_version,
    idna_mod.ace_prefix,
    idna_mod.sace_prefix,
    idna_mod.dots.split("a.b\u3002c\uff0ed\uff61e"),
    idna_mod.nameprep("München"),
    idna_mod.ToASCII("münchen"),
    idna_mod.ToUnicode(b"xn--mnchen-3ya"),
)

CJK_MODS = [
    "big5", "big5hkscs", "cp932", "cp949", "cp950",
    "euc_jis_2004", "euc_jisx0213", "euc_jp", "euc_kr",
    "gb18030", "gb2312", "gbk", "hz",
    "iso2022_jp", "iso2022_jp_1", "iso2022_jp_2", "iso2022_jp_2004",
    "iso2022_jp_3", "iso2022_jp_ext", "iso2022_kr",
    "johab", "shift_jis", "shift_jis_2004", "shift_jisx0213",
]
for name in CJK_MODS:
    m = importlib.import_module("encodings." + name)
    for attr in (
        "Codec", "IncrementalEncoder", "IncrementalDecoder",
        "StreamReader", "StreamWriter", "codec", "codecs", "getregentry", "mbc",
    ):
        assert hasattr(m, attr), f"encodings.{name} missing {attr}"
    assert m.codecs is codecs
print("cjk_count:", len(CJK_MODS))

if sys.platform == "win32":
    for name, e_attr, d_attr in [
        ("mbcs", "mbcs_encode", "mbcs_decode"),
        ("oem", "oem_encode", "oem_decode"),
    ]:
        m = importlib.import_module("encodings." + name)
        for attr in (
            "IncrementalEncoder", "IncrementalDecoder",
            "StreamReader", "StreamWriter", "codecs",
            "encode", "decode", "getregentry", e_attr, d_attr,
        ):
            assert hasattr(m, attr), f"encodings.{name} missing {attr}"
        assert m.codecs is codecs
    print("win_codecs_ok:", True)
