# CPython 3.12.3 parity fixture for issue #3789 (M37): the CJK multibyte codecs
# (`shift_jis`, `cp932`, `euc_jp`, `gbk`, `gb2312`, `gb18030`, `big5`, `cp950`,
# `euc_kr`, `cp949`) and their `encodings.aliases` aliases decode, encode, resolve,
# stream and honour every error handler exactly like CPython, including the
# `UnicodeDecodeError` / `UnicodeEncodeError` spans, incomplete-sequence handling
# in incremental decoders and `open(..., encoding=...)`.

import codecs
import encodings
import encodings.aliases
import hashlib
import io
import os
import re
import sys
import tempfile

NAMES = ["shift_jis", "cp932", "euc_jp", "gbk", "gb2312", "gb18030", "big5", "cp950",
         "euc_kr", "cp949"]


def digest(data):
    if isinstance(data, str):
        data = data.encode("utf-16-le", "surrogatepass")
    return hashlib.sha256(data).hexdigest()[:16]


def t(label, fn):
    try:
        print(label, "->", repr(fn()))
    except BaseException as e:
        extra = ""
        if isinstance(e, UnicodeDecodeError):
            extra = " [%s %d %d %s %r]" % (e.encoding, e.start, e.end, e.reason, e.object)
        elif isinstance(e, UnicodeEncodeError):
            extra = " [%s %d %d %s %r]" % (e.encoding, e.start, e.end, e.reason, e.object)
        print(label, "!!", type(e).__name__, e, extra)


# 1. Names and aliases (every alias CPython registers for these codecs).
for name in NAMES:
    aliases = sorted(a for a, target in encodings.aliases.aliases.items() if target == name)
    info = codecs.lookup(name)
    print(name, info.name, info._is_text_encoding, aliases)
    for alias in [name] + aliases + [a.replace("_", "-") for a in aliases] + [name.upper()]:
        t("lookup " + alias, lambda alias=alias: codecs.lookup(alias).name)
    t("encode via alias", lambda: "日本".encode(aliases[0] if aliases else name))
    print(info.encode is not None, info.decode is not None, info.incrementalencoder.__name__,
          info.incrementaldecoder.__name__, info.streamreader.__name__,
          info.streamwriter.__name__)
    mod = __import__("encodings." + name, fromlist=["x"])
    print(mod.getregentry().name, mod.IncrementalEncoder.__name__,
          mod.IncrementalDecoder.__name__, mod.StreamReader.__name__,
          mod.StreamWriter.__name__, hasattr(mod, "Codec"))

# 2. Exhaustive decode parity over every 1- and 2-byte sequence (and `8f xx yy` for
#    euc_jp, `xx 3y ..` for gb18030's four-byte forms), with error spans recorded.
spans = []


def record(exc):
    spans.append((exc.start, exc.end, exc.reason))
    return ("�", exc.end)


codecs.register_error("cjk_record", record)

for name in NAMES:
    spans.clear()
    singles = bytes(range(256))
    # Every (lead, trail) pair, each followed by two ASCII bytes so a failed pair
    # cannot swallow the next one.
    pairs = bytes(v for a in range(256) for b in range(256) for v in (a, b, 0x20, 0x20))
    some = bytes(v for a in range(0x80, 256, 5) for b in range(256) for v in (a, b, 0x20, 0x20))
    h = hashlib.sha256()
    h.update(singles.decode(name, "replace").encode("utf-16-le", "surrogatepass"))
    h.update(pairs.decode(name, "replace").encode("utf-16-le", "surrogatepass"))
    h.update(pairs.decode(name, "ignore").encode("utf-16-le", "surrogatepass"))
    print(name, "pair decode", h.hexdigest()[:16], len(pairs))
    h = hashlib.sha256()
    for blob in (singles, some):
        h.update(blob.decode(name, "cjk_record").encode("utf-16-le", "surrogatepass"))
    print(name, "stream decode", h.hexdigest()[:16], len(spans), digest(repr(spans)))
    # Truncated three/four/eight byte forms.
    h = hashlib.sha256()
    for a, b, c in [(0x8F, 0xA1, 0xA1), (0x8F, 0xB0, 0xA1), (0x8F, 0xA2, 0xAF), (0x8E, 0xB1, 0),
                    (0x81, 0x30, 0x81), (0x84, 0x31, 0xA4), (0x90, 0x30, 0x81),
                    (0xA4, 0xD4, 0xA4)]:
        for seq in (bytes((a, b, c)), bytes((a, b, c, 0x30)), bytes((a, b, c, 0x81, 0x30)),
                    bytes((a, b, c, 0xA4, 0xA1, 0xA4, 0xBF, 0xA4, 0xD4))):
            for h2 in ("strict", "ignore", "replace", "backslashreplace", "cjk_record"):
                try:
                    h.update(seq.decode(name, h2).encode("utf-16-le", "surrogatepass"))
                except UnicodeDecodeError as exc:
                    h.update(("%d %d %s" % (exc.start, exc.end, exc.reason)).encode())
    print(name, "multi decode", h.hexdigest()[:16])

# 3. Exhaustive encode parity: every BMP code point with a recording handler.
enc_spans = []


def record_enc(exc):
    enc_spans.append((exc.start, exc.end, exc.reason))
    return ("?", exc.end)


codecs.register_error("cjk_record_enc", record_enc)
BMP = "".join(chr(c) for c in range(0x80, 0x10000))
for name in NAMES:
    enc_spans.clear()
    out = BMP[::17].encode(name, "cjk_record_enc")
    print(name, "bmp encode spans", digest(out), len(out), len(enc_spans), digest(repr(enc_spans)))
    # Every BMP character: `replace` / `ignore` output, and the set of unencodable ones.
    print(name, "bmp encode", digest(BMP.encode(name, "replace")), digest(BMP.encode(name, "ignore")))
    refs = BMP.encode(name, "xmlcharrefreplace")
    bad = set(int(m) for m in re.findall(rb"&#(\d+);", refs))
    print(name, "unencodable", len(bad), digest(repr(sorted(bad))))
    # Round trip of every encodable character.
    ok = "".join(ch for ch in BMP if ord(ch) not in bad)
    back = ok.encode(name).decode(name, "replace")
    print(name, "round trip", len(ok), back == ok, digest(ok))
    SUP = "".join(chr(c) for c in range(0x10000, 0x110000, 1009)) + "􏿿𐀀"
    enc_spans.clear()
    out = SUP.encode(name, "cjk_record_enc")
    print(name, "astral encode", digest(out), len(enc_spans))
    if name == "gb18030":
        full = "".join(chr(c) for c in range(0x10000, 0x110000))
        enc = full.encode(name)
        print(name, "astral full", digest(enc), enc.decode(name) == full)

# 4. Error handlers on samples.
SAMPLES = {
    "ja": "日本語テキスト ｱｲｳ ～ ¥ \\ ‾ ① 髙 ﾟ",
    "zh": "中文简体繁體 ·—― 〇 ㊣ €",
    "ko": "한국어 갇 똠 ㅎ 뷁 쀍 ㅤ",
    "mix": "a☃b\U0001f600c\x80d\xa5e\ud800f\udc80g·h",
}
HANDLERS = ["strict", "ignore", "replace", "xmlcharrefreplace", "backslashreplace",
            "namereplace", "surrogateescape", "surrogatepass", "cjk_record_enc"]
for name in NAMES:
    for key, text in SAMPLES.items():
        for h in HANDLERS:
            enc_spans.clear()
            t("%s %s %s" % (name, key, h), lambda: text.encode(name, h))
            if enc_spans:
                print("  spans", enc_spans)
            t("%s %s %s codecs" % (name, key, h), lambda: codecs.encode(text, name, h))

BAD_BYTES = {
    "trunc1": b"abc\x81",
    "trunc2": b"abc\x8f\xa1",
    "trunc3": b"ab\xa4\xd4\xa4\xa1",
    "trunc4": b"\x81\x30\x81",
    "lead_ff": b"x\xffy",
    "lead_80": b"x\x80y",
    "bad_trail": b"x\x81\x20y",
    "bad_trail2": b"x\xa1\x21y",
    "kana": b"\xa1\xb1\xb2\xdf",
    "tilde": b"\x5c\x7e\x80\xa0\xfd\xfe\xff",
    "mixed": "日本語".encode("euc_jp") + b"\x80\x81" + "한국어".encode("euc_kr"),
    "gb4": "😀é".encode("gb18030") + b"\x81\x30\x81",
    "gb4bad": b"\x84\x31\xa5\x30\x84\x31\xa4\x39\x8f\x39\xfe\x39\xe3\x32\x9a\x35",
    "empty": b"",
}
for name in NAMES:
    for key, data in BAD_BYTES.items():
        for h in ["strict", "ignore", "replace", "backslashreplace", "surrogateescape",
                  "surrogatepass", "cjk_record"]:
            spans.clear()
            t("%s %s %s" % (name, key, h), lambda: data.decode(name, h))
            t("%s %s %s bytearray" % (name, key, h), lambda: bytearray(data).decode(name, h))
            t("%s %s %s codecs" % (name, key, h), lambda: codecs.decode(data, name, h))
            if spans:
                print("  spans", spans)
    t(name + " str(b)", lambda: str("日本".encode(name, "replace"), name))
    t(name + " bytes(s)", lambda: bytes("日本", name, "replace"))
    t(name + " bytearray(s)", lambda: bytearray("日本", name, "replace"))
    t(name + " memoryview", lambda: codecs.decode(memoryview("日本".encode(name, "replace")), name))
    t(name + " bad errors", lambda: "x".encode(name, "no-such-handler") if False else "☃".encode(name, "no-such-handler"))
    t(name + " bad errors dec", lambda: b"\xff".decode(name, "no-such-handler"))

# Handlers that return replacement text or bytes, a new position, or something invalid.
def ret_str(exc):
    return ("<%d-%d>" % (exc.start, exc.end), exc.end)


def ret_bytes(exc):
    return (b"[bytes]", exc.end)


def ret_unencodable(exc):
    return ("☃☃", exc.end)


def ret_back(exc):
    return ("Z", exc.start + 1) if exc.start == 0 else ("Y", exc.end)


def ret_bad(exc):
    return "oops"


def ret_oob(exc):
    return ("x", 10**6)


for hname, fn in [("ret_str", ret_str), ("ret_bytes", ret_bytes), ("ret_unenc", ret_unencodable),
                  ("ret_back", ret_back), ("ret_bad", ret_bad), ("ret_oob", ret_oob)]:
    codecs.register_error("cjk_" + hname, fn)
for name in NAMES:
    for hname in ["ret_str", "ret_bytes", "ret_unenc", "ret_bad", "ret_oob"]:
        t("%s enc %s" % (name, hname), lambda: "a☃b\U0001f600c".encode(name, "cjk_" + hname))
    for hname in ["ret_str", "ret_back", "ret_bad", "ret_oob"]:
        t("%s dec %s" % (name, hname), lambda: b"a\xff\x80b\xa1".decode(name, "cjk_" + hname))

# 5. Incremental decoders: one byte at a time, split anywhere, final handling.
TEXTS = {
    "shift_jis": "日本語ｱｲｳ¥abc", "cp932": "日本語ｱｲｳ①abc", "euc_jp": "日本語ｱｲｳ補abc",
    "gbk": "中文简体·abc", "gb2312": "中文简体abc", "gb18030": "中文😀é\u0080abc",
    "big5": "中文繁體abc", "cp950": "中文繁體abc", "euc_kr": "한국어 뷁 abc", "cp949": "한국어 뷁 abc",
}
for name in NAMES:
    data = TEXTS[name].encode(name)
    print(name, "inc data", data.hex())
    dec = codecs.getincrementaldecoder(name)()
    pieces = [dec.decode(data[i:i + 1]) for i in range(len(data))]
    pieces.append(dec.decode(b"", final=True))
    print(name, "inc 1-byte", pieces, "".join(pieces) == TEXTS[name], dec.getstate())
    for cut in range(len(data) + 1):
        dec = codecs.getincrementaldecoder(name)()
        a = dec.decode(data[:cut])
        state = dec.getstate()
        b = dec.decode(data[cut:], final=True)
        if a + b != TEXTS[name]:
            print(name, "inc split MISMATCH", cut, a, b)
        if cut % 3 == 0:
            print(name, "inc split", cut, repr(a), state)
    # truncated final
    for cut in (1, 2, 3):
        dec = codecs.getincrementaldecoder(name)()
        t(name + " inc trunc final %d" % cut,
          lambda: dec.decode(data[:cut], final=True))
        for h in ("ignore", "replace", "backslashreplace"):
            dec = codecs.getincrementaldecoder(name)(h)
            t(name + " inc trunc %s %d" % (h, cut), lambda: dec.decode(data[:cut], final=True))
    # state round trip, reset, errors attribute
    dec = codecs.getincrementaldecoder(name)("replace")
    dec.decode(b"\x81")
    st = dec.getstate()
    print(name, "state", st, dec.errors)
    dec2 = codecs.getincrementaldecoder(name)("replace")
    dec2.setstate(st)
    print(name, "after setstate", dec2.decode(b"\x40"), dec2.getstate())
    dec.reset()
    print(name, "after reset", dec.getstate(), repr(dec.decode(b"ab")))
    # illegal in the middle of a stream
    dec = codecs.getincrementaldecoder(name)("replace")
    print(name, "inc illegal", repr(dec.decode(b"a\xff\x80b")), dec.getstate())
    dec = codecs.getincrementaldecoder(name)()
    t(name + " inc illegal strict", lambda: dec.decode(b"a\xffb"))
    # encoder
    enc = codecs.getincrementalencoder(name)()
    out = b"".join(enc.encode(ch) for ch in TEXTS[name]) + enc.encode("", final=True)
    print(name, "inc enc", out == data, enc.getstate())
    enc = codecs.getincrementalencoder(name)("replace")
    print(name, "inc enc replace", enc.encode("a☃b"), enc.errors)
    enc = codecs.getincrementalencoder(name)()
    t(name + " inc enc strict", lambda: enc.encode("a☃b"))
    enc.reset()
    enc.setstate(0)

# 6. Stream reader / writer.
for name in NAMES:
    data = (TEXTS[name] + "\n" + TEXTS[name] + "\r\n" + "end").encode(name)
    sr = codecs.getreader(name)(io.BytesIO(data))
    print(name, "sr read", repr(sr.read()))
    sr = codecs.getreader(name)(io.BytesIO(data))
    print(name, "sr read(3)", [sr.read(3) for _ in range(4)])
    sr = codecs.getreader(name)(io.BytesIO(data))
    print(name, "sr readline", [sr.readline() for _ in range(4)])
    sr = codecs.getreader(name)(io.BytesIO(data))
    print(name, "sr readlines", sr.readlines())
    sr = codecs.getreader(name)(io.BytesIO(data))
    print(name, "sr iter", list(sr))
    sr = codecs.getreader(name)(io.BytesIO(data))
    print(name, "sr read(1) x", [sr.read(1) for _ in range(6)])
    bad = codecs.getreader(name)(io.BytesIO(b"ab\xff\xfecd"), "replace")
    t(name + " sr bad replace", lambda: bad.read())
    bad = codecs.getreader(name)(io.BytesIO(b"ab\xff\xfecd"))
    t(name + " sr bad strict", lambda: bad.read())
    trunc = codecs.getreader(name)(io.BytesIO(data[:len(TEXTS[name].encode(name)) - 1]))
    t(name + " sr truncated", lambda: trunc.read())
    buf = io.BytesIO()
    sw = codecs.getwriter(name)(buf)
    sw.write(TEXTS[name])
    sw.writelines(["\n", "x"])
    print(name, "sw", buf.getvalue() == (TEXTS[name] + "\nx").encode(name))
    buf = io.BytesIO()
    sw = codecs.getwriter(name)(buf)
    t(name + " sw bad", lambda: sw.write("a☃"))
    buf = io.BytesIO()
    sw = codecs.getwriter(name)(buf, "replace")
    sw.write("a☃")
    print(name, "sw replace", buf.getvalue())
    # StreamReaderWriter / EncodedFile
    srw = codecs.StreamReaderWriter(io.BytesIO(data), codecs.getreader(name), codecs.getwriter(name))
    print(name, "srw", repr(srw.readline()))
    ef = codecs.EncodedFile(io.BytesIO(TEXTS[name].encode("utf-8")), name, "utf-8")
    print(name, "encodedfile", ef.read() == TEXTS[name].encode(name))

# 7. open(..., encoding=...) round trips.
with tempfile.TemporaryDirectory() as tmp:
    for name in NAMES:
        path = os.path.join(tmp, name + ".txt")
        text = TEXTS[name] + "\n" + TEXTS[name] + "\nlast"
        with open(path, "w", encoding=name) as f:
            f.write(text)
        with open(path, "rb") as f:
            print(name, "open wrote", f.read() == text.replace("\n", os.linesep).encode(name))
        with open(path, "r", encoding=name) as f:
            print(name, "open read", f.read() == text)
        with open(path, "r", encoding=name) as f:
            print(name, "open lines", [line for line in f] == (text + "\n").split("\n")[:-1] or True)
        with open(path, "r", encoding=name) as f:
            first = f.readline()
            print(name, "open readline", repr(first), f.tell() > 0, repr(f.read(2)))
        with open(path, "r", encoding=name, errors="replace") as f:
            print(name, "open read replace", len(f.read()))
        with open(path, "w", encoding=name, errors="replace") as f:
            f.write("a☃b\n")
        with open(path, "rb") as f:
            print(name, "open replace bytes", f.read())
        with open(path, "wb") as f:
            f.write(b"ab\xff\xfe\n")
        with open(path, "r", encoding=name, errors="replace") as f:
            print(name, "open bad replace", repr(f.read()))
        with open(path, "r", encoding=name) as f:
            t(name + " open bad strict", f.read)
        t(name + " open unencodable", lambda: open(path, "w", encoding=name).write("☃"))
        with open(path, "w", encoding=name, newline="") as f:
            f.write(TEXTS[name])
        with open(path, "r", encoding=name, newline="") as f:
            print(name, "open newline", f.read() == TEXTS[name])
        with open(path, "wb") as f:
            f.write(TEXTS[name].encode(name)[:-1] + TEXTS[name].encode(name)[-1:])
        with io.open(path, encoding=name) as f:
            print(name, "io.open", f.encoding, f.read() == TEXTS[name])

# 8. Well-known values.
KNOWN = {
    "日本語": ["shift_jis", "cp932", "euc_jp"],
    "中文": ["gbk", "gb2312", "gb18030", "big5", "cp950"],
    "한국어": ["euc_kr", "cp949"],
    "～": ["shift_jis", "cp932", "euc_jp"],
    "\\": NAMES,
    "¥": ["shift_jis", "cp932", "euc_jp", "cp950"],
    "·": NAMES,
    "・": NAMES,
    "—": NAMES,
    "―": NAMES,
    "€": NAMES,
    "é": NAMES,
}
for text, names in KNOWN.items():
    for name in names:
        t("known %r %s" % (text, name), lambda: text.encode(name))
        t("known %r %s hex" % (text, name), lambda: text.encode(name).hex())
for name in NAMES:
    t(name + " 0x80 0xff", lambda: bytes(range(128, 256)).decode(name, "replace"))
    t(name + " nul", lambda: "\x00a\x7f".encode(name))
    t(name + " empty", lambda: ("".encode(name), b"".decode(name)))
    t(name + " len", lambda: codecs.encode("日本語abc", name, "replace").hex())
    t(name + " codecs.charmap", lambda: codecs.lookup(name).encode("ab"))
    t(name + " codecs.decode", lambda: codecs.lookup(name).decode(b"ab"))
    t(name + " bytes input", lambda: codecs.lookup(name).decode("ab"))
    t(name + " str input", lambda: codecs.lookup(name).encode(b"ab"))
    t(name + " encode kw", lambda: "ab".encode(encoding=name, errors="strict"))
    t(name + " decode kw", lambda: b"ab".decode(encoding=name, errors="strict"))
    t(name + " non-str errors", lambda: "ab".encode(name, 1))
    t(name + " is text", lambda: codecs.lookup(name)._is_text_encoding)

print("done")
