# Differential CPython 3.12.3 parity test for issue #3974 (U50):
# Native _pyio, _pydecimal, _pydatetime, _py_abc, and _pylong reference modules.

import abc
import decimal
import os
import sys
import tempfile

import _py_abc
import _pydatetime
import _pydecimal
import _pyio
import _pylong

# ── 1. _pyio ─────────────────────────────────────────────────────────────────

print(
    "pyio_meta:",
    _pyio.__name__,
    _pyio.__spec__.name,
    sys.modules["_pyio"] is _pyio,
    _pyio.DEFAULT_BUFFER_SIZE,
    _pyio.SEEK_SET,
    _pyio.SEEK_CUR,
    _pyio.SEEK_END,
    {0, 1, 2}.issubset(_pyio.valid_seek_flags),
)
print("pyio_all:", _pyio.__all__)
print("pyio_all_present:", all(hasattr(_pyio, name) for name in _pyio.__all__))
print(
    "pyio_hierarchy:",
    _pyio.BlockingIOError is BlockingIOError,
    issubclass(_pyio.UnsupportedOperation, OSError),
    issubclass(_pyio.UnsupportedOperation, ValueError),
    issubclass(_pyio.RawIOBase, _pyio.IOBase),
    issubclass(_pyio.BufferedIOBase, _pyio.IOBase),
    issubclass(_pyio.TextIOBase, _pyio.IOBase),
    issubclass(_pyio.FileIO, _pyio.RawIOBase),
    issubclass(_pyio.BytesIO, _pyio.BufferedIOBase),
    issubclass(_pyio.StringIO, _pyio.TextIOBase),
    issubclass(_pyio.BufferedReader, _pyio.BufferedIOBase),
    issubclass(_pyio.BufferedWriter, _pyio.BufferedIOBase),
    issubclass(_pyio.BufferedRWPair, _pyio.BufferedIOBase),
    issubclass(_pyio.BufferedRandom, _pyio.BufferedIOBase),
    issubclass(_pyio.TextIOWrapper, _pyio.TextIOBase),
)

sio = _pyio.StringIO("hello\nworld")
print("pyio_sio:", sio.read(5), sio.tell(), sio.readline())
sio.seek(0)
sio.write("HELLO")
print("pyio_sio_after:", sio.getvalue())
sio.close()

bio = _pyio.BytesIO(b"abcdef")
print("pyio_bio:", bio.read(3), bio.tell(), bio.read())
bio.seek(0)
tw = _pyio.TextIOWrapper(bio, encoding="utf-8", newline="")
print("pyio_tw:", tw.read())
tw.close()

dec = _pyio.IncrementalNewlineDecoder(None, translate=True)
print("pyio_nl_dec:", dec.decode("a\r\nb\rc\n", final=True), sorted(dec.newlines))
print("pyio_text_enc:", _pyio.text_encoding("utf-8"))

with tempfile.TemporaryDirectory() as tmp:
    fpath = os.path.join(tmp, "sample.bin")
    with _pyio.FileIO(fpath, "wb") as raw_w:
        bw = _pyio.BufferedWriter(raw_w)
        bw.write(b"line1\nline2\n")
        bw.flush()
    with _pyio.FileIO(fpath, "rb") as raw_r:
        br = _pyio.BufferedReader(raw_r)
        got = br.read()
        try:
            raw_r.write(b"x")
            unsupported_ok = False
        except _pyio.UnsupportedOperation:
            unsupported_ok = True
    with _pyio.FileIO(fpath, "r+b") as raw_rw:
        rnd = _pyio.BufferedRandom(raw_rw)
        rnd.seek(0)
        got_rnd = rnd.readline()
    with _pyio.open(fpath, "r", encoding="utf-8") as tf:
        got_open = tf.read()
    with _pyio.open_code(fpath) as cf:
        got_code = cf.read()
    pair = _pyio.BufferedRWPair(_pyio.BytesIO(b"in"), _pyio.BytesIO())
    pair_read = pair.read()
    pair.write(b"out")
    pair.flush()
    print(
        "pyio_file_ops:",
        got,
        unsupported_ok,
        got_rnd,
        got_open,
        got_code,
        pair_read,
    )

# ── 2. _pydecimal ────────────────────────────────────────────────────────────

print(
    "pydecimal_meta:",
    _pydecimal.__name__,
    _pydecimal.__xname__,
    _pydecimal.__spec__.name,
    sys.modules["_pydecimal"] is _pydecimal,
    _pydecimal.MAX_PREC,
    _pydecimal.MAX_EMAX,
    _pydecimal.MIN_EMIN,
    _pydecimal.MIN_ETINY,
    _pydecimal.HAVE_THREADS,
    _pydecimal.HAVE_CONTEXTVAR,
)
print("pydecimal_all:", _pydecimal.__all__)
print("pydecimal_all_present:", all(hasattr(_pydecimal, name) for name in _pydecimal.__all__))

D = _pydecimal.Decimal
print(
    "pydecimal_arith:",
    str(D("1.5") + D("2.5")),
    str(D("10") - D("3.25")),
    str(D("2.5") * D("4")),
    str(D("1") / D("4")),
    D("1.23").as_tuple() == _pydecimal.DecimalTuple(0, (1, 2, 3), -2),
)
with _pydecimal.localcontext() as ctx:
    ctx.prec = 6
    ctx.rounding = _pydecimal.ROUND_HALF_UP
    q_up = str(D("2.5").quantize(D("1")))
    ctx.rounding = _pydecimal.ROUND_HALF_EVEN
    q_even = str(D("2.5").quantize(D("1")))
    ctx.rounding = _pydecimal.ROUND_DOWN
    q_down = str(D("2.9").quantize(D("1")))
    ctx.rounding = _pydecimal.ROUND_UP
    q_ceil_abs = str(D("2.1").quantize(D("1")))
    div_prec = str(D("1") / D("3"))
print("pydecimal_ctx:", q_up, q_even, q_down, q_ceil_abs, div_prec, _pydecimal.getcontext().prec)
print(
    "pydecimal_contexts:",
    _pydecimal.BasicContext.prec,
    _pydecimal.ExtendedContext.prec,
    _pydecimal.DefaultContext.prec,
    isinstance(_pydecimal.Context(), _pydecimal.Context),
)
print(
    "pydecimal_excs:",
    issubclass(_pydecimal.DivisionByZero, (_pydecimal.DecimalException, ZeroDivisionError)),
    issubclass(_pydecimal.InvalidOperation, _pydecimal.DecimalException),
    issubclass(_pydecimal.ConversionSyntax, _pydecimal.InvalidOperation),
    issubclass(_pydecimal.DivisionImpossible, _pydecimal.InvalidOperation),
    issubclass(_pydecimal.DivisionUndefined, (_pydecimal.InvalidOperation, ZeroDivisionError)),
    issubclass(_pydecimal.InvalidContext, _pydecimal.InvalidOperation),
    issubclass(_pydecimal.FloatOperation, (_pydecimal.DecimalException, TypeError)),
    issubclass(_pydecimal.Overflow, (_pydecimal.Inexact, _pydecimal.Rounded)),
    issubclass(_pydecimal.Underflow, (_pydecimal.Inexact, _pydecimal.Rounded, _pydecimal.Subnormal)),
    issubclass(_pydecimal.Clamped, _pydecimal.DecimalException),
)
try:
    D("1") / D("0")
except _pydecimal.DivisionByZero:
    print("pydecimal_div0: caught")
try:
    D("not_a_number")
except _pydecimal.InvalidOperation:
    print("pydecimal_invalid: caught")

# ── 3. _pydatetime ───────────────────────────────────────────────────────────

print(
    "pydatetime_meta:",
    _pydatetime.__name__,
    _pydatetime.__spec__.name,
    sys.modules["_pydatetime"] is _pydatetime,
    _pydatetime.MINYEAR,
    _pydatetime.MAXYEAR,
    _pydatetime.UTC == _pydatetime.timezone.utc,
)
print("pydatetime_all:", _pydatetime.__all__)
print("pydatetime_all_present:", all(hasattr(_pydatetime, name) for name in _pydatetime.__all__))

d = _pydatetime.date(2024, 1, 2)
t = _pydatetime.time(13, 45, 59)
jst = _pydatetime.timezone(_pydatetime.timedelta(hours=9), "JST")
dt = _pydatetime.datetime(2024, 1, 2, 13, 45, 59, tzinfo=jst)
delta = _pydatetime.timedelta(days=3, hours=2)
print(
    "pydatetime_ops:",
    (d.year, d.month, d.day),
    (d + _pydatetime.timedelta(days=30)).isoformat(),
    t.isoformat(),
    dt.isoformat(),
    dt.strftime("%Y-%m-%d %H:%M:%S %Z"),
    _pydatetime.datetime.strptime("2024-06-15 08:30", "%Y-%m-%d %H:%M").isoformat(),
    _pydatetime.datetime.fromisoformat("2024-01-02T13:45:59+00:00").tzinfo == _pydatetime.UTC,
    delta.total_seconds(),
    issubclass(_pydatetime.timezone, _pydatetime.tzinfo),
)

# ── 4. _py_abc ───────────────────────────────────────────────────────────────

print(
    "py_abc_meta:",
    _py_abc.__name__,
    _py_abc.__spec__.name,
    sys.modules["_py_abc"] is _py_abc,
    issubclass(_py_abc.ABCMeta, type),
)

class BaseABC(metaclass=_py_abc.ABCMeta):
    @abc.abstractmethod
    def speak(self):
        pass

print(
    "py_abc_attrs:",
    BaseABC.__abstractmethods__ == frozenset({"speak"}),
    isinstance(BaseABC._abc_registry, _py_abc.WeakSet),
    isinstance(BaseABC._abc_cache, _py_abc.WeakSet),
    isinstance(BaseABC._abc_negative_cache, _py_abc.WeakSet),
    isinstance(BaseABC._abc_negative_cache_version, int),
)
try:
    BaseABC()
    abstract_blocked = False
except TypeError:
    abstract_blocked = True

class Concrete(BaseABC):
    def speak(self):
        return "hi"

class Virtual:
    pass

class VirtualChild(Virtual):
    pass

tok0 = _py_abc.get_cache_token()
before_reg = (issubclass(Virtual, BaseABC), isinstance(Virtual(), BaseABC))
ret_reg = BaseABC.register(Virtual)
tok1 = _py_abc.get_cache_token()
after_reg = (
    issubclass(Virtual, BaseABC),
    isinstance(Virtual(), BaseABC),
    issubclass(VirtualChild, BaseABC),
    isinstance(VirtualChild(), BaseABC),
    ret_reg is Virtual,
    tok1 - tok0,
)
# Registering self is a no-op; registering already-registered does not bump token.
tok2 = _py_abc.get_cache_token()
self_noop = BaseABC.register(BaseABC) is BaseABC
dup_noop = BaseABC.register(Virtual) is Virtual
tok3 = _py_abc.get_cache_token()

try:
    BaseABC.register(123)
    non_cls_err = "none"
except TypeError as e:
    non_cls_err = type(e).__name__

class SubABC(BaseABC):
    pass

try:
    SubABC.register(BaseABC)
    cycle_err = "none"
except RuntimeError as e:
    cycle_err = type(e).__name__

class HookABC(metaclass=_py_abc.ABCMeta):
    @classmethod
    def __subclasshook__(cls, C):
        if cls is HookABC:
            if any("magic_mark" in B.__dict__ for B in C.__mro__):
                return True
        return NotImplemented

class HasMark:
    magic_mark = 1

class NoMark:
    pass

dump_buf = _pyio.StringIO()
BaseABC._dump_registry(file=dump_buf)
dump_text = dump_buf.getvalue()
dump_ok = (
    "Class:" in dump_text
    and "Inv. counter:" in dump_text
    and "_abc_registry:" in dump_text
    and "_abc_cache:" in dump_text
)

BaseABC._abc_caches_clear()
BaseABC._abc_registry_clear()
after_clear = (len(BaseABC._abc_registry), len(BaseABC._abc_cache), len(BaseABC._abc_negative_cache))

print(
    "py_abc_behavior:",
    abstract_blocked,
    Concrete().speak(),
    isinstance(Concrete(), BaseABC),
    before_reg,
    after_reg,
    self_noop,
    dup_noop,
    tok3 - tok2,
    non_cls_err,
    cycle_err,
    issubclass(HasMark, HookABC),
    issubclass(NoMark, HookABC),
    dump_ok,
    after_clear,
)

# ── 5. _pylong ───────────────────────────────────────────────────────────────

print(
    "pylong_meta:",
    _pylong.__name__,
    _pylong.__spec__.name,
    sys.modules["_pylong"] is _pylong,
    _pylong._DIV_LIMIT,
    hasattr(_pylong, "re"),
    hasattr(_pylong, "decimal"),
)

big = 10**5000 + 123456789
with decimal.localcontext() as ctx:
    ctx.prec = 5
    d_big = _pylong.int_to_decimal(big)
    d_neg = _pylong.int_to_decimal(-987654321098765432109876543210)
    d_zero = _pylong.int_to_decimal(0)
    d_bools = (_pylong.int_to_decimal(True), _pylong.int_to_decimal(False))
    s_big = _pylong.int_to_decimal_string(big)
    s_neg_big = _pylong.int_to_decimal_string(-big)
    s_zero = _pylong.int_to_decimal_string(0)
    ctx_prec_after = decimal.getcontext().prec

print(
    "pylong_to_dec:",
    isinstance(d_big, decimal.Decimal),
    d_big == decimal.Decimal(big),
    str(d_neg),
    str(d_zero),
    tuple(str(x) for x in d_bools),
    len(s_big),
    s_big.startswith("1000"),
    s_big.endswith("123456789"),
    s_neg_big == "-" + s_big,
    s_zero,
    ctx_prec_after,
)

s5000 = "1" + "0" * 4999 + "7"
print(
    "pylong_from_str:",
    _pylong.int_from_string("0"),
    _pylong.int_from_string("12345"),
    _pylong.int_from_string("123_456  "),
    _pylong.int_from_string("-123"),
    _pylong.int_from_string("+456"),
    _pylong.int_from_string(s5000) == 10**5000 + 7,
    _pylong._str_to_int_inner("9876543210"),
)
print(
    "pylong_str_to_int:",
    _pylong.str_to_int("  -123_456  "),
    _pylong.str_to_int("+42"),
    _pylong.str_to_int("0"),
    _pylong.str_to_int("123abc"),
    _pylong.str_to_int("12.34"),
    _pylong.str_to_int("  _123"),
    _pylong.str_to_int("  -" + s5000 + "  ") == -(10**5000 + 7),
)

q_big, r_big = _pylong.int_divmod(10**5000 + 17, 10**2500 + 3)
print(
    "pylong_divmod:",
    _pylong.int_divmod(100, 7),
    _pylong.int_divmod(-100, 7),
    _pylong.int_divmod(100, -7),
    _pylong.int_divmod(-100, -7),
    _pylong.int_divmod(0, 5),
    _pylong._divmod_pos(100, 7),
    q_big * (10**2500 + 3) + r_big == 10**5000 + 17 and 0 <= r_big < 10**2500 + 3,
)
print(
    "pylong_digits:",
    _pylong._int2digits(0, 8),
    _pylong._int2digits(258, 8),
    _pylong._digits2int([2, 1], 8),
    _pylong._digits2int([], 8),
    _pylong._digits2int(_pylong._int2digits(10**100 + 99, 32), 32) == 10**100 + 99,
)

err_cases = []
for label, fn, arg in [
    ("sti_abc", _pylong.str_to_int, "abc"),
    ("sti_empty", _pylong.str_to_int, ""),
    ("sti_ws", _pylong.str_to_int, "  "),
    ("sti_under", _pylong.str_to_int, "__"),
    ("sti_int", _pylong.str_to_int, 123),
    ("sti_bytes", _pylong.str_to_int, b"123"),
    ("ifs_empty", _pylong.int_from_string, ""),
    ("ifs_abc", _pylong.int_from_string, "abc"),
    ("ifs_int", _pylong.int_from_string, 123),
    ("ifs_bytes", _pylong.int_from_string, b"123"),
    ("itd_float", _pylong.int_to_decimal, 1.5),
    ("itd_str", _pylong.int_to_decimal, "123"),
    ("itd_none", _pylong.int_to_decimal, None),
    ("divmod_0", lambda x: _pylong.int_divmod(10, x), 0),
]:
    try:
        fn(arg)
        err_cases.append((label, "OK"))
    except Exception as e:
        err_cases.append((label, type(e).__name__))
print("pylong_errors:", err_cases)
