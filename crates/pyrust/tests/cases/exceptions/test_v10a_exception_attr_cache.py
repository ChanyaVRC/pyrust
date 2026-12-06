"""Inline-cached exception attribute reads and writes (#3915).

Every access below runs in a loop so the bytecode site warms its attribute
cache, then the receiver, the class, or the stored value changes under it.
Native exception fields (`args`, `__traceback__`, `errno`, `name`, ...) are
data descriptors in CPython: they win over a same-named `__dict__` key, keep
their setter contracts, and yield to a class attribute that shadows them.
"""


def report(label, operation):
    try:
        value = operation()
    except Exception as error:
        print(label, type(error).__name__, str(error))
    else:
        print(label, "ok", value)


# --- e.args: a warm read site sees every reassignment, coerced to a tuple.
def read_args(errors):
    return [e.args for e in errors]


error = ValueError(1)
seen = []
for idx in range(6):
    seen.append(error.args)
    if idx == 2:
        error.args = [idx, "list"]
    elif idx == 4:
        error.args = "ab"
print("args-loop", seen)
exact = (7, 8)
error.args = exact
print("args-exact-identity", error.args is exact, read_args([error])[0] is exact)
print("args-many", read_args([ValueError(n) for n in range(4)]))
print("args-empty", read_args([KeyError(), Exception()]))

# A same-named `__dict__` key stays visible through the mapping but never
# shadows the native field, before or after the site is warm.
shadowed = ValueError("native")
for idx in range(3):
    shadowed.__dict__["args"] = "dict-%d" % idx
    print("args-dict-key", shadowed.args, shadowed.__dict__["args"])
shadowed.__dict__ = {"args": "replaced"}
print("args-replaced-dict", shadowed.args, vars(shadowed))

# Two and three exception classes at one site (polymorphic, then generic).
mixed = [ValueError("v"), KeyError("k"), ValueError("w"), KeyError("j")]
print("args-poly", read_args(mixed * 2))
mixed3 = [ValueError(1), KeyError(2), OSError(3), TypeError(4), StopIteration(5)]
print("args-mega", read_args(mixed3 * 3))

# `__class__` reassignment between exception classes keeps reads correct.
class First(Exception):
    pass


class Second(Exception):
    pass


switch = First("payload")
for idx in range(4):
    print("args-retype", type(switch).__name__, switch.args)
    switch.__class__ = Second if idx % 2 == 0 else First


# --- A subclass `args` property shadows the native field.
class PropArgs(Exception):
    @property
    def args(self):
        return ("property", super().args)


prop = PropArgs(1, 2)
print("args-property", [prop.args for _ in range(3)])
report("args-property-set", lambda: setattr(prop, "args", (3,)))


class PlainArgs(Exception):
    args = "class-attr"


plain = PlainArgs(1)
print("args-class-attr", [plain.args for _ in range(3)])
plain.args = "instance"
print("args-class-attr-instance", plain.args, vars(plain))


# --- Mid-loop class mutation: add, then remove, a shadowing property.
class Mutable(Exception):
    pass


mutable = Mutable("m")
for idx in range(9):
    if idx == 3:
        Mutable.args = property(lambda self: ("patched",))
    elif idx == 6:
        del Mutable.args
    print("args-mutation", idx, mutable.args)


# Mutating an ancestor invalidates a warm site on a subclass too.
class Base(Exception):
    pass


class Leaf(Base):
    pass


leaf = Leaf("leaf")
for idx in range(6):
    if idx == 2:
        Base.args = property(lambda self: "base-property")
    elif idx == 4:
        del Base.args
    print("args-ancestor", idx, leaf.args)


# --- A custom __getattribute__ sees every read.
class Watched(Exception):
    def __getattribute__(self, name):
        if name == "args":
            return ("watched",)
        return super().__getattribute__(name)


print("args-getattribute", [Watched(1).args for _ in range(3)])

# --- del e.args / del e.__traceback__ keep their error text.
victim = ValueError(1)
for idx in range(2):
    report("del-args", lambda: delattr(victim, "args"))
    report("del-traceback", lambda: delattr(victim, "__traceback__"))
    report("del-cause-ok", lambda: delattr(victim, "__cause__"))
print("args-after-del", victim.args)


# --- __traceback__: deferred placeholders are materialised on first read.
def catch_tracebacks(n):
    out = []
    for idx in range(n):
        try:
            raise ValueError(idx)
        except ValueError as caught:
            first = caught.__traceback__
            second = caught.__traceback__
            out.append(
                (type(first).__name__, first is second, first.tb_lineno - catch_lineno)
            )
    return out


catch_lineno = catch_tracebacks.__code__.co_firstlineno
print("traceback-loop", catch_tracebacks(4))

fresh = ValueError("fresh")
print("traceback-fresh", [fresh.__traceback__ for _ in range(3)])
try:
    raise fresh
except ValueError:
    pass
print("traceback-after-raise", type(fresh.__traceback__).__name__)
for idx in range(3):
    fresh.__traceback__ = None
    print("traceback-cleared", fresh.__traceback__)
report("traceback-bad-type", lambda: setattr(fresh, "__traceback__", 5))
print("traceback-still", fresh.__traceback__)
fresh.__dict__["__traceback__"] = "dict"
print("traceback-dict-key", fresh.__traceback__, fresh.__dict__["__traceback__"])

# --- __cause__ / __context__ / __suppress_context__ unset defaults.
plain_cause = ValueError("c")
print(
    "context-unset",
    [
        (plain_cause.__cause__, plain_cause.__context__, plain_cause.__suppress_context__)
        for _ in range(3)
    ],
)


def chained(n):
    out = []
    for idx in range(n):
        try:
            try:
                raise KeyError(idx)
            except KeyError as inner:
                raise ValueError(idx) from inner
        except ValueError as outer:
            out.append(
                (
                    type(outer.__cause__).__name__,
                    type(outer.__context__).__name__,
                    outer.__suppress_context__,
                )
            )
    return out


print("context-chained", chained(3))
report("cause-bad-type", lambda: setattr(plain_cause, "__cause__", 1))
report("suppress-bad-type", lambda: setattr(plain_cause, "__suppress_context__", 1))
plain_cause.__cause__ = KeyError("k")
print("cause-set", repr(plain_cause.__cause__), plain_cause.__suppress_context__)


# --- OSError / SyntaxError / NameError / ImportError / AttributeError fields.
def os_fields(errors):
    return [(e.errno, e.strerror, e.filename, e.filename2) for e in errors]


print(
    "oserror-fields",
    os_fields(
        [
            OSError(2, "missing", "a.txt"),
            OSError("plain"),
            FileNotFoundError(2, "nf", "b", None, "c"),
        ]
        * 2
    ),
)
oserr = OSError(13, "denied")
for idx in range(3):
    oserr.errno = idx
    oserr.filename = "f%d" % idx
    print("oserror-writes", oserr.errno, oserr.filename, oserr.args)
del oserr.filename
print("oserror-deleted", oserr.filename)
blocking = BlockingIOError(11, "blocked")
for idx in range(2):
    report("characters-absent", lambda: blocking.characters_written)
blocking.characters_written = 3
print("characters-set", [blocking.characters_written for _ in range(2)])


class CustomErrno(OSError):
    errno = "class-errno"


print("oserror-class-shadow", [CustomErrno(5, "x").errno for _ in range(2)])

syntax = SyntaxError("bad", ("f.py", 3, 4, "x = (", 3, 5))
print(
    "syntax-fields",
    [(syntax.msg, syntax.lineno, syntax.offset, syntax.end_offset) for _ in range(2)],
)
syntax.lineno = 9
print("syntax-lineno", syntax.lineno)


def names(errors):
    return [e.name for e in errors]


print(
    "name-fields",
    names([NameError("n", name="x"), NameError("m"), ImportError("i", name="mod")] * 2),
)
attr_error = AttributeError("a", name="attr", obj=None)
print("attributeerror-fields", [(attr_error.name, attr_error.obj) for _ in range(2)])
print("stopiteration-value", [StopIteration(n).value for n in range(3)])
print("systemexit-code", [SystemExit(n).code for n in range(3)])
group = ExceptionGroup("eg", [ValueError(1)])
print("group-fields", [(group.message, len(group.exceptions)) for _ in range(2)])
report("group-readonly", lambda: setattr(group, "message", "other"))


# --- Writes: plain attributes on exception instances use the write cache.
class Coded(Exception):
    def __init__(self, message, code):
        super().__init__(message)
        self.code = code
        self.extra = code * 2


made = [Coded("m%d" % n, n) for n in range(5)]
print("coded", [(e.args, e.code, e.extra, sorted(vars(e))) for e in made])
for idx in range(3):
    made[0].code = idx
print("coded-rewrite", made[0].code, vars(made[0]))

builtin_error = ValueError("v")
for idx in range(3):
    builtin_error.note = idx
print("builtin-plain-write", builtin_error.note, vars(builtin_error))

# Native fields written through a warm site keep their setter contracts.
target = ValueError(0)
for value in ((1,), [2, 3], "ab", (4,)):
    target.args = value
    print("args-write", target.args, type(target.args).__name__)
report("args-write-bad", lambda: setattr(target, "args", 5))


class SetattrHook(Exception):
    def __setattr__(self, name, value):
        print("setattr-hook", name, value)
        super().__setattr__(name, value)


hooked = SetattrHook()
for idx in range(3):
    hooked.code = idx
    hooked.args = (idx,)
print("setattr-hook-final", hooked.code, hooked.args)


class DescriptorCode(Exception):
    @property
    def code(self):
        return self.__dict__.get("_code", "unset")

    @code.setter
    def code(self, value):
        self.__dict__["_code"] = ("via-setter", value)


described = DescriptorCode()
for idx in range(3):
    described.code = idx
    print("descriptor-write", described.code)


class SlottedError(Exception):
    __slots__ = ("code",)


slotted = SlottedError("s")
for idx in range(3):
    slotted.code = idx
    print("slotted-write", slotted.code, slotted.args)

# Changing the class under a warm write site.
class Rewritable(Exception):
    pass


rewritable = Rewritable()
for idx in range(6):
    if idx == 3:
        Rewritable.code = property(
            lambda self: "prop", lambda self, value: print("prop-set", value)
        )
    rewritable.code = idx
    print("write-mutation", idx, rewritable.code)


# --- Aliased exception descriptor, wrong receiver, and __getattr__ interaction.
class AliasedArgs(Exception):
    alias = BaseException.args


aliased = AliasedArgs("a", "b")
print("aliased-args", [aliased.alias for _ in range(4)])


class NonExceptionWithDescriptor:
    bad = BaseException.args


non_exc = NonExceptionWithDescriptor()
for idx in range(3):
    report("non-exc-desc", lambda: non_exc.bad)


class FallbackOS(BlockingIOError):
    def __getattr__(self, name):
        return ("fallback", name)


fb = FallbackOS(11, "blocked")
print("fallback-unset-cw", [fb.characters_written for _ in range(3)])
print("fallback-args-cause", [(fb.args, fb.__cause__) for _ in range(3)])
fb.characters_written = 42
print("fallback-set-cw", [fb.characters_written for _ in range(3)])
