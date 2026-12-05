# Issue #3860 (U16a): CPython 3.12.3 parity for class-level descriptors on
# builtin exceptions (BaseException & subclasses), range, slice, and complex.

import inspect
import os
import types


def show(label, fn):
    try:
        res = fn()
    except Exception as exc:
        print(label, "ERR", type(exc).__name__, exc)
    else:
        print(label, "OK", repr(res))


def check_descriptor_meta(cls, attr, expected_kind):
    d = getattr(cls, attr)
    assert vars(cls)[attr] is d, (cls, attr)
    expected_type = (
        types.GetSetDescriptorType
        if expected_kind == "getset_descriptor"
        else types.MemberDescriptorType
    )
    print(
        f"META {cls.__name__}.{attr}",
        type(d).__name__,
        type(d) is expected_type,
        repr(d),
        d.__name__,
        d.__qualname__,
        d.__objclass__ is cls,
        repr(d.__doc__),
        inspect.isgetsetdescriptor(d),
        inspect.ismemberdescriptor(d),
        inspect.isdatadescriptor(d),
        d.__get__(None, cls) is d,
        d.__get__(None, object) is d,
        hash(d) == hash(getattr(cls, attr)),
        d == getattr(cls, attr),
    )
    show(f"{cls.__name__}.{attr}.get(None)", lambda: d.__get__(None))
    show(f"{cls.__name__}.{attr}.get(None, None)", lambda: d.__get__(None, None))
    show(f"{cls.__name__}.{attr}.get()", lambda: d.__get__())
    show(f"{cls.__name__}.{attr}.get(1,2,3)", lambda: d.__get__(1, 2, 3))
    show(f"{cls.__name__}.{attr}.get(kw)", lambda: d.__get__(None, owner=cls))
    show(f"{cls.__name__}.{attr}.get(wrong)", lambda: d.__get__(object()))
    show(f"{cls.__name__}.{attr}.set(wrong)", lambda: d.__set__(object(), 1))
    show(f"{cls.__name__}.{attr}.del(wrong)", lambda: d.__delete__(object()))


# ============================================================================
# 1. range descriptors and unbound methods
# ============================================================================
for attr in ("start", "stop", "step"):
    check_descriptor_meta(range, attr, "member_descriptor")

r = range(1, 10, 2)
big_r = range(10**25, 10**25 + 100, 3)
print(
    "range.get",
    range.start.__get__(r),
    range.stop.__get__(r),
    range.step.__get__(r),
    range.start.__get__(big_r),
    range.stop.__get__(big_r),
    range.step.__get__(big_r),
)
for attr in ("start", "stop", "step"):
    d = getattr(range, attr)
    show(f"range.{attr}.set", lambda d=d: d.__set__(r, 5))
    show(f"range.{attr}.del", lambda d=d: d.__delete__(r))
    show(f"r.{attr}=5", lambda attr=attr: setattr(r, attr, 5))
    show(f"del r.{attr}", lambda attr=attr: delattr(r, attr))

print("range.count", type(range.count).__name__, repr(range.count), range.count.__objclass__ is range)
print("range.index", type(range.index).__name__, repr(range.index), range.index.__objclass__ is range)
print("range.__reduce__", type(range.__reduce__).__name__, repr(range.__reduce__), range.__reduce__.__objclass__ is range)
print("range.count call", range.count(r, 3), range.count(r, 4), range.count(big_r, 10**25 + 3))
print("range.index call", range.index(r, 5), range.index(big_r, 10**25 + 6))
print("range.count.__get__", range.count.__get__(r)(3), range.count.__get__(None, range) is range.count)
print("range.__reduce__ call", range.__reduce__(r), r.__reduce__())
print("range.__lt__", range.__lt__(range(1), range(2)), range.__le__(range(1), range(2)))
print("range.__gt__", range.__gt__(range(1), range(2)), range.__ge__(range(1), range(2)))
show("range.count()", lambda: range.count())
show("range.count(wrong)", lambda: range.count(123, 2))
show("range.count.__get__(wrong)", lambda: range.count.__get__(123))
show("range.index(wrong)", lambda: range.index(123, 2))
show("range.__len__(wrong)", lambda: range.__len__(123))
show("range.__reduce__(wrong)", lambda: range.__reduce__(123))
show("range.__reduce__()", lambda: range.__reduce__())
for name in ("start", "stop", "step", "count", "index", "__reduce__", "__reversed__", "__iter__", "__len__", "__getitem__", "__contains__", "__bool__", "__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__", "__hash__", "__repr__"):
    assert name in dir(range) and hasattr(range, name), name


# ============================================================================
# 2. slice descriptors and unbound methods
# ============================================================================
for attr in ("start", "stop", "step"):
    check_descriptor_meta(slice, attr, "member_descriptor")

s = slice(1, 5, 2)
print("slice.get", slice.start.__get__(s), slice.stop.__get__(s), slice.step.__get__(s))
for attr in ("start", "stop", "step"):
    d = getattr(slice, attr)
    show(f"slice.{attr}.set", lambda d=d: d.__set__(s, 9))
    show(f"slice.{attr}.del", lambda d=d: d.__delete__(s))
    show(f"s.{attr}=9", lambda attr=attr: setattr(s, attr, 9))
    show(f"del s.{attr}", lambda attr=attr: delattr(s, attr))
show("s.bogus=9", lambda: setattr(s, "bogus", 9))
show("del s.bogus", lambda: delattr(s, "bogus"))

print("slice.indices", type(slice.indices).__name__, repr(slice.indices), slice.indices.__objclass__ is slice)
print("slice.__reduce__", type(slice.__reduce__).__name__, repr(slice.__reduce__), slice.__reduce__.__objclass__ is slice)
print("slice.indices call", slice.indices(s, 10), slice.indices.__get__(s)(10), slice.indices.__get__(None, slice) is slice.indices)
print("slice.__reduce__ call", slice.__reduce__(s), s.__reduce__())
print("slice.cmp", slice.__eq__(s, slice(1, 5, 2)), slice.__ne__(s, slice(1, 6, 2)), slice.__lt__(slice(1, 2), slice(1, 3)), slice.__le__(s, s), slice.__gt__(slice(1, 6), slice(1, 5)), slice.__ge__(s, s))
print("slice.cmp.notimpl", slice.__eq__(s, 123), slice.__lt__(s, 123))
print("slice.__repr__", slice.__repr__(s), type(slice.__hash__(s)).__name__)
show("slice.indices()", lambda: slice.indices())
show("slice.indices(wrong)", lambda: slice.indices(123, 10))
show("slice.indices.__get__(wrong)", lambda: slice.indices.__get__(123))
show("slice.indices(s)", lambda: slice.indices(s))
show("slice.indices(s, x=1)", lambda: slice.indices(s, x=1))
show("slice.__reduce__()", lambda: slice.__reduce__())
show("slice.__reduce__(wrong)", lambda: slice.__reduce__(123))
show("slice.__reduce__(s, 1)", lambda: slice.__reduce__(s, 1))
show("slice.__eq__(wrong)", lambda: slice.__eq__(123, 123))
for name in ("start", "stop", "step", "indices", "__reduce__", "__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__", "__hash__", "__repr__"):
    assert name in dir(slice) and hasattr(slice, name), name


# ============================================================================
# 3. complex descriptors and unbound methods
# ============================================================================
for attr in ("real", "imag"):
    check_descriptor_meta(complex, attr, "member_descriptor")


class MyComplex(complex):
    pass


z = 1.5 + 2.5j
mz = MyComplex(3.0, -4.0)
print("complex.get", complex.real.__get__(z), complex.imag.__get__(z))
print("MyComplex.get", complex.real.__get__(mz), complex.imag.__get__(mz), MyComplex.real is complex.real, MyComplex.imag is complex.imag)
for attr in ("real", "imag"):
    d = getattr(complex, attr)
    show(f"complex.{attr}.set(z)", lambda d=d: d.__set__(z, 5.0))
    show(f"complex.{attr}.del(z)", lambda d=d: d.__delete__(z))
    show(f"z.{attr}=5", lambda attr=attr: setattr(z, attr, 5.0))
    show(f"del z.{attr}", lambda attr=attr: delattr(z, attr))
    show(f"complex.{attr}.set(mz)", lambda d=d: d.__set__(mz, 5.0))
    show(f"complex.{attr}.del(mz)", lambda d=d: d.__delete__(mz))
    show(f"mz.{attr}=5", lambda attr=attr: setattr(mz, attr, 5.0))
    show(f"del mz.{attr}", lambda attr=attr: delattr(mz, attr))

print("complex.conjugate", type(complex.conjugate).__name__, repr(complex.conjugate), complex.conjugate.__objclass__ is complex)
print("complex.conjugate call", complex.conjugate(z), complex.conjugate(mz), complex.conjugate.__get__(z)())
print("complex.__complex__", complex.__complex__(z), complex.__getnewargs__(z), complex.__format__(z, ""))
print("complex.arith", complex.__add__(1+2j, 3+4j), complex.__radd__(1+2j, 3), complex.__sub__(5+2j, 1+1j), complex.__mul__(1+2j, 3+4j), complex.__truediv__(4+2j, 2), complex.__pow__(1j, 2), complex.__neg__(1+2j), complex.__pos__(1+2j), complex.__abs__(3+4j), complex.__bool__(0j), complex.__bool__(1j))
show("complex.conjugate()", lambda: complex.conjugate())
show("complex.conjugate(wrong)", lambda: complex.conjugate(123))
show("complex.conjugate.__get__(wrong)", lambda: complex.conjugate.__get__(123))
for name in ("real", "imag", "conjugate", "__complex__", "__getnewargs__", "__format__", "__add__", "__radd__", "__sub__", "__rsub__", "__mul__", "__rmul__", "__truediv__", "__rtruediv__", "__pow__", "__rpow__", "__neg__", "__pos__", "__abs__", "__bool__", "__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__", "__hash__", "__repr__"):
    assert name in dir(complex) and hasattr(complex, name), name


# ============================================================================
# 4. BaseException and all builtin exception subclass descriptors
# ============================================================================
print("BaseException.__notes__ absent", hasattr(BaseException, "__notes__"))
for attr, kind in (
    ("args", "getset_descriptor"),
    ("__cause__", "getset_descriptor"),
    ("__context__", "getset_descriptor"),
    ("__traceback__", "getset_descriptor"),
    ("__suppress_context__", "member_descriptor"),
):
    check_descriptor_meta(BaseException, attr, kind)
    assert getattr(ValueError, attr) is getattr(BaseException, attr)
    assert getattr(OSError, attr) is getattr(BaseException, attr)

e = ValueError("a", "b")
print("BaseException.__suppress_context__ get", BaseException.__suppress_context__.__get__(e))
BaseException.__suppress_context__.__set__(e, True)
print("BaseException.__suppress_context__ after set", e.__suppress_context__)
show("BaseException.__suppress_context__ set int", lambda: BaseException.__suppress_context__.__set__(e, 1))
show("BaseException.__suppress_context__ del", lambda: BaseException.__suppress_context__.__delete__(e))

# BaseExceptionGroup / ExceptionGroup
for attr in ("message", "exceptions"):
    check_descriptor_meta(BaseExceptionGroup, attr, "member_descriptor")
    assert getattr(ExceptionGroup, attr) is getattr(BaseExceptionGroup, attr)
    assert attr not in vars(ExceptionGroup)

eg = ExceptionGroup("grp", [ValueError(1)])
print("BaseExceptionGroup.get", BaseExceptionGroup.message.__get__(eg), BaseExceptionGroup.exceptions.__get__(eg))
for attr in ("message", "exceptions"):
    d = getattr(BaseExceptionGroup, attr)
    show(f"BaseExceptionGroup.{attr}.set", lambda d=d: d.__set__(eg, "x"))
    show(f"BaseExceptionGroup.{attr}.del", lambda d=d: d.__delete__(eg))
show("BaseExceptionGroup.message.get(ValueError)", lambda: BaseExceptionGroup.message.__get__(ValueError(1)))

# OSError & subclasses
os_attrs = [
    ("errno", "member_descriptor"),
    ("strerror", "member_descriptor"),
    ("filename", "member_descriptor"),
    ("filename2", "member_descriptor"),
    ("characters_written", "getset_descriptor"),
]
if os.name == "nt":
    os_attrs.append(("winerror", "member_descriptor"))
else:
    print("posix OSError.winerror absent", hasattr(OSError, "winerror"))

for attr, kind in os_attrs:
    check_descriptor_meta(OSError, attr, kind)
    assert getattr(FileNotFoundError, attr) is getattr(OSError, attr)
    assert getattr(BlockingIOError, attr) is getattr(OSError, attr)
    assert attr not in vars(FileNotFoundError)

oe = OSError(2, "no file", "a.txt", None, "b.txt")
print("OSError.get", OSError.errno.__get__(oe), OSError.strerror.__get__(oe), OSError.filename.__get__(oe), OSError.filename2.__get__(oe))
OSError.errno.__set__(oe, 13)
OSError.strerror.__set__(oe, "perm")
OSError.filename.__set__(oe, "c.txt")
OSError.filename2.__set__(oe, "d.txt")
print("OSError.after_set", oe.errno, oe.strerror, oe.filename, oe.filename2)
OSError.errno.__delete__(oe)
OSError.filename.__delete__(oe)
print("OSError.after_del", oe.errno, oe.filename)
show("OSError.errno.get(ValueError)", lambda: OSError.errno.__get__(ValueError(1)))

# OSError.characters_written on plain OSError and BlockingIOError
show("OSError.cw unset", lambda: OSError.characters_written.__get__(oe))
OSError.characters_written.__set__(oe, 12)
print("OSError.cw set", OSError.characters_written.__get__(oe))
OSError.characters_written.__set__(oe, -1)
show("OSError.cw after -1", lambda: OSError.characters_written.__get__(oe))
OSError.characters_written.__set__(oe, 7)
OSError.characters_written.__delete__(oe)
show("OSError.cw after del", lambda: OSError.characters_written.__get__(oe))
show("OSError.cw del again", lambda: OSError.characters_written.__delete__(oe))
show("OSError.cw set str", lambda: OSError.characters_written.__set__(oe, "bad"))

# StopIteration
check_descriptor_meta(StopIteration, "value", "member_descriptor")
si = StopIteration(42)
print("StopIteration.get", StopIteration.value.__get__(si))
StopIteration.value.__set__(si, 99)
print("StopIteration.set", si.value)
StopIteration.value.__delete__(si)
print("StopIteration.del", si.value)

# SystemExit
check_descriptor_meta(SystemExit, "code", "member_descriptor")
se = SystemExit(3)
print("SystemExit.get", SystemExit.code.__get__(se))
SystemExit.code.__set__(se, 0)
print("SystemExit.set", se.code)
SystemExit.code.__delete__(se)
print("SystemExit.del", se.code)

# AttributeError
for attr in ("name", "obj"):
    check_descriptor_meta(AttributeError, attr, "member_descriptor")
ae = AttributeError("missing", name="foo", obj=123)
print("AttributeError.get", AttributeError.name.__get__(ae), AttributeError.obj.__get__(ae))
AttributeError.name.__set__(ae, "bar")
AttributeError.obj.__set__(ae, None)
print("AttributeError.set", ae.name, ae.obj)
AttributeError.name.__delete__(ae)
print("AttributeError.del", ae.name)

# NameError & UnboundLocalError
check_descriptor_meta(NameError, "name", "member_descriptor")
assert UnboundLocalError.name is NameError.name
ne = NameError("undef", name="x")
print("NameError.get", NameError.name.__get__(ne))
NameError.name.__set__(ne, "y")
print("NameError.set", ne.name)
NameError.name.__delete__(ne)
print("NameError.del", ne.name)

# ImportError & ModuleNotFoundError
for attr in ("msg", "name", "path", "name_from"):
    check_descriptor_meta(ImportError, attr, "member_descriptor")
    assert getattr(ModuleNotFoundError, attr) is getattr(ImportError, attr)
ie = ImportError("cannot import", name="mod", path="/tmp/mod.py")
print("ImportError.get", ImportError.msg.__get__(ie), ImportError.name.__get__(ie), ImportError.path.__get__(ie), ImportError.name_from.__get__(ie))
ImportError.name_from.__set__(ie, "sym")
print("ImportError.set", ie.name_from)
ImportError.name.__delete__(ie)
print("ImportError.del", ie.name)

# SyntaxError, IndentationError, TabError
for attr in ("msg", "filename", "lineno", "offset", "text", "end_lineno", "end_offset", "print_file_and_line"):
    check_descriptor_meta(SyntaxError, attr, "member_descriptor")
    assert getattr(IndentationError, attr) is getattr(SyntaxError, attr)
    assert getattr(TabError, attr) is getattr(SyntaxError, attr)
sy = SyntaxError("bad syntax", ("a.py", 10, 4, "x ="))
print(
    "SyntaxError.get",
    SyntaxError.msg.__get__(sy),
    SyntaxError.filename.__get__(sy),
    SyntaxError.lineno.__get__(sy),
    SyntaxError.offset.__get__(sy),
    SyntaxError.text.__get__(sy),
    SyntaxError.end_lineno.__get__(sy),
    SyntaxError.end_offset.__get__(sy),
    SyntaxError.print_file_and_line.__get__(sy),
)
SyntaxError.lineno.__set__(sy, 20)
SyntaxError.end_lineno.__set__(sy, 21)
SyntaxError.end_offset.__set__(sy, 8)
SyntaxError.print_file_and_line.__set__(sy, False)
print("SyntaxError.set", sy.lineno, sy.end_lineno, sy.end_offset, sy.print_file_and_line)
SyntaxError.text.__delete__(sy)
print("SyntaxError.del", sy.text)

# UnicodeError vs UnicodeDecodeError / UnicodeEncodeError / UnicodeTranslateError
for attr in ("encoding", "object", "start", "end", "reason"):
    print(f"UnicodeError.{attr} absent", hasattr(UnicodeError, attr))

for cls, mk in (
    (UnicodeDecodeError, lambda: UnicodeDecodeError("utf-8", b"\xff", 0, 1, "bad")),
    (UnicodeEncodeError, lambda: UnicodeEncodeError("ascii", "\xff", 0, 1, "bad")),
    (UnicodeTranslateError, lambda: UnicodeTranslateError("\xff", 0, 1, "bad")),
):
    for attr in ("encoding", "object", "start", "end", "reason"):
        check_descriptor_meta(cls, attr, "member_descriptor")
    u = mk()
    print(
        f"{cls.__name__}.get",
        cls.encoding.__get__(u),
        cls.object.__get__(u),
        cls.start.__get__(u),
        cls.end.__get__(u),
        cls.reason.__get__(u),
    )
    cls.start.__set__(u, 2)
    cls.end.__set__(u, 3)
    cls.reason.__set__(u, "updated")
    print(f"{cls.__name__}.set", u.start, u.end, u.reason)
    show(f"{cls.__name__}.start.set(str)", lambda cls=cls, u=u: cls.start.__set__(u, "x"))
    show(f"{cls.__name__}.start.del", lambda cls=cls, u=u: cls.start.__delete__(u))
    cls.reason.__delete__(u)
    print(f"{cls.__name__}.reason.del", u.reason)

# Cross-subclass descriptor rejection among Unicode*Error classes
assert UnicodeDecodeError.start is not UnicodeEncodeError.start
assert UnicodeEncodeError.start is not UnicodeTranslateError.start
show(
    "UnicodeDecodeError.start on UnicodeEncodeError",
    lambda: UnicodeDecodeError.start.__get__(UnicodeEncodeError("ascii", "\xff", 0, 1, "bad")),
)


# User exception subclasses inherit descriptors cleanly and can override them
class MyOSError(OSError):
    pass


class OverriddenOSError(OSError):
    errno = "custom"


assert MyOSError.errno is OSError.errno
my_oe = MyOSError(2, "msg")
OSError.errno.__set__(my_oe, 77)
print("MyOSError", my_oe.errno, OverriddenOSError.errno, OverriddenOSError(2, "msg").errno)

# dir() includes descriptors on exception classes
for cls, expected in (
    (BaseException, ("args", "__cause__", "__context__", "__traceback__", "__suppress_context__")),
    (BaseExceptionGroup, ("message", "exceptions", "args")),
    (OSError, ("errno", "strerror", "filename", "filename2", "characters_written")),
    (StopIteration, ("value",)),
    (SystemExit, ("code",)),
    (AttributeError, ("name", "obj")),
    (NameError, ("name",)),
    (ImportError, ("msg", "name", "path", "name_from")),
    (SyntaxError, ("msg", "filename", "lineno", "offset", "text", "end_lineno", "end_offset", "print_file_and_line")),
    (UnicodeDecodeError, ("encoding", "object", "start", "end", "reason")),
    (UnicodeEncodeError, ("encoding", "object", "start", "end", "reason")),
    (UnicodeTranslateError, ("encoding", "object", "start", "end", "reason")),
):
    d_names = set(dir(cls))
    for name in expected:
        assert name in d_names and hasattr(cls, name), (cls, name)
print("ALL_CHECKS_DONE")
