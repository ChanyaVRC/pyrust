# Issue #3816: `property`, `staticmethod`, `classmethod`, `super` and
# `functools.cached_property` are real, subclassable classes.
import abc
import functools


def show(label, thunk):
    try:
        print(label, "->", thunk())
    except Exception as exc:
        print(label, "!!", type(exc).__name__, exc)


def prefix(value):
    # Drop the identity address CPython and pyrust print differently.
    return repr(value).split(" at 0x")[0]


# --- class identity -------------------------------------------------------
for cls in (property, staticmethod, classmethod, super, functools.cached_property):
    print(cls.__name__, isinstance(cls, type), type(cls) is type, repr(cls))
    print("  ", cls.__module__, cls.__qualname__, cls.__mro__, cls.__bases__)
for cls in (property, staticmethod, classmethod, super):
    print("  ", cls.__name__, list(vars(cls)))
print(sorted(k for k in vars(functools.cached_property) if not k.startswith("__w")))
print(functools.cached_property.__doc__)
print(property.__doc__.splitlines()[0])
print(staticmethod.__doc__.splitlines()[0])
print(classmethod.__doc__.splitlines()[0])
print(super.__doc__.splitlines()[0])

# --- native member / getset descriptors -----------------------------------
for owner, names in (
    (property, ("fget", "fset", "fdel", "__isabstractmethod__")),
    (staticmethod, ("__func__", "__wrapped__", "__isabstractmethod__")),
    (classmethod, ("__func__", "__wrapped__", "__isabstractmethod__")),
    (super, ("__thisclass__", "__self__", "__self_class__")),
):
    for name in names:
        d = vars(owner)[name]
        print(owner.__name__, name, type(d).__name__, repr(d), d.__name__,
              d.__qualname__, d.__objclass__ is owner)
print(repr(super.__self__.__doc__), repr(super.__thisclass__.__doc__))
print(type(property.__get__).__name__, repr(property.__get__))
print(type(property.getter).__name__, repr(property.getter))
print(type(property.__set_name__).__name__, repr(property.__init__))
print(repr(staticmethod.__call__), repr(classmethod.__get__), repr(super.__getattribute__))


# --- property -------------------------------------------------------------
def getter(self):
    "getter doc"
    return 1


def setter(self, value):
    pass


p = property(getter, setter)
print(type(p) is property, isinstance(p, property), type(p).__name__)
print(p.fget is getter, p.fset is setter, p.fdel, p.__doc__, p.__isabstractmethod__)
print(property().fget, property().__doc__, property(fget=getter, doc="explicit").__doc__)
print(prefix(property()), prefix(p.getter), prefix(p.__get__), prefix(p.__set_name__))
print(property.fget.__get__(p) is getter, property.fget.__get__(None, property) is property.fget)
print(type(p.setter(None)) is property, p.setter(None).fset is setter)
print(p.deleter(setter).fdel is setter, p.getter(setter).fget is setter)
show("property.fget.__get__(1)", lambda: property.fget.__get__(1))
show("property.fget.__get__(None)", lambda: property.fget.__get__(None))
p.__doc__ = "z"
print(p.__doc__)
del p.__doc__
print(p.__doc__)


def assign(target, name, value):
    setattr(target, name, value)
    return getattr(target, name)


show("p.fget = 1", lambda: assign(p, "fget", 1))
show("del p.fset", lambda: delattr(p, "fset"))
show("p.__isabstractmethod__ = 1", lambda: assign(p, "__isabstractmethod__", 1))
show("p.bogus = 1", lambda: assign(p, "bogus", 1))
show("property(1, 2, 3, 4, 5)", lambda: property(1, 2, 3, 4, 5))
show("property(bogus=1)", lambda: property(bogus=1))
show("p.getter()", lambda: p.getter())
show("p.getter(x=1)", lambda: p.getter(x=1))
show("p.__set_name__()", lambda: p.__set_name__())
show("p.__set_name__(a=1)", lambda: p.__set_name__(a=1))
show("property.__set_name__()", lambda: property.__set_name__())
show("property.__set_name__(1, 2, 3)", lambda: property.__set_name__(1, 2, 3))
show("property.__get__()", lambda: property.__get__())
show("property.__get__(1, 2)", lambda: property.__get__(1, 2))
show("p.__get__()", lambda: p.__get__())
show("p.__get__(1, 2, 3)", lambda: p.__get__(1, 2, 3))
show("p.__get__(None)", lambda: p.__get__(None))
show("p.__get__(None, int) is p", lambda: p.__get__(None, int) is p)
show("p.__get__(1, x=1)", lambda: p.__get__(1, x=1))
show("p.__set__(1)", lambda: p.__set__(1))
show("p.__delete__()", lambda: p.__delete__())
show("property.__new__(1)", lambda: property.__new__(1))
show("property.__new__(int)", lambda: property.__new__(int))
show("property.__new__()", lambda: property.__new__())
show("type(property.__new__(property))", lambda: type(property.__new__(property)).__name__)


class MyProp(property):
    pass


class P:
    def __init__(self):
        self._x = 0

    @MyProp
    def x(self):
        "x doc"
        return self._x

    @x.setter
    def x(self, value):
        self._x = value

    @x.deleter
    def x(self):
        print("deleting")


desc = P.__dict__["x"]
print(type(desc).__name__, desc.__doc__, vars(desc), isinstance(desc, property))
obj = P()
obj.x = 5
print(obj.x)
del obj.x
mp = MyProp(getter)
print(type(mp.setter(setter)).__name__, type(mp.getter(getter)).__name__, mp.setter(setter).fget is getter)
print(mp.fget is getter, mp.fset, mp.fdel, mp.__isabstractmethod__, MyProp.fget.__get__(mp) is getter)
print(prefix(mp.getter), prefix(mp.__get__))


class LoggingProp(property):
    def __get__(self, obj, owner=None):
        print("LoggingProp.__get__", obj is None)
        return super().__get__(obj, owner)

    def __set__(self, obj, value):
        print("LoggingProp.__set__", value)
        super().__set__(obj, value)

    def __delete__(self, obj):
        print("LoggingProp.__delete__")
        super().__delete__(obj)

    def __set_name__(self, owner, name):
        print("LoggingProp.__set_name__", owner.__name__, name)
        super().__set_name__(owner, name)


class Q:
    @LoggingProp
    def y(self):
        return 42

    @y.setter
    def y(self, value):
        self._y = value

    @y.deleter
    def y(self):
        pass


q = Q()
print(q.y)
q.y = 9
del q.y
print(Q.y is Q.__dict__["y"])


class InitProp(property):
    def __init__(self, fget=None, fset=None, fdel=None, doc=None):
        print("InitProp.__init__", fget is not None, fset is not None, fdel is not None, doc)
        super().__init__(fget, fset, fdel, doc)


ip = InitProp(lambda s: 1)
print(type(ip.setter(lambda s, v: None)).__name__)


class Shape(abc.ABC):
    @property
    @abc.abstractmethod
    def area(self):
        ...


print(Shape.__dict__["area"].__isabstractmethod__, sorted(Shape.__abstractmethods__))
show("Shape()", lambda: Shape())


# --- staticmethod / classmethod -------------------------------------------
def f(x):
    "f doc"
    return x + 1


sm = staticmethod(f)
cm = classmethod(f)
for wrapper in (sm, cm):
    print(type(wrapper).__name__, type(wrapper) in (staticmethod, classmethod))
    print("  ", sorted(vars(wrapper)), wrapper.__func__ is f, wrapper.__wrapped__ is f)
    print("  ", wrapper.__name__, wrapper.__qualname__, wrapper.__doc__, wrapper.__module__)
    print("  ", wrapper.__isabstractmethod__, prefix(wrapper))
    print("  ", prefix(wrapper.__get__), prefix(wrapper.__init__), prefix(wrapper.__repr__))
print(sm(5), prefix(sm.__call__), hasattr(cm, "__call__"))
sm.custom = 1
print(vars(sm)["custom"], hasattr(f, "custom"))
sm.__name__ = "renamed"
print(sm.__name__, vars(sm)["__name__"], f.__name__)
show("sm.__func__ = 1", lambda: assign(sm, "__func__", 1))
show("sm.__wrapped__ = 1", lambda: assign(sm, "__wrapped__", 1))
show("cm.__isabstractmethod__ = 1", lambda: assign(cm, "__isabstractmethod__", 1))
show("staticmethod()", lambda: staticmethod())
show("classmethod()", lambda: classmethod())
show("sm.__get__(None, None)", lambda: sm.__get__(None, None))
show("staticmethod.__func__.__get__(1)", lambda: staticmethod.__func__.__get__(1))
print(staticmethod.__func__.__get__(sm) is f, classmethod.__wrapped__.__get__(cm) is f)
cm_name = classmethod(lambda cls: cls.__name__)
print(sm.__get__(None, int) is f, cm_name.__get__(None, int)(), cm_name.__get__(3)())
bare = staticmethod.__new__(staticmethod)
print(repr(bare), vars(bare), bare.__func__, type(bare) is staticmethod)
bare.__init__(f)
print(bare.__func__ is f, bare(1), sorted(vars(bare)))
print(repr(classmethod.__new__(classmethod)))
print(repr(staticmethod(len)), staticmethod(len).__name__, staticmethod(len)("ab"))
print(classmethod(len).__wrapped__ is len, staticmethod(len).__isabstractmethod__)
show("abc.abstractmethod(staticmethod(f))", lambda: abc.abstractmethod(staticmethod(f)))


class MySM(staticmethod):
    pass


class MyCM(classmethod):
    pass


s2 = MySM(f)
c2 = MyCM(f)
print(type(s2).__name__, type(c2).__name__, sorted(vars(s2)), sorted(vars(c2)))
print(prefix(s2), prefix(c2), isinstance(s2, staticmethod), isinstance(c2, classmethod))
print(s2.__func__ is f, c2.__wrapped__ is f, s2(1), s2.__isabstractmethod__)


class Host:
    a = MySM(f)
    b = MyCM(lambda cls, y: (cls.__name__, y))


print(Host.a(1), Host().a(2), Host.b(3), Host().b(4))


class LoggingSM(staticmethod):
    def __get__(self, obj, owner=None):
        print("LoggingSM.__get__", obj is None, owner.__name__)
        return super().__get__(obj, owner)


class LoggingCM(classmethod):
    def __init__(self, func):
        print("LoggingCM.__init__", func.__name__)
        super().__init__(func)

    def __get__(self, obj, owner=None):
        print("LoggingCM.__get__", obj is None, owner.__name__)
        return super().__get__(obj, owner)


class Host2:
    @LoggingSM
    def s(x):
        return x * 2

    @LoggingCM
    def c(cls, x):
        return (cls.__name__, x)


print(Host2.s(3), Host2().s(4), Host2.c(5), Host2().c(6))


# --- super ----------------------------------------------------------------
class A:
    def m(self):
        return "A.m"

    @classmethod
    def c(cls):
        return "A.c " + cls.__name__


class B(A):
    def m(self):
        return "B.m+" + super().m()

    @classmethod
    def c(cls):
        return "B.c+" + super().c()


b = B()
print(b.m(), B.c())
s = super(B, b)
print(type(s) is super, isinstance(s, super), s.__thisclass__, type(s.__self__).__name__, s.__self_class__)
print(prefix(s), repr(super(B)), prefix(super(B, B)), repr(super.__new__(super)))
print(super(B).__self__, super(B).__self_class__, super(B).__thisclass__)
print(prefix(super(B).__get__(b)), super(B).__get__(b).m(), super(B).__get__(None, B).__self__)
print(s.__get__(b) is s, prefix(s.__get__), super.__thisclass__.__get__(s) is B)
show("s.__thisclass__ = 1", lambda: assign(s, "__thisclass__", 1))
show("super.__thisclass__.__get__(1)", lambda: super.__thisclass__.__get__(1))
show("super.__new__(int)", lambda: super.__new__(int))


class MySuper(super):
    pass


ms = MySuper(B, b)
print(type(ms).__name__, ms.m(), isinstance(ms, super), prefix(ms))
print(ms.__thisclass__, ms.__self_class__, ms.__self__ is b)
print(type(MySuper(B).__get__(b)).__name__, MySuper(B).__get__(b).m())


class LoggingSuper(super):
    def __getattribute__(self, name):
        if not name.startswith("__"):
            print("LoggingSuper.__getattribute__", name)
        return super().__getattribute__(name)


print(LoggingSuper(B, b).m())


# --- functools.cached_property --------------------------------------------
class MyCP(functools.cached_property):
    pass


class C:
    @MyCP
    def v(self):
        "v doc"
        print("computing")
        return 10


c = C()
print(c.v, c.v, vars(c))
cp = C.__dict__["v"]
print(type(cp).__name__, cp.attrname, cp.func.__name__, cp.__doc__, C.v is cp)
print(isinstance(cp, functools.cached_property), cp.__get__(None, C) is cp)
print(functools.cached_property[int], type(functools.cached_property[int]).__name__)
plain = functools.cached_property(f)
print(sorted(vars(plain)), plain.__doc__, plain.__module__, plain.attrname, plain.func is f)
plain.__set_name__(C, "a")
plain.__set_name__(C, "a")
print(plain.attrname)


class S:
    __slots__ = ("a",)

    @functools.cached_property
    def v(self):
        return 1


show("S().v", lambda: S().v)
show("cached_property(f).__get__(C())", lambda: functools.cached_property(f).__get__(C()))
show("plain.__set_name__(C, 'b')", lambda: plain.__set_name__(C, "b"))
show("functools.cached_property()", lambda: functools.cached_property())
show("functools.cached_property(1, 2)", lambda: functools.cached_property(1, 2))
show("plain.__get__()", lambda: plain.__get__())


class D:
    @functools.cached_property
    def total(self):
        "total doc"
        return sum(range(4))


d = D()
print(d.total, d.__dict__, D.total.__doc__, D.total.attrname)
d.total = 99
print(d.total)
del d.total
print(d.total)

# `__get__` reads `self.attrname` / `self.func` exactly like the Python source.
reads = []


class LoudCP(functools.cached_property):
    def __getattribute__(self, name):
        if name in ("func", "attrname"):
            reads.append(name)
        return super().__getattribute__(name)


class E:
    @LoudCP
    def v(self):
        return 5


e = E()
reads.clear()
print(e.v, reads)
reads.clear()
print(e.v, reads)


# An owner whose `__getattribute__` intercepts `__dict__` is honoured.
class Guarded:
    def __getattribute__(self, name):
        if name == "__dict__":
            reads.append("instance.__dict__")
        return super().__getattribute__(name)

    @functools.cached_property
    def w(self):
        return 6


g = Guarded()
reads.clear()
first, second = g.w, g.w
print(first, second, reads)


# A class attribute added later (even mid-`__get__`) takes over `self.attrname`.
class Retarget(functools.cached_property):
    pass


class H:
    @Retarget
    def r(self):
        return 8


h1 = H()
print(h1.r, vars(h1))
Retarget.attrname = property(lambda self: "elsewhere")
h2 = H()
print(h2.r, vars(h2))
del Retarget.attrname


class Flip(functools.cached_property):
    pass


class K:
    @Flip
    def k(self):
        Flip.attrname = property(lambda self: "flipped")
        return 9


kk = K()
print(kk.k, vars(kk))
del Flip.attrname
print(K().k, K.k.attrname)
