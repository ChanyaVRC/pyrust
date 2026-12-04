# CPython 3.12.3 parity fixture for issue #3781 (M38): `str.encode`,
# `bytes.decode`, `bytearray.decode`, `str(bytes, enc)`, `bytes(str, enc)` and
# `bytearray(str, enc)` dispatch through the `codecs` registry for registered
# text encodings (`idna`, `punycode`, user codecs) and reject non-text codecs
# (`rot13`, `base64`, `hex`, `zlib`, `bz2`, `quopri`, `uu`) with CPython's
# exact `LookupError`.

import codecs
import warnings


def t(label, fn):
    try:
        print(label, "->", repr(fn()))
    except BaseException as e:
        print(label, "!!", type(e).__name__, e, e.args)


# 1. idna / punycode through str.encode / bytes.decode / bytearray.decode
print(repr("bücher.de".encode("idna")))
print(repr(b"xn--bcher-kva.de".decode("idna")))
print(repr("bücher".encode("punycode")))
print(repr(b"bcher-kva".decode("punycode")))
print(repr("日本語.jp".encode("idna")))
print(repr(b"xn--wgv71a119e.jp".decode("idna")))
print(repr("a.b.c".encode("idna")), repr(b"a.b.c".decode("idna")))
print(repr(bytearray(b"xn--bcher-kva.de").decode("idna")))
print(repr(bytearray(b"bcher-kva").decode("punycode")))
print(repr(str(b"xn--bcher-kva.de", "idna")), repr(str(b"bcher-kva", "punycode")))
print(repr(bytes("bücher.de", "idna")), repr(bytearray("bücher", "punycode")))
print(repr(str.encode("bücher.de", "idna")), repr(bytes.decode(b"xn--bcher-kva.de", "idna")))
print(repr(bytearray.decode(bytearray(b"bcher-kva"), "punycode")))
print(repr("bücher.de".encode(encoding="idna", errors="strict")))
print(repr(b"xn--bcher-kva.de".decode(encoding="idna", errors="strict")))

# 2. idna label edge cases (dots, trailing dot, empty, length limits)
for s in [
    "bücher.de", "bücher.de.", "", "a..b", "a" * 64, "a" * 63, "b\u00fccher\u3002de",
    "b\u00fccher\uff0ede", "b\u00fccher\uff61de", ".", "a.", ".a", "ü" * 64, "ü" * 59,
    "ü" * 60, "xn--", "日本語.jp", "a.b.c", "Bücher", "ß", "ǅ", "\ud800", "a\ud800",
    "a" * 63 + "." + "b" * 63, "a" * 64 + ".b", "..", "a b", "A.B", "faß.de", "ａ.de",
    "\u00e9" * 30 + ".com",
]:
    t("idna enc %r" % s[:25], lambda s=s: s.encode("idna"))
for b in [
    b"", b"a..b", b"a.a.a.", b".", b"xn--bcher-kva.de.", b"xn--", b"xn--a", b"A" * 64,
    b"xn--bcher-KVA.de", b"\xc3\xbc.de", "bücher.de".encode(), b"xn--zz-", b"XN--bcher-kva.de",
    b"a" * 64 + b".b", b"xn--bcher-kva", b"xn--wgv71a119e.jp", b"xn--wgv71a119e.jp.",
    b"xn--BCHER-KVA", b"b\xc3\xbccher", b"..", b"a.b.c", b"xn--a-", b"xn---", b"xn--zz-a",
    b"xn--9ca",
]:
    t("idna dec %r" % b[:25], lambda b=b: b.decode("idna"))
    t("idna dec ba %r" % b[:25], lambda b=b: bytearray(b).decode("idna"))
for e in ["strict", "ignore", "replace", "bogus"]:
    t("idna enc err " + e, lambda e=e: "bücher.de".encode("idna", e))
    t("idna dec err " + e, lambda e=e: b"xn--bcher-kva.de".decode("idna", e))
    t("idna dec ascii err " + e, lambda e=e: b"abc".decode("idna", e))
    t("puny enc err " + e, lambda e=e: "bücher".encode("punycode", e))
    t("puny dec err " + e, lambda e=e: b"bcher-kva".decode("punycode", e))
    t("puny dec bad err " + e, lambda e=e: b"zz!".decode("punycode", e))
    t("puny dec bad2 err " + e, lambda e=e: b"a\xffb-kva".decode("punycode", e))
t("idna dec memoryview", lambda: codecs.decode(memoryview(b"xn--bcher-kva.de"), "idna"))
t("idna dec str", lambda: codecs.decode("abc", "idna"))
t("idna dec empty str", lambda: codecs.decode("", "idna"))
t("idna dec None", lambda: codecs.decode(None, "idna"))
t("idna codec encode", lambda: codecs.lookup("idna").encode("bücher.de"))
t("idna codec decode", lambda: codecs.lookup("idna").decode(b"xn--bcher-kva.de"))

# 3. punycode edge cases
for s in ["bücher", "abc", "", "日本語", "a-b", "-", "ü", "üü", "aüb", "日本語abc",
          "\U0001f600", "\ud800", "a\U0001f600b"]:
    t("puny enc %r" % s, lambda s=s: s.encode("punycode"))
for b in [b"bcher-kva", b"abc-", b"", b"wgv71a119e", b"zz!", b"-", b"a-b-", b"abc", b"-abc",
          b"--", b"99999999999999", b"a-99999999999999", b"\xff", b"a\xffb", b"abc-kva",
          b"zzzzzzzzzzzzzzzz", b"a-zzzzzzzzzzzzzzzzzzzzzzzzzzzz", b"ABC-kva", b"bcher-KVA",
          b"a-\xff"]:
    t("puny dec %r" % b, lambda b=b: b.decode("punycode"))
    t("puny dec ba %r" % b, lambda b=b: bytearray(b).decode("punycode"))

# 4. encoding-name normalization through the registry
for n in ["IDNA", "Punycode", "idna ", "  idna", "id-na", "pUnYcOdE", "idna_"]:
    t("enc %r" % n, lambda n=n: "bücher".encode(n))
    t("dec %r" % n, lambda n=n: b"bcher-kva".decode(n))
for e in ["IDNA", "Punycode", "raw_unicode_escape", "unicode_escape", "raw-unicode-escape",
          "UNICODE-ESCAPE", "utf_7", "utf-7", "utf_8_sig", "cp1252", "utf8", "UTF8", "u8"]:
    t("enc " + e, lambda e=e: "aé€\u3042\\".encode(e))
    t("dec " + e, lambda e=e: b"a\xe9\x80\\u00e9\xe3\x81\x82".decode(e))
    t("dec ascii " + e, lambda e=e: b"abc +AGE- xyz".decode(e))

# 5. non-text codecs are rejected by str.encode / bytes.decode ...
for enc in ["rot13", "rot_13", "ROT-13", "base64", "hex", "zlib", "bz2", "quopri", "uu",
            "BASE64_CODEC", "HEX_CODEC", "base64_codec", "hex_codec", "zlib_codec",
            "bz2_codec", "uu_codec", "quopri_codec"]:
    t("str.encode " + enc, lambda enc=enc: "abc".encode(enc))
    t("bytes.decode " + enc, lambda enc=enc: b"abc".decode(enc))
    t("bytearray.decode " + enc, lambda enc=enc: bytearray(b"abc").decode(enc))
    t("str(b, enc) " + enc, lambda enc=enc: str(b"abc", enc))
    t("bytes(s, enc) " + enc, lambda enc=enc: bytes("abc", enc))
    t("bytearray(s, enc) " + enc, lambda enc=enc: bytearray("abc", enc))
    t("unbound " + enc, lambda enc=enc: str.encode("abc", enc))
# ... while codecs.encode / codecs.decode still handle them.
print(codecs.encode("abc", "rot13"))
print(codecs.encode(b"abc", "hex"))
print(codecs.decode(b"616263", "hex"))
print(codecs.decode(codecs.encode(b"abc", "zlib"), "zlib"))
print(codecs.decode(codecs.encode(b"abc", "base64"), "base64"))

# 6. unknown encodings, empty input, embedded NUL
for enc in ["no_such_codec_xyz", "no such", "mycüstom", "", "bogus\0"]:
    t("unknown enc " + repr(enc), lambda enc=enc: "hi".encode(enc))
    t("unknown dec " + repr(enc), lambda enc=enc: b"hi".decode(enc))
    t("unknown dec ba " + repr(enc), lambda enc=enc: bytearray(b"hi").decode(enc))
    t("empty dec " + repr(enc), lambda enc=enc: b"".decode(enc))
    t("empty dec ba " + repr(enc), lambda enc=enc: bytearray().decode(enc))
    t("empty str() " + repr(enc), lambda enc=enc: str(b"", enc))
    t("empty enc " + repr(enc), lambda enc=enc: "".encode(enc))
    t("empty bytes() " + repr(enc), lambda enc=enc: bytes("", enc))
for enc in ["rot13", "hex", "idna", "punycode"]:
    t("empty dec " + enc, lambda enc=enc: b"".decode(enc))
    t("empty enc " + enc, lambda enc=enc: "".encode(enc))
t("empty dec bad errors", lambda: b"".decode("no_such", "bogus"))
t("enc type", lambda: "hi".encode(5))
t("dec type", lambda: b"hi".decode(5))
t("enc errors type", lambda: "hi".encode("idna", 5))

# 7. user codecs registered through codecs.register
log = []


def make_search(name, enc, dec, text=True):
    def search(n):
        if n == name:
            if text:
                return codecs.CodecInfo(enc, dec, name=name)
            return codecs.CodecInfo(enc, dec, name=name, _is_text_encoding=False)
        return None
    return search


def enc1(s, errors="strict"):
    log.append(("enc", type(s).__name__, s, errors))
    return (s.upper().encode("ascii"), len(s))


def dec1(b, errors="strict"):
    log.append(("dec", type(b).__name__, bytes(b), errors))
    return (bytes(b).decode("ascii").lower(), len(b))


codecs.register(make_search("mycustom", enc1, dec1))
codecs.register(make_search("mynontext", enc1, dec1, text=False))
t("custom enc", lambda: "hi".encode("mycustom"))
t("custom enc err", lambda: "hi".encode("mycustom", "replace"))
t("custom enc kw", lambda: "hi".encode(encoding="mycustom", errors="ignore"))
t("custom dec", lambda: b"HI".decode("mycustom"))
t("custom dec err", lambda: b"HI".decode("mycustom", "replace"))
t("custom dec ba", lambda: bytearray(b"HI").decode("mycustom"))
t("custom dec kw", lambda: b"HI".decode(encoding="MyCustom", errors="ignore"))
t("custom str()", lambda: str(b"HI", "mycustom"))
t("custom str() kw", lambda: str(b"HI", encoding="mycustom", errors="x"))
t("custom bytes()", lambda: bytes("hi", "mycustom"))
t("custom bytearray()", lambda: bytearray("hi", "mycustom"))
t("custom bytes(s,enc,err)", lambda: bytes("hi", "mycustom", "e"))
t("custom unbound enc", lambda: str.encode("hi", "mycustom"))
t("custom unbound dec", lambda: bytes.decode(b"HI", "mycustom"))
t("custom unbound dec ba", lambda: bytearray.decode(bytearray(b"HI"), "mycustom"))
t("custom codecs.encode", lambda: codecs.encode("hi", "mycustom"))
t("custom codecs.decode", lambda: codecs.decode(b"HI", "mycustom"))
t("custom empty", lambda: ("".encode("mycustom"), b"".decode("mycustom")))
for entry in log:
    print(entry)
log.clear()

t("nontext enc", lambda: "hi".encode("mynontext"))
t("nontext dec", lambda: b"HI".decode("mynontext"))
t("nontext dec ba", lambda: bytearray(b"HI").decode("mynontext"))
t("nontext str()", lambda: str(b"HI", "mynontext"))
t("nontext bytes()", lambda: bytes("hi", "mynontext"))
t("nontext codecs.encode", lambda: codecs.encode("hi", "mynontext"))
t("nontext codecs.decode", lambda: codecs.decode(b"HI", "mynontext"))
print(log)


# 8. misbehaving codecs
def bad_enc(s, errors="strict"):
    return ("not bytes", len(s))


def bad_dec(b, errors="strict"):
    return (b"not str", len(b))


def not_tuple_enc(s, errors="strict"):
    return b"x"


def not_tuple_dec(b, errors="strict"):
    return "x"


def tuple3(s, errors="strict"):
    return (b"x", 1, 2)


def bytearray_enc(s, errors="strict"):
    return (bytearray(b"x"), 1)


def int_ret(s, errors="strict"):
    return (5, 1)


def raising(s, errors="strict"):
    raise ValueError("boom " + errors)


codecs.register(make_search("badret", bad_enc, bad_dec))
codecs.register(make_search("notuple", not_tuple_enc, not_tuple_dec))
codecs.register(make_search("tup3", tuple3, tuple3))
codecs.register(make_search("baret", bytearray_enc, bad_dec))
codecs.register(make_search("intret", int_ret, int_ret))
codecs.register(make_search("raiser", raising, raising))
t("bad enc", lambda: "hi".encode("badret"))
t("bad dec", lambda: b"hi".decode("badret"))
t("notuple enc", lambda: "hi".encode("notuple"))
t("notuple dec", lambda: b"hi".decode("notuple"))
t("tup3 enc", lambda: "hi".encode("tup3"))
t("tup3 dec", lambda: b"hi".decode("tup3"))
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    t("bytearray ret", lambda: "hi".encode("baret"))
    print([(w.category.__name__, str(w.message)) for w in caught])
t("int ret enc", lambda: "hi".encode("intret"))
t("int ret dec", lambda: b"hi".decode("intret"))
t("raise enc", lambda: "hi".encode("raiser"))
t("raise dec", lambda: b"hi".decode("raiser", "ignore"))

# raw tuples and tuple subclasses count as text encodings
codecs.register(lambda n: (enc1, dec1, None, None) if n == "rawtuple" else None)


class FakeInfo(tuple):
    pass


codecs.register(lambda n: FakeInfo((enc1, dec1, None, None)) if n == "fakeinfo" else None)
t("rawtuple enc", lambda: "hi".encode("rawtuple"))
t("rawtuple dec", lambda: b"HI".decode("rawtuple"))
t("fakeinfo enc", lambda: "hi".encode("fakeinfo"))
t("fakeinfo dec", lambda: b"HI".decode("fakeinfo"))

# search-function failures surface unchanged
codecs.register(lambda n: 5 if n == "badsearch" else None)
codecs.register(lambda n: (1, 2, 3) if n == "badsearch2" else None)
codecs.register(lambda n: 1 / 0 if n == "boomsearch" else None)
t("search returns int", lambda: "hi".encode("badsearch"))
t("search returns 3-tuple", lambda: b"hi".decode("badsearch2"))
t("search raises", lambda: "hi".encode("boomsearch"))

# codecs.encode / codecs.decode report a malformed result with their own wording
t("codecs.encode notuple", lambda: codecs.encode("hi", "notuple"))
t("codecs.decode notuple", lambda: codecs.decode(b"hi", "notuple"))
t("codecs.encode tup3", lambda: codecs.encode("hi", "tup3"))
t("codecs.decode tup3", lambda: codecs.decode(b"hi", "tup3"))
