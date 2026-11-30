# Regression for issue #3567: a plain class whose `__init__` is an ordinary
# Python function runs that `__init__` on the VM call trampoline.  Every
# construction below sits OUTSIDE any `try` in its own frame (the trampoline
# declines inside one), and each site is driven several times so its
# construction plan is cached first.
import sys


def frames_of(exc):
    names = []
    tb = exc.__traceback__
    while tb is not None:
        names.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    return names


# --- basic construction, arguments, and identity ------------------------------
class C:
    def __init__(self, a, b):
        self.a = a
        self.b = b


def make_c(n):
    out = []
    for idx in range(n):
        out.append(C(idx, idx * 2))
    return out


cs = make_c(5)
print("basic", [(c.a, c.b) for c in cs], type(cs[0]).__name__)


class Init0:
    def __init__(self):
        pass


def make_init0():
    return [Init0() for _ in range(3)]


print("init0", [type(o).__name__ for o in make_init0()])


class Slots2:
    __slots__ = ("a", "b")

    def __init__(self, a, b):
        self.a = a
        self.b = b


def make_slots(n):
    return [Slots2(idx, -idx) for idx in range(n)]


print("slots", [(s.a, s.b) for s in make_slots(4)])

registry = []


class Registered:
    def __init__(self, tag):
        registry.append(self)
        self.tag = tag


def make_registered():
    objs = []
    for idx in range(4):
        objs.append(Registered(idx))
    return objs


objs = make_registered()
print("identity", all(a is b for a, b in zip(objs, registry)), len(registry))


# --- `__init__` rebinding its local `self` ------------------------------------
class Rebind:
    def __init__(self, v):
        self.v = v
        self = 42


class RebindToOther:
    def __init__(self):
        self.mark = "real"
        self = Rebind(-1)
        self.mark = "other"


class RebindNone:
    def __init__(self):
        self = None


def make_rebinds():
    out = []
    for idx in range(4):
        r = Rebind(idx)
        o = RebindToOther()
        n = RebindNone()
        out.append((type(r).__name__, r.v, type(o).__name__, o.mark, type(n).__name__))
    return out


for row in make_rebinds():
    print("rebind", row)


# --- `__init__` returning a value ---------------------------------------------
class ReturnsInt:
    def __init__(self):
        return 42


class ReturnsSelf:
    def __init__(self):
        return self


class ReturnsNoneExplicit:
    def __init__(self, x):
        self.x = x
        return None


def make_returns_int():
    return ReturnsInt()


def make_returns_self():
    return ReturnsSelf()


for _ in range(3):
    try:
        make_returns_int()
    except TypeError as e:
        print("return int:", e, frames_of(e))
    try:
        make_returns_self()
    except TypeError as e:
        print("return self:", e, frames_of(e))


def make_none_explicit():
    return [ReturnsNoneExplicit(idx).x for idx in range(3)]


print("return None explicit", make_none_explicit())


def caller_continues_after_type_error():
    out = []
    for idx in range(3):
        out.append(make_safe(idx))
    return out


def make_safe(idx):
    try:
        return make_returns_int()
    except TypeError:
        return ("caught", idx)


print("caught in caller", caller_continues_after_type_error())


def construct_while_handling():
    try:
        raise KeyError("outer")
    except KeyError:
        return ReturnsInt()


for _ in range(3):
    try:
        construct_while_handling()
    except TypeError as e:
        print("implicit context:", e, repr(e.__context__), frames_of(e))


def tb_lines(exc):
    lines = []
    tb = exc.__traceback__
    while tb is not None:
        lines.append(tb.tb_lineno)
        tb = tb.tb_next
    return lines


for _ in range(3):
    try:
        make_returns_int()
    except TypeError as e:
        print("return int lines:", tb_lines(e))


# --- exceptions raised inside `__init__` --------------------------------------
class Raises:
    def __init__(self, x):
        self.x = x
        if x > 1:
            raise ValueError(f"bad {x}")


def make_raises(x):
    obj = Raises(x)
    return obj.x


for idx in range(4):
    try:
        print("raises ok", make_raises(idx))
    except ValueError as e:
        print("raises", e, frames_of(e), e.__traceback__.tb_next.tb_next.tb_lineno)


class Deep:
    def __init__(self, n):
        self.n = n
        self.child = helper_raise(n) if n == 0 else Deep(n - 1)


def helper_raise(n):
    raise KeyError(n)


def make_deep():
    return Deep(3)


try:
    make_deep()
except KeyError as e:
    print("deep", repr(e), frames_of(e))


# --- recursive construction ---------------------------------------------------
class Node:
    def __init__(self, depth):
        self.depth = depth
        self.next = Node(depth - 1) if depth else None


def chain_len(node):
    n = 0
    while node is not None:
        n += 1
        node = node.next
    return n


def make_chain():
    return Node(200)


print("chain", chain_len(make_chain()))


class Forever:
    def __init__(self):
        self.child = Forever()


def make_forever():
    return Forever()


try:
    make_forever()
except RecursionError as e:
    print("forever", type(e).__name__)
print("after recursion", chain_len(make_chain()))


# --- omitted trailing defaults ------------------------------------------------
class Defaults:
    def __init__(self, a, b=10, acc=[]):
        acc.append(a)
        self.a = a
        self.b = b
        self.acc = acc


def make_defaults():
    out = []
    for idx in range(3):
        d1 = Defaults(idx)
        d2 = Defaults(idx, idx + 100)
        out.append((d1.a, d1.b, d2.b, len(d1.acc), d1.acc is d2.acc))
    return out


print("defaults", make_defaults())
Defaults.__init__.__defaults__ = (7, [])


def make_defaults_override():
    return [(Defaults(idx).b, Defaults(idx).acc) for idx in range(2)]


print("defaults override", make_defaults_override())


def make_missing():
    return Defaults()


try:
    make_missing()
except TypeError as e:
    print("missing arg", e)


def make_too_many():
    return C(1, 2, 3)


try:
    make_too_many()
except TypeError as e:
    print("too many", e)


# --- `for` loops in `__init__` and around the construction -------------------
class Loops:
    def __init__(self, items):
        total = 0
        for item in items:
            for inner in range(item):
                total += inner
        self.total = total


def make_loops():
    out = []
    for idx in range(4):
        for jdx in range(2):
            out.append(Loops(range(idx + jdx)).total)
    return out


print("loops", make_loops())


class LoopRaise:
    def __init__(self, items):
        for item in items:
            if item == 2:
                raise IndexError(item)


def make_loop_raise():
    out = []
    for idx in range(3):
        out.append(LoopRaise(range(idx + 1)))
    return len(out)


try:
    make_loop_raise()
except IndexError as e:
    print("loop raise", e, frames_of(e))


# --- `super().__init__()` and inheritance -------------------------------------
class Base:
    def __init__(self, a):
        self.a = a


class Derived(Base):
    def __init__(self, a, b):
        super().__init__(a)
        self.b = b


class InheritsInit(Base):
    pass


def make_derived():
    return [(Derived(idx, -idx).a, Derived(idx, -idx).b, InheritsInit(idx).a) for idx in range(3)]


print("derived", make_derived())


# --- closures and frame introspection -----------------------------------------
def class_factory(scale):
    class Scaled:
        def __init__(self, v):
            self.v = v * scale

    return Scaled


Scaled = class_factory(3)


def make_scaled():
    return [Scaled(idx).v for idx in range(4)]


print("closure", make_scaled())


class Introspect:
    def __init__(self, x):
        frame = sys._getframe()
        self.name = frame.f_code.co_name
        self.caller = frame.f_back.f_code.co_name
        self.local_names = sorted(frame.f_locals)
        self.self_is_local = frame.f_locals["self"] is self


def make_introspect():
    return [vars(Introspect(idx)) for idx in range(2)]


for row in make_introspect():
    print("introspect", row)


# --- non-trampolined `__init__` shapes still work -----------------------------
class Varargs:
    def __init__(self, *args):
        self.args = args


class KwOnly:
    def __init__(self, a, *, b=5):
        self.ab = (a, b)


class GenInit:
    def __init__(self):
        yield 1


def make_others():
    return [(Varargs(idx, idx).args, KwOnly(idx).ab) for idx in range(2)]


print("others", make_others())


def make_gen_init():
    return GenInit()


try:
    make_gen_init()
except TypeError as e:
    print("gen init", e)


# --- dynamic class mutation at one call site ----------------------------------
class Mutable:
    def __init__(self, v):
        self.v = v


def make_mutable(v):
    return Mutable(v)


print("mutable 1", [vars(make_mutable(idx)) for idx in range(3)])


def init_two(self, v):
    self.w = v * 2


Mutable.__init__ = init_two
print("mutable 2", [vars(make_mutable(idx)) for idx in range(3)])


def init_returns(self, v):
    return v


Mutable.__init__ = init_returns
for idx in range(2):
    try:
        make_mutable(idx)
    except TypeError as e:
        print("mutable 3", e)
del Mutable.__init__
try:
    make_mutable(1)
except TypeError as e:
    print("mutable 4", e)


def make_mutable0():
    return Mutable()


print("mutable 5", type(make_mutable0()).__name__)


def init_native_like(self, *args):
    self.args = args


Mutable.__init__ = init_native_like
print("mutable 6", [make_mutable(idx).args for idx in range(2)])


# --- `__del__` accounting (#3341) ---------------------------------------------
deleted = []


class WithDel:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        deleted.append(self.tag)


def churn_with_del():
    for idx in range(5):
        obj = WithDel(idx)
        print("del alive", obj.tag, len(deleted))
    obj = None
    return len(deleted)


print("del total", churn_with_del(), sorted(deleted))


class DelRaises:
    def __init__(self, tag):
        self.tag = tag
        raise RuntimeError(tag)

    def __del__(self):
        deleted.append(("half", self.tag))


def make_del_raises(tag):
    return DelRaises(tag)


for idx in range(2):
    try:
        make_del_raises(idx)
    except RuntimeError as e:
        print("half built", e)
print("half deleted", sorted(t for t in deleted if isinstance(t, tuple)))
