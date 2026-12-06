"""CPython 3.12.3 differential parity for builtin & builtin-type docstrings (#3887)."""

import builtins
import inspect
import pydoc
import types


def show_doc(label, obj):
    doc = obj.__doc__
    assert doc is None or isinstance(doc, str), (label, type(doc))
    print(f"{label}: {doc!r}")


# ── 1. Issue #3887 reproducer & pydoc.render_doc ─────────────────────────────
print("== reproducer ==")
assert isinstance(len.__doc__, str) and "Return the number of items" in len.__doc__
assert isinstance(abs.__doc__, str) and abs.__doc__
assert isinstance(str.split.__doc__, str) and str.split.__doc__

rd_len = pydoc.plain(pydoc.render_doc(len))
rd_split = pydoc.plain(pydoc.render_doc(str.split))
assert "Return the number of items" in rd_len, rd_len
assert "Return a list of the substrings" in rd_split, rd_split
print("pydoc.render_doc(len):")
print(rd_len)
print("pydoc.render_doc(str.split) head:")
for line in rd_split.splitlines()[:8]:
    print(" ", line)

# ── 2. builtins module & all builtin functions / site builtins ───────────────
print("== builtins module & functions ==")
show_doc("builtins", builtins)
BUILTIN_FUNCTIONS = (
    "__build_class__",
    "__import__",
    "abs",
    "aiter",
    "all",
    "anext",
    "any",
    "ascii",
    "bin",
    "breakpoint",
    "callable",
    "chr",
    "compile",
    "delattr",
    "dir",
    "divmod",
    "eval",
    "exec",
    "format",
    "getattr",
    "globals",
    "hasattr",
    "hash",
    "hex",
    "id",
    "input",
    "isinstance",
    "issubclass",
    "iter",
    "len",
    "locals",
    "max",
    "min",
    "next",
    "oct",
    "open",
    "ord",
    "pow",
    "print",
    "repr",
    "round",
    "setattr",
    "sorted",
    "sum",
    "vars",
)
for name in BUILTIN_FUNCTIONS:
    fn = getattr(builtins, name)
    assert isinstance(fn.__doc__, str) and fn.__doc__, name
    show_doc(f"builtins.{name}", fn)

for name in ("copyright", "credits", "license", "help", "exit", "quit"):
    show_doc(f"builtins.{name}", getattr(builtins, name))

# ── 3. All builtin types & exceptions ────────────────────────────────────────
print("== builtin types & exceptions ==")
BUILTIN_TYPES = (
    bool,
    bytearray,
    bytes,
    classmethod,
    complex,
    dict,
    enumerate,
    filter,
    float,
    frozenset,
    int,
    list,
    map,
    memoryview,
    object,
    property,
    range,
    reversed,
    set,
    slice,
    staticmethod,
    str,
    super,
    tuple,
    type,
    zip,
)
for cls in BUILTIN_TYPES:
    assert isinstance(cls.__doc__, str) and cls.__doc__, cls.__name__
    show_doc(f"type:{cls.__name__}", cls)

# Check every exception class exposed in builtins (including ExceptionGroup).
for name in sorted(dir(builtins)):
    obj = getattr(builtins, name)
    if isinstance(obj, type) and issubclass(obj, BaseException):
        show_doc(f"exc:{name}", obj)

# ── 4. Methods, descriptors, classmethods, staticmethods on builtin types ────
print("== builtin type attributes ==")
TYPE_ATTRS = (
    (
        str,
        (
            "capitalize", "casefold", "center", "count", "encode", "endswith",
            "expandtabs", "find", "format", "format_map", "index", "isalnum",
            "isalpha", "isascii", "isdecimal", "isdigit", "isidentifier",
            "islower", "isnumeric", "isprintable", "isspace", "istitle",
            "isupper", "join", "ljust", "lower", "lstrip", "maketrans",
            "partition", "removeprefix", "removesuffix", "replace", "rfind",
            "rindex", "rjust", "rpartition", "rsplit", "rstrip", "split",
            "splitlines", "startswith", "strip", "swapcase", "title",
            "translate", "upper", "zfill",
            "__add__", "__contains__", "__eq__", "__format__", "__getitem__",
            "__hash__", "__iter__", "__len__", "__mod__", "__mul__", "__new__",
            "__repr__", "__rmul__", "__str__",
        ),
    ),
    (
        list,
        (
            "append", "clear", "copy", "count", "extend", "index", "insert",
            "pop", "remove", "reverse", "sort",
            "__add__", "__class_getitem__", "__contains__", "__delitem__",
            "__eq__", "__getitem__", "__iadd__", "__imul__", "__init__",
            "__iter__", "__len__", "__mul__", "__new__", "__repr__",
            "__reversed__", "__rmul__", "__setitem__",
        ),
    ),
    (
        dict,
        (
            "clear", "copy", "fromkeys", "get", "items", "keys", "pop",
            "popitem", "setdefault", "update", "values",
            "__class_getitem__", "__contains__", "__delitem__", "__eq__",
            "__getitem__", "__init__", "__ior__", "__iter__", "__len__",
            "__new__", "__or__", "__repr__", "__reversed__", "__ror__",
            "__setitem__",
        ),
    ),
    (
        int,
        (
            "as_integer_ratio", "bit_count", "bit_length", "conjugate",
            "denominator", "from_bytes", "imag", "is_integer", "numerator",
            "real", "to_bytes",
            "__abs__", "__add__", "__and__", "__bool__", "__ceil__",
            "__divmod__", "__eq__", "__float__", "__floor__", "__floordiv__",
            "__format__", "__hash__", "__index__", "__int__", "__invert__",
            "__lshift__", "__mod__", "__mul__", "__neg__", "__new__", "__or__",
            "__pos__", "__pow__", "__radd__", "__repr__", "__round__",
            "__rshift__", "__str__", "__sub__", "__truediv__", "__trunc__",
            "__xor__",
        ),
    ),
    (
        bool,
        (
            "conjugate", "denominator", "imag", "numerator", "real",
            "__and__", "__new__", "__or__", "__rand__", "__ror__", "__rxor__",
            "__xor__",
        ),
    ),
    (
        float,
        (
            "as_integer_ratio", "conjugate", "fromhex", "hex", "imag",
            "is_integer", "real",
            "__abs__", "__add__", "__bool__", "__ceil__", "__divmod__",
            "__eq__", "__float__", "__floor__", "__floordiv__", "__format__",
            "__hash__", "__int__", "__mod__", "__mul__", "__neg__", "__new__",
            "__pos__", "__pow__", "__repr__", "__round__", "__str__",
            "__sub__", "__truediv__", "__trunc__",
        ),
    ),
    (
        complex,
        (
            "conjugate", "imag", "real",
            "__abs__", "__add__", "__bool__", "__eq__", "__format__",
            "__hash__", "__mul__", "__neg__", "__new__", "__pos__", "__pow__",
            "__repr__", "__sub__", "__truediv__",
        ),
    ),
    (
        bytes,
        (
            "capitalize", "center", "count", "decode", "endswith", "expandtabs",
            "find", "fromhex", "hex", "index", "isalnum", "isalpha", "isascii",
            "isdigit", "islower", "isspace", "istitle", "isupper", "join",
            "ljust", "lower", "lstrip", "maketrans", "partition",
            "removeprefix", "removesuffix", "replace", "rfind", "rindex",
            "rjust", "rpartition", "rsplit", "rstrip", "split", "splitlines",
            "startswith", "strip", "swapcase", "title", "translate", "upper",
            "zfill",
            "__add__", "__contains__", "__eq__", "__getitem__", "__hash__",
            "__iter__", "__len__", "__mod__", "__mul__", "__new__", "__repr__",
        ),
    ),
    (
        bytearray,
        (
            "append", "capitalize", "center", "clear", "copy", "count",
            "decode", "endswith", "expandtabs", "extend", "find", "fromhex",
            "hex", "index", "insert", "isalnum", "isalpha", "isascii",
            "isdigit", "islower", "isspace", "istitle", "isupper", "join",
            "ljust", "lower", "lstrip", "maketrans", "partition", "pop",
            "remove", "removeprefix", "removesuffix", "replace", "reverse",
            "rfind", "rindex", "rjust", "rpartition", "rsplit", "rstrip",
            "split", "splitlines", "startswith", "strip", "swapcase", "title",
            "translate", "upper", "zfill",
            "__add__", "__contains__", "__delitem__", "__eq__", "__getitem__",
            "__iadd__", "__imul__", "__init__", "__iter__", "__len__",
            "__mul__", "__new__", "__repr__", "__setitem__",
        ),
    ),
    (
        memoryview,
        (
            "cast", "hex", "release", "tobytes", "tolist", "toreadonly",
            "__enter__", "__eq__", "__exit__", "__getitem__", "__hash__",
            "__iter__", "__len__", "__new__", "__repr__", "__setitem__",
        ),
    ),
    (
        set,
        (
            "add", "clear", "copy", "difference", "difference_update",
            "discard", "intersection", "intersection_update", "isdisjoint",
            "issubset", "issuperset", "pop", "remove", "symmetric_difference",
            "symmetric_difference_update", "union", "update",
            "__and__", "__class_getitem__", "__contains__", "__eq__",
            "__iand__", "__init__", "__ior__", "__isub__", "__iter__",
            "__ixor__", "__len__", "__new__", "__or__", "__repr__", "__sub__",
            "__xor__",
        ),
    ),
    (
        frozenset,
        (
            "copy", "difference", "intersection", "isdisjoint", "issubset",
            "issuperset", "symmetric_difference", "union",
            "__and__", "__class_getitem__", "__contains__", "__eq__",
            "__hash__", "__iter__", "__len__", "__new__", "__or__", "__repr__",
            "__sub__", "__xor__",
        ),
    ),
    (
        tuple,
        (
            "count", "index",
            "__add__", "__class_getitem__", "__contains__", "__eq__",
            "__getitem__", "__hash__", "__iter__", "__len__", "__mul__",
            "__new__", "__repr__", "__rmul__",
        ),
    ),
    (
        range,
        (
            "count", "index", "start", "step", "stop",
            "__bool__", "__contains__", "__eq__", "__getitem__", "__hash__",
            "__iter__", "__len__", "__new__", "__reduce__", "__repr__",
            "__reversed__",
        ),
    ),
    (
        slice,
        (
            "indices", "start", "step", "stop",
            "__eq__", "__new__", "__reduce__", "__repr__",
        ),
    ),
    (
        object,
        (
            "__delattr__", "__dir__", "__eq__", "__format__", "__ge__",
            "__getattribute__", "__getstate__", "__gt__", "__hash__",
            "__init__", "__init_subclass__", "__le__", "__lt__", "__ne__",
            "__new__", "__reduce__", "__reduce_ex__", "__repr__",
            "__setattr__", "__sizeof__", "__str__", "__subclasshook__",
        ),
    ),
    (
        type,
        (
            "mro",
            "__call__", "__delattr__", "__dir__", "__getattribute__",
            "__init__", "__instancecheck__", "__new__", "__prepare__",
            "__repr__", "__setattr__", "__subclasscheck__", "__subclasses__",
        ),
    ),
    (
        property,
        (
            "deleter", "fdel", "fget", "fset", "getter", "setter",
            "__delete__", "__get__", "__init__", "__new__", "__set__",
        ),
    ),
    (
        classmethod,
        ("__func__", "__get__", "__init__", "__new__", "__repr__", "__wrapped__"),
    ),
    (
        staticmethod,
        ("__call__", "__func__", "__get__", "__init__", "__new__", "__repr__", "__wrapped__"),
    ),
    (
        super,
        (
            "__self__", "__self_class__", "__thisclass__",
            "__get__", "__getattribute__", "__init__", "__new__", "__repr__",
        ),
    ),
    (enumerate, ("__class_getitem__", "__iter__", "__new__", "__next__", "__reduce__")),
    (filter, ("__iter__", "__new__", "__next__", "__reduce__")),
    (map, ("__iter__", "__new__", "__next__", "__reduce__")),
    (reversed, ("__iter__", "__length_hint__", "__new__", "__next__", "__reduce__", "__setstate__")),
    (zip, ("__iter__", "__new__", "__next__", "__reduce__", "__setstate__")),
    (BaseException, ("add_note", "args", "with_traceback", "__init__", "__new__", "__reduce__", "__repr__", "__str__")),
    (BaseExceptionGroup, ("derive", "split", "subgroup", "__class_getitem__", "__new__", "__str__")),
    (OSError, ("__init__", "__new__", "__reduce__", "__str__")),
    (type({}.keys()), ("isdisjoint", "mapping", "__and__", "__contains__", "__eq__", "__iter__", "__len__", "__or__", "__reversed__", "__sub__", "__xor__")),
    (type({}.values()), ("mapping", "__iter__", "__len__", "__reversed__")),
    (type({}.items()), ("isdisjoint", "mapping", "__and__", "__contains__", "__eq__", "__iter__", "__len__", "__or__", "__reversed__", "__sub__", "__xor__")),
)
for cls, attr_names in TYPE_ATTRS:
    for attr_name in attr_names:
        val = getattr(cls, attr_name)
        show_doc(f"{cls.__name__}.{attr_name}", val)

# ── 5. Bound methods, method-wrappers, class/static methods, __call__, super ─
print("== bound methods & wrappers ==")


class MyList(list):
    pass


class MyInt(int):
    pass


class MyDict(dict):
    def get(self, key, default=None):
        """Custom MyDict.get docstring."""
        return super().get(key, default)


def make_shadowing_int():
    class int(str):
        pass

    return int


BOUND_SAMPLES = [
    ("'a'.split", "a".split),
    ("'a'.upper", "a".upper),
    ("'a'.__len__", "a".__len__),
    ("[].append", [].append),
    ("[].sort", [].sort),
    ("{}.get", {}.get),
    ("{}.pop", {}.pop),
    ("{}.keys().isdisjoint", {}.keys().isdisjoint),
    ("(5).bit_length", (5).bit_length),
    ("(5).conjugate", (5).conjugate),
    ("(5).__add__", (5).__add__),
    ("True.__add__", True.__add__),
    ("(1.5).is_integer", (1.5).is_integer),
    ("(1.5).conjugate", (1.5).conjugate),
    ("b'ab'.decode", b"ab".decode),
    ("bytearray().append", bytearray().append),
    ("set().add", set().add),
    ("frozenset().union", frozenset().union),
    ("().index", ().index),
    ("dict.fromkeys", dict.fromkeys),
    ("dict.__dict__['fromkeys']", dict.__dict__["fromkeys"]),
    ("int.from_bytes", int.from_bytes),
    ("int.__dict__['from_bytes']", int.__dict__["from_bytes"]),
    ("bytes.fromhex", bytes.fromhex),
    ("bytearray.fromhex", bytearray.fromhex),
    ("float.fromhex", float.fromhex),
    ("str.maketrans", str.maketrans),
    ("bytes.maketrans", bytes.maketrans),
    ("bytearray.maketrans", bytearray.maketrans),
    ("object.__new__", object.__new__),
    ("int.__new__", int.__new__),
    ("object.__init_subclass__", object.__init_subclass__),
    ("int.__init_subclass__", int.__init_subclass__),
    ("len.__call__", len.__call__),
    ("[].append.__call__", [].append.__call__),
    ("int.__call__", int.__call__),
    ("(lambda: 1).__call__", (lambda: 1).__call__),
    ("len.__call__.__call__", len.__call__.__call__),
    ("str.split.__call__", str.split.__call__),
    ("int.__add__.__call__", int.__add__.__call__),
    ("MyList.append", MyList.append),
    ("MyList().append", MyList().append),
    ("MyInt(3).bit_length", MyInt(3).bit_length),
    ("MyDict().pop", MyDict().pop),
    ("MyDict().get", MyDict().get),
    ("shadowing_int('a').split", make_shadowing_int()("a").split),
    ("super(MyList, MyList()).append", super(MyList, MyList()).append),
    ("BaseExceptionGroup.__class_getitem__", BaseExceptionGroup.__class_getitem__),
    ("enumerate.__class_getitem__", enumerate.__class_getitem__),
    ("types.AsyncGeneratorType.__class_getitem__", types.AsyncGeneratorType.__class_getitem__),
]
for label, obj in BOUND_SAMPLES:
    show_doc(label, obj)

# ── 6. C-level `types` classes & methods ─────────────────────────────────────
print("== types module C classes ==")
for tname in (
    "ModuleType",
    "FunctionType",
    "MethodType",
    "CodeType",
    "FrameType",
    "TracebackType",
    "GeneratorType",
    "CoroutineType",
    "AsyncGeneratorType",
    "CellType",
    "GenericAlias",
    "UnionType",
    "MappingProxyType",
    "SimpleNamespace",
    "NoneType",
):
    cls = getattr(types, tname)
    show_doc(f"types.{tname}", cls)

for label, obj in [
    ("types.GenericAlias.__getitem__", types.GenericAlias.__getitem__),
    ("types.UnionType.__or__", types.UnionType.__or__),
    ("types.MappingProxyType.get", types.MappingProxyType.get),
    ("types.SimpleNamespace.__repr__", types.SimpleNamespace.__repr__),
    ("types.CodeType.replace", types.CodeType.replace),
]:
    show_doc(label, obj)

# ── 7. User docstrings preserved & inspect.getdoc ────────────────────────────
print("== user docstrings & inspect.getdoc ==")


def user_fn():
    """User function doc."""


class UserCls:
    """User class doc."""


print("user_fn:", repr(user_fn.__doc__))
print("UserCls:", repr(UserCls.__doc__))
user_fn.__doc__ = "updated fn doc"
UserCls.__doc__ = "updated cls doc"
print("updated:", repr(user_fn.__doc__), repr(UserCls.__doc__))
print("inspect.getdoc(len):", repr(inspect.getdoc(len)))
print("inspect.getdoc(abs):", repr(inspect.getdoc(abs)))
print("inspect.getdoc(str.split) head:", repr(inspect.getdoc(str.split).splitlines()[0]))
print("done")
