# CPython 3.12.3 parity fixture for issue #3911 (U33):
# Windows code-page codecs (`codecs.code_page_encode`, `codecs.code_page_decode`,
# `codecs.mbcs_encode`, `codecs.mbcs_decode`, `codecs.oem_encode`, `codecs.oem_decode`)
# and `encodings.mbcs` / `encodings.oem` (with cross-platform gating on non-Windows).

import _codecs
import codecs
import io
import sys


WIN_FUNCS = (
    "code_page_encode",
    "code_page_decode",
    "mbcs_encode",
    "mbcs_decode",
    "oem_encode",
    "oem_decode",
)


def call_fmt(fn):
    try:
        return ("OK", fn())
    except UnicodeEncodeError as e:
        return ("UnicodeEncodeError", e.encoding, e.start, e.end, e.reason, e.object)
    except UnicodeDecodeError as e:
        return ("UnicodeDecodeError", e.encoding, e.start, e.end, e.reason, e.object)
    except OSError as e:
        return ("OSError", getattr(e, "errno", None), getattr(e, "winerror", None))
    except BaseException as e:
        return (type(e).__name__, str(e))


if sys.platform != "win32":
    # Non-Windows: Windows-only code-page codec functions must not exist,
    # encodings.mbcs / encodings.oem must fail with ImportError, and
    # codecs.lookup / str.encode for mbcs/oem/ansi/dbcs must raise LookupError.
    for name in WIN_FUNCS:
        print("nonwin hasattr:", name, hasattr(codecs, name), hasattr(_codecs, name))
    for enc in ("mbcs", "oem", "ansi", "dbcs"):
        print("nonwin lookup:", enc, call_fmt(lambda enc=enc: codecs.lookup(enc)))
        print("nonwin encode:", enc, call_fmt(lambda enc=enc: "hello".encode(enc)))
        print("nonwin decode:", enc, call_fmt(lambda enc=enc: b"hello".decode(enc)))
    for modname in ("encodings.mbcs", "encodings.oem"):
        try:
            __import__(modname)
            print("nonwin import:", modname, "UNEXPECTED OK")
        except ImportError as e:
            print("nonwin import:", modname, type(e).__name__, modname in sys.modules)
else:
    import encodings.mbcs
    import encodings.oem

    # 1. Surface & identity on codecs and _codecs
    for name in WIN_FUNCS:
        f_codecs = getattr(codecs, name)
        f_under = getattr(_codecs, name)
        print("win surface:", name, f_codecs is f_under, name in codecs.__all__)

    # 2. Positional-only enforcement & argument validation
    print("kw code_page_encode:", call_fmt(lambda: codecs.code_page_encode(1252, "a", errors="strict")))
    print("kw code_page_decode:", call_fmt(lambda: codecs.code_page_decode(1252, b"a", final=True)))
    print("kw mbcs_encode:", call_fmt(lambda: codecs.mbcs_encode("a", errors="strict")))
    print("kw mbcs_decode:", call_fmt(lambda: codecs.mbcs_decode(b"a", final=True)))
    print("kw oem_encode:", call_fmt(lambda: codecs.oem_encode("a", errors="strict")))
    print("kw oem_decode:", call_fmt(lambda: codecs.oem_decode(b"a", final=True)))

    print("arg mbcs_encode 0:", call_fmt(lambda: codecs.mbcs_encode()))
    print("arg mbcs_encode bytes:", call_fmt(lambda: codecs.mbcs_encode(b"a")))
    print("arg mbcs_encode bad err:", call_fmt(lambda: codecs.mbcs_encode("a", 123)))
    print("arg mbcs_decode 0:", call_fmt(lambda: codecs.mbcs_decode()))
    print("arg mbcs_decode str:", call_fmt(lambda: codecs.mbcs_decode("a")))
    print("arg cp_encode 0:", call_fmt(lambda: codecs.code_page_encode()))
    print("arg cp_encode 1:", call_fmt(lambda: codecs.code_page_encode(1252)))
    print("arg cp_encode bad str:", call_fmt(lambda: codecs.code_page_encode(1252, b"a")))
    print("arg cp_encode 4:", call_fmt(lambda: codecs.code_page_encode(1252, "a", "strict", 1)))
    print("arg cp_decode 1:", call_fmt(lambda: codecs.code_page_decode(1252)))
    print("arg cp_decode 5:", call_fmt(lambda: codecs.code_page_decode(1252, b"a", "strict", True, 1)))
    print("arg mbcs_encode 3:", call_fmt(lambda: codecs.mbcs_encode("a", "strict", 1)))
    print("arg mbcs_decode 4:", call_fmt(lambda: codecs.mbcs_decode(b"a", "strict", True, 1)))

    class _IdxCP:
        def __index__(self):
            return 1252

    print("cp __index__:", codecs.code_page_encode(_IdxCP(), "hi"))
    print("cp bool True:", codecs.code_page_encode(True, "hi"))
    print("cp float:", call_fmt(lambda: codecs.code_page_encode(1.5, "a")))
    print("cp str:", call_fmt(lambda: codecs.code_page_encode("1252", "a")))
    print("cp -1 enc:", call_fmt(lambda: codecs.code_page_encode(-1, "a")))
    print("cp -1 dec:", call_fmt(lambda: codecs.code_page_decode(-1, b"a")))
    print("cp -1 empty enc:", call_fmt(lambda: codecs.code_page_encode(-1, "")))
    print("cp -1 empty dec:", call_fmt(lambda: codecs.code_page_decode(-1, b"")))
    print("cp 2**31 enc:", call_fmt(lambda: codecs.code_page_encode(2**31, "a")))
    print("cp 2**31 dec:", call_fmt(lambda: codecs.code_page_decode(2**31, b"a")))
    print("cp 99999 empty enc:", call_fmt(lambda: codecs.code_page_encode(99999, "")))
    print("cp 99999 empty dec:", call_fmt(lambda: codecs.code_page_decode(99999, b"")))
    print("cp 99999 enc:", call_fmt(lambda: codecs.code_page_encode(99999, "abc")))
    print("cp 99999 dec:", call_fmt(lambda: codecs.code_page_decode(99999, b"abc")))
    print("cp 42 enc:", call_fmt(lambda: codecs.code_page_encode(42, "abc")))
    print("cp 42 dec:", call_fmt(lambda: codecs.code_page_decode(42, b"abc", "strict", True)))

    # 3. Single-byte code pages: cp1252, cp437
    print("cp1252 enc:", codecs.code_page_encode(1252, "caf\xe9 \u20ac\x00!"))
    print("cp1252 dec:", codecs.code_page_decode(1252, b"caf\xe9 \x80\x00!", "strict", True))
    print("cp437 enc:", codecs.code_page_encode(437, "A\u00e9\u2500\u221e"))
    print("cp437 dec:", codecs.code_page_decode(437, b"A\x82\xc4\xec", "strict", True))

    # 4. DBCS code pages: cp932, cp936, cp949, cp950
    for cp, sample in [
        (932, "a\u3042\u65e5\u672c\x00z"),
        (936, "a\u4e2d\u6587\x00z"),
        (949, "a\ud55c\uae00\x00z"),
        (950, "a\u4e2d\u6587\x00z"),
    ]:
        enc_bytes, enc_len = codecs.code_page_encode(cp, sample)
        dec_str, dec_len = codecs.code_page_decode(cp, enc_bytes, "strict", True)
        print(f"dbcs cp{cp}:", enc_bytes, enc_len, dec_str == sample, dec_len == len(enc_bytes))

    # 5. CP_UTF8 (65001) & CP_UTF7 (65000) & buffers (bytearray / memoryview)
    utf8_text = "a\u3042\U0001f600\x00z"
    u8_b, u8_n = codecs.code_page_encode(65001, utf8_text)
    print("cp65001 roundtrip:", u8_b, u8_n, codecs.code_page_decode(65001, u8_b, "strict", True))
    print("cp65000 enc:", codecs.code_page_encode(65000, "a+b\u3042"))
    print("cp65000 dec:", codecs.code_page_decode(65000, b"a+-b+MEI-", "strict", True))
    print("bytearray dec:", codecs.mbcs_decode(bytearray(b"hello")))
    print("memoryview dec:", codecs.oem_decode(memoryview(b"world")))

    # 6. Error handlers on encode (strict, ignore, replace, backslashreplace,
    #    xmlcharrefreplace, namereplace, surrogateescape, surrogatepass, unknown)
    for label, cp, text in [
        ("cp1252_unenc", 1252, "a\u3042b\U0001f600c"),
        ("cp1252_surr", 1252, "a\udc80b"),
        ("cp932_bestfit", 932, "a\u3042\u00e9\U0001f600z"),
        ("cp65001_surr", 65001, "a\u3042\U0001f600\ud800z"),
        ("mbcs_emoji", 0, "a\U0001f600z"),
        ("oem_emoji", 1, "a\U0001f600z"),
    ]:
        for err in (
            None,
            "strict",
            "ignore",
            "replace",
            "backslashreplace",
            "xmlcharrefreplace",
            "namereplace",
            "surrogateescape",
            "surrogatepass",
            "no_such_handler_3911",
        ):
            print(
                f"enc {label} {err}:",
                call_fmt(lambda cp=cp, text=text, err=err: codecs.code_page_encode(cp, text, err)),
            )

    # 7. Error handlers & incremental final=False / final=True on decode
    for label, cp, data, fin in [
        ("cp932_trunc_f", 932, b"a\x82\xa0\x82", False),
        ("cp932_trunc_t", 932, b"a\x82\xa0\x82", True),
        ("cp932_badtrail_f", 932, b"a\x82\x00b", False),
        ("cp932_badtrail_t", 932, b"a\x82\x00b", True),
        ("cp932_badlong_f", 932, b"a\x82\x00bcdef", False),
        ("cp65001_bad_t", 65001, b"a\xffb", True),
        ("cp65001_trunc_f", 65001, b"a\xe3\x81", False),
        ("cp65001_trunc_t", 65001, b"a\xe3\x81", True),
        ("cp65001_surr_t", 65001, b"a\xed\xa0\x80b", True),
        ("cp65001_long_f", 65001, b"a\xffbcdef", False),
    ]:
        for err in (
            None,
            "strict",
            "ignore",
            "replace",
            "backslashreplace",
            "surrogateescape",
            "surrogatepass",
            "no_such_handler_3911",
        ):
            print(
                f"dec {label} {err}:",
                call_fmt(
                    lambda cp=cp, data=data, err=err, fin=fin: codecs.code_page_decode(
                        cp, data, err, fin
                    )
                ),
            )

    # 8. Custom error handlers (bytes return, ASCII str return, non-ASCII str rejection)
    enc_spans = []
    dec_spans = []

    def _custom_enc(exc):
        enc_spans.append((exc.encoding, exc.start, exc.end, exc.reason))
        return (b"!", exc.end)

    def _custom_dec(exc):
        dec_spans.append((exc.encoding, exc.start, exc.end, exc.reason))
        return ("!", exc.end)

    codecs.register_error("cp3911_enc", _custom_enc)
    codecs.register_error("cp3911_dec", _custom_dec)
    codecs.register_error("cp3911_ascii_str", lambda exc: ("OK", exc.end))
    codecs.register_error("cp3911_nonascii_str", lambda exc: ("\u20ac", exc.end))

    print("custom enc cp1252:", codecs.code_page_encode(1252, "a\u3042\u3044b", "cp3911_enc"), enc_spans)
    print("custom dec cp932:", codecs.code_page_decode(932, b"a\x82\x00\x82\x00b", "cp3911_dec", True), dec_spans)
    print("custom enc ascii str:", codecs.code_page_encode(1252, "a\u3042b", "cp3911_ascii_str"))
    print("custom enc nonascii str:", call_fmt(lambda: codecs.code_page_encode(1252, "a\u3042b", "cp3911_nonascii_str")))

    # 9. mbcs / oem / ansi / dbcs registry, str.encode / bytes.decode,
    #    encodings.mbcs & encodings.oem, IncrementalEncoder/Decoder, StreamReader/Writer
    for alias in ("mbcs", "oem", "ansi", "dbcs"):
        ci = codecs.lookup(alias)
        print("lookup:", alias, ci.name, ci._is_text_encoding)
        print("str.encode:", alias, "hello".encode(alias))
        print("bytes.decode:", alias, b"hello".decode(alias))

    for mod_name, mod in (("mbcs", encodings.mbcs), ("oem", encodings.oem)):
        ci = mod.getregentry()
        print(
            "mod:",
            mod_name,
            ci.name,
            mod.encode is getattr(codecs, f"{mod_name}_encode"),
            hasattr(mod, "Codec"),
            issubclass(mod.IncrementalEncoder, codecs.IncrementalEncoder),
            issubclass(mod.IncrementalDecoder, codecs.BufferedIncrementalDecoder),
            issubclass(mod.StreamWriter, codecs.StreamWriter),
            issubclass(mod.StreamReader, codecs.StreamReader),
        )
        ie = codecs.getincrementalencoder(mod_name)("replace")
        print("incenc:", mod_name, ie.encode("hi"), ie.encode("\U0001f600", True))

        id_dec = codecs.getincrementaldecoder(mod_name)()
        print("incdec:", mod_name, id_dec.decode(b"hel", False), id_dec.decode(b"lo", True))

        buf = io.BytesIO()
        sw = codecs.getwriter(mod_name)(buf)
        sw.write("hello world")
        buf.seek(0)
        sr = codecs.getreader(mod_name)(buf)
        print("stream:", mod_name, sr.read())

    # Active-codepage non-ASCII + unencodable emoji behavior (works on every Windows locale!)
    for enc in ("mbcs", "oem"):
        print(f"{enc} strict emoji:", call_fmt(lambda enc=enc: "a\U0001f600z".encode(enc, "strict")))
        print(f"{enc} replace emoji:", "a\U0001f600z".encode(enc, "replace"))
        print(f"{enc} ignore emoji:", "a\U0001f600z".encode(enc, "ignore"))

    # If the host ACP is DBCS (e.g. 932), also verify incremental split-byte buffering on mbcs!
    try:
        hiragana_mbcs = "\u3042".encode("mbcs")
    except UnicodeEncodeError:
        hiragana_mbcs = None
    if hiragana_mbcs is not None and len(hiragana_mbcs) == 2:
        dec = codecs.getincrementaldecoder("mbcs")()
        p1 = dec.decode(b"x" + hiragana_mbcs[:1], False)
        st1 = dec.getstate()
        p2 = dec.decode(hiragana_mbcs[1:] + b"y", True)
        st2 = dec.getstate()
        print("mbcs dbcs split:", p1, st1, p2, st2)

    # 10. High-level codecs.encode/decode, iterencode/iterdecode, constructors, TextIOWrapper
    for enc in ("mbcs", "oem"):
        print("codecs.encode:", enc, codecs.encode("hello", enc))
        print("codecs.decode:", enc, codecs.decode(b"hello", enc))
        print("iterencode:", enc, list(codecs.iterencode(["hel", "lo"], enc)))
        print("iterdecode:", enc, list(codecs.iterdecode([b"hel", b"lo"], enc)))
        print("bytes/bytearray/str:", enc, bytes("abc", enc), bytearray("abc", enc), str(b"abc", enc))
        raw_buf = io.BytesIO()
        tw = io.TextIOWrapper(raw_buf, encoding=enc)
        tw.write("hello io")
        tw.flush()
        raw_buf.seek(0)
        print("TextIOWrapper:", enc, tw.read())
        tw.detach()

    # Verify host ACP / OEMCP lookup via "cp<N>"
    import ctypes
    acp = ctypes.windll.kernel32.GetACP()
    oemcp = ctypes.windll.kernel32.GetOEMCP()
    print("host cp lookup:", bool(codecs.lookup(f"cp{acp}").name), bool(codecs.lookup(f"cp{oemcp}").name))
