"""CPython 3.12.3 parity for the native `gettext` port (issue #3538)."""

import builtins
import copy
import fractions
import gettext
import io
import os
import struct
import tempfile
import warnings


def build_mo(entries, endian="<", version=0, magic=0x950412DE, nul=True):
    """A GNU `.mo` catalog from `(msgid, msgstr)` byte pairs, in the given order."""
    count = len(entries)
    orig_off = 28
    trans_off = orig_off + count * 8
    blob = bytearray()
    base = trans_off + count * 8
    origs, trans = [], []
    for msgid, _ in entries:
        origs.append((len(msgid), base + len(blob)))
        blob += msgid + (b"\x00" if nul else b"")
    for _, msgstr in entries:
        trans.append((len(msgstr), base + len(blob)))
        blob += msgstr + (b"\x00" if nul else b"")
    head = struct.pack(endian + "7I", magic, version, count, orig_off, trans_off, 0, 0)
    table = b"".join(struct.pack(endian + "2I", n, o) for n, o in origs + trans)
    return head + table + bytes(blob)


def attempt(label, func, *args, **kwargs):
    try:
        result = func(*args, **kwargs)
    except SyntaxError as exc:
        print(label, "->", type(exc).__name__, repr(exc.msg), exc.lineno, exc.offset,
              exc.end_lineno, exc.end_offset, repr(exc.text))
    except OSError as exc:
        print(label, "->", type(exc).__name__, exc.errno, repr(exc.strerror),
              repr(exc.filename), str(exc))
    except Exception as exc:
        print(label, "->", type(exc).__name__, repr(str(exc)))
    else:
        if isinstance(result, (str, int, tuple, list, type(None))):
            print(label, "=>", repr(result))
        else:
            print(label, "=>", type(result).__name__)


# ---------------------------------------------------------------------------
# 1. Module surface
# ---------------------------------------------------------------------------
print("__all__:", gettext.__all__)
print("Catalog is translation:", gettext.Catalog is gettext.translation)
print("doc:", gettext.__doc__.splitlines()[0])
print("c2py doc:", gettext.c2py.__doc__.split())
print("class docs:", gettext.NullTranslations.__doc__, gettext.GNUTranslations.__doc__)
print("_parse doc:", gettext.GNUTranslations._parse.__doc__)
print("_get_versions doc:", gettext.GNUTranslations._get_versions.__doc__)
print("subclass:", issubclass(gettext.GNUTranslations, gettext.NullTranslations))
print("constants:", hex(gettext.GNUTranslations.LE_MAGIC), hex(gettext.GNUTranslations.BE_MAGIC),
      gettext.GNUTranslations.VERSIONS, repr(gettext.GNUTranslations.CONTEXT))
skip = {"__module__", "__dict__", "__weakref__", "__doc__", "__qualname__"}
print("NullTranslations dict:", [k for k in vars(gettext.NullTranslations) if k not in skip])
print("GNUTranslations dict:", [k for k in vars(gettext.GNUTranslations) if k not in skip])
names = [k for k in vars(gettext) if not k.startswith("__") and k not in ("re", "_token_pattern")]
print("namespace:", names)
print("default localedir:", gettext._default_localedir.endswith(os.path.join("share", "locale")))
print("state:", gettext._current_domain, type(gettext._translations).__name__,
      type(gettext._localedirs).__name__)
print("binary ops:", gettext._binary_ops)
print("c2py ops:", gettext._c2py_ops)
print("module names:", gettext.os is os, gettext.operator.__name__, gettext.sys.__name__)

# ---------------------------------------------------------------------------
# 2. c2py
# ---------------------------------------------------------------------------
NS = list(range(0, 30)) + [100, 101, 102, 103, 111, 112, 121, 1000, 1001, 1002]
PLURALS = {
    "english": "n != 1",
    "french": "n > 1",
    "japanese": "0",
    "latvian": "n%10==1 && n%100!=11 ? 0 : n != 0 ? 1 : 2",
    "irish": "n==1 ? 0 : n==2 ? 1 : 2",
    "romanian": "n==1 ? 0 : (n==0 || (n%100 > 0 && n%100 < 20)) ? 1 : 2",
    "lithuanian": "n%10==1 && n%100!=11 ? 0 : n%10>=2 && (n%100<10 || n%100>=20) ? 1 : 2",
    "russian": "(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2)",
    "polish": "n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2",
    "slovenian": "n%100==1 ? 0 : n%100==2 ? 1 : n%100==3 || n%100==4 ? 2 : 3",
    "arabic": "n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5",
    "czech": "(n==1) ? 0 : (n>=2 && n<=4) ? 1 : 2",
}
for label, expr in PLURALS.items():
    f = gettext.c2py(expr)
    values = [f(n) for n in NS]
    print("c2py", label, values, {type(v).__name__ for v in values})

EVAL = [
    ("!n == 1", [0, 1, 2]),
    ("!n + 1", [0, 1, 2]),
    ("!!n", [0, 1, 7]),
    ("!(n == 1)", [0, 1, 2]),
    ("(n || 2) * 3", [0, 1, 3]),
    ("n && 5", [0, 1, 3]),
    ("n || !n", [0, 4]),
    ("n && !n", [0, 4]),
    ("n % 10", [-1, -11, 7, 23]),
    ("n / 3", [-1, -7, 7, 8]),
    ("(n + 1) / 2 - 1", [0, 1, 2, 3, 9]),
    ("n - 1 - 2", [0, 10]),
    ("n * 2 + 1 == 7", [2, 3, 4]),
    ("n<2<3", [0, 5]),
    ("n==1!=0", [0, 1]),
    ("n==1<2", [0, 1]),
    ("n<1==0", [0, 1]),
    ("!n<2==3", [0, 1]),
    ("n<=1 ? 7 : n>=5 ? 8 : 9", [0, 1, 2, 5, 6]),
    ("n ? n ? 1 : 2 : 3", [0, 1]),
    ("n ? 1 : n ? 2 : 3", [0, 1]),
    ("n\t?\t1\t:\t2", [0, 1]),
    ("007 + n", [1]),
    ("99999999999999999999999 % n", [7, 10]),
    ("n == 99999999999999999999999", [99999999999999999999999, 3]),
    ("n * 100000000000 * 100000000000", [3]),
    ("n / 0", [1]),
    ("n % 0", [1]),
    ("n", [True, False, 5]),
    ("(((((((((((((((((((n)))))))))))))))))))", [4]),
    ("!" * 999 + "n", [0, 1]),
    ("n?1:" * 249 + "2", [0, 1]),
    ("n+" * 499 + "n", [1]),
]
for expr, ns in EVAL:
    f = gettext.c2py(expr)
    out = []
    for n in ns:
        try:
            out.append(f(n))
        except Exception as exc:
            out.append(f"{type(exc).__name__}: {exc}")
    print("eval", repr(expr[:40]), out)

BAD = [
    "", " ", "\t", "n ) $", "$ n", "(n", "n)", "()", "(", ")", "n ? 1", "n ? 1 :",
    "n ? 1 2", "n : 1", "-n", "n -", "n +", "1n", "nn", "n_", "n1", "n =", "n = 1",
    "n & 1", "n | 1", "n ** 2", "n ^ 1", "~n", "n\n", "n\r", "n\x0b", "\nn",
    "__import__('os')", "a", "N", "n + a", "1 ? 2", "1٣", "n٣", "٣", "é", "n é",
    "\ud800", "n \udfff", "n\ud800", "\U0001d7d8", "n + \U0001d7d9", "\xa0n",
    "n!", "n !", "n ! = 1", "n = = 1", "n <> 1", "n >> 1", "n << 1", "n === 1",
    "n == 1 ?", "n ? : 1", "?", ":", "1 2", "n n", "(n) (n)", "n ? (1) 2 : 3",
    "(" * 20 + "n" + ")" * 20, "(" * 21 + "n" + ")" * 21, "(" * 499 + "n" + ")" * 499,
    "(" * 999 + "n", "(" * 600 + "n", "n" + " " * 1000, "n" * 1001,
    "n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?n?1:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2:2",
]
for expr in BAD:
    attempt("c2py " + repr(expr[:30]), gettext.c2py, expr)

SYNTAX = [
    "n + !n", "n == !n", "n * !n", "n < !n", "n % !n", "n >= !n", "n + !n + 1",
    "n || n + !n", "n + (n + !n)", "!(n + !n)", "n + !!n", "n + !(n)", "!n + !n",
    "n == !n == 1", "n + !n || 1", "n + !n && 1",
    "n + !n ? 1 : 0", "1 + !n ? 1 : 2", "n && 1 + !n ? 1 : 2", "n || 1 + !n ? 1 : 2",
    "n == 1 + !n ? 1 : 2", "n ? n + !n : 0", "n ? 0 : n + !n", "(n + !n)",
    "n ? (n ? 1 : n + !n) : 2", "n ? n ? 1 : n + !n : 2", "n < 1 ? n + !n : n * !n",
    "!n ? n - !n : 1", "n ? 1 : n ? n + !n : 2", "(n ? 1 : 2) + !n",
    "n + !n ? n + !n : 0", "n || !n ? 1 + !n : 0", "n ? 0 : (n + !n ? 1 : 2)",
    "n ? (1 + !n ? 1 : 2) : 3", "(1 + !n ? 1 : 2)", "n ? 1 : (2 + !n)",
    "n || (n && 1 * !n ? 1 : 2)",
]
for expr in SYNTAX:
    attempt("c2py " + repr(expr), gettext.c2py, expr)

for value in (b"n", bytearray(b"n"), ["n"], 5, None, 1.5):
    attempt("c2py " + type(value).__name__, gettext.c2py, value)


class Plural(str):
    pass


print("str subclass:", [gettext.c2py(Plural("n > 1"))(n) for n in (0, 1, 2)])

f = gettext.c2py("n != 1")
print("func:", f.__name__, f.__qualname__, f.__module__, type(f).__name__)
attempt("func()", f)
attempt("func(1, 2)", f, 1, 2)
attempt("func(n=1)", f, n=1)
attempt("func(m=1)", f, m=1)
attempt("func(1, n=1)", f, 1, n=1)
for value in ("x", None, 1 + 2j, float("nan"), float("inf"), [1]):
    attempt("func " + repr(value), f, value)
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print("float n:", f(1.0), f(1.5), gettext.c2py("n % 3")(fractions.Fraction(7, 2)),
          gettext.c2py("n")(2.7), gettext._as_int(2.5))
print("warnings:", [(w.category.__name__, str(w.message)) for w in caught])
try:
    f("x")
except TypeError as exc:
    print("from None:", exc.__suppress_context__, exc.__cause__, type(exc.__context__).__name__)

print("func copy:", copy.copy(f) is f, copy.deepcopy(f) is f, copy.deepcopy([f])[0] is f, callable(f))

print("_tokenize:", list(gettext._tokenize("n != 1 ? (2) : 3")))
tokens = gettext._tokenize("n $")
print("_tokenize gen:", type(tokens).__name__, next(tokens))
attempt("_tokenize next", next, tokens)
attempt("_tokenize after error", next, tokens)
print("_tokenize ws:", list(gettext._tokenize(" \tn\t>=  10 ")))
print("_parse:", gettext._parse(gettext._tokenize("n != 1 ? !(2) : 3")))
print("_parse prio:", gettext._parse(gettext._tokenize("n + 1 * 2 ? 3 : 4"), 4))
print("_parse rest:", gettext._parse(gettext._tokenize("n ) 1")))
print("_parse iter:", gettext._parse(iter(["n", "<", "3", "&&", "n", ">", "1", ""])))
attempt("_tokenize bad", lambda: list(gettext._tokenize("n $")))
attempt("_parse end", gettext._parse, iter(["n", "+"]))
print("_error:", repr(gettext._error("x")), repr(gettext._error("")))

# ---------------------------------------------------------------------------
# 3. _expand_lang
# ---------------------------------------------------------------------------
for loc in ("en_US.UTF-8@euro", "sr_RS@latin", "de_DE", "fr", "C", "pt_BR", "ja_JP.eucJP",
            "zh_TW.Big5", "en_US", "de_DE@euro", "ca_ES@valencia", "xx_YY.FOO@bar", "POSIX",
            "en", "fr_CA"):
    print("_expand_lang", loc, gettext._expand_lang(loc))

# ---------------------------------------------------------------------------
# 4. NullTranslations
# ---------------------------------------------------------------------------
nt = gettext.NullTranslations()
print("null:", nt.gettext("Hello"), nt.ngettext("one", "many", 1), nt.ngettext("one", "many", 2),
      nt.ngettext("one", "many", 0), nt.pgettext("menu", "File"),
      nt.npgettext("menu", "item", "items", 1), nt.npgettext("menu", "item", "items", 3))
print("null info/charset:", nt.info(), nt.charset(), nt._fallback, sorted(vars(nt)))
print("null plural attr:", hasattr(nt, "plural"))
print("null float n:", nt.ngettext("a", "b", 1.0), nt.ngettext("a", "b", True))


class Upper(gettext.NullTranslations):
    def _parse(self, fp):
        self.source = fp.read()

    def gettext(self, message):
        return message.upper()

    def ngettext(self, msgid1, msgid2, n):
        return (msgid1 if n == 1 else msgid2).upper()


up = Upper(io.BytesIO(b"data"))
print("subclass parse:", up.source, up._info, up._charset)
chain = gettext.NullTranslations()
chain.add_fallback(Upper())
chain.add_fallback(gettext.NullTranslations())
print("null chain:", chain.gettext("hi"), chain.ngettext("a", "b", 2), chain.pgettext("c", "x"),
      chain.npgettext("c", "x", "y", 1), type(chain._fallback._fallback).__name__)
attempt("NullTranslations().gettext()", gettext.NullTranslations().gettext)
attempt("NullTranslations(1, 2)", gettext.NullTranslations, 1, 2)
attempt("NullTranslations(fp=object())", gettext.NullTranslations, fp=object())
attempt("NullTranslations.ngettext kw", gettext.NullTranslations().ngettext, "a", "b", n=1)

saved_builtins = {k: builtins.__dict__.get(k, None) for k in ("_", "gettext", "ngettext",
                                                              "pgettext", "npgettext")}
try:
    Upper().install()
    print("install _:", builtins._("abc"), "gettext" in builtins.__dict__ and
          builtins.__dict__["gettext"] is saved_builtins["gettext"])
    Upper().install(names=["gettext", "ngettext", "bogus", "pgettext"])
    print("install names:", builtins.gettext("x"), builtins.ngettext("a", "b", 3),
          builtins.pgettext("c", "m"))
    attempt("install(5)", Upper().install, 5)
    attempt("install([[1]])", Upper().install, [[1]])
finally:
    for k, v in saved_builtins.items():
        if v is None:
            builtins.__dict__.pop(k, None)
        else:
            builtins.__dict__[k] = v

# ---------------------------------------------------------------------------
# 5. GNUTranslations
# ---------------------------------------------------------------------------
RU_HEADER = (
    b"Project-Id-Version: Demo 1.0\n"
    b"Report-Msgid-Bugs-To: \n"
    b"#-#-#-#-#  ru.po  #-#-#-#-#\n"
    b"Language-Team: Russian\n"
    b"  <ru@example.org>\n"
    b"MIME-Version: 1.0\n"
    b"Content-Type: text/plain; charset=UTF-8\n"
    b"Content-Transfer-Encoding: 8bit\n"
    b"Plural-Forms: nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && "
    b"(n%100<10 || n%100>=20) ? 1 : 2);\n"
)
RU_ENTRIES = [
    (b"", RU_HEADER),
    (b"Hello", "Привет".encode()),
    (b"menu\x04Open", "Открыть".encode()),
    (b"status\x04Open", "Открыто".encode()),
    (b"apple\x00apples", "яблоко\x00яблока\x00яблок".encode()),
    (b"cart\x04item\x00items", "товар\x00товара\x00товаров".encode()),
    ("Grüße".encode(), "Приветы".encode()),
]
for name, endian in (("LE", "<"), ("BE", ">")):
    for version in (0, 1, (1 << 16) | 7):
        gt = gettext.GNUTranslations(io.BytesIO(build_mo(RU_ENTRIES, endian, version)))
        print(name, version, "charset:", gt.charset(), "info:", gt.info())
        print(name, version, "gettext:", gt.gettext("Hello"), gt.gettext("Missing"),
              gt.gettext("apple"), gt.gettext("Grüße"), repr(gt.gettext("")[:18]))
        print(name, version, "pgettext:", gt.pgettext("menu", "Open"), gt.pgettext("status", "Open"),
              gt.pgettext("other", "Open"), gt.pgettext("cart", "item"))
        print(name, version, "ngettext:", [gt.ngettext("apple", "apples", n) for n in (0, 1, 2, 5, 11, 21, 22, 111)])
        print(name, version, "npgettext:", [gt.npgettext("cart", "item", "items", n) for n in (1, 2, 5)])
        print(name, version, "misses:", gt.ngettext("cat", "cats", 1), gt.ngettext("cat", "cats", 3),
              gt.npgettext("x", "cat", "cats", 1), gt.npgettext("x", "cat", "cats", 2))
print("catalog:", sorted(map(repr, gt._catalog)))
print("plural attr:", type(gt.plural).__name__, gt.plural(21))

AR_HEADER = (b"Content-Type: text/plain; charset=utf-8\n"
             b"Plural-Forms: nplurals=6; plural=n==0 ? 0 : n==1 ? 1 : n==2 ? 2 : "
             b"n%100>=3 && n%100<=10 ? 3 : n%100>=11 ? 4 : 5;\n")
ar = gettext.GNUTranslations(io.BytesIO(build_mo([
    (b"", AR_HEADER),
    (b"book\x00books", "f0\x00f1\x00f2\x00f3\x00f4\x00f5".encode()),
])))
print("arabic:", [ar.ngettext("book", "books", n) for n in (0, 1, 2, 3, 10, 11, 99, 100, 102, 103)])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print("arabic float:", ar.ngettext("book", "books", 3.0))
print("arabic warnings:", [(w.category.__name__, str(w.message)) for w in caught])
attempt("arabic str n", ar.ngettext, "book", "books", "3")

default = gettext.GNUTranslations(io.BytesIO(build_mo([(b"one\x00many", b"eins\x00viele")])))
print("default plural:", [default.ngettext("one", "many", n) for n in (0, 1, 2, 1.0, 1.5, "x")])
print("default plural attr:", default.plural.__name__, default.plural.__qualname__)
print("no header:", default.info(), default.charset(), default.gettext("one"))

latin = gettext.GNUTranslations(io.BytesIO(build_mo([
    (b"", b"Content-Type: text/plain; charset=iso-8859-1\n"),
    (b"caf\xe9", b"Kaffee \xe4\xf6\xfc"),
])))
print("latin-1:", latin.charset(), latin.gettext("café"))

ascii_ok = gettext.GNUTranslations(io.BytesIO(build_mo([(b"a", b"b")])))
print("ascii:", ascii_ok.gettext("a"), ascii_ok._catalog)

attempt("non-ascii without charset", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"x", "é".encode())])))
attempt("CHARSET", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Content-Type: text/plain; charset=CHARSET\n"), (b"a", b"b")])))
attempt("no charset=", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Content-Type: text/plain\n")])))
attempt("charset trailing", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Content-Type: text/plain; charset=utf-8; x=y\n"), (b"a", b"b")])))
attempt("plural no ;", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Plural-Forms: nplurals=2\n")])))
attempt("plural no plural=", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Plural-Forms: nplurals=2; n != 1\n")])))
attempt("plural bad expr", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Plural-Forms: nplurals=2; plural=n $ 1;\n")])))
attempt("bad utf-8 header", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"", b"Language: \xff\n")])))
attempt("three-part msgid", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"a\x00b\x00c", b"x")])))
odd = gettext.GNUTranslations(io.BytesIO(build_mo([
    (b"", b":orphan\ncontinued\nKey :  spaced value  \n  more\n\nNoColon\nX-Mixed-Case: v\n"),
])))
print("odd header:", odd.info())
crlf = gettext.GNUTranslations(io.BytesIO(build_mo([
    (b"", b"Content-Type: text/plain; charset=UTF-8\r\nPlural-Forms: nplurals=2; plural=n>1;\r\n"),
    (b"one\x00many", b"un\x00des"),
])))
print("crlf header:", crlf.info(), crlf.charset(), [crlf.ngettext("one", "many", n) for n in (0, 1, 2)])
deep = copy.deepcopy(crlf)
print("deepcopy:", deep.ngettext("one", "many", 2), deep.plural is crlf.plural, deep._catalog == crlf._catalog)

attempt("empty", gettext.GNUTranslations, io.BytesIO(b""))
attempt("3 bytes", gettext.GNUTranslations, io.BytesIO(b"\xde\x12\x04"))
attempt("short header", gettext.GNUTranslations, io.BytesIO(struct.pack("<I", 0x950412DE) + b"\x00" * 10))
attempt("bad magic", gettext.GNUTranslations, io.BytesIO(b"BADMAGIC" + b"\x00" * 20))
attempt("bad version", gettext.GNUTranslations, io.BytesIO(build_mo([], version=2 << 16)))
attempt("bad version BE", gettext.GNUTranslations, io.BytesIO(build_mo([], ">", version=0xFFFF0000)))
attempt("no nul at eof", gettext.GNUTranslations, io.BytesIO(build_mo([(b"a", b"b")], nul=False)))
attempt("table past eof", gettext.GNUTranslations,
        io.BytesIO(struct.pack("<7I", 0x950412DE, 0, 1, 100, 108, 0, 0)))
attempt("offset past eof", gettext.GNUTranslations,
        io.BytesIO(struct.pack("<7I", 0x950412DE, 0, 1, 28, 36, 0, 0) + struct.pack("<4I", 1, 999, 1, 0)))
attempt("huge count", gettext.GNUTranslations,
        io.BytesIO(build_mo([(b"a", b"b")])[:8] + struct.pack("<I", 0xFFFFFFFF) + build_mo([(b"a", b"b")])[12:]))
attempt("read str", gettext.GNUTranslations, io.StringIO("not bytes"))
attempt("no read", gettext.GNUTranslations, object())


class Reader:
    name = "fake.mo"

    def __init__(self, data):
        self.data = data

    def read(self):
        return self.data


attempt("named bad magic", gettext.GNUTranslations, Reader(b"\x00" * 28))
attempt("named corrupt", gettext.GNUTranslations, Reader(build_mo([(b"a", b"b")], nul=False)))
attempt("read None", gettext.GNUTranslations, Reader(None))
attempt("read list", gettext.GNUTranslations, Reader([1, 2, 3, 4]))
print("bytearray:", gettext.GNUTranslations(Reader(bytearray(build_mo([(b"k", b"v")])))).gettext("k"))
print("memoryview:", gettext.GNUTranslations(Reader(memoryview(build_mo([(b"k", b"v")])))).gettext("k"))

with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "broken.mo")
    with open(path, "wb") as fp:
        fp.write(b"\x00" * 28)
    with open(path, "rb") as fp:
        try:
            gettext.GNUTranslations(fp)
        except OSError as exc:
            print("file error:", exc.errno, exc.strerror, os.path.basename(exc.filename))


# Fallback chains over GNUTranslations
def mo(*pairs):
    return gettext.GNUTranslations(io.BytesIO(build_mo(
        [(b"", b"Content-Type: text/plain; charset=UTF-8\n")] + list(pairs))))


t1 = mo((b"greeting", b"Bonjour (CA)"))
t2 = mo((b"greeting", b"Bonjour"), (b"farewell", b"Au revoir"), (b"nav\x04Back", b"Retour"),
        (b"day\x00days", b"jour\x00jours"), (b"ctx\x04one\x00many", b"un\x00plusieurs"))
t3 = mo((b"third", b"Troisieme"))
t1.add_fallback(t2)
t1.add_fallback(t3)
print("chain:", t1.gettext("greeting"), t1.gettext("farewell"), t1.gettext("third"),
      t1.gettext("unknown"), t1._fallback is t2, t2._fallback is t3)
print("chain plural:", t1.ngettext("day", "days", 1), t1.ngettext("day", "days", 2),
      t1.ngettext("x", "xs", 2), t1.pgettext("nav", "Back"), t1.pgettext("nav", "Forward"),
      t1.npgettext("ctx", "one", "many", 1), t1.npgettext("ctx", "one", "many", 5),
      t1.npgettext("ctx", "two", "twos", 5))
print("singular via plural:", t2.gettext("day"), t2.pgettext("ctx", "one"))


class Fancy(gettext.GNUTranslations):
    CONTEXT = "%s|%s"
    VERSIONS = (0, 1, 2)

    def _get_versions(self, version):
        return (version >> 24, 0)


fancy = Fancy(io.BytesIO(build_mo([(b"menu|Open", b"Ouvrir")], version=2 << 24)))
print("fancy:", fancy.pgettext("menu", "Open"), fancy.pgettext("menu", "Close"))


class Missing(dict):
    def __missing__(self, key):
        return "missing:" + repr(key)


custom = mo((b"a", b"A"))
custom._catalog = Missing(custom._catalog)
custom.plural = lambda n: 0
print("custom catalog:", custom.gettext("zz"), custom.ngettext("x", "y", 3),
      custom.npgettext("c", "x", "y", 1))


class KeyErrorPlural(gettext.GNUTranslations):
    def plural(self, n):
        raise KeyError(n)


kp = KeyErrorPlural()
kp._catalog = {}
print("plural KeyError caught:", kp.ngettext("a", "b", 1), kp.ngettext("a", "b", 2))
attempt("unhashable gettext", t2.gettext, ["x"])
attempt("GNUTranslations.gettext()", t2.gettext)
attempt("GNUTranslations.npgettext kw", t2.npgettext, "ctx", "one", "many", n=1)

shared = copy.copy(t2)
print("copy:", shared is t2, shared._catalog is t2._catalog, shared.gettext("farewell"))

# ---------------------------------------------------------------------------
# 6. find / translation / install / domain API
# ---------------------------------------------------------------------------
ENV = ("LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG")
saved_env = {k: os.environ.get(k) for k in ENV}
saved_domain = gettext.textdomain()
saved_builtins = {k: builtins.__dict__.get(k, None) for k in ("_", "gettext", "ngettext",
                                                              "pgettext", "npgettext")}
saved_translation = gettext.translation


def clear_env():
    for k in ENV:
        if k in os.environ:
            del os.environ[k]


clear_env()


def rel(path, root):
    return None if path is None else os.path.relpath(path, root).replace(os.sep, "/")


try:
    with tempfile.TemporaryDirectory() as tmp:
        for lang, data in (("fr_CA", build_mo([(b"", b"Content-Type: text/plain; charset=UTF-8\n"),
                                                (b"greeting", b"Bonjour (CA)")])),
                           ("fr", build_mo([(b"", b"Content-Type: text/plain; charset=UTF-8\n"),
                                            (b"greeting", b"Bonjour"), (b"farewell", b"Au revoir"),
                                            (b"nav\x04Back", b"Retour"),
                                            (b"day\x00days", b"jour\x00jours"),
                                            (b"nav\x04x\x00xs", b"un x\x00des x")])),
                           ("de_DE.ISO8859-1", build_mo([(b"greeting", b"Hallo")])),
                           ("C", build_mo([(b"greeting", b"C locale")]))):
            lc_dir = os.path.join(tmp, lang, "LC_MESSAGES")
            os.makedirs(lc_dir)
            with open(os.path.join(lc_dir, "demo.mo"), "wb") as fp:
                fp.write(data)

        print("find one:", rel(gettext.find("demo", tmp, ["fr_CA"]), tmp))
        print("find all:", [rel(p, tmp) for p in gettext.find("demo", tmp, ["fr_CA"], all=True)])
        print("find de:", rel(gettext.find("demo", tmp, ["de_DE"]), tmp))
        print("find str languages:", gettext.find("demo", tmp, "fr"), gettext.find("demo", tmp, "C"))
        print("find C stops:", gettext.find("demo", tmp, ["C", "fr"]), gettext.find("demo", tmp, ["C"], all=True))
        print("find missing:", gettext.find("nope", tmp, ["fr_CA"]), gettext.find("nope", tmp, ["fr_CA"], all=1))
        print("find env none:", gettext.find("demo", tmp))
        os.environ["LANG"] = "fr_CA.UTF-8"
        os.environ["LC_MESSAGES"] = "de_DE"
        print("find LC_MESSAGES:", rel(gettext.find("demo", tmp), tmp))
        os.environ["LC_ALL"] = ""
        os.environ["LANGUAGE"] = "xx:fr_CA"
        print("find LANGUAGE:", [rel(p, tmp) for p in gettext.find("demo", tmp, all=True)])
        os.environ["LANGUAGE"] = "C:fr"
        print("find LANGUAGE C:", gettext.find("demo", tmp, all=True))
        clear_env()
        attempt("find(5)", gettext.find, 5, tmp, ["fr"])
        attempt("find no args", gettext.find)
        attempt("find bad kw", gettext.find, "demo", bogus=1)
        attempt("find tuple domain", gettext.find, ("a", "b"), tmp, ["fr"])

        before = len(gettext._translations)
        tr = gettext.translation("demo", tmp, ["fr_CA"])
        print("translation:", type(tr).__name__, tr.gettext("greeting"), tr.gettext("farewell"),
              type(tr._fallback).__name__, len(gettext._translations) - before)
        tr2 = gettext.translation("demo", tmp, ["fr_CA"])
        print("translation cache:", tr2 is tr, tr2._catalog is tr._catalog,
              len(gettext._translations) - before)
        keys = [k for k in gettext._translations if k[1].startswith(os.path.abspath(tmp))]
        print("cache keys:", sorted((k[0].__name__, rel(k[1], tmp)) for k in keys))
        tr.add_fallback(gettext.NullTranslations())
        print("fallback isolated:", tr2._fallback._fallback is None)

        class Mine(gettext.GNUTranslations):
            pass

        mine = gettext.translation("demo", tmp, ["fr"], class_=Mine)
        print("class_:", type(mine).__name__, mine.gettext("farewell"), len(gettext._translations) - before)
        attempt("translation missing", gettext.translation, "nope", tmp, ["fr_CA"])
        fb = gettext.translation("nope", tmp, ["fr_CA"], fallback=True)
        print("translation fallback:", type(fb).__name__, fb.gettext("hello"))
        print("Catalog:", gettext.Catalog("demo", tmp, ["fr"]).gettext("greeting"))
        attempt("translation bad kw", gettext.translation, "demo", foo=1)
        attempt("translation too many", gettext.translation, "demo", tmp, ["fr"], None, False, 1)

        print("textdomain:", gettext.textdomain(), gettext.textdomain(None), gettext.textdomain("demo"),
              gettext._current_domain)
        print("bindtextdomain:", gettext.bindtextdomain("demo", tmp) == tmp,
              gettext.bindtextdomain("demo") == tmp, gettext._localedirs["demo"] == tmp,
              gettext.bindtextdomain("other").endswith(os.path.join("share", "locale")))
        os.environ["LANGUAGE"] = "fr_CA"
        print("gettext:", gettext.gettext("greeting"), gettext.gettext("farewell"), gettext.gettext("zz"))
        print("dgettext:", gettext.dgettext("demo", "greeting"), gettext.dgettext("missing_dom", "greeting"))
        print("ngettext:", gettext.ngettext("day", "days", 1), gettext.ngettext("day", "days", 4),
              gettext.ngettext("cat", "cats", 1), gettext.ngettext("cat", "cats", 2))
        print("dngettext:", gettext.dngettext("demo", "day", "days", 2),
              gettext.dngettext("missing_dom", "day", "days", 1), gettext.dngettext("missing_dom", "day", "days", 2))
        print("pgettext:", gettext.pgettext("nav", "Back"), gettext.pgettext("nav", "Home"))
        print("dpgettext:", gettext.dpgettext("demo", "nav", "Back"), gettext.dpgettext("missing_dom", "nav", "Back"))
        print("npgettext:", gettext.npgettext("nav", "x", "xs", 1), gettext.npgettext("nav", "x", "xs", 2))
        print("dnpgettext:", gettext.dnpgettext("demo", "nav", "x", "xs", 2),
              gettext.dnpgettext("missing_dom", "nav", "x", "xs", 1),
              gettext.dnpgettext("missing_dom", "nav", "x", "xs", 2))

        gettext._current_domain = "missing_dom"
        print("live _current_domain:", gettext.gettext("greeting"), gettext.textdomain())
        gettext.textdomain("demo")
        gettext._localedirs = {"demo": os.path.join(tmp, "nowhere")}
        print("live _localedirs:", gettext.gettext("greeting"), gettext.bindtextdomain("demo") ==
              os.path.join(tmp, "nowhere"))
        gettext._localedirs = {}
        gettext.bindtextdomain("demo", tmp)

        calls = []

        def fake_translation(domain, localedir=None, *args, **kwargs):
            calls.append((domain, rel(localedir, tmp), args, kwargs))
            return saved_translation(domain, localedir, *args, **kwargs)

        gettext.translation = fake_translation
        try:
            print("patched:", gettext.gettext("greeting"), gettext.dngettext("demo", "day", "days", 3))
            gettext.install("demo", tmp)
            print("patched install:", builtins._("farewell"))
        finally:
            gettext.translation = saved_translation
        print("patched calls:", calls)

        gettext.install("demo", tmp, names=("ngettext", "pgettext", "npgettext"))
        print("install:", builtins._("greeting"), builtins.ngettext("day", "days", 2),
              builtins.pgettext("nav", "Back"), builtins.npgettext("nav", "x", "xs", 1))
        gettext.install("missing_dom", tmp, names=["gettext"])
        print("install fallback:", builtins._("greeting"), builtins.gettext("greeting"))
        attempt("install positional names", gettext.install, "demo", tmp, ["gettext"])
        attempt("install()", gettext.install)
        attempt("dgettext()", gettext.dgettext, "demo")
        attempt("textdomain(1, 2)", gettext.textdomain, 1, 2)
        attempt("bindtextdomain()", gettext.bindtextdomain)
        attempt("gettext kw", gettext.gettext, message="greeting")
        attempt("ngettext kw", gettext.ngettext, "day", "days", n=2)
finally:
    gettext.translation = saved_translation
    gettext.textdomain(saved_domain)
    gettext._localedirs.pop("demo", None)
    for k, v in saved_env.items():
        if v is None:
            if k in os.environ:
                del os.environ[k]
        else:
            os.environ[k] = v
    for k, v in saved_builtins.items():
        if v is None:
            builtins.__dict__.pop(k, None)
        else:
            builtins.__dict__[k] = v
print("done")
