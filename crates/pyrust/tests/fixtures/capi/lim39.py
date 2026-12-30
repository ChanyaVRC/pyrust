# Drives capi_fixture_lim39 (loaded through an explicit ExtensionFileLoader) and
# prints every result; the E2E test requires PyRust and CPython 3.12 to agree.
import sys, _imp, importlib.machinery, importlib.util

path = sys.argv[1]
name = "capi_fixture_lim39"
loader = importlib.machinery.ExtensionFileLoader(name, path)
spec = importlib.util.spec_from_file_location(name, path, loader=loader)
m = importlib.util.module_from_spec(spec)
sys.modules[name] = m
spec.loader.exec_module(m)

live = getattr(_imp, "_capi_live_proxies", lambda: 0)


def show(label, f, *a, **k):
    try:
        r = f(*a, **k)
    except BaseException as e:
        print(label, "raises", type(e).__name__, e)
    else:
        print(label, ascii(r))


print("module", m.__name__, m.__doc__, m.__file__ == path, m.__spec__.name)
for v in (5, True, 2**70, "x", None, 1.5):
    print("types", repr(v), m.type_is_long(v), m.type_is_str(v))
for v in (None, [1, 2], 10**30, object()):
    print("refcount_delta", repr(v)[:12], m.refcount_delta(v))
show("singleton_refcounts_stable", m.singleton_refcounts_stable)
show("late", m.late)
show("late again", m.late)
print("late attr", m.LATE)
show("churn", m.churn, 1000)
show("ones", m.ones, 5)
show("ones 0", m.ones, 0)
show("tuple_errors", m.tuple_errors)
show("fail", m.fail, "x")
show("fail tuple", m.fail, ("a", 1))
show("fail none", m.fail, None)
for v in (("a", 1), "a", None, 5):
    try:
        m.fail(v)
    except TypeError as e:
        print("fail args", ascii(e.args))  # a tuple value is the argument list

show("containers", m.containers)
for v in ([1, 2], "abc", {"k": 1}, (), 7, None):
    show("protocols", m.protocols, v)
show("call_with", m.call_with, max, (3, 9, 4))
show("call_with noargs", m.call_with, lambda: "none", None)
show("call_with list", m.call_with, len, [1])
show("call_with raises", m.call_with, int, ("x",))


def cb(n):
    return m.recurse(cb, n)


def cb_raise(n):
    if n == 0:
        raise ValueError("deep")
    return m.recurse(cb_raise, n)


show("recurse", m.recurse, cb, 64)
show("recurse raises", m.recurse, cb_raise, 64)
show("recurse after", m.recurse, cb, 3)
show("total", m.total, [1, 2, 3])
show("total gen", m.total, (i * i for i in range(5)))
show("total str", m.total, ["a"])
show("total int", m.total, 5)

before = live()
m.leak_one()
# CPython has no counter (`live` is the constant 0 there).
print("counter sees a deliberate leak", live() - before == (1 if hasattr(_imp, "_capi_live_proxies") else 0))
before = live()
for i in range(1000):
    m.churn(3)
    m.late()
    m.ones(i % 10)
    m.tuple_errors()
    m.type_is_long(i + 10**12)
    m.refcount_delta([i])
    m.containers()
    m.protocols([i, "x"])
    m.call_with(max, (i, 3))
    m.recurse(cb, 8)
    m.total((j for j in range(5)))
    try:
        m.recurse(cb_raise, 8)
    except ValueError:
        pass
    try:
        m.fail("e" + str(i))
    except TypeError:
        pass
print("leaks", live() - before)
