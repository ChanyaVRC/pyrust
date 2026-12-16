"""CPython 3.12.3 parity tests for Phase 4A (#4177):
Generalized windowed emission (`try_emit_windowed_insn`) for:
- MakeFunction (defaults + kwonly defaults + annotations + closures)
- MakeClass (bases + metaclass + kwargs + PEP 560)
- BuildDict (non-const-key dict literals, mixed keys/values, side effects)
- BuildString (multi-part f-strings, format specs, conversions, dst aliasing)
- BuildSlice / GetSlice (bounds, step, custom __index__, del slice, dst aliasing)
- Live-across-op register preservation, UnboundLocalError, and sys.settrace parity.
"""

import sys


def section(name):
    print(f"=== {name} ===")


# 1. MakeFunction: defaults, kwonly defaults, annotations, closures, eval order
section("make_function")


def test_make_function_in_loop():
    fns = []
    for i in range(4):
        cap = i * 10

        def inner(x, y=i + 1, z=2, *, kw1=cap, kw2="ok"):
            return (x, y, z, kw1, kw2, cap)

        fns.append(inner)
    print(
        "loop_defs:",
        [f(0) for f in fns],
        [f.__defaults__ for f in fns],
        [f.__kwdefaults__ for f in fns],
    )


test_make_function_in_loop()


def test_make_function_annotations_and_dual_windows():
    events = []

    def rec(tag, val):
        events.append(tag)
        return val

    a = 100
    b = 200
    T = int

    # Contiguous annotations only
    def f_ann(x: int, y: str) -> bool:
        return bool(x) and bool(y)

    # Dual window: non-contiguous defaults + contiguous annotations
    def f_mixed(x: int = a, y: str = 2) -> bool:
        return (x, y)

    # Dual window: BOTH non-contiguous (`T` reused, `b` before const `1`)
    def f_dual(x: T = b, y: int = 1, *, z: T = a) -> T:
        return (x, y, z, a, b)

    # Side-effectful evaluation order: defaults first, then kwdefaults, then annotations
    def f_order(
        x: rec("ann_x", int) = rec("def_x", 10),
        y: rec("ann_y", str) = rec("def_y", "hi"),
        *,
        k: rec("ann_k", float) = rec("kwdef_k", 3.5),
    ) -> rec("ann_ret", tuple):
        return (x, y, k)

    print("f_ann:", f_ann(1, "a"), f_ann.__annotations__)
    print("f_mixed:", f_mixed(), f_mixed.__defaults__, f_mixed.__annotations__)
    print(
        "f_dual:",
        f_dual(),
        f_dual.__defaults__,
        f_dual.__kwdefaults__,
        f_dual.__annotations__,
    )
    print("f_order:", f_order(), f_order.__annotations__, events)
    # Live-across-op preservation: a, b, T must remain intact
    print("live_after_defs:", a, b, T is int)

    # Exception mid-evaluation stops before remaining annotations
    events.clear()

    def boom():
        events.append("boom")
        raise RuntimeError("def_boom")

    try:

        def f_err(x: rec("ann_x", int) = rec("d1", 1), y: rec("ann_y", str) = boom()) -> rec("ann_ret", int):
            return x
    except RuntimeError as e:
        print("def_err:", str(e), events)


test_make_function_annotations_and_dual_windows()


def test_make_function_unbound_local():
    def bad_default(flag):
        if flag:
            v = 1

        def g(x=v):
            return x

        return g

    def bad_annot(flag):
        if flag:
            T = int

        def g(x: T = 1):
            return x

        return g

    for label, fn in [("default", bad_default), ("annot", bad_annot)]:
        try:
            fn(False)
            print(label, "NO_ERR")
        except UnboundLocalError as e:
            print(label, type(e).__name__)
        print(label, "ok:", fn(True)())


test_make_function_unbound_local()


# 2. MakeClass: bases, metaclass, kwargs, PEP 560, loops, eval order
section("make_class")


def test_make_class_variants():
    log = []

    class BaseA:
        a = 1

        def __init_subclass__(cls, **kw):
            super().__init_subclass__()
            log.append(("init_sub", cls.__name__, sorted(kw.items())))

    class BaseB:
        b = 2

    class Meta(type):
        @classmethod
        def __prepare__(mcls, name, bases, **kw):
            log.append(("prepare", name, len(bases), sorted(kw.items())))
            return {}

        def __new__(mcls, name, bases, ns, **kw):
            log.append(("meta_new", name, len(bases), sorted(kw.items())))
            return super().__new__(mcls, name, bases, ns)

    # Contiguous local bases + explicit metaclass + mixed constant/local kwargs
    x = 42
    cls_list = []
    for i in range(3):
        tag = f"t{i}"

        class Dyn(BaseA, BaseB, metaclass=Meta, k=1, m=x, tag=tag):
            val = i

        cls_list.append((Dyn.a, Dyn.b, Dyn.val, x, tag))

    # Non-contiguous bases (`BaseA`, global `object`) + kwargs (`__init_subclass__`)
    class Sub(BaseA, object, alpha=10, beta=x):
        pass

    # Metaclass reused as a kwarg value too (multi-use meta_reg)
    class ReuseMeta(BaseB, metaclass=Meta, ref=Meta):
        pass

    # PEP 560 __mro_entries__
    class PseudoBase:
        def __mro_entries__(self, bases):
            log.append(("mro_entries", len(bases)))
            return (BaseB,)

    pb = PseudoBase()

    class FromPseudo(pb, BaseA, flag=True):
        pass

    print("dyn:", cls_list)
    print("sub:", Sub.a, issubclass(Sub, BaseA), x)
    print("reuse_meta:", isinstance(ReuseMeta, Meta), ReuseMeta.b)
    print("pseudo:", FromPseudo.a, FromPseudo.b, len(FromPseudo.__orig_bases__))
    print("class_log:", log)
    # Live-across-op check
    print("live_after_class:", BaseA.a, BaseB.b, Meta is type(ReuseMeta), x)


test_make_class_variants()


def test_make_class_eval_order_and_unbound():
    events = []

    def rec(tag, val):
        events.append(tag)
        return val

    class M(type):
        def __new__(mcls, name, bases, ns, **kw):
            events.append(("new", sorted(kw.items())))
            return super().__new__(mcls, name, bases, ns)

    class B1:
        pass

    class B2:
        pass

    class Ordered(
        rec("b1", B1),
        rec("b2", B2),
        k1=rec("k1", 1),
        k2=rec("k2", 2),
        metaclass=rec("meta", M),
    ):
        events.append("body")

    print("class_order:", events, Ordered.__name__)

    def bad_kw(flag):
        if flag:
            v = 99

        class Base:
            def __init_subclass__(cls, **kw):
                cls.kw = kw

        class C(Base, k=v):
            pass

        return C.kw

    try:
        bad_kw(False)
        print("bad_kw: NO_ERR")
    except UnboundLocalError as e:
        print("bad_kw:", type(e).__name__)
    print("bad_kw_ok:", bad_kw(True))


test_make_class_eval_order_and_unbound()


# 3. BuildDict: non-const-key dict literals, side effects, live-across-op
section("build_dict")


def test_build_dict_variants():
    # All-const int keys (contiguous in-place)
    d_int = {1: 2, 3: 4, 5: 6}
    print("d_int:", sorted(d_int.items()))

    # Variable keys + constant values (non-contiguous window + retargeted consts)
    a, b, c = "k1", 2, (3, 4)
    d_var = {a: 1, b: 2, c: 3}
    # Aliased/reused locals as both keys and values
    d_swap = {a: b, b: a, c: c}
    print("d_var:", list(d_var.items()))
    print("d_swap:", list(d_swap.items()))
    # Live-across-op check
    print("live_dict_vars:", a, b, c)

    # Duplicate keys & left-to-right side-effect evaluation order
    events = []

    def rec(tag, val):
        events.append(tag)
        return val

    class Key:
        def __init__(self, n):
            self.n = n

        def __hash__(self):
            events.append(("hash", self.n))
            return hash(self.n)

        def __eq__(self, other):
            events.append(("eq", self.n, other.n))
            return self.n == other.n

    d_side = {
        rec("k1", Key(1)): rec("v1", "first"),
        rec("k2", Key(2)): rec("v2", "second"),
        rec("k3", Key(1)): rec("v3", "override"),
    }
    print("d_side:", [(k.n, v) for k, v in d_side.items()], events)

    # Mid-evaluation exception stops before remaining keys/values
    events.clear()

    def boom():
        events.append("boom")
        raise ValueError("dict_boom")

    try:
        _ = {rec("k1", 1): rec("v1", 10), rec("k2", 2): boom(), rec("k3", 3): rec("v3", 30)}
    except ValueError as e:
        print("dict_err:", str(e), events)

    # UnboundLocalError
    def bad_dict(flag):
        if flag:
            k = 10
        return {k: 1, 2: 2}

    try:
        bad_dict(False)
    except UnboundLocalError as e:
        print("bad_dict:", type(e).__name__)
    print("bad_dict_ok:", bad_dict(True))


test_build_dict_variants()


# 4. BuildString: multi-part f-strings, specs, conversions, dst aliasing
section("build_string")


def test_build_string_variants():
    a = "hello"
    b = 42
    c = 3.14159

    s1 = f"{a}-{b}"
    s2 = f"pre-{a}-{b}-post"
    s3 = f"{c:.2f}|{b:>5}|{a!r}|{b!s}|{a!a}"
    s4 = f"{a}-{f'{b}:{c:.1f}'}-{a}"
    print("fstrings:", s1, s2, s3, s4)
    # Live-across-op check
    print("live_fstr:", a, b, c)

    # Destination aliases an operand local (`a = f"{a}-{b}"`) in a loop
    acc = "start"
    for i in range(4):
        acc = f"{acc}:{i}"
    print("dst_alias_loop:", acc)

    # Custom __format__ evaluation order and exception
    events = []

    class Fmt:
        def __init__(self, tag):
            self.tag = tag

        def __format__(self, spec):
            events.append((self.tag, spec))
            if self.tag == "boom":
                raise RuntimeError("fmt_boom")
            return f"<{self.tag}:{spec}>"

    res = f"A-{Fmt('x'):spec1}-B-{Fmt('y'):spec2}-C"
    print("fmt_ok:", res, events)

    events.clear()
    try:
        _ = f"{Fmt('first'):s1}-{Fmt('boom'):s2}-{Fmt('never'):s3}"
    except RuntimeError as e:
        print("fmt_err:", str(e), events)

    # UnboundLocalError in f-string
    def bad_fstr(flag):
        if flag:
            x = "ok"
        return f"pre-{x}-post"

    try:
        bad_fstr(False)
    except UnboundLocalError as e:
        print("bad_fstr:", type(e).__name__)
    print("bad_fstr_ok:", bad_fstr(True))


test_build_string_variants()


# 5. BuildSlice / GetSlice: contiguous, reversed, custom __index__, del, aliasing
section("slices")


def test_slice_variants():
    arr = list(range(10))

    # Contiguous `[i, j, 2]` and `[i, j, k]`
    def s_contig(seq, i, j):
        return seq[i:j:2]

    def s_contig3(seq, i, j, k):
        return seq[i:j:k]

    # Non-contiguous `[i, j, 2]` (reversed param order)
    def s_noncontig(seq, j, i):
        return seq[i:j:2]

    # Destination aliases `seq` and live-across-op bounds
    def s_alias(seq, i, j):
        seq = seq[i:j:2]
        return (seq, i, j)

    print("s_contig:", s_contig(arr, 1, 9), s_contig(arr, -8, -1))
    print("s_contig3:", s_contig3(arr, 8, 1, -2), s_contig3(arr, None, None, -3))
    print("s_noncontig:", s_noncontig(arr, 9, 1), s_noncontig(arr, None, 2))
    print("s_alias:", s_alias(arr, 2, 8))
    print("arr_intact:", arr)

    # BuildSlice via `del arr[i:j:step]` (both contiguous and non-contiguous)
    def del_contig(seq, i, j):
        del seq[i:j:2]
        return (seq, i, j)

    def del_noncontig(seq, j, i):
        del seq[i:j:2]
        return (seq, i, j)

    print("del_contig:", del_contig(list(range(8)), 1, 7))
    print("del_noncontig:", del_noncontig(list(range(8)), 7, 1))

    # Custom __index__ + custom __getitem__ evaluation order
    events = []

    class Idx:
        def __init__(self, tag, val, fail=False):
            self.tag = tag
            self.val = val
            self.fail = fail

        def __index__(self):
            events.append(("index", self.tag))
            if self.fail:
                raise ValueError(f"idx_{self.tag}")
            return self.val

    def rec(tag, val):
        events.append(("eval", tag))
        return val

    sl_res = rec("obj", arr)[rec("lo", Idx("lo", 1)) : rec("hi", Idx("hi", 8)) : rec("st", Idx("st", 2))]
    eval_events = [e for e in events if e[0] == "eval"]
    idx_tags = sorted(e[1] for e in events if e[0] == "index")
    print("idx_order:", sl_res, eval_events, idx_tags)

    events.clear()
    try:
        _ = arr[Idx("lo", 1) : Idx("hi", 8, fail=True) : 2]
    except ValueError as e:
        print("idx_err:", str(e))

    # Slice on custom mapping / dict (dict raises TypeError: unhashable type: 'slice')
    class SliceCapture:
        def __getitem__(self, key):
            return (type(key).__name__, key.start, key.stop, key.step)

    sc = SliceCapture()
    i, j = 2, 7
    print("custom_slice_obj:", sc[i:j:3], sc[j:i:-1], sc[i:j:2])

    # Slice lookup on dict (in Python 3.12 slices are hashable -> KeyError or hit)
    try:
        _ = {1: 2}[1:2:1]
    except KeyError as e:
        print("dict_slice_err:", type(e).__name__, e.args)
    d_sl = {slice(1, 2, 1): "hit"}
    print("dict_slice_hit:", d_sl[1:2:1])

    # UnboundLocalError in slice bound
    def bad_slice(seq, flag):
        if flag:
            i = 1
        return seq[i:5:2]

    try:
        bad_slice(arr, False)
    except UnboundLocalError as e:
        print("bad_slice:", type(e).__name__)
    print("bad_slice_ok:", bad_slice(arr, True))


test_slice_variants()


# 6. sys.settrace line-event parity on windowed constructs
section("settrace")


def traced_workload(arr, a, b):
    def inner(x=1, y=2):
        return x + y

    class LocalCls(object):
        v = 3

    d = {a: 1, b: 2}
    s = f"{a}-{b}"
    sl = arr[a:b:2]
    return (inner(), LocalCls.v, d, s, sl)


trace_lines = []


def tracer(frame, event, arg):
    if event == "line" and frame.f_code.co_name == "traced_workload":
        trace_lines.append(frame.f_lineno - frame.f_code.co_firstlineno)
    return tracer


sys.settrace(tracer)
try:
    traced_res = traced_workload(list(range(10)), 1, 7)
finally:
    sys.settrace(None)

print("traced_res:", traced_res)
print("trace_rel_lines:", trace_lines)
