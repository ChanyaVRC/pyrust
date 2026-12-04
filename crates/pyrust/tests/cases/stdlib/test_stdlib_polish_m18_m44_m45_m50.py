# Parity coverage for the Tier-4 stdlib polish items of issue #3797:
#   M18  re.Match is neither picklable (protocol 2+) nor reducible by __reduce_ex__
#   M44  sqlite3.Connection.serialize() of a database without pages
#   M45  email header words are encoded as the shorter of q / b
#   M50  dir() of int/float/complex/slice/range/BaseException (unittest.mock spec)

import copy
import io
import os
import pickle
import re
import sqlite3
import tempfile
from email.header import Header
from email.message import EmailMessage
from unittest import mock


def attempt(label, fn):
    try:
        print(label, "->", fn())
    except Exception as exc:
        print(label, "->", type(exc).__name__, exc)


# --- M18: re.Match / re.Pattern pickling and copying -------------------------
m = re.match("a", "a")
for proto in range(6):
    attempt("pickle.dumps(match, %d) is bytes" % proto, lambda p=proto: isinstance(pickle.dumps(m, p), bytes))
attempt("pickle.dumps(match)", lambda: pickle.dumps(m))
attempt("pickle.dump(match)", lambda: pickle.dump(m, io.BytesIO()))
attempt("copy.copy(match) is match", lambda: copy.copy(m) is m)
attempt("copy.deepcopy(match) is match", lambda: copy.deepcopy(m) is m)
attempt("match.__copy__() is match", lambda: m.__copy__() is m)
attempt("match.__deepcopy__({}) is match", lambda: m.__deepcopy__({}) is m)
for args in [(), ("a",), (2.0,), (1, 2), (-1,), (0,), (1,), (2,), (4,), (True,)]:
    attempt("match.__reduce_ex__%r" % (args,), lambda a=args: m.__reduce_ex__(*a)[1])
attempt("match.__reduce_ex__(protocol=2)", lambda: m.__reduce_ex__(protocol=2))
attempt("match.__reduce__()[1]", lambda: m.__reduce__()[1])

p = re.compile(r"(a)(?P<n>b)", re.I)
for proto in range(6):
    q = pickle.loads(pickle.dumps(p, proto))
    print("pattern round trip", proto, q is p, q == p, q.flags, q.pattern, q.groupindex)
print("copy.copy(pattern) is pattern", copy.copy(p) is p)
print("copy.deepcopy(pattern) is pattern", copy.deepcopy(p) is p)
attempt("pattern.__reduce_ex__(4)", lambda: p.__reduce_ex__(4))
attempt("pattern.__reduce_ex__(1)[1]", lambda: p.__reduce_ex__(1)[1])
attempt("pattern.__reduce__()[1]", lambda: p.__reduce__()[1])

# --- M44: Connection.serialize() ---------------------------------------------
con = sqlite3.connect(":memory:")
attempt("serialize() of an empty :memory: database", lambda: con.serialize())
attempt("serialize(name='nope')", lambda: con.serialize(name="nope"))
con.execute("SELECT 1")
attempt("serialize() after SELECT 1", lambda: con.serialize())
attempt("serialize() is not sticky", lambda: con.serialize())
con.execute("CREATE TABLE t(x INT)")
con.execute("INSERT INTO t VALUES (1)")
data = con.serialize()
print("serialize() after writes", isinstance(data, bytes), len(data) > 0, len(data) % 4096)
con2 = sqlite3.connect(":memory:")
con2.deserialize(data)
print("deserialized rows", con2.execute("SELECT x FROM t").fetchall())
con3 = sqlite3.connect(":memory:")
con3.execute("PRAGMA user_version = 1")
attempt("serialize() with only a header write", lambda: len(con3.serialize()) > 0)
con4 = sqlite3.connect(":memory:")
con4.execute("ATTACH ':memory:' AS aux")
attempt("serialize(name='aux') empty", lambda: con4.serialize(name="aux"))
con4.execute("CREATE TABLE aux.t(x)")
attempt("serialize(name='aux') with a table", lambda: len(con4.serialize(name="aux")) > 0)
attempt("serialize() main still empty", lambda: con4.serialize())
con5 = sqlite3.connect("")
attempt("serialize() of a temporary database", lambda: con5.serialize())
with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "x.db")
    con6 = sqlite3.connect(path)
    attempt("serialize() of an empty file database", lambda: con6.serialize())
    con6.execute("CREATE TABLE t(x)")
    con6.commit()
    attempt("serialize() of a file database", lambda: len(con6.serialize()) > 0)
    con6.close()
for c in (con, con2, con3, con4, con5):
    c.close()

# --- M45: header words choose the shorter of q and b -------------------------
subjects = [
    "é",
    "café",
    "日本語",
    "a",
    "abc é",
    "é abc é",
    "é é",
    "x" * 40 + "é",
    "é" * 30,
    "日本語" * 20,
    "Ünïcödé Sübject with many words and chars é",
    "hello world",
    "plain ascii subject",
]
for subject in subjects:
    msg = EmailMessage()
    msg["Subject"] = subject
    print(repr(msg.as_string()))
    print(repr(Header(subject, "utf-8").encode()))
msg = EmailMessage()
msg["Subject"] = "é"
print(msg.as_string(), end="")
print(repr(msg["Subject"]))
msg = EmailMessage()
msg["To"] = "Ünï <a@example.com>"
print(repr(msg.as_string()))

# --- M50: dir() of the types with C-level data descriptors --------------------
numeric = {"real", "imag", "numerator", "denominator"}
print("dir(int)", sorted(numeric & set(dir(int))))
print("dir(bool)", sorted(numeric & set(dir(bool))))
print("dir(float)", sorted(numeric & set(dir(float))))
print("dir(complex)", sorted(numeric & set(dir(complex))))
print("dir(5)", sorted(numeric & set(dir(5))))
print("dir(True)", sorted(numeric & set(dir(True))))
print("dir(1.5)", sorted(numeric & set(dir(1.5))))
print("dir(1j)", sorted(numeric & set(dir(1j))))
spans = {"start", "stop", "step", "indices", "count", "index"}
print("dir(slice)", sorted(spans & set(dir(slice))))
print("dir(slice(1))", sorted(spans & set(dir(slice(1)))))
print("dir(range)", sorted(spans & set(dir(range))))
print("dir(range(3))", sorted(spans & set(dir(range(3)))))
fields = {"args", "__cause__", "__context__", "__suppress_context__", "__traceback__", "__dict__"}
print("dir(Exception)", sorted(fields & set(dir(Exception))))
print("dir(Exception('x'))", sorted(fields & set(dir(Exception("x")))))
print("dir(KeyError)", sorted(fields & set(dir(KeyError))))
print("dir(StopIteration)", sorted({"value"} & set(dir(StopIteration))))
print("dir(SystemExit)", sorted({"code"} & set(dir(SystemExit))))


class MyInt(int):
    pass


class MyExc(Exception):
    pass


print("dir(MyInt)", sorted(numeric & set(dir(MyInt))))
print("dir(MyExc)", sorted(fields & set(dir(MyExc))))


class int2:
    pass


print("dir(plain class)", sorted(numeric & set(dir(int2))))

for cls in (mock.Mock, mock.MagicMock):
    for spec in (int, 5, float, 3.0, complex, slice, range, Exception, bool):
        mk = cls(spec=spec)
        names = ("real", "imag", "numerator", "denominator", "start", "stop", "step", "args", "nope")
        print(cls.__name__, getattr(spec, "__name__", type(spec).__name__), [hasattr(mk, n) for n in names])
    attempt(cls.__name__ + "(spec=int).real type", lambda c=cls: type(c(spec=int).real).__name__)
    attempt(cls.__name__ + "(spec_set=float).real", lambda c=cls: hasattr(c(spec_set=float), "real"))
auto = mock.create_autospec(int)
print("create_autospec(int)", [hasattr(auto, n) for n in ("real", "imag", "numerator", "denominator", "bit_length", "nope")])
