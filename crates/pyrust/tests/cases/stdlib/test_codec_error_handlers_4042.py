# CPython 3.12.3 differential parity fixture for issue #4042 (N4):
# Honor `codecs.register_error` handlers in `str.encode`, `bytes.decode`,
# `bytearray.decode`, `bytes()`/`bytearray()`/`str()` constructors,
# `io.TextIOWrapper`, and escape/utf-7/utf/charmap/CJK codecs.

import codecs
import io


def t(label, fn):
    try:
        print(label, "->", repr(fn()))
    except BaseException as e:
        print(label, "!!", type(e).__name__, str(e))


# 1. Issue #4042 reproduction cases
codecs.register_error("zz_4042", lambda e: ("<%d>" % e.start, e.end))
print("repro1:", repr("é".encode("ascii", "zz_4042")))
print("repro2:", repr(b"\xff".decode("ascii", "zz_4042")))
print("repro3:", repr("é€".encode("latin1", "zz_4042")))
print("repro4:", repr("é".encode(encoding="ascii", errors="zz_4042")))
print("repro5:", repr(b"\xff".decode(encoding="ascii", errors="zz_4042")))
print("repro6:", repr(bytearray(b"\xff").decode("ascii", "zz_4042")))
print("repro7:", repr(bytes("é", "ascii", "zz_4042")))
print("repro8:", repr(bytearray("é", "ascii", "zz_4042")))
print("repro9:", repr(str(b"\xff", "ascii", "zz_4042")))
print("repro10:", repr(str.encode("é", "ascii", "zz_4042")))
print("repro11:", repr(bytes.decode(b"\xff", "ascii", "zz_4042")))
print("repro12:", repr(bytearray.decode(bytearray(b"\xff"), "ascii", "zz_4042")))


# 2. Recording handler inspecting exact exception attributes across all codecs
seen = []


def probe(e):
    seen.append((type(e).__name__, e.encoding, e.object, e.start, e.end, e.reason))
    return (f"<{e.start}:{e.end}>", e.end)


codecs.register_error("probe_4042", probe)

enc_cases = [
    ("ascii", "aé€b"),
    ("latin-1", "aé€中b"),
    ("utf-8", "a\ud800\udc00b"),
    ("utf-8-sig", "a\ud800b"),
    ("utf-16", "a\ud800b"),
    ("utf-16-le", "a\ud800b"),
    ("utf-16-be", "a\ud800b"),
    ("utf-32", "a\ud800b"),
    ("utf-32-le", "a\ud800b"),
    ("utf-32-be", "a\ud800b"),
    ("cp1252", "a€中b"),
    ("cp437", "a€b"),
    ("cp932", "a€b"),
    ("utf-7", "aé€b"),
    ("unicode_escape", "aé€b"),
    ("raw_unicode_escape", "aé€b"),
]
for enc, s in enc_cases:
    seen.clear()
    r1 = s.encode(enc, "probe_4042")
    s1 = list(seen)
    seen.clear()
    r2 = codecs.encode(s, enc, "probe_4042")
    s2 = list(seen)
    assert r1 == r2 and s1 == s2, (enc, r1, r2, s1, s2)
    print(f"enc {enc}:", repr(r1), s1)

dec_cases = [
    ("ascii", b"a\xff\xfeb"),
    ("utf-8", b"a\xff\xfe b"),
    ("utf-8-sig", b"\xef\xbb\xbfa\xffb"),
    ("utf-8-sig", b"a\xffb"),
    ("utf-16", b"\xff\xfea\x00\x00\xd8b\x00"),
    ("utf-16-le", b"a\x00\x00\xd8b\x00"),
    ("utf-16-le", b"a\x00\x00\xd8"),
    ("utf-16-le", b"a\x00\x00\xdcb\x00"),
    ("utf-16-le", b"a\x00\x01"),
    ("utf-16-be", b"\x00a\xd8\x00\x00b"),
    ("utf-32", b"\xff\xfe\x00\x00a\x00\x00\x00\x00\xd8\x00\x00b\x00\x00\x00"),
    ("utf-32-le", b"a\x00\x00\x00\x00\x00\x11\x00b\x00\x00\x00"),
    ("utf-32-le", b"a\x00\x00\x00\x01"),
    ("utf-32-be", b"\x00\x00\x00a\x00\x00\xd8\x00\x00\x00\x00b"),
    ("cp1252", b"a\x81b"),
    ("cp932", b"a\x81\x00b"),
    ("utf-7", b"a\x80b"),
    ("utf-7", b"a+ABC-b"),
    ("utf-7", b"a+ABC!b"),
    ("utf-7", b"a+A-b"),
    ("utf-7", b"a+AC"),
    ("utf-7", b"a+!b"),
    ("utf-7", b"a+ACA\x80b"),
    ("unicode_escape", rb"a\x1zb"),
    ("unicode_escape", rb"a\u12z"),
    ("unicode_escape", rb"a\U00110000b"),
    ("unicode_escape", rb"a\N{NO_SUCH_NAME_4042}b"),
    ("unicode_escape", b"a\\"),
    ("raw_unicode_escape", rb"a\u12z"),
    ("raw_unicode_escape", rb"a\U00110000b"),
]
for enc, data in dec_cases:
    seen.clear()
    r1 = data.decode(enc, "probe_4042")
    s1 = list(seen)
    seen.clear()
    r2 = bytearray(data).decode(enc, "probe_4042")
    s2 = list(seen)
    seen.clear()
    r3 = codecs.decode(data, enc, "probe_4042")
    s3 = list(seen)
    assert r1 == r2 == r3 and s1 == s2 == s3, (enc, data, r1, r2, r3, s1, s2, s3)
    print(f"dec {enc} {data!r}:", repr(r1), s1)


# 3. Raw bytes vs str replacement on encode, including alignment & subclasses
class MyStr(str):
    pass


class MyBytes(bytes):
    pass


codecs.register_error("raw_odd_4042", lambda e: (b"[R]", e.end))
codecs.register_error("raw_2_4042", lambda e: (b"AB", e.end))
codecs.register_error("raw_4_4042", lambda e: (b"ABCD", e.end))
codecs.register_error("sub_str_4042", lambda e: (MyStr("OK"), e.end))
codecs.register_error("sub_bytes_4042", lambda e: (MyBytes(b"OK"), e.end))
codecs.register_error("ba_rep_4042", lambda e: (bytearray(b"OK"), e.end))
codecs.register_error("unenc_rep_4042", lambda e: ("\u2603\ud800", e.end))

for enc, s in [
    ("ascii", "aéb"),
    ("latin-1", "a€b"),
    ("utf-8", "a\ud800b"),
    ("cp1252", "a中b"),
    ("cp932", "a€b"),
]:
    t(f"raw_odd enc {enc}", lambda enc=enc, s=s: s.encode(enc, "raw_odd_4042"))
    t(f"sub_str enc {enc}", lambda enc=enc, s=s: s.encode(enc, "sub_str_4042"))
    t(f"sub_bytes enc {enc}", lambda enc=enc, s=s: s.encode(enc, "sub_bytes_4042"))
    t(f"ba_rep enc {enc}", lambda enc=enc, s=s: s.encode(enc, "ba_rep_4042"))
    t(f"unenc_rep enc {enc}", lambda enc=enc, s=s: s.encode(enc, "unenc_rep_4042"))

for enc in ("utf-16", "utf-16-le", "utf-16-be", "utf-32", "utf-32-le", "utf-32-be"):
    t(f"raw_odd enc {enc}", lambda enc=enc: "a\ud800b".encode(enc, "raw_odd_4042"))
    t(f"raw_2 enc {enc}", lambda enc=enc: "a\ud800b".encode(enc, "raw_2_4042"))
    t(f"raw_4 enc {enc}", lambda enc=enc: "a\ud800b".encode(enc, "raw_4_4042"))
    t(f"unenc_rep enc {enc}", lambda enc=enc: "a\ud800b".encode(enc, "unenc_rep_4042"))

# Bytes replacement on decode must raise TypeError
for enc, data in [
    ("ascii", b"a\xffb"),
    ("utf-8", b"a\xffb"),
    ("utf-16-le", b"a\x00\x00\xd8"),
    ("utf-32-le", b"\x00\xd8\x00\x00"),
    ("cp1252", b"a\x81b"),
    ("cp932", b"a\x81\x00b"),
    ("utf-7", b"a\x80b"),
    ("unicode_escape", rb"a\x1zb"),
    ("raw_unicode_escape", rb"a\u12z"),
]:
    t(f"raw_odd dec {enc}", lambda enc=enc, d=data: d.decode(enc, "raw_odd_4042"))


# 4. Return value validation: negative new_pos, rewind, __index__, bool, OOB,
#    OverflowError, TypeError, exceptions from handler, unregistered LookupError
class Idx:
    def __init__(self, v):
        self.v = v

    def __index__(self):
        return self.v


def make_rewind():
    done = [False]

    def handler(e):
        if not done[0]:
            done[0] = True
            return ("R", -len(e.object))
        return ("E", e.end)

    return handler


codecs.register_error("neg1_4042", lambda e: ("X", -1))
codecs.register_error("neg_oob_4042", lambda e: ("X", -len(e.object) - 1))
codecs.register_error("pos_end_4042", lambda e: ("X", len(e.object)))
codecs.register_error("pos_oob_4042", lambda e: ("X", len(e.object) + 1))
codecs.register_error("pos_huge_4042", lambda e: ("X", 10 ** 30))
codecs.register_error("pos_neghuge_4042", lambda e: ("X", -(10 ** 30)))
codecs.register_error("pos_idx_4042", lambda e: ("X", Idx(e.end)))
codecs.register_error("pos_bool_4042", lambda e: ("X", True))
codecs.register_error("not_tuple_4042", lambda e: ["X", e.end])
codecs.register_error("short_tuple_4042", lambda e: ("X",))
codecs.register_error("long_tuple_4042", lambda e: ("X", e.end, 0))
codecs.register_error("bad_rep_4042", lambda e: (123, e.end))
codecs.register_error("bad_pos_4042", lambda e: ("X", "bad"))
codecs.register_error("raises_4042", lambda e: 1 / 0)

for h in (
    "neg1_4042",
    "neg_oob_4042",
    "pos_end_4042",
    "pos_oob_4042",
    "pos_huge_4042",
    "pos_neghuge_4042",
    "pos_idx_4042",
    "not_tuple_4042",
    "short_tuple_4042",
    "long_tuple_4042",
    "bad_rep_4042",
    "bad_pos_4042",
    "raises_4042",
    "no_such_handler_4042",
):
    t(f"val enc ascii {h}", lambda h=h: "aéb".encode("ascii", h))
    t(f"val dec ascii {h}", lambda h=h: b"a\xffb".decode("ascii", h))
    t(f"val dec utf8 {h}", lambda h=h: b"a\xffb".decode("utf-8", h))
    t(f"val dec utf7 {h}", lambda h=h: b"a\x80b".decode("utf-7", h))
    t(f"val dec uesc {h}", lambda h=h: rb"a\x1zb".decode("unicode_escape", h))
    t(f"val dec ruesc {h}", lambda h=h: rb"a\u12z".decode("raw_unicode_escape", h))

t("val enc bool", lambda: "éab".encode("ascii", "pos_bool_4042"))
t("val dec bool", lambda: b"\xffab".decode("ascii", "pos_bool_4042"))

codecs.register_error("rewind_4042", make_rewind())
t("rewind enc ascii", lambda: "aéb".encode("ascii", "rewind_4042"))
codecs.register_error("rewind_4042", make_rewind())
t("rewind dec utf8", lambda: b"a\xffb".decode("utf-8", "rewind_4042"))
codecs.register_error("rewind_4042", make_rewind())
t("rewind dec utf7", lambda: b"a\x80b".decode("utf-7", "rewind_4042"))


# 5. Lazy lookup on valid input (unregistered handler succeeds if no error)
for enc in ("ascii", "latin-1", "utf-8", "utf-8-sig", "utf-16", "utf-32", "cp1252", "cp932", "utf-7", "unicode_escape", "raw_unicode_escape"):
    t(f"lazy enc {enc}", lambda enc=enc: "abc".encode(enc, "never_registered_4042"))
for enc, data in [
    ("ascii", b"abc"),
    ("latin-1", b"abc"),
    ("utf-8", b"abc"),
    ("utf-8-sig", b"abc"),
    ("utf-16-le", b"a\x00"),
    ("utf-32-le", b"a\x00\x00\x00"),
    ("cp1252", b"abc"),
    ("cp932", b"abc"),
    ("utf-7", b"abc"),
    ("unicode_escape", b"abc"),
    ("raw_unicode_escape", b"abc"),
]:
    t(f"lazy dec {enc}", lambda enc=enc, d=data: d.decode(enc, "never_registered_4042"))


# 6. Built-in handlers that route through registry fallback
t("cp1252 enc namereplace", lambda: "a中b".encode("cp1252", "namereplace"))
t("cp1252 dec backslashreplace", lambda: b"a\x81b".decode("cp1252", "backslashreplace"))
t("cp1252 dec surrogateescape", lambda: b"a\x81b".decode("cp1252", "surrogateescape"))
t("utf7 dec backslashreplace", lambda: b"a\x80b".decode("utf-7", "backslashreplace"))
t("uesc dec backslashreplace", lambda: rb"a\x1zb".decode("unicode_escape", "backslashreplace"))
t("ruesc dec backslashreplace", lambda: rb"a\u12z".decode("raw_unicode_escape", "backslashreplace"))
t("ascii dec surrogatepass", lambda: b"a\xffb".decode("ascii", "surrogatepass"))
t("utf8 dec xmlcharrefreplace", lambda: b"a\xffb".decode("utf-8", "xmlcharrefreplace"))


# 7. IncrementalEncoder / IncrementalDecoder consistency with custom handlers
for enc, s, chunks_b in [
    ("ascii", "aéb", [b"a", b"\xff", b"b"]),
    ("utf-8", "a\ud800b", [b"a", b"\xc3", b"\xff", b"b"]),
    ("utf-16-le", "a\ud800b", [b"a\x00", b"\x00", b"\xd8b\x00"]),
    ("utf-32-le", "a\ud800b", [b"a\x00", b"\x00\x00\x00\xd8\x00\x00b\x00\x00\x00"]),
    ("cp1252", "a中b", [b"a", b"\x81", b"b"]),
    ("cp932", "a€b", [b"a", b"\x81", b"\x00b"]),
    ("utf-7", "aé", [b"a+AB", b"C-b"]),
    ("unicode_escape", "aé", [rb"a\x1zb"]),
    ("raw_unicode_escape", "aé", [rb"a\u12z"]),
]:
    ie = codecs.getincrementalencoder(enc)("zz_4042")
    enc_out = ie.encode(s, final=True)
    assert enc_out == s.encode(enc, "zz_4042"), (enc, enc_out, s.encode(enc, "zz_4042"))
    id_ = codecs.getincrementaldecoder(enc)("zz_4042")
    dec_parts = [id_.decode(c, final=False) for c in chunks_b]
    dec_parts.append(id_.decode(b"", final=True))
    print(f"inc {enc}:", repr(enc_out), repr("".join(dec_parts)))


# 8. io.TextIOWrapper with custom error handler
buf = io.BytesIO()
tw = io.TextIOWrapper(buf, encoding="ascii", errors="zz_4042")
tw.write("aéb")
tw.flush()
print("textio enc:", repr(buf.getvalue()))
tw.detach()

buf2 = io.BytesIO(b"a\xffb")
tr = io.TextIOWrapper(buf2, encoding="ascii", errors="zz_4042")
print("textio dec:", repr(tr.read()))
tr.detach()

buf3 = io.BytesIO(b"a\xffb")
tr3 = io.TextIOWrapper(buf3, encoding="utf-8", errors="zz_4042")
print("textio utf8 dec:", repr(tr3.read()))
tr3.detach()
