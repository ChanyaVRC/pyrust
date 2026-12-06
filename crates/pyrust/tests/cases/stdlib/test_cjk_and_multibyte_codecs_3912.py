# CPython 3.12.3 parity fixture for issue #3912 (U34): the remaining CJK
# codecs (`iso2022_jp*`, `iso2022_kr`, `shift_jis_2004`, `shift_jisx0213`,
# `euc_jis_2004`, `euc_jisx0213`, `big5hkscs`, `johab`, `hz`), the native
# `_multibytecodec` / `_codecs_{cn,hk,iso2022,jp,kr,tw}` modules behind every
# CJK codec, and `encodings.charmap`, `encodings.iso8859_1` and
# `encodings.undefined`.
#
# Covered: module surfaces and `getcodec`, `getregentry()` of every generated
# `encodings` module, byte-exact one-shot / incremental / stream encoding and
# decoding (fed one character or byte at a time, with `getstate()` after every
# step), the strict / ignore / replace fast paths, registered and custom error
# handlers (spans, cached exception objects, handler-result validation), and
# CPython's own quirks (HZ `~` loss on buffer growth, `StreamWriter.reset()`
# without pending characters, decoder pending-buffer rules).

import codecs
import hashlib
import io

NEW = ["iso2022_jp", "iso2022_jp_1", "iso2022_jp_2", "iso2022_jp_2004",
       "iso2022_jp_3", "iso2022_jp_ext", "iso2022_kr", "shift_jis_2004",
       "shift_jisx0213", "euc_jis_2004", "euc_jisx0213", "big5hkscs", "johab", "hz"]
LEGACY = ["shift_jis", "cp932", "euc_jp", "gbk", "gb2312", "gb18030", "big5",
          "cp950", "euc_kr", "cp949"]
ALL = NEW + LEGACY
STATEFUL = [n for n in NEW if n.startswith("iso2022") or n == "hz"]


def digest(data):
    if isinstance(data, str):
        data = data.encode("utf-16-le", "surrogatepass")
    return hashlib.sha256(data).hexdigest()[:16]


def t(label, fn):
    try:
        print(label, "->", repr(fn()))
    except BaseException as e:
        extra = ""
        if isinstance(e, (UnicodeDecodeError, UnicodeEncodeError)):
            extra = " [%s %d %d %s %r]" % (e.encoding, e.start, e.end, e.reason, e.object)
        print(label, "!!", type(e).__name__, e, extra)


# 1. Native modules and `getcodec`.
import _multibytecodec
import _codecs_cn, _codecs_hk, _codecs_iso2022, _codecs_jp, _codecs_kr, _codecs_tw

print("mbc names", sorted(n for n in vars(_multibytecodec) if not n.startswith("__")))
for cls in (_multibytecodec.MultibyteIncrementalEncoder,
            _multibytecodec.MultibyteIncrementalDecoder,
            _multibytecodec.MultibyteStreamReader,
            _multibytecodec.MultibyteStreamWriter):
    print("mbc class", cls.__module__, cls.__name__, cls.__qualname__)
t("create_codec", lambda: _multibytecodec.__create_codec(None))

MODULE_CODECS = {
    _codecs_cn: ["gb2312", "gbk", "gb18030", "hz"],
    _codecs_hk: ["big5hkscs"],
    _codecs_iso2022: ["iso2022_kr", "iso2022_jp", "iso2022_jp_1", "iso2022_jp_2",
                      "iso2022_jp_2004", "iso2022_jp_3", "iso2022_jp_ext"],
    _codecs_jp: ["shift_jis", "cp932", "euc_jp", "shift_jis_2004", "euc_jis_2004",
                 "euc_jisx0213", "shift_jisx0213"],
    _codecs_kr: ["euc_kr", "cp949", "johab"],
    _codecs_tw: ["big5", "cp950"],
}
for mod, names in MODULE_CODECS.items():
    print("module", mod.__name__, sorted(n for n in vars(mod) if not n.startswith("_")))
    for name in names:
        c = mod.getcodec(name)
        print(" getcodec", name, type(c).__module__, type(c).__name__,
              c.encode("abc"), c.decode(b"xyz"), c is mod.getcodec(name))
    t(" unknown", lambda: mod.getcodec("utf-8"))
    t(" other module", lambda: mod.getcodec("hz" if mod is not _codecs_cn else "big5"))
    t(" uppercase", lambda: mod.getcodec(names[0].upper()))
    t(" bytes name", lambda: mod.getcodec(names[0].encode()))
    t(" no args", lambda: mod.getcodec())
codec = _codecs_iso2022.getcodec("iso2022_jp")
t("MultibyteCodec()", lambda: type(codec)())
t("codec attr", lambda: setattr(codec, "x", 1))
t("encode kw", lambda: codec.encode(input="あ", errors="strict"))
t("decode kw", lambda: codec.decode(input=b"\x1b$B$\"\x1b(B", errors=None))
t("encode errors int", lambda: codec.encode("a", 1))
t("encode errors nul", lambda: codec.encode("a", "str\0ict"))
t("encode missing", lambda: codec.encode())
t("encode too many", lambda: codec.encode("a", "strict", 3))
t("encode bad kw", lambda: codec.encode("a", foo=1))
t("encode non-str", lambda: codec.encode(12345))
t("encode bytes", lambda: codec.encode(b"ab"))
t("decode str", lambda: codec.decode("abc"))
t("decode bytearray", lambda: codec.decode(bytearray(b"\x1b$B$\"\x1b(B")))
t("decode memoryview", lambda: codec.decode(memoryview(b"ab")))
t("decode empty", lambda: codec.decode(b""))
t("encode empty", lambda: codec.encode(""))

# 2. `encodings.<name>` modules and `getregentry()`.
import importlib

for name in ALL + ["charmap", "iso8859_1", "undefined"]:
    mod = importlib.import_module("encodings." + name)
    ci = mod.getregentry()
    parts = []
    for attr in ("incrementalencoder", "incrementaldecoder", "streamreader", "streamwriter"):
        cls = getattr(ci, attr)
        parts.append("%s.%s" % (cls.__module__, cls.__qualname__))
        parts.append([c.__name__ for c in cls.__mro__])
    print("regentry", name, ci.name, ci._is_text_encoding, parts)
    print("  mro codec", [c.__name__ for c in mod.Codec.__mro__])
    if name in ALL:
        print("  methods", type(ci.encode).__name__, type(ci.decode).__name__)
        print("  globals", type(mod.codec).__name__, mod.mbc.__name__,
              mod.codecs.__name__, mod.IncrementalEncoder.codec is mod.codec,
              mod.StreamWriter.codec is mod.codec)
        lk = codecs.lookup(name)
        print("  lookup", lk.name, lk.incrementalencoder is mod.IncrementalEncoder,
              lk.streamreader is mod.StreamReader, lk is codecs.lookup(name),
              mod.getregentry() is mod.getregentry())

# 3. The required checks and round trips.
print("iso2022_jp あ", "あ".encode("iso2022_jp"), "あ".encode("iso2022_jp") == b'\x1b$B$"\x1b(B')
SAMPLES = {
    "ascii": "Hello, World! ~\\{}",
    "kana": "あいうアイウんン",
    "jisx0208": "日本語漢字仮名　―§",
    "jisx0212": "丂丄丅丌丒丟丠両˘Á",
    "jisx0213": "俠剝屛鷗か゚æ̀ㇷ゚\U00020b9f\U0002a6b2",
    "ksx1001": "한국어ㄱㅏ힣가∶·",
    "gb2312": "中文简体字、。",
    "big5": "繁體中文字",
    "hkscs": "Ê̄Ê̌ê̄ê̌Êê\U00020000\U0002a6b2丶",
    "halfwidth": "ｱｲｳ｡ﾟ",
}
for name in ALL:
    row = []
    for key, text in SAMPLES.items():
        try:
            data = text.encode(name)
        except UnicodeEncodeError as e:
            row.append("%s:E%d" % (key, e.start))
            continue
        back = data.decode(name)
        row.append("%s:%s:%s" % (key, digest(data), back == text))
    print("roundtrip", name, " ".join(row))

# 4. Byte-exact one-shot encoding / decoding for each codec.
VECTORS = [
    ("iso2022_jp", b'\x1b$B$"$$\x1b(Babc\x1b(J\\~\x1b(B'),
    ("iso2022_jp_1", b"\x1b$(D+!+\"\x1b(B"),
    ("iso2022_jp_2", b"\x1b$A:*\x1b$(C0!\x1b.A\x1bNA\x1b.F\x1bNa\x1b(B"),
    ("iso2022_jp_2004", b"\x1b$(Q.!/~\x1b$(P!!\x1b(B"),
    ("iso2022_jp_3", b"\x1b$(O$w\x1b$(P!#\x1b(B"),
    ("iso2022_jp_ext", b"\x1b(I12\x1b(B\x0e12\x0f"),
    ("iso2022_kr", b"\x1b$)C\x0e0!0\"\x0fabc"),
    ("shift_jis_2004", b"\x82\xf5\x83\x97\x88\x9f\xfc\xee\xf0\x40"),
    ("shift_jisx0213", b"\x82\xf5\x83\x97\x88\x9f\xfc\xee"),
    ("euc_jis_2004", b"\xa4\xf7\xab\xc4\x8f\xa1\xa1\x8f\xfe\xf6\x8e\xb1"),
    ("euc_jisx0213", b"\xa4\xf7\xab\xc4\x8f\xa1\xa1\x8e\xb1"),
    ("big5hkscs", b"\x88\x62\x88\x64\x88\xa3\x88\xa5\x87\x40\xfe\xfe\xa4\x40"),
    ("johab", b"\x88\x61\xd3\xb7\x84\x41\xd9\x31\xe0\x31\xf9\xfe"),
    ("hz", b"ab~{<:Ky2;~}~~c~\nd~{GW~}"),
]
for name, data in VECTORS:
    t("decode %s" % name, lambda: data.decode(name))
    t("redecode %s" % name, lambda: data.decode(name).encode(name))
ENCODE = [
    ("iso2022_jp", "aあｱ¥"), ("iso2022_jp_1", "丂日"),
    ("iso2022_jp_2", "éα中한あ"), ("iso2022_jp_2004", "俠か゚\U00020b9f"),
    ("iso2022_jp_3", "俠か゚日"), ("iso2022_jp_ext", "ｱあ¥"),
    ("iso2022_kr", "a한글b\n한"), ("shift_jis_2004", "か゚か\U00020b9fæ̀"),
    ("shift_jisx0213", "か゚俠"), ("euc_jis_2004", "か゚か丂ｱ"),
    ("euc_jisx0213", "か゚俠"), ("big5hkscs", "Ê̄Êê̌\U00020000"),
    ("johab", "한글ㄱ一"), ("hz", "ab~中文c中~"),
]
for name, text in ENCODE:
    t("encode %s" % name, lambda: text.encode(name))

# 5. A sample of the two-byte space, decoded strictly (digest of outcomes).
for name in NEW:
    prefixes = {"iso2022_jp": b"\x1b$B", "iso2022_jp_1": b"\x1b$(D", "iso2022_jp_2": b"\x1b$(C",
                "iso2022_jp_2004": b"\x1b$(Q", "iso2022_jp_3": b"\x1b$(P", "iso2022_jp_ext": b"\x1b$B",
                "iso2022_kr": b"\x1b$)C\x0e", "hz": b"~{"}
    pre = prefixes.get(name, b"")
    out = []
    for a in range(0x20, 0x100, 5):
        for b in range(0x20, 0x100, 3):
            try:
                out.append(repr((pre + bytes([a, b])).decode(name)))
            except UnicodeDecodeError as e:
                out.append("E%d-%d" % (e.start, e.end))
    print("space", name, len(out), digest("\n".join(out)))
for name in NEW:
    out = []
    for cp in list(range(0x80, 0x3400, 7)) + list(range(0x4e00, 0xa000, 41)) + \
            list(range(0xac00, 0xd7a4, 97)) + list(range(0xf900, 0x10000, 13)) + \
            list(range(0x20000, 0x2a6e0, 211)):
        try:
            out.append(repr(chr(cp).encode(name)))
        except UnicodeEncodeError as e:
            out.append("E")
    print("encspace", name, len(out), digest("\n".join(out)))

# 6. Incremental encoders / decoders, one character or byte at a time.
INC_TEXT = {
    "iso2022": "aあか゚ｱ¥b丂日\nあ",
    "kr": "a한글b\n한ㄱ",
    "jp": "aか゚かæ̀æ俠\U00020b9fｱ",
    "hk": "aÊ̄ÊÊ̌êb\U00020000",
    "other": "a한中~b中",
}


def inc_text(name):
    if name == "iso2022_kr" or name in ("johab", "euc_kr", "cp949"):
        return INC_TEXT["kr"]
    if name.startswith("iso2022"):
        return INC_TEXT["iso2022"]
    if name in ("shift_jis_2004", "shift_jisx0213", "euc_jis_2004", "euc_jisx0213"):
        return INC_TEXT["jp"]
    if name == "big5hkscs":
        return INC_TEXT["hk"]
    return INC_TEXT["other"]


for name in ALL:
    text = inc_text(name)
    enc = codecs.getincrementalencoder(name)("replace")
    steps = []
    for ch in text:
        steps.append((enc.encode(ch), enc.getstate()))
    steps.append((enc.encode("", final=True), enc.getstate()))
    data = b"".join(s[0] for s in steps)
    print("ienc", name, steps)
    dec = codecs.getincrementaldecoder(name)("replace")
    dsteps = []
    for i in range(len(data)):
        dsteps.append((dec.decode(data[i:i + 1]), dec.getstate()))
    dsteps.append((dec.decode(b"", True), dec.getstate()))
    print("idec", name, dsteps)
    print("  one-shot", data == text.encode(name, "replace"),
          "".join(s[0] for s in dsteps) == data.decode(name, "replace"))

# getstate / setstate / reset.
E = codecs.getincrementalencoder("euc_jis_2004")
e = E()
print("pending", e.encode("か"), e.getstate())
st = e.getstate()
e2 = E()
e2.setstate(st)
print("setstate", e2.encode("゚"), e2.encode("", True))
e.reset()
print("reset", e.getstate(), e.encode("x", True))
t("setstate negative", lambda: e.setstate(-1))
t("setstate huge", lambda: e.setstate(1 << 200))
t("setstate str", lambda: e.setstate("x"))
t("setstate too large", lambda: e.setstate(9))
t("setstate bad utf8", lambda: e.setstate(0x80FF02))
t("setstate pending", lambda: (e.setstate(0x81E3 << 8 | 0x02), e.getstate(), e.encode("", True)))
t("getstate args", lambda: e.getstate(1))
J = codecs.getincrementalencoder("iso2022_jp")
j = J()
print("iso state", j.getstate(), j.encode("あ"), j.getstate())
j.reset()
print("iso reset", j.getstate(), j.encode("a", True))
D = codecs.getincrementaldecoder("iso2022_jp")
d = D()
print("iso dstate", d.getstate(), d.decode(b"\x1b$"), d.getstate(), d.decode(b"B$\""), d.getstate())
d.setstate((b"\x1b(", 0))
print("dsetstate", d.decode(b"B"), d.getstate())
t("dsetstate list", lambda: d.setstate([b"", 0]))
t("dsetstate 3", lambda: d.setstate((b"", 0, 0)))
t("dsetstate str", lambda: d.setstate(("", 0)))
t("dsetstate big", lambda: d.setstate((b"123456789", 0)))
t("dsetstate neg", lambda: d.setstate((b"", -1)))
t("dsetstate huge", lambda: d.setstate((b"", 1 << 64)))
d.reset()
print("dreset", d.getstate())
S = codecs.getincrementaldecoder("shift_jis_2004")
s = S()
print("pending dec", s.decode(b"\x82"), s.getstate(), s.decode(b"\xf5"), s.getstate())
t("final incomplete", lambda: s.decode(b"\x82", final=True))
print("after final error", s.getstate())
s2 = S("ignore")
print("final ignore", s2.decode(b"a\x82", True), s2.getstate())
t("pending overflow", lambda: codecs.getincrementaldecoder("iso2022_jp")().decode(b"\x1b$(\x1b"))
t("decode str", lambda: S().decode("x"))
t("final kw", lambda: S().decode(input=b"\x82\xa0", final=1))

# 7. Error handlers.
def probe(exc):
    print("    handler", type(exc).__name__, exc.start, exc.end, exc.reason, repr(exc.object))
    return ("<%d>" % exc.start, exc.end)


seen = []


def keep(exc):
    seen.append(exc)
    return ("", exc.end)


codecs.register_error("u34.probe", probe)
codecs.register_error("u34.keep", keep)
codecs.register_error("u34.bad", lambda exc: ("x",))
codecs.register_error("u34.badtype", lambda exc: (1, exc.end))
codecs.register_error("u34.bytes", lambda exc: (b"[B]", exc.end))
codecs.register_error("u34.neg", lambda exc: ("!", -1))
codecs.register_error("u34.oob", lambda exc: ("!", 10 ** 30))
codecs.register_error("u34.far", lambda exc: ("!", 1000))
codecs.register_error("u34.unenc", lambda exc: ("€", exc.end))
codecs.register_error("u34.back", lambda exc: ("?", 0) if exc.start > 0 and not seen.append(1) and len(seen) < 3 else ("", exc.end))

for name in ["iso2022_jp", "hz", "big5hkscs", "johab", "euc_jis_2004", "shift_jis"]:
    text = "a€あ\U0001f600b"
    for errors in ("strict", "ignore", "replace", "backslashreplace", "xmlcharrefreplace",
                   "namereplace", "u34.probe", "u34.bytes", "u34.bad", "u34.badtype",
                   "u34.neg", "u34.oob", "u34.far", "u34.unenc", "surrogateescape", "nope"):
        t("enc %s %s" % (name, errors), lambda: text.encode(name, errors))
    data = {"iso2022_jp": b"a\x1b$B\xff\x7f$\"\x1b(B\x80\x1b$Bz",
            "hz": b"a~{\x80~}~x~",
            "big5hkscs": b"a\x80\x88\x40\xff\xfe\x88",
            "johab": b"a\x84\x40\xd8\x31\xff\x88",
            "euc_jis_2004": b"a\x8f\xfe\xfe\xa1\x8e\xff\xa4",
            "shift_jis": b"a\x81\x7f\xa0\x82"}[name]
    for errors in ("strict", "ignore", "replace", "backslashreplace", "surrogateescape",
                   "u34.probe", "u34.bad", "u34.badtype", "u34.far", "nope"):
        t("dec %s %s" % (name, errors), lambda: data.decode(name, errors))
# A negative position counts from the end (an error in the last byte would
# loop forever in CPython too, so the inputs end with valid bytes).
t("dec neg euc_kr", lambda: b"\xffab".decode("euc_kr", "u34.neg"))
t("dec neg iso2022_jp", lambda: b"\xff\x1b$B$\"\x1b(Bxy".decode("iso2022_jp", "u34.neg"))
t("dec oob", lambda: b"\xffab".decode("big5hkscs", "u34.oob"))
seen.clear()
"a€b€".encode("iso2022_jp", "u34.keep")
print("cached exc", len(seen), seen[0] is seen[1], seen[1].start, seen[1].end)
seen.clear()
b"a\xffb\xff".decode("euc_kr", "u34.keep")
print("cached dexc", len(seen), seen[0] is seen[1], seen[1].start)
seen.clear()
t("rewind", lambda: "ab€cd".encode("hz", "u34.back"))

# Incremental objects with error handlers.
enc = codecs.getincrementalencoder("iso2022_kr")("u34.probe")
print("inc err", enc.errors, enc.encode("a€한"), enc.encode("€", True))
enc.errors = "ignore"
print("errors set", enc.errors, enc.encode("€x", True))
t("errors int", lambda: setattr(enc, "errors", 1))
t("errors None ctor", lambda: codecs.getincrementalencoder("hz")(None))
t("errors kw ctor", lambda: codecs.getincrementalencoder("hz")(errors="replace").errors)
t("errors bad kw", lambda: codecs.getincrementaldecoder("hz")(foo=1))
t("errors two args", lambda: codecs.getincrementaldecoder("hz")("strict", 1))
dec = codecs.getincrementaldecoder("hz")("u34.probe")
print("inc derr", dec.decode(b"a~x~{"), dec.decode(b"\x80\x80"), dec.decode(b"~", True))

# Classes without a usable `codec`.
t("bare encoder", lambda: _multibytecodec.MultibyteIncrementalEncoder())
t("bare reader", lambda: _multibytecodec.MultibyteStreamReader(io.BytesIO()))


class BadCodec(_multibytecodec.MultibyteIncrementalDecoder):
    codec = 1


t("bad codec", lambda: BadCodec())


class MyEnc(_multibytecodec.MultibyteIncrementalEncoder):
    codec = _codecs_kr.getcodec("johab")


m = MyEnc()
print("subclass", m.encode("한", True), m.errors, isinstance(m, _multibytecodec.MultibyteIncrementalEncoder))

# 8. Stream readers and writers.
for name in ["iso2022_jp", "iso2022_kr", "hz", "euc_jis_2004", "big5hkscs", "johab", "shift_jis"]:
    text = inc_text(name) + "\nline2 " + inc_text(name) + "\n"
    data = text.encode(name, "replace")
    r = codecs.getreader(name)(io.BytesIO(data))
    print("reader", name, r.read(1), r.read(3), r.readline(), r.readlines())
    r = codecs.getreader(name)(io.BytesIO(data))
    print("reader lines", name, list(r))
    buf = io.BytesIO()
    w = codecs.getwriter(name)(buf, "replace")
    for ch in text:
        w.write(ch)
    w.writelines(["あ", "x"])
    w.reset()
    print("writer", name, buf.getvalue(), w.errors)
    w2 = codecs.getwriter(name)(io.BytesIO())
    print("  stream attr", w2.stream is not None, type(w2.stream).__name__)
    t("  stream set", lambda: setattr(w2, "stream", None))
w = codecs.getwriter("iso2022_jp")(io.BytesIO())
w.write("あ")
w.reset()
print("reset without pending", w.stream.getvalue())
w = codecs.getwriter("euc_jis_2004")(io.BytesIO())
w.write("か")
print("pending write", w.stream.getvalue())
w.reset()
print("reset with pending", w.stream.getvalue())
t("writelines int", lambda: w.writelines(5))
t("writelines dict", lambda: w.writelines({"a": 1}))
t("writelines str", lambda: (w.writelines("ab"), w.stream.getvalue())[1])
t("write kw", lambda: w.write(strobj="x"))
r = codecs.getreader("shift_jis")(io.BytesIO(b"\x82\xa0\x82"))
t("read size str", lambda: r.read("1"))
t("read kw", lambda: r.read(size=1))
t("read trailing", lambda: r.read())
r = codecs.getreader("shift_jis")(io.BytesIO(b"\x82\xa0\x82"), "replace")
print("read trailing replace", r.read(), r.errors)


class StrStream:
    def read(self, size=-1):
        return "text"


# Arity errors of `obj.m(...)` name the defining type, or
# `type(obj).__qualname__` when the class defines `__getattr__` (the codecs
# stream classes); the writer methods use Argument Clinic's
# `defining_class` parser.
hz_codec = _codecs_cn.getcodec("hz")


class ArgEnc(_multibytecodec.MultibyteIncrementalEncoder):
    codec = hz_codec


class ArgDec(_multibytecodec.MultibyteIncrementalDecoder):
    codec = hz_codec


class ArgReader(_multibytecodec.MultibyteStreamReader):
    codec = hz_codec


class ArgWriter(_multibytecodec.MultibyteStreamWriter):
    codec = hz_codec


ARG_OBJS = [ArgEnc(), ArgDec(), ArgReader(io.BytesIO(b"ab")), ArgWriter(io.BytesIO()),
            codecs.getincrementalencoder("hz")(), codecs.getreader("hz")(io.BytesIO(b"x")),
            codecs.getwriter("hz")(io.BytesIO())]
ARG_CALLS = [
    ("getstate", "getstate(1)", lambda o: o.getstate(1)),
    ("getstate", "getstate(x=1)", lambda o: o.getstate(x=1)),
    ("setstate", "setstate()", lambda o: o.setstate()),
    ("setstate", "setstate(1, 2)", lambda o: o.setstate(1, 2)),
    ("setstate", "setstate(state=0)", lambda o: o.setstate(state=0)),
    ("reset", "reset(1)", lambda o: o.reset(1)),
    ("reset", "reset(x=1)", lambda o: o.reset(x=1)),
    ("read", "read(sizeobj=1)", lambda o: o.read(sizeobj=1)),
    ("read", "read(1, 2)", lambda o: o.read(1, 2)),
    ("read", "readline(sizeobj=1)", lambda o: o.readline(sizeobj=1)),
    ("read", "readlines(sizehintobj=1)", lambda o: o.readlines(sizehintobj=1)),
    ("write", "write()", lambda o: o.write()),
    ("write", "write('a', 'b')", lambda o: o.write("a", "b")),
    ("write", "write(strobj='x')", lambda o: o.write(strobj="x")),
    ("write", "write(a=1, b=2)", lambda o: o.write(a=1, b=2)),
    ("write", "write('a', x=1)", lambda o: o.write("a", x=1)),
    ("write", "writelines(lines=[])", lambda o: o.writelines(lines=[])),
    ("write", "writelines([], [])", lambda o: o.writelines([], [])),
]
for obj in ARG_OBJS:
    for needs, label, call in ARG_CALLS:
        if needs == "read" and not isinstance(obj, _multibytecodec.MultibyteStreamReader):
            continue
        if needs == "write" and not isinstance(obj, _multibytecodec.MultibyteStreamWriter):
            continue
        if not hasattr(obj, needs):
            continue
        t("args %s.%s" % (type(obj).__qualname__, label), lambda: call(obj))

t("non-bytes stream", lambda: codecs.getreader("hz")(StrStream()).read())
t("reader no stream", lambda: codecs.getreader("hz")())
t("reader errors None", lambda: codecs.getreader("hz")(io.BytesIO(), None))

# 9. HZ quirk: CPython loses a `~` when its output buffer fills up exactly
#    between the two bytes of the `~~` escape.
for n in (12, 13, 14, 29):
    t("hz tilde %d" % n, lambda: ("中~" * n).encode("hz"))
t("hz tilde inc", lambda: codecs.getincrementalencoder("hz")().encode("中~" * 13, True))

# 10. `encodings.charmap`, `encodings.iso8859_1`, `encodings.undefined`.
import encodings.charmap as cm
import encodings.iso8859_1 as l1
import encodings.undefined as und

print("charmap codec", cm.Codec.encode is codecs.charmap_encode, cm.Codec.decode is codecs.charmap_decode)
t("charmap lookup", lambda: codecs.lookup("charmap").name)
t("charmap encode", lambda: codecs.encode("abc\xff", "charmap"))
t("charmap decode", lambda: codecs.decode(b"abc\xff", "charmap"))
t("charmap bad", lambda: "Ā".encode("charmap"))
ie = cm.IncrementalEncoder("strict", {ord("a"): b"A!"})
print("charmap inc", ie.errors, ie.mapping, ie.encode("aa"))
idec = cm.IncrementalDecoder(mapping="xyz")
print("charmap idec", idec.mapping, idec.decode(b"\x00\x02\x01"))
t("charmap idec bad", lambda: idec.decode(b"\x05"))
sw = cm.StreamWriter(io.BytesIO(), "replace", {ord("a"): ord("b"), ord("?"): ord("!")})
sw.write("aaĀ")
print("charmap sw", sw.stream.getvalue(), sw.mapping, sw.errors)
t("charmap sw unmapped", lambda: cm.StreamWriter(io.BytesIO(), "replace", {}).write("a"))
sr = cm.StreamReader(io.BytesIO(b"\x00\x01"), mapping="pq")
print("charmap sr", sr.read(), sr.mapping)
t("charmap init args", lambda: cm.IncrementalEncoder(1, 2, 3))
print("latin tables", len(l1.decoding_table), l1.decoding_table[:3],
      codecs.charmap_encode("\xe9", "strict", l1.encoding_table))
t("charmap replace unmapped", lambda: codecs.charmap_encode("xa", "replace", {ord("a"): None}))
t("charmap xmlcharref unmapped", lambda: codecs.charmap_encode("x", "xmlcharrefreplace", {}))
t("latin encode", lambda: l1.Codec().encode("\xe9a"))
t("latin encode bad", lambda: l1.Codec().encode("Ā"))
t("latin decode", lambda: l1.Codec().decode(b"\xe9a"))
t("latin inc", lambda: (l1.IncrementalEncoder().encode("\xff"), l1.IncrementalDecoder().decode(b"\xff")))
t("latin stream", lambda: l1.StreamReader(io.BytesIO(b"\xe9")).read())
t("latin missing", lambda: l1.Codec().encode())
print("latin lookup", codecs.lookup("iso8859_1").name, l1.getregentry().name)
t("undefined encode", lambda: "x".encode("undefined"))
t("undefined decode", lambda: b"x".decode("undefined"))
t("undefined inc", lambda: und.IncrementalEncoder().encode("x"))
t("undefined idec", lambda: und.IncrementalDecoder().decode(b"x"))
t("undefined missing", lambda: und.Codec().encode())
t("undefined stream", lambda: und.StreamWriter(io.BytesIO()).write("x"))
print("undefined lookup", codecs.lookup("undefined").name)
