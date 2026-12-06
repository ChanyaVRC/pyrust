# Issue #3897 (U25): eval() / exec() accept any mapping as `locals`, matching
# CPython 3.12.3. Module-level name loads, stores, and deletes of the executed
# code go through the mapping's own __getitem__ / __setitem__ / __delitem__
# (LOAD_NAME / STORE_NAME / DELETE_NAME), while `globals` must stay a dict or
# a dict subclass. Covers:
#   - the issue reproducer and KeyError -> globals -> builtins -> NameError
#     fallback, with every non-KeyError exception propagating unchanged;
#   - dict subclasses with __missing__ / __getitem__ / __setitem__ /
#     __delitem__ overrides, as locals and as globals with locals omitted;
#   - the exact protocol call order for assignments, augmented assignment,
#     del, def, class, import, from-import, import *, global, for, with,
#     try/except cleanup, comprehensions, walrus, annotations, docstrings;
#   - locals() / vars() / f_locals identity, dir(), nested exec/eval;
#   - functions, lambdas, class bodies and generator expressions created by
#     the executed code, which resolve through globals, not the mapping;
#   - MappingProxyType, ChainMap, UserDict, OrderedDict, defaultdict, Counter,
#     collections.abc Mapping / MutableMapping implementations;
#   - compile() code objects in exec / eval / single mode;
#   - every TypeError message for invalid globals / locals and keywords.

import sys
from collections import ChainMap, Counter, OrderedDict, UserDict, defaultdict
from collections.abc import Mapping, MutableMapping
from types import MappingProxyType


def show(label, fn):
    try:
        print(label, "->", repr(fn()))
    except Exception as exc:
        context = exc.__context__
        print(
            label,
            "EXC",
            type(exc).__name__,
            exc,
            "| context:",
            None if context is None else type(context).__name__,
        )


def user_items(mapping):
    return sorted(
        (k, v) for k, v in dict(mapping).items() if not k.startswith("__")
    )


class Logged(MutableMapping):
    """A plain MutableMapping that records every protocol call."""

    def __init__(self, *args, **kwargs):
        self.data = dict(*args, **kwargs)
        self.log = []

    def __getitem__(self, key):
        self.log.append(("get", key))
        return self.data[key]

    def __setitem__(self, key, value):
        self.log.append(("set", key))
        self.data[key] = value

    def __delitem__(self, key):
        self.log.append(("del", key))
        del self.data[key]

    def __iter__(self):
        return iter(self.data)

    def __len__(self):
        return len(self.data)


class LoggedDict(dict):
    """A dict subclass whose overrides record every protocol call."""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.log = []

    def __getitem__(self, key):
        self.log.append(("get", key))
        return super().__getitem__(key)

    def __setitem__(self, key, value):
        self.log.append(("set", key))
        super().__setitem__(key, value)

    def __delitem__(self, key):
        self.log.append(("del", key))
        super().__delitem__(key)


print("--- issue reproducer ---")


class Upper:
    def __getitem__(self, key):
        return key.upper() * 3


show("eval a + b", lambda: eval("a + b", {}, Upper()))
show("eval len", lambda: eval("len", {}, Upper()))
show("eval in function scope", lambda: (lambda: eval("x", None, Upper()))())


print("--- KeyError fallback and propagation ---")


class Missing:
    def __getitem__(self, key):
        raise KeyError(key)


class MissingSub(KeyError):
    pass


class MissingSubclass:
    def __getitem__(self, key):
        raise MissingSub(key)


class Raises:
    def __init__(self, exc_type):
        self.exc_type = exc_type

    def __getitem__(self, key):
        raise self.exc_type("lookup of " + key)


show("KeyError -> globals", lambda: eval("a", {"a": 1}, Missing()))
show("KeyError -> builtins", lambda: eval("len('abc')", {}, Missing()))
show("KeyError -> NameError", lambda: eval("undefined_name", {}, Missing()))
show("KeyError subclass", lambda: eval("abs(-2)", {}, MissingSubclass()))
for exc_type in (RuntimeError, ValueError, LookupError, IndexError, TypeError):
    show("propagates " + exc_type.__name__, lambda: eval("len", {}, Raises(exc_type)))
show("list as locals", lambda: eval("x", {}, [1, 2]))
show("str as locals", lambda: eval("x", {}, "abc"))
show("tuple as locals exec", lambda: exec("y = 1", {}, (1,)))
try:
    eval("undefined_name", {}, Missing())
except NameError as exc:
    print("NameError.name ->", exc.name)
try:
    eval("bad", {}, Raises(RuntimeError))
except RuntimeError as exc:
    import traceback

    print("traceback frames ->", [f.name for f in traceback.extract_tb(exc.__traceback__)])
# A swallowed KeyError leaves no traceback frames behind.
try:
    eval("len", {}, Missing())
    raise ValueError("fresh")
except ValueError as exc:
    import traceback

    print("fresh traceback ->", [f.name for f in traceback.extract_tb(exc.__traceback__)])


print("--- dict subclasses ---")


class WithMissing(dict):
    def __missing__(self, key):
        return "missing:" + key


class WithGetitem(dict):
    def __getitem__(self, key):
        return "getitem:" + key


show("__missing__ eval", lambda: eval("abc", {}, WithMissing()))
show("__missing__ shadows builtins", lambda: eval("len", {}, WithMissing()))
show("__missing__ present key", lambda: eval("x", {}, WithMissing(x=1)))
ns = WithMissing(x=1)
show("__missing__ exec", lambda: (exec("y = x + 1\nz = q", {}, ns), sorted(ns.items()))[1])
show("__getitem__ override", lambda: eval("abc", {}, WithGetitem(abc=5)))
logged = LoggedDict()
show(
    "dict subclass protocol",
    lambda: (exec("x = 1\nx += 1\ndel x\ny = 2", {}, logged), logged.log, dict(logged))[1:],
)
show("plain dict subclass", lambda: (lambda d: (exec("a = 1\nb = a + 1", {}, d), dict(d))[1])(type("Plain", (dict,), {})()))
show("globals subclass, locals omitted", lambda: eval("abc", WithMissing()))
show("globals subclass, locals given", lambda: eval("abc", WithMissing(), {}))
logged = LoggedDict()
show(
    "exec into globals subclass",
    lambda: (exec("x = 1\ny = x", logged), logged.log, user_items(logged))[1:],
)


print("--- protocol call order ---")
m = Logged()
exec("x = 1; y = x + 2; del x", {}, m)
print("simple ->", m.log, user_items(m))

source = '''
"module docstring"
def f():
    return 42
class C:
    attr = 1
import math
from os import path as os_path
global gg
gg = 5
r = [i * 2 for i in range(3)]
s = {k: v for k, v in zip("ab", (1, 2))}
t = list(i for i in range(2))
ann: int = 3
noann: str
for q in range(2):
    pass
with open(__file__) as fh:
    pass
try:
    1 / 0
except ZeroDivisionError as e:
    pass
w = (z := 10)
a, b = 7, 8
first, *rest = (1, 2, 3)
x = 1
x += 5
lc = locals() is __m__
'''
m = Logged()
m.data["__m__"] = m
m.data["__file__"] = __file__
g = {}
exec(source, g, m)
print("statements ->", m.log)
print("mapping keys ->", sorted(m.data))
print("globals keys ->", sorted(k for k in g if k != "__builtins__"))
print("annotations ->", m.data["__annotations__"])
print("docstring ->", m.data["__doc__"])
print("f() ->", m.data["f"](), "C.attr ->", m.data["C"].attr, "lc ->", m.data["lc"])

m = Logged()
exec("try:\n    1 / 0\nexcept ZeroDivisionError as e:\n    del e\n", {}, m)
print("handler deletes its name ->", m.log, user_items(m))
m = Logged()
exec("from string import *", {}, m)
print("import * ->", len(m.log), sorted(m.data)[:3])
m = Logged(a=1)
show("eval walrus", lambda: (eval("(w := a + 1)", {}, m), m.log, user_items(m)))


print("--- scopes created by the executed code ---")
show("function reads mapping name", lambda: exec("a = 1\ndef f(): return a\nr = f()", {}, UserDict()))
show("lambda reads mapping name", lambda: exec("a = 1\nr = (lambda: a)()", {}, UserDict()))
show("genexpr reads mapping name", lambda: exec("a = 1\nr = list(a for _ in range(1))", {}, UserDict()))
m = UserDict()
show("listcomp reads mapping name", lambda: (exec("a = 1\nr = [a for _ in range(2)]", {}, m), m["r"])[1])
show("class body reads mapping name", lambda: exec("a = 1\nclass C:\n    b = a\n", {}, UserDict()))
m = UserDict()
show(
    "class body reads globals",
    lambda: (exec("k = 10\nclass C:\n    def f(self, d=k): return d\nr = C().f()", {"k": 99}, m), m["r"])[1],
)
m = UserDict()
show("function reads globals", lambda: (exec("def f(): return gv\nr = f()", {"gv": 3}, m), m["r"])[1])
show(
    "global declaration",
    lambda: (
        lambda gl, mp: (
            exec("global gg\ngg = 1\nhh = gg + 1\nr = gg", gl, mp),
            sorted(k for k in gl if k != "__builtins__"),
            user_items(mp),
        )[1:]
    )({}, UserDict(gg=100)),
)
show(
    "global read skips mapping",
    lambda: (lambda mp: (exec("global a\nr = a", {"a": 5}, mp), mp["r"])[1])(UserDict(a=1)),
)
show(
    "global del",
    lambda: (
        lambda gl, mp: (exec("global a\ndel a", gl, mp), "a" in gl, user_items(mp))[1:]
    )({"a": 5}, UserDict(a=1)),
)
show(
    "augmented global-only name",
    lambda: (
        lambda gl, mp: (exec("a += 1", gl, mp), gl["a"], user_items(mp))[1:]
    )({"a": 5}, UserDict()),
)
show("nonlocal at module level", lambda: exec("nonlocal x", {}, UserDict()))


print("--- locals(), vars(), frames, dir() ---")
m = UserDict(a=1)
m["me"] = m
show(
    "identity",
    lambda: (
        exec(
            "import sys\nr = (locals() is me, vars() is me, sys._getframe().f_locals is me)",
            {},
            m,
        ),
        m["r"],
    )[1],
)
show("eval locals()", lambda: eval("locals()", {}, m) is m)
show("eval globals() type", lambda: type(eval("globals()", {}, m)).__name__)
m = UserDict(a=1)
show("dir()", lambda: (exec("b = 2\nr = dir()", {}, m), m["r"])[1])


class NoKeys:
    def __getitem__(self, key):
        raise KeyError(key)


show("dir() without keys()", lambda: eval("dir()", {}, NoKeys()))
show("dir() dict locals", lambda: (lambda d: (exec("a = 1\nr = dir()", {"g": 1}, d), d["r"])[1])({}))
m = UserDict()
show("nested exec", lambda: (exec("exec('z = 1')\nr = eval('z')", {}, m), user_items(m))[1])
m = UserDict()
show("nested eval walrus", lambda: (exec("eval('(v := 3)')", {}, m), user_items(m))[1])
module_level_name = 5
show("globals omitted", lambda: eval("module_level_name + a", None, UserDict(a=1)))


print("--- stores and deletes ---")


class SetFails(dict):
    def __setitem__(self, key, value):
        raise ValueError("no set " + key)


class DelFails(dict):
    def __delitem__(self, key):
        raise ValueError("no del " + key)


class DelKeyError(dict):
    def __delitem__(self, key):
        raise KeyError(key)


class GetOnly:
    def __getitem__(self, key):
        raise KeyError(key)


show("__setitem__ error", lambda: exec("x = 1", {}, SetFails()))
show("__delitem__ error -> NameError", lambda: exec("x = 1\ndel x", {}, DelFails()))
show("__delitem__ KeyError -> NameError", lambda: exec("x = 1\ndel x", {}, DelKeyError()))
show("del missing name", lambda: exec("del zz", {}, UserDict()))
show("del global-only name", lambda: exec("del zz", {"zz": 1}, UserDict()))
show("get-only store", lambda: exec("x = 1", {}, GetOnly()))
show("get-only del", lambda: exec("del x", {}, GetOnly()))
try:
    exec("del x", {}, DelFails(x=1))
except NameError as exc:
    print("NameError.name ->", exc.name, "| suppress:", exc.__suppress_context__)


print("--- annotations ---")
show(
    "read-only mapping fails before the body",
    lambda: exec("print('body ran')\nx: int", {}, MappingProxyType({})),
)
m = Logged(__annotations__={"old": str})
show("existing __annotations__", lambda: (exec("x: int = 1", {}, m), m.log, m.data["__annotations__"])[1:])
show("dict locals", lambda: (lambda d: (exec("x: int = 1\ny: str", {}, d), d)[1])({}))
show("dict globals only", lambda: (lambda d: (exec("x: int = 1", d), d["__annotations__"])[1])({}))
code = compile("x: int = 1", "<ann>", "exec")
show("compiled, dict locals", lambda: (lambda d: (exec(code, {}, d), d)[1])({}))
m = Logged()
exec("if 0:\n    x: int\n", {}, m)
print("annotations in dead branch ->", m.log)
m = Logged()
exec("def f():\n    x: int = 1\nclass C:\n    y: int\n", {}, m)
print("nested annotations only ->", m.log)


print("--- standard mappings ---")
show("MappingProxyType eval", lambda: eval("a * 2", {}, MappingProxyType({"a": 21})))
show("MappingProxyType store", lambda: exec("x = 1", {}, MappingProxyType({})))
show("MappingProxyType del", lambda: exec("del a", {}, MappingProxyType({"a": 1})))
chain = ChainMap({}, {"a": 1})
show("ChainMap", lambda: (exec("b = a + 1\ndel b\nc = 3", {}, chain), chain.maps)[1])
show("ChainMap del parent key", lambda: exec("del a", {}, ChainMap({}, {"a": 1})))
user = UserDict(a=1)
show("UserDict", lambda: (exec("b = a + 1", {}, user), dict(user))[1])
show("UserDict missing", lambda: eval("len", {}, UserDict()))


class UserMissing(UserDict):
    def __missing__(self, key):
        return "user-missing:" + key


show("UserDict __missing__", lambda: eval("abc", {}, UserMissing()))
ordered = OrderedDict(a=1)
show("OrderedDict", lambda: (exec("b = a + 1", {}, ordered), list(ordered.items()))[1])
show("defaultdict locals", lambda: eval("abc", {}, defaultdict(int)))
show("defaultdict exec", lambda: (lambda d: (exec("x = y + 1", {}, d), sorted(d.items()))[1])(defaultdict(int)))
show("Counter locals", lambda: eval("abc + 1", {}, Counter()))
show("OrderedDict globals", lambda: (lambda d: (exec("x = 1", d), d["x"])[1])(OrderedDict()))


class ReadOnly(Mapping):
    def __init__(self, data):
        self.data = data

    def __getitem__(self, key):
        return self.data[key]

    def __iter__(self):
        return iter(self.data)

    def __len__(self):
        return len(self.data)


show("Mapping eval", lambda: eval("a", {}, ReadOnly({"a": 7})))
show("Mapping store", lambda: exec("x = 1", {}, ReadOnly({})))
show("Mapping del", lambda: exec("del a", {}, ReadOnly({"a": 1})))


print("--- compile() code objects ---")
for mode, src in (
    ("exec", "x = 1\ny = x + 2\ndel x\nz: int = 3"),
    ("single", "q = 5"),
    ("eval", "(w := a + 1)"),
):
    compiled = compile(src, "<compiled>", mode)
    m = LoggedDict(a=1)
    run = eval if mode == "eval" else exec
    show("code " + mode, lambda: (run(compiled, {}, m), m.log, user_items(m)))
    m = LoggedDict(a=1)
    show("code " + mode + " again", lambda: (exec(compiled, {}, m), m.log))
replaced = compile("x = 1\ny = x + 1", "<compiled>", "exec").replace(co_name="replaced")
m = UserDict()
show("code.replace()", lambda: (exec(replaced, {}, m), user_items(m))[1])


print("--- argument validation ---")
show("eval globals list", lambda: eval("1", [], {}))
show("eval globals mappingproxy", lambda: eval("1", MappingProxyType({})))
show("eval globals int", lambda: eval("1", 5))
show("eval locals int", lambda: eval("1", {}, 42))
show("eval locals object", lambda: eval("1", {}, object()))
show("eval locals set", lambda: eval("1", {}, {1}))
show("eval locals checked first", lambda: eval("1", 5, 42))
show("exec globals list", lambda: exec("1", []))
show("exec globals mappingproxy", lambda: exec("1", MappingProxyType({})))
show("exec locals int", lambda: exec("1", {}, 42))
show("exec locals object", lambda: exec("1", {}, object()))
show("exec globals checked first", lambda: exec("1", 5, 42))
show("exec None locals int", lambda: exec("1", None, 42))
show("eval code locals int", lambda: eval(compile("1", "<s>", "eval"), {}, 42))
show("exec code locals int", lambda: exec(compile("1", "<s>", "exec"), {}, 42))
show("eval None None", lambda: eval("1", None, None))
show("eval globals, locals None", lambda: eval("a", {"a": 3}, None))
show("exec globals, locals None", lambda: (lambda d: (exec("b = 4", d, None), d["b"])[1])({}))
show("eval keyword globals", lambda: eval("1", globals={}))
show("eval keyword locals", lambda: eval("1", {}, locals={}))
show("exec keyword globals", lambda: exec("1", globals={}))
show("exec keyword locals", lambda: exec("1", {}, locals={}))
print("done")
