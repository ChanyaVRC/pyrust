# Drives capi_fixture_lim312 and prints every result. The E2E test runs this
# under PyRust and under CPython 3.12 and requires identical output.
import sys, _imp

sys.path.insert(0, sys.argv[1])
import capi_fixture_lim312 as m

live = getattr(_imp, "_capi_live_proxies", lambda: 0)


def show(label, f, *a, **k):
    try:
        r = f(*a, **k)
    except BaseException as e:
        print(label, "raises", type(e).__name__, e)
    else:
        print(label, ascii(r))


print("module", m.__name__, m.__doc__, m.ANSWER)
print("docs", m.noargs.__name__, m.noargs.__doc__, m.echo.__doc__)
show("noargs", m.noargs)
show("noargs(1)", m.noargs, 1)
show("echo", m.echo, "x")
show("echo(2)", m.echo, 1, 2)
print("echo none", m.echo(None) is None, m.echo((1, "a", b"b")))
lst, dct = [1], {2: 3}
print("echo identity", m.echo(lst) is lst)
show("identity same", m.identity, lst, lst)
show("identity distinct", m.identity, [1], [1])
show("add", m.add, 2, 3)
show("add big", m.add, 2**31 - 1, 1)
show("add 1", m.add, 1)
show("add str", m.add, 1, "x")
show("add float", m.add, 1, 2.5)
show("add kw", m.add, 1, 2, a=3)
show("kw", m.kw, 1, 2)
show("kw a", m.kw, 1, a=2)
show("kw none", m.kw)
show("float_scale", m.float_scale, 1.5, 2)
show("float_scale bool", m.float_scale, 3, True)
show("float_scale str", m.float_scale, "a", 1)
show("float_scale 1", m.float_scale, 1)
show("float_scale kw", m.float_scale, 1, 2, x=3)
show("greet", m.greet, "World")
show("greet utf8", m.greet, "h\u00e9llo \u65e5\u672c")
show("greet int", m.greet, 3)
show("utf8", m.utf8, "h\u00e9llo \u65e5\u672c")
show("utf8 int", m.utf8, 1)
import types
sub = m.make_submodule(types.SimpleNamespace(name="capi_fixture_lim312.sub"))
print("submodule", sub.__name__, sub.sub_answer, sub.ping())
show("rev_bytes", m.rev_bytes, b"abc")
show("rev_bytes empty", m.rev_bytes, b"")
show("rev_bytes long", m.rev_bytes, bytes(range(100)))
show("rev_bytes str", m.rev_bytes, "s")
show("make_pair", m.make_pair, 1, "a")
pair = m.make_pair(lst, dct)
print("make_pair identity", pair[0] is lst, pair[1] is dct)
s = m.singletons()
print("singletons", s, s[0] is None, s[1] is True, s[2] is False, s[3] is NotImplemented)
show("raise_value_error", m.raise_value_error, "boom")
show("raise_value_error int", m.raise_value_error, 5)
try:
    m.raise_value_error("caught")
except ValueError as e:
    print("caught", type(e).__name__, e.args)
show("catch_type_error float", m.catch_type_error, 1.5)
show("catch_type_error int", m.catch_type_error, 3)
show("fetch_restore", m.fetch_restore)
for v in (True, 1, 1.5, "s", b"b", (1,), m, None, [1]):
    print("kind", repr(v)[:12], m.kind(v))
show("bigs", m.bigs)
show("as_long_overflow", m.as_long_overflow, 2**63)
show("as_long_overflow -1", m.as_long_overflow, -1)
show("as_long_overflow True", m.as_long_overflow, True)
print("version", m.version()[:4])
show("module_info", m.module_info)

before = live()
for i in range(1000):
    m.add(100000 + i, 70000)
    m.greet("h\u00e9llo" + str(i))
    m.rev_bytes(b"abcdef" * (i % 50))
    m.make_pair(i + 1000000, "x" * (i % 40))
    m.echo(float(i) + 0.5)
    m.float_scale(i + 0.25, 3)
    m.bigs()
    m.singletons()
    m.kw(i, i + 1, a=i)
    for f, a in ((m.raise_value_error, "m"), (m.as_long_overflow, 2**70), (m.add, 1)):
        try:
            f(a)
        except (ValueError, OverflowError, TypeError):
            pass
    try:
        m.fetch_restore()
    except KeyError:
        pass
print("leaks", live() - before)
