# Drives capi_fixture_lim312 and prints every result. The E2E test runs this
# under PyRust and under CPython 3.12 and requires identical output.
import sys, _imp

sys.path.insert(0, sys.argv[1])
import capi_fixture_lim312 as m

live = getattr(_imp, "_capi_live_proxies", lambda: 0)


def show(label, f, *a, **k):
    try:
        r = f(*a, **k)
    except BaseException as e:
        print(label, "raises", type(e).__name__, e)
    else:
        print(label, ascii(r))


print("module", m.__name__, m.__doc__, m.ANSWER)
print("docs", m.noargs.__name__, m.noargs.__doc__, m.echo.__doc__)
show("noargs", m.noargs)
show("noargs(1)", m.noargs, 1)
show("echo", m.echo, "x")
show("echo(2)", m.echo, 1, 2)
print("echo none", m.echo(None) is None, m.echo((1, "a", b"b")))
lst, dct = [1], {2: 3}
print("echo identity", m.echo(lst) is lst)
show("identity same", m.identity, lst, lst)
show("identity distinct", m.identity, [1], [1])
show("add", m.add, 2, 3)
show("add big", m.add, 2**31 - 1, 1)
show("add 1", m.add, 1)
show("add str", m.add, 1, "x")
show("add float", m.add, 1, 2.5)
show("add kw", m.add, 1, 2, a=3)
show("kw", m.kw, 1, 2)
show("kw a", m.kw, 1, a=2)
show("kw none", m.kw)
show("float_scale", m.float_scale, 1.5, 2)
show("float_scale bool", m.float_scale, 3, True)
show("float_scale str", m.float_scale, "a", 1)
show("float_scale 1", m.float_scale, 1)
show("float_scale kw", m.float_scale, 1, 2, x=3)
show("greet", m.greet, "World")
show("greet utf8", m.greet, "h\u00e9llo \u65e5\u672c")
show("greet int", m.greet, 3)
show("utf8", m.utf8, "h\u00e9llo \u65e5\u672c")
show("utf8 int", m.utf8, 1)
import types
sub = m.make_submodule(types.SimpleNamespace(name="capi_fixture_lim312.sub"))
print("submodule", sub.__name__, sub.sub_answer, sub.ping())
show("rev_bytes", m.rev_bytes, b"abc")
show("rev_bytes empty", m.rev_bytes, b"")
show("rev_bytes long", m.rev_bytes, bytes(range(100)))
show("rev_bytes str", m.rev_bytes, "s")
show("make_pair", m.make_pair, 1, "a")
pair = m.make_pair(lst, dct)
print("make_pair identity", pair[0] is lst, pair[1] is dct)
s = m.singletons()
print("singletons", s, s[0] is None, s[1] is True, s[2] is False, s[3] is NotImplemented)
show("raise_value_error", m.raise_value_error, "boom")
show("raise_value_error int", m.raise_value_error, 5)
try:
    m.raise_value_error("caught")
except ValueError as e:
    print("caught", type(e).__name__, e.args)
show("catch_type_error float", m.catch_type_error, 1.5)
show("catch_type_error int", m.catch_type_error, 3)
show("fetch_restore", m.fetch_restore)
show("fetch_unnormalized", m.fetch_unnormalized)
show("set_item_non_tuple", m.set_item_non_tuple, [1])
for v in (True, 1, 1.5, "s", b"b", (1,), m, None, [1], {}):
    print("kind", repr(v)[:12], m.kind(v))
show("bigs", m.bigs)
show("as_long_overflow", m.as_long_overflow, 2**63)
show("as_long_overflow -1", m.as_long_overflow, -1)
show("as_long_overflow True", m.as_long_overflow, True)
print("version", m.version()[:4])
show("module_info", m.module_info)

# ---- Phase 1B: list, dict, object protocol, iteration -----------------------
import warnings


class Obj:
    def __init__(self):
        self.x = 1

    def __repr__(self):
        return "Obj()"

    def __len__(self):
        return 3

    def __hash__(self):
        return 7

    def __eq__(self, other):
        return isinstance(other, Obj)


class Bad:
    def __bool__(self):
        raise RuntimeError("no bool")

    def __len__(self):
        raise RuntimeError("no len")

    def __hash__(self):
        raise RuntimeError("no hash")

    def __repr__(self):
        raise RuntimeError("no repr")


def tag(v):
    return type(v).__name__ if isinstance(v, Bad) else ascii(v)[:12]


show("list_ops", m.list_ops, 1000)
show("dict_ops", m.dict_ops, 2000)
for v in (None, 0, 1.5, "s", "", [], [0], {}, (1, 2), Obj(), b"xy", Bad()):
    show("str_repr " + tag(v), m.obj_str_repr, v)
    show("truth " + tag(v), m.obj_truth, v)
    show("size " + tag(v), m.obj_size, v)
for v in (0, 1, -1, 42, -2, 2**40, 1.5, -0.0, (1, 2, 3), True, Obj(), [], {}, Bad()):
    show("hash " + tag(v), m.obj_hash, v)
for a, b in ((1, 2), (2, 2), ("a", "b"), ([1], [1]), (1, "x"), (Obj(), Obj()), (1.5, 1)):
    for op in range(6):
        show("cmp %s %s %d" % (tag(a), tag(b), op), m.obj_compare, a, b, op)

o = Obj()
show("getattr", m.obj_getattr, o, "x")
show("getattr missing", m.obj_getattr, o, "nope")
show("getattr nonstr", m.obj_getattr, o, 5)
show("setattr", m.obj_setattr, o, "y", [1])
print("setattr result", o.y)
show("setattr_string", m.obj_setattr_string, o, "z", "zz")
print("setattr_string result", o.z)
show("delattr", m.obj_delattr, o, "y")
show("delattr again", m.obj_delattr, o, "y")
print("delattr result", hasattr(o, "y"), sorted(vars(o)))
show("setattr nonstr", m.obj_setattr, o, 5, 1)
show("getattr module", m.obj_getattr, m, "ANSWER")

lst, dct = [10, 20, 30], {"k": "v"}
show("getitem list", m.obj_getitem, lst, 1)
show("getitem list oob", m.obj_getitem, lst, 9)
show("getitem dict", m.obj_getitem, dct, "k")
show("getitem dict miss", m.obj_getitem, dct, "q")
show("getitem str", m.obj_getitem, "abc", 1)
show("getitem int", m.obj_getitem, 5, 0)
show("setitem list", m.obj_setitem, lst, 0, "z")
show("setitem dict", m.obj_setitem, dct, "n", 1)
show("setitem unhashable", m.obj_setitem, dct, [], 1)
show("setitem tuple", m.obj_setitem, (1,), 0, 1)
show("delitem list", m.obj_delitem, lst, 0)
show("delitem dict", m.obj_delitem, dct, "k")
show("delitem dict miss", m.obj_delitem, dct, "k")
print("items after", lst, dct)

show("isinstance", m.obj_isinstance, 1, int)
show("isinstance bool", m.obj_isinstance, True, int)
show("isinstance tuple", m.obj_isinstance, "s", (int, str))
show("isinstance no", m.obj_isinstance, 1.5, (int, str))
show("isinstance bad", m.obj_isinstance, 1, 1)
show("issubclass", m.obj_issubclass, bool, int)
show("issubclass no", m.obj_issubclass, int, bool)
show("issubclass bad", m.obj_issubclass, 1, int)


def failing_gen():
    yield 1
    raise KeyError("gen")


show("iterate list", m.obj_iterate, [1, 2])
show("iterate str", m.obj_iterate, "ab")
show("iterate dict", m.obj_iterate, {1: 2, 3: 4})
show("iterate range", m.obj_iterate, range(3))
show("iterate gen", m.obj_iterate, (i * i for i in range(4)))
show("iterate iter", m.obj_iterate, iter([5, 6]))
show("iterate int", m.obj_iterate, 5)
show("iterate failing", m.obj_iterate, failing_gen())


def kwfn(a, b, k=0):
    return (a, b, k)


show("call", m.obj_call, kwfn, (1, 2), {"k": 3})
show("call nokw", m.obj_call, kwfn, (1, 2), None)
show("call bad kw", m.obj_call, kwfn, (1, 2), {"zz": 3})
show("call nonstr kw", m.obj_call, kwfn, (1, 2), {1: 3})
show("call builtin", m.obj_call, max, (3, 9, 4), None)
show("call class", m.obj_call, Obj, (), None)
show("call_object", m.obj_call_object, kwfn, (1, 2))
show("call_object none", m.obj_call_object, lambda: 7, None)
show("call_object list", m.obj_call_object, kwfn, [1, 2])
show("call_noargs", m.obj_call_noargs, lambda: "z")
show("call_noargs int", m.obj_call_noargs, 5)
show("call_noargs raises", m.obj_call_noargs, lambda: 1 / 0)

# Deep C -> Python -> C re-entrancy: 64 levels, returning and raising.


def cb(n):
    return m.recurse(cb, n)


def cb_raise(n):
    if n == 0:
        raise ValueError("depth 0 reached")
    return m.recurse(cb_raise, n)


def cb_c_error(n):
    # A non-callable at depth 32 makes PyObject_Call itself fail.
    return m.recurse(cb_c_error if n > 32 else 5, n)


show("recurse 64", m.recurse, cb, 64)
show("recurse 64 raises", m.recurse, cb_raise, 64)
show("recurse 64 C error", m.recurse, cb_c_error, 64)
show("recurse after", m.recurse, cb, 5)
try:
    m.recurse(cb_raise, 64)
except ValueError as e:
    print("caught at depth 0", type(e).__name__, e.args)

# New exception classes, causes and tracebacks.
E1 = m.new_exc("pkg.mod.CustomError", "custom doc", None, None)
print("new_exc", E1.__name__, E1.__module__, E1.__qualname__, E1.__doc__, [c.__name__ for c in E1.__mro__])
E2 = m.new_exc("pkg.Sub", None, ValueError, {"extra": 5})
print("new_exc sub", E2.__module__, E2.__doc__, E2.extra, issubclass(E2, ValueError), E2.__mro__[1].__name__)
E3 = m.new_exc("pkg.Both", "d", (KeyError, ZeroDivisionError), {"__module__": "forced"})
print("new_exc tuple", E3.__module__, [c.__name__ for c in E3.__mro__])
show("new_exc nodot", m.new_exc, "NoDot", None, None, None)
try:
    raise E1("boom")
except E1 as e:
    print("raised", type(e).__name__, e.args, isinstance(e, Exception))

e, c = ValueError("v"), KeyError("c")
r = m.exc_cause(e, c)
print("exc_cause", r[0] is c, r[1], e.__cause__ is c)
r = m.exc_cause(e, None)
print("exc_cause none", r, e.__cause__)

try:
    raise KeyError("t")
except KeyError as ke:
    tb = ke.__traceback__
e2 = ValueError("x")
rc, got = m.exc_traceback(e2, tb)
print("exc_traceback", rc, got is tb, e2.__traceback__ is tb)
rc, got = m.exc_traceback(e2, None)
print("exc_traceback none", rc, got, e2.__traceback__)
show("exc_traceback bad", m.exc_traceback, e2, 5)

show("exc_vars", m.exc_vars)
show("raise_not_implemented", m.raise_not_implemented, "ni")

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    m.warn(None, "default category", 1)
    m.warn(UserWarning, "user", 1)
    m.warn(DeprecationWarning, "dep", 2)
    print("warn", [(x.category.__name__, str(x.message)) for x in w])
with warnings.catch_warnings():
    warnings.simplefilter("error")
    show("warn error", m.warn, UserWarning, "now an error", 1)

hits = []
old_hook = sys.unraisablehook
sys.unraisablehook = lambda a: hits.append((a.exc_type.__name__, str(a.exc_value), a.object, a.err_msg))
print("unraisable", m.unraisable("ctx"), hits)
sys.unraisablehook = old_hook
seen = []
old_hook = sys.excepthook
sys.excepthook = lambda t, v, tb: seen.append((t.__name__, str(v)))
print("print_ex", m.print_ex(0), seen)
print("print_ex last", m.print_ex(1), seen[-1], sys.last_type.__name__, str(sys.last_value))
sys.excepthook = old_hook

# ---- Milestone 1 audit (#4363) ------------------------------------------------
import builtins

print("type attrs", m.DictType is dict, m.IntType is int)
show("static_types", m.static_types, 1.5, builtins)
show("static_types int", m.static_types, 7, builtins)
show("late_module", m.late_module)
show("late_module again", m.late_module)
print("late attrs", m.LATE, m.VIA_DICT)
show("filled_bytes", m.filled_bytes, b"hello")
show("filled_bytes empty", m.filled_bytes, b"")
show("filled_bytes nul", m.filled_bytes, b"a\0b\xff")
show("filled_bytes str", m.filled_bytes, "s")
print("filled_bytes use", m.filled_bytes(b"xyz") + b"!", len(m.filled_bytes(b"x" * 300)))
# Borrowed items of a long-lived container whose slots Python keeps replacing
# must not pile up: 200 replacements may not leave 200 proxies behind.
cache_before = live()
cache_d = {"k": [0]}
m.cache_set(cache_d)
for i in range(200):
    cache_d["k"] = [i, "x"]
    m.cache_peek("k")
print("dict cache", m.cache_peek("k"), live() - cache_before < 20)
cache_l = [[0], [1]]
m.cache_set(cache_l)
for i in range(200):
    cache_l[1] = [i]
    m.cache_peek(1)
print("list cache", m.cache_peek(1), live() - cache_before < 20)
show("cache_peek bad index", m.cache_peek, 9)
m.cache_clear()
show("cache_peek cleared", m.cache_peek, 0)
# Instances of builtin subclasses (enum, namedtuple, user subclasses) and of
# exceptions, plus the `__index__` / `__float__` protocols.
import enum, re, collections


class Hue(enum.IntEnum):
    RED = 1


class Boom(Exception):
    pass


class Idx:
    def __index__(self):
        return 42


class Flt:
    def __float__(self):
        return 3.5


class MyInt(int):
    pass


class MyStr(str):
    pass


class MyBytes(bytes):
    pass


class MyList(list):
    pass


class MyDict(dict):
    pass


Pt = collections.namedtuple("Pt", "x y")
samples = (Hue.RED, re.IGNORECASE, MyInt(5), MyStr("sé"), Pt(1, 2), MyList([1, 2]),
           MyDict(a=1), MyBytes(b"bb"), ValueError("v"), KeyError("k"), Boom("e"), Obj(), Idx(),
           Flt(), 1.5, True, None)
for v in samples:
    name = type(v).__name__
    print("kinds", name, m.kinds_of(v))
    show("as_long_of " + name, m.as_long_of, v)
    show("as_double_of " + name, m.as_double_of, v)
    print("sizes", name, m.sizes_of(v))
print("type_is", m.type_is(ValueError("x"), ValueError), m.type_is(Boom("x"), Boom),
      m.type_is(MyInt(1), MyInt), m.type_is(Hue.RED, Hue), m.type_is(5, int),
      m.type_is(Obj(), Obj), m.type_is(Obj(), object))
show("utf8 MyStr", m.utf8, MyStr("h\u00e9llo"))
show("greet MyStr", m.greet, MyStr("W"))
show("rev_bytes MyBytes", m.rev_bytes, MyBytes(b"abc"))
show("list_ops MyInt", m.list_ops, MyInt(7))
show("obj_getitem MyList", m.obj_getitem, MyList([4, 5]), 1)
err = ValueError("again")
try:
    m.reraise(err)
except ValueError as caught_err:
    print("reraise", caught_err is err, caught_err.args)
show("reraise class", m.reraise, KeyError("k"))


class SubInt(int):
    pass


class MyErr(Exception):
    pass


class SubStr(str):
    pass


import enum


class Color(enum.IntEnum):
    RED = 1


for cls in (int, bool, float, str, bytes, tuple, list, dict, type, object, ValueError, KeyError,
            BaseException, Exception, UnicodeDecodeError, SubInt, MyErr, SubStr, Color, Obj):
    print("type_bits", cls.__name__, m.type_bits(cls), m.exc_class_check(cls))
for v in (5, "s", ValueError("x"), None, Obj()):
    print("exc_class_check", repr(v)[:12], m.exc_class_check(v))


def fresh_tb(arg):
    try:
        raise KeyError(arg)
    except KeyError as ke:
        return ke.__traceback__


before = live()
for i in range(1000):
    m.add(100000 + i, 70000)
    m.greet("h\u00e9llo" + str(i))
    m.rev_bytes(b"abcdef" * (i % 50))
    m.make_pair(i + 1000000, "x" * (i % 40))
    m.echo(float(i) + 0.5)
    m.float_scale(i + 0.25, 3)
    m.bigs()
    m.singletons()
    m.kw(i, i + 1, a=i)
    for f, a in ((m.raise_value_error, "m"), (m.as_long_overflow, 2**70), (m.add, 1)):
        try:
            f(a)
        except (ValueError, OverflowError, TypeError):
            pass
    try:
        m.fetch_restore()
    except KeyError:
        pass
    m.fetch_unnormalized()
    m.set_item_non_tuple([i])
    # Phase 1B: containers, protocol calls, re-entrancy and exceptions. Every
    # object is fresh and every int is outside the small-int cache, so a leaked
    # reference keeps a proxy alive and shows up in `live()`.
    base = 10**7 + 10 * i
    m.list_ops(base)
    m.dict_ops(base)
    m.obj_str_repr([base, "x" * (i % 7)])
    m.obj_hash((base, 1.5 + i))
    m.obj_compare(base, base + 1, 0)
    m.obj_getitem([base, base + 1], 0)
    m.obj_iterate(range(base, base + i % 20))
    m.obj_call(kwfn, (base, 2), {"k": [i]})
    obj = Obj()
    m.obj_setattr(obj, "y", [base])
    m.obj_delattr(obj, "y")
    m.recurse(cb, 16)
    m.exc_cause(ValueError(base), KeyError(base))
    m.exc_traceback(ValueError(base), fresh_tb(base))
    m.exc_vars()
    m.static_types(1.5, builtins)
    m.late_module()
    m.filled_bytes(b"abc" * (i % 9))
    m.type_bits(MyErr)
    m.kinds_of(ValueError(base))
    m.as_long_of(re.IGNORECASE)
    m.sizes_of(Pt(1, 2))
    m.new_exc("pkg.Loop" + str(i), "doc", None, {"n": base})
    for bad in (lambda: m.recurse(cb_raise, 16), lambda: m.obj_getitem({base: 1}, "gone"),
                lambda: m.obj_call_noargs(base), lambda: m.obj_hash([base])):
        try:
            bad()
        except (ValueError, KeyError, TypeError):
            pass
print("leaks", live() - before)
