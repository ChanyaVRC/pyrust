# CPython 3.12.3 parity fixture for issue #3788 (M36): the standard single-byte
# charmap code pages (`cp437`, `iso8859-2`..`iso8859-16`, `koi8-r`/`koi8-u`,
# `cp125x`, `mac_*`, `cp8xx`, EBCDIC `cp037`/`cp500`/..., `tis-620`, ...) decode,
# encode, alias-resolve and honour every error handler exactly like CPython.

import codecs
import encodings
import encodings.aliases
import hashlib

NAMES = """cp037 cp1006 cp1026 cp1125 cp1140 cp1250 cp1251 cp1253 cp1254 cp1255
cp1256 cp1257 cp1258 cp273 cp424 cp437 cp500 cp720 cp737 cp775 cp850 cp852 cp855
cp856 cp857 cp858 cp860 cp861 cp862 cp863 cp864 cp865 cp866 cp869 cp874 cp875
hp_roman8 iso8859_10 iso8859_11 iso8859_13 iso8859_14 iso8859_15 iso8859_16
iso8859_2 iso8859_3 iso8859_4 iso8859_5 iso8859_6 iso8859_7 iso8859_8 iso8859_9
koi8_r koi8_t koi8_u kz1048 mac_arabic mac_croatian mac_cyrillic mac_farsi
mac_greek mac_iceland mac_latin2 mac_roman mac_romanian mac_turkish palmos
ptcp154 tis_620""".split()

ALL = bytes(range(256))


def digest(s):
    return hashlib.sha256(s.encode("utf-16-le", "surrogatepass")).hexdigest()[:16]


MARK = chr(0x10FFFE)
codecs.register_error("sb_mark", lambda exc: (MARK, exc.end))


def undefined_bytes(name):
    marked = ALL.decode(name, "sb_mark")
    return [i for i in range(256) if marked[i] == MARK]


def defined_bytes(name):
    bad = set(undefined_bytes(name))
    return bytes(i for i in range(256) if i not in bad)


def t(label, fn):
    try:
        print(label, "->", repr(fn()))
    except BaseException as e:
        print(label, "!!", type(e).__name__, e)


# 1. Per-codec full-table decode / encode parity.
for name in NAMES:
    info = codecs.lookup(name)
    undefined = undefined_bytes(name)
    try:
        sur = ALL.decode(name, "surrogateescape")
    except UnicodeDecodeError as exc:
        sur = "ERR %d %d %s" % (exc.start, exc.end, exc.reason)
    rep = ALL.decode(name, "replace")
    ign = ALL.decode(name, "ignore")
    bs = ALL.decode(name, "backslashreplace")
    print(
        name, info.name, info._is_text_encoding, len(undefined), undefined[:6],
        digest(sur), digest(rep), digest(ign), digest(bs),
    )
    if undefined:
        first = undefined[0]
        t("%s strict decode first undefined" % name, lambda: ALL.decode(name))
        e = None
        try:
            ALL.decode(name)
        except UnicodeDecodeError as exc:
            e = exc
        print(" ", e.encoding, e.start, e.end, e.reason, e.object == ALL, first == e.start)
    else:
        print(" ", ALL.decode(name) == sur)
    # Round trip of every defined byte.
    good = bytes(i for i in range(256) if i not in undefined)
    text = good.decode(name)
    print(" round-trip", text.encode(name) == good, codecs.encode(text, name) == good,
          codecs.decode(good, name) == text, str(good, name) == text,
          bytes(text, name) == good, bytearray(text, name) == good)
    # Surrogate-escaped text re-encodes through surrogateescape.
    if not sur.startswith("ERR"):
        print(" surrogateescape round-trip", sur.encode(name, "surrogateescape") == ALL)
    # Unmappable characters under every error handler.
    for s in ["☃", "a☃b", "日本", "\U0001f600x", "\ud800"]:
        for h in ["strict", "ignore", "replace", "xmlcharrefreplace", "backslashreplace",
                  "namereplace", "surrogateescape", "surrogatepass"]:
            def run(s=s, h=h):
                return s.encode(name, h)
            try:
                r = run()
            except UnicodeEncodeError as exc:
                r = ("UEE", exc.encoding, exc.start, exc.end, exc.reason)
            except BaseException as exc:
                r = (type(exc).__name__, str(exc))
            print("  enc", ascii(s), h, ascii(r))

# 2. Documented examples.
t("cp437", lambda: ("café ░▒▓".encode("cp437"), b"\x80\x81\xe1".decode("cp437")))
t("latin9", lambda: ("€".encode("iso8859-15"), b"\xa4".decode("latin9")))
t("koi8-r", lambda: ("привет".encode("koi8-r"), b"\xd0\xd2\xc9".decode("koi8-r")))
t("cp1251", lambda: ("привет".encode("cp1251").hex()))
t("cp037", lambda: ("Hello, World!".encode("cp037").hex(), bytes.fromhex("c8859393966b40e696999384 5a".replace(" ", "")).decode("cp037")))
t("tis-620", lambda: ("สวัสดี".encode("tis-620"), b"\xa1".decode("tis-620")))
t("mac_roman", lambda: ("café".encode("macintosh"), b"\x8e".decode("mac_roman")))
t("cp1250 undefined", lambda: b"\x81".decode("cp1250"))
t("cp1250 undefined replace", lambda: b"a\x81b".decode("cp1250", "replace"))
t("cp1250 undefined ignore", lambda: b"a\x81b".decode("cp1250", "ignore"))
t("cp1250 undefined backslash", lambda: b"a\x81b".decode("cp1250", "backslashreplace"))
t("cp1250 undefined sur", lambda: b"a\x81b".decode("cp1250", "surrogateescape"))
t("cp1250 bad handler", lambda: b"a\x81b".decode("cp1250", "nope"))
t("cp437 enc bad handler", lambda: "☃".encode("cp437", "nope"))
t("cp437 empty", lambda: ("".encode("cp437"), b"".decode("cp437")))
t("cp437 bytearray decode", lambda: bytearray(b"abc\x80").decode("cp437"))
t("cp437 memoryview decode", lambda: codecs.decode(memoryview(b"abc\x80"), "cp437"))
t("cp437 encode int", lambda: codecs.lookup("cp437").encode(1))
t("cp437 decode str", lambda: codecs.lookup("cp437").decode("x"))
t("cp437 encode kw errors", lambda: codecs.lookup("cp437").encode("☃", errors="replace"))
t("cp437 decode kw errors", lambda: codecs.lookup("cp1250").decode(b"\x81", errors="replace"))
t("cp437 encode len", lambda: codecs.lookup("cp437").encode("abé"))
t("cp437 decode len", lambda: codecs.lookup("cp437").decode(b"ab\x82"))

# 3. Custom error handlers.
def handler_enc(exc):
    if isinstance(exc, UnicodeEncodeError):
        return ("<%d>" % (exc.end - exc.start), exc.end)
    if isinstance(exc, UnicodeDecodeError):
        return ("<%02x>" % exc.object[exc.start], exc.end)
    raise exc

codecs.register_error("sb_test", handler_enc)
t("custom enc", lambda: "a☃☃b".encode("cp437", "sb_test"))
t("custom enc ebcdic", lambda: "a☃b".encode("cp037", "sb_test").hex())
t("custom dec", lambda: b"a\x81b\x8d".decode("cp1250", "sb_test"))
t("custom dec 1253", lambda: b"\xaa\xd2\xff".decode("cp1253", "sb_test"))

def handler_bytes(exc):
    return (b"?!", exc.end)

codecs.register_error("sb_bytes", handler_bytes)
t("custom bytes enc", lambda: "a☃b".encode("iso8859-2", "sb_bytes"))

def handler_bad_pos(exc):
    return ("x", 99)

codecs.register_error("sb_badpos", handler_bad_pos)
t("custom bad pos enc", lambda: "a☃b".encode("cp437", "sb_badpos"))
t("custom bad pos dec", lambda: b"a\x81b".decode("cp1250", "sb_badpos"))

def handler_unencodable(exc):
    return ("☃", exc.end)

codecs.register_error("sb_unenc", handler_unencodable)
t("custom unencodable replacement", lambda: "a☃b".encode("cp437", "sb_unenc"))

# 4. Aliases: every CPython alias of a single-byte codec resolves to the same name.
alias_rows = []
for alias, target in sorted(encodings.aliases.aliases.items()):
    if target in NAMES or target in ("cp1252", "iso8859_1"):
        try:
            alias_rows.append((alias, target, codecs.lookup(alias).name))
        except LookupError as exc:
            alias_rows.append((alias, target, "LookupError"))
print(len(alias_rows))
for row in alias_rows:
    print(*row)
for n in ["437", "ibm437", "cp437", "CP437", "IBM-437", "latin2", "latin_2", "ISO-8859-2",
          "iso8859-15", "latin9", "Latin-9", "windows-1251", "cp1251", "koi8-r", "KOI8_U",
          "macintosh", "macroman", "mac_roman", "mac-roman", "850", "tis620", "tis-620",
          "iso-8859-11", "ibm037", "ebcdic-cp-us", "037", "cp_is", "hp-roman8", "roman8"]:
    t("lookup " + n, lambda n=n: codecs.lookup(n).name)
t("lookup unknown", lambda: codecs.lookup("cp9999"))
t("lookup unknown2", lambda: "x".encode("iso8859-99"))
t("lookup unknown3", lambda: b"x".decode("windows-1259"))

# 5. CodecInfo surface.
info = codecs.lookup("cp437")
print(isinstance(info, codecs.CodecInfo), info.name, info._is_text_encoding)
print(info.incrementalencoder is not None, info.incrementaldecoder is not None,
      info.streamreader is not None, info.streamwriter is not None)
print(codecs.getencoder("cp437")("é"), codecs.getdecoder("cp437")(b"\x82"))
print(codecs.getincrementalencoder("iso8859-2")().encode("Ł"),
      codecs.getincrementaldecoder("iso8859-2")().decode(b"\xa3"))

# 6. Incremental encoders / decoders, chunked.
for name in ["cp437", "iso8859_2", "koi8_r", "cp1251", "mac_roman", "cp037", "tis_620", "cp874"]:
    good = defined_bytes(name)
    text = good.decode(name)
    enc = codecs.getincrementalencoder(name)()
    out = b"".join(enc.encode(ch) for ch in text) + enc.encode("", final=True)
    dec = codecs.getincrementaldecoder(name)()
    back = "".join(dec.decode(good[i:i + 1]) for i in range(len(good))) + dec.decode(b"", final=True)
    print(name, out == good, back == text, enc.getstate(), dec.getstate())
    enc2 = codecs.getincrementalencoder(name)("replace")
    print(" ", enc2.errors, enc2.encode("a☃b"), enc2.reset())
    dec2 = codecs.getincrementaldecoder(name)("replace")
    print(" ", dec2.errors, repr(dec2.decode(good[:4])))
t("incremental strict", lambda: codecs.getincrementalencoder("cp437")().encode("☃"))
t("incremental dec strict", lambda: codecs.getincrementaldecoder("cp1250")().decode(b"\x81"))

# 7. Stream reader / writer and file I/O.
import io

for name in ["cp437", "iso8859-2", "koi8-r"]:
    buf = io.BytesIO()
    w = codecs.getwriter(name)(buf)
    w.write("ab" + {"cp437": chr(0xE9), "iso8859-2": chr(0x141), "koi8-r": chr(0x43F)}[name] + chr(10))
    w.write("x")
    print(name, buf.getvalue())
    r = codecs.getreader(name)(io.BytesIO(buf.getvalue()))
    print(" ", r.read(), type(r).__name__)

import os
import tempfile

with tempfile.TemporaryDirectory() as d:
    p = os.path.join(d, "f.txt")
    for name in ["cp437", "cp1251", "iso8859-15", "koi8-r", "cp037"]:
        with open(p, "w", encoding=name, newline="") as f:
            f.write("abc é\n" if name in ("cp437", "iso8859-15") else "abc\n")
        with open(p, "rb") as f:
            print(name, f.read())
        with open(p, "r", encoding=name, newline="") as f:
            print(" ", repr(f.read()))
    with open(p, "wb") as f:
        f.write(b"ab\x81c")
    t("open cp1250 strict", lambda: open(p, encoding="cp1250").read())
    t("open cp1250 replace", lambda: open(p, encoding="cp1250", errors="replace").read())
    with codecs.open(p, "w", "cp437") as f:
        f.write("café")
    with open(p, "rb") as f:
        print(f.read())
    with codecs.open(p, "r", "cp437") as f:
        print(f.read())

# 8. encodings.<codec> submodules.
import encodings.cp437
import encodings.iso8859_2
import encodings.koi8_r
import encodings.mac_roman
import encodings.tis_620
import encodings.cp037

for m in (encodings.cp437, encodings.iso8859_2, encodings.koi8_r, encodings.mac_roman,
          encodings.tis_620, encodings.cp037):
    print(m.__name__, m.getregentry().name, len(m.decoding_table), type(m.decoding_table).__name__,
          m.Codec().encode("a")[0].hex(), m.Codec().decode(b"a")[0],
          digest(m.decoding_table))
    print(" ", m.IncrementalEncoder().encode("a"), m.IncrementalDecoder().decode(b"a"))
print(encodings.search_function("cp437").name, encodings.search_function("latin2").name)
print(encodings.normalize_encoding("ISO-8859-2"))

# 9. Decode-side handlers that do not apply, bad arguments, and text-dispatch spellings.
for h in ["xmlcharrefreplace", "namereplace", "surrogatepass", "sb_test"]:
    t("decode cp1250 %s" % h, lambda h=h: b"a\x81b".decode("cp1250", h))
    t("decode cp1250 hi %s" % h, lambda h=h: b"a\x80b".decode("cp1250", h))
t("decode cp424 surrogateescape low byte", lambda: b"\x70".decode("cp424", "surrogateescape"))
t("decode cp424 surrogateescape high byte", lambda: b"\x70\xff".decode("cp424", "replace"))
t("bytes.decode kw", lambda: b"\x82".decode(encoding="cp437", errors="strict"))
t("str.encode kw", lambda: "\u00e9".encode(encoding="cp437", errors="strict"))
t("str() kw", lambda: str(b"\x82", encoding="cp850"))
t("encode errors type", lambda: "a".encode("cp437", 1))
t("decode errors type", lambda: b"a".decode("cp437", 1))
t("encode non-ascii spelling", lambda: "\u00e9".encode("CP 437"))
t("encode dotted spelling", lambda: "\u00e9".encode("cp.437"))
t("surrogateescape encode mixed", lambda: "a\udc80\udc81b".encode("cp437", "surrogateescape"))
t("surrogateescape encode bad", lambda: "a\udc80\u2603b".encode("cp437", "surrogateescape"))
t("surrogateescape encode ebcdic", lambda: "a\udc80b".encode("cp037", "surrogateescape"))
t("replace encode run", lambda: "\u2603\u2603x".encode("cp1251", "replace"))
t("backslash encode ebcdic", lambda: "\u00e9\u2603".encode("cp500", "backslashreplace"))
t("xmlcharref encode koi8", lambda: "\u2603".encode("koi8-r", "xmlcharrefreplace"))
