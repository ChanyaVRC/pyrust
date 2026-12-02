# Comprehensive CPython 3.12.3 parity fixture for native Rust `codecs` (issue #3695).

import codecs
import encodings.bz2_codec
import encodings.quopri_codec
import encodings.uu_codec
import io
import os
import re
import sys
import tempfile
import types


def show_exc(label, fn):
    try:
        res = fn()
        print(label, "UNEXPECTED OK:", repr(res))
    except Exception as e:
        print(label, type(e).__name__, str(e))


# 1. __all__, docstrings, BOM constants
print("all_exact:", codecs.__all__ == [
    "register", "lookup", "open", "EncodedFile", "BOM", "BOM_BE",
    "BOM_LE", "BOM32_BE", "BOM32_LE", "BOM64_BE", "BOM64_LE",
    "BOM_UTF8", "BOM_UTF16", "BOM_UTF16_LE", "BOM_UTF16_BE",
    "BOM_UTF32", "BOM_UTF32_LE", "BOM_UTF32_BE",
    "CodecInfo", "Codec", "IncrementalEncoder", "IncrementalDecoder",
    "StreamReader", "StreamWriter",
    "StreamReaderWriter", "StreamRecoder",
    "getencoder", "getdecoder", "getincrementalencoder",
    "getincrementaldecoder", "getreader", "getwriter",
    "encode", "decode", "iterencode", "iterdecode",
    "strict_errors", "ignore_errors", "replace_errors",
    "xmlcharrefreplace_errors",
    "backslashreplace_errors", "namereplace_errors",
    "register_error", "lookup_error",
])
print("has_module_doc:", isinstance(codecs.__doc__, str) and "Codec Registry" in codecs.__doc__)
print("has_class_docs:", all(
    isinstance(getattr(codecs, name).__doc__, str) and len(getattr(codecs, name).__doc__) > 0
    for name in [
        "CodecInfo", "Codec", "IncrementalEncoder", "BufferedIncrementalEncoder",
        "IncrementalDecoder", "BufferedIncrementalDecoder",
        "StreamReaderWriter", "StreamRecoder",
    ]
))
print("has_fn_docs:", all(
    isinstance(getattr(codecs, name).__doc__, str) and len(getattr(codecs, name).__doc__) > 0
    for name in [
        "register", "unregister", "lookup", "encode", "decode",
        "register_error", "lookup_error", "strict_errors", "ignore_errors",
        "replace_errors", "xmlcharrefreplace_errors", "backslashreplace_errors",
        "namereplace_errors", "getencoder", "getdecoder",
        "getincrementalencoder", "getincrementaldecoder",
        "getreader", "getwriter", "iterencode", "iterdecode",
        "open", "EncodedFile", "make_identity_dict", "make_encoding_map",
    ]
))
print("bom_values:", codecs.BOM_UTF8, codecs.BOM_UTF16_LE, codecs.BOM_UTF16_BE,
      codecs.BOM_UTF32_LE, codecs.BOM_UTF32_BE)
print("bom_aliases:", codecs.BOM == codecs.BOM_UTF16,
      codecs.BOM_LE == codecs.BOM_UTF16_LE == codecs.BOM32_LE,
      codecs.BOM_BE == codecs.BOM_UTF16_BE == codecs.BOM32_BE,
      codecs.BOM_UTF32_LE == codecs.BOM64_LE,
      codecs.BOM_UTF32_BE == codecs.BOM64_BE,
      codecs.BOM == (codecs.BOM_UTF16_LE if sys.byteorder == "little" else codecs.BOM_UTF16_BE),
      codecs.BOM_UTF32 == (codecs.BOM_UTF32_LE if sys.byteorder == "little" else codecs.BOM_UTF32_BE))


# 2. CodecInfo tuple subclass, attributes, repr, subclassing, lookup/register/unregister
info_u8 = codecs.lookup("UTF-8")
print("ci_is_tuple:", isinstance(info_u8, tuple), issubclass(codecs.CodecInfo, tuple), len(info_u8))
e_fn, d_fn, sr_cls, sw_cls = info_u8
print("ci_unpack:", e_fn is info_u8.encode, d_fn is info_u8.decode,
      sr_cls is info_u8.streamreader, sw_cls is info_u8.streamwriter)
print("ci_repr_shape:", bool(re.match(
    r"^<codecs\.CodecInfo object for encoding utf-8 at 0x[0-9a-fA-F]+>$",
    repr(info_u8),
)))
print("ci_is_text:", info_u8._is_text_encoding, codecs.CodecInfo._is_text_encoding)

class CustomCodecInfo(codecs.CodecInfo):
    pass

cci = CustomCodecInfo(info_u8.encode, info_u8.decode, name="custom-ci", _is_text_encoding=False)
print("ci_sub:", isinstance(cci, CustomCodecInfo), isinstance(cci, codecs.CodecInfo),
      isinstance(cci, tuple), cci.name, cci._is_text_encoding, len(cci))
print("ci_sub_repr_shape:", bool(re.match(
    r"^<.*\.CustomCodecInfo object for encoding custom-ci at 0x[0-9a-fA-F]+>$",
    repr(cci),
)))

# Register plain 4-tuple search function & minimal CodecInfo without incremental codecs
def plain_tuple_search(name):
    if name == "plain_quad_3695":
        return (
            lambda s, err="strict": (s.upper().encode("utf-8"), len(s)),
            lambda b, err="strict": (bytes(b).decode("utf-8").lower(), len(b)),
            None,
            None,
        )
    if name == "minimal_ci_3695":
        return codecs.CodecInfo(
            encode=lambda s, err="strict": (s.upper().encode("utf-8"), len(s)),
            decode=lambda b, err="strict": (bytes(b).decode("utf-8").lower(), len(b)),
            name="minimal-ci-3695",
        )
    return None

codecs.register(plain_tuple_search)
quad_info = codecs.lookup("PLAIN-QUAD-3695")
print("quad_is_tuple:", type(quad_info) is tuple, len(quad_info))
print("quad_enc_dec:", codecs.encode("AbC", "plain-quad-3695"), codecs.decode(b"ABC", "plain-quad-3695"))
min_info = codecs.lookup("minimal-ci-3695")
print("min_ci:", isinstance(min_info, codecs.CodecInfo), min_info.name)
show_exc("min_no_inc_enc", lambda: codecs.getincrementalencoder("minimal-ci-3695"))
show_exc("min_no_inc_dec", lambda: codecs.getincrementaldecoder("minimal-ci-3695"))
codecs.unregister(plain_tuple_search)
show_exc("quad_after_unreg", lambda: codecs.lookup("plain-quad-3695"))

# Bad search function return value
def bad_search(name):
    if name == "bad_ret_3695":
        return (1, 2, 3)
    return None

codecs.register(bad_search)
show_exc("bad_search_ret", lambda: codecs.lookup("bad-ret-3695"))
codecs.unregister(bad_search)

show_exc("lookup_non_str", lambda: codecs.lookup(123))
show_exc("lookup_unknown", lambda: codecs.lookup("definitely_missing_codec_3695"))
show_exc("register_non_callable", lambda: codecs.register(42))


# 3. Text & non-text codecs roundtrips (including bz2, quopri, uu, idna, punycode)
sample_text = "Hello, world! café 日本語 😀 €"
for enc in [
    "utf-8", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be",
    "utf-32", "utf-32-le", "utf-32-be", "utf-7",
    "unicode_escape", "raw_unicode_escape",
]:
    b = codecs.encode(sample_text, enc)
    s = codecs.decode(b, enc)
    print("text_rt", enc, isinstance(b, bytes), s == sample_text)

print("ascii_rt:", codecs.encode("Hello 123", "ascii"), codecs.decode(b"Hello 123", "ascii"))
print("latin1_rt:", codecs.encode("caf\xe9", "latin-1"), codecs.decode(b"caf\xe9", "latin-1"))
print("cp1252_rt:", codecs.encode("\u20ac\u2018\u2019", "cp1252"), codecs.decode(b"\x80\x91\x92", "cp1252"))
print("idna_rt:", codecs.encode("münchen.de", "idna"), codecs.decode(b"xn--mnchen-3ya.de", "idna"))
print("punycode_rt:", codecs.encode("bücher", "punycode"), codecs.decode(b"bcher-kva", "punycode"))

# Non-text codecs
print("rot13_rt:", codecs.encode("Hello, World!", "rot_13"), codecs.decode("Uryyb, Jbeyq!", "rot_13"))
print("hex_rt:", codecs.encode(b"\xde\xad\xbe\xef", "hex"), codecs.decode(b"deadbeef", "hex"))
print("base64_rt:", codecs.encode(b"pyrust", "base64"), codecs.decode(b"cHlydXN0\n", "base64"))
raw_payload = b"the quick brown fox jumps over the lazy dog " * 8
for c_enc in ["zlib", "bz2", "quopri", "uu"]:
    encoded = codecs.encode(raw_payload, c_enc)
    decoded = codecs.decode(encoded, c_enc)
    info = codecs.lookup(c_enc)
    print("binary_rt", c_enc, info.name, info._is_text_encoding, decoded == raw_payload)

# Verify new encodings.* submodules
for mod in [encodings.bz2_codec, encodings.quopri_codec, encodings.uu_codec]:
    reg = mod.getregentry()
    print("submod", reg.name, isinstance(reg, codecs.CodecInfo), reg._is_text_encoding)

# Non-text codecs are blocked on str.encode / bytes.decode
for name, fn in [
    ("bz2", lambda: b"abc".decode("bz2")),
    ("quopri", lambda: b"abc".decode("quopri")),
    ("uu", lambda: b"abc".decode("uu")),
]:
    try:
        fn()
        print("nontext_" + name, "UNEXPECTED OK")
    except LookupError:
        print("nontext_" + name, "LookupError")


# 4. Built-in error handlers & custom register_error / lookup_error
bad_s = "x\xe9\u2603y"
for h in ["ignore", "replace", "xmlcharrefreplace", "backslashreplace", "namereplace"]:
    print("enc_err", h, codecs.encode(bad_s, "ascii", h))

bad_b = b"x\xff\x80y"
for h in ["ignore", "replace", "backslashreplace"]:
    print("dec_err", h, codecs.decode(bad_b, "utf-8", h))

se = codecs.decode(bad_b, "utf-8", "surrogateescape")
print("surrogateescape_rt:", [hex(ord(c)) for c in se], codecs.encode(se, "utf-8", "surrogateescape"))

# surrogatepass across UTF-8, UTF-16-LE, UTF-16-BE, UTF-32-LE, UTF-32-BE
lone_sur = "a\ud800\udfffb"
for enc in ["utf-8", "utf-16-le", "utf-16-be", "utf-32-le", "utf-32-be"]:
    sb = codecs.encode(lone_sur, enc, "surrogatepass")
    sd = codecs.decode(sb, enc, "surrogatepass")
    print("surrogatepass", enc, [hex(ord(c)) for c in sd])

# Direct error handler error checks
show_exc("strict_non_exc", lambda: codecs.strict_errors("not an exception"))
show_exc("ignore_bad_exc", lambda: codecs.ignore_errors(ValueError("nope")))
show_exc("replace_bad_exc", lambda: codecs.replace_errors(ValueError("nope")))
show_exc("xml_bad_exc", lambda: codecs.xmlcharrefreplace_errors(UnicodeDecodeError("utf-8", b"\xff", 0, 1, "bad")))
show_exc("backslash_bad_exc", lambda: codecs.backslashreplace_errors(ValueError("nope")))
show_exc("name_bad_exc", lambda: codecs.namereplace_errors(UnicodeDecodeError("utf-8", b"\xff", 0, 1, "bad")))

# Custom error handler: str replacement, bytes replacement, negative index, OOB index
def custom_hex_err(exc):
    if isinstance(exc, UnicodeEncodeError):
        return ("".join(f"<{ord(c):x}>" for c in exc.object[exc.start:exc.end]), exc.end)
    return ("".join(f"[{b:02x}]" for b in exc.object[exc.start:exc.end]), exc.end)

codecs.register_error("hex_3695", custom_hex_err)
print("custom_err_lookup:", codecs.lookup_error("hex_3695") is custom_hex_err)
print("custom_err_enc:", codecs.encode("a\u2603b", "ascii", "hex_3695"))
print("custom_err_dec:", codecs.decode(b"a\xffb", "utf-8", "hex_3695"))
print("custom_err_cp1252:", codecs.encode("a\u2603b", "cp1252", "hex_3695"), codecs.decode(b"a\x81b", "cp1252", "hex_3695"))

codecs.register_error("oob_3695", lambda exc: ("?", 999))
show_exc("oob_enc", lambda: codecs.encode("a\xe9b", "ascii", "oob_3695"))
show_exc("oob_dec", lambda: codecs.decode(b"a\xffb", "utf-8", "oob_3695"))

show_exc("reg_err_bad_name", lambda: codecs.register_error(1, custom_hex_err))
show_exc("reg_err_bad_fn", lambda: codecs.register_error("x", 123))
show_exc("lookup_err_bad_name", lambda: codecs.lookup_error(1))
show_exc("lookup_err_missing", lambda: codecs.lookup_error("missing_handler_3695"))


# 5. Stateful IncrementalEncoder & IncrementalDecoder
# Byte-by-byte UTF-8, UTF-8-SIG, UTF-16, UTF-32, UTF-7
for enc in ["utf-8", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be", "utf-32", "utf-32-le", "utf-32-be", "utf-7"]:
    raw = codecs.encode("Aé中😀Z", enc)
    dec = codecs.getincrementaldecoder(enc)()
    parts = [dec.decode(bytes([b]), False) for b in raw]
    parts.append(dec.decode(b"", True))
    print("inc_byte_by_byte", enc, "".join(parts) == "Aé中😀Z")

# getstate / setstate / reset for UTF-8-SIG, UTF-16, UTF-32
u8sig_e = codecs.getincrementalencoder("utf-8-sig")()
print("u8sig_e_init_state:", u8sig_e.getstate())
p1 = u8sig_e.encode("a")
print("u8sig_e_after_state:", u8sig_e.getstate(), p1)
u8sig_e.reset()
print("u8sig_e_reset_state:", u8sig_e.getstate())

u16_e = codecs.getincrementalencoder("utf-16")()
print("u16_e_init_state:", u16_e.getstate())
c1 = u16_e.encode("hi")
c2 = u16_e.encode("!")
print("u16_e_states:", u16_e.getstate(), codecs.decode(c1 + c2, "utf-16"))
u16_e.setstate(2)
print("u16_e_restored:", u16_e.getstate(), u16_e.encode("x").startswith(codecs.BOM_UTF16))

u16_d1 = codecs.getincrementaldecoder("utf-16")()
u16_raw = codecs.encode("Hello😀", "utf-16")
out1 = u16_d1.decode(u16_raw[:5], False)
st = u16_d1.getstate()
u16_d2 = codecs.getincrementaldecoder("utf-16")()
u16_d2.setstate(st)
out2 = u16_d2.decode(u16_raw[5:], True)
print("u16_d_state_restore:", out1 + out2 == "Hello😀")

u32_d1 = codecs.getincrementaldecoder("utf-32")()
u32_raw = codecs.encode("Hello😀", "utf-32")
o1 = u32_d1.decode(u32_raw[:7], False)
st32 = u32_d1.getstate()
u32_d2 = codecs.getincrementaldecoder("utf-32")()
u32_d2.setstate(st32)
o2 = u32_d2.decode(u32_raw[7:], True)
print("u32_d_state_restore:", o1 + o2 == "Hello😀")

# bz2 incremental encoder & decoder
bz_e = codecs.getincrementalencoder("bz2")()
bz_d = codecs.getincrementaldecoder("bz2")()
bz_bytes = bz_e.encode(b"alpha " * 5, False) + bz_e.encode(b"beta " * 5, True)
bz_out = bz_d.decode(bz_bytes[:10], False) + bz_d.decode(bz_bytes[10:], True)
print("bz2_inc:", bz_out == b"alpha " * 5 + b"beta " * 5)


# 6. iterencode & iterdecode generators
g_enc = codecs.iterencode(["Hello ", "世界", "!"], "utf-8")
print("iterencode_is_gen:", isinstance(g_enc, types.GeneratorType))
print("iterencode_val:", b"".join(g_enc) == "Hello 世界!".encode("utf-8"))

# Lazy lookup: calling iterencode with unknown encoding doesn't raise until next()
g_lazy = codecs.iterencode(["hi"], "no_such_enc_3695")
print("iterencode_lazy_created:", isinstance(g_lazy, types.GeneratorType))
show_exc("iterencode_lazy_next", lambda: next(g_lazy))

raw_mb = "Aé中😀".encode("utf-8")
g_dec = codecs.iterdecode((bytes([b]) for b in raw_mb), "utf-8")
print("iterdecode_is_gen:", isinstance(g_dec, types.GeneratorType))
print("iterdecode_val:", "".join(g_dec) == "Aé中😀")

# Generator close()
g_close = codecs.iterencode(["a", "b", "c"], "utf-8")
print("iterencode_first:", next(g_close))
g_close.close()
print("iterencode_after_close:", list(g_close))


# 7. StreamReader, StreamWriter, StreamReaderWriter, StreamRecoder, EncodedFile, codecs.open
bio = io.BytesIO()
sw = codecs.getwriter("utf-8")(bio)
sw.write("first\r\nsecond\nthird")
sw.seek(0)
sr = codecs.getreader("utf-8")(bio)
print("sr_read_chars:", repr(sr.read(size=3, chars=3)))
sr.seek(0)
print("sr_readline_no_keepends:", repr(sr.readline(keepends=False)))
print("sr_readline_keepends:", repr(sr.readline(keepends=True)))
print("sr_readline_last:", repr(sr.readline(keepends=False)))
print("sr_readline_eof:", repr(sr.readline()))
sr.seek(0)
print("sr_readlines_no_keepends:", sr.readlines(keepends=False))
print("sr_getattr_tell:", sr.tell())

# __reduce_ex__ raises TypeError on stream wrappers
for label, obj in [
    ("SW", sw),
    ("SR", sr),
    ("SRW", codecs.StreamReaderWriter(io.BytesIO(), codecs.getreader("utf-8"), codecs.getwriter("utf-8"))),
    ("Recoder", codecs.EncodedFile(io.BytesIO(), "utf-8", "utf-16")),
]:
    show_exc("reduce_" + label, lambda o=obj: o.__reduce_ex__(2))

# StreamReader.read(firstline=True) returns valid prefix before later invalid UTF-8
bad_line_bio = io.BytesIO(b"good\npart2\xff\xfe bad")
bad_sr = codecs.getreader("utf-8")(bad_line_bio)
print("sr_firstline_ok:", repr(bad_sr.read(size=20, chars=5, firstline=True)))
show_exc("sr_secondline_err", lambda: bad_sr.read())

# StreamRecoder / EncodedFile writelines & readlines & iteration
rec_bio = io.BytesIO()
ef = codecs.EncodedFile(rec_bio, "utf-8", "utf-16")
print("ef_attrs:", ef.data_encoding, ef.file_encoding)
ef.writelines([b"line1\n", "café\n".encode("utf-8")])
ef.seek(0)
print("ef_readlines:", ef.readlines())
ef.seek(0)
print("ef_iter:", list(ef))

# codecs.open with invalid encoding closes underlying file cleanly
with tempfile.TemporaryDirectory() as tmpdir:
    p = os.path.join(tmpdir, "test_open.txt")
    with codecs.open(p, "w", encoding="utf-8-sig") as f:
        f.write("hello\nworld\n")
    with open(p, "rb") as raw_f:
        print("open_utf8sig_raw:", raw_f.read())
    with codecs.open(p, "r", encoding="utf-8-sig") as f:
        print("open_utf8sig_read:", f.encoding, f.readlines())
    show_exc("open_bad_enc", lambda: codecs.open(p, "r", encoding="no_such_enc_3695"))


# 8. Charmap, identity_dict, encoding_map, escape, readbuffer_encode
print("id_dict:", codecs.make_identity_dict([1, 2, 3]))
print("enc_map:", sorted(codecs.make_encoding_map({0: "a", 1: "b", 2: "a"}).items()))
tbl = codecs.charmap_build("XY\ufffeZ")
print("charmap_build:", sorted(tbl.items()))
print("charmap_enc_dict:", codecs.charmap_encode("ZYX", "strict", tbl))
print("charmap_enc_bytes_map:", codecs.charmap_encode("A", "strict", {65: b"ABC"}))
print("charmap_enc_none:", codecs.charmap_encode("hi", "strict", None))
print("charmap_dec_str:", codecs.charmap_decode(b"\x03\x01\x00", "strict", "XY\ufffeZ"))
print("charmap_dec_dict:", codecs.charmap_decode(b"\x00\x01", "strict", {0: 0x2603, 1: "multi"}))
print("charmap_dec_none:", codecs.charmap_decode(b"hi", "strict", None))
print("escape_rt:", codecs.escape_decode(codecs.escape_encode(b"hi\t\n\r\\'\"\x00\xff")[0]))
print("readbuffer_str:", codecs.readbuffer_encode("café"))
print("readbuffer_bytes:", codecs.readbuffer_encode(bytearray(b"abc")))
