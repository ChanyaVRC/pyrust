# Parity fixture for #3742: 3-argument pow() ternary dispatch with Decimal,
# printf %d/%i/%u/%o/%x/%X (and %e/%f/%g) of Decimal / __int__ / __index__
# objects, and math.log / log2 / log10 of integers too large for a double.
from decimal import Decimal
from fractions import Fraction
import math


def show(label, thunk):
    try:
        print(label, "->", repr(thunk()))
    except BaseException as e:
        print(label, "!!", type(e).__name__, e)


# ── N9a: 3-argument pow with Decimal in any position ────────────────────────
show("pow(2, Decimal(3), 5)", lambda: pow(2, Decimal(3), 5))
show("pow(2, 3, Decimal(5))", lambda: pow(2, 3, Decimal(5)))
show("pow(Decimal(2), 3, 5)", lambda: pow(Decimal(2), 3, 5))
show("pow(Decimal(2), Decimal(3), Decimal(5))", lambda: pow(Decimal(2), Decimal(3), Decimal(5)))
show("pow(Decimal(10), Decimal(3), Decimal(7))", lambda: pow(Decimal(10), Decimal(3), Decimal(7)))
show("pow(Decimal(-10), 3, 7)", lambda: pow(Decimal(-10), 3, 7))
show("pow(True, Decimal(3), 5)", lambda: pow(True, Decimal(3), 5))
show("pow(2, Decimal(3), True)", lambda: pow(2, Decimal(3), True))
show("pow(2, Decimal('3.5'), 5)", lambda: pow(2, Decimal("3.5"), 5))
show("pow(2, Decimal(3), 0)", lambda: pow(2, Decimal(3), 0))
show("pow(2, -1, Decimal(5))", lambda: pow(2, -1, Decimal(5)))
show("pow(Decimal(2), -1, 7)", lambda: pow(Decimal(2), -1, 7))
show("pow(2, 3, Decimal('5.5'))", lambda: pow(2, 3, Decimal("5.5")))
show("pow(Decimal(2), 100, 10**30)", lambda: pow(Decimal(2), 100, 10**30))
show("pow(Decimal('NaN'), 3, 5)", lambda: pow(Decimal("NaN"), 3, 5))
show("pow(2, Decimal('NaN'), 5)", lambda: pow(2, Decimal("NaN"), 5))
show("pow(2, 3, Decimal('NaN'))", lambda: pow(2, 3, Decimal("NaN")))
show("pow(2, 3, None)", lambda: pow(2, 3, None))
show("pow(2, Decimal(3), None)", lambda: pow(2, Decimal(3), None))
show("pow(Decimal(2), 3, None)", lambda: pow(Decimal(2), 3, None))
show("pow(2, Decimal(3))", lambda: pow(2, Decimal(3)))
show("pow(2, 3, 5)", lambda: pow(2, 3, 5))
show("pow(base=2, exp=Decimal(3), mod=5)", lambda: pow(base=2, exp=Decimal(3), mod=5))
show("pow(2, 3, mod=Decimal(5))", lambda: pow(2, 3, mod=Decimal(5)))

# float / other operands never reach Decimal's slot
show("pow(2.0, 3, 5)", lambda: pow(2.0, 3, 5))
show("pow(Decimal(2), 3.0, 5)", lambda: pow(Decimal(2), 3.0, 5))
show("pow(2.0, Decimal(3), 5)", lambda: pow(2.0, Decimal(3), 5))
show("pow(2, Decimal(3), 5.0)", lambda: pow(2, Decimal(3), 5.0))
show("pow(2.0, 3, Decimal(5))", lambda: pow(2.0, 3, Decimal(5)))
show("pow(2, 3.0, Decimal(5))", lambda: pow(2, 3.0, Decimal(5)))
show("pow(Decimal(2), 3, 5.5)", lambda: pow(Decimal(2), 3, 5.5))
show("pow(Decimal(2), 3, 'x')", lambda: pow(Decimal(2), 3, "x"))
show("pow(2, Decimal(3), 'x')", lambda: pow(2, Decimal(3), "x"))
show("pow(Fraction(1, 2), 3, 5)", lambda: pow(Fraction(1, 2), 3, 5))
show("pow(2, Fraction(3), 5)", lambda: pow(2, Fraction(3), 5))
show("pow(2, 3, Fraction(5))", lambda: pow(2, 3, Fraction(5)))
show("pow(Decimal(2), Fraction(3), 5)", lambda: pow(Decimal(2), Fraction(3), 5))


class A:
    def __pow__(self, o, m=None):
        return ("A.pow", type(o).__name__, m if not isinstance(m, A) else "A")

    def __rpow__(self, o, m=None):
        return ("A.rpow", o, m)


class B:
    def __pow__(self, o):
        return ("B.pow", o)

    def __rpow__(self, o):
        return ("B.rpow", o)


class OnlyR:
    def __rpow__(self, o):
        return ("OnlyR.rpow", o)


class NotImpl:
    def __pow__(self, o, m=None):
        return NotImplemented

    def __rpow__(self, o, m=None):
        return NotImplemented


class DecSub(Decimal):
    def __rpow__(self, o, m=None):
        return ("DecSub.rpow", o, m)


class IntSub(int):
    def __rpow__(self, o, m=None):
        return ("IntSub.rpow", o, m)


a, b, r, n = A(), B(), OnlyR(), NotImpl()
show("pow(a, 2, 3)", lambda: pow(a, 2, 3))
show("pow(2, a, 3)", lambda: pow(2, a, 3))
show("pow(2, 3, a)", lambda: pow(2, 3, a))
show("pow(a, 2, a)", lambda: pow(a, 2, a))
show("pow(b, 2, 3)", lambda: pow(b, 2, 3))
show("pow(2, b, 3)", lambda: pow(2, b, 3))
show("pow(2, 3, b)", lambda: pow(2, 3, b))
show("pow(r, 2, 3)", lambda: pow(r, 2, 3))
show("pow(2, r, 3)", lambda: pow(2, r, 3))
show("pow(n, 2, 3)", lambda: pow(n, 2, 3))
show("pow(2, n, 3)", lambda: pow(2, n, 3))
show("pow(2, 3, n)", lambda: pow(2, 3, n))
show("pow(a, 2)", lambda: pow(a, 2))
show("pow(2, a)", lambda: pow(2, a))
show("pow(b, 2)", lambda: pow(b, 2))
show("pow(2, b)", lambda: pow(2, b))
show("pow(2, r)", lambda: pow(2, r))
show("pow(Decimal(2), a, 3)", lambda: pow(Decimal(2), a, 3))
show("pow(a, Decimal(2), 3)", lambda: pow(a, Decimal(2), 3))
show("pow(Decimal(2), 3, a)", lambda: pow(Decimal(2), 3, a))
show("pow(2, Decimal(3), a)", lambda: pow(2, Decimal(3), a))
show("pow(a, 2, Decimal(3))", lambda: pow(a, 2, Decimal(3)))
show("pow(2, a, Decimal(3))", lambda: pow(2, a, Decimal(3)))
show("pow(Decimal(2), b, 3)", lambda: pow(Decimal(2), b, 3))
show("pow(b, Decimal(2), 3)", lambda: pow(b, Decimal(2), 3))
show("pow(Decimal(2), 3, b)", lambda: pow(Decimal(2), 3, b))
show("pow(n, a, 3)", lambda: pow(n, a, 3))
show("pow(1, n, n)", lambda: pow(1, n, n))

ds, i3 = DecSub(3), IntSub(3)
show("pow(Decimal(2), ds, 5)", lambda: pow(Decimal(2), ds, 5))
show("pow(Decimal(2), ds)", lambda: pow(Decimal(2), ds))
show("pow(2, ds, 5)", lambda: pow(2, ds, 5))
show("pow(2, 3, ds)", lambda: pow(2, 3, ds))
show("pow(ds, 2, 5)", lambda: pow(ds, 2, 5))
show("pow(2, i3, 5)", lambda: pow(2, i3, 5))
show("pow(2, i3)", lambda: pow(2, i3))
show("pow(2, 3, i3)", lambda: pow(2, 3, i3))
show("pow(i3, 2, 5)", lambda: pow(i3, 2, 5))


# ── N9b: printf integer / float conversions ─────────────────────────────────
class HasInt:
    def __init__(self, n):
        self.n = n

    def __int__(self):
        return self.n


class HasIndex:
    def __init__(self, n):
        self.n = n

    def __index__(self):
        return self.n


class HasFloat:
    def __float__(self):
        return 2.5


class HasIntAndFloat:
    def __int__(self):
        return 7

    def __float__(self):
        return 2.5


class BadInt:
    def __int__(self):
        return "x"


class BadIndex:
    def __index__(self):
        return 1.5


class BadFloat:
    def __float__(self):
        return "x"


class RaisingInt:
    def __int__(self):
        raise TypeError("boom")


class IntSub2(int):
    pass


class FloatSub(float):
    pass


class OnlyTrunc:
    def __trunc__(self):
        return 9


objs = [
    ("Decimal(3)", Decimal(3)),
    ("Decimal('-3.9')", Decimal("-3.9")),
    ("Decimal(255)", Decimal(255)),
    ("Decimal('1.5')", Decimal("1.5")),
    ("Decimal('NaN')", Decimal("NaN")),
    ("Decimal('Infinity')", Decimal("Infinity")),
    ("Decimal('-Infinity')", Decimal("-Infinity")),
    ("Decimal('sNaN')", Decimal("sNaN")),
    ("Decimal('1e30')", Decimal("1e30")),
    ("Decimal('-0')", Decimal("-0")),
    ("Fraction(7, 2)", Fraction(7, 2)),
    ("Fraction(255)", Fraction(255)),
    ("HasInt(5)", HasInt(5)),
    ("HasIndex(5)", HasIndex(5)),
    ("HasFloat()", HasFloat()),
    ("HasIntAndFloat()", HasIntAndFloat()),
    ("OnlyTrunc()", OnlyTrunc()),
    ("IntSub2(3)", IntSub2(3)),
    ("FloatSub(2.5)", FloatSub(2.5)),
    ("True", True),
    ("2.5", 2.5),
    ("-7", -7),
    ("10**40", 10**40),
    ("float('nan')", float("nan")),
    ("float('inf')", float("inf")),
    ("BadInt()", BadInt()),
    ("BadIndex()", BadIndex()),
    ("BadFloat()", BadFloat()),
    ("RaisingInt()", RaisingInt()),
    ("'s'", "s"),
    ("None", None),
    ("3+0j", 3 + 0j),
]
for fmt in ["%d", "%i", "%u", "%o", "%x", "%X", "%e", "%f", "%g", "%5d", "%+d", "%#x", "%.2f"]:
    for name, o in objs:
        show("%r %% %s" % (fmt, name), lambda fmt=fmt, o=o: fmt % o)
for fmt in [b"%d", b"%i", b"%u", b"%o", b"%x", b"%X", b"%f", b"%c"]:
    for name, o in objs:
        show("%r %% %s" % (fmt, name), lambda fmt=fmt, o=o: fmt % o)

show("tuple", lambda: "%d %d" % (Decimal(3), HasInt(4)))
show("mapping", lambda: "%(a)d" % {"a": Decimal(5)})
show("star width int-like", lambda: "%*d" % (HasIndex(5), 3))
show("star width Decimal", lambda: "%*d" % (Decimal(5), 3))
show("star prec Decimal", lambda: "%.*f" % (Decimal(2), 1.5))
show("%c Decimal", lambda: "%c" % Decimal(65))
show("%c HasIndex", lambda: "%c" % HasIndex(65))
show("big Decimal %d", lambda: "%d" % Decimal("123456789012345678901234567890.5"))
show("%10.3f Decimal", lambda: "%10.3f" % Decimal("2.0005"))
show("%f Decimal huge", lambda: "%f" % Decimal("1e400"))

# ── M29: math.log / log2 / log10 of huge integers ───────────────────────────
vals = [
    "10**400", "10**1000", "2**10000", "2**1023", "2**1024", "2**1024-1", "2**1025",
    "10**308", "10**309", "3**5000", "-(10**400)", "0", "-1", "1", "2", "10**400+1",
    "(1<<2000)", "(1<<2000)-1", "(1<<2000)+1", "3*(1<<1100)", "True", "False",
    "Fraction(10**400)", "Fraction(1, 10**400)", "Decimal(10)**400", "HasIndex(10**400)",
    "IntSub2(10**400)", "2**62", "2**63", "2**64", "2**53+1",
]
for fn in ["log", "log2", "log10", "log1p"]:
    for v in vals:
        show("math.%s(%s)" % (fn, v),
             lambda fn=fn, v=v: round(getattr(math, fn)(eval(v)), 9))

for x in ["10**400", "10**1000", "2**10000", "1", "2", "0", "-1", "10**400+1", "2**1024", "3**2000", "10**200", "10**401"]:
    for base in ["10", "2", "10**200", "10**400", "1", "0", "-2", "0.5", "2.5", "10**1000", "1.0", "True", "2**1024", "float('inf')"]:
        show("math.log(%s, %s)" % (x, base),
             lambda x=x, base=base: round(math.log(eval(x), eval(base)), 9))

for s in ["math.log()", "math.log(1, 2, 3)", "math.log('a')", "math.log(2, 'a')", "math.log(None)",
          "math.log2('a')", "math.log10(None)", "math.log(10**400, base=10)", "math.log2(10**400, 2)",
          "math.log10(-(10**400))", "math.log2(-(10**400))", "math.log(-(10**400), 10)",
          "math.log(10**400, -(10**400))", "math.log(10**400, 10**400)", "math.log(10**400, 0.0)",
          "math.log(0, 10**400)", "math.log(10, 0)", "math.log(10, 1)", "math.log(1, 1)",
          "math.log(0.0)", "math.log2(0.0)", "math.log10(0.0)", "math.log1p(10**400)"]:
    show(s, lambda s=s: eval(s))

# exact results
show("log2(2**10000)", lambda: math.log2(2**10000))
show("log10(10**1000)", lambda: math.log10(10**1000))
show("log10(10**400)", lambda: math.log10(10**400))
show("log(10**400, 10)", lambda: math.log(10**400, 10))
show("log(10**400, 10**200)", lambda: math.log(10**400, 10**200))
show("round(log(10**400), 6)", lambda: round(math.log(10**400), 6))
show("round(log2(10**400), 6)", lambda: round(math.log2(10**400), 6))
show("round(log10(10**400), 6)", lambda: round(math.log10(10**400), 6))

# bytes %-formatting reports every float-conversion failure the same way
show("b'%f' % 10**400", lambda: b"%f" % 10**400)
show("'%f' % 10**400", lambda: "%f" % 10**400)
show("b'%e' % Decimal('sNaN')", lambda: b"%e" % Decimal("sNaN"))
show("'%e' % Decimal('sNaN')", lambda: "%e" % Decimal("sNaN"))
