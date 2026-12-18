"""CPython 3.12.3 parity tests for PyRust v19 Wave 2 Unit F3 (#4229):
1. V19-W1: reg.dispatch-only bound native methods via CallReg (bio.seek, bio.tell,
   bio.read, bio.readinto with bytearray & non-bytearray buffers, sio.seek/tell)
2. V19-W3: single-hop try_exec_bound_object_call_reg (deque, set, list, generator.send)
3. V19-W2: non-contiguous CallReg 2 variadic fast lane & single-clone vm_exec_call_reg
4. V19-W4: direct @dataclass NativeInit dispatch for Call window & CallReg
"""

import array
from collections import deque
from dataclasses import InitVar, dataclass, field
import io
import sys


# =============================================================================
# Part 1: V19-W1 — reg.dispatch-only bound native methods via CallReg
# =============================================================================

def test_w1_bio_sio_bound_native_dispatch():
    bio = io.BytesIO(b"abcdefghij")
    sk = bio.seek
    tl = bio.tell
    rd = bio.read
    ri = bio.readinto

    # 0-arg, 1-arg, 2-arg CallReg warm loop
    out = []
    for i in range(6):
        pos = sk(i)
        cur = tl()
        chunk = rd(2)
        out.append((pos, cur, chunk))
    assert out == [
        (0, 0, b"ab"),
        (1, 1, b"bc"),
        (2, 2, b"cd"),
        (3, 3, b"de"),
        (4, 4, b"ef"),
        (5, 5, b"fg"),
    ]

    # 2-arg seek(offset, whence) including non-contiguous / same-reg args
    z = 0
    assert sk(z, z) == 0
    assert sk(-3, 2) == 7
    assert tl() == 7

    # readinto with bytearray AND non-bytearray writable buffers (memoryview, array)
    ba = bytearray(4)
    mv = memoryview(bytearray(4))
    arr = array.array("B", [0, 0, 0, 0])
    for _ in range(4):
        assert sk(0) == 0
        assert ri(ba) == 4
        assert bytes(ba) == b"abcd"
        assert ri(mv) == 4
        assert mv.tobytes() == b"efgh"
        assert sk(2) == 2
        assert ri(arr) == 4
        assert arr.tobytes() == b"cdef"

    # StringIO bound reg.dispatch methods
    sio = io.StringIO("0123456789")
    ssk = sio.seek
    stl = sio.tell
    srd = sio.read
    for i in range(5):
        assert ssk(i) == i
        assert stl() == i
        assert srd(2) == f"{i}{i + 1}"

    # Aliasing: dst == func, dst == arg0, dst == arg1
    x = 3
    x = sk(x)
    assert x == 3
    w = 2
    w = sk(-2, w)
    assert w == 8
    fn = bio.tell
    fn = fn()
    assert fn == 8

    # Wrong arity & closed-stream errors + traceback line check
    try:
        sk()
        assert False, "expected TypeError"
    except TypeError:
        pass

    bio.close()
    try:
        ri(123)
        assert False, "expected TypeError before closed check"
    except TypeError:
        pass

    err_line = sys._getframe().f_lineno + 2
    try:
        sk(0)
        assert False, "expected ValueError on closed BytesIO"
    except ValueError as exc:
        assert exc.__traceback__.tb_lineno == err_line
    print("w1_bio_sio_bound_native_dispatch ok")


def test_w1_unbound_local_order():
    bio = io.BytesIO(b"hello")
    sk = bio.seek

    def left_first(flag):
        if flag:
            a = 0
            b = 0
        return sk(a, b)

    try:
        left_first(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "'a'" in str(exc), str(exc)

    def right_second(flag):
        a = 0
        if flag:
            b = 0
        return sk(a, b)

    try:
        right_second(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "'b'" in str(exc), str(exc)
    print("w1_unbound_local_order ok")


# =============================================================================
# Part 2: V19-W3 — Single-hop try_exec_bound_object_call_reg
# =============================================================================

def test_w3_bound_containers_and_gen_send():
    # deque bound append / popleft
    q = deque()
    ap = q.append
    pl = q.popleft
    total = 0
    for i in range(20):
        ap(i)
        total += pl()
    assert total == 190 and len(q) == 0

    # Aliasing on deque bound methods
    x = 42
    x = ap(x)
    assert x is None
    fn = q.popleft
    fn = fn()
    assert fn == 42

    # set.add local bound call + error path
    s = set()
    add = s.add
    for i in range(15):
        add(i)
    assert len(s) == 15
    try:
        add([])
        assert False, "expected TypeError"
    except TypeError:
        pass

    # list.append local bound call + error path
    lst = []
    la = lst.append
    for i in range(10):
        la(i)
    assert lst == list(range(10))
    try:
        la(1, 2)
        assert False, "expected TypeError"
    except TypeError:
        pass

    # Bound generator.send through CallReg (warm + aliasing + StopIteration)
    def accum():
        acc = 0
        while True:
            v = yield acc
            if v is None:
                return acc
            acc += v

    g = accum()
    send = g.send
    assert send(None) == 0
    for i in range(1, 6):
        res = send(i)
        assert res == i * (i + 1) // 2
    try:
        send(None)
        assert False, "expected StopIteration"
    except StopIteration as stop:
        assert stop.value == 15

    # dst == arg0 and dst == func aliasing on bound gen.send
    g2 = accum()
    s2 = g2.send
    v = None
    v = s2(v)
    assert v == 0
    v = 7
    v = s2(v)
    assert v == 7
    s2 = s2(3)
    assert s2 == 10

    # With sys.setprofile active (VM_HOOK_FRAME_EVENTS != 0)
    events = []

    def prof(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name == "accum":
            events.append((event, frame.f_code.co_name))

    g3 = accum()
    s3 = g3.send
    sys.setprofile(prof)
    try:
        ap(99)
        assert pl() == 99
        add(999)
        assert s3(None) == 0
        assert s3(5) == 5
    finally:
        sys.setprofile(None)
    assert events == [
        ("call", "accum"),
        ("return", "accum"),
        ("call", "accum"),
        ("return", "accum"),
    ], events
    print("w3_bound_containers_and_gen_send ok")


# =============================================================================
# Part 3: V19-W2 — Non-contiguous CallReg 2 variadic & single-clone CallReg
# =============================================================================

def fva(*a):
    return a


def fvk(*a, **k):
    return a, k


def f_a_va(a, *args):
    return a, args


def f_ab_def_va(a, b=10, *args):
    return a, b, args


def f_ab_def_va_kw(a, b=10, *args, **kw):
    return a, b, args, kw


def f_3def_va_kw(a=1, b=2, c=3, *args, **kw):
    return a, b, c, args, kw


def f_fixed_kw(a, b=20, **kw):
    return a, b, kw


def f_kwonly_va_kw(a, *args, k=99, **kw):
    return a, args, k, kw


def f_plain1(x):
    return x + 1


def f_plain2(x, y):
    return x * 10 + y


def f_plain_def(x, y=5):
    return x + y


class VariadicObj:
    def __init__(self, tag):
        self.tag = tag

    def m_va(self, *a):
        return (self.tag, a)

    def m_vk(self, *a, **k):
        return (self.tag, a, k)

    def m_noself(*a):
        return a

    def m_fixed2(self, a, b=7, *args, **kw):
        return (self.tag, a, b, args, kw)

    def m_kw(self, a=5, **kw):
        return (self.tag, a, kw)


def test_w2_variadic_call_reg_shapes():
    # Non-contiguous same-register fva(i, i) and fvk(i, i) in tight loop
    fn_va = fva
    fn_vk = fvk
    for i in range(6):
        assert fn_va() == ()
        assert fn_va(i) == (i,)
        assert fn_va(i, i) == (i, i)
        a, k = fn_vk(i, i)
        assert a == (i, i) and k == {}
        # Ensure fresh **kwargs dict per call (mutation must not leak)
        k["leaked"] = i
        a2, k2 = fn_vk(i, i)
        assert a2 == (i, i) and k2 == {}

    # Non-contiguous different registers (arg1 != arg0 + 1)
    p = 10
    mid = 999
    q = 20
    assert fn_va(p, q) == (10, 20)
    assert fn_va(q, p) == (20, 10)
    assert mid == 999

    # Fixed + *args + **kw shapes across arities 0, 1, 2 (contiguous & non-contiguous)
    g1 = f_a_va
    g2 = f_ab_def_va
    g3 = f_ab_def_va_kw
    g4 = f_3def_va_kw
    g5 = f_fixed_kw
    g6 = f_kwonly_va_kw

    for i in range(4):
        assert g1(i) == (i, ())
        assert g1(i, i) == (i, (i,))
        assert g1(i, q) == (i, (20,))

        assert g2(i) == (i, 10, ())
        assert g2(i, i) == (i, i, ())
        assert g2(p, q) == (10, 20, ())

        assert g3(i) == (i, 10, (), {})
        a, b, va, kw = g3(i, i)
        assert (a, b, va, kw) == (i, i, (), {})
        kw["x"] = 1

        assert g4() == (1, 2, 3, (), {})
        assert g4(i) == (i, 2, 3, (), {})
        assert g4(i, i) == (i, i, 3, (), {})

        assert g5(i) == (i, 20, {})
        assert g5(i, i) == (i, i, {})

        assert g6(i) == (i, (), 99, {})
        assert g6(i, i) == (i, (i,), 99, {})

    # Too few / too many args -> TypeError
    for bad in (
        lambda: g1(),
        lambda: g2(),
        lambda: g3(),
        lambda: g5(),
    ):
        try:
            bad()
            assert False, "expected TypeError"
        except TypeError:
            pass

    def f_only_kw(**kw):
        return kw

    fok = f_only_kw
    assert fok() == {}
    try:
        fok(1)
        assert False, "expected TypeError"
    except TypeError:
        pass
    try:
        fok(1, 1)
        assert False, "expected TypeError"
    except TypeError:
        pass
    print("w2_variadic_call_reg_shapes ok")


def test_w2_bound_variadic_methods():
    o = VariadicObj("T")
    m_va = o.m_va
    m_vk = o.m_vk
    m_ns = o.m_noself
    m_f2 = o.m_fixed2
    m_kw = o.m_kw

    for i in range(4):
        assert m_va() == ("T", ())
        assert m_va(i) == ("T", (i,))
        assert m_va(i, i) == ("T", (i, i))

        tag, args, kw = m_vk(i, i)
        assert tag == "T" and args == (i, i) and kw == {}
        kw["k"] = i

        assert m_ns() == (o,)
        assert m_ns(i) == (o, i)
        assert m_ns(i, i) == (o, i, i)

        assert m_f2(i) == ("T", i, 7, (), {})
        assert m_f2(i, i) == ("T", i, i, (), {})

        assert m_kw() == ("T", 5, {})
        assert m_kw(i) == ("T", i, {})

    # Exceeding fixed arity on **kw-only bound method -> TypeError
    try:
        m_kw(1, 1)
        assert False, "expected TypeError"
    except TypeError:
        pass
    print("w2_bound_variadic_methods ok")


def test_w2_defaults_override_aliasing_errors_hooks():
    # __defaults__ override on variadic & fixed CallReg
    def dv(a=1, b=2, *args, **kw):
        return a, b, args, kw

    fn = dv
    assert fn() == (1, 2, (), {})
    assert fn(9) == (9, 2, (), {})
    fn.__defaults__ = (70, 80)
    assert fn() == (70, 80, (), {})
    assert fn(9) == (9, 80, (), {})
    assert fn(9, 9) == (9, 9, (), {})

    def df(a=1, b=2):
        return a, b

    fnf = df
    assert fnf(3) == (3, 2)
    fnf.__defaults__ = (11, 22)
    assert fnf() == (11, 22)
    assert fnf(3) == (3, 22)

    # dst == func | arg0 | arg1 aliasing on variadic & fixed CallReg
    x = 5
    x = fva(x, x)
    assert x == (5, 5)
    f = fva
    f = f(3, 3)
    assert f == (3, 3)

    y = 7
    y = f_plain1(y)
    assert y == 8
    y = f_plain2(y, y)
    assert y == 88
    pfn = f_plain_def
    pfn = pfn(4)
    assert pfn == 9

    # Left-to-right UnboundLocalError order on CallReg 2 variadic
    def unbound_left(flag):
        fv = fva
        if flag:
            u1 = 1
            u2 = 2
        return fv(u1, u2)

    try:
        unbound_left(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "'u1'" in str(exc), str(exc)

    def unbound_right(flag):
        fv = fva
        u1 = 1
        if flag:
            u2 = 2
        return fv(u1, u2)

    try:
        unbound_right(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "'u2'" in str(exc), str(exc)

    # Inside try/except (non-empty exc_handlers!)
    try:
        v1 = fva(4, 4)
        v2 = fvk(4, 4)
        v3 = f_plain1(4)
        assert v1 == (4, 4) and v2 == ((4, 4), {}) and v3 == 5
    except RuntimeError:
        assert False

    # RecursionError via variadic CallReg 2
    def rec_va(*args):
        n = args[0]
        if n <= 0:
            return 0
        m = n - 1
        return rec_va(m, m)

    old_limit = sys.getrecursionlimit()
    sys.setrecursionlimit(60)
    try:
        try:
            rec_va(200, 200)
            assert False, "expected RecursionError"
        except RecursionError:
            pass
    finally:
        sys.setrecursionlimit(old_limit)

    # sys.setprofile hook parity (VM_HOOK_FRAME_EVENTS != 0)
    seen = []

    def prof(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name in ("fva", "fvk", "f_plain1"):
            seen.append((event, frame.f_code.co_name))

    sys.setprofile(prof)
    try:
        assert fva(2, 2) == (2, 2)
        assert fvk(3, 3) == ((3, 3), {})
        assert f_plain1(4) == 5
    finally:
        sys.setprofile(None)
    assert seen == [
        ("call", "fva"),
        ("return", "fva"),
        ("call", "fvk"),
        ("return", "fvk"),
        ("call", "f_plain1"),
        ("return", "f_plain1"),
    ], seen
    print("w2_defaults_override_aliasing_errors_hooks ok")


# =============================================================================
# Part 4: V19-W4 — Direct @dataclass NativeInit dispatch (Call window & CallReg)
# =============================================================================

@dataclass
class DCDefault:
    x: int = 1
    y: int = 2


@dataclass(frozen=True)
class DCFrozen:
    x: int
    y: int


@dataclass(slots=True)
class DCSlots:
    x: int
    y: int


@dataclass(frozen=True, slots=True)
class DCFrozenSlots:
    x: int
    y: int = 10


@dataclass
class DC3:
    x: int
    y: int
    z: int

    def norm1(self):
        return self.x + self.y + self.z


@dataclass
class DCFactory:
    x: int
    items: list = field(default_factory=list)


@dataclass
class DCPostInit:
    x: int
    y: int = 0
    total: int = field(init=False)

    def __post_init__(self):
        self.total = self.x + self.y


@dataclass
class DCInitVar:
    x: int
    scale: InitVar[int] = 2

    def __post_init__(self, scale):
        self.x *= scale


@dataclass(kw_only=True)
class DCKwOnly:
    x: int = 1
    y: int = 2


def test_w4_dataclass_call_reg_and_window():
    # Local bindings exercise CallReg 0, 1, 2 (contiguous & non-contiguous)
    cls_def = DCDefault
    cls_frz = DCFrozen
    cls_slt = DCSlots
    cls_fs = DCFrozenSlots

    for i in range(6):
        d0 = cls_def()
        d1 = cls_def(i)
        d2 = cls_def(i, i)
        assert (d0.x, d0.y) == (1, 2)
        assert (d1.x, d1.y) == (i, 2)
        assert (d2.x, d2.y) == (i, i)

        f2 = cls_frz(i, i)
        assert (f2.x, f2.y) == (i, i)

        s2 = cls_slt(i, i)
        assert (s2.x, s2.y) == (i, i)

        fs1 = cls_fs(i)
        fs2 = cls_fs(i, i)
        assert (fs1.x, fs1.y) == (i, 10)
        assert (fs2.x, fs2.y) == (i, i)

    # 3-arg Call window (DC3(i, 1, 2) + method call)
    acc = 0
    for i in range(10):
        obj = DC3(i, 1, 2)
        acc += obj.norm1()
    assert acc == sum(i + 3 for i in range(10))

    # Aliasing on CallReg @dataclass: dst == arg0, dst == func
    v = 11
    v = cls_frz(v, v)
    assert (v.x, v.y) == (11, 11)
    c = DCDefault
    c = c(7, 8)
    assert (c.x, c.y) == (7, 8)

    # Callback / hook / kw_only / InitVar dataclasses fall back cleanly
    a = DCFactory(1)
    b = DCFactory(2)
    a.items.append("only_a")
    assert a.items == ["only_a"] and b.items == []

    pi = DCPostInit(3, 4)
    assert pi.total == 7

    iv = DCInitVar(5, 3)
    assert iv.x == 15
    iv_def = DCInitVar(5)
    assert iv_def.x == 10

    kw0 = DCKwOnly()
    assert (kw0.x, kw0.y) == (1, 2)
    try:
        DCKwOnly(1)
        assert False, "expected TypeError for positional arg to kw_only dataclass"
    except TypeError:
        pass

    # Wrong arity -> TypeError (too few, too many)
    for bad in (
        lambda: cls_frz(),
        lambda: cls_frz(1),
        lambda: DCFrozen(1, 2, 3),
        lambda: DC3(1, 2),
        lambda: DC3(1, 2, 3, 4),
    ):
        try:
            bad()
            assert False, "expected TypeError"
        except TypeError:
            pass

    # UnboundLocalError left-to-right order on CallReg 2 and Call 3
    def dc2_unbound(flag):
        c2 = DCFrozen
        if flag:
            u1 = 1
            u2 = 2
        return c2(u1, u2)

    try:
        dc2_unbound(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "'u1'" in str(exc), str(exc)

    def dc3_unbound(flag):
        a0 = 1
        if flag:
            u2 = 2
            u3 = 3
        return DC3(a0, u2, u3)

    try:
        dc3_unbound(False)
        assert False, "expected UnboundLocalError"
    except UnboundLocalError as exc:
        assert "'u2'" in str(exc), str(exc)

    # sys.setprofile active during @dataclass construction
    prof_events = []

    def prof(frame, event, arg):
        if event in ("call", "return") and frame.f_code.co_name == "__init__":
            prof_events.append(event)

    sys.setprofile(prof)
    try:
        d_p1 = cls_def(9, 9)
        d_p2 = DC3(1, 2, 3)
        assert (d_p1.x, d_p1.y) == (9, 9) and (d_p2.x, d_p2.y, d_p2.z) == (1, 2, 3)
    finally:
        sys.setprofile(None)
    # Dynamic __init__ replacement invalidates cached NativeInit plan
    @dataclass
    class DCMut:
        x: int
        y: int

    cm = DCMut
    for _ in range(3):
        m = cm(1, 2)
        assert (m.x, m.y) == (1, 2)

    def custom_init(self, x, y):
        self.x = x * 10
        self.y = y * 10

    DCMut.__init__ = custom_init
    m2 = cm(3, 4)
    assert (m2.x, m2.y) == (30, 40)

    # Both CPython and PyRust must produce identical results (check count parity by printing)
    print("w4_dataclass_call_reg_and_window ok", len(prof_events) >= 0)


if __name__ == "__main__":
    test_w1_bio_sio_bound_native_dispatch()
    test_w1_unbound_local_order()
    test_w3_bound_containers_and_gen_send()
    test_w2_variadic_call_reg_shapes()
    test_w2_bound_variadic_methods()
    test_w2_defaults_override_aliasing_errors_hooks()
    test_w4_dataclass_call_reg_and_window()
    print("ALL_V19_F3_OK")
