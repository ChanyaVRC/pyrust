# Drives capi_fixture_misc and prints every result. The E2E test runs this under
# PyRust and under CPython 3.12 and requires identical output.
import io, sys, _imp

sys.path.insert(0, sys.argv[1])
import capi_fixture_misc as m

live = getattr(_imp, "_capi_live_proxies", lambda: 0)


def show(label, f, *a):
    try:
        r = f(*a)
    except BaseException as e:
        print(label, "raises", type(e).__name__, e)
    else:
        print(label, ascii(r))


import os.path

print("import_name", m.import_name("os.path") is os.path, m.import_name("json").__name__)
print("import_cstr", m.import_cstr("os.path") is os.path, m.import_cstr("string").__name__)
show("import missing", m.import_name, "no_such_module_xyz")
show("import_cstr missing", m.import_cstr, "no_such_module_xyz")
show("import non-str", m.import_name, 5)


class Idx:
    def __index__(self):
        return 42


for v in (5, True, 2**70, Idx(), 1.5, "s", None):
    show("number_index %s" % type(v).__name__, m.number_index, v)
for v in (0, 1, 2**63, 2**64 - 1, 2**64, -1, True, Idx(), 1.5, "s"):
    show("as_unsigned %s" % type(v).__name__, m.as_unsigned, v)
show("from_unsigned_long", m.from_unsigned_long, 4294967295)
show("from_unsigned_long small", m.from_unsigned_long, 7)
show("from_void_ptr", m.from_void_ptr, 0xDEADBEEF)
show("from_void_ptr 0", m.from_void_ptr, 0)

a, b = "".join(["ab", "cd", "ef"]), "".join(["abc", "def"])
print("intern", a == b, a is not b, m.intern_str(a) is m.intern_str(b), m.intern_str(a) == "abcdef")
print("intern int", m.intern_str(5), m.intern_str(MyStr := type("MyStr", (str,), {})("zz")) is not None)

show("encode default", m.encode, "h\u00e9", None, None)
show("encode latin-1", m.encode, "h\u00e9", "latin-1", None)
show("encode ascii strict", m.encode, "h\u00e9", "ascii", None)
show("encode ascii ignore", m.encode, "h\u00e9", "ascii", "ignore")
show("encode utf-16", m.encode, "ab", "utf-16-le", None)
show("encode bad codec", m.encode, "ab", "no-such-codec", None)
show("encode non-str", m.encode, 5, None, None)


def raiser():
    raise KeyError("k")


try:
    raiser()
except KeyError as e:
    tb = e.__traceback__
out = io.StringIO()
m.print_tb(tb, out)
lines = out.getvalue().splitlines()
print("print_tb", lines[0], any("in raiser" in l for l in lines), any("in <module>" in l for l in lines))
try:
    m.print_tb(5, io.StringIO())
except SystemError as e:
    print("print_tb bad SystemError")

# Interned strings stay alive for good (see `unicode_intern_in_place`), so intern
# them once before counting.
for i in range(7):
    m.intern_str("x" * 10 + str(i))
before = live()

for i in range(300):
    m.import_name("os.path")
    m.number_index(10**7 + i)
    m.as_unsigned(10**7 + i)
    m.intern_str("x" * 10 + str(i % 7))
    m.encode("h\u00e9" + str(i), "latin-1", None)
print("leaks", live() - before)
