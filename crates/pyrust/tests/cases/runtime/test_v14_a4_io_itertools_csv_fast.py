# PyRust v14 Unit A4 parity fixture (#4137):
#   1. io.BytesIO NativeState migration, lazy getbuffer() exports, loop_step
#   2. io.StringIO unified pos/closed NativeState, loop_step
#   3. itertools.repeat & itertools.count NativeState, GC traversal, loop_step, __reduce__
#   4. csv.reader Cell<usize> line_num & unquoted memchr3 fast scan

import copy
import csv
import decimal
import fractions
import gc
import io
import itertools
import pickle
import warnings
import weakref


def catch(fn):
    try:
        return ("OK", fn())
    except BaseException as exc:
        return (type(exc).__name__, str(exc))


# ── 1. io.BytesIO ────────────────────────────────────────────────────────────
print("== BytesIO")

# Export lock via getbuffer() (lazy exports allocation)
b = io.BytesIO(b"hello")
mv = b.getbuffer()
assert bytes(mv) == b"hello"
print("bio write empty locked:", catch(lambda: b.write(b"")))
print("bio write overwrite locked:", catch(lambda: b.write(b"HE")))
print("bio write grow locked:", catch(lambda: b.write(b"1234567890")))
print("bio truncate locked:", catch(lambda: b.truncate(2)))
print("bio close locked:", catch(lambda: b.close()))
mv[0] = ord("H")
print("bio mv mutation visible:", b.getvalue())

# Self-aliasing readinto(b.getbuffer())
b_alias = io.BytesIO(b"abcdef")
b_alias.seek(2)
mv_alias = b_alias.getbuffer()
n_alias = b_alias.readinto(mv_alias)
print("bio alias readinto:", n_alias, b_alias.getvalue(), b_alias.tell())
mv_alias.release()

mv.release()
print("bio write after release:", b.write(b"1234567890"), b.getvalue(), b.tell())
print("bio truncate after release:", b.truncate(4), b.getvalue(), b.tell())
b.close()
print("bio closed after release:", b.closed)

# Exact closed error punctuation (BytesIO ALWAYS has trailing '.')
for label, fn in [
    ("read", lambda: b.read()),
    ("readline", lambda: b.readline()),
    ("readlines", lambda: b.readlines()),
    ("write", lambda: b.write(b"x")),
    ("getvalue", lambda: b.getvalue()),
    ("getbuffer", lambda: b.getbuffer()),
    ("seek", lambda: b.seek(0)),
    ("tell", lambda: b.tell()),
    ("truncate", lambda: b.truncate()),
    ("flush", lambda: b.flush()),
    ("next", lambda: next(b)),
    ("list", lambda: list(b)),
]:
    print("bio closed", label, catch(fn))

# for line in bio interleaved with next / readline / seek / tell
b2 = io.BytesIO(b"l1\nl2\nl3\nl4\nl5")
seen = []
for line in b2:
    seen.append((line, b2.tell()))
    if line == b"l1\n":
        seen.append(("next", next(b2), b2.tell()))
    elif line == b"l3\n":
        seen.append(("readline", b2.readline(), b2.tell()))
print("bio interleaved:", seen)

# Re-seek inside for loop and sparse seek past EOF
b3 = io.BytesIO(b"a\nb\n")
loop_seen = []
rewound = False
for line in b3:
    loop_seen.append(line)
    if not rewound and line == b"a\n":
        rewound = True
        b3.seek(0)
print("bio rewind loop:", loop_seen)

b_sparse = io.BytesIO(b"a\nb\n")
b_sparse.seek(100)
print("bio sparse loop:", list(b_sparse), b_sparse.tell())

# Closing BytesIO mid-loop raises exact dotted ValueError
b_mid = io.BytesIO(b"x\ny\nz\n")
def close_bio_mid_loop():
    out = []
    for line in b_mid:
        out.append(line)
        b_mid.close()
    return out
print("bio close mid-loop:", catch(close_bio_mid_loop))

# Subclass overriding __next__ must demote NativeStep
class SubBytesOverride(io.BytesIO):
    def __next__(self):
        return b"SUB:" + super().__next__()

class SubBytesInherit(io.BytesIO):
    pass

print("bio sub override:", list(SubBytesOverride(b"a\nb\n")))
print("bio sub inherit:", list(SubBytesInherit(b"a\nb\n")))

# Mid-loop __next__ patch on BytesIO subclass
class SubBytesPatch(io.BytesIO):
    pass

bp = SubBytesPatch(b"1\n2\n3\n")
bp_out = []
for idx, line in enumerate(bp):
    bp_out.append(line)
    if idx == 0:
        SubBytesPatch.__next__ = lambda self: b"P:" + io.BytesIO.__next__(self)
print("bio sub patched:", bp_out)
del SubBytesPatch.__next__

# copy / deepcopy independence
bc = io.BytesIO(b"0123456789")
bc.seek(4)
bc_s = copy.copy(bc)
bc_d = copy.deepcopy(bc)
bc_s.write(b"SS")
bc_d.write(b"DD")
print("bio copy:", bc.getvalue(), bc.tell(), bc_s.getvalue(), bc_s.tell(), bc_d.getvalue(), bc_d.tell())

# GC cycle collection on BytesIO
b_cyc = io.BytesIO(b"cycle")
b_cyc.me = b_cyc
b_ref = weakref.ref(b_cyc)
del b_cyc
gc.collect()
print("bio cycle collected:", b_ref() is None)


# ── 2. io.StringIO ───────────────────────────────────────────────────────────
print("== StringIO")

for nl in (None, "", "\n", "\r", "\r\n"):
    s = io.StringIO("a\r\nb\rc\nend", newline=nl)
    out = []
    for line in s:
        out.append(line)
    print("sio iter", repr(nl), out, s.tell())

# Non-ASCII + lone surrogate line iteration
s_uni = io.StringIO("日本語\n\U0001F600\n\ud800x\n")
print("sio unicode iter:", [line.encode("utf-8", "surrogatepass") for line in s_uni], s_uni.tell())

# Interleaved next / readline / seek / tell / truncate / write
s2 = io.StringIO("l1\nl2\nl3\nl4\n")
s2_seen = []
for line in s2:
    s2_seen.append((line, s2.tell()))
    if line == "l1\n":
        s2_seen.append(("next", next(s2), s2.tell()))
    elif line == "l3\n":
        s2.truncate(s2.tell())
        s2.write("tail\n")
        s2.seek(s2.tell() - 5)
print("sio interleaved:", s2_seen, repr(s2.getvalue()))

# Closing StringIO mid-loop raises ValueError WITHOUT trailing period
s_mid = io.StringIO("x\ny\nz\n")
def close_sio_mid_loop():
    out = []
    for line in s_mid:
        out.append(line)
        s_mid.close()
    return out
print("sio close mid-loop:", catch(close_sio_mid_loop))
print("sio closed flags:", s_mid.closed, catch(s_mid.tell), catch(s_mid.readline), catch(lambda: list(s_mid)))

# Subclass overriding __next__ demotes NativeStep
class SubStrOverride(io.StringIO):
    def __next__(self):
        return "SUB:" + super().__next__()

class SubStrInherit(io.StringIO):
    pass

print("sio sub override:", list(SubStrOverride("a\nb\n")))
print("sio sub inherit:", list(SubStrInherit("a\nb\n")))

# StringIO __getstate__ / __setstate__ / copy / deepcopy
s_st = io.StringIO("ab\ncd\n", newline="\r\n")
s_st.readline()
s_st.tag = [1, 2]
st_tuple = s_st.__getstate__()
s_rest = io.StringIO.__new__(io.StringIO)
s_rest.__setstate__(st_tuple)
print("sio setstate:", repr(s_rest.getvalue()), s_rest.tell(), s_rest.tag, list(s_rest))
s_dc = copy.deepcopy(s_st)
s_dc.write("Z")
print("sio deepcopy:", repr(s_st.getvalue()), repr(s_dc.getvalue()), s_dc.tag is s_st.tag)

# GC cycle collection on StringIO
s_cyc = io.StringIO("cycle")
s_cyc.me = s_cyc
s_ref = weakref.ref(s_cyc)
del s_cyc
gc.collect()
print("sio cycle collected:", s_ref() is None)


# ── 3. itertools.repeat ──────────────────────────────────────────────────────
print("== itertools.repeat")

print("repeat -5:", list(itertools.repeat("x", -5)))
print("repeat 0:", list(itertools.repeat("x", 0)))
print("repeat 3:", list(itertools.repeat("x", 3)))

# Infinite repeat + break + interleaved next
r_inf = itertools.repeat(42)
inf_out = []
for v in r_inf:
    inf_out.append(v)
    if len(inf_out) == 3:
        break
print("repeat inf:", inf_out, next(r_inf), repr(r_inf))
print("repeat inf length_hint:", catch(r_inf.__length_hint__))

r_bnd = itertools.repeat("hi", 4)
print("repeat bnd hint0:", r_bnd.__length_hint__(), repr(r_bnd))
first_r = next(r_bnd)
print("repeat bnd hint1:", first_r, r_bnd.__length_hint__(), repr(r_bnd))
rest_r = []
for v in r_bnd:
    rest_r.append(v)
print("repeat bnd rest:", rest_r, r_bnd.__length_hint__(), repr(r_bnd))

# __reduce__, copy, deepcopy, pickle
with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    r_red = itertools.repeat([1, 2], 3)
    next(r_red)
    print("repeat reduce:", r_red.__reduce__())
    r_red_inf = itertools.repeat("z")
    print("repeat inf reduce:", r_red_inf.__reduce__())
    r_sh = copy.copy(r_red)
    r_dp = copy.deepcopy(r_red)
    r_sh_list = list(r_sh)
    r_dp_list = list(r_dp)
    r_orig_list = list(r_red)
    print("repeat copy:", r_sh_list, r_dp_list, r_sh_list[0] is r_orig_list[0], r_dp_list[0] is r_orig_list[0])
    r_pkl = pickle.loads(pickle.dumps(itertools.repeat("p", 2)))
    print("repeat pickle:", list(r_pkl))

# Cyclic GC collection through RepeatState.object
class Box:
    pass

box = Box()
lst = [box]
r_cyc = itertools.repeat(lst, 5)
lst.append(r_cyc)
box.ref = r_cyc
r_ref = weakref.ref(box)
del box, lst, r_cyc
gc.collect()
print("repeat cycle collected:", r_ref() is None)

# Subclass overriding __next__ demotes NativeStep
class SubRepeat(itertools.repeat):
    def __next__(self):
        return ("sub", super().__next__())

print("repeat sub override:", list(SubRepeat("a", 2)))


# ── 4. itertools.count ───────────────────────────────────────────────────────
print("== itertools.count")

# Inline i48 boundary crossing (2**47 - 2 -> 2**47 + 2)
c_i48 = itertools.count((1 << 47) - 2, 1)
print("count i48:", [next(c_i48) for _ in range(5)])
c_i48_loop = itertools.count((1 << 47) - 2, 1)
i48_loop_out = []
for v in c_i48_loop:
    i48_loop_out.append(v)
    if len(i48_loop_out) == 5:
        break
print("count i48 loop:", i48_loop_out)

# i64::MAX overflow -> BigInt inside for loop
c_i64 = itertools.count((1 << 63) - 2, 1)
i64_out = []
for v in c_i64:
    i64_out.append(v)
    if len(i64_out) == 5:
        break
print("count i64 overflow:", i64_out)

# Negative step, zero step, float, mixed int+float, complex, Decimal, Fraction
def take(it, n):
    out = []
    for v in it:
        out.append(v)
        if len(out) == n:
            break
    return out

print("count neg step:", take(itertools.count(10, -3), 4))
print("count zero step:", take(itertools.count(5, 0), 3))
print("count float:", take(itertools.count(0.5, 0.25), 4))
print("count int+float:", [(v, type(v).__name__) for v in take(itertools.count(0, 0.5), 3)])
print("count float+int:", [(v, type(v).__name__) for v in take(itertools.count(0.5, 1), 3)])
print("count complex:", take(itertools.count(1 + 2j, 1j), 3))
print("count decimal:", take(itertools.count(decimal.Decimal("1.5"), decimal.Decimal("0.5")), 3))
print("count fraction:", take(itertools.count(fractions.Fraction(1, 2), fractions.Fraction(1, 3)), 3))

# Custom int subclass with __add__
class MyInt(int):
    def __add__(self, other):
        return MyInt(int.__add__(self, other))

c_sub = itertools.count(MyInt(1), MyInt(2))
sub_vals = take(c_sub, 3)
print("count int sub:", sub_vals, [type(v).__name__ for v in sub_vals])

# Non-numeric rejection
class CustomAddOnly:
    def __init__(self, v):
        self.v = v
    def __add__(self, o):
        return CustomAddOnly(self.v + o.v)

class ComplexOnly:
    def __complex__(self):
        return 1j

print("count bad str:", catch(lambda: itertools.count("1")))
print("count bad CustomAddOnly:", catch(lambda: itertools.count(CustomAddOnly(1))))
print("count bad ComplexOnly:", catch(lambda: itertools.count(ComplexOnly())))

# repr and __reduce__ parity (bool/int 1 omitted, float 1.0 shown)
with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    for label, c in [
        ("1_True", itertools.count(1, True)),
        ("1_1.0", itertools.count(1, 1.0)),
        ("1_MyInt1", itertools.count(1, MyInt(1))),
        ("1_2", itertools.count(1, 2)),
        ("dec", itertools.count(decimal.Decimal("1.5"), decimal.Decimal("0.5"))),
    ]:
        print("count repr/reduce", label, repr(c), c.__reduce__())
    c_pkl = pickle.loads(pickle.dumps(itertools.count(7, 3)))
    print("count pickle:", take(c_pkl, 3))

# Cyclic GC collection through CountState
class CyclicNum:
    def __init__(self, v):
        self.v = v
        self.ref = None
    def __int__(self):
        return self.v
    def __add__(self, o):
        return CyclicNum(self.v + int(o))

cn = CyclicNum(1)
c_cyc = itertools.count(cn, 1)
cn.ref = c_cyc
c_ref = weakref.ref(cn)
del cn, c_cyc
gc.collect()
print("count cycle collected:", c_ref() is None)

# Subclass overriding __next__ demotes NativeStep
class SubCount(itertools.count):
    def __next__(self):
        return super().__next__() * 10

print("count sub override:", take(SubCount(1, 2), 4))


# ── 5. csv.reader ────────────────────────────────────────────────────────────
print("== csv.reader")

# Unquoted ASCII fast path (LF, CRLF, CR, no newline), empty lines, trailing delimiters
for label, lines in [
    ("lf", ["alice,30,tokyo,engineer\n", "bob,25,osaka,designer\n"]),
    ("crlf", ["alice,30,tokyo\r\n", "bob,25,osaka\r\n"]),
    ("cr", ["alice,30\r", "bob,25\r"]),
    ("no_nl", ["a,b,c", "d,e,f"]),
    ("empty_lines", ["", "\n", "\r\n", "\r", "x,y\n"]),
    ("trailing_delim", [",", "a,", ",b", "a,,b,\n"]),
    ("single_field", ["only\n", "one"]),
    ("utf8", ["東京,大阪,京都\n", "café,naïve,🚀\r\n"]),
    ("nul_byte", ["a\x00b,c\n"]),
]:
    r = csv.reader(lines)
    rows = []
    nums = []
    for row in r:
        rows.append(row)
        nums.append(r.line_num)
    print("csv", label, rows, nums)

# Quoted fields, doubled quotes, embedded newlines, quote in unquoted field
r_q = csv.reader([
    '"hello, world","a""b",plain\n',
    '"multi\n',
    'line",end\n',
    'a"b,c\n',
])
q_rows = []
q_nums = []
for row in r_q:
    q_rows.append(row)
    q_nums.append(r_q.line_num)
print("csv quoted:", q_rows, q_nums)

# Dialects: escapechar, QUOTE_NONE, QUOTE_NONNUMERIC, skipinitialspace, strict
print("csv escapechar:", list(csv.reader(['a\\,b,c\\nd\n'], escapechar='\\')))
print("csv QUOTE_NONE:", list(csv.reader(['a"b,c"d\n'], quoting=csv.QUOTE_NONE)))
print("csv QUOTE_NONNUMERIC:", list(csv.reader(['"x",1,2.5\n'], quoting=csv.QUOTE_NONNUMERIC)))
print("csv skipinitialspace:", list(csv.reader(['a,  b,   "c, d"\n'], skipinitialspace=True)))
print("csv strict ok:", list(csv.reader(['"a","b"\n'], strict=True)))
print("csv strict err:", catch(lambda: list(csv.reader(['"a"x,b\n'], strict=True))))
print("csv strict eof:", catch(lambda: list(csv.reader(['"unterminated'], strict=True))))
print("csv embedded nl err:", catch(lambda: list(csv.reader(['a,b\nc']))))

# field_size_limit exact boundary (ASCII, multi-byte UTF-8, 0 limit)
orig_limit = csv.field_size_limit()
try:
    csv.field_size_limit(3)
    print("csv limit 3 ascii ok:", list(csv.reader(["abc,de,f\n"])))
    print("csv limit 3 ascii err:", catch(lambda: list(csv.reader(["ab,abcd\n"]))))
    print("csv limit 3 utf8 ok:", list(csv.reader(["日本語,東京\n"])))
    print("csv limit 3 utf8 err:", catch(lambda: list(csv.reader(["日本語四,a\n"]))))
    csv.field_size_limit(0)
    print("csv limit 0 empty ok:", list(csv.reader([",\n", "\n"])))
    print("csv limit 0 char err:", catch(lambda: list(csv.reader(["a\n"]))))
finally:
    csv.field_size_limit(orig_limit)

print("ALL A4 PARITY OK")
