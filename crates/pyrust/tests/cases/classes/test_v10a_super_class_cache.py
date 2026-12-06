# Parity fixture for per-site `__class__` cache in zero-arg `super()` (#3925).
#
# Covers:
# - hot monomorphic and subclass-polymorphic `super().method()` loops;
# - factory-created classes sharing `FnCode` (alternating, batched, and
#   short-lived classes dropped in a loop to test weak-handle / ABA safety);
# - `super()` inside nested functions (with and without first positional arg),
#   comprehensions, and generator expressions;
# - `classmethod` and `staticmethod` `super()` (including exact error texts);
# - plain module-level functions and class-body execution before class finish;
# - namespace structure-version invalidation (`globals()` mutation) and
#   explicit `exec(code, g, l)` namespaces;
# - diamond MRO, target patching, and receiver `__class__` reassignment.


def section(name):
    print(f"=== {name} ===")


# ------------------------------------------------------------------ 1. hot loop
section("hot monomorphic & polymorphic subclasses")


class Base:
    def compute(self, x):
        return x * 2


class Mid(Base):
    def compute(self, x):
        return super().compute(x) + 1


class LeafA(Mid):
    pass


class LeafB(Mid):
    def compute(self, x):
        return super().compute(x) + 10


m = Mid()
la = LeafA()
lb = LeafB()
print([m.compute(i) for i in range(6)])
print([la.compute(i) for i in range(6)])
print([lb.compute(i) for i in range(6)])


# ------------------------------------------------------------------ 2. factory classes sharing FnCode
section("factory classes sharing FnCode")


def make_hierarchy(tag, offset):
    class P:
        def label(self, x):
            return f"{tag}:{x + offset}"

    class C(P):
        def label(self, x):
            return f"{tag}-child>" + super().label(x)

    return C


C1 = make_hierarchy("alpha", 10)
C2 = make_hierarchy("beta", 20)
C3 = make_hierarchy("gamma", 30)

o1, o2, o3 = C1(), C2(), C3()
# Alternating calls hit the same FnCode with different class envs.
for i in range(4):
    print(o1.label(i), o2.label(i), o3.label(i))
# Batched calls after switching back must refresh and hit each class's memo.
print([o1.label(i) for i in range(4)])
print([o2.label(i) for i in range(4)])
print([o3.label(i) for i in range(4)])

# Ephemeral factory classes dropped immediately after use (ABA / weak-ref safety).
ephemeral_results = []
for i in range(12):
    Temp = make_hierarchy(f"tmp{i}", i)
    ephemeral_results.append(Temp().label(1))
print(ephemeral_results)


# ------------------------------------------------------------------ 3. nested functions & comprehensions
section("nested functions and comprehensions")


class NBase:
    def value(self, x):
        return x + 100


class NChild(NBase):
    def via_nested_with_arg(self, x):
        def inner(me):
            return super().value(x)

        return inner(self)

    def via_nested_twice(self, x):
        def outer(me):
            def inner(me2):
                return super().value(x)

            return inner(me)

        return outer(self)

    def via_nested_no_arg(self):
        def inner():
            return super().value(1)

        try:
            return inner()
        except RuntimeError as exc:
            return f"RuntimeError: {exc}"

    def via_listcomp(self):
        return [super().value(i) for i in range(4)]

    def via_dictcomp(self):
        return {i: super().value(i) for i in range(3)}

    def via_genexpr(self):
        try:
            return list(super().value(i) for i in range(3))
        except TypeError as exc:
            return f"TypeError: {exc}"


nc = NChild()
for _ in range(3):
    print(nc.via_nested_with_arg(5), nc.via_nested_twice(7))
    print(nc.via_nested_no_arg())
    print(nc.via_listcomp(), nc.via_dictcomp())
    print(nc.via_genexpr())


# ------------------------------------------------------------------ 4. classmethod & staticmethod
section("classmethod and staticmethod")


class CMBase:
    @classmethod
    def describe(cls, x):
        return (cls.__name__, "CMBase", x)

    @staticmethod
    def ping(x):
        return ("CMBase.ping", x)


class CMChild(CMBase):
    @classmethod
    def describe(cls, x):
        return ("CMChild", super().describe(x))

    @staticmethod
    def static_no_arg():
        return super().ping(1)

    @staticmethod
    def static_one_arg(x):
        return super().ping(x)

    @staticmethod
    def static_kwonly(*, x):
        return super().ping(x)


class CMGrandChild(CMChild):
    pass


for _ in range(3):
    print(CMChild.describe(1), CMGrandChild.describe(2), CMGrandChild().describe(3))

for fn in (
    lambda: CMChild.static_no_arg(),
    lambda: CMChild.static_one_arg(42),
    lambda: CMChild.static_kwonly(x=1),
):
    try:
        print(fn())
    except Exception as exc:
        print(f"{type(exc).__name__}: {exc}")


# ------------------------------------------------------------------ 5. plain functions & error texts
section("plain functions and error texts")


def module_fn_no_arg():
    return super().compute(1)


def module_fn_with_arg(obj):
    return super().compute(1)


for fn in (module_fn_no_arg, lambda: module_fn_with_arg(Mid())):
    try:
        print(fn())
    except RuntimeError as exc:
        print(f"RuntimeError: {exc}")


# ------------------------------------------------------------------ 6. class-body early call & globals mutation
section("class-body call, globals mutation, exec namespace")


class EarlyBase:
    def f(self):
        return "EarlyBase"


class EarlyChild(EarlyBase):
    def f(self):
        return "EarlyChild>" + super().f()

    try:
        early_result = f(EarlyBase())
    except (RuntimeError, NameError):
        early_result = "early-error-ok"


print(EarlyChild.early_result)
for _ in range(3):
    print(EarlyChild().f())

# Mutate module globals (bumps namespace structure_version) mid-loop.
for step in range(4):
    globals()[f"_v12_probe_{step}"] = step
    print(step, m.compute(step), EarlyChild().f())

# Explicit exec namespace (`cache_disabled = True` path).
exec_ns = {}
exec(
    """
class ExecBase:
    def f(self, x):
        return x * 3

class ExecChild(ExecBase):
    def f(self, x):
        return super().f(x) + 2

exec_out = [ExecChild().f(i) for i in range(4)]
""",
    exec_ns,
)
print("exec_out:", exec_ns["exec_out"])


# ------------------------------------------------------------------ 7. diamond MRO, patching, __class__ reassignment
section("diamond MRO, patching, receiver __class__ reassignment")


class DRoot:
    def tag(self):
        return ["DRoot"]


class DLeft(DRoot):
    def tag(self):
        return ["DLeft"] + super().tag()


class DRight(DRoot):
    def tag(self):
        return ["DRight"] + super().tag()


class DBottom(DLeft, DRight):
    def tag(self):
        return ["DBottom"] + super().tag()


for _ in range(3):
    print(DLeft().tag(), DBottom().tag())

# Patch target method mid-loop.
orig_compute = Base.compute
print(m.compute(10))
Base.compute = lambda self, x: x * 10
print(m.compute(10), la.compute(10))
Base.compute = orig_compute
print(m.compute(10))

# Receiver __class__ reassignment.
r = Mid()
print(r.compute(2))
r.__class__ = LeafB
print(r.compute(2))
r.__class__ = Mid
print(r.compute(2))
