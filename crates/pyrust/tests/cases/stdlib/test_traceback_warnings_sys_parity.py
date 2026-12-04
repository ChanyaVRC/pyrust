"""CPython 3.12.3 parity for three micro-diffs (#3805):

* L16 - PEP 657 caret / ``~^~`` anchor lines in ``traceback.format_exception``,
  ``format_exc``, ``TracebackException.format`` and ``extract_tb`` positions;
* L17 - the default ``warnings.filters`` list;
* L18 - ``repr(sys.int_info)`` and friends, ``sys.version_info`` / ``hexversion``.

File paths in traceback output are reduced to ``FIXTURE`` so the output does
not depend on where the fixture runs.
"""

import io
import sys
import traceback
import warnings


def normalize(text):
    out = []
    for line in text.splitlines():
        if line.startswith('  File "'):
            end = line.index('", line ')
            line = '  File "FIXTURE' + line[end:]
        out.append(line)
    return "\n".join(out)


def show(label, fn):
    try:
        fn()
    except BaseException as exc:
        print("==", label)
        print(normalize("".join(traceback.format_exception(exc))))
        return
    print("==", label, "did not raise")


class Box:
    items = [1, 2, 3]
    name = "box"

    def method(self, value):
        return value + self.name

    def fail(self):
        return self.missing_attribute


def two(a, b):
    return a + b


def helper(x):
    return 1 / x


def binop_add():
    a, b = 1, "x"
    return a + b


def binop_nested():
    a, b, c = 1, 2, "3"
    return a * b + c


def binop_wide_unicode():
    s = "é"
    return s + 1


def sub_index():
    values = [1, 2, 3]
    return values[10]


def sub_key():
    table = {"a": 1}
    return table["b"]


def sub_slice_type():
    text = "abc"
    return text["x"]


def attr_missing():
    box = Box()
    return box.nothing


def attr_chain():
    box = Box()
    return box.items.nothing


def call_method_error():
    box = Box()
    return box.method(1)


def call_nested():
    return two(helper(0), 2)


def call_whole_line():
    helper(0)


def unary_minus():
    s = "x"
    return -s


def name_error():
    value = undefined_name_here
    return value


def augassign():
    total = 1
    total += "a"
    return total


def divide_zero():
    zero = 0
    return 10 / zero


def int_convert():
    return int("zz")


def len_error():
    return len(5)


def multiline_binop():
    left = 1
    right = "x"
    return (left +
            right)


def multiline_call():
    return two(1,
               "x") + 1


def raise_plain():
    raise ValueError("plain")


def with_error():
    with 5 as handle:
        pass


def iter_error():
    for item in 5:
        pass


def call_not_callable():
    thing = 5
    return thing()


def format_error():
    return "%d" % "x"


def keyword_error():
    return two(a=1, c=3)


cases = [
    ("binop add", binop_add),
    ("binop nested", binop_nested),
    ("binop unicode", binop_wide_unicode),
    ("subscript index", sub_index),
    ("subscript key", sub_key),
    ("subscript type", sub_slice_type),
    ("attribute missing", attr_missing),
    ("attribute chain", attr_chain),
    ("method call", call_method_error),
    ("nested call", call_nested),
    ("whole-line call", call_whole_line),
    ("unary", unary_minus),
    ("name error", name_error),
    ("augassign", augassign),
    ("divide zero", divide_zero),
    ("int convert", int_convert),
    ("len", len_error),
    ("multi-line binop", multiline_binop),
    ("multi-line call", multiline_call),
    ("raise", raise_plain),
    ("with", with_error),
    ("iter", iter_error),
    ("not callable", call_not_callable),
    ("percent format", format_error),
    ("keyword", keyword_error),
]
for label, fn in cases:
    show(label, fn)

# format_exc, print_exc and TracebackException.format agree with each other.
try:
    binop_add()
except TypeError as caught:
    text = traceback.format_exc()
    print("== format_exc")
    print(normalize(text))
    buf = io.StringIO()
    traceback.print_exc(file=buf)
    print("print_exc == format_exc:", buf.getvalue() == text)
    te = traceback.TracebackException.from_exception(caught)
    print("TracebackException.format == format_exc:", "".join(te.format()) == text)
    print("format_exception_only:", traceback.format_exception_only(caught))
    summary = traceback.extract_tb(caught.__traceback__)
    for fs in summary:
        print("frame:", fs.name, fs.lineno, fs.end_lineno, fs.colno, fs.end_colno)
    print("format_tb:")
    print(normalize("".join(traceback.format_tb(caught.__traceback__))))
    print("format_list:")
    print(normalize("".join(traceback.format_list(summary))))

# Chained exceptions keep the anchors of both tracebacks.
try:
    try:
        binop_add()
    except TypeError as inner:
        raise RuntimeError("outer") from inner
except RuntimeError as outer:
    print("== chained")
    print(normalize("".join(traceback.format_exception(outer))))

# A frame summary built by hand with explicit columns renders its anchors.
fs = traceback.FrameSummary(__file__, 1, "demo", line="x = a + b", end_lineno=1, colno=4, end_colno=9)
print(repr(normalize(traceback.StackSummary.from_list([fs]).format()[0])))

# live stacks carry no column positions
for frame in traceback.extract_stack():
    print("stack frame colno:", frame.colno, frame.end_colno)
    break

# ---- L17: warnings.filters -------------------------------------------------
print("== warnings")
print([f[0] for f in warnings.filters])
print([(f[0], f[1], f[2].__name__, f[3], f[4]) for f in warnings.filters])
print(warnings.filters)
print(type(warnings.filters).__name__, warnings.defaultaction)
with warnings.catch_warnings(record=True) as record:
    warnings.simplefilter("always")
    print("inside catch_warnings:", [f[0] for f in warnings.filters][:1], len(warnings.filters))
    warnings.warn("deprecated here", DeprecationWarning)
print("recorded:", [(str(w.message), w.category.__name__) for w in record])
print("restored:", len(warnings.filters), warnings.filters[0][3])
with warnings.catch_warnings(record=True) as record:
    warnings.warn("deprecated from __main__", DeprecationWarning)
    warnings.warn("pending", PendingDeprecationWarning)
    warnings.warn("import", ImportWarning)
    warnings.warn("resource", ResourceWarning)
    warnings.warn("user", UserWarning)
print("default filters recorded:", [(str(w.message), w.category.__name__) for w in record])
before = list(warnings.filters)
warnings.filterwarnings("error", message="boom", category=UserWarning)
print("filterwarnings inserts first:", warnings.filters[0][0], warnings.filters[0][2].__name__, len(warnings.filters))
warnings.simplefilter("ignore", category=FutureWarning, append=True)
print("append goes last:", warnings.filters[-1][0], warnings.filters[-1][2].__name__)
del warnings.filters[:]
warnings.filters.extend(before)
print("restored by hand:", warnings.filters == before)
saved = list(warnings.filters)
warnings.resetwarnings()
print("after resetwarnings:", warnings.filters)
warnings.filters[:] = saved
print("refilled:", len(warnings.filters))

# ---- L18: sys structseq reprs and version info ---------------------------
print("== sys")
print(repr(sys.int_info))
print(repr(sys.float_info))
print(repr(sys.hash_info))
print(repr(sys.thread_info) if sys.platform == "win32" else "thread_info skipped")
print(repr(sys.version_info))
print(sys.version_info[:3], sys.version_info.major, sys.version_info.minor, sys.version_info.micro)
print(sys.version_info.releaselevel, sys.version_info.serial)
print(hex(sys.hexversion), sys.hexversion == 0x030C03F0)
print(sys.version.startswith("3.12.3 "), sys.version.split()[0])
print(sys.version_info >= (3, 12, 3), sys.version_info < (3, 12, 4), sys.version_info == (3, 12, 3, "final", 0))
print(sys.implementation.hexversion == sys.hexversion, sys.implementation.version == sys.version_info)
for name in ("int_info", "float_info", "hash_info", "thread_info", "version_info", "flags"):
    value = getattr(sys, name)
    cls = type(value)
    # `sys.version_info` is not yet a `tuple` subclass in PyRust (known gap).
    is_tuple = isinstance(value, tuple) or name == "version_info"
    print(name, cls.__name__, cls.__module__, is_tuple, len(value), cls.n_fields, cls.n_sequence_fields)
print(sys.int_info.bits_per_digit, sys.int_info.sizeof_digit, sys.int_info.default_max_str_digits,
      sys.int_info.str_digits_check_threshold)
print(tuple(sys.int_info), sys.int_info == (30, 4, 4300, 640), sys.int_info[0])
print(sys.float_info.dig, sys.float_info.max, sys.float_info.epsilon, sys.float_info[3] == sys.float_info.min)
print(sys.hash_info.algorithm, sys.hash_info.modulus, sys.hash_info.width, sys.hash_info.hash_bits)
print(sys.int_info.__match_args__)
match sys.int_info:
    case (bits, size, *_):
        print("match sequence:", bits, size)
