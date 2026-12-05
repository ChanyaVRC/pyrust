# U12 (#3838): the unbound numeric dunder surface of int/bool/float/complex and
# `__rmul__` on str/bytes/bytearray/list/tuple (type level and instance level).
# Every result is printed with its type so NotImplemented / bool-vs-int
# differences are visible.

import warnings

# `~True` (bool.__invert__) is deprecated in 3.12; keep stderr identical.
warnings.simplefilter("ignore")


def show(label, f):
    try:
        r = f()
        if r is NotImplemented:
            s = "NotImplemented"
        else:
            s = "%s:%r" % (type(r).__name__, r)
    except BaseException as e:
        s = "!%s: %s" % (type(e).__name__, e)
    print(label, "->", s)


class BigInt(int):
    pass


class Flt(float):
    pass


NUMERIC_DUNDERS = [
    "__add__", "__radd__", "__sub__", "__rsub__", "__mul__", "__rmul__",
    "__truediv__", "__rtruediv__", "__floordiv__", "__rfloordiv__",
    "__mod__", "__rmod__", "__divmod__", "__rdivmod__", "__pow__", "__rpow__",
    "__lshift__", "__rlshift__", "__rshift__", "__rrshift__",
    "__and__", "__rand__", "__xor__", "__rxor__", "__or__", "__ror__",
    "__neg__", "__pos__", "__abs__", "__invert__", "__bool__", "__int__",
    "__float__", "__index__", "__round__", "__trunc__", "__floor__",
    "__ceil__", "__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__",
]

def applies(T, n):
    # `float.__or__` / `complex.__or__` resolve to `type.__or__` (PEP 604 unions),
    # not a numeric slot, so they are not part of this surface.
    return not (T in (float, complex) and n in ("__or__", "__ror__"))


# 1. dir()/hasattr surface at the type level and on instances.
samples = {int: 5, bool: True, float: 1.5, complex: 1 + 2j}
for T, v in samples.items():
    present = [n for n in NUMERIC_DUNDERS if applies(T, n) and hasattr(T, n)]
    print(T.__name__, "type", present)
    print(T.__name__, "inst", [n for n in NUMERIC_DUNDERS if applies(T, n) and hasattr(v, n)])

# 2. Unbound/bound calls: every dunder against a spread of operands.
operands = {
    int: [7, -3, 0, True, 2.5, 1 + 2j, "a", None, BigInt(2), 10**30],
    bool: [True, False, 1, 0, 2.5, "a", None],
    float: [1.5, -2.0, 0.0, 3, True, 2 + 1j, "a", None, Flt(2.0), BigInt(2)],
    complex: [1 + 2j, 3 + 4j, 0j, 2, 2.5, True, "a", None],
}
receivers = {
    int: [7, -4, 0, True],
    bool: [True, False],
    float: [1.5, -2.5, 0.0],
    complex: [1 + 2j, 3 + 4j],
}
BINARY = [n for n in NUMERIC_DUNDERS if n not in (
    "__neg__", "__pos__", "__abs__", "__invert__", "__bool__", "__int__",
    "__float__", "__index__", "__round__", "__trunc__", "__floor__",
    "__ceil__")]
for T in (int, bool, float, complex):
    tn = T.__name__
    for n in BINARY:
        if not applies(T, n) or not hasattr(T, n):
            continue
        unbound = getattr(T, n)
        for r in receivers[T]:
            for o in operands[T]:
                if n in ("__pow__", "__rpow__", "__lshift__", "__rlshift__") and (
                    (isinstance(o, int) and abs(o) > 100)
                    or (isinstance(r, int) and abs(r) > 100)
                ):
                    continue
                show("%s.%s(%r, %r)" % (tn, n, r, o), lambda: unbound(r, o))
                show("(%r).%s(%r)" % (r, n, o), lambda: getattr(r, n)(o))
    for n in ["__neg__", "__pos__", "__abs__", "__invert__", "__bool__", "__int__",
              "__float__", "__index__", "__round__", "__trunc__", "__floor__", "__ceil__"]:
        if not hasattr(T, n):
            continue
        unbound = getattr(T, n)
        for r in receivers[T]:
            show("%s.%s(%r)" % (tn, n, r), lambda: unbound(r))
            show("(%r).%s()" % (r, n), lambda: getattr(r, n)())

# 3. Wrong receiver types raise the descriptor TypeError.
for T in (int, bool, float, complex):
    for n in ["__add__", "__radd__", "__neg__", "__and__", "__abs__", "__bool__",
              "__pow__", "__rpow__", "__divmod__", "__invert__", "__eq__"]:
        if hasattr(T, n):
            f = getattr(T, n)
            show("%s.%s('a', 1)" % (T.__name__, n), lambda: f("a", 1))
            show("%s.%s(1j, 1)" % (T.__name__, n), lambda: f(1j, 1) if T is not complex else f("a", 1))
            show("%s.%s(1.5, 1)" % (T.__name__, n), lambda: f(1.5, 1) if T is not float else f("a", 1))

# 4. bool-owned vs int-owned bitwise slots.
show("bool.__and__(True, False)", lambda: bool.__and__(True, False))
show("bool.__and__(True, 1)", lambda: bool.__and__(True, 1))
show("bool.__rand__(True, 1)", lambda: bool.__rand__(True, 1))
show("bool.__xor__(True, True)", lambda: bool.__xor__(True, True))
show("bool.__or__(False, 2)", lambda: bool.__or__(False, 2))
show("bool.__and__(1, True)", lambda: bool.__and__(1, True))
show("int.__and__(True, True)", lambda: int.__and__(True, True))
show("int.__rand__(True, True)", lambda: int.__rand__(True, True))
show("int.__ror__(True, False)", lambda: int.__ror__(True, False))
show("int.__rxor__(True, True)", lambda: int.__rxor__(True, True))
show("(True).__and__(False)", lambda: (True).__and__(False))
show("(True).__and__(3)", lambda: (True).__and__(3))
show("(True).__rand__(3)", lambda: (True).__rand__(3))
show("(True).__rand__('a')", lambda: (True).__rand__("a"))
show("(True).__ror__(False)", lambda: (True).__ror__(False))
show("bool.__add__(True, True)", lambda: bool.__add__(True, True))
show("bool.__neg__(True)", lambda: bool.__neg__(True))
show("int.__repr__(True)", lambda: int.__repr__(True))
show("bool.__repr__(True)", lambda: bool.__repr__(True))
show("bool.__repr__(1)", lambda: bool.__repr__(1))
show("bool.__bool__(False)", lambda: bool.__bool__(False))
print([n for n in ("__and__", "__rand__", "__or__", "__ror__", "__xor__", "__rxor__", "__invert__", "__add__", "__neg__")
       if n in vars(bool)])

# 5. Reflected operand order and pow forms.
show("int.__rsub__(1, 10)", lambda: int.__rsub__(1, 10))
show("int.__rtruediv__(4, 2)", lambda: int.__rtruediv__(4, 2))
show("int.__rfloordiv__(3, 10)", lambda: int.__rfloordiv__(3, 10))
show("int.__rmod__(3, 10)", lambda: int.__rmod__(3, 10))
show("int.__rdivmod__(3, 10)", lambda: int.__rdivmod__(3, 10))
show("int.__rlshift__(2, 1)", lambda: int.__rlshift__(2, 1))
show("int.__rrshift__(1, 8)", lambda: int.__rrshift__(1, 8))
show("float.__rsub__(1.0, 10)", lambda: float.__rsub__(1.0, 10))
show("float.__rdivmod__(3.0, 10)", lambda: float.__rdivmod__(3.0, 10))
show("complex.__rsub__(1j, 10)", lambda: complex.__rsub__(1j, 10))
show("int.__pow__(2, 3, 5)", lambda: int.__pow__(2, 3, 5))
show("int.__pow__(2, 3, None)", lambda: int.__pow__(2, 3, None))
show("int.__pow__(2, 3, 0)", lambda: int.__pow__(2, 3, 0))
show("int.__pow__(2, -1, 5)", lambda: int.__pow__(2, -1, 5))
show("int.__pow__(2, 3, 1.5)", lambda: int.__pow__(2, 3, 1.5))
show("int.__rpow__(3, 2)", lambda: int.__rpow__(3, 2))
show("int.__rpow__(3, 2, 5)", lambda: int.__rpow__(3, 2, 5))
show("int.__rpow__(3, 2, None)", lambda: int.__rpow__(3, 2, None))
show("(3).__rpow__(2, 5)", lambda: (3).__rpow__(2, 5))
show("float.__pow__(2.0, 3, 5)", lambda: float.__pow__(2.0, 3, 5))
show("float.__pow__(2.0, 3, None)", lambda: float.__pow__(2.0, 3, None))
show("float.__rpow__(2.0, 3, None)", lambda: float.__rpow__(2.0, 3, None))
show("complex.__pow__(2j, 3, None)", lambda: complex.__pow__(2j, 3, None))
show("complex.__pow__(2j, 3, 5)", lambda: complex.__pow__(2j, 3, 5))
show("complex.__rpow__(2j, 3, 5)", lambda: complex.__rpow__(2j, 3, 5))
show("(1).__pow__()", lambda: (1).__pow__())
show("(1).__pow__(1, 2, 3)", lambda: (1).__pow__(1, 2, 3))
show("int.__pow__(2)", lambda: int.__pow__(2))
show("int.__add__(1)", lambda: int.__add__(1))
show("int.__add__(1, 2, 3)", lambda: int.__add__(1, 2, 3))

# 6. NotImplemented instead of TypeError for incompatible operands.
show("int.__add__(1, 'a')", lambda: int.__add__(1, "a"))
show("int.__add__(1, 1.5)", lambda: int.__add__(1, 1.5))
show("float.__add__(1.0, 'a')", lambda: float.__add__(1.0, "a"))
show("float.__add__(1.0, 1j)", lambda: float.__add__(1.0, 1j))
show("complex.__add__(1j, 'a')", lambda: complex.__add__(1j, "a"))
show("int.__neg__('a')", lambda: int.__neg__("a"))
show("float.__neg__('a')", lambda: float.__neg__("a"))
show("complex.__abs__(3+4j)", lambda: complex.__abs__(3 + 4j))
show("int.__eq__(1, 1.0)", lambda: int.__eq__(1, 1.0))
show("float.__eq__(1.0, 1)", lambda: float.__eq__(1.0, 1))
show("int.__lt__(1, 2.5)", lambda: int.__lt__(1, 2.5))
show("complex.__lt__(1j, 1j)", lambda: complex.__lt__(1j, 1j))
show("int.__add__(1, BigInt(5))", lambda: int.__add__(1, BigInt(5)))
show("int.__radd__(BigInt(5), 1)", lambda: int.__radd__(BigInt(5), 1))
show("float.__radd__(1.5, Flt(1))", lambda: float.__radd__(1.5, Flt(1)))

# 7. Zero-division / overflow errors through the slots.
show("int.__truediv__(1, 0)", lambda: int.__truediv__(1, 0))
show("int.__rtruediv__(0, 1)", lambda: int.__rtruediv__(0, 1))
show("int.__floordiv__(1, 0)", lambda: int.__floordiv__(1, 0))
show("int.__divmod__(1, 0)", lambda: int.__divmod__(1, 0))
show("float.__floordiv__(1.0, 0)", lambda: float.__floordiv__(1.0, 0))
show("float.__rtruediv__(0.0, 1)", lambda: float.__rtruediv__(0.0, 1))
show("complex.__truediv__(1j, 0)", lambda: complex.__truediv__(1j, 0))
show("int.__lshift__(1, -1)", lambda: int.__lshift__(1, -1))

# 8. Common idioms that pass unbound dunders around.
show("map neg", lambda: list(map(int.__neg__, [1, -2])))
show("map float add", lambda: list(map(float.__add__, [1.0, 2.0], [3.0, 4.0])))
show("map complex abs", lambda: list(map(complex.__abs__, [3 + 4j, 0j])))
show("sorted key", lambda: sorted([-3, 2, -1], key=int.__abs__))
show("reduce radd", lambda: __import__("functools").reduce(int.__radd__, [1, 2, 3]))
show("subclass neg", lambda: int.__neg__(BigInt(5)))
show("subclass inst radd", lambda: BigInt(5).__radd__(1))
show("float subclass", lambda: float.__neg__(Flt(1.5)))

# 9. Sequence `__rmul__` (type level and instance level).
seqs = [("a", str), (b"a", bytes), (bytearray(b"a"), bytearray), ([1], list), ((1,), tuple)]
counts = [3, 0, -1, True, False, 2.5, "x", None, 10**30, 1j]


class Idx:
    def __index__(self):
        return 2


for s, T in seqs:
    tn = T.__name__
    for n in ["__mul__", "__rmul__"]:
        print(tn, n, hasattr(T, n), hasattr(s, n))
        unbound = getattr(T, n)
        for c in counts + [Idx()]:
            label_c = "Idx()" if isinstance(c, Idx) else repr(c)
            show("%s.%s(%r, %s)" % (tn, n, s, label_c), lambda: unbound(T(s), c))
            show("%r.%s(%s)" % (s, n, label_c), lambda: getattr(T(s), n)(c))
        show("%s.%s()" % (tn, n), lambda: unbound())
        show("%s.%s(s)" % (tn, n), lambda: unbound(T(s)))
        show("%s.%s(object(), 2)" % (tn, n), lambda: unbound(object(), 2))
        show("inst %s()" % n, lambda: getattr(T(s), n)())
        show("inst %s(1, 2)" % n, lambda: getattr(T(s), n)(1, 2))
    show("%s.__add__(s, s)" % tn, lambda: T.__add__(T(s), T(s)))
    show("%s.__add__(s, 1)" % tn, lambda: T.__add__(T(s), 1))
    show("%s.__add__(s)" % tn, lambda: T.__add__(T(s)))
    show("%s.__add__(object(), s)" % tn, lambda: T.__add__(object(), T(s)))
    show("%s.__radd__" % tn, lambda: hasattr(T, "__radd__"))

print("a".__rmul__(3), str.__rmul__("a", 3))
print(b"a".__rmul__(3), bytes.__rmul__(b"a", 3))
print(bytearray(b"a").__rmul__(3), bytearray.__rmul__(bytearray(b"a"), 3))
print([1].__rmul__(3), list.__rmul__([1], 3))
print((1,).__rmul__(3), tuple.__rmul__((1,), 3))
print("a".__rmul__(0), "a".__rmul__(-1), "a".__rmul__(True))
show("map str.__rmul__", lambda: list(map(str.__rmul__, ["a", "b"], [2, 3])))
show("map list.__rmul__", lambda: list(map(list.__rmul__, [[1], [2]], [2, 3])))


class MyList(list):
    pass


class MyTuple(tuple):
    pass


class MyStr(str):
    pass


show("MyList rmul", lambda: MyList([1]).__rmul__(3))
show("MyTuple rmul", lambda: MyTuple((1,)).__rmul__(3))
show("MyStr rmul", lambda: MyStr("a").__rmul__(3))
show("list.__rmul__(MyList)", lambda: list.__rmul__(MyList([1]), 2))
show("str.__rmul__(MyStr)", lambda: str.__rmul__(MyStr("a"), 2))

# 10. In-place identity is unchanged.
lst = [1]
print(lst.__imul__(2) is lst, lst)
ba = bytearray(b"a")
print(ba.__imul__(2) is ba, ba)
