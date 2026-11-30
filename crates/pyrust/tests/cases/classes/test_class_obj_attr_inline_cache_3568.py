# Regression for issue #3568: `C.k` / `Base.f(o, x)` on a class object are
# served by a `ClassObjAttr` inline cache.  Every case drives ONE site
# repeatedly (so the cache fills) and then mutates the class / metaclass /
# MRO shape behind it.


def warm(fn, *args, n=6):
    r = None
    for _ in range(n):
        r = fn(*args)
    return r


def read_k(c):
    return c.k


def read_m(c):
    return c.m


def call_f(c, o, x):
    return c.f(o, x)


# --- plain class attribute read ---------------------------------------------
class C:
    k = 1

    def m(self, v):
        return ("C.m", v)

    def f(self, x):
        return ("C.f", self.tag, x)

    tag = "c"


print("read k", warm(read_k, C))
C.k = 2
print("after set", read_k(C))
C.k = "str"
print("after set str", read_k(C))
C.k = [1, 2]
lst = read_k(C)
print("list identity", lst is read_k(C), lst)
lst.append(3)
print("list mutated", read_k(C))
del C.k
try:
    read_k(C)
except AttributeError as e:
    print("deleted", e)
C.k = 9
print("re-added", read_k(C))

# --- inherited attribute: base mutation invalidates -------------------------
class Base:
    k = "base"

    def f(self, x):
        return ("Base.f", self.tag, x)

    tag = "b"


class Child(Base):
    pass


print("inherit", warm(read_k, Child))
Base.k = "base2"
print("base mutated", read_k(Child))
Child.k = "own"
print("shadowed", read_k(Child))
del Child.k
print("unshadowed", read_k(Child))
del Base.k
try:
    read_k(Child)
except AttributeError as e:
    print("base deleted", e)
Base.k = "back"
print("base back", read_k(Child))

# --- site sees different classes (megamorphic) -------------------------------
class D1:
    k = "d1"


class D2:
    k = "d2"


for c in (D1, D1, D1, D2, D1, D2):
    print("poly", read_k(c))


# --- methods read through the class are plain functions ----------------------
fn = warm(read_m, C)
print("m is function", type(fn).__name__, fn(None, 5))
print("m identity", read_m(C) is C.__dict__["m"])
C.m = lambda self, v: ("new", v)
print("m replaced", read_m(C)(None, 1))
C.m = staticmethod(lambda v: ("static", v))
print("m now static", read_m(C)(2))
C.m = classmethod(lambda cls, v: ("class", cls.__name__, v))
print("m now classmethod", read_m(C)(3))
C.m = property(lambda self: "prop")
print("m now property", type(read_m(C)).__name__)


# --- Base.f(o, x) ------------------------------------------------------------
class Sub(Base):
    def __init__(self):
        self.tag = "sub"

    def f(self, x):
        return ("Sub.f", self.tag, x, call_f(Base, self, x))


s = Sub()
print("explicit base call", warm(call_f, Base, s, 1))
print("sub", s.f(2))
Base.f = lambda self, x: ("patched", x)
print("base patched", call_f(Base, s, 3))
Base.f = lambda self, x, y=10: ("patched2", x, y)
print("defaults", call_f(Base, s, 4))
del Base.f
try:
    call_f(Base, s, 5)
except AttributeError as e:
    print("f deleted", e)


# arity mismatches keep CPython's TypeError text
class Arity:
    def f(self, a, b):
        return (a, b)


def call_arity(c, o, x, y):
    return c.f(o, x, y)


a = Arity()
print("arity ok", warm(call_arity, Arity, a, 1, 2))


def call_f2(c, o):
    return c.f(o)


def call_f0(c):
    return c.f()


try:
    call_f2(Arity, a)
except TypeError as e:
    print("arity", e)
try:
    call_f0(Arity)
except TypeError as e:
    print("arity0", e)


# the first argument is NOT type checked (plain function)
class Free:
    def f(self, x):
        return (type(self).__name__, x)


print("free", warm(call_f, Free, 123, 4))
print("free str", call_f(Free, "s", 5))


# exceptions raised inside, traceback depth
class Boom:
    def f(self, x):
        raise ValueError("boom", x)


def call_boom(c, o, x):
    return c.f(o, x)


for i in range(3):
    try:
        call_boom(Boom, None, i)
    except ValueError as e:
        print("boom", e.args, e.__traceback__.tb_next.tb_frame.f_code.co_name)


# recursion via explicit base call
class Rec:
    def depth(self, n):
        return 0 if n == 0 else 1 + Rec.depth(self, n - 1)


print("recursion", Rec().depth(50), Rec.depth(Rec(), 50))


# method called with keyword arguments / defaults
class KW:
    def f(self, x, y=2):
        return (x, y)


def call_kw(c, o):
    return c.f(o, 1, y=7), c.f(o, 1)


print("kw", warm(call_kw, KW, KW()))

# *args functions
class VA:
    def f(self, *a):
        return a


def call_va(c, o, x):
    return c.f(o, x)


print("varargs", warm(call_va, VA, 1, 2))

# --- metaclasses --------------------------------------------------------------
class MetaGA(type):
    def __getattr__(cls, name):
        return "meta-getattr:" + name


class WithGA(metaclass=MetaGA):
    k = "own"


print("meta __getattr__ own", warm(read_k, WithGA))
del WithGA.k
print("meta __getattr__ fallback", read_k(WithGA))


class MetaData(type):
    @property
    def k(cls):
        return "meta-property"


class WithMD(metaclass=MetaData):
    k = "own"


print("meta data descriptor", warm(read_k, WithMD))


class MetaNonData(type):
    k = "meta-plain"


class WithMND(metaclass=MetaNonData):
    k = "own"


print("meta non-data shadowed by class", warm(read_k, WithMND))
del WithMND.k
print("meta non-data fallback", read_k(WithMND))


class MetaPlain(type):
    pass


class WithMP(metaclass=MetaPlain):
    k = "mp"

    def f(self, x):
        return ("MP.f", x)


print("plain custom metaclass", warm(read_k, WithMP))
MetaPlain.k = "late"
print("metaclass patched late", read_k(WithMP))
print("plain custom metaclass call", warm(call_f, WithMP, None, 1))

# class __getattr__/__getattribute__ on the class itself affect instances only
class SelfGA:
    k = "k"

    def __getattr__(self, name):
        return "inst-getattr"

    def __getattribute__(self, name):
        return "inst-getattribute"


print("class dunder", warm(read_k, SelfGA), SelfGA().k)

# --- descriptors read on the class --------------------------------------------
class Desc:
    @classmethod
    def cm(cls):
        return ("cm", cls.__name__)

    @staticmethod
    def sm(x):
        return ("sm", x)

    @property
    def p(self):
        return "p"

    class Inner:
        pass

    def __init_subclass__(cls, **kw):
        pass


def read_cm(c):
    return c.cm


def read_sm(c):
    return c.sm


def read_p(c):
    return c.p


def read_inner(c):
    return c.Inner


print("classmethod", warm(read_cm, Desc)(), read_cm(Desc)())
print("staticmethod", warm(read_sm, Desc)(1), read_sm(Desc) is Desc.__dict__["sm"].__func__)
print("property", type(warm(read_p, Desc)).__name__)
print("inner class", warm(read_inner, Desc).__name__, read_inner(Desc) is Desc.Inner)


class UserDesc:
    def __get__(self, obj, owner):
        return ("get", obj, owner.__name__)


class WithUD:
    d = UserDesc()


def read_d(c):
    return c.d


print("user descriptor", warm(read_d, WithUD))


class UserSetOnly:
    def __set__(self, obj, v):
        pass


class WithUSO:
    d = UserSetOnly()


print("set-only descriptor", type(warm(read_d, WithUSO)).__name__)


class Slotted:
    __slots__ = ("a",)


def read_a(c):
    return c.a


print("slot member", type(warm(read_a, Slotted)).__name__)

# --- virtual `type` attributes ---------------------------------------------------
def read_name(c):
    return c.__name__


def read_doc(c):
    return c.__doc__


def read_module(c):
    return c.__module__


def read_dict_keys(c):
    return sorted(k for k in c.__dict__ if not k.startswith("__"))


class Doc:
    "doc"
    z = 1


print("name", warm(read_name, Doc), read_name(C))
print("doc", warm(read_doc, Doc))
print("module", warm(read_module, Doc))
print("dict", warm(read_dict_keys, Doc))
Doc.__doc__ = "changed"
print("doc changed", read_doc(Doc))
Doc.__module__ = "m"
print("module changed", read_module(Doc))

# --- explicit __init__ call ----------------------------------------------------
class P:
    def __init__(self, v):
        self.v = v


class Q(P):
    def __init__(self, v):
        P.__init__(self, v + 1)
        self.q = True


for i in range(5):
    q = Q(i)
print("init chain", q.v, q.q)

# --- constants that are builtins / callables ---------------------------------
class Cb:
    f = len
    g = print
    n = None
    t = (1, 2)
    i = 7


def read_i(c):
    return c.i


def read_t(c):
    return c.t


print("int/tuple", warm(read_i, Cb), warm(read_t, Cb), read_t(Cb) is Cb.t)
Cb.i += 1
print("int bump", read_i(Cb))

# --- builtin class receivers keep working --------------------------------------
class MyList(list):
    k = "mylist"


print("list subclass", warm(read_k, MyList))
lst = MyList([1])
MyList.append(lst, 2)
print("list subclass call", lst)


class MyErr(Exception):
    k = "err"

    def f(self, x):
        return ("MyErr.f", x)


print("exception subclass", warm(read_k, MyErr), warm(call_f, MyErr, MyErr(), 1))
print("int.__add__", warm(lambda c: c.__add__(1, 2), int))

# --- object identity / same value on repeated reads ---------------------------
class Ident:
    obj = object()
    d = {"a": 1}


print("identity", warm(lambda c: c.obj, Ident) is Ident.obj, Ident.d is warm(lambda c: c.d, Ident))

# --- class garbage collected, site refilled with a new class -------------------
def make():
    class T:
        k = "made"

    return T


for _ in range(4):
    print("made", read_k(make()))

# --- instance attribute on a class used as an instance receiver -----------------
class Inst:
    k = "class-level"


def read_any(o):
    return o.k


i = Inst()
print("mixed", read_any(Inst), read_any(i), read_any(Inst), read_any(i))
i.k = "inst-level"
print("mixed2", read_any(Inst), read_any(i))

# --- hasattr / getattr / setattr in loops -------------------------------------
class Loop:
    k = 0


for n in range(5):
    Loop.k = n
    print("loop", read_k(Loop))
