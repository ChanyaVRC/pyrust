# Parity fixture for ChanyaVRC/pyrust#4208 (PyRust v17 Wave 3 Unit D5):
# - POOL_USER_FUNCTION TLS pool & single-borrow exec_make_function
# - Hot IterState::StrAsciiIndexed using Value::string_ascii_byte(u8)
# - Bound-method & trampoline return fast-path trim
import gc
import sys
import types
import weakref

# 1. def_in_loop / lambda_in_loop / make_func_defaults / def_annotated_in_loop
#    Verify distinct identities while live and zero state leakage across recycling.
live_defs = []
live_lambdas = []
for i in range(120):
    def f(x, y=i, *, z=i + 1):
        """original doc"""
        return x + y + z

    lam = lambda v, k=i: v * 2 + k
    live_defs.append(f)
    live_lambdas.append(lam)

assert len({id(fn) for fn in live_defs}) == 120
assert len({id(fn) for fn in live_lambdas}) == 120
for idx in range(1, 120):
    assert live_defs[idx - 1] is not live_defs[idx]
    assert live_lambdas[idx - 1] is not live_lambdas[idx]
assert [fn(1) for fn in live_defs[:5]] == [2, 4, 6, 8, 10]
assert [fn(3) for fn in live_lambdas[:5]] == [6, 7, 8, 9, 10]
live_defs.clear()
live_lambdas.clear()

# Recycle stress: mutate every attribute/override/annotation/dict on each function,
# drop it (so it parks in POOL_USER_FUNCTION), then verify the next created function
# starts completely clean with zero leaked state.
for i in range(150):
    a, b, c = i, i + 1, i + 2

    def rec(p: int = i, *, q: str = f"k{i}") -> int:
        """fresh doc"""
        return p + a + b + c + len(q)

    assert rec.__name__ == "rec"
    assert rec.__qualname__ == "rec"
    assert rec.__doc__ == "fresh doc"
    assert rec.__module__ == __name__
    assert rec.__defaults__ == (i,)
    assert rec.__kwdefaults__ == {"q": f"k{i}"}
    assert rec.__annotations__ == {"p": int, "q": str, "return": int}
    assert rec.__dict__ == {}
    assert rec() == i + i + (i + 1) + (i + 2) + len(f"k{i}")

    # Mutate all mutable slots before releasing to the pool
    rec.__name__ = f"mut_{i}"
    rec.__qualname__ = f"mut_q_{i}"
    rec.__doc__ = f"mut_doc_{i}"
    rec.__module__ = f"mut_mod_{i}"
    rec.__defaults__ = (999,)
    rec.__kwdefaults__ = {"q": "mutated"}
    rec.__annotations__["extra"] = i
    rec.custom_attr = [i]
    assert rec() == 999 + i + (i + 1) + (i + 2) + len("mutated")
    del rec

print("recycle_zero_leak_ok: 150")

# Fresh monotonic fn_id prevents CallMemo aliasing across recycled pure functions.
memo_results = []
for offset in range(60):
    def pure_add(n):
        return n + offset

    memo_results.append((pure_add(10), pure_add(10)))
    del pure_add

assert memo_results[:5] == [(10, 10), (11, 11), (12, 12), (13, 13), (14, 14)]
assert memo_results[-1] == (69, 69)
print("memo_no_alias_ok:", len(memo_results))

# Single-borrow exec_make_function: __name__ and custom __builtins__ capture + cache invalidation
ns = {"__name__": "custom.mod", "__builtins__": {"len": lambda x: 777}}
exec("def g(): return len([1, 2])\n", ns)
g1 = ns["g"]
assert g1.__module__ == "custom.mod"
assert g1() == 777
ns["__name__"] = "updated.mod"
ns["__builtins__"] = {"len": lambda x: 888}
exec("def g2(): return len([1, 2])\n", ns)
g2 = ns["g2"]
assert g2.__module__ == "updated.mod"
assert g2() == 888
ns_no_name = {}
exec("def g3(): return 1\n", ns_no_name)
assert ns_no_name["g3"].__module__ is None
print("env_capture_ok:", g1.__module__, g2.__module__, ns_no_name["g3"].__module__)

# 2. Weakrefs to inner functions must die cleanly and NEVER resurrect on recycle
wr_callbacks = []
dead_refs = []
for i in range(80):
    def wf(x=i):
        return x

    ref = weakref.ref(wf, lambda r, idx=i: wr_callbacks.append(idx))
    assert ref() is wf
    del wf
    assert ref() is None
    dead_refs.append(ref)

# Create more functions to churn POOL_USER_FUNCTION; every earlier weakref must stay dead
churn = []
for i in range(80):
    def churn_fn(x=i):
        return x

    churn.append(churn_fn)
assert all(r() is None for r in dead_refs)
assert len(wr_callbacks) == 80
assert wr_callbacks[0] == 0 and wr_callbacks[-1] == 79
churn.clear()
print("weakref_no_resurrect_ok:", len(dead_refs), len(wr_callbacks))

# 3. GC cycles involving inner functions, closures, defaults, annotations, and __dict__
gc.collect()
cycle_refs = []
for i in range(40):
    def make_cycle(k):
        holder = []

        def inner(d=holder):
            return holder, k

        inner.self_ref = inner
        inner.__annotations__ = {"self": inner}
        holder.append(inner)
        return weakref.ref(inner)

    cycle_refs.append(make_cycle(i))

collected = gc.collect()
assert all(r() is None for r in cycle_refs)
print("gc_cycle_reclaimed_ok:", len(cycle_refs), collected >= 0)

# 4. Hot IterState::StrAsciiIndexed + non-ASCII UTF-8 / BMP / emoji str iteration
assert list("") == []
assert list("a") == ["a"]
assert list("hello\x00\x7f") == ["h", "e", "l", "l", "o", "\x00", "\x7f"]

all_ascii = "".join(chr(i) for i in range(128))
collected_ascii = []
for ch in all_ascii:
    collected_ascii.append(ch)
assert len(collected_ascii) == 128
assert "".join(collected_ascii) == all_ascii
assert [ord(c) for c in collected_ascii] == list(range(128))

# 10k ASCII string pass + nested ASCII iteration + break/continue
big_ascii = ("abcdefghij" * 1000)
ascii_count = 0
last_ch = ""
for ch in big_ascii:
    ascii_count += 1
    last_ch = ch
assert ascii_count == 10000 and last_ch == "j"

pairs = []
for a in "abc":
    for b in "123":
        if b == "2":
            continue
        pairs.append(a + b)
        if a == "b" and b == "3":
            break
assert pairs == ["a1", "a3", "b1", "b3", "c1", "c3"]

# Non-ASCII: Latin-1, BMP, emoji / astral codepoints
non_ascii_cases = [
    "caf\u00e9",
    "\u3042\u3044\u3046\u3048\u304a",
    "a\U0001f389b\U0001f680c",
    "\u007f\u0080\u07ff\u0800\uffff\U00010000\U0010ffff",
]
for s in non_ascii_cases:
    chars = []
    for ch in s:
        assert len(ch) == 1
        chars.append(ch)
    assert "".join(chars) == s
    assert [ord(c) for c in chars] == [ord(c) for c in list(s)]
print("str_iter_ok:", ascii_count, len(non_ascii_cases))

# 5. Bound method calls & trampoline trim
class Counter:
    def __init__(self, base):
        self.base = base

    def zero(self):
        return self.base

    def add(self, x, y=10):
        return self.base + x + y

    def varargs(self, *args):
        return self.base + sum(args)

    def varkw(self, a, **kw):
        return self.base + a + sum(kw.values())

    def loop_sum(self, n):
        total = self.base
        for i in range(n):
            total += i
        return total

    def fact(self, n):
        if n <= 1:
            return 1
        return n * self.fact(n - 1)

    def boom(self, n):
        if n == 0:
            raise ValueError("tramp_boom")
        return self.boom(n - 1)

    def inspect_frame(self):
        local_val = self.base + 5
        f = sys._getframe(0)
        return f.f_locals["local_val"]

    def __add__(self, other):
        if isinstance(other, Counter):
            return Counter(self.base + other.base)
        return NotImplemented


c = Counter(7)
m0 = c.zero
total0 = 0
for _ in range(500):
    total0 += m0()
assert total0 == 3500

m_add = c.add
assert m_add(3) == 20
assert m_add(3, 4) == 14
assert c.varargs(1, 2, 3) == 13
assert c.varkw(2, x=3, y=4) == 16
assert c.loop_sum(10) == 7 + 45
assert c.fact(6) == 720
assert c.inspect_frame() == 12
assert (Counter(3) + Counter(4)).base == 7

# Binary dunder NotImplemented fallback
class RightAdd:
    def __radd__(self, other):
        return ("radd", other.base)


assert Counter(9) + RightAdd() == ("radd", 9)

# Exception unwinding through trampolined bound-method frames
try:
    c.boom(5)
    assert False, "expected ValueError"
except ValueError as exc:
    assert str(exc) == "tramp_boom"

# Cross-module trampolined bound-method call (`saved_env != None`)
other_mod = types.ModuleType("v17_d5_other_mod")
exec(
    "OFFSET = 100\n"
    "class Remote:\n"
    "    def __init__(self, v): self.v = v\n"
    "    def get(self): return self.v + OFFSET\n",
    other_mod.__dict__,
)
rem = other_mod.Remote(23)
rem_get = rem.get
assert rem_get() == 123

# Trampolined calls inside a driven generator (`gen_drive_stack` + `tramp_stack`)
def gen_with_bm(bound_fn):
    for k in range(4):
        yield bound_fn() + k


assert list(gen_with_bm(m0)) == [7, 8, 9, 10]

# User-defined iterator `__next__` (`TRAMP_DST_FOR_ITER_NEXT`)
class Countdown:
    def __init__(self, n):
        self.n = n

    def __iter__(self):
        return self

    def __next__(self):
        if self.n <= 0:
            raise StopIteration
        self.n -= 1
        return self.n


assert list(Countdown(5)) == [4, 3, 2, 1, 0]

# sys.settrace / sys.setprofile / sys.monitoring hook parity on bound methods
trace_events = []
def tracer(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name == "zero":
        trace_events.append(event)
    return tracer


sys.settrace(tracer)
try:
    assert m0() == 7
    assert m0() == 7
finally:
    sys.settrace(None)
assert trace_events == ["call", "return", "call", "return"]

prof_events = []
def profiler(frame, event, arg):
    if event in ("call", "return") and frame.f_code.co_name == "zero":
        prof_events.append(event)


sys.setprofile(profiler)
try:
    assert m0() == 7
finally:
    sys.setprofile(None)
assert prof_events == ["call", "return"]

mon = sys.monitoring
tool_id = mon.DEBUGGER_ID
mon_events = []
mon.use_tool_id(tool_id, "v17_d5_test")
try:
    mon.register_callback(
        tool_id,
        mon.events.PY_START,
        lambda code, off: mon_events.append(("start", code.co_name))
        if code.co_name == "zero"
        else None,
    )
    mon.register_callback(
        tool_id,
        mon.events.PY_RETURN,
        lambda code, off, val: mon_events.append(("ret", code.co_name, val))
        if code.co_name == "zero"
        else None,
    )
    mon.set_events(tool_id, mon.events.PY_START | mon.events.PY_RETURN)
    assert m0() == 7
finally:
    mon.set_events(tool_id, 0)
    mon.register_callback(tool_id, mon.events.PY_START, None)
    mon.register_callback(tool_id, mon.events.PY_RETURN, None)
    mon.free_tool_id(tool_id)
assert mon_events == [("start", "zero"), ("ret", "zero", 7)]

print("trampoline_and_hooks_ok:", total0, rem_get(), len(trace_events), len(mon_events))
