"""Issue #4050 (G15/G16): Type-level attributes/descriptors, os.__all__, and
zero dotted registry-name leaks in stdlib module namespaces.
"""

import importlib
import os
import types
import weakref

# ── Part A (G15): Zero dotted internal registry names in module namespaces ───

MODULES_TO_CHECK = [
    "__future__",
    "abc",
    "argparse",
    "array",
    "ast",
    "asyncio",
    "atexit",
    "base64",
    "bisect",
    "builtins",
    "bz2",
    "calendar",
    "cmath",
    "codecs",
    "collections",
    "collections.abc",
    "concurrent.futures",
    "configparser",
    "contextlib",
    "copy",
    "csv",
    "dataclasses",
    "datetime",
    "decimal",
    "difflib",
    "dis",
    "email.message",
    "enum",
    "errno",
    "fnmatch",
    "fractions",
    "functools",
    "gc",
    "glob",
    "gzip",
    "hashlib",
    "heapq",
    "hmac",
    "http.client",
    "importlib",
    "importlib.abc",
    "importlib.machinery",
    "importlib.metadata",
    "importlib.resources",
    "importlib.util",
    "inspect",
    "io",
    "ipaddress",
    "itertools",
    "json",
    "linecache",
    "locale",
    "logging",
    "lzma",
    "math",
    "multiprocessing",
    "numbers",
    "operator",
    "os",
    "os.path",
    "pathlib",
    "pickle",
    "platform",
    "pprint",
    "queue",
    "random",
    "re",
    "reprlib",
    "select",
    "selectors",
    "shutil",
    "signal",
    "socket",
    "sqlite3",
    "ssl",
    "stat",
    "statistics",
    "string",
    "struct",
    "subprocess",
    "sys",
    "sysconfig",
    "tarfile",
    "tempfile",
    "textwrap",
    "threading",
    "time",
    "tokenize",
    "tomllib",
    "traceback",
    "types",
    "typing",
    "unicodedata",
    "unittest",
    "urllib.parse",
    "uuid",
    "warnings",
    "weakref",
    "xml.etree.ElementTree",
    "zipfile",
    "zlib",
    "zoneinfo",
]

leaks = []
for mod_name in MODULES_TO_CHECK:
    mod = importlib.import_module(mod_name)
    bad_dir = [n for n in dir(mod) if "." in n]
    all_attr = getattr(mod, "__all__", None)
    bad_all = (
        [n for n in all_attr if isinstance(n, str) and "." in n]
        if isinstance(all_attr, (list, tuple))
        else []
    )
    if bad_dir or bad_all:
        leaks.append((mod_name, bad_dir, bad_all))

assert leaks == [], f"dotted names leaked: {leaks}"
print("g15_zero_dotted_leaks: ok")

# os.__all__ completeness and `from os import *`
assert "_exit" in os.__all__
assert hasattr(os, "_exit")
assert "statvfs_result" in os.__all__
assert hasattr(os, "statvfs_result")
assert "uname_result" in os.__all__
assert hasattr(os, "uname_result")
assert [n for n in os.__all__ if "." in n] == []
assert all(hasattr(os, n) for n in os.__all__)
star_ns = {}
exec("from os import *", star_ns)
assert "_exit" in star_ns
assert "statvfs_result" in star_ns
assert "uname_result" in star_ns
assert [n for n in star_ns if "." in n] == []
print("g15_os_all: ok")

# ── Part B (G16): dict_keys / dict_values / dict_items type-level attrs ──────

d = {1: "a", 2: "b"}
DK = type(d.keys())
DV = type(d.values())
DI = type(d.items())

for view_type in (DK, DI):
    for attr in (
        "__len__",
        "__iter__",
        "__contains__",
        "__reversed__",
        "mapping",
        "__and__",
        "__or__",
        "__sub__",
        "__xor__",
        "__rand__",
        "__ror__",
        "__rsub__",
        "__rxor__",
        "isdisjoint",
        "__eq__",
        "__ne__",
        "__lt__",
        "__le__",
        "__gt__",
        "__ge__",
        "__repr__",
        "__getattribute__",
    ):
        assert attr in view_type.__dict__, (view_type, attr)
    assert view_type.__dict__["__hash__"] is None

for attr in ("__len__", "__iter__", "__reversed__", "mapping", "__repr__", "__getattribute__"):
    assert attr in DV.__dict__, (DV, attr)

k = d.keys()
v = d.values()
it = d.items()
assert DK.__len__(k) == 2
assert list(DK.__iter__(k)) == [1, 2]
assert DK.__contains__(k, 1) is True
assert DK.__contains__(k, 99) is False
assert list(DK.__reversed__(k)) == [2, 1]
assert dict(DK.mapping.__get__(k)) == {1: "a", 2: "b"}
assert DK.__and__(k, {1, 3}) == {1}
assert DK.__or__(k, {3}) == {1, 2, 3}
assert DK.__sub__(k, {1}) == {2}
assert DK.__xor__(k, {1, 3}) == {2, 3}
assert DK.__rand__(k, {1, 3}) == {1}
assert DK.__ror__(k, {3}) == {1, 2, 3}
assert DK.__rsub__(k, {1, 3}) == {3}
assert DK.__rxor__(k, {1, 3}) == {2, 3}
assert DK.isdisjoint(k, {3, 4}) is True
assert DK.isdisjoint(k, {2, 4}) is False
assert DK.__eq__(k, {1, 2}) is True
assert DK.__ne__(k, {1, 2}) is False
assert DK.__lt__(k, {1, 2, 3}) is True
assert DK.__le__(k, {1, 2}) is True
assert DK.__gt__(k, {1}) is True
assert DK.__ge__(k, {1, 2}) is True

assert DV.__len__(v) == 2
assert list(DV.__iter__(v)) == ["a", "b"]
assert list(DV.__reversed__(v)) == ["b", "a"]
assert dict(DV.mapping.__get__(v)) == {1: "a", 2: "b"}

assert DI.__len__(it) == 2
assert list(DI.__iter__(it)) == [(1, "a"), (2, "b")]
assert DI.__contains__(it, (1, "a")) is True
assert list(DI.__reversed__(it)) == [(2, "b"), (1, "a")]
assert dict(DI.mapping.__get__(it)) == {1: "a", 2: "b"}
assert DI.isdisjoint(it, [(3, "c")]) is True
print("g16_dict_views: ok")

# ── Part B (G16): MethodWrapperType & BuiltinFunctionType ────────────────────

assert types.BuiltinMethodType is types.BuiltinFunctionType

MWT = types.MethodWrapperType
for attr in (
    "__call__",
    "__name__",
    "__self__",
    "__qualname__",
    "__objclass__",
    "__doc__",
    "__text_signature__",
    "__repr__",
    "__hash__",
    "__eq__",
    "__ne__",
    "__lt__",
    "__le__",
    "__gt__",
    "__ge__",
    "__reduce__",
    "__getattribute__",
):
    assert attr in MWT.__dict__, f"MethodWrapperType missing {attr}"

mw = (1).__add__
assert isinstance(mw, MWT)
assert MWT.__call__(mw, 2) == 3
assert MWT.__dict__["__name__"].__get__(mw) == "__add__"
assert MWT.__dict__["__self__"].__get__(mw) == 1
assert MWT.__dict__["__qualname__"].__get__(mw) == "int.__add__"
assert MWT.__dict__["__objclass__"].__get__(mw) is int
assert isinstance(MWT.__dict__["__doc__"].__get__(mw), str)
assert isinstance(MWT.__dict__["__text_signature__"].__get__(mw), str)
assert MWT.__eq__(mw, (1).__add__) is True
assert MWT.__ne__(mw, (1).__add__) is False
assert MWT.__lt__(mw, (1).__add__) is NotImplemented
assert isinstance(MWT.__hash__(mw), int)
assert MWT.__reduce__(mw) == (getattr, (1, "__add__"))
assert MWT.__repr__(mw) == repr(mw)

BFT = types.BuiltinFunctionType
for attr in (
    "__call__",
    "__name__",
    "__self__",
    "__qualname__",
    "__module__",
    "__doc__",
    "__text_signature__",
    "__repr__",
    "__hash__",
    "__eq__",
    "__ne__",
    "__lt__",
    "__le__",
    "__gt__",
    "__ge__",
    "__reduce__",
    "__getattribute__",
):
    assert attr in BFT.__dict__, f"BuiltinFunctionType missing {attr}"

assert isinstance(len, BFT)
assert BFT.__call__(len, [1, 2, 3]) == 3
assert BFT.__dict__["__name__"].__get__(len) == "len"
assert BFT.__dict__["__qualname__"].__get__(len) == "len"
assert BFT.__dict__["__module__"].__get__(len) == "builtins"
assert BFT.__dict__["__self__"].__get__(len) is __import__("builtins")
assert isinstance(BFT.__dict__["__doc__"].__get__(len), str)
assert isinstance(BFT.__dict__["__text_signature__"].__get__(len), str)
assert BFT.__eq__(len, len) is True
assert BFT.__ne__(len, abs) is True
assert BFT.__lt__(len, abs) is NotImplemented
assert isinstance(BFT.__hash__(len), int)
assert BFT.__reduce__(len) == "len"
assert BFT.__repr__(len) == repr(len)

lst = [1, 2]
bm = lst.append
assert isinstance(bm, BFT)
assert BFT.__call__(bm, 3) is None and lst == [1, 2, 3]
assert BFT.__dict__["__name__"].__get__(bm) == "append"
assert BFT.__dict__["__qualname__"].__get__(bm) == "list.append"
assert BFT.__dict__["__self__"].__get__(bm) is lst
assert BFT.__dict__["__module__"].__get__(bm) is None
assert BFT.__reduce__(bm) == (getattr, (lst, "append"))

try:
    MWT.__call__(len, [])
    assert False, "expected TypeError"
except TypeError:
    pass

try:
    BFT.__call__(mw, 2)
    assert False, "expected TypeError"
except TypeError:
    pass

print("g16_method_wrapper_and_builtin_func: ok")

# ── Part B (G16): bytearray.__alloc__, __buffer__, __release_buffer__ ────────

assert "__alloc__" in bytearray.__dict__
assert "__buffer__" in bytearray.__dict__
assert "__release_buffer__" in bytearray.__dict__
assert isinstance(bytearray.__dict__["__alloc__"], types.MethodDescriptorType)
assert isinstance(bytearray.__dict__["__buffer__"], types.WrapperDescriptorType)
assert isinstance(bytearray.__dict__["__release_buffer__"], types.WrapperDescriptorType)

assert bytearray().__alloc__() == 0
ba = bytearray(b"abc")
alloc = ba.__alloc__()
assert isinstance(alloc, int) and alloc >= len(ba) + 1
assert bytearray.__alloc__(ba) == alloc

try:
    ba.__alloc__(1)
    assert False, "expected TypeError"
except TypeError:
    pass

try:
    bytearray.__alloc__(b"abc")
    assert False, "expected TypeError"
except TypeError:
    pass

mv = ba.__buffer__(0)
assert isinstance(mv, memoryview)
assert bytes(mv) == b"abc"
assert ba.__release_buffer__(mv) is None

try:
    ba.__release_buffer__(mv)
    assert False, "expected ValueError on double release"
except ValueError:
    pass

mv2 = bytearray.__buffer__(ba, 0)
assert bytes(mv2) == b"abc"
assert bytearray.__release_buffer__(ba, mv2) is None

try:
    ba.__release_buffer__(123)
    assert False, "expected TypeError for non-memoryview"
except TypeError:
    pass

print("g16_bytearray: ok")

# ── Part B (G16): ModuleType & SimpleNamespace __dict__ descriptors ──────────

assert "__dict__" in types.ModuleType.__dict__
mod_dict_desc = types.ModuleType.__dict__["__dict__"]
assert isinstance(mod_dict_desc, types.MemberDescriptorType)
m = types.ModuleType("sample_mod")
m.x = 42
assert mod_dict_desc.__get__(None, types.ModuleType) is mod_dict_desc
assert mod_dict_desc.__get__(m) is m.__dict__
assert mod_dict_desc.__get__(m)["x"] == 42
try:
    mod_dict_desc.__set__(m, {})
    assert False, "expected AttributeError"
except AttributeError:
    pass
try:
    mod_dict_desc.__get__(123)
    assert False, "expected TypeError"
except TypeError:
    pass

assert "__dict__" in types.SimpleNamespace.__dict__
ns_dict_desc = types.SimpleNamespace.__dict__["__dict__"]
assert isinstance(ns_dict_desc, types.MemberDescriptorType)
ns = types.SimpleNamespace(a=1, b=2)
assert ns_dict_desc.__get__(None, types.SimpleNamespace) is ns_dict_desc
assert ns_dict_desc.__get__(ns) == {"a": 1, "b": 2}
try:
    ns_dict_desc.__set__(ns, {})
    assert False, "expected AttributeError"
except AttributeError:
    pass
try:
    ns_dict_desc.__get__(123)
    assert False, "expected TypeError"
except TypeError:
    pass

print("g16_module_and_simplenamespace: ok")

# ── Part B (G16): User-defined class __dict__ & __weakref__ descriptors ──────


class A:
    pass


class SubA(A):
    pass


class S:
    __slots__ = ("x",)


class SubS(S):
    pass


class SD:
    __slots__ = ("x", "__dict__")


class SW:
    __slots__ = ("x", "__weakref__")


class CustomDict:
    __dict__ = 42


class SubInt(int):
    pass


dd = A.__dict__["__dict__"]
dw = A.__dict__["__weakref__"]
assert isinstance(dd, types.GetSetDescriptorType)
assert isinstance(dw, types.GetSetDescriptorType)
assert dd.__name__ == "__dict__"
assert dd.__qualname__ == "A.__dict__"
assert dd.__objclass__ is A
assert repr(dd) == "<attribute '__dict__' of 'A' objects>"
assert dw.__name__ == "__weakref__"
assert dw.__qualname__ == "A.__weakref__"
assert dw.__objclass__ is A
assert repr(dw) == "<attribute '__weakref__' of 'A' objects>"

a = A()
a.x = 10
assert dd.__get__(None, A) is dd
assert dd.__get__(a, A) == {"x": 10}
dd.__set__(a, {"y": 20})
assert a.y == 20 and not hasattr(a, "x")
try:
    dd.__set__(a, 123)
    assert False, "expected TypeError"
except TypeError:
    pass
dd.__delete__(a)
assert a.__dict__ == {}

assert dw.__get__(None, A) is dw
assert dw.__get__(a, A) is None
wr_a = weakref.ref(a)
assert dw.__get__(a, A) is wr_a
try:
    dw.__set__(a, None)
    assert False, "expected AttributeError"
except AttributeError:
    pass
try:
    dw.__delete__(a)
    assert False, "expected AttributeError"
except AttributeError:
    pass
try:
    dd.__get__(1, A)
    assert False, "expected TypeError"
except TypeError:
    pass
try:
    dw.__get__(1, A)
    assert False, "expected TypeError"
except TypeError:
    pass

# Subclass and __slots__ layout rules
assert "__dict__" not in SubA.__dict__ and "__weakref__" not in SubA.__dict__
assert "__dict__" not in S.__dict__ and "__weakref__" not in S.__dict__
assert isinstance(SubS.__dict__["__dict__"], types.GetSetDescriptorType)
assert isinstance(SubS.__dict__["__weakref__"], types.GetSetDescriptorType)
assert isinstance(SD.__dict__["__dict__"], types.GetSetDescriptorType)
assert "__weakref__" not in SD.__dict__
assert "__dict__" not in SW.__dict__
assert isinstance(SW.__dict__["__weakref__"], types.GetSetDescriptorType)
assert CustomDict.__dict__["__dict__"] == 42
assert isinstance(CustomDict.__dict__["__weakref__"], types.GetSetDescriptorType)
assert isinstance(SubInt.__dict__["__dict__"], types.GetSetDescriptorType)
assert "__weakref__" not in SubInt.__dict__

print("g16_user_class_descriptors: ok")

# ── Part B (G16): BaseExceptionGroup & ExceptionGroup __weakref__ ────────────

assert hasattr(BaseExceptionGroup, "__weakref__") is False
assert hasattr(ExceptionGroup, "__weakref__") is True
eg_wr_desc = ExceptionGroup.__dict__["__weakref__"]
assert isinstance(eg_wr_desc, types.GetSetDescriptorType)
assert eg_wr_desc.__name__ == "__weakref__"
assert eg_wr_desc.__objclass__ is ExceptionGroup

eg = ExceptionGroup("msg", [ValueError("bad")])
r_eg = weakref.ref(eg)
assert r_eg() is eg
assert eg_wr_desc.__get__(eg, ExceptionGroup) is r_eg

try:
    weakref.ref(BaseExceptionGroup("msg", [KeyboardInterrupt()]))
    assert False, "expected TypeError for BaseExceptionGroup weakref"
except TypeError:
    pass

print("g16_exception_group_weakref: ok")
