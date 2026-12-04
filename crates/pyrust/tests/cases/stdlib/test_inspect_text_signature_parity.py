# CPython 3.12.3 parity for `__text_signature__` on native builtins and the
# `inspect.signature()` / `inspect.getfullargspec()` results parsed from it
# (issue #3796).
import builtins
import cmath
import functools
import inspect
import math
import operator
import re


def attempt(fn, *args, **kwargs):
    try:
        result = fn(*args, **kwargs)
    except Exception as e:
        result = f"{type(e).__name__}: {e}"
    # Reprs of bound builtins carry an address.
    return re.sub(r"0x[0-9A-Fa-f]+", "0x?", str(result))


def text_signature(obj):
    try:
        return repr(obj.__text_signature__)
    except AttributeError as e:
        return f"AttributeError: {e}"


def show(label, obj):
    print(label, "|", text_signature(obj))
    print("   signature:", attempt(lambda: str(inspect.signature(obj))))
    print("   argspec:", attempt(inspect.getfullargspec, obj))


def section(title):
    print(f"--- {title} ---")


# ---------------------------------------------------------------------------
section("builtins functions")
for name in [
    "abs", "aiter", "all", "anext", "any", "ascii", "bin", "breakpoint", "callable",
    "chr", "compile", "delattr", "dir", "divmod", "eval", "exec", "format", "getattr",
    "globals", "hasattr", "hash", "hex", "id", "input", "isinstance", "issubclass",
    "iter", "len", "locals", "max", "min", "next", "oct", "open", "ord", "pow", "print",
    "repr", "round", "setattr", "sorted", "sum", "vars", "__import__", "__build_class__",
]:
    show(name, getattr(builtins, name))

# ---------------------------------------------------------------------------
section("builtin types")
for name in [
    "bool", "bytearray", "bytes", "complex", "dict", "enumerate", "filter", "float",
    "frozenset", "int", "list", "map", "memoryview", "object", "property", "range",
    "reversed", "set", "slice", "str", "tuple", "type", "zip", "BaseException",
    "Exception", "ValueError", "OSError",
]:
    show(name, getattr(builtins, name))
for name in ["classmethod", "staticmethod", "super"]:
    print(name, "|", text_signature(getattr(builtins, name)))

# ---------------------------------------------------------------------------
section("method descriptors and bound builtin methods")
for label, obj in [
    ("str.split", str.split),
    ("'a'.split", "a".split),
    ("str.join", str.join),
    ("str.replace", str.replace),
    ("str.startswith", str.startswith),
    ("str.format", str.format),
    ("str.encode", str.encode),
    ("'a'.encode", "a".encode),
    ("list.append", list.append),
    ("[].append", [].append),
    ("list.sort", list.sort),
    ("[].sort", [].sort),
    ("list.pop", list.pop),
    ("list.insert", list.insert),
    ("dict.get", dict.get),
    ("{}.get", {}.get),
    ("dict.pop", dict.pop),
    ("dict.update", dict.update),
    ("dict.setdefault", dict.setdefault),
    ("set.add", set.add),
    ("tuple.index", tuple.index),
    ("bytes.decode", bytes.decode),
    ("b''.hex", b"".hex),
    ("int.bit_length", int.bit_length),
    ("(5).to_bytes", (5).to_bytes),
    ("float.is_integer", float.is_integer),
]:
    show(label, obj)

# ---------------------------------------------------------------------------
section("class and static methods")
for label, obj in [
    ("dict.fromkeys", dict.fromkeys),
    ("int.from_bytes", int.from_bytes),
    ("bytes.fromhex", bytes.fromhex),
    ("float.fromhex", float.fromhex),
    ("str.maketrans", str.maketrans),
]:
    show(label, obj)

# ---------------------------------------------------------------------------
section("slot wrappers, method-wrappers and __new__")
for label, obj in [
    ("object.__init__", object.__init__),
    ("object.__eq__", object.__eq__),
    ("int.__add__", int.__add__),
    ("(1).__add__", (1).__add__),
    ("str.__len__", str.__len__),
    ("'ab'.__len__", "ab".__len__),
    ("True.__add__", True.__add__),
    ("bool.__add__", bool.__add__),
    ("object.__new__", object.__new__),
    ("int.__new__", int.__new__),
    ("float.__new__", float.__new__),
    ("len.__call__", len.__call__),
    ("[].append.__call__", [].append.__call__),
]:
    show(label, obj)
print(object.__new__.__self__, int.__new__.__self__, float.__new__.__self__)

# ---------------------------------------------------------------------------
section("subclasses of builtin types")


class MyList(list):
    pass


class MyInt(int):
    pass


class MyDict(dict):
    def get(self, key):
        return key


def shadowing_class():
    # A user class named like a builtin type does not borrow its methods.
    class int(str):
        pass

    return int


for label, obj in [
    ("MyList", MyList),
    ("MyList.append", MyList.append),
    ("MyList().append", MyList().append),
    ("MyInt(3).bit_length", MyInt(3).bit_length),
    ("MyDict().pop", MyDict().pop),
    ("shadowing int('a').split", shadowing_class()("a").split),
]:
    show(label, obj)

# ---------------------------------------------------------------------------
section("native modules")
for label, obj in [
    ("math.sin", math.sin),
    ("math.pow", math.pow),
    ("math.isclose", math.isclose),
    ("math.gcd", math.gcd),
    ("math.lcm", math.lcm),
    ("math.log", math.log),
    ("math.hypot", math.hypot),
    ("math.floor", math.floor),
    ("math.prod", math.prod),
    ("math.perm", math.perm),
    ("math.comb", math.comb),
    ("math.dist", math.dist),
    ("math.fsum", math.fsum),
    ("math.ldexp", math.ldexp),
    ("math.nextafter", math.nextafter),
    ("cmath.sqrt", cmath.sqrt),
    ("cmath.isclose", cmath.isclose),
    ("cmath.log", cmath.log),
    ("operator.add", operator.add),
    ("operator.index", operator.index),
    ("functools.reduce", functools.reduce),
    ("functools.cmp_to_key", functools.cmp_to_key),
]:
    show(label, obj)

# ---------------------------------------------------------------------------
section("functools.partial")
for label, obj in [
    ("partial(len)", functools.partial(len)),
    ("partial(sorted, reverse=True)", functools.partial(sorted, reverse=True)),
    ("partial(pow, 2)", functools.partial(pow, 2)),
    ("partial(round, ndigits=2)", functools.partial(round, ndigits=2)),
    ("partial(print, 1, sep='-')", functools.partial(print, 1, sep="-")),
    ("partial(math.isclose, abs_tol=0.5)", functools.partial(math.isclose, abs_tol=0.5)),
    ("partial([].append)", functools.partial([].append)),
]:
    show(label, obj)
print(attempt(lambda: str(inspect.signature(functools.partial(len, [1], 2)))))

# ---------------------------------------------------------------------------
section("signature objects")
sig = inspect.signature(sorted)
print(repr(sig))
for param in sig.parameters.values():
    print(param.name, param.kind, repr(param.default))
print(inspect.signature(round).bind(1.5).arguments)
print(attempt(lambda: inspect.signature(len).bind()))
print(inspect.signature("a".split) == inspect.signature(str.split).replace(
    parameters=list(inspect.signature(str.split).parameters.values())[1:]))
print(inspect.Signature.from_callable(pow))
print(attempt(inspect.Signature.from_callable, min))

# ---------------------------------------------------------------------------
section("private helpers")
print(inspect._signature_fromstr(inspect.Signature, len, "($module, obj, /)"))
print(inspect._signature_fromstr(inspect.Signature, len, "($module, obj, /)", False))
print(inspect._signature_fromstr(inspect.Signature, [].append, "($self, object, /)"))
print(inspect._signature_fromstr(inspect.Signature, [].append, "($self, object, /)", False))
print(inspect._signature_fromstr(inspect.Signature, list.append, "($self, object, /)"))
print(inspect._signature_fromstr(inspect.Signature, len, "(a=sys.maxsize, b=sys.maxsize-1)"))
print(attempt(inspect._signature_fromstr, inspect.Signature, len, "(a, [b])"))
print(inspect._signature_from_builtin(inspect.Signature, len))
print(inspect._signature_from_builtin(inspect.Signature, [].append, False))
print(inspect._signature_from_builtin(inspect.Signature, dict.fromkeys, False))
print(attempt(inspect._signature_from_builtin, inspect.Signature, min))
print(attempt(inspect._signature_from_builtin, inspect.Signature, abs.__call__))
print(inspect._signature_is_builtin(len), inspect._signature_is_builtin(str.split))

# ---------------------------------------------------------------------------
section("user classes")


class Plain:
    pass


class Documented:
    "Documented(a, b=1)\n--\n\nA class with a text signature."


class NotMarked:
    "NotMarked(a, b)\n\nNo end marker."


class Shadowed:
    __text_signature__ = "(x)"


for cls in [Plain, Documented, NotMarked, Shadowed]:
    print(cls.__name__, repr(cls.__text_signature__), attempt(lambda: str(inspect.signature(cls))))
print("__text_signature__" in Shadowed.__dict__, "__text_signature__" in Plain.__dict__)
print(attempt(getattr, Plain(), "__text_signature__"))
print(attempt(getattr, [], "__text_signature__"))
print(attempt(getattr, 1, "__text_signature__"))
print(hasattr(Plain, "__text_signature__"), hasattr(Plain(), "__text_signature__"))
print(type(len).__text_signature__, type(str.split).__text_signature__)

# ---------------------------------------------------------------------------
section("read-only attribute")
print(attempt(setattr, len, "__text_signature__", "(x)"))
print(attempt(delattr, len, "__text_signature__"))
print(attempt(setattr, Plain, "__text_signature__", "(x)"))
print(attempt(delattr, Plain, "__text_signature__"))
print(attempt(setattr, list, "__text_signature__", "(x)"))
print(len.__text_signature__)
