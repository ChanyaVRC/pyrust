# Parity fixture for the native-Rust `decimal` module (issue #3697).
#
# Exercises the surface of CPython 3.12's C `_decimal`: the module namespace,
# the signal hierarchy, contexts and their isolation, `Decimal` construction,
# arithmetic, comparisons / hashing, every General Decimal Arithmetic method,
# `__format__`, pickling, copying and subclassing.
import contextvars
import copy
import decimal
import math
import numbers
import pickle
import threading
from decimal import (
    BasicContext,
    Clamped,
    Context,
    ConversionSyntax,
    Decimal,
    DecimalException,
    DecimalTuple,
    DefaultContext,
    DivisionByZero,
    DivisionImpossible,
    DivisionUndefined,
    ExtendedContext,
    FloatOperation,
    Inexact,
    InvalidContext,
    InvalidOperation,
    Overflow,
    Rounded,
    Subnormal,
    Underflow,
    getcontext,
    localcontext,
    setcontext,
)
from fractions import Fraction

D = Decimal


def t(label, fn, *args, **kwargs):
    """Print the result of `fn`, or the exception it raises."""
    try:
        result = fn(*args, **kwargs)
    except Exception as exc:  # noqa: BLE001 - the fixture pins the type
        print(label, "!!", type(exc).__name__, exc)
    else:
        print(label, "->", repr(result))


def flags_of(ctx):
    return sorted(k.__name__ for k, v in ctx.flags.items() if v)


def traps_of(ctx):
    return sorted(k.__name__ for k, v in ctx.traps.items() if v)


def fresh(prec=28, **kwargs):
    ctx = Context(prec=prec, **kwargs)
    return ctx


print("=== 1. module namespace ===")
print([n for n in vars(decimal) if not (n.startswith("__") and n.endswith("__"))])
print(decimal.__name__, decimal.__version__, decimal.__libmpdec_version__)
print(decimal.__doc__)
print(hasattr(decimal, "__all__"))
for name in (
    "ROUND_UP",
    "ROUND_DOWN",
    "ROUND_CEILING",
    "ROUND_FLOOR",
    "ROUND_HALF_UP",
    "ROUND_HALF_DOWN",
    "ROUND_HALF_EVEN",
    "ROUND_05UP",
    "MAX_PREC",
    "MAX_EMAX",
    "MIN_EMIN",
    "MIN_ETINY",
    "HAVE_THREADS",
    "HAVE_CONTEXTVAR",
):
    print(name, repr(getattr(decimal, name)))
print(Decimal, Context, Decimal.__module__, Context.__module__)
print(Decimal.__name__, Decimal.__qualname__, Context.__qualname__)
print(Decimal.__mro__, Context.__mro__)
print(type(Decimal), type(Context))
print(Decimal.__doc__)
print(Context.__doc__)
print(sorted(n for n in dir(Decimal) if not n.startswith("__")))
# `flags` / `traps` are served by the C type's `tp_getattro`, so `dir()` does
# not list them in CPython.
print(sorted(n for n in dir(Context) if not n.startswith("__") and n not in ("flags", "traps")))

print("=== 2. DecimalTuple ===")
print(DecimalTuple, DecimalTuple.__module__, DecimalTuple._fields, DecimalTuple.__mro__)
dt = DecimalTuple(0, (1, 2), -1)
print(dt, dt.sign, dt.digits, dt.exponent, dt == (0, (1, 2), -1), dt._asdict())
print(D(dt), type(D("1.5").as_tuple()) is DecimalTuple)
t("DecimalTuple()", DecimalTuple)

print("=== 3. signal hierarchy ===")
for exc in (
    DecimalException,
    Clamped,
    Rounded,
    Inexact,
    Subnormal,
    Underflow,
    Overflow,
    DivisionByZero,
    FloatOperation,
    InvalidOperation,
    ConversionSyntax,
    DivisionImpossible,
    DivisionUndefined,
    InvalidContext,
):
    print(exc.__name__, exc.__module__, [b.__name__ for b in exc.__bases__])
    print("   ", [c.__name__ for c in exc.__mro__])
print(issubclass(DivisionByZero, ZeroDivisionError), issubclass(FloatOperation, TypeError))
print(issubclass(Underflow, (Inexact, Rounded, Subnormal)), issubclass(Overflow, ArithmeticError))
e = InvalidOperation("boom", 3)
print(repr(e), str(e), e.args)
try:
    raise DivisionByZero("x")
except ZeroDivisionError as exc:
    print("caught", type(exc).__name__, exc)

print("=== 4. template contexts ===")
print(DefaultContext)
print(BasicContext)
print(ExtendedContext)
print(repr(getcontext()) == repr(DefaultContext), getcontext() is DefaultContext)
print(getcontext() is getcontext())
print(type(DefaultContext.flags).__name__, type(DefaultContext.traps).__name__)

print("=== 5. Context construction ===")
c = Context()
print(c)
c = Context(prec=5, rounding=decimal.ROUND_DOWN, Emin=-9, Emax=9, capitals=0, clamp=1)
print(c)
c = Context(7, decimal.ROUND_UP, -99, 99, 0, 1, [Inexact], [Overflow, Rounded])
print(c)
t("Context(partial dicts)", Context, flags={Inexact: True, Rounded: False}, traps={Overflow: 1, Clamped: 0})
c = Context(flags=dict.fromkeys(Context().flags, 0) | {Inexact: True}, traps=dict.fromkeys(Context().flags, False) | {Overflow: 1})
print(c)
c = Context(flags=[], traps=[])
print(c)
c = Context(prec=None, rounding=None, Emin=None, Emax=None, capitals=None, clamp=None, flags=None, traps=None)
print(c)
t("Context(prec=0)", Context, prec=0)
t("Context(prec=-1)", Context, prec=-1)
t("Context(prec='5')", Context, prec="5")
t("Context(prec=1.5)", Context, prec=1.5)
t("Context(prec=MAX_PREC+1)", Context, prec=decimal.MAX_PREC + 1)
t("Context(prec=10**30)", Context, prec=10**30)
t("Context(Emin=1)", Context, Emin=1)
t("Context(Emax=-1)", Context, Emax=-1)
t("Context(Emin=MIN_EMIN-1)", Context, Emin=decimal.MIN_EMIN - 1)
t("Context(Emax=MAX_EMAX+1)", Context, Emax=decimal.MAX_EMAX + 1)
t("Context(rounding='x')", Context, rounding="x")
t("Context(rounding=1)", Context, rounding=1)
t("Context(capitals=2)", Context, capitals=2)
t("Context(capitals='1')", Context, capitals="1")
t("Context(clamp=2)", Context, clamp=2)
t("Context(clamp=-1)", Context, clamp=-1)
t("Context(flags=1)", Context, flags=1)
t("Context(flags=[1])", Context, flags=[1])
t("Context(flags=[ValueError])", Context, flags=[ValueError])
t("Context(traps='x')", Context, traps="x")
t("Context(traps={Inexact: 1})", Context, traps={Inexact: 1})
t("Context(traps={1: 1})", Context, traps={1: 1})
t("Context(bogus=1)", Context, bogus=1)
t("Context(1,2,3,4,5,6,7,8,9)", Context, 1, 2, 3, 4, 5, 6, 7, 8, 9)
t("Context(1, prec=2)", Context, 1, prec=2)

print("=== 6. Context attributes ===")
c = Context()
c.prec = 10
c.Emax = 500
c.Emin = -500
c.rounding = decimal.ROUND_FLOOR
c.capitals = 0
c.clamp = 1
print(c, c.prec, c.Emax, c.Emin, c.rounding, c.capitals, c.clamp)
print(c.Etiny(), c.Etop(), c.radix())
for attr, value in (
    ("prec", 0),
    ("prec", "x"),
    ("prec", 2.0),
    ("Emax", -1),
    ("Emin", 1),
    ("rounding", "ROUND_NOPE"),
    ("rounding", None),
    ("capitals", 5),
    ("clamp", 5),
    ("flags", 3),
    ("traps", 3),
    ("nope", 3),
    ("_x", 3),
):
    t(f"c.{attr} = {value!r}", setattr, c, attr, value)
t("del c.prec", delattr, c, "prec")
t("del c.flags", delattr, c, "flags")
t("c.nope", getattr, c, "nope")
t("c.__dict__", getattr, c, "__dict__")
t("Etiny(1)", c.Etiny, 1)
print(hash(c) == hash(c), c == c, c == c.copy(), c != c.copy())

print("=== 7. flags / traps (SignalDict) ===")
c = Context()
f = c.flags
tr = c.traps
print(type(f).__name__, type(f).__module__, type(f).__mro__)
print(len(f), len(tr), [k.__name__ for k in f], [k.__name__ for k in tr])
print(f)
print(tr)
print(f[Inexact], tr[InvalidOperation], Inexact in f, 3 in f)
f[Inexact] = True
tr[Inexact] = 1
tr[InvalidOperation] = 0
print(flags_of(c), traps_of(c))
print(f is c.flags, c.flags == f, dict(f) == f, f == dict(f), f == tr, f != tr)
t("f == {}", lambda: f == {})
print(f == 1, f != 1)
t("f[1]", lambda: f[1])
t("f[ValueError]", lambda: f[ValueError])
t("f[ConversionSyntax]", lambda: f[ConversionSyntax])
t("f[1] = 1", f.__setitem__, 1, 1)
t("del f[Inexact]", f.__delitem__, Inexact)
t("f.pop", lambda: f.pop(Inexact))
t("f.clear", lambda: f.clear())
t("hash(f)", hash, f)
t("f < f", lambda: f < f)
print(sorted(k.__name__ for k in f.keys()), sorted(f.values()), len(list(f.items())))
print(f.get(Inexact), f.get(1), f.get(1, "d"))
fc = f.copy()
print(type(fc).__name__, fc == f, fc is f)
t("copy.copy(f)", copy.copy, f)
t("pickle.dumps(f)", pickle.dumps, f)
t("c.flags = partial", setattr, c, "flags", {Rounded: True})
c.flags = dict.fromkeys(f, False) | {Rounded: True}
print(flags_of(c))
c.flags = dict.fromkeys(f, False)
print(flags_of(c))
t("c.traps = list", setattr, c, "traps", [DivisionByZero, Overflow])
c.traps[Overflow] = True
print(traps_of(c))
c.traps = c.flags
print(traps_of(c))
t("c.flags = {Inexact: 1}", setattr, c, "flags", {Inexact: 1})
c.flags[Overflow] = True
c.traps[Subnormal] = True
c.clear_flags()
print(flags_of(c), traps_of(c))
c.clear_traps()
print(flags_of(c), traps_of(c))
print(isinstance(f, dict), hasattr(f, "__dict__"))
import collections.abc

print(isinstance(f, collections.abc.MutableMapping), isinstance(f, collections.abc.Mapping))
c2 = Context(flags=[Inexact, Rounded, Clamped, Subnormal, Underflow, Overflow, DivisionByZero, FloatOperation, InvalidOperation])
print(c2)
print(c2.flags)

print("=== 8. Context copy / pickle / repr ===")
c = Context(prec=9, rounding=decimal.ROUND_HALF_UP, Emin=-50, Emax=60, capitals=0, clamp=1, flags=[Inexact], traps=[Clamped])
for dup in (c.copy(), copy.copy(c), copy.deepcopy(c), pickle.loads(pickle.dumps(c))):
    print(dup, dup is c, type(dup).__name__)
print(c.__reduce__()[0] is Context, [type(a).__name__ for a in c.__reduce__()[1]])
print(c.__reduce__()[1][:6], [k.__name__ for k in c.__reduce__()[1][6]], [k.__name__ for k in c.__reduce__()[1][7]])
dup = c.copy()
dup.prec = 3
dup.flags[Rounded] = True
print(c.prec, flags_of(c), dup.prec, flags_of(dup))
for proto in range(pickle.HIGHEST_PROTOCOL + 1):
    print(proto, repr(pickle.loads(pickle.dumps(c, proto))) == repr(c))
print(str(c) == repr(c))

print("=== 9. getcontext / setcontext / localcontext ===")
setcontext(DefaultContext)
print(getcontext() is DefaultContext, getcontext())
ctx = Context(prec=6)
setcontext(ctx)
print(getcontext() is ctx, D(1) / D(3))
getcontext().prec = 4
print(ctx.prec, D(1) / D(3))
t("setcontext(1)", setcontext, 1)
t("setcontext()", setcontext)
t("getcontext(1)", getcontext, 1)
setcontext(BasicContext)
print(getcontext() is BasicContext, getcontext())
setcontext(ExtendedContext)
print(getcontext() is ExtendedContext, getcontext())
ext = getcontext()
ext.flags[Inexact] = True
setcontext(ExtendedContext)
print(getcontext() is ext, flags_of(getcontext()), flags_of(ExtendedContext))
setcontext(Context())
base = getcontext()
with localcontext() as lc:
    print(lc is base, lc is getcontext(), lc)
    lc.prec = 5
    print(D(2).sqrt())
print(getcontext() is base, D(2).sqrt())
with localcontext(Context(prec=3)) as lc:
    print(lc.prec, D(1) / D(7))
with localcontext(prec=7, rounding=decimal.ROUND_UP, Emin=-10, Emax=10, capitals=0, clamp=1) as lc:
    print(lc, D(1) / D(7))
with localcontext(base, prec=2) as lc:
    print(lc.prec, base.prec)
with localcontext(ctx=None) as lc:
    print(lc.prec)
with localcontext(flags=[Inexact], traps=[]) as lc:
    print(flags_of(lc), traps_of(lc))
t("localcontext(1)", localcontext, 1)
t("localcontext(prec=0)", localcontext, prec=0)
t("localcontext(bogus=1)", localcontext, bogus=1)
t("localcontext(rounding=3)", localcontext, rounding=3)
t("localcontext(Emax=-5)", localcontext, Emax=-5)
t("localcontext(None, 1)", lambda: type(localcontext(None, 1)).__name__)
mgr = localcontext()
print(type(mgr).__name__, type(mgr).__module__, type(mgr).__qualname__)
t("subclass manager", lambda: type("X", (type(mgr),), {}))
t("type(mgr)()", type(mgr))
with mgr as inner:
    inner.prec = 11
    with localcontext() as inner2:
        inner2.prec = 12
        print(getcontext().prec)
    print(getcontext().prec)
print(getcontext().prec)
try:
    with localcontext() as lc:
        lc.prec = 2
        raise KeyError("x")
except KeyError:
    print("restored", getcontext().prec)
with localcontext() as lc:
    lc.traps[Inexact] = True
    t("trapped inexact", lambda: D(1) / D(3))
print(traps_of(getcontext()))


def in_context():
    getcontext().prec = 3
    return D(1) / D(3)


cv = contextvars.copy_context()
print(cv.run(in_context), getcontext().prec, D(1) / D(3))
results = []


def worker(prec):
    results.append((prec, getcontext() is base, getcontext().prec))
    getcontext().prec = prec
    results.append((prec, str(D(1) / D(3))))


threads = [threading.Thread(target=worker, args=(p,)) for p in (5, 9)]
for th in threads:
    th.start()
    th.join()
print(results, getcontext().prec)
DefaultContext.prec = 12
th = threading.Thread(target=lambda: results.append(getcontext().prec))
th.start()
th.join()
print(results[-1], getcontext().prec)
DefaultContext.prec = 28

import asyncio


async def task(prec):
    getcontext().prec = prec
    await asyncio.sleep(0)
    return str(D(1) / D(3))


async def main():
    return await asyncio.gather(task(4), task(8)), getcontext().prec


print(asyncio.run(main()), getcontext().prec)
setcontext(Context())

print("=== 10. Decimal construction: strings ===")
for text in (
    "0",
    "-0",
    "+0",
    "1",
    "-1.50",
    "  12.5  ",
    "\t3\n",
    "1e5",
    "1E+5",
    "1e-5",
    "-1.23e-10",
    ".5",
    "5.",
    "00012.300",
    "1_000",
    "1_000.000_1",
    "1_0e1_0",
    "NaN",
    "nan",
    "-NaN",
    "NaN123",
    "nan0012",
    "sNaN",
    "-sNaN45",
    "snan",
    "Inf",
    "-Inf",
    "Infinity",
    "+infinity",
    "iNfInItY",
    "-0.0",
    "0e10",
    "0E-10",
    "1e400",
    "1e-400",
    "123456789012345678901234567890.123456789",
    "１２.５",
    "٣",
    "1e999999999999999999",
    "1e-999999999999999999",
    "0e1000000000000000000000",
    "9" * 40,
    "0." + "0" * 30 + "1",
):
    t(f"D({text!r})", D, text)
for text in (
    "",
    " ",
    "abc",
    "1..2",
    "1e",
    "e1",
    "1e+",
    "--1",
    "+-1",
    "1 2",
    "_1",
    "1_",
    "1__0",
    "1._5",
    "0x10",
    "NaNx",
    "sNaN1.5",
    "Infinit",
    "inf1",
    "1e1.5",
    "١٢٣abc",
    "1\x00",
    ".",
    "+",
    "-",
    "e",
    "1e1000000000000000000",
):
    t(f"D({text!r})", D, text)
with localcontext() as lc:
    lc.traps[InvalidOperation] = False
    print(D("abc"), flags_of(lc))
    print(lc.create_decimal("abc"), lc.create_decimal("NaN" + "9" * 40))

print("=== 11. Decimal construction: other types ===")
for value in (
    0,
    -0,
    7,
    -7,
    True,
    False,
    10**40,
    -(10**40) + 1,
    2**200,
    0.0,
    -0.0,
    0.1,
    1.5,
    -2.25,
    1e300,
    5e-324,
    float("inf"),
    float("-inf"),
    float("nan"),
    float("-nan"),
    (0, (1, 2, 3), -2),
    (1, (0,), 0),
    (0, (), 0),
    (0, (0, 0, 1, 2), 3),
    (1, (), "F"),
    (0, (1,), "F"),
    (0, (), "n"),
    (1, (1, 2), "n"),
    (0, (4, 5), "N"),
    (0, (0, 0), "N"),
    [0, [1, 2], 1],
    (0, [3], -1),
    DecimalTuple(1, (9,), 5),
    D("1.5"),
    D("-sNaN7"),
):
    t(f"D({value!r})", D, value)
for value in (
    None,
    "1" + "x",
    1j,
    b"1",
    [1],
    (0, (1,)),
    (0, (1,), 1, 2),
    (2, (1,), 0),
    (-1, (1,), 0),
    ("0", (1,), 0),
    (0, (10,), 0),
    (0, (-1,), 0),
    (0, ("1",), 0),
    (0, (1.0,), 0),
    (0, 1, 0),
    (0, (1,), 1.5),
    (0, (1,), "x"),
    (0, (1,), "f"),
    (0, (1,), None),
    Fraction(1, 2),
    {},
):
    t(f"D({value!r})", D, value)
t("D()", D)
t("D(value=3)", D, value=3)
t("D('1', None)", D, "1", None)
t("D('1.23456', Context(prec=2))", D, "1.23456", Context(prec=2))
t("D('1', 1)", D, "1", 1)
t("D('1', context=Context())", D, "1", context=Context())
t("D(1, 2, 3)", D, 1, 2, 3)
t("D(bogus=1)", D, bogus=1)
print(D(D("1.5")) is not None, D(True), D(False), type(D(True)).__name__)
big = D(10**50 + 1)
print(big, len(big.as_tuple().digits))


class IntLike:
    def __int__(self):
        return 5

    def __index__(self):
        return 5


class FloatLike:
    def __float__(self):
        return 1.5


class MyInt(int):
    pass


class MyFloat(float):
    pass


class MyStr(str):
    pass


t("D(IntLike())", D, IntLike())
t("D(FloatLike())", D, FloatLike())
t("D(MyInt(5))", D, MyInt(5))
t("D(MyFloat(1.5))", D, MyFloat(1.5))
t("D(MyStr('1.5'))", D, MyStr("1.5"))

print("=== 12. from_float / create_decimal ===")
for value in (0.1, 1, -3, True, float("inf"), float("nan"), -0.0, 2**70, 1e-320, MyFloat(0.5), MyInt(3)):
    t(f"from_float({value!r})", D.from_float, value)
for value in ("1", D(1), None, 1j, Fraction(1, 2)):
    t(f"from_float({value!r})", D.from_float, value)
t("from_float()", D.from_float)
t("from_float(1, 2)", D.from_float, 1, 2)
c = Context(prec=5)
for value in ("1.234567", 1234567, 0.1, (0, (1, 2, 3, 4, 5, 6, 7), -3), D("9.999999"), "NaN1234567", "  3.14159265  ", "1_0.5", True):
    t(f"create_decimal({value!r})", c.create_decimal, value)
print(flags_of(c))
t("create_decimal()", c.create_decimal)
t("create_decimal(None)", c.create_decimal, None)
t("create_decimal('x')", c.create_decimal, "x")
t("create_decimal(1, 2)", c.create_decimal, 1, 2)
t("create_decimal(num=1)", c.create_decimal, num=1)
t("create_decimal_from_float(0.1)", c.create_decimal_from_float, 0.1)
t("create_decimal_from_float(3)", c.create_decimal_from_float, 3)
t("create_decimal_from_float('1')", c.create_decimal_from_float, "1")
c = Context(prec=3, traps=[FloatOperation])
t("FloatOperation create_decimal(0.1)", c.create_decimal, 0.1)
t("FloatOperation create_decimal_from_float", c.create_decimal_from_float, 0.1)
with localcontext() as lc:
    lc.traps[FloatOperation] = True
    t("trap D(0.1)", D, 0.1)
    t("trap from_float", D.from_float, 0.1)
    t("trap D(1) < 0.5", lambda: D(1) < 0.5)
    t("trap D(1) == 0.5", lambda: D(1) == 0.5)
    t("trap D(1) != 1.0", lambda: D(1) != 1.0)
    print(flags_of(lc))
with localcontext() as lc:
    print(D(0.5), D(1) < 1.5, D(1) == 1.0, flags_of(lc))

print("=== 13. str / repr / sci / eng ===")
for text in (
    "0",
    "0.00",
    "0E+2",
    "0E-7",
    "0E-8",
    "123",
    "-123.4500",
    "1E+3",
    "1.2E+3",
    "12E+3",
    "123E+3",
    "1234E+3",
    "1E-6",
    "1E-7",
    "1.5E-7",
    "123E-9",
    "123E-10",
    "0.000001",
    "0.0000001",
    "1E+28",
    "9.999E+30",
    "-0E+1",
    "0E+1",
    "0E+2",
    "0E+3",
    "0E-9",
    "0E-10",
    "NaN",
    "-sNaN12",
    "-Infinity",
    "7E-11",
    "70E-11",
    "700E-11",
    "1.23456789E+20",
):
    d = D(text)
    print(text, "|", str(d), "|", repr(d), "|", d.to_eng_string(), "|", Context(capitals=0).to_sci_string(d), "|", Context(capitals=0).to_eng_string(d))
t("to_eng_string(context)", D("123E+1").to_eng_string, Context(capitals=0))
t("to_eng_string(context=)", D("123E+1").to_eng_string, context=Context(capitals=0))
t("to_eng_string(1)", D("123E+1").to_eng_string, 1)
with localcontext(capitals=0):
    print(str(D("1E+30")), repr(D("1e-30")), D("1E+30").to_eng_string(), f"{D('1E+30')}", format(D("1E+30"), "e"))

print("=== 14. arithmetic ===")
values = [
    D("0"),
    D("-0"),
    D("1"),
    D("-1"),
    D("2.50"),
    D("-7.125"),
    D("1E+3"),
    D("3E-5"),
    D("123456789.123456789"),
    D("Infinity"),
    D("-Infinity"),
    D("NaN"),
    D("-NaN5"),
]
ops = (
    ("+", lambda a, b: a + b),
    ("-", lambda a, b: a - b),
    ("*", lambda a, b: a * b),
    ("/", lambda a, b: a / b),
    ("//", lambda a, b: a // b),
    ("%", lambda a, b: a % b),
    ("divmod", divmod),
    ("**", lambda a, b: a**b),
)
for name, op in ops:
    for a in values:
        row = []
        for b in values:
            try:
                row.append(str(op(a, b)))
            except Exception as exc:  # noqa: BLE001
                row.append(type(exc).__name__ + ":" + "/".join(c.__name__ for c in (exc.args[0] if exc.args and isinstance(exc.args[0], list) else [])))
        print(name, a, row)
print(flags_of(getcontext()))
getcontext().clear_flags()
with localcontext() as lc:
    lc.clear_traps()
    for name, op in ops:
        row = []
        for a, b in ((D(1), D(0)), (D(0), D(0)), (D("Inf"), D("Inf")), (D("sNaN"), D(1)), (D(1), D("sNaN3")), (D("-Inf"), D(0)), (D(0), D("Inf")), (D(-8), D("0.5")), (D(0), D(-2))):
            lc.clear_flags()
            try:
                row.append((str(op(a, b)), flags_of(lc)))
            except Exception as exc:  # noqa: BLE001
                row.append((type(exc).__name__, str(exc)))
        print(name, row)
for a, b in ((D("1.5"), 2), (2, D("1.5")), (D("1.5"), True), (10**20, D("0.5")), (D(7), MyInt(2))):
    print(a + b, a - b, a * b, a / b, a // b, a % b, divmod(a, b), a**b)
for other in (1.5, "1", None, 1j, Fraction(1, 2), [1], MyFloat(2.0)):
    for name, op in ops:
        t(f"D(1) {name} {other!r}", op, D(1), other)
        t(f"{other!r} {name} D(1)", op, other, D(1))
print(D("1.5").__add__(1.5), D("1.5").__radd__("x"), D(1).__pow__(2.0), D(1).__divmod__(None))
print(-D("1.5"), +D("-1.5"), abs(D("-1.5")), -D(0), +D("-0"), abs(D("-0")), -D("NaN"), +D("-NaN"), abs(D("-Inf")))
with localcontext(prec=3) as lc:
    print(+D("1.23456"), -D("1.23456"), abs(D("-9.9996")), D("1.2345") + 0, flags_of(lc))
with localcontext(rounding=decimal.ROUND_FLOOR):
    print(D(1) - D(1), -D(0), +D("-0"), D("-0") + D(0), D(0) * D(-1), D("0.0") - D("0.00"))
print(D(1) - D(1), D("-0") + D("-0"), D("-0") - D(0), D("1.10") + D("2.205"), D("1E+2") + D("1E-2"))
print(D("1.20") * D("3.0"), D("6") / D("3"), D("6.0") / D("3.00"), D("1") / D("8"), D("10") / D("3"), D("2") / D("3"))
print(D("1e-10") * D("1e-10"), D("9" * 28) + 1, D("9" * 28) * 10, D("1." + "0" * 27) / 3)
print(D(7) // D(2), D(-7) // D(2), D(7) % D(-2), D(-7) % D(2), divmod(D("-7.5"), D(2)), D("7.5") // D("0.5"), D("1E+3") // D(7))
print(D("5.5") % D("0.3"), D("1E+3") % D("0.007"), D(10) // D("3E-30") if False else "skip")
t("big //", lambda: D("1E+30") // D(3))
t("big %", lambda: D("1E+30") % D(3))
t("big divmod", lambda: divmod(D("1E+30"), D(3)))
print(flags_of(getcontext()))
getcontext().clear_flags()

print("=== 15. power ===")
for a, b in (
    ("2", "10"),
    ("2", "-2"),
    ("2", "0.5"),
    ("4", "0.5"),
    ("8", "1.5"),
    ("9", "-0.5"),
    ("1.1", "100"),
    ("10", "20"),
    ("10", "-20"),
    ("10", "30"),
    ("0", "0"),
    ("0", "5"),
    ("0", "-5"),
    ("-0", "3"),
    ("-0", "-3"),
    ("-0", "2"),
    ("-2", "3"),
    ("-2", "2"),
    ("-2", "0.5"),
    ("-8", "-3"),
    ("1", "1E+100"),
    ("1.0", "3"),
    ("1.00", "1E+30"),
    ("0.5", "1E+5"),
    ("2", "1E+5"),
    ("2", "1E+10"),
    ("0.99999", "1E+12"),
    ("1.00001", "-1E+12"),
    ("Inf", "0"),
    ("Inf", "2"),
    ("Inf", "-2"),
    ("-Inf", "3"),
    ("-Inf", "2"),
    ("-Inf", "-3"),
    ("-Inf", "0.5"),
    ("2", "Inf"),
    ("2", "-Inf"),
    ("0.5", "Inf"),
    ("0.5", "-Inf"),
    ("1", "Inf"),
    ("-1", "Inf"),
    ("0", "Inf"),
    ("0", "-Inf"),
    ("NaN", "1"),
    ("1", "NaN"),
    ("NaN", "0"),
    ("sNaN", "0"),
    ("16", "0.25"),
    ("27", "0.3333333333333333333333333333"),
    ("100", "0.5"),
    ("2.25", "0.5"),
    ("0.0625", "0.5"),
    ("0.001", "-0.3333"),
    ("1E-400", "2"),
    ("1E+400", "2"),
    ("3", "1.0"),
    ("3", "2.0"),
    ("1.5", "2.00"),
    ("9.99", "0"),
    ("1.23E+5", "4"),
    ("7", "-1"),
    ("1.000000000000000000000000001", "1E+27"),
    ("32", "0.2"),
    ("1024", "0.1"),
    ("0.25", "-0.5"),
    ("1E+10", "0.5"),
    ("1E+9", "0.5"),
    ("625", "0.75"),
    ("5", "100.5"),
):
    with localcontext() as lc:
        lc.clear_traps()
        result = D(a) ** D(b)
        print(f"{a} ** {b} = {result} {flags_of(lc)}", lc.power(D(a), D(b)) == result or result.is_nan())
for args in ((2, 10, 7), (-2, 3, 7), (2, -1, 7), (3, 0, 5), (0, 0, 5), (10, 20, 1), (7, 3, -5), (D(2), D(10), D(1000)), (2, 3, 0), ("1.5", 2, 3), (2, 3, "1.5"), (2, "0.5", 3), (10**30, 2, 7), (2, 3, 10**30), ("NaN", 2, 3), ("sNaN", 2, 3), (2, "NaN7", 3), ("Inf", 2, 3), (2, 10**5, 10**9 + 7), (123456789, 987654321, 1000000007), (-123456789, 987654321, 1000000007)):
    a, b, m = (D(x) for x in args)
    with localcontext() as lc:
        lc.clear_traps()
        print(f"pow({a}, {b}, {m}) = {pow(a, b, m)} {flags_of(lc)}", lc.power(a, b, m), lc.power(a, b, modulo=m))
t("pow(D(2), 3, 5)", pow, D(2), 3, 5)
t("pow(D(2), 3, 'x')", pow, D(2), 3, "x")
t("pow(D(2), 3, None)", pow, D(2), 3, None)
t("D(2).__pow__()", D(2).__pow__)
t("D(2).__rpow__(3)", D(2).__rpow__, 3)
t("D(2).__rpow__(3, 5)", D(2).__rpow__, 3, 5)
t("Context().power(2)", Context().power, 2)
t("Context().power(2, 3, None)", Context().power, 2, 3, None)
t("Context().power(2, 'x')", Context().power, 2, "x")
t("Context().power(a=2, b=3)", Context().power, a=2, b=3)
with localcontext(prec=50):
    print(D(2) ** D("0.5"), D("1.5") ** D("2.5"), D(10) ** D("-0.1"))
with localcontext(prec=5, Emax=9, Emin=-9) as lc:
    lc.clear_traps()
    print(D(10) ** 10, D(10) ** -12, D(10) ** -14, D("9.9999") ** 10, D(2) ** D("-40"), flags_of(lc))

print("=== 16. comparisons / hash ===")
cmp_values = [D("-Infinity"), D("-2.5"), D("-0"), D("0"), D("1"), D("1.0"), D("1E+0"), D("2.5"), D("Infinity")]
for a in cmp_values:
    print(a, [(a < b, a <= b, a == b, a != b, a > b, a >= b) == (float(a) < float(b), float(a) <= float(b), float(a) == float(b), float(a) != float(b), float(a) > float(b), float(a) >= float(b)) for b in cmp_values])
others = [0, 1, -3, 10**30, True, 0.5, 1.0, 0.1, float("inf"), float("-inf"), float("nan"), Fraction(1, 2), Fraction(1, 3), Fraction(5, 2), 1j, 1 + 0j, "1", None, [1], MyInt(1), MyFloat(1.0)]
for a in (D("1"), D("0.5"), D("0.1"), D("2.5"), D("Infinity"), D("NaN")):
    for b in others:
        row = []
        for op in (lambda x, y: x == y, lambda x, y: x != y, lambda x, y: x < y, lambda x, y: x <= y, lambda x, y: x > y, lambda x, y: x >= y, lambda x, y: y == x, lambda x, y: y < x):
            try:
                row.append(op(a, b))
            except Exception as exc:  # noqa: BLE001
                row.append(type(exc).__name__)
        print(a, repr(b), row)
print(flags_of(getcontext()))
getcontext().clear_flags()
nan = D("NaN")
snan = D("sNaN")
print(nan == nan, nan != nan, nan == 1, nan != 1, snan == snan if False else "skip")
for op_name, op in (("<", lambda x, y: x < y), ("<=", lambda x, y: x <= y), (">", lambda x, y: x > y), (">=", lambda x, y: x >= y), ("==", lambda x, y: x == y), ("!=", lambda x, y: x != y)):
    t(f"NaN {op_name} 1", op, nan, D(1))
    t(f"1 {op_name} NaN", op, D(1), nan)
    t(f"sNaN {op_name} 1", op, snan, D(1))
    t(f"NaN {op_name} 1.5", op, nan, 1.5)
with localcontext() as lc:
    lc.clear_traps()
    print(nan < 1, nan >= 1, snan == 1, snan != 1, snan < 1, flags_of(lc))
print(D(1).__eq__("x"), D(1).__lt__("x"), D(1).__eq__(1.0), D(1).__lt__(Fraction(3, 2)), D(1).__ge__(1j), D(1).__eq__(1 + 0j), D(1).__eq__(1 + 1j))
for value in (0, 1, -1, 10, 10**20, -(10**20), 2**61 - 1, 2**61, 2**64 + 5):
    print(value, hash(D(value)) == hash(value), hash(D(value)))
for text in ("0.5", "-0.5", "0.1", "1E+30", "1E-30", "1.0", "1.00", "100E-2", "-0", "0E+5", "123456789.123456789", "1E+400", "1E-400", "3.14159"):
    d = D(text)
    print(text, hash(d), hash(d) == hash(Fraction(d)), hash(d) == hash(D(text + "0" if "E" not in text and "." in text else text)))
print(hash(D("0.5")) == hash(0.5), hash(D("0.25")) == hash(0.25), hash(D("1.5")) == hash(1.5), hash(D(2**70)) == hash(float(2**70)))
print(hash(D("Infinity")), hash(D("-Infinity")), hash(D("Inf")) == hash(float("inf")), hash(D("-Inf")) == hash(float("-inf")))
print(hash(nan) == hash(nan), hash(D("NaN")) == object.__hash__(nan))
t("hash(sNaN)", hash, snan)
t("hash(NaN123) type", lambda: type(hash(D("NaN123"))).__name__)
print({D("1.0"): "a"}[1], {1: "a"}[D("1.00")], {D("0.5"): 1} == {0.5: 1}, len(dict.fromkeys([D(1), D("1.000"), Fraction(1)])), len({D(1), D("1.000"), Fraction(1)}))
print(sorted([D("3"), D("1.5"), 2, D("-1"), 0.5, Fraction(7, 4)]))
print(max(D("1.5"), 1, 2.5), min(D("1.5"), 1, 2.5), sum([D("0.1")] * 10), sum([D("0.1")] * 10) == 1)
print(bool(D(0)), bool(D("-0.00")), bool(D("0.1")), bool(D("NaN")), bool(D("Inf")), bool(D("sNaN")))

print("=== 17. conversions ===")
for text in ("0", "-0", "1.5", "-1.5", "2.5", "1E+3", "123.999", "-123.999", "1E-5", "0.5", "-0.5", "1E+25", "Infinity", "-Infinity", "NaN", "sNaN", "-NaN3"):
    d = D(text)
    for name, fn in (("int", int), ("float", float), ("complex", complex), ("round", round), ("floor", math.floor), ("ceil", math.ceil), ("trunc", math.trunc), ("ratio", D.as_integer_ratio), ("bool", bool)):
        t(f"{name}({text})", fn, d)
for text, n in (("1.2345", 2), ("1.2355", 3), ("-1.5", 0), ("2.5", 0), ("12345", -2), ("1.5", 5), ("0", 3), ("1E+3", 1), ("NaN", 1), ("Infinity", 1), ("1.05", 1), ("1.15", 1), ("9.995", 2)):
    t(f"round({text}, {n})", round, D(text), n)
t("round(D, 1.5)", round, D("1.5"), 1.5)
t("round(D, 'x')", round, D("1.5"), "x")
t("round(D, None)", round, D("1.5"), None)
t("round(D, 10**30)", round, D("1.5"), 10**30)
t("D.__round__(1, 2, 3)", D("1.5").__round__, 1, 2)
print(type(round(D("1.5"))).__name__, type(round(D("1.5"), 0)).__name__, type(round(D("1.5"), True)).__name__)
print(float(D("0.1")) == 0.1, float(D("1E+400")), float(D("1E-400")), float(D("-1E-400")), float(D("1.7976931348623157E+308")), float(D("4.9E-324")), float(D("2.5E-324")), float(D("2.4E-324")))
print(float(D("0.1000000000000000055511151231257827021181583404541015625")), float(D("9007199254740993")), float(D("9007199254740992.5")), float(D("9007199254740993.000001")))
print(int(D("1E+30")), int(D("-123456789012345678901234567890.9")), D("1E+30").__int__(), D("-0.9").__trunc__())
print(D("1.5").real, D("1.5").imag, D("1.5").conjugate(), D("1.5").real is not None, D("NaN").imag)
print(D("3.14").as_integer_ratio(), D("-0.125").as_integer_ratio(), D("1E+3").as_integer_ratio(), D("0").as_integer_ratio(), D("-0.0").as_integer_ratio(), D("1E-30").as_integer_ratio())
print(Fraction(D("1.25")), Fraction.from_decimal(D("-0.75")), float(Fraction(D("0.1"))) == 0.1)
print(D("1.5").as_tuple(), D("-0").as_tuple(), D("1E+5").as_tuple(), D("NaN").as_tuple(), D("-sNaN123").as_tuple(), D("Infinity").as_tuple(), D("-Infinity").as_tuple(), D("0.000").as_tuple())
for d in (D("1.5"), D("-0"), D("1E+5"), D("NaN"), D("-sNaN123"), D("Infinity"), D("NaN0"), D("0E-7")):
    print(repr(D(d.as_tuple())), D(d.as_tuple()).as_tuple() == d.as_tuple())
print(isinstance(D(1), numbers.Number), isinstance(D(1), numbers.Real), isinstance(D(1), numbers.Complex), issubclass(Decimal, numbers.Number), issubclass(Decimal, numbers.Rational))
print(math.sqrt(D(4)), math.isnan(D("NaN")), math.isinf(D("-Inf")), math.floor(D("2.7")), math.ceil(D("2.1")), math.isfinite(D(1)), math.copysign(1, D("-0")))
print(f"{D('1.5'):.3f}", "%s %r" % (D("1.5"), D("1.5")), "%.2f" % D("1.005"), "%e" % D("12345"), str(D(1)).encode())

t("int(D('1.5'), 10)", int, D("1.5"), 10)
t("'x' * D(2)", lambda: "x" * D(2))

t("len(D(2))", len, D(2))

t("D(2)[0]", lambda: D(2)[0])
t("D(2)()", lambda: D(2)())
t("D(2).x = 1", setattr, D(2), "x", 1)
t("D(2).real = 1", setattr, D(2), "real", 1)
t("D(2).__dict__", getattr, D(2), "__dict__")
t("D(2).nope", getattr, D(2), "nope")
t("D(2) @ D(2)", lambda: D(2) @ D(2))
t("D(2) << 1", lambda: D(2) << 1)
t("D(2) & D(1)", lambda: D(2) & D(1))


print("=== 18. quantize / rounding modes ===")
modes = (decimal.ROUND_UP, decimal.ROUND_DOWN, decimal.ROUND_CEILING, decimal.ROUND_FLOOR, decimal.ROUND_HALF_UP, decimal.ROUND_HALF_DOWN, decimal.ROUND_HALF_EVEN, decimal.ROUND_05UP)
for text in ("2.5", "-2.5", "3.5", "-3.5", "2.51", "2.49", "0.5", "-0.5", "0.05", "5.05", "-5.05", "1.0001", "-1.0001", "9.99", "0.00", "10.5", "25", "0.1", "1.5001", "-0.4999"):
    d = D(text)
    print(text, [str(d.quantize(D(1), rounding=m)) for m in modes], [str(d.to_integral_value(m)) for m in modes], [str(d.quantize(D("0.1"), m)) for m in modes], [str(d.quantize(D("1E+1"), m)) for m in modes])
for mode in modes:
    with localcontext(prec=3, rounding=mode) as lc:
        print(mode, D("1.2345") + 0, D("-1.2355") + 0, D("1.2350") * 1, D("1.2250") * 1, D("2") / D("3"), D("-2") / D("3"), D("1.005") + D("1E-20"), D("1.000") - D("1E-20"), D(10).sqrt(), D("0.5").exp(), D(3).ln(), round(D("2.5")), round(D("2.675"), 2), D("7.5").to_integral(), D("7.5").to_integral_exact(), D("9.995") + 0, D("0.10049") + 0)
for a, b in (("1.2345", "0.01"), ("1.2345", "1E-2"), ("1.2345", "1E+2"), ("1.2345", "0.00000"), ("123", "1E+5"), ("0", "1E-5"), ("-0", "1E+5"), ("1.5", "Infinity"), ("Infinity", "1"), ("Infinity", "-Infinity"), ("NaN", "1"), ("1", "NaN7"), ("sNaN", "1"), ("1", "sNaN"), ("NaN1", "NaN2"), ("1E+30", "1"), ("1.5", "1E-30"), ("9.999", "0.01"), ("1", "1E-27"), ("1", "1E-28"), ("12.5", "-1E+1"), ("-12.5", "0E+1")):
    with localcontext() as lc:
        lc.clear_traps()
        print(f"quantize({a}, {b}) =", D(a).quantize(D(b)), lc.quantize(D(a), D(b)), flags_of(lc))
t("quantize(1)", D("1.5").quantize, 1)
t("quantize('0.1')", D("1.55").quantize, "0.1")
t("quantize(1.0)", D("1.5").quantize, 1.0)
t("quantize()", D("1.5").quantize)
t("quantize(exp=, rounding=, context=)", D("1.55").quantize, exp=D("0.1"), rounding=decimal.ROUND_UP, context=Context(prec=2))
t("quantize prec exceeded", D("123.45").quantize, D("0.1"), context=Context(prec=3))
t("quantize(rounding='x')", D("1.5").quantize, D(1), rounding="x")
t("quantize(rounding=1)", D("1.5").quantize, D(1), rounding=1)
t("quantize(rounding=None)", D("1.5").quantize, D(1), rounding=None)
t("quantize(context=1)", D("1.5").quantize, D(1), context=1)
t("quantize(context=None)", D("1.5").quantize, D(1), context=None)
t("quantize(1,2,3,4)", D("1.5").quantize, D(1), None, None, 4)
t("quantize(bogus=1)", D("1.5").quantize, D(1), bogus=1)
with localcontext(Emax=5, Emin=-5, prec=4) as lc:
    lc.clear_traps()
    print(D("1").quantize(D("1E+7")), D("1").quantize(D("1E-9")), D("12345").quantize(D("1")), D("1.5").quantize(D("1E-5")), D("1E-5").quantize(D("1E-8")), flags_of(lc))
for text in ("1.5", "2.5", "-2.5", "1E+3", "0.0", "-0.4", "NaN", "sNaN", "Infinity", "1234.5678", "0.5", "1.0"):
    with localcontext() as lc:
        lc.clear_traps()
        d = D(text)
        row = [str(d.to_integral()), str(d.to_integral_value()), str(d.to_integral_exact()), flags_of(lc)]
        lc.clear_flags()
        row += [str(d.to_integral(decimal.ROUND_UP)), str(d.to_integral_exact(rounding=decimal.ROUND_FLOOR)), str(lc.to_integral(d)), str(lc.to_integral_exact(d)), str(lc.to_integral_value(d)), flags_of(lc)]
        print(text, row)
t("to_integral(rounding='x')", D(1).to_integral, rounding="x")
t("to_integral(context=1)", D(1).to_integral, context=1)
t("to_integral(None, None)", D("1.5").to_integral, None, None)
t("to_integral_exact(1, 2, 3)", D(1).to_integral_exact, 1, 2, 3)

print("=== 19. GDA methods ===")
samples = [D("0"), D("-0.00"), D("1"), D("-1.50"), D("123.456"), D("1E+5"), D("9.99E-20"), D("1200"), D("0.001200"), D("Infinity"), D("-Infinity"), D("NaN"), D("-NaN12"), D("sNaN"), D("1E-999999"), D("9E+999999")]
unary = ("adjusted", "as_tuple", "canonical", "conjugate", "copy_abs", "copy_negate", "exp", "is_canonical", "is_finite", "is_infinite", "is_nan", "is_normal", "is_qnan", "is_signed", "is_snan", "is_subnormal", "is_zero", "ln", "log10", "logb", "logical_invert", "next_minus", "next_plus", "normalize", "number_class", "radix", "sqrt", "to_eng_string", "to_integral", "to_integral_exact", "to_integral_value")
for name in unary:
    row = []
    for d in samples:
        with localcontext() as lc:
            lc.clear_traps()
            try:
                row.append(str(getattr(d, name)()) + "".join("|" + f[:4] for f in flags_of(lc)))
            except Exception as exc:  # noqa: BLE001
                row.append(type(exc).__name__)
    print(name, row)
ctx_unary = ("abs", "canonical", "copy_abs", "copy_decimal", "copy_negate", "exp", "is_canonical", "is_finite", "is_infinite", "is_nan", "is_normal", "is_qnan", "is_signed", "is_snan", "is_subnormal", "is_zero", "ln", "log10", "logb", "logical_invert", "minus", "next_minus", "next_plus", "normalize", "number_class", "plus", "sqrt", "to_eng_string", "to_sci_string", "to_integral", "to_integral_exact", "to_integral_value")
for name in ctx_unary:
    row = []
    for d in samples:
        lc = Context(prec=9, traps=[])
        try:
            row.append(str(getattr(lc, name)(d)) + "".join("|" + f[:4] for f in flags_of(lc)))
        except Exception as exc:  # noqa: BLE001
            row.append(type(exc).__name__)
    print("ctx", name, row)
    t(f"ctx.{name}(5)", getattr(Context(), name), 5)
    t(f"ctx.{name}('5')", getattr(Context(), name), "5")
    t(f"ctx.{name}()", getattr(Context(), name))
pairs = [(D("1"), D("2")), (D("2.50"), D("2.5")), (D("-3"), D("3")), (D("0"), D("-0")), (D("1E+2"), D("100")), (D("7"), D("0.3")), (D("123456789"), D("3")), (D("NaN"), D("1")), (D("1"), D("NaN5")), (D("sNaN"), D("NaN")), (D("Infinity"), D("1")), (D("-Infinity"), D("Infinity")), (D("NaN1"), D("NaN2")), (D("10"), D("-3")), (D("1.5"), D("0")), (D("101"), D("110")), (D("12345678"), D("2")), (D("1"), D("-2"))]
binary = ("compare", "compare_signal", "compare_total", "compare_total_mag", "copy_sign", "logical_and", "logical_or", "logical_xor", "max", "max_mag", "min", "min_mag", "next_toward", "quantize", "remainder_near", "rotate", "same_quantum", "scaleb", "shift")
for name in binary:
    row = []
    for a, b in pairs:
        with localcontext() as lc:
            lc.clear_traps()
            try:
                row.append(str(getattr(a, name)(b)) + "".join("|" + f[:4] for f in flags_of(lc)))
            except Exception as exc:  # noqa: BLE001
                row.append(type(exc).__name__)
    print(name, row)
    t(f"D.{name}(2)", getattr(D("1.5"), name), 2)
    t(f"D.{name}('2')", getattr(D("1.5"), name), "2")
    t(f"D.{name}(2.0)", getattr(D("1.5"), name), 2.0)
    t(f"D.{name}()", getattr(D("1.5"), name))
    t(f"D.{name}(context=)", getattr(D("1.5"), name), D(2), context=Context(prec=3))
    t(f"D.{name}(context=1)", getattr(D("1.5"), name), D(2), context=1)
ctx_binary = ("add", "compare", "compare_signal", "compare_total", "compare_total_mag", "copy_sign", "divide", "divide_int", "divmod", "logical_and", "logical_or", "logical_xor", "max", "max_mag", "min", "min_mag", "multiply", "next_toward", "power", "quantize", "remainder", "remainder_near", "rotate", "same_quantum", "scaleb", "shift", "subtract")
for name in ctx_binary:
    row = []
    for a, b in pairs:
        lc = Context(prec=9, traps=[])
        try:
            row.append(str(getattr(lc, name)(a, b)) + "".join("|" + f[:4] for f in flags_of(lc)))
        except Exception as exc:  # noqa: BLE001
            row.append(type(exc).__name__)
    print("ctx", name, row)
    t(f"ctx.{name}(3, 2)", getattr(Context(), name), 3, 2)
    t(f"ctx.{name}(D(3), 2)", getattr(Context(), name), D(3), 2)
    t(f"ctx.{name}(3, '2')", getattr(Context(), name), 3, "2")
    t(f"ctx.{name}(1.5, 2)", getattr(Context(), name), 1.5, 2)
    t(f"ctx.{name}(3)", getattr(Context(), name), 3)
    t(f"ctx.{name}(a=3, b=2)", getattr(Context(), name), a=3, b=2)
print(D("1.5").canonical() is not None, D(1).radix(), Context().radix(), type(D(1).adjusted()).__name__)
for a, b, c in (("2", "3", "5"), ("1.5", "1.5", "-2.25"), ("1E+30", "1E-30", "1"), ("Infinity", "0", "1"), ("0", "Infinity", "NaN"), ("NaN", "1", "1"), ("1", "sNaN", "1"), ("Infinity", "1", "-Infinity"), ("3", "0.3333333333333333333333333333", "-1"), ("-0", "5", "0"), ("0", "5", "-0")):
    with localcontext() as lc:
        lc.clear_traps()
        print(f"fma({a}, {b}, {c}) =", D(a).fma(D(b), D(c)), lc.fma(D(a), D(b), D(c)), flags_of(lc))
print(D(2).fma(3, 5), Context().fma(2, 3, 5), D(2).fma(other=3, third=5, context=Context(prec=1)))
t("fma('3', 5)", D(2).fma, "3", 5)
t("fma(3)", D(2).fma, 3)
t("fma(3, 5.0)", D(2).fma, 3, 5.0)
t("ctx.fma(1, 2)", Context().fma, 1, 2)
t("ctx.fma(1, 2, 'x')", Context().fma, 1, 2, "x")
for text in ("1", "-1", "0.5", "10", "100", "1000", "0.001", "2", "3", "0.1", "1E+100", "1E-100", "123.456", "9.999999999999999999999999999E+50", "1.000000000000000000000000001", "0.9999999999999999999999999999", "1E+999999", "7E-999999", "0", "-0", "25", "0.25", "2E+1", "400", "4000", "1.21", "1E-9", "1E-10", "121E+2", "4E+2", "4E+3"):
    with localcontext() as lc:
        lc.clear_traps()
        d = D(text)
        print(text, "exp", d.exp(), "ln", d.ln(), "log10", d.log10(), "sqrt", d.sqrt(), flags_of(lc))
for prec in (1, 2, 5, 9, 17, 40, 75):
    with localcontext(prec=prec):
        print(prec, D(2).sqrt(), D(2).ln(), D(2).log10(), D(1).exp(), D("0.1").exp(), D(-3).exp(), D("1E+3").ln(), D(5).log10(), D("0.2").sqrt(), D(1) / D(7), D(3) ** D("-0.5"))
for text in ("1", "9.99", "0", "-0.0", "1E-28", "9" * 28, "-" + "9" * 28, "1E+999999", "9." + "9" * 27 + "E+999999", "-9." + "9" * 27 + "E+999999", "1E-999999", "1E-1000026", "Infinity", "-Infinity", "NaN", "0.1"):
    with localcontext() as lc:
        lc.clear_traps()
        d = D(text)
        print(text, d.next_minus(), d.next_plus(), d.next_toward(D(0)), d.next_toward(D("Inf")), d.next_toward(D("-Inf")), d.next_toward(d), flags_of(lc))
with localcontext(prec=5, Emax=3, Emin=-3) as lc:
    lc.clear_traps()
    for text in ("1", "9999.9", "-9999.9", "0.001", "0.0001", "1E-7", "0", "9.9999E+3"):
        d = D(text)
        lc.clear_flags()
        print(text, d.next_minus(), d.next_plus(), d.next_toward(D(10)), d.next_toward(D(-10)), d.number_class(), d.is_normal(), d.is_subnormal(), flags_of(lc))
    print(lc.Etiny(), lc.Etop())
for a, b in (("1.2345", "2"), ("1.2345", "-2"), ("12345678901234567890", "5"), ("12345678901234567890", "-5"), ("1", "28"), ("1", "29"), ("1", "-28"), ("1", "-29"), ("1", "1.5"), ("1", "1E+1"), ("-123", "1"), ("NaN", "1"), ("1", "NaN"), ("Infinity", "3"), ("0", "5"), ("1" * 28, "3"), ("1" * 28, "-3"), ("1" * 30, "3"), ("7E+10", "2"), ("1", "Infinity"), ("1", "0"), ("1.0", "-0")):
    with localcontext() as lc:
        lc.clear_traps()
        print(a, b, "rotate", D(a).rotate(D(b)), "shift", D(a).shift(D(b)), "scaleb", D(a).scaleb(D(b)), flags_of(lc))
with localcontext() as lc:
    lc.clear_traps()
    print(D(1).scaleb(D(10**6)), D(1).scaleb(D(-(10**6))), D(1).scaleb(D(2 * 10**6)), D(1).scaleb(D(-2 * 10**6 - 100)), D(1).scaleb(D(10**18)), D(1).scaleb(D(10**19)), flags_of(lc))
for a, b in (("1010", "110"), ("1", "0"), ("0", "0"), ("111111111", "101"), ("12", "1"), ("1", "-1"), ("1.0", "1"), ("1E+1", "1"), ("NaN", "1"), ("1" * 30, "1" * 28), ("Infinity", "1"), ("10", "1E+0")):
    with localcontext(prec=9) as lc:
        lc.clear_traps()
        print(a, b, D(a).logical_and(D(b)), D(a).logical_or(D(b)), D(a).logical_xor(D(b)), D(a).logical_invert(), flags_of(lc))
for a, b in (("10", "3"), ("10", "6"), ("-10", "3"), ("10", "-6"), ("2.5", "1"), ("3.5", "1"), ("1.5", "1"), ("0.5", "1"), ("-0.5", "1"), ("1", "0"), ("0", "0"), ("Infinity", "1"), ("1", "Infinity"), ("1E+30", "7"), ("5", "0.3"), ("7.5", "5"), ("12.5", "5"), ("NaN", "3"), ("1E+3", "3"), ("0", "3"), ("-0", "3"), ("9", "3"), ("-9", "3")):
    with localcontext() as lc:
        lc.clear_traps()
        print(f"remainder_near({a}, {b}) =", D(a).remainder_near(D(b)), "rem", D(a) % D(b), flags_of(lc))
for text in ("1.200", "120", "1.2E+3", "0.00", "-0E+5", "100E-5", "Infinity", "NaN12", "1E+999999", "0.1000", "000123.4500"):
    print(text, D(text).normalize(), D(text).normalize().as_tuple(), Context(prec=2).normalize(D(text)))
for a, b in (("1.5", "1.50"), ("1.5", "2.5"), ("NaN", "sNaN"), ("Infinity", "-Infinity"), ("Infinity", "1"), ("NaN", "1"), ("0", "0E+0"), ("1E+2", "100")):
    print(a, b, D(a).same_quantum(D(b)), D(a).compare_total(D(b)), D(b).compare_total(D(a)), D(a).compare_total_mag(D(b)))
order = [D(x) for x in ("-NaN5", "-NaN", "-sNaN9", "-sNaN", "-Infinity", "-12.0", "-12", "-0", "-0.00", "0.00", "0", "0E+3", "1.0", "1", "1.00", "12", "Infinity", "sNaN", "sNaN3", "NaN", "NaN7")]
import functools

print([str(x) for x in sorted(order, key=functools.cmp_to_key(lambda a, b: int(a.compare_total(b))))])
print([str(x) for x in sorted(order, key=functools.cmp_to_key(lambda a, b: int(a.compare_total_mag(b))))])
for text in ("0", "-0", "1", "-1", "1E-999999", "1E-1000000", "-1E-1000020", "9E+999999", "Infinity", "-Infinity", "NaN", "sNaN", "-NaN"):
    d = D(text)
    print(text, d.number_class(), d.is_normal(), d.is_subnormal(), d.is_finite(), d.is_signed(), d.adjusted(), Context(Emin=-5, Emax=5).number_class(d), d.number_class(Context(Emin=-5, Emax=5)), d.is_normal(context=Context(Emin=-5)), d.is_subnormal(Context(Emin=-5)))
t("is_nan(1)", D(1).is_nan, 1)
t("is_normal(1)", D(1).is_normal, 1)
t("adjusted(1)", D(1).adjusted, 1)
t("copy_abs(1)", D(1).copy_abs, 1)
t("exp(1)", D(1).exp, 1)
t("exp(context=Context(prec=3))", D(1).exp, context=Context(prec=3))
t("exp(Context(prec=3))", D(1).exp, Context(prec=3))
t("exp(context=None)", D(1).exp, context=None)
t("sqrt(bogus=1)", D(1).sqrt, bogus=1)
t("copy_sign(context=)", D(1).copy_sign, D(-1), context=Context())
t("compare_total(context=)", D(1).compare_total, D(-1), context=Context())
t("same_quantum(context=)", D(1).same_quantum, D(-1), context=Context())
t("copy_sign(-2)", D(1).copy_sign, -2)
t("compare_total(2)", D(1).compare_total, 2)
t("same_quantum(1)", D(1).same_quantum, 1)
t("max(other=)", D(1).max, other=D(2))
t("Decimal.adjusted(1)", Decimal.adjusted, 1)
t("Decimal.__add__(1, D(1))", Decimal.__add__, 1, D(1))
t("Decimal.__str__(1)", Decimal.__str__, 1)

print(D("12.5").max(D("12.50")), D("12.5").min(D("12.50")), D("-1").max_mag(D("1")), D("-1").min_mag(D("1")), D("1").max(D("NaN")), D("NaN").min(D("1")), D("NaN3").max(D("NaN4")), D("-0").max(D("0")), D("-0").min(D("0")))

print("=== 20. signals / traps ===")
for label, fn in (
    ("1/0", lambda: D(1) / D(0)),
    ("0/0", lambda: D(0) / D(0)),
    ("-1/0", lambda: D(-1) / D(0)),
    ("Inf/Inf", lambda: D("Inf") / D("Inf")),
    ("Inf-Inf", lambda: D("Inf") - D("Inf")),
    ("0*Inf", lambda: D(0) * D("Inf")),
    ("1%0", lambda: D(1) % D(0)),
    ("0%0", lambda: D(0) % D(0)),
    ("1//0", lambda: D(1) // D(0)),
    ("0//0", lambda: D(0) // D(0)),
    ("divmod(1,0)", lambda: divmod(D(1), D(0))),
    ("divmod(0,0)", lambda: divmod(D(0), D(0))),
    ("Inf%1", lambda: D("Inf") % D(1)),
    ("sqrt(-1)", lambda: D(-1).sqrt()),
    ("ln(-1)", lambda: D(-1).ln()),
    ("ln(0)", lambda: D(0).ln()),
    ("log10(0)", lambda: D(0).log10()),
    ("log10(-1)", lambda: D(-1).log10()),
    ("logb(0)", lambda: D(0).logb()),
    ("sNaN+1", lambda: D("sNaN") + 1),
    ("0**0", lambda: D(0) ** D(0)),
    ("0**-1", lambda: D(0) ** D(-1)),
    ("(-2)**0.5", lambda: D(-2) ** D("0.5")),
    ("overflow", lambda: D("9E+999999") * D("9E+999999")),
    ("underflow", lambda: D("1E-999999") * D("1E-999999")),
    ("exp overflow", lambda: D("1E+10").exp()),
    ("exp underflow", lambda: D("-1E+10").exp()),
    ("int(NaN)", lambda: int(D("NaN"))),
    ("int(Inf)", lambda: int(D("Inf"))),
    ("compare_signal(NaN)", lambda: D("NaN").compare_signal(D(1))),
    ("D('x')", lambda: D("x")),
    ("quantize big", lambda: D("1E+30").quantize(D(1))),
    ("1e30 // 1", lambda: D("1E+30") // D("1E-5")),
    ("logical", lambda: D(2).logical_and(D(1))),
    ("rotate", lambda: D(2).rotate(D(100))),
    ("scaleb", lambda: D(2).scaleb(D("1.5"))),
    ("max sNaN", lambda: D(2).max(D("sNaN"))),
    ("next_toward sNaN", lambda: D(2).next_toward(D("sNaN"))),
    ("fma", lambda: D("Inf").fma(D(0), D(1))),
    ("pow mod", lambda: pow(D(2), D(3), D(0))),
    ("remainder_near", lambda: D(1).remainder_near(D(0))),
):
    with localcontext() as lc:
        try:
            print(label, "->", fn(), flags_of(lc))
        except DecimalException as exc:
            print(label, "!!", type(exc).__name__, [c.__name__ for c in exc.args[0]] if exc.args and isinstance(exc.args[0], list) else exc.args, [b.__name__ for b in type(exc).__mro__[:3]], flags_of(lc))
        except Exception as exc:  # noqa: BLE001
            print(label, "!!", type(exc).__name__, exc, flags_of(lc))
    with localcontext() as lc:
        lc.clear_traps()
        try:
            print("   untrapped ->", fn(), flags_of(lc))
        except Exception as exc:  # noqa: BLE001
            print("   untrapped !!", type(exc).__name__, exc, flags_of(lc))
with localcontext() as lc:
    for signal in lc.traps:
        lc.traps[signal] = True
    for label, fn in (("1/3", lambda: D(1) / D(3)), ("1.0+1", lambda: D("1.0") + 1), ("round", lambda: D("1." + "0" * 30) + 0), ("subnormal", lambda: D("1E-999999") / 10), ("subnormal exact", lambda: D("1E-1000000") + 0), ("clamp", lambda: Context(clamp=1, traps=[Clamped]).plus(D("1E+999999"))), ("underflow", lambda: D("1E-999999") * D("1E-999999")), ("overflow", lambda: D("9E+999999") * 10), ("sqrt2", lambda: D(2).sqrt()), ("exp", lambda: D(1).exp()), ("0.1", lambda: D(0.1)), ("cmp", lambda: D(1) < 1.5)):
        lc.clear_flags()
        try:
            print(label, "->", fn(), flags_of(lc))
        except DecimalException as exc:
            print(label, "!!", type(exc).__name__, [c.__name__ for c in exc.args[0]], flags_of(lc))
with localcontext(prec=5, Emax=9, Emin=-9, clamp=1) as lc:
    lc.clear_traps()
    for label, fn in (("1E+9", lambda: +D("1E+9")), ("1E+7", lambda: +D("1E+7")), ("0E+20", lambda: +D("0E+20")), ("0E-20", lambda: +D("0E-20")), ("1.23E+9", lambda: +D("1.23E+9")), ("1E-13", lambda: +D("1E-13")), ("1E-14", lambda: +D("1E-14")), ("1.23456E-10", lambda: +D("1.23456E-10")), ("9.99999E+9", lambda: +D("9.99999E+9")), ("5E-14", lambda: +D("5E-14")), ("6E-14", lambda: +D("6E-14"))):
        lc.clear_flags()
        print(label, "->", fn(), flags_of(lc))
    lc.clamp = 0
    for label, fn in (("1E+9", lambda: +D("1E+9")), ("0E+20", lambda: +D("0E+20")), ("0E-20", lambda: +D("0E-20")), ("1E+10", lambda: +D("1E+10"))):
        lc.clear_flags()
        print(label, "->", fn(), flags_of(lc))
for mode in modes:
    with localcontext(prec=3, Emax=5, Emin=-5, rounding=mode) as lc:
        lc.clear_traps()
        print(mode, D("9.99E+5") * 10, D("-9.99E+5") * 10, D("1E-5") / 1000, D("-1E-5") / 1000, D("5E-8") + 0, D("1.5E-7") + 0, D("-1.5E-7") + 0, D("9.995E+5") + 0)

print("=== 21. __format__ ===")
fmt_values = ("0", "-0", "1", "-1.5", "1234567.891", "0.000012345", "1E+10", "1.5E-10", "123.456", "-0.001", "1E+3", "12345678901234567890.12345", "0.5", "2.5", "0E-10", "0E+5", "99.995")
specs = ("", "f", "e", "E", "g", "G", "%", ".2f", ".0f", ".3e", ".0e", ".3g", ".0g", ".10g", ".1%", ".0%", "10", ">12", "<12", "^12", "=12", "*^15.2f", "+", "-", " ", "+.2f", " .2f", "012.3f", "0=12", ",", ",.2f", "_", "_.2f", "015,.2f", "#", "#.0f", "#.0e", "#g", "z", "z.1f", "z.0f", "+z.1f", "n", ".3n", "10n", "N", ".3N", "F", ".2F", ">+12,.1f", "x<8.1e", "20.10", "08", "+08.2f", ".30f", ".3", "1")
for text in fmt_values:
    row = []
    for spec in specs:
        try:
            row.append(format(D(text), spec))
        except Exception as exc:  # noqa: BLE001
            row.append(type(exc).__name__ + ":" + str(exc))
    print(text, row)
for text in ("NaN", "-NaN", "sNaN", "Infinity", "-Infinity", "NaN123"):
    row = []
    for spec in ("", "f", "e", "g", "%", ".2f", "10", ">10", "<10", "^10", "=10", "010", "+", " ", ",", "z", "n", "F", "E", "G", "+010.2f", "010.2%"):
        try:
            row.append(format(D(text), spec))
        except Exception as exc:  # noqa: BLE001
            row.append(type(exc).__name__ + ":" + str(exc))
    print(text, row)
for spec in ("d", "x", "b", "c", "s", "r", "!", "ff", ".f", "1.2.3f", "++f", ",,f", ",_f", "_,f", "zz", "{}", ".", "-+", "f ", " f", "10.f", "<", "<<10", "a<<10", "\x00<10", "é^10", "9999999999999999999f", ".9999999999999999999f", "z+", "+z", "#z", "0z", ",n", "_n", "?", "N", "10,", "10_", ".2", ".2z", "=", "0=", "é", "éé"):
    t(f"format(D('1.5'), {spec!r})", format, D("1.5"), spec)
t("format(D, 1)", format, D("1.5"), 1)
t("D.__format__()", Decimal.__format__, D("1.5"))
t("D.__format__('', None)", Decimal.__format__, D("1.5"), "", None)
t("D.__format__('.2f', {})", Decimal.__format__, D("1234.5"), ".2f", {})
t("override", Decimal.__format__, D("1234567.5"), ",.2f", {"decimal_point": ",", "thousands_sep": ".", "grouping": "\x03"})
t("override n", Decimal.__format__, D("1234567.5"), "n", {"decimal_point": ",", "thousands_sep": ".", "grouping": "\x03\x02"})
t("override n 20", Decimal.__format__, D("1234567.5"), "020n", {"decimal_point": ",", "thousands_sep": ".", "grouping": "\x03\x02"})
t("override multi", Decimal.__format__, D("1234567.5"), "n", {"decimal_point": "<>", "thousands_sep": "'", "grouping": "\x02\x7f"})
t("override missing", Decimal.__format__, D("1234567.5"), "n", {"decimal_point": ","})
t("override bad", Decimal.__format__, D("1234567.5"), "n", {"decimal_point": 1, "thousands_sep": "", "grouping": ""})
t("override 3", Decimal.__format__, D("1.5"), "f", 3)
with localcontext(prec=3, rounding=decimal.ROUND_DOWN) as lc:
    print(format(D("1.23456"), ""), format(D("1.23456"), ".4f"), format(D("1.99999"), ".2f"), format(D("123456"), ".2e"), format(D("1.99999"), ".3g"), format(D("9.9999"), "g"), format(D("2.5"), ".0f"), format(D("0.125"), ".2%"), flags_of(lc))
with localcontext(capitals=0):
    print(format(D("1E+20"), ""), format(D("1E+20"), "e"), format(D("1E+20"), "E"), format(D("1E+20"), "g"), format(D("1E+20"), "G"), format(D("nan"), "E"), format(D("inf"), "F"))
print(f"{D('3.14159'):.2f} {D('3.14159'):>10.3f}|{D('-3.14159'):<+10.1f}|{D('1234.5'):,}|{D('0.000001234'):.2e}|{D('1'):05}|{D('255'):}|{D('2.50')!s}|{D('2.50')!r}")
print("{:.2f} {:10} {!r:>20}".format(D("1.005"), D("7"), D("7")))
print(format(D("-0.0001"), "z.2f"), format(D("-0.0001"), ".2f"), format(D("-0"), "z"), format(D("-0.00"), "zf"), format(D("-0.5"), "z.0f"), format(D("-1E-10"), "z.3e"), format(D("-0.004"), "z.2%"))
print(format(D("1E+1000"), ".2e"), format(D("1E-1000"), ".2g"), format(D("1E+50"), "f"), format(D("1E-30"), "f"), format(D("1E-30"), ".5f"), len(format(D("1E+300"), ",f")))
print(format(D("0.1"), ".50f"), format(D("1") / D("3"), ".40f"), format(D("5E-7"), "g"), format(D("5E-6"), "g"), format(D("123456789"), ".3g"), format(D("0.00001234"), ".2g"), format(D("1E+6"), "g"), format(D("1E+7"), ".7g"), format(D("100"), ".1g"), format(D("100"), ".3g"), format(D("100"), ".4g"))

print("=== 22. pickle / copy / reduce ===")
for text in ("1.5", "-0", "1E+30", "NaN", "-sNaN12", "Infinity", "-Infinity", "0.000", "123456789012345678901234567890"):
    d = D(text)
    print(d.__reduce__(), [repr(pickle.loads(pickle.dumps(d, p))) for p in range(pickle.HIGHEST_PROTOCOL + 1)][::3], copy.copy(d) is d, copy.deepcopy(d) is d, d.__copy__() is d, d.__deepcopy__({}) is d)
t("__deepcopy__()", D(1).__deepcopy__)
t("__reduce__(1)", D(1).__reduce__, 1)
t("__copy__(1)", D(1).__copy__, 1)
print(pickle.loads(pickle.dumps([D("1.1"), {"k": D("2.2")}, (D("NaN"),)])))
print(pickle.loads(pickle.dumps(DecimalTuple(0, (1,), 0))), pickle.loads(pickle.dumps(InvalidOperation("x"))).args)
for obj in (Decimal, Context, DecimalTuple, InvalidOperation, getcontext, localcontext, decimal.ROUND_UP):
    print(pickle.loads(pickle.dumps(obj)) is obj or pickle.loads(pickle.dumps(obj)) == obj)

print("=== 23. subclassing ===")


class Money(Decimal):
    currency = "USD"

    def __repr__(self):
        return f"Money({super().__str__()})"


class Slotted(Decimal):
    __slots__ = ("tag",)


class WithInit(Decimal):
    def __new__(cls, value="0", context=None, extra=None):
        self = super().__new__(cls, value, context)
        self.extra = extra
        return self


m = Money("12.50")
print(repr(m), str(m), type(m).__name__, isinstance(m, Decimal), m.currency, m.__dict__)
m.note = "x"
print(m.note, m.__dict__)
for label, value in (("m + 1", m + 1), ("1 + m", 1 + m), ("m * m", m * m), ("-m", -m), ("+m", +m), ("abs(m)", abs(m)), ("m.quantize", m.quantize(D(1))), ("m.sqrt()", m.sqrt()), ("m.copy_abs()", m.copy_abs()), ("m.canonical()", m.canonical()), ("m.conjugate()", m.conjugate()), ("m.real", m.real), ("m.normalize()", m.normalize()), ("m.max(1)", m.max(1)), ("D(m)", D(m)), ("m.copy_sign", m.copy_sign(D(-1))), ("Money(m)", Money(m)), ("copy.copy", copy.copy(m)), ("deepcopy", copy.deepcopy(m)), ("from_float", Money.from_float(0.5)), ("pickle", pickle.loads(pickle.dumps(m))), ("m.__copy__()", m.__copy__()), ("Context().plus(m)", Context().plus(m)), ("Context().create_decimal(m)", Context().create_decimal(m)), ("Context().copy_decimal(m)", Context().copy_decimal(m)), ("Context().canonical(m)", Context().canonical(m)), ("round(m, 1)", round(m, 1)), ("m.to_integral()", m.to_integral())):
    print(label, type(value).__name__, value)
print(m == D("12.5"), hash(m) == hash(D("12.5")), m.__reduce__(), copy.copy(m) is m, copy.deepcopy(m) is m, D(m) is m)
s = Slotted("1.5")
s.tag = "t"
print(s, s.tag, hasattr(s, "__dict__"))
t("s.other = 1", setattr, s, "other", 1)
w = WithInit("2.5", extra="e")
print(w, w.extra, type(w + 1).__name__)
t("Money()", Money)
t("Money('x')", Money, "x")
t("Decimal.__new__(int)", Decimal.__new__, int)
t("Decimal.__new__(Money, '3')", Decimal.__new__, Money, "3")
t("Decimal.__new__()", Decimal.__new__)
t("Context.__new__()", Context.__new__)


class MyContext(Context):
    label = "mine"

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.created = True


mc = MyContext(prec=4)
print(type(mc).__name__, mc.prec, mc.created, mc.label, mc.divide(1, 3), type(mc.copy()).__name__, type(copy.copy(mc)).__name__)
mc.extra = 5
print(mc.extra, repr(mc))
setcontext(mc)
print(getcontext() is mc, type(getcontext()).__name__, D(1) / D(3))
with localcontext() as lc:
    print(type(lc).__name__, lc.prec)
with localcontext(mc) as lc:
    print(type(lc).__name__, lc.prec)
setcontext(Context())
t("Context.__new__(int)", Context.__new__, int)



class Rev:
    def __radd__(self, other):
        return "radd"

    def __rlt__(self, other):
        return "rlt"

    def __gt__(self, other):
        return "gt"

    def __eq__(self, other):
        return "eq"


print(D(1) + Rev(), D(1) < Rev(), D(1) == Rev())

print("=== 24. precision / limits ===")
with localcontext(prec=100):
    print(D(1) / D(7))
    print(D(2).sqrt())
    print(D(1).exp())
    print(D(10).ln())
    print(D(2) ** D("0.5") == D(2).sqrt())
with localcontext(prec=1) as lc:
    print(D(5) + D(5), D(9) * D(9), D(1) / D(3), D("0.15") + D("0.1"), D(99).sqrt(), D(15) // D(2))
    t("prec=1 15 // 1", lambda: D(15) // D(1))
with localcontext(prec=decimal.MAX_PREC, Emax=decimal.MAX_EMAX, Emin=decimal.MIN_EMIN) as lc:
    print(D("1.5") + D("2.5"), D(2) * D(3), D(10) // D(3), D(10) % D(3), lc.Etiny() == decimal.MIN_ETINY, lc.Etop())
    print(D("1E+999999999999999999") * 1, D("1E-999999999999999999").adjusted())
    t("MAX_PREC 1/3", lambda: D(1) / D(3))
    t("MAX_PREC sqrt(2)", lambda: D(2).sqrt())
    t("MAX_PREC exp", lambda: D(1).exp())
    t("MAX_PREC 1/4", lambda: D(1) / D(4))
x = D("1." + "1" * 60)
print(x, +x, x + 0, x * 1, x == +x, x.as_tuple().exponent, len(x.as_tuple().digits))
print(D(10**100) + 1, (D(10**20) + 1) % 7, D(3) * D("3" * 40))
print(D("9" * 60).adjusted(), D("9" * 60).sqrt(), D("1E-50").sqrt(), D("1E-51").sqrt(), D("4E-50").sqrt(), D("2E+101").sqrt())
print(sum(D(i) / D(7) for i in range(20)), math.prod([D("1.1")] * 20), math.fsum([D("0.1")] * 10))
import statistics

print(statistics.mean([D("1.5"), D("2.5"), D("3.5")]), statistics.median([D("1"), D("2")]), statistics.pstdev([D("1"), D("2"), D("3"), D("4")]))
import json

print(json.loads("[1.10, 2e5, 3]", parse_float=D, parse_int=D))
print(flags_of(getcontext()), traps_of(getcontext()))
