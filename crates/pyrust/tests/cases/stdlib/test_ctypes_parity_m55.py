"""CPython 3.12.3 parity for the M55 ctypes residuals (#3804).

Covers `c_char_p`/`c_wchar_p`/`c_void_p` repr, the abstract base classes,
unhashable data instances, `__doc__` of ctypes types and the `__module__` of
generated array/pointer types.  Pointer addresses and platform-specific type
names (`c_int` is `c_long` on Windows) are never printed.
"""

import ctypes
import re
import types
import _ctypes


def show(label, fn):
    try:
        print(label, "->", fn())
    except Exception as e:
        print(label, "!!", type(e).__name__, e)


# 1. repr of the pointer-valued simple types
print("== repr ==")
print(repr(ctypes.c_char_p(None)))
print(repr(ctypes.c_wchar_p(None)))
print(repr(ctypes.c_void_p(None)))
print(repr(ctypes.c_void_p(0)))
print(repr(ctypes.c_void_p(1234)))
print(repr(ctypes.c_void_p(-1)))
print(repr(ctypes.c_char_p(1234)))
print(repr(ctypes.c_wchar_p(1234)))
for cls, arg, prefix in (
    (ctypes.c_char_p, b"a", "c_char_p("),
    (ctypes.c_char_p, b"", "c_char_p("),
    (ctypes.c_wchar_p, "abc", "c_wchar_p("),
):
    r = repr(cls(arg))
    print(r.startswith(prefix), r.endswith(")"), r[len(prefix):-1].isdigit(), int(r[len(prefix):-1]) > 0)
print(ctypes.c_char_p(b"a").value, ctypes.c_char_p(b"").value, ctypes.c_wchar_p("abc").value)
print(ctypes.c_char_p(b"a").value, ctypes.c_char_p(None).value)


class MyCharP(ctypes.c_char_p):
    pass


class MyVoidP(ctypes.c_void_p):
    pass


class MyDouble(ctypes.c_double):
    pass


print(repr(MyCharP(None)))
print(bool(re.fullmatch(r"MyCharP\(\d+\)", repr(MyCharP(b"x")))))
print(bool(re.fullmatch(r"<MyVoidP object at 0x[0-9A-Fa-f]+>", repr(MyVoidP(5)))))
print(bool(re.fullmatch(r"<MyDouble object at 0x[0-9A-Fa-f]+>", repr(MyDouble(5)))))
print(repr(ctypes.c_double(1.5)), repr(ctypes.c_char(b"a")), repr(ctypes.c_bool(1)), repr(ctypes.c_wchar("w")))
print(repr(ctypes.py_object(5)), repr(ctypes.py_object()))
print(repr(ctypes.c_char_p.from_address(ctypes.addressof(ctypes.c_char_p(None)))))

# 2. abstract base classes
print("== abstract ==")
for cls in (ctypes.Structure, ctypes.Union, ctypes.Array, ctypes._SimpleCData, _ctypes.CFuncPtr):
    for args in ((), (1,)):
        show((cls.__name__, args), lambda: cls(*args))
for args in ((), (1,)):
    show(("_Pointer", args), lambda: ctypes._Pointer(*args))


class Plain(ctypes.Structure):
    pass


class WithFields(ctypes.Structure):
    _fields_ = [("a", ctypes.c_short), ("b", ctypes.c_short)]


class UnionFields(ctypes.Union):
    _fields_ = [("a", ctypes.c_short), ("b", ctypes.c_byte)]


print(ctypes.sizeof(Plain()), WithFields(1, 2).b, UnionFields(7).a)
show("Plain(1)", lambda: Plain(1))
show("WithFields(1,2,3)", lambda: WithFields(1, 2, 3))
print(len((ctypes.c_char * 4)()), len((ctypes.c_short * 3)(1, 2)))
print(ctypes.c_double().value, ctypes.c_char_p().value)


# 3. data instances are unhashable, types are not
print("== hash ==")


def try_hash(label, obj):
    try:
        hash(obj)
        print(label, "hashable")
    except TypeError as e:
        print(label, "TypeError", e)


samples = [
    ("c_byte", ctypes.c_byte(1)),
    ("c_short", ctypes.c_short(1)),
    ("c_int", ctypes.c_int(5)),
    ("c_long", ctypes.c_long(5)),
    ("c_longlong", ctypes.c_longlong(5)),
    ("c_double", ctypes.c_double(1.5)),
    ("c_char", ctypes.c_char(b"a")),
    ("c_char_p", ctypes.c_char_p(b"a")),
    ("c_wchar_p", ctypes.c_wchar_p("a")),
    ("c_void_p", ctypes.c_void_p(1)),
    ("py_object", ctypes.py_object(1)),
    ("Structure", WithFields(1, 2)),
    ("EmptyStructure", Plain()),
    ("Union", UnionFields(1)),
    ("Array", (ctypes.c_char * 4)()),
    ("IntArray", (ctypes.c_ubyte * 3)(1, 2, 3)),
    ("POINTER", ctypes.pointer(ctypes.c_short(1))),
    ("CFUNCTYPE", ctypes.CFUNCTYPE(None)()),
]
for label, obj in samples:
    try_hash(label, obj)
    show(label + " in dict", lambda: {obj: 1})
    show(label + " in set", lambda: {obj})
show("dict.__hash__ call", lambda: ctypes.c_short.__hash__(ctypes.c_short(1)))
print(hash(ctypes.c_short) == hash(ctypes.c_short), hash(WithFields) == hash(WithFields))
print({ctypes.c_short: 1, WithFields: 2, ctypes.c_char * 4: 3}[ctypes.c_short])
print(ctypes.c_short.__eq__ is object.__eq__, "__hash__" in ctypes.c_short.__dict__)


class Hashed(ctypes.c_short):
    def __hash__(self):
        return 7


class Eq(ctypes.c_short):
    def __eq__(self, other):
        return True


show("subclass __hash__", lambda: hash(Hashed(1)))
show("subclass __eq__", lambda: hash(Eq(1)))

# 4. __doc__
print("== doc ==")
for label, t in (
    ("c_short", ctypes.c_short),
    ("c_char", ctypes.c_char),
    ("c_double", ctypes.c_double),
    ("c_char_p", ctypes.c_char_p),
    ("c_wchar_p", ctypes.c_wchar_p),
    ("c_void_p", ctypes.c_void_p),
    ("py_object", ctypes.py_object),
    ("c_bool", ctypes.c_bool),
    ("Structure", ctypes.Structure),
    ("Union", ctypes.Union),
    ("Array", ctypes.Array),
    ("_SimpleCData", ctypes._SimpleCData),
    ("_Pointer", ctypes._Pointer),
    ("CFuncPtr", _ctypes.CFuncPtr),
    ("c_char*4", ctypes.c_char * 4),
    ("POINTER", ctypes.POINTER(ctypes.c_short)),
    ("CFUNCTYPE", ctypes.CFUNCTYPE(None)),
    ("be", ctypes.c_short.__ctype_be__),
    ("Plain", Plain),
    ("WithFields", WithFields),
):
    print(label, repr(t.__doc__), t.__dict__.get("__doc__", "missing") == t.__doc__)


class Documented(ctypes.Structure):
    "my docs"
    _fields_ = []


print(Documented.__doc__)

# 5. __module__ of generated types
print("== module ==")
print((ctypes.c_char * 7).__module__)
print((ctypes.c_ubyte * 11).__module__)
print((ctypes.c_wchar * 5).__module__)
print(ctypes.POINTER(ctypes.c_double).__module__)
print(ctypes.POINTER(WithFields).__module__)
print(type(ctypes.pointer(ctypes.c_float(1))).__module__)
print(ctypes.ARRAY(ctypes.c_float, 9).__module__ == ctypes.ARRAY(ctypes.c_float, 9).__module__)
print(ctypes.c_short.__module__, ctypes.c_char_p.__module__, ctypes.CFUNCTYPE(None).__module__)
print(ctypes.Structure.__module__, ctypes.Array.__module__, _ctypes.CFuncPtr.__module__)
print(WithFields.__module__, Plain.__module__)
print(ctypes.create_string_buffer(13).__class__.__module__)
print(ctypes.create_unicode_buffer(13).__class__.__module__)
mod = types.ModuleType("m55_other")
mod.__dict__["ctypes"] = ctypes
exec(
    "A = ctypes.c_int8 * 13\n"
    "P = ctypes.POINTER(ctypes.c_uint8)\n"
    "class Q(ctypes.Structure):\n    _fields_ = [('x', ctypes.c_int8)]\n"
    "PQ = ctypes.POINTER(Q)\n"
    "PI = type(ctypes.pointer(ctypes.c_float(1.0)))\n"
    "B = ctypes.c_uint8 * 17\n",
    mod.__dict__,
)
print(mod.A.__module__, mod.P.__module__, mod.Q.__module__, mod.PQ.__module__, mod.PI.__module__, mod.B.__module__)
# a class already created elsewhere keeps its first module
print((ctypes.c_uint8 * 17).__module__, ctypes.POINTER(ctypes.c_uint8).__module__)
print((ctypes.c_int8 * 13).__module__)
