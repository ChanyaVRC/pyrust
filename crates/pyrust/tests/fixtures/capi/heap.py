# Drives capi_fixture_heap and prints every result. The E2E test runs this under
# PyRust and under CPython 3.12 and requires identical output.
import sys, _imp

sys.path.insert(0, sys.argv[1])
import capi_fixture_heap as m

live = getattr(_imp, "_capi_live_proxies", lambda: 0)


def show(label, f, *a, **k):
    try:
        r = f(*a, **k)
    except BaseException as e:
        print(label, "raises", type(e).__name__, e)
    else:
        print(label, ascii(r))


C = m.Counter
print("type", C.__name__, C.__qualname__, C.__module__, C.__doc__, m.Plain.__doc__)
print("unsupported slot refused", m.UNSUPPORTED_SLOT_REFUSED)
c = C(5)
print("instance", repr(c), str(c), hash(c), isinstance(c, C), type(c) is C, c.value, c.triple)
print("new init", C(), C(7), C(0).value)
show("init bad arg", C, "x")
show("init two args", C, 1, 2)
show("init kwargs", C, step=1)
print("add", c.add(3), c.get(), c.value)
show("add bad", c.add, "x")
show("get args", c.get, 1)
show("add none", c.add)
print("me", c.me() is c, c.me().me() is c, m.same(c) is c)
c.value = 10
print("set value", c.value, repr(c), c.triple)
show("set bad", setattr, c, "value", "x")
show("del value", delattr, c, "value")
show("set readonly", setattr, c, "triple", 1)
try:  # (the message names the type differently: CPython says capi_fixture_heap.Counter)
    c.extra = 1
except AttributeError:
    print("new attr AttributeError")
print("call", c(), c(1, 2, 3))
show("call bad", c, "x")
print("compare", C(1) == C(1), C(1) != C(1), C(1) < C(2), C(2) <= C(1), C(3) > C(2), C(3) >= C(4))
print("compare other", C(1) == 1, C(1) != "a", C(1) == None)
try:  # (same: the message names the type differently)
    C(1) < 1
except TypeError:
    print("compare lt int TypeError")
print("hash", {C(4): "x"}[C(4)], len({C(1), C(1), C(2)}))
print("fast", c.fast(), c.fast(1, 2), c.fast(1, a=5), c.fast(b=1, c=2))
print("defining", c.defining(), c.defining(1, k=2))
print("docs", C.add.__doc__, C.get.__doc__, C.value.__doc__, C.triple.__doc__, c.add.__name__)
print("unbound", C.get(c), C.add(c, 2), C.fast(c, 9))
show("unbound wrong self", C.get, 5)
show("unbound no args", C.get)
show("unbound wrong self getset", C.value.__get__, 5)
show("bind wrong self", C.add.__get__, 5)


class Mixin:
    add = C.add


show("borrowed method", lambda: Mixin().add(1))


def kind(label, f):  # the message names the type differently, so print the class only
    try:
        f()
    except BaseException as e:
        print(label, "raises", type(e).__name__)
    else:
        print(label, "no error")


show("eq no args", c.__eq__)
show("eq two args", c.__eq__, c, c)
show("lt unbound no other", C.__lt__, c)
show("hash arg", c.__hash__, 1)
print("slot wrappers", c.__eq__(c), c.__hash__(), C.__ge__(c, c))
kind("object.__new__", lambda: object.__new__(C))


class Empty:
    __slots__ = ()


def forge():
    Empty().__class__ = C


kind("__class__ forgery", forge)


def forge_mi():  # a C type as a later base must not let Empty instances become C instances
    class M(Empty, m.Counter):
        __slots__ = ()

    x = Empty()
    x.__class__ = M


def forge_bases():
    class E(Empty):
        __slots__ = ()

    x = E()
    E.__bases__ = (Empty, m.Counter)
    return m.Counter(0).__eq__(x)


kind("__class__ forgery via MI", forge_mi)
kind("__bases__ forgery via MI", forge_bases)
print("class attr", C.value is C.__dict__["value"], C.get is C.__dict__["get"])
print("make_raw", m.make_raw(41), m.make_raw(41).add(1), m.peek(m.make_raw(7)), m.peek(c), m.peek(5))
print("type_info", m.type_info(c), m.type_info(5), m.type_info(m.Plain()), m.type_info("s"))
print("slot_info", m.slot_info(C), m.slot_info(m.Plain))
print("is_subtype", m.is_subtype(C, C), m.is_subtype(C, object), m.is_subtype(bool, int),
      m.is_subtype(int, bool), m.is_subtype(C, int))
print("malloc_free", m.malloc_free(100), m.malloc_free(0), m.malloc_free(1))
p = m.Plain()
print("plain", type(p).__name__, type(p) is m.Plain, p is not m.Plain())
# basicsize 0: instances are sizeof(PyObject), made and freed repeatedly without overrun.
marks = [m.Marker() for _ in range(100)]
print("marker", type(marks[0]).__name__, type(marks[0]) is m.Marker, len({id(x) for x in marks}),
      repr(marks[0])[:20], m.type_info(marks[0]))
del marks

# PyCMethod_New
f = m.make_cfunc("o", "bound-self", None, None)
print("cfunc o", f("arg"), f.__name__, f.__doc__)
show("cfunc o args", f, 1, 2)
f = m.make_cfunc("fast", None, "somemod", None)
print("cfunc fast", f(), f(1, 2), f(1, k=2), f.__name__, f.__module__)
f = m.make_cfunc("cls", None, None, C)
print("cfunc cls", f(), f(1, 2, 3), f(x=1))
show("cfunc cls without class", m.make_cfunc, "cls", None, None, None)

# 10_000 create/method/drop rounds must free every C object and leave no proxy behind.
before, allocs, deallocs = live(), m.alloc_count(), m.dealloc_count()
for i in range(10000):
    o = C(i)
    o.add(1)
    o.get()
    o.value
    repr(o)
    o.fast(i, k=i)
del o
print("alloc/dealloc", m.alloc_count() - allocs, m.dealloc_count() - deallocs)


def churn():
    for i in range(1000):
        m.make_raw(i)


churn()
print("raw dealloc", m.dealloc_count() - deallocs)
print("leaks", live() - before)
