# CPython 3.12.3 parity fixture for the 100% native `sqlite3` (issue #3647).
#
# Version-independent: the linked SQLite version is checked for shape only,
# and no object addresses, thread ids or file paths are printed.

import datetime
import os
import sqlite3
import sqlite3.dbapi2
import sqlite3.dump
import sys
import tempfile
import threading
import warnings


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as e:
        print(label, "!!", type(e).__name__, ascii(str(e)))


# ── 1. Module surface and constants ─────────────────────────────────────────
print("== 1. module ==")
print(sqlite3.apilevel, sqlite3.paramstyle, sqlite3.threadsafety in (0, 1, 3))
print(sqlite3.PARSE_DECLTYPES, sqlite3.PARSE_COLNAMES, sqlite3.LEGACY_TRANSACTION_CONTROL)
print(
    type(sqlite3.sqlite_version).__name__,
    type(sqlite3.sqlite_version_info).__name__,
    len(sqlite3.sqlite_version_info),
    sqlite3.sqlite_version == ".".join(map(str, sqlite3.sqlite_version_info)),
)
for name in (
    "SQLITE_OK", "SQLITE_DENY", "SQLITE_IGNORE", "SQLITE_ERROR", "SQLITE_CONSTRAINT",
    "SQLITE_DONE", "SQLITE_ROW", "SQLITE_CREATE_INDEX", "SQLITE_CREATE_TABLE",
    "SQLITE_CREATE_TEMP_INDEX", "SQLITE_CREATE_TEMP_TABLE", "SQLITE_CREATE_TEMP_TRIGGER",
    "SQLITE_CREATE_TEMP_VIEW", "SQLITE_CREATE_TRIGGER", "SQLITE_CREATE_VIEW",
    "SQLITE_DROP_INDEX", "SQLITE_DROP_TABLE", "SQLITE_DROP_TEMP_INDEX",
    "SQLITE_DROP_TEMP_TABLE", "SQLITE_DROP_TEMP_TRIGGER", "SQLITE_DROP_TEMP_VIEW",
    "SQLITE_DROP_TRIGGER", "SQLITE_DROP_VIEW", "SQLITE_SELECT", "SQLITE_INSERT",
    "SQLITE_UPDATE", "SQLITE_DELETE", "SQLITE_READ", "SQLITE_PRAGMA", "SQLITE_TRANSACTION",
    "SQLITE_ATTACH", "SQLITE_DETACH", "SQLITE_ALTER_TABLE", "SQLITE_REINDEX",
    "SQLITE_ANALYZE", "SQLITE_CREATE_VTABLE", "SQLITE_DROP_VTABLE", "SQLITE_FUNCTION",
    "SQLITE_SAVEPOINT", "SQLITE_RECURSIVE", "SQLITE_LIMIT_LENGTH", "SQLITE_LIMIT_SQL_LENGTH",
    "SQLITE_LIMIT_COLUMN", "SQLITE_LIMIT_EXPR_DEPTH", "SQLITE_LIMIT_COMPOUND_SELECT",
    "SQLITE_LIMIT_VDBE_OP", "SQLITE_LIMIT_FUNCTION_ARG", "SQLITE_LIMIT_ATTACHED",
    "SQLITE_LIMIT_LIKE_PATTERN_LENGTH", "SQLITE_LIMIT_VARIABLE_NUMBER",
    "SQLITE_LIMIT_TRIGGER_DEPTH", "SQLITE_LIMIT_WORKER_THREADS",
    "SQLITE_CONSTRAINT_UNIQUE", "SQLITE_CONSTRAINT_NOTNULL", "SQLITE_BUSY_TIMEOUT",
):
    print(" ", name, getattr(sqlite3, name))
print("no __all__:", hasattr(sqlite3, "__all__"))
print("doc:", sqlite3.__doc__.splitlines()[1])
print("types:", sqlite3.Date is datetime.date, sqlite3.Time is datetime.time,
      sqlite3.Timestamp is datetime.datetime, sqlite3.Binary is memoryview)
print("ticks:", sqlite3.DateFromTicks(0) == datetime.date.fromtimestamp(0),
      sqlite3.TimestampFromTicks(0) == datetime.datetime.fromtimestamp(0),
      sqlite3.TimeFromTicks(0) == datetime.datetime.fromtimestamp(0).time())
print("classes:", [c.__module__ + "." + c.__qualname__ for c in (
    sqlite3.Connection, sqlite3.Cursor, sqlite3.Row, sqlite3.Blob, sqlite3.PrepareProtocol)])
print("docs:", sqlite3.Connection.__doc__, "|", sqlite3.Cursor.__doc__, "|",
      sqlite3.PrepareProtocol.__doc__, "|", sqlite3.Row.__doc__, "|", sqlite3.Blob.__doc__)
print("connect doc:", sqlite3.connect.__doc__.splitlines()[0])
print("adapters keys:", sorted(k[0].__name__ for k in sqlite3.adapters))
print("converters keys:", sorted(sqlite3.converters))
print("collections:", sqlite3.collections.__name__, sqlite3.datetime.__name__, sqlite3.time.__name__)


# ── 2. Exceptions ───────────────────────────────────────────────────────────
print("== 2. exceptions ==")
names = ["Warning", "Error", "InterfaceError", "DatabaseError", "DataError",
         "OperationalError", "IntegrityError", "InternalError", "ProgrammingError",
         "NotSupportedError"]
for name in names:
    cls = getattr(sqlite3, name)
    print(" ", name, cls.__module__, [b.__name__ for b in cls.__mro__[1:-2]], cls.__doc__)
con = sqlite3.connect(":memory:")
print("conn attrs:", all(getattr(con, n) is getattr(sqlite3, n) for n in names))
con.execute("CREATE TABLE p (id INTEGER PRIMARY KEY)")
con.execute("CREATE TABLE c (pid INTEGER REFERENCES p(id), v TEXT NOT NULL CHECK (v != 'x'))")
for label, sql in [
    ("notnull", "INSERT INTO c VALUES (1, NULL)"),
    ("check", "INSERT INTO c VALUES (1, 'x')"),
    ("pk", "INSERT INTO p VALUES (1), (1)"),
    ("fk_off", "INSERT INTO c VALUES (99, 'a')"),
    ("no_table", "SELECT * FROM nope"),
    ("syntax", "SELEC 1"),
    ("no_column", "SELECT nope FROM p"),
]:
    try:
        con.execute(sql)
        print(" ", label, "ok")
    except sqlite3.Error as e:
        print(" ", label, type(e).__name__, e.sqlite_errorcode, e.sqlite_errorname, str(e))
print("fk default:", con.execute("PRAGMA foreign_keys").fetchone())
con.execute("PRAGMA foreign_keys = ON")
try:
    con.execute("INSERT INTO c VALUES (98, 'a')")
except sqlite3.IntegrityError as e:
    print("fk on:", e.sqlite_errorname, str(e))
e = sqlite3.DatabaseError("plain", 2)
print("plain error:", e.args, hasattr(e, "sqlite_errorcode"))
con.close()


# ── 3. Connections, cursors, parameters ─────────────────────────────────────
print("== 3. cursors ==")
con = sqlite3.connect(":memory:")
cur = con.cursor()
print("fresh:", cur.description, cur.rowcount, cur.lastrowid, cur.arraysize, cur.connection is con)
cur.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL, data BLOB)")
cur.execute("INSERT INTO t (name, score, data) VALUES (?, ?, ?)", ("a", 1.5, b"\x00\x01"))
print("insert:", cur.rowcount, cur.lastrowid, con.total_changes)
cur.execute("INSERT INTO t (name, score) VALUES (:name, :score)", {"name": "b", "score": 2})
cur.execute("INSERT INTO t (name, score) VALUES (@n, $s)", {"n": "c", "s": 3.25})
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    cur.execute("INSERT INTO t (name, score) VALUES (?1, ?2)", ["d", 4])
print("?NNN warnings:", [str(w.message)[:22] for w in caught])
cur.executemany("INSERT INTO t (name, score) VALUES (?, ?)", [("e", 5), ("f", 6)])
print("many:", cur.rowcount, cur.lastrowid)
cur.executemany("INSERT INTO t (name) VALUES (?)", iter([("g",), ("h",)]))
print("many iter:", cur.rowcount)
cur.execute("SELECT id, name, score FROM t ORDER BY id")
print("desc:", cur.description)
print("rowcount select:", cur.rowcount)
print("one:", cur.fetchone())
print("many2:", cur.fetchmany(2))
cur.arraysize = 3
print("many default:", cur.fetchmany())
print("rest:", cur.fetchall())
print("exhausted:", cur.fetchone(), cur.fetchall(), cur.fetchmany(4))
print("fetchmany(0):", len(cur.execute("SELECT id FROM t").fetchmany(0)))
print("fetchmany(-1):", len(cur.execute("SELECT id FROM t").fetchmany(-1)))
print("fetchmany(size=2):", cur.execute("SELECT id FROM t").fetchmany(size=2))
print("iter:", [r[0] for r in cur.execute("SELECT name FROM t WHERE id < 4")])
print("iter is self:", iter(cur) is cur)
print("returning:", cur.execute("INSERT INTO t (name) VALUES ('r') RETURNING id, name").rowcount,
      cur.fetchall(), cur.rowcount)
print("update:", cur.execute("UPDATE t SET score = score + 1 WHERE score > 2").rowcount)
print("delete:", cur.execute("DELETE FROM t WHERE name IN ('g', 'h')").rowcount)
print("ddl:", cur.execute("CREATE TABLE u (x)").rowcount, cur.description)
print("comment only:", cur.execute("  /* c */ -- x\n").description, cur.rowcount)
print("str params:", con.execute("SELECT ?, ?", "xy").fetchall())
print("bytes params:", con.execute("SELECT ?", b"A").fetchall())
print("types:", con.execute("SELECT ?, ?, ?, ?, ?, ?", (None, True, 2**62, 1e300, "é", bytearray(b"z"))).fetchall())
print("memoryview:", con.execute("SELECT ?", (memoryview(b"mv"),)).fetchone())


class MyInt(int):
    pass


class MyStr(str):
    pass


print("subclasses:", con.execute("SELECT ?, ?", (MyInt(7), MyStr("s"))).fetchone())
print("typeof:", con.execute("SELECT typeof(?), typeof(?), typeof(?), typeof(?), typeof(?)",
                            (1, 1.0, "t", b"b", None)).fetchone())
print("empty blob:", con.execute("SELECT ?, typeof(?)", (b"", b"")).fetchone())

show("wrong count", lambda: con.execute("SELECT ?, ?", (1,)))
show("missing named", lambda: con.execute("SELECT :a, :b", {"a": 1}))
show("missing $named", lambda: con.execute("SELECT $zz", {}))
show("dict for qmark", lambda: con.execute("SELECT ?", {"a": 1}))
show("generator params", lambda: con.execute("SELECT ?", (x for x in [1])))
show("set params", lambda: con.execute("SELECT ?", {1}))
show("unsupported type", lambda: con.execute("SELECT ?", (object(),)))
show("overflow", lambda: con.execute("SELECT ?", (2**63,)))
show("two statements", lambda: con.execute("SELECT 1; SELECT 2"))
show("many select", lambda: con.executemany("SELECT ?", [(1,)]))
show("many not iterable", lambda: con.executemany("INSERT INTO u VALUES (?)", 5))
show("null char", lambda: con.execute("SELECT 1\x00"))
show("execute int", lambda: con.cursor().execute(5))
show("execute no args", lambda: con.cursor().execute())
show("execute 3 args", lambda: con.cursor().execute("SELECT 1", (), 3))
show("executescript int", lambda: con.cursor().executescript(5))
show("arraysize str", lambda: setattr(cur, "arraysize", "x"))
show("rowcount readonly", lambda: setattr(cur, "rowcount", 1))
show("description readonly", lambda: setattr(cur, "description", 1))
show("lastrowid readonly", lambda: setattr(cur, "lastrowid", 1))
show("connection no dict", lambda: setattr(con, "foo", 1))
show("cursor no dict", lambda: setattr(cur, "foo", 1))

with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print("named with seq:", con.execute("SELECT :a, :b", (1, 2)).fetchone())
print("warnings:", [(w.category.__name__, str(w.message)) for w in caught])

print("setinputsizes:", cur.setinputsizes([1]), cur.setoutputsize(1), cur.setoutputsize(1, 0))
con.close()


# ── 4. executescript and transactions ───────────────────────────────────────
print("== 4. transactions ==")
con = sqlite3.connect(":memory:")
traced = []
con.set_trace_callback(traced.append)
print("defaults:", con.isolation_level, con.autocommit, con.in_transaction)
con.execute("CREATE TABLE tx (v)")
con.execute("INSERT INTO tx VALUES (1)")
print("after dml:", con.in_transaction)
con.commit()
con.execute("INSERT INTO tx VALUES (2)")
con.rollback()
print("after rollback:", con.execute("SELECT v FROM tx").fetchall(), con.in_transaction)
with con:
    con.execute("INSERT INTO tx VALUES (3)")
print("with commit:", con.execute("SELECT v FROM tx").fetchall(), con.in_transaction)
try:
    with con:
        con.execute("INSERT INTO tx VALUES (4)")
        raise KeyError("boom")
except KeyError:
    pass
print("with rollback:", con.execute("SELECT v FROM tx").fetchall())
print("with returns:", con.__enter__() is con, con.__exit__(None, None, None))
for level in ("deferred", "Immediate", "EXCLUSIVE", ""):
    con.isolation_level = level
    print("  iso:", repr(con.isolation_level))
con.isolation_level = "IMMEDIATE"
con.execute("INSERT INTO tx VALUES (5)")
con.commit()
con.isolation_level = None
con.execute("INSERT INTO tx VALUES (6)")
print("iso None:", con.in_transaction, con.isolation_level)
show("iso bad", lambda: setattr(con, "isolation_level", "bogus"))
show("iso type", lambda: setattr(con, "isolation_level", 1))
con.isolation_level = ""
con.execute("INSERT INTO tx VALUES (7)")
print("before script:", con.in_transaction)
con.executescript("INSERT INTO tx VALUES (8); INSERT INTO tx VALUES (9);")
print("after script:", con.in_transaction, [r[0] for r in con.execute("SELECT v FROM tx")])
con.set_trace_callback(None)
print("trace:", traced)
show("autocommit bad", lambda: setattr(con, "autocommit", 2))
con.autocommit = False
print("ac False:", con.autocommit, con.in_transaction)
con.execute("INSERT INTO tx VALUES (10)")
con.rollback()
print("ac rollback:", con.in_transaction, con.execute("SELECT count(*) FROM tx").fetchone())
con.autocommit = True
print("ac True:", con.autocommit, con.in_transaction)
con.execute("INSERT INTO tx VALUES (11)")
print("ac True dml:", con.in_transaction)
con.commit()
con.rollback()
con.autocommit = sqlite3.LEGACY_TRANSACTION_CONTROL
print("ac legacy:", con.autocommit)
con.close()

c2 = sqlite3.connect(":memory:", autocommit=False, isolation_level=None)
print("connect ac False:", c2.autocommit, c2.in_transaction, c2.isolation_level)
c2.close()
show("connect bad ac", lambda: sqlite3.connect(":memory:", autocommit="yes"))
show("connect bad iso", lambda: sqlite3.connect(":memory:", isolation_level="x"))
show("connect bad timeout", lambda: sqlite3.connect(":memory:", timeout="x"))
show("connect bad db", lambda: sqlite3.connect(5))
show("connect no args", lambda: sqlite3.connect())
show("connect bad kw", lambda: sqlite3.connect(":memory:", bogus=1))

with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "file.db")
    a = sqlite3.connect(path)
    a.execute("CREATE TABLE f (x)")
    a.execute("INSERT INTO f VALUES ('persisted')")
    a.commit()
    a.close()
    b = sqlite3.connect(path.encode())
    print("file db:", b.execute("SELECT x FROM f").fetchall())
    b.close()
    ro = sqlite3.connect("file:" + path.replace(os.sep, "/") + "?mode=ro", uri=True)
    show("read only", lambda: ro.execute("INSERT INTO f VALUES (1)"))
    ro.close()
    show("missing dir", lambda: sqlite3.connect(os.path.join(tmp, "no", "such.db")))


# ── 5. Row and factories ────────────────────────────────────────────────────
print("== 5. rows ==")
con = sqlite3.connect(":memory:")
con.row_factory = sqlite3.Row
r = con.execute("SELECT 1 AS Id, 'x' AS Name, 2.5 AS ratio").fetchone()
r2 = con.execute("SELECT 1 AS Id, 'x' AS Name, 2.5 AS ratio").fetchone()
r3 = con.execute("SELECT 1 AS id, 'x' AS Name, 2.5 AS ratio").fetchone()
print("type:", type(r).__name__, len(r), r.keys(), list(r), tuple(r))
print("index:", r[0], r[-1], r[1:], r[::-1], r[True])
print("names:", r["id"], r["ID"], r["Name"], r["NAME"], r["Ratio"])
print("eq:", r == r2, r != r2, r == r3, r != r3, r == (1, "x", 2.5), hash(r) == hash(r2))
print("contains:", "x" in r, 3 in r, list(reversed(r)))
import collections.abc
print("sequence:", isinstance(r, collections.abc.Sequence), issubclass(sqlite3.Row, collections.abc.Sequence))
show("missing key", lambda: r["nope"])
show("bad index", lambda: r[10])
show("float index", lambda: r[1.5])
show("lt", lambda: r < r2)
cur = con.cursor()
print("cursor rf:", cur.row_factory is sqlite3.Row)
plain = sqlite3.Cursor(con)
print("Cursor() rf:", plain.row_factory)
show("Row(list)", lambda: sqlite3.Row(cur, [1]))
show("Row(int)", lambda: sqlite3.Row(1, (1,)))
cur.execute("SELECT 5 AS five")
manual = sqlite3.Row(cur, (5,))
print("manual row:", manual.keys(), manual["FIVE"], manual[0])


class MyRow(sqlite3.Row):
    def describe(self):
        return dict(zip(self.keys(), self))


con.row_factory = MyRow
print("row subclass:", con.execute("SELECT 1 AS a, 2 AS b").fetchone().describe())
con.row_factory = lambda c, row: {d[0]: v for d, v in zip(c.description, row)}
print("dict factory:", con.execute("SELECT 1 AS a, 'z' AS b").fetchone())
cur = con.cursor()
cur.row_factory = None
print("cursor override:", cur.execute("SELECT 1 AS a").fetchone())
con.row_factory = None
con.execute("CREATE TABLE tf (x TEXT)")
con.execute("INSERT INTO tf VALUES ('café')")
con.execute("INSERT INTO tf VALUES (?)", (b"ab\xff\xfecd",))
print("text default:", con.execute("SELECT x FROM tf LIMIT 1").fetchone())
show("bad utf8", lambda: con.execute("SELECT CAST(x AS TEXT) AS col FROM tf").fetchall())
con.text_factory = bytes
print("text bytes:", con.execute("SELECT CAST(x AS TEXT) FROM tf").fetchall())
con.text_factory = bytearray
print("text bytearray:", con.execute("SELECT x FROM tf LIMIT 1").fetchall())
con.text_factory = lambda b: b.decode("latin-1").upper()
print("text custom:", con.execute("SELECT CAST(x AS TEXT) FROM tf").fetchall())
con.text_factory = str
print("text_factory is str:", con.text_factory is str)
con.close()


# ── 6. User-defined functions, aggregates, collations, hooks ────────────────
print("== 6. callbacks ==")
con = sqlite3.connect(":memory:")
calls = []


def det(x):
    calls.append(x)
    return x * 2


con.create_function("det", 1, det, deterministic=True)
con.create_function("nondet", 0, lambda: 42)
con.create_function("varargs", -1, lambda *a: len(a))
con.create_function("kinds", 1, lambda v: type(v).__name__)
con.create_function(name="kw", narg=1, func=lambda v: v)
print("udf:", con.execute("SELECT det(21), nondet(), varargs(1, 2, 3), varargs(), kw('k')").fetchone())
print("kinds:", con.execute("SELECT kinds(1), kinds(1.5), kinds('s'), kinds(x'00'), kinds(NULL)").fetchone())
con.execute("CREATE TABLE n (v)")
con.executemany("INSERT INTO n VALUES (?)", [(i,) for i in range(5)])
con.execute("CREATE INDEX n_det ON n (det(v))")
show("nondet index", lambda: con.execute("CREATE INDEX n_nondet ON n (nondet())"))
print("returns:", con.execute("SELECT det('ab'), det(x'01')").fetchone())


def boom(x):
    raise ValueError("udf failed")


con.create_function("boom", 1, boom)
show("udf raises", lambda: con.execute("SELECT boom(1)").fetchall())
con.create_function("bad_ret", 0, lambda: [1])
show("udf bad return", lambda: con.execute("SELECT bad_ret()").fetchall())
con.create_function("big_ret", 0, lambda: 2**70)
show("udf overflow", lambda: con.execute("SELECT big_ret()").fetchall())
con.create_function("det", 1, None)
show("udf None", lambda: con.execute("SELECT det(1)").fetchall())
show("create_function bad name", lambda: con.create_function(1, 1, len))
show("create_function bad narg", lambda: con.create_function("f", "x", len))


class Avg:
    def __init__(self):
        self.total, self.n = 0, 0

    def step(self, v):
        self.total += v
        self.n += 1

    def finalize(self):
        return self.total / self.n if self.n else None


con.create_aggregate("avg2", 1, Avg)
print("agg:", con.execute("SELECT avg2(v) FROM n").fetchone(),
      con.execute("SELECT avg2(v) FROM n WHERE v > 99").fetchone())


class StepFails(Avg):
    def step(self, v):
        raise RuntimeError("step")


class FinalFails(Avg):
    def finalize(self):
        raise RuntimeError("final")


class NoFinal:
    def step(self, v):
        pass


class InitFails:
    def __init__(self):
        raise RuntimeError("init")


for name, cls in [("stepfails", StepFails), ("finalfails", FinalFails),
                  ("nofinal", NoFinal), ("initfails", InitFails)]:
    con.create_aggregate(name, 1, cls)
    show("agg " + name, lambda name=name: con.execute(f"SELECT {name}(v) FROM n").fetchall())
show("create_aggregate kw", lambda: con.create_aggregate(name="k", n_arg=1, aggregate_class=Avg))


class WinSum:
    def __init__(self):
        self.total = 0

    def step(self, v):
        self.total += v

    def inverse(self, v):
        self.total -= v

    def value(self):
        return self.total

    def finalize(self):
        return self.total


con.create_window_function("winsum", 1, WinSum)
print("window:", con.execute(
    "SELECT v, winsum(v) OVER (ORDER BY v ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM n"
).fetchall())
con.create_window_function("winsum", 1, None)
show("window removed", lambda: con.execute("SELECT winsum(v) OVER () FROM n").fetchall())


def rev(a, b):
    return (a < b) - (a > b)


con.create_collation("rev", rev)
print("collation:", [r[0] for r in con.execute("SELECT v FROM n ORDER BY v COLLATE rev")])
con.create_collation("odd-name!", lambda a, b: 0)
print("collation name:", con.execute("SELECT 'a' = 'b' COLLATE \"odd-name!\"").fetchone())
con.create_collation("nonint", lambda a, b: "x")
print("collation nonint:", con.execute("SELECT 'a' = 'b' COLLATE nonint").fetchone())


def coll_fail(a, b):
    raise ZeroDivisionError("collation")


con.create_collation("fails", coll_fail)
show("collation raises", lambda: con.execute("SELECT 'a' = 'b' COLLATE fails").fetchall())
con.create_collation("rev", None)
show("collation removed", lambda: con.execute("SELECT 1 ORDER BY 1 COLLATE rev").fetchall())
show("collation not callable", lambda: con.create_collation("x", 1))

actions = []


def authorizer(action, arg1, arg2, dbname, source):
    actions.append((action, arg1, arg2, dbname))
    if action == sqlite3.SQLITE_DELETE:
        return sqlite3.SQLITE_DENY
    if action == sqlite3.SQLITE_READ and arg2 == "secret":
        return sqlite3.SQLITE_IGNORE
    return sqlite3.SQLITE_OK


con.execute("CREATE TABLE s (public, secret)")
con.execute("INSERT INTO s VALUES (1, 2)")
con.set_authorizer(authorizer)
print("auth ignore:", con.execute("SELECT public, secret FROM s").fetchall())
show("auth deny", lambda: con.execute("DELETE FROM s"))
print("auth actions:", sorted(set(a[0] for a in actions)))
con.set_authorizer(lambda *args: "not an int")
show("auth bad return", lambda: con.execute("SELECT 1"))
con.set_authorizer(None)
print("auth cleared:", con.execute("SELECT count(*) FROM s").fetchone())

ticks = [0]


def progress():
    ticks[0] += 1
    return ticks[0] > 3


con.set_progress_handler(progress, 1)
show("progress abort", lambda: con.execute(
    "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c LIMIT 100000) SELECT sum(x) FROM c"
).fetchall())
con.set_progress_handler(lambda: 1 / 0, 1)
show("progress raises", lambda: con.execute("SELECT 1").fetchall())
con.set_progress_handler(None, 0)
print("progress cleared:", con.execute("SELECT 2").fetchone())

statements = []
con.set_trace_callback(statements.append)
con.execute("SELECT ?, ?", (1, "two")).fetchall()
con.set_trace_callback(None)
con.execute("SELECT 3")
print("trace:", statements)

unraisable = []
old_hook = sys.unraisablehook
sys.unraisablehook = unraisable.append
sqlite3.enable_callback_tracebacks(True)
show("traceback udf", lambda: con.execute("SELECT boom(1)").fetchall())
con.set_trace_callback(lambda s: 1 / 0)
con.execute("SELECT 4")
con.set_trace_callback(None)
sqlite3.enable_callback_tracebacks(False)
show("no traceback", lambda: con.execute("SELECT boom(1)").fetchall())
sys.unraisablehook = old_hook
print("unraisable:", [(u.exc_type.__name__, str(u.exc_value), u.err_msg, u.object is boom)
                      for u in unraisable])
show("enable_callback_tracebacks str", lambda: sqlite3.enable_callback_tracebacks("x"))
con.close()


# ── 7. Adapters and converters ──────────────────────────────────────────────
print("== 7. adapters ==")


class Point:
    def __init__(self, x, y):
        self.x, self.y = x, y

    def __repr__(self):
        return f"Point({self.x}, {self.y})"


class Conforming:
    def __conform__(self, protocol):
        if protocol is sqlite3.PrepareProtocol:
            return "7;8"


sqlite3.register_adapter(Point, lambda p: f"{p.x};{p.y}")
sqlite3.register_converter("Point", lambda s: Point(*map(float, s.split(b";"))))
print("registered:", (Point, sqlite3.PrepareProtocol) in sqlite3.adapters, "POINT" in sqlite3.converters)
print("adapt:", sqlite3.adapt(Point(1, 2)), sqlite3.adapt(Conforming()),
      sqlite3.adapt(5, sqlite3.PrepareProtocol, "alt"), sqlite3.adapt(object(), None, None))
show("adapt fails", lambda: sqlite3.adapt(object()))
show("register_converter bad", lambda: sqlite3.register_converter(1, str))
print("register_adapter non-type:", sqlite3.register_adapter(1, str))
del sqlite3.adapters[(1, sqlite3.PrepareProtocol)]
con = sqlite3.connect(":memory:", detect_types=sqlite3.PARSE_DECLTYPES | sqlite3.PARSE_COLNAMES)
con.execute("CREATE TABLE g (p point, q POINT NOT NULL, r 'point(3)', plain TEXT)")
con.execute("INSERT INTO g VALUES (?, ?, ?, ?)", (Point(1, 2), Point(3, 4), Conforming(), "5;6"))
con.execute("INSERT INTO g VALUES (NULL, ?, '', NULL)", (Point(0, 0),))
cur = con.execute('SELECT p, q, plain AS "plain [point]", plain AS "x  [point]", plain AS "[point] y", r FROM g')
print("conv desc:", [d[0] for d in cur.description])
print("conv rows:", cur.fetchall())
con.close()
con = sqlite3.connect(":memory:", detect_types=sqlite3.PARSE_DECLTYPES)
con.execute("CREATE TABLE d (d DATE, ts TIMESTAMP)")
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    con.execute("INSERT INTO d VALUES (?, ?)", (datetime.date(2024, 2, 29),
                                                datetime.datetime(2024, 2, 29, 13, 14, 15, 1600)))
    con.execute("INSERT INTO d VALUES ('2000-01-02', '2000-01-02 03:04:05')")
    print("defaults:", con.execute("SELECT d, ts FROM d").fetchall())
    print("raw:", con.execute("SELECT CAST(d AS TEXT) AS t, CAST(ts AS TEXT) AS u FROM d").fetchall())
print("default warnings:", [(w.category.__name__, str(w.message)) for w in caught])
con.close()


# ── 8. iterdump, backup, serialize, blobs, limits, complete_statement ───────
print("== 8. utilities ==")
src = sqlite3.connect(":memory:")
src.executescript("""
    CREATE TABLE "we""ird" (id INTEGER PRIMARY KEY AUTOINCREMENT, "na""me" TEXT, v BLOB);
    INSERT INTO "we""ird" ("na""me", v) VALUES ('O''Neil', x'0102'), (NULL, NULL);
    CREATE INDEX idx ON "we""ird" ("na""me");
    CREATE VIEW vw AS SELECT * FROM "we""ird";
    CREATE TRIGGER trg AFTER INSERT ON "we""ird" BEGIN SELECT 1; END;
""")
dump = src.iterdump()
print("dump type:", type(dump).__name__, next(dump))
for line in dump:
    print("  ", line)
print("dump module:", list(sqlite3.dump._iterdump(src)) == list(src.iterdump()))
print("dump vars:", [k for k in vars(sqlite3.dump) if not k.startswith("__")])

dst = sqlite3.connect(":memory:")
steps = []
src.backup(dst, pages=1, progress=lambda status, remaining, total: steps.append((status, remaining)))
print("backup:", dst.execute('SELECT * FROM "we""ird"').fetchall(), steps[-1], len(steps) > 1)
show("backup self", lambda: src.backup(src))
show("backup bad target", lambda: src.backup(1))
show("backup bad progress", lambda: src.backup(dst, progress=1))
raw = src.serialize()
print("serialize:", type(raw).__name__, raw[:15])
fresh = sqlite3.connect(":memory:")
fresh.deserialize(raw)
print("deserialize:", fresh.execute('SELECT count(*) FROM "we""ird"').fetchone())
fresh.close()
dst.close()

con = sqlite3.connect(":memory:")
con.execute("CREATE TABLE b (data BLOB)")
con.execute("INSERT INTO b VALUES (zeroblob(10))")
with con.blobopen("b", "data", 1) as blob:
    print("blob:", len(blob), blob.tell(), blob.read(), blob.tell())
    blob.seek(0)
    blob.write(b"hello")
    print("blob write:", blob.tell(), blob[0], blob[-1], blob[0:5], blob[::2], blob[2:2:3])
    show("blob reversed slice", lambda: blob[8:2:-2])
    show("blob empty strided slice", lambda: blob[5:2:2])
    blob[9] = 33
    blob[5:8] = b"ABC"
    blob.seek(-3, os.SEEK_END)
    print("blob end:", blob.read(), blob.read())
    blob.seek(2)
    blob.seek(1, os.SEEK_CUR)
    print("blob cur:", blob.tell(), blob.read(2))
    show("blob too long", lambda: blob.write(b"x" * 20))
    show("blob seek range", lambda: blob.seek(11))
    show("blob seek origin", lambda: blob.seek(0, 7))
    show("blob index", lambda: blob[10])
    show("blob byte", lambda: blob.__setitem__(0, 256))
    show("blob del", lambda: blob.__delitem__(0))
    show("blob slice size", lambda: blob.__setitem__(slice(0, 2), b"abc"))
    show("blob key", lambda: blob["x"])
print("blob data:", con.execute("SELECT data FROM b").fetchone())
show("blob closed", lambda: blob.read())
with con.blobopen("b", "data", 1, readonly=True) as ro:
    show("blob readonly", lambda: ro.write(b"z"))
show("blobopen missing row", lambda: con.blobopen("b", "data", 99))
show("Blob()", lambda: sqlite3.Blob())

print("limits:", con.getlimit(sqlite3.SQLITE_LIMIT_ATTACHED) > 0,
      con.setlimit(sqlite3.SQLITE_LIMIT_ATTACHED, 1) > 0, con.getlimit(sqlite3.SQLITE_LIMIT_ATTACHED))
show("limit bad category", lambda: con.getlimit(1234))
print("config:", con.getconfig(sqlite3.SQLITE_DBCONFIG_ENABLE_TRIGGER),
      con.setconfig(sqlite3.SQLITE_DBCONFIG_ENABLE_TRIGGER, False),
      con.getconfig(sqlite3.SQLITE_DBCONFIG_ENABLE_TRIGGER))
show("config bad op", lambda: con.getconfig(1))
print("complete:", [sqlite3.complete_statement(s) for s in
                    ("SELECT 1", "SELECT 1;", "SELECT 'a;", "CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1;", "")])
show("complete bad", lambda: sqlite3.complete_statement(5))
print("statement:", type(con("SELECT 1")).__name__)
show("call bad", lambda: con(5))
show("interrupt", lambda: con.interrupt())
con.close()


# ── 9. Subclasses and factories ─────────────────────────────────────────────
print("== 9. subclasses ==")


class TracingConnection(sqlite3.Connection):
    def __init__(self, *args, **kwargs):
        self.extra = kwargs.pop("factory", None) is TracingConnection
        super().__init__(*args, **kwargs)


class DictCursor(sqlite3.Cursor):
    def first(self):
        return self.fetchone()


con = sqlite3.connect(":memory:", factory=TracingConnection)
print("factory:", type(con).__name__, con.extra, isinstance(con, sqlite3.Connection))
cur = con.cursor(factory=DictCursor)
print("cursor factory:", type(cur).__name__, cur.execute("SELECT 9").first())
print("execute cursor:", type(con.execute("SELECT 1")).__name__)
show("bad cursor factory", lambda: con.cursor(lambda c: 1))
con.attr = 5
print("subclass dict:", con.attr)


class NoInit(sqlite3.Connection):
    def __init__(self, *args, **kwargs):
        pass


broken = sqlite3.connect(":memory:", factory=NoInit)
show("no base init", lambda: broken.execute("SELECT 1"))
show("no base init close", lambda: broken.close())


class BadCursor(sqlite3.Cursor):
    def __init__(self, con):
        pass


bad = BadCursor(con)
show("no base cursor init", lambda: bad.execute("SELECT 1"))
c = con.cursor()
c.close()
show("closed cursor", lambda: c.execute("SELECT 1"))
show("closed cursor fetch", lambda: c.fetchone())
con.close()
show("closed conn execute", lambda: con.execute("SELECT 1"))
show("closed conn commit", lambda: con.commit())
show("closed conn cursor", lambda: con.cursor())
show("closed conn in_transaction", lambda: con.in_transaction)
show("closed conn total_changes", lambda: con.total_changes)
show("closed conn isolation", lambda: con.isolation_level)
show("closed conn with", lambda: con.__enter__())
show("closed conn iterdump", lambda: con.iterdump())
print("closed close again:", con.close())

con = sqlite3.connect(":memory:", detect_types=sqlite3.PARSE_COLNAMES)
rc = con.cursor()
sqlite3.register_converter("recurse", lambda b: rc.fetchone())
show("recursive cursor", lambda: rc.execute('SELECT 1 AS "a [recurse]"').fetchone())
con.close()


# ── 10. Threads ─────────────────────────────────────────────────────────────
print("== 10. threads ==")
con = sqlite3.connect(":memory:")
shared = sqlite3.connect(":memory:", check_same_thread=False)
results = []


def worker():
    try:
        con.execute("SELECT 1")
        results.append("no error")
    except sqlite3.ProgrammingError as e:
        results.append(str(e).split(" The object")[0])
    results.append(shared.execute("SELECT 2").fetchone())


t = threading.Thread(target=worker)
t.start()
t.join()
print("threads:", results)
con.close()
shared.close()


# ── 11. Submodules ──────────────────────────────────────────────────────────
print("== 11. submodules ==")
print("dbapi2:", sqlite3.dbapi2.__name__, sqlite3.dbapi2.Connection is sqlite3.Connection,
      sqlite3.dbapi2.connect is sqlite3.connect, sqlite3.dbapi2.Row is sqlite3.Row,
      sqlite3.dbapi2.adapters is sqlite3.adapters, sqlite3.dbapi2.converters is sqlite3.converters)
from sqlite3 import dbapi2
print("from import:", dbapi2 is sqlite3.dbapi2, hasattr(sqlite3, "dbapi2"))
print("dbapi2 names:", all(hasattr(sqlite3.dbapi2, n) for n in (
    "apilevel", "paramstyle", "threadsafety", "sqlite_version", "sqlite_version_info",
    "Date", "Time", "Timestamp", "DateFromTicks", "TimeFromTicks", "TimestampFromTicks",
    "Binary", "Error", "SQLITE_OK", "PARSE_COLNAMES", "register_adapter", "adapt")))
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    print("version:", sqlite3.version, sqlite3.version_info, sqlite3.dbapi2.version)
print("version warnings:", [(w.category.__name__, str(w.message)) for w in caught])
show("missing attr", lambda: sqlite3.nope)
show("missing dbapi2 attr", lambda: sqlite3.dbapi2.nope)
print("dump:", sqlite3.dump.__name__, sqlite3.dump._iterdump.__name__)

# Adapting a base type forces every value through the registry.
sqlite3.register_adapter(int, lambda i: i * 10)
con = sqlite3.connect(":memory:")
print("int adapter:", con.execute("SELECT ?, ?", (4, True)).fetchone())
del sqlite3.adapters[(int, sqlite3.PrepareProtocol)]
print("int adapter removed:", con.execute("SELECT ?", (4,)).fetchone())
con.close()

# Audit events (hooks cannot be removed, so this runs last).
audit = []
sys.addaudithook(
    lambda event, args: audit.append((event, type(args[0]).__name__))
    if event.startswith("sqlite3.") else None
)
con = sqlite3.connect(":memory:", factory=TracingConnection)
con.enable_load_extension(False)
con.close()
print("audit:", audit)
print("DONE")
