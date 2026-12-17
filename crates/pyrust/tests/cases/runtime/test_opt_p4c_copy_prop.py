"""CPython 3.12.3 parity tests for Optimizer Phase 4C-CopyProp (#4196):
Expanded `pass_copy_prop` operand substitution for standalone read registers
(`CallMethod.obj`, `CallMethodKw.obj`, `CallMethodExpanded.{obj,pos_list,kw_dict}`,
`CallSuperMethod.{func,recv}`, `CallSpecialForWith.method`,
`CallExArgs.{args_splat,kwargs}`, `Yield.src`, `FormatValue.src`,
`FormatValueSpec.{src,spec}`, `GetSlice.obj`, `MatchSeqExcluded.subj`,
`MatchMapping.subj`, `MatchClassPositional.{subj,cls}`,
`MakeTypeAlias.{value,params}`, `MakeClass.meta_reg`, `ImportStar.mod_reg`,
`LoadExcTraceback.exc`, `PushExcContext.src`).
"""

import collections.abc
import sys


def section(name):
    print(f"=== {name} ===")


# 1. Methods (`CallMethod`) — builtin containers, user classes, descriptors, rebinds
section("call_method")


def test_call_method():
    def list_alias_ops(seed):
        xs = list(seed)
        alias = xs
        alias.append(10)
        xs = [99]
        # `alias` must still refer to the original list after `xs` is rebound!
        alias.append(20)
        return (xs, alias, alias.count(10), alias.index(20))

    def str_alias_ops(text):
        a = text
        b = a
        r1 = b.strip()
        r2 = b.replace("l", "L")
        r3 = b.split(",")
        return (r1, r2, r3)

    log = []

    class Descr:
        def __get__(self, obj, objtype=None):
            log.append(("descr_get", obj.tag if obj is not None else None))
            return lambda x: (obj.tag, x * 2)

    class Box:
        compute = Descr()

        def __init__(self, tag):
            self.tag = tag

        def add(self, a, b):
            log.append(("add", self.tag, a, b))
            return f"{self.tag}:{a + b}"

    def descriptor_and_rebind():
        b1 = Box("first")
        b2 = Box("second")
        ref = b1
        out1 = ref.add(1, 2)
        out2 = ref.compute(7)
        b1 = b2
        out3 = ref.add(3, 4)
        out4 = b1.compute(5)
        return (out1, out2, out3, out4)

    print("list_alias:", list_alias_ops([1, 2]))
    print("str_alias:", str_alias_ops("  hello,world  "))
    print("descr_rebind:", descriptor_and_rebind())
    print("descr_log:", log)


test_call_method()


# 2. Keyword methods (`CallMethodKw`), expanded methods (`CallMethodExpanded`),
#    and splat calls (`CallExArgs`)
section("call_method_kw_and_splats")


def test_call_method_kw_and_splats():
    class Collector:
        def __init__(self, name):
            self.name = name

        def pack(self, a, b=10, *, c=20, **extra):
            return (self.name, a, b, c, tuple(sorted(extra.items())))

    def kw_and_expanded():
        c1 = Collector("c1")
        c2 = Collector("c2")
        alias = c1
        r1 = alias.pack(1, b=2, c=3)
        c1 = c2
        r2 = alias.pack(4, c=5, z=9)
        pos = [7, 8]
        pos_alias = pos
        kw = {"c": 30, "k": 40}
        kw_alias = kw
        r3 = alias.pack(*pos_alias, **kw_alias)
        pos = [99]
        kw = {"c": 99}
        r4 = alias.pack(*pos_alias, **kw_alias)
        return (r1, r2, r3, r4)

    def plain_splat_calls():
        def fn(x, y, z=0, **rest):
            return (x, y, z, tuple(sorted(rest.items())))

        p = (1, 2)
        pa = p
        k = {"z": 3, "m": 4}
        ka = k
        r1 = fn(*pa, **ka)
        p = (9, 9)
        k = {"z": 9}
        r2 = fn(*pa, **ka)
        r3 = fn(10, 20, **ka)
        return (r1, r2, r3)

    print("kw_expanded:", kw_and_expanded())
    print("splats:", plain_splat_calls())


test_call_method_kw_and_splats()


# 3. `super().m()` (`CallSuperMethod`) — diamond MRO & rebound `super`
section("call_super_method")


def test_call_super_method():
    trace = []

    class Root:
        def m(self, x):
            trace.append(("Root", x))
            return x + 1

    class Left(Root):
        def m(self, x):
            trace.append(("Left", x))
            v = x
            return super().m(v * 2)

    class Right(Root):
        def m(self, x):
            trace.append(("Right", x))
            v = x
            return super().m(v + 10)

    class Diamond(Left, Right):
        def m(self, x):
            trace.append(("Diamond", x))
            v = x
            return super().m(v)

    d = Diamond()
    res = d.m(3)
    print("diamond_res:", res)
    print("diamond_trace:", trace)

    # Rebound `super` fallback path inside a method.
    class FakeProxy:
        def ping(self, x):
            return f"fake:{x}"

    class CustomSuperBase:
        def ping(self, x):
            return f"base:{x}"

    class CustomSuperChild(CustomSuperBase):
        def ping(self, x):
            return super().ping(x)

    orig_super = super
    try:
        globals()["super"] = lambda: FakeProxy()
        rebound_res = CustomSuperChild().ping(42)
    finally:
        globals()["super"] = orig_super
    print("rebound_super:", rebound_res)


test_call_super_method()


# 4. Generators (`Yield` and `YieldFrom` — verifying `sent_reg` safety!)
section("generators_yield_and_yield_from")


def test_generators():
    def gen_alias_yield(items):
        out = []
        for item in items:
            a = item
            b = a
            sent = yield b
            # Rebind `a` after yield; `sent` must reflect caller's .send() value.
            a = -1
            out.append((item, b, sent, a))
        return out

    g = gen_alias_yield([10, 20, 30])
    y1 = next(g)
    y2 = g.send("s1")
    y3 = g.send("s2")
    try:
        g.send("s3")
    except StopIteration as exc:
        final = exc.value
    print("gen_yield:", (y1, y2, y3), final)

    def subgen():
        v1 = yield "sub1"
        v2 = yield f"sub2:{v1}"
        return ("done", v1, v2)

    def delegator():
        it = subgen()
        alias_it = it
        keep = "live_var"
        alias_keep = keep
        res = yield from alias_it
        return (res, keep, alias_keep)

    dg = delegator()
    d1 = next(dg)
    d2 = dg.send("hello")
    try:
        dg.send("world")
    except StopIteration as exc:
        d_final = exc.value
    print("gen_yield_from:", (d1, d2), d_final)

    # Throw forwarding through `yield from`
    def sub_catch():
        try:
            yield "ready"
        except ValueError as e:
            yield f"caught:{e}"
            return "recovered"

    def delegator_throw():
        s = sub_catch()
        s_alias = s
        return (yield from s_alias)

    tg = delegator_throw()
    t1 = next(tg)
    t2 = tg.throw(ValueError("boom"))
    try:
        next(tg)
    except StopIteration as exc:
        t_final = exc.value
    print("gen_throw:", (t1, t2, t_final))


test_generators()


# 5. F-strings (`FormatValue` & `FormatValueSpec`)
section("format_values")


def test_format_values():
    fmt_log = []

    class CustomFmt:
        def __init__(self, val):
            self.val = val

        def __format__(self, spec):
            fmt_log.append((self.val, spec))
            return f"<{self.val}|{spec}>"

    def run_formats(x, width, obj):
        vx = x
        vw = width
        vo = obj
        s1 = f"{vx}"
        s2 = f"{vx:{vw}.2f}"
        spec = f">{vw}"
        spec_alias = spec
        s3 = f"{vo:{spec_alias}}"
        spec = "<1"
        s4 = f"{vo:{spec_alias}}"
        return (s1, s2, s3, s4)

    print("formats:", run_formats(3.14159, 8, CustomFmt("abc")))
    print("fmt_log:", fmt_log)


test_format_values()


# 6. Slicing (`GetSlice`) — builtin sequences & custom `__getitem__`
section("get_slice")


def test_get_slice():
    slice_log = []

    class Sliceable:
        def __init__(self, tag):
            self.tag = tag

        def __getitem__(self, key):
            slice_log.append((self.tag, key))
            return (self.tag, key.start, key.stop, key.step)

    def slice_ops(seq, start, stop, step):
        a = seq
        b = a
        r1 = b[start:stop:step]
        a = [0, 0, 0]
        r2 = b[start:stop]
        r3 = b[::-1]
        return (r1, r2, r3)

    print("list_slice:", slice_ops([0, 1, 2, 3, 4, 5], 1, 5, 2))
    print("str_slice:", slice_ops("abcdef", 1, 5, 2))
    print("custom_slice:", slice_ops(Sliceable("S"), 2, 7, 3))
    print("slice_log:", slice_log)


test_get_slice()


# 7. Structural pattern matching (`MatchSeqExcluded`, `MatchMapping`, `MatchClassPositional`)
section("pattern_matching")


def test_pattern_matching():
    class Point:
        __match_args__ = ("x", "y")

        def __init__(self, x, y, label="p"):
            self.x = x
            self.y = y
            self.label = label

    class MyDict(dict):
        pass

    class CustomMapping(collections.abc.Mapping):
        def __init__(self, data):
            self._data = data

        def __getitem__(self, k):
            return self._data[k]

        def __iter__(self):
            return iter(self._data)

        def __len__(self):
            return len(self._data)

    def classify(val):
        subj = val
        alias = subj
        cls_ref = Point
        cls_alias = cls_ref
        match alias:
            case cls_alias(x, y, label=lbl):
                return ("point", x, y, lbl)
            case {"kind": k, "v": v, **rest}:
                return ("map", k, v, tuple(sorted(rest.items())))
            case [a, b, *tail]:
                return ("seq", a, b, tail)
            case _:
                return ("other", type(alias).__name__)

    samples = [
        Point(3, 4, "origin"),
        {"kind": "a", "v": 1, "extra": 2},
        MyDict(kind="b", v=2),
        CustomMapping({"kind": "c", "v": 3}),
        [10, 20, 30, 40],
        (5, 6),
        "hello",
        b"bytes",
        {1, 2, 3},
        42,
    ]
    print("match_results:", [classify(s) for s in samples])


test_pattern_matching()


# 8. PEP 695 `type Alias = ...` (`MakeTypeAlias`)
section("type_alias")


def test_type_alias():
    type Pair[T, U] = tuple[T, U]
    type LazyBox = list[int]

    def make_local_alias():
        type LocalMap[K, V] = dict[K, V]
        return (
            LocalMap.__name__,
            tuple(tp.__name__ for tp in LocalMap.__type_params__),
            str(LocalMap.__value__),
        )

    print(
        "pair:",
        Pair.__name__,
        tuple(tp.__name__ for tp in Pair.__type_params__),
        str(Pair.__value__),
    )
    print("lazy:", LazyBox.__name__, LazyBox.__type_params__, str(LazyBox.__value__))
    print("local_alias:", make_local_alias())


test_type_alias()


# 9. Metaclass (`MakeClass`), `with` (`CallSpecialForWith`), and `except*` (`PushExcContext` / `LoadExcTraceback`)
section("meta_with_except_star")


def test_meta_with_except_star():
    meta_log = []

    class TrackMeta(type):
        def __new__(mcls, name, bases, ns, **kw):
            meta_log.append((name, tuple(sorted(kw.items()))))
            return super().__new__(mcls, name, bases, ns)

    def build_with_aliased_meta():
        m = TrackMeta
        m_alias = m

        class Built(metaclass=m_alias, flag=True):
            value = 123

        return (Built.__name__, type(Built).__name__, Built.value)

    cm_log = []

    class CM:
        def __init__(self, tag, suppress=False):
            self.tag = tag
            self.suppress = suppress

        def __enter__(self):
            cm_log.append(("enter", self.tag))
            return self.tag

        def __exit__(self, exc_type, exc_val, exc_tb):
            cm_log.append(
                ("exit", self.tag, exc_type.__name__ if exc_type else None, exc_tb is not None)
            )
            return self.suppress

    def with_alias_ops():
        c = CM("cm1", suppress=True)
        c_alias = c
        with c_alias as tok:
            cm_log.append(("body", tok))
            raise KeyError("handled")
        return "after_with"

    def except_star_ops():
        caught = []
        try:
            raise ExceptionGroup("eg", [ValueError("v1"), TypeError("t1")])
        except* ValueError as eg_v:
            caught.append(("V", [str(e) for e in eg_v.exceptions]))
        except* TypeError as eg_t:
            caught.append(("T", [str(e) for e in eg_t.exceptions]))
        return caught

    print("meta:", build_with_aliased_meta(), meta_log)
    print("with:", with_alias_ops(), cm_log)
    print("except_star:", except_star_ops())


test_meta_with_except_star()


# 10. `sys.settrace` line-event parity across all newly copy-propagated constructs
section("sys_settrace")


def test_settrace():
    events = []

    def tracer(frame, event, arg):
        if event in ("call", "line", "return") and frame.f_code.co_name == "traced_fn":
            events.append((event, frame.f_lineno - traced_fn.__code__.co_firstlineno))
        return tracer

    def traced_fn(xs, val, width):
        a = xs
        a.append(9)
        s = a[0:2:1]
        v = val
        w = width
        formatted = f"{v:{w}.1f}"
        if len(s) == 2:
            res = (s[0], s[1], formatted)
        else:
            res = None
        return res

    sys.settrace(tracer)
    try:
        out = traced_fn([1, 2], 4.5, 5)
    finally:
        sys.settrace(None)
    print("traced_out:", out)
    print("traced_events:", events)


test_settrace()
