# CPython 3.12 parity (#3740):
#   N6 - OSError.__new__ vs OSError.__init__ argument parsing when a subclass
#        overrides __init__ (oserror_use_init).
#   L3 - AttributeError(..., name=, obj=) keyword arguments, plus the sibling
#        NameError / ImportError keyword paths and super().__init__ routing.
#
# Only errnos whose class mapping and strerror are identical on Windows and
# POSIX are used, and the Windows-only `winerror` argument is always None.
import copy
import pickle


def show(label, e):
    print(label, type(e).__name__, e.args, e.errno, e.strerror, e.filename, e.filename2)


def attempt(label, make):
    try:
        show(label, make())
    except BaseException as exc:
        print(label, "EXC", type(exc).__name__, exc)


# ---------------------------------------------------------------- plain OSError
for count in range(0, 8):
    values = tuple(["a", "b", "c", "d", "e", "f", "g"][:count])
    if count == 4:
        values = ("a", "b", "c", None)
    if count == 5:
        values = ("a", "b", "c", None, "e")
    attempt("plain%d" % count, lambda: OSError(*values))

attempt("errno-dispatch", lambda: OSError(2, "msg"))
attempt("errno-dispatch3", lambda: OSError(2, "msg", "fn"))
attempt("errno-dispatch4", lambda: OSError(2, "msg", "fn", None))
attempt("errno-dispatch5", lambda: OSError(2, "msg", "fn", None, "fn2"))
attempt("errno-eperm", lambda: OSError(1, "msg"))
attempt("errno-eexist", lambda: IOError(17, "msg"))
attempt("errno-single-arg", lambda: OSError(2))
attempt("six-args", lambda: OSError(2, "msg", "fn", None, "fn2", 6))
attempt("seven-args", lambda: OSError(2, "msg", "fn", None, "fn2", 6, 7))
attempt("none-filename", lambda: OSError(2, "m", None))
attempt("none-filename-fn2", lambda: OSError(2, "m", None, None, "f2"))
attempt("fn-none-fn2", lambda: OSError(2, "m", "f", None, None))
attempt("fnf-none-filename", lambda: FileNotFoundError(2, "m", None))
attempt("bool-errno", lambda: OSError(True, "m"))
attempt("str-errno", lambda: OSError("2", "m"))
attempt("float-errno", lambda: OSError(2.0, "m"))
attempt("fnf-subclass-arg", lambda: FileNotFoundError(13, "m"))
attempt("keyword", lambda: OSError(2, "m", foo=1))
attempt("keyword-only", lambda: OSError(errno=1))
attempt("subclass-keyword", lambda: FileNotFoundError(2, "m", foo=1))


# --------------------------------------- subclass without __init__ override
class MyOS(OSError):
    pass


attempt("MyOS-errno", lambda: MyOS(2, "msg"))
attempt("MyOS-3", lambda: MyOS(2, "msg", "f"))
attempt("MyOS-5", lambda: MyOS(2, "msg", "f", None, "f2"))
attempt("MyOS-1", lambda: MyOS("x"))
attempt("MyOS-0", lambda: MyOS())
attempt("MyOS-6", lambda: MyOS(1, 2, 3, 4, 5, 6))
attempt("MyOS-keyword", lambda: MyOS(2, "m", foo=1))


class MyPerm(PermissionError):
    pass


attempt("MyPerm", lambda: MyPerm(2, "m", "f"))
attempt("MyPerm-1", lambda: MyPerm("m"))


# --------------------------------- subclass overriding __init__ (N6 repro)
class Sub(OSError):
    def __init__(self, a, b, c):
        self.vals = (a, b, c)


attempt("Sub", lambda: Sub("x", "y", "z"))
print(repr(Sub("x", "y", "z")), repr(str(Sub("x", "y", "z"))))


class Sub2(OSError):
    def __init__(self, a, b):
        self.vals = (a, b)


attempt("Sub2", lambda: Sub2(2, "b"))
print(repr(Sub2(2, "b")), repr(str(Sub2(2, "b"))))


class SubVar(OSError):
    def __init__(self, *a):
        self.vals = a


attempt("SubVar-5", lambda: SubVar(1, 2, 3, 4, 5))
attempt("SubVar-1", lambda: SubVar("m"))
attempt("SubVar-0", lambda: SubVar())


class SubSuper(OSError):
    def __init__(self, *a):
        super().__init__(2, "msg")


attempt("SubSuper", lambda: SubSuper(9, 9, 9))


class SubSuperOne(OSError):
    def __init__(self, *a):
        super().__init__("only_one")


attempt("SubSuperOne", lambda: SubSuperOne(9, 9, 9))


class SubForward(OSError):
    def __init__(self, *a, **k):
        super().__init__(*a, **k)


attempt("SubForward-3", lambda: SubForward(3, "m", "f"))
attempt("SubForward-5", lambda: SubForward(3, "m", "f", None, "g"))
attempt("SubForward-2", lambda: SubForward(2, "m"))
attempt("SubForward-1", lambda: SubForward("only"))
attempt("SubForward-0", lambda: SubForward())
attempt("SubForward-6", lambda: SubForward(1, 2, 3, 4, 5, 6))
attempt("SubForward-keyword", lambda: SubForward(2, "m", foo=1))


class SubExtra(OSError):
    def __init__(self, *a):
        super().__init__(*a)
        self.extra = 1


extra = SubExtra(2, "m", "f")
show("SubExtra", extra)
print(extra.__reduce__())
print(vars(copy.copy(extra)), vars(copy.deepcopy(extra)))
show("SubExtra-pickle", pickle.loads(pickle.dumps(extra)))


class SubFnf(FileNotFoundError):
    def __init__(self, x, y):
        super().__init__(x, y, "fn")


attempt("SubFnf", lambda: SubFnf(7, "m"))


class SubChain(Sub2):
    pass


attempt("SubChain", lambda: SubChain(2, "b"))

HInit = type("HInit", (OSError,), {"__init__": lambda self, *a: None})
attempt("HInit", lambda: HInit(2, "m"))
h = HInit(2, "m")
OSError.__init__(h, 5, "q", "ff")
show("HInit-init3", h)
OSError.__init__(h, 6)
show("HInit-init1", h)
try:
    OSError.__init__(h, 6, foo=1)
except TypeError as exc:
    print("HInit-kw", exc)

# unparsed instances can be filled in by assignment, and then format as OSError
s = Sub(1, 2, 3)
s.errno = 4
s.strerror = "boom"
print(str(s))
s.filename = "z"
print(str(s))

# ------------------------------------------------ __new__ overrides / direct
new_only = OSError.__new__(OSError, 2, "msg")
show("new-OSError", new_only)
show("new-OSError3", OSError.__new__(OSError, 2, "msg", "fn"))
show("new-OSError0", OSError.__new__(OSError))
show("new-MyOS5", OSError.__new__(MyOS, 2, "msg", "fn", None, "fn2"))
show("new-MyOS6", OSError.__new__(MyOS, 1, 2, 3, 4, 5, 6))
show("new-Sub", OSError.__new__(Sub, 2, "msg"))
sub_new = OSError.__new__(Sub, 2, "msg")
OSError.__init__(sub_new, 2, "msg")
show("new-Sub+init", sub_new)
for bad in [(), (int,), (5,), (str, 1)]:
    try:
        OSError.__new__(*bad)
    except TypeError as exc:
        print("new-bad", exc)
try:
    OSError.__new__(OSError, 2, "m", foo=1)
except TypeError as exc:
    print("new-kw", exc)

# a parsed instance ignores later __init__ calls
parsed = OSError(2, "a", "b")
parsed.__init__(5, "x")
show("reinit2", parsed)
parsed.__init__()
show("reinit0", parsed)
noop = MyOS(2, "m")
noop.__init__(3, "n")
show("reinit-MyOS", noop)


class SubNew(OSError):
    def __new__(cls, *a, **k):
        return OSError.__new__(cls, *a, **k)


attempt("SubNew-2", lambda: SubNew(2, "m"))
attempt("SubNew-1", lambda: SubNew("m"))
attempt("SubNew-keyword", lambda: SubNew(2, "m", foo=1))


class SubNewInit(OSError):
    def __new__(cls, *a, **k):
        return OSError.__new__(cls, *a, **k)

    def __init__(self, a, b, c):
        pass


attempt("SubNewInit", lambda: SubNewInit(1, 2, 3))


class SubNewSuper(OSError):
    def __new__(cls, *a):
        return super().__new__(cls, 2, "forced")


attempt("SubNewSuper", lambda: SubNewSuper("q"))


class SubNewSwap(OSError):
    def __new__(cls, a, b, *rest):
        return super().__new__(cls, b, a)


attempt("SubNewSwap", lambda: SubNewSwap("m", 2))


class SubNewOnly(OSError):
    def __new__(cls, *a):
        return super().__new__(cls, *a)


attempt("SubNewOnly", lambda: SubNewOnly(2, "m", "f"))

# ------------------------------------------------------ pickle / copy / reduce
for obj in [
    OSError(2, "m", "f"),
    OSError("x"),
    MyOS(2, "m"),
    FileNotFoundError(2, "m", "f"),
    OSError(2, "m", "f", None, "g"),
    OSError(1, 2, 3, 4, 5, 6),
    OSError(2, "m", None),
]:
    print("reduce", type(obj).__name__, obj.__reduce__())
    show("pickle", pickle.loads(pickle.dumps(obj)))
    show("copy", copy.copy(obj))
    show("deepcopy", copy.deepcopy(obj))
print("subvar-reduce", SubVar(1, 2, 3).__reduce__())

print(str(OSError(2, "m", "f")), repr(OSError(2, "m", "f")))
print(str(MyOS(2, "m", "f")), repr(MyOS(2, "m", "f")))
print(str(OSError(1, 2, 3, 4, 5, 6)))
print(str(OSError("only")))


# ====================================================================== L3
def attr(e):
    return (type(e).__name__, e.args, e.name, e.obj)


def tryit(label, make):
    try:
        print(label, "OK", make())
    except BaseException as exc:
        print(label, "EXC", type(exc).__name__, exc)


tryit("a-empty", lambda: attr(AttributeError()))
tryit("a-both", lambda: attr(AttributeError("x", name="n", obj=1)))
tryit("a-name", lambda: attr(AttributeError(name="n")))
tryit("a-obj", lambda: attr(AttributeError(obj=2)))
tryit("a-many", lambda: attr(AttributeError("a", "b", name="n", obj=3)))
tryit("a-none", lambda: attr(AttributeError("m", name=None, obj=None)))
tryit("a-positional", lambda: attr(AttributeError(1, 2, 3)))
tryit("a-splat", lambda: attr(AttributeError(**{"name": 5})))
tryit("a-bad", lambda: attr(AttributeError(foo=1)))
tryit("a-bad-with-good", lambda: attr(AttributeError("m", foo=1, name="n")))
tryit("a-bad-spaced", lambda: attr(AttributeError(**{"x y": 5})))
tryit("a-too-many", lambda: attr(AttributeError(name="n", name2=1, obj=3, zz=1)))

e = AttributeError("x", name="n", obj=1)
del e.name
tryit("a-del-name", lambda: e.name)
del e.obj
tryit("a-del-obj", lambda: e.obj)
e.name = "z"
print(e.name)
del e.name
del e.name
print(e.name)
tryit("a-reinit", lambda: (e.__init__("q", name="w"), attr(e)))
tryit("a-reinit-reset", lambda: (e.__init__("r"), attr(e)))
tryit("a-reinit-obj", lambda: (e.__init__(obj=9), attr(e)))
tryit("a-reinit-bad", lambda: (AttributeError.__init__(e, "k", bad=1), attr(e)))


class AttrSub(AttributeError):
    pass


tryit("a-sub", lambda: attr(AttrSub("m", name="n", obj=3)))
tryit("a-sub-empty", lambda: attr(AttrSub()))
tryit("a-sub-bad", lambda: attr(AttrSub("m", foo=3)))


class AttrForward(AttributeError):
    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.extra = 1


tryit("a-forward", lambda: attr(AttrForward("m", name="n", obj=3)))
tryit("a-forward-bad", lambda: attr(AttrForward("m", zzz=3)))


class AttrMsg(AttributeError):
    def __init__(self, msg):
        self.m = msg


tryit("a-msg", lambda: attr(AttrMsg("m")))
tryit("a-msg-kw", lambda: attr(AttrMsg("m", name="n")))


class AttrNoKw(AttributeError):
    def __init__(self, *a, **k):
        super().__init__(*a)


tryit("a-nokw", lambda: attr(AttrNoKw("m", name="n")))
tryit("a-nokw-bad", lambda: attr(AttrNoKw("m", bad="n")))


class AttrNew(AttributeError):
    def __new__(cls, *a, **k):
        return super().__new__(cls, *a, **k)


tryit("a-new", lambda: attr(AttrNew("m", name="n")))
tryit("a-new-bad", lambda: attr(AttrNew("m", name2="n")))

src = AttributeError("x", name="n", obj=[1])
print("a-reduce", src.__reduce__())
print("a-reduce-plain", AttributeError("x").__reduce__())
tryit("a-pickle", lambda: attr(pickle.loads(pickle.dumps(src))))
tryit("a-copy", lambda: attr(copy.copy(src)))
tryit("a-deepcopy", lambda: attr(copy.deepcopy(src)))
print(repr(src), str(src))

# interpreter-raised AttributeError still carries name/obj
try:
    (42).no_such_attr
except AttributeError as exc:
    print(attr(exc))


# ------------------------------------------------------------- NameError
def nm(e):
    return (type(e).__name__, e.args, e.name)


tryit("n-empty", lambda: nm(NameError()))
tryit("n-name", lambda: nm(NameError("x", name="n")))
tryit("n-only", lambda: nm(NameError(name="n")))
tryit("n-bad", lambda: nm(NameError(foo=1)))
tryit("n-two", lambda: nm(NameError(name="a", obj=1)))
tryit("n-two-bad", lambda: nm(NameError(name="a", foo=1)))
tryit("n-unbound", lambda: nm(UnboundLocalError("x", name="n")))
tryit("n-unbound-bad", lambda: nm(UnboundLocalError(foo=1)))


class NameForward(NameError):
    def __init__(self, *a, **k):
        super().__init__(*a, **k)


tryit("n-forward", lambda: nm(NameForward("x", name="n")))
tryit("n-forward-bad", lambda: nm(NameForward("x", zz=1)))
print("n-reduce", NameError("m", name="q").__reduce__())


# ----------------------------------------------------------- ImportError
def imp(e):
    return (type(e).__name__, e.args, e.msg, e.name, e.path, e.name_from)


tryit("i-empty", lambda: imp(ImportError()))
tryit("i-all", lambda: imp(ImportError("m", name="n", path="p")))
tryit("i-two", lambda: imp(ImportError("m", "z", name="n")))
tryit("i-three-pos", lambda: imp(ImportError("a", "b", "c")))
tryit("i-bad", lambda: imp(ImportError(foo=1)))
tryit("i-name-from", lambda: imp(ImportError(name_from="x")))
tryit("i-mnf", lambda: imp(ModuleNotFoundError("m", name="n")))
tryit("i-mnf-bad", lambda: imp(ModuleNotFoundError("m", name2="n")))
tryit("i-pos-only", lambda: imp(ImportError("m", "z")))
tryit("i-too-many", lambda: imp(ImportError(name="a", path="b", name_from="c", foo=1)))


class ImportForward(ImportError):
    def __init__(self, *a, **k):
        super().__init__(*a, **k)


tryit("i-forward", lambda: imp(ImportForward("x", name="n", path="p")))
tryit("i-forward-bad", lambda: imp(ImportForward("x", zz=1)))
src = ImportError("m", name="n", path="p")
print("i-reduce", src.__reduce__())
tryit("i-pickle", lambda: imp(pickle.loads(pickle.dumps(src))))
tryit("i-copy", lambda: imp(copy.copy(src)))
