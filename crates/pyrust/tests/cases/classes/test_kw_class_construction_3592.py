# Regression for issue #3592: keyword construction (`Insn::CallKw` on a
# class) goes through the call site's plain-class construction plan: a Python
# `__init__` runs on the VM call trampoline (or the native keyword plan) and a
# generated `@dataclass` `__init__` binds its keywords natively.  Each site is
# driven several times so its plans are cached before the interesting call.
import dataclasses
from dataclasses import InitVar, dataclass, field


def err(fn):
    try:
        fn()
    except Exception as exc:  # noqa: BLE001
        return f"{type(exc).__name__}: {exc}"
    return "no error"


def frames_of(exc):
    names = []
    tb = exc.__traceback__
    while tb is not None:
        names.append(tb.tb_frame.f_code.co_name)
        tb = tb.tb_next
    return names


# --- plain classes ------------------------------------------------------------
class C:
    def __init__(self, a, b):
        self.a = a
        self.b = b


def make_c(n):
    return [C(a=i, b=i * 2) for i in range(n)]


def make_c_swapped(n):
    return [C(b=i, a=-i) for i in range(n)]


def make_c_mixed(n):
    return [C(i, b=i + 100) for i in range(n)]


print("basic", [(c.a, c.b) for c in make_c(4)], type(make_c(1)[0]).__name__)
print("swapped", [(c.a, c.b) for c in make_c_swapped(4)])
print("mixed", [(c.a, c.b) for c in make_c_mixed(4)])


class Slots2:
    __slots__ = ("x", "y")

    def __init__(self, x, y):
        self.x = x
        self.y = y


def make_slots(n):
    return [Slots2(x=i, y=-i) for i in range(n)]


print("slots", [(s.x, s.y) for s in make_slots(4)])


class Defaults:
    def __init__(self, a, b=10, *, c=20, d):
        self.v = (a, b, c, d)


def make_defaults(n):
    out = []
    for i in range(n):
        out.append(Defaults(a=i, d=-i).v)
        out.append(Defaults(i, c=1, d=2).v)
    return out


print("defaults", make_defaults(3))


class Rebind:
    def __init__(self, v):
        self.v = v
        self = None  # noqa: PLW0642


def make_rebind(n):
    return [Rebind(v=i) for i in range(n)]


print("rebind", [(type(r).__name__, r.v) for r in make_rebind(3)])


class ReturnsValue:
    def __init__(self, v):
        self.v = v
        return v


def make_returns(v):
    return ReturnsValue(v=v)


print("returns-none", make_returns(None).v, make_returns(None).v)
print("returns-int", err(lambda: make_returns(5)))
print("returns-str", err(lambda: make_returns("x")))


class WithTry:
    def __init__(self, a, b):
        try:
            self.s = a + b
        except TypeError:
            self.s = "bad"


def make_with_try(n):
    return [WithTry(a=i, b=1).s for i in range(n)] + [WithTry(a="x", b=1).s]


print("with-try", make_with_try(3))


class Variadic:
    def __init__(self, *args, **kwargs):
        self.v = (args, sorted(kwargs.items()))


def make_variadic(n):
    return [Variadic(i, k=i).v for i in range(n)]


print("variadic", make_variadic(3))


# --- argument errors (cached site, then the error) ---------------------------
def call_c(**kw):
    return C(**kw)


def kw_site(a, b):
    return C(a=a, b=b)


def kw_site_unexpected(a, z):
    return C(a=a, z=z)


def kw_site_missing(a):
    return C(a=a)


def kw_site_duplicate(a, b):
    return C(a, a=a)


for i in range(3):
    kw_site(i, i)
print("unexpected", err(lambda: kw_site_unexpected(1, 2)))
print("unexpected", err(lambda: kw_site_unexpected(1, 2)))
print("missing", err(lambda: kw_site_missing(1)))
print("missing", err(lambda: kw_site_missing(1)))
print("duplicate", err(lambda: kw_site_duplicate(1, 2)))
print("duplicate", err(lambda: kw_site_duplicate(1, 2)))


def self_kw():
    return C(1, self=2)


print("self-kw", err(self_kw), err(self_kw))


class NoInit:
    pass


def make_noinit():
    return NoInit(a=1)


print("no-init", err(make_noinit), err(make_noinit))


class MyError(Exception):
    pass


def make_error():
    return MyError(a=1)


print("exception", err(make_error), err(make_error))


def make_dict(n):
    return [dict(a=i, b=i) for i in range(n)]


print("primitive", make_dict(2))


# --- tracebacks ---------------------------------------------------------------
class Raises:
    def __init__(self, a):
        raise ValueError(f"bad {a}")


def make_raises(a):
    return Raises(a=a)


for _ in range(2):
    try:
        make_raises(1)
    except ValueError as exc:
        print("traceback", exc, frames_of(exc))


# --- finalizers ---------------------------------------------------------------
deleted = []


class Fin:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        deleted.append(self.tag)


def make_fin(n):
    for i in range(n):
        Fin(tag=i)


make_fin(4)
print("finalized", sorted(deleted))


# --- class mutation -----------------------------------------------------------
class Mut:
    def __init__(self, a):
        self.a = a


def make_mut(a):
    return Mut(a=a)


print("mut-before", [make_mut(i).a for i in range(3)])


def new_init(self, a):
    self.a = ("new", a)


Mut.__init__ = new_init
print("mut-init", [make_mut(i).a for i in range(3)])


def new_new(cls, *args, **kwargs):
    obj = object.__new__(cls)
    obj.via_new = sorted(kwargs)
    return obj


Mut.__new__ = new_new
print("mut-new", [(make_mut(i).a, make_mut(i).via_new) for i in range(2)])


class DefaultsOverride:
    def __init__(self, a, b=1):
        self.v = (a, b)


def make_defaults_override(a):
    return DefaultsOverride(a=a).v


print("defaults-before", [make_defaults_override(i) for i in range(3)])
DefaultsOverride.__init__.__defaults__ = (99,)
print("defaults-after", [make_defaults_override(i) for i in range(3)])


class Meta(type):
    def __call__(cls, *args, **kwargs):
        return ("meta", args, sorted(kwargs.items()))


class WithMeta(metaclass=Meta):
    def __init__(self, a):
        self.a = a


def make_with_meta(a):
    return WithMeta(a=a)


print("metaclass", [make_with_meta(i) for i in range(2)])


class Base:
    def __init__(self, a, b):
        self.v = (type(self).__name__, a, b)


class Derived(Base):
    pass


def make_poly(classes):
    return [cls(a=1, b=2).v for cls in classes]


print("polymorphic", make_poly([Base, Derived, Base, Derived]))


# --- dataclasses --------------------------------------------------------------
@dataclass
class DC:
    x: int
    y: int


def make_dc(n):
    return [DC(x=i, y=-i) for i in range(n)]


print("dc", make_dc(3))
print("dc-mixed", [DC(i, y=i) for i in range(2)])


@dataclass(slots=True)
class DCSlots:
    x: int
    y: int = 5


def make_dc_slots(n):
    return [DCSlots(x=i) for i in range(n)] + [DCSlots(y=1, x=2)]


print("dc-slots", make_dc_slots(2), hasattr(DCSlots(x=1), "__dict__"))


@dataclass(frozen=True)
class DCFrozen:
    x: int
    y: int


def make_dc_frozen(n):
    return [DCFrozen(x=i, y=i) for i in range(n)]


frozen = make_dc_frozen(2)
print("dc-frozen", frozen, hash(frozen[0]) == hash(DCFrozen(0, 0)))
print("dc-frozen-set", err(lambda: setattr(frozen[0], "x", 1)))


@dataclass(kw_only=True)
class DCKwOnly:
    x: int
    y: int = 7


def make_dc_kw_only(n):
    return [DCKwOnly(x=i) for i in range(n)] + [DCKwOnly(y=0, x=1)]


print("dc-kw-only", make_dc_kw_only(2))
print("dc-kw-only-pos", err(lambda: DCKwOnly(1)))
print("dc-kw-only-missing", err(lambda: DCKwOnly(y=1)), err(lambda: DCKwOnly(y=1)))


@dataclass
class DCMixed:
    a: int
    b: list = field(default_factory=list)
    c: int = field(default=3, kw_only=True)
    d: int = field(kw_only=True, default=4)


def make_dc_mixed(n):
    out = [DCMixed(a=i, d=i) for i in range(n)]
    out[0].b.append("shared?")
    return out


print("dc-mixed-fields", make_dc_mixed(3))
print("dc-factory-passed", DCMixed(a=1, b=[1]), DCMixed(b=[2], a=2, c=0))


@dataclass
class DCPost:
    x: int
    scale: InitVar[int] = 2
    z: int = field(init=False, default=0)

    def __post_init__(self, scale):
        self.z = self.x * scale


def make_dc_post(n):
    return [DCPost(x=i, scale=10) for i in range(n)] + [DCPost(x=5)]


print("dc-post-init", make_dc_post(3))


@dataclass
class DCSelf:
    self: int
    other: int = 0


def make_dc_self(n):
    return [DCSelf(self=i, other=-i) for i in range(n)]


print("dc-self-field", make_dc_self(2))


def dc_site_unexpected():
    return DC(x=1, z=2)


def dc_site_missing():
    return DC(x=1)


def dc_site_duplicate():
    return DC(1, x=1)


def dc_site_too_many():
    return DC(1, 2, y=3)


def dc_site_self():
    return DC(1, self=2)


for name, fn in [
    ("unexpected", dc_site_unexpected),
    ("missing", dc_site_missing),
    ("duplicate", dc_site_duplicate),
    ("too-many", dc_site_too_many),
    ("self", dc_site_self),
]:
    print("dc-error", name, err(fn), err(fn))


class DCChild(DC):
    def __init__(self, x, y):
        super().__init__(x=x * 10, y=y * 10)


def make_dc_child(n):
    return [DCChild(x=i, y=i) for i in range(n)]


print("dc-child", make_dc_child(2))


@dataclass
class DCRaisesPost:
    x: int

    def __post_init__(self):
        raise RuntimeError(f"post {self.x}")


def make_dc_raises(x):
    return DCRaisesPost(x=x)


for _ in range(2):
    try:
        make_dc_raises(3)
    except RuntimeError as exc:
        # The generated `__init__` has no Python frame of its own here (a
        # pre-existing gap shared with positional construction).
        frames = frames_of(exc)
        print("dc-post-raises", exc, frames[:2], frames[-1])

print("fields", [f.name for f in dataclasses.fields(DCMixed)])
