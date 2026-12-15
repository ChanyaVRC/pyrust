# CPython 3.12.3 parity fixture for PyRust v16 Wave 1 Unit C2 (#4159):
#   1. V16-W1: re.Match pooling + compact MatchData (Regs SmallVec[4] spill,
#      lazy Option<Box<URegs>>, bytes/bytearray/memoryview/str-subclass subjects,
#      re-entrant sub callback, copy.copy, gc.is_tracked, attrs/methods).
#   2. V16-W2: StringIO.readlines(hint) & BytesIO.readlines(hint) across all
#      newline modes, lone surrogates, positive hint boundary crossing, empty /
#      trailing-nl / no-trailing-nl inputs, overseek, closed/uninitialized errors.
#   3. V16-W3: dataclasses.__repr__ cycle stack, custom __repr__ mutating
#      instance/class mid-repr, slots=True, custom metaclass __qualname__,
#      int/str/float subclasses overriding __repr__, float/str edge cases.
#   4. V16-7: timedelta keyword & mixed positional/keyword construction parity.

import copy
import dataclasses
import datetime
import gc
import io
import math
import re

# =========================================================================
# 1. V16-W1: re.Match pooling & compact MatchData
# =========================================================================

# 1a. 0..10 capturing groups (exercises both inline <=4 and heap-spilled >4)
for ngroups in (0, 1, 3, 4, 5, 10):
    pat_str = "".join(f"(?P<g{i}>[a-z])" for i in range(1, ngroups + 1)) or "[a-z]+"
    subj = "abcdefghijklmno"
    p = re.compile(pat_str)
    m = p.search(subj)
    assert m is not None
    print(
        f"re_groups_{ngroups}:",
        m.span(),
        m.start(),
        m.end(),
        m.group(0),
        m.groups(),
        sorted(m.groupdict().items()),
        m.lastindex,
        m.lastgroup,
        m.regs,
        m.pos,
        m.endpos,
    )

# Optional unmatched groups with >4 groups
p_opt = re.compile(r"(a)(b)?(c)(d)?(e)(f)?")
m_opt = p_opt.search("xxacexx")
print(
    "re_opt:",
    m_opt.groups(),
    m_opt.groups("Z"),
    m_opt.span(2),
    m_opt.start(2),
    m_opt.end(2),
    m_opt.span(5),
    m_opt.lastindex,
    m_opt.regs,
)

# 1b. Non-ASCII UTF-8 subjects (lazy uregs allocation + char vs byte offsets)
u_subj = "αβγ-日本語-(hello)-🚀-ω"
p_u = re.compile(r"(日本語)-\((?P<w>\w+)\)-(🚀)")
m_u = p_u.search(u_subj)
print(
    "re_unicode:",
    m_u.span(),
    m_u.span(1),
    m_u.span("w"),
    m_u.span(3),
    m_u.group(0, 1, "w", 3),
    m_u.regs,
    m_u.pos,
    m_u.endpos,
    m_u.expand(r"\3:\g<w>:\1"),
)

# Non-ASCII finditer across multiple matches (anchor tracking + pool reuse)
u_tokens = [(m.span(), m.group(0)) for m in re.finditer(r"[α-ω]+|\d+", "αβ12γδ34ω")]
print("re_unicode_finditer:", u_tokens)

# 1c. bytes / bytearray / memoryview / str-subclass subjects
p_b = re.compile(rb"(?P<k>[a-z]+)=(\d+)")
for label, bsubj in [
    ("bytes", b"foo=123 bar=456"),
    ("bytearray", bytearray(b"foo=123 bar=456")),
    ("memoryview", memoryview(b"foo=123 bar=456")),
]:
    mb = p_b.search(bsubj)
    print(
        f"re_{label}:",
        mb.span(),
        mb.group(0, "k", 2),
        mb.groups(),
        mb.string is bsubj,
        mb.endpos,
    )


class MyStr(str):
    pass


ms = MyStr("hello 42 world")
m_sub = re.search(r"(\w+) (\d+)", ms)
print(
    "re_str_sub:",
    type(m_sub.string) is MyStr,
    m_sub.string is ms,
    type(m_sub.group(0)) is str,
    m_sub.group(0, 1, 2),
    m_sub.span(2),
)

# 1d. Re-entrant re.sub callback inspecting same Match (and nested re.search)
seen_cb = []


def sub_cb(m):
    # Re-read same match multiple times and run nested regex search.
    nested = re.search(r"(\d+)", m.group(2))
    seen_cb.append((m.span(), m.group(1), nested.group(1), m.regs, m.lastgroup))
    return f"{m.group(1)}:{int(nested.group(1)) * 2}"


sub_out = re.sub(r"(?P<tag>[a-z]+)=(?P<num>\d+)", sub_cb, "a=10 b=25 c=7")
print("re_sub_reentrant:", sub_out, seen_cb)

# 1e. copy.copy / copy.deepcopy / gc.is_tracked / Pattern / Scanner
p_basic = re.compile(r"(\w+)")
m_basic = p_basic.search("abc def")
print(
    "re_copy_gc:",
    copy.copy(m_basic) is m_basic,
    copy.deepcopy(m_basic) is m_basic,
    copy.copy(p_basic) is p_basic,
    gc.is_tracked(m_basic),
    gc.is_tracked(p_basic),
    gc.is_tracked(p_basic.scanner("abc")),
)

# Pool churn test: allocate and discard many Match objects with varying group counts
p_churn = re.compile(r"(a)(b)(c)(d)(e)")
last_span = None
for _ in range(100):
    mc = p_churn.search("xxabcdexx")
    last_span = (mc.span(), mc.group(5))
print("re_pool_churn:", last_span)

# =========================================================================
# 2. V16-W2: StringIO.readlines(hint) & BytesIO.readlines(hint)
# =========================================================================

# 2a. StringIO across all newline modes
sample_nl = "a\nb\rc\r\nd"
for nl in (None, "", "\n", "\r", "\r\n"):
    sio = io.StringIO(sample_nl, newline=nl)
    lines = sio.readlines()
    print(f"sio_nl_{nl!r}:", lines, sio.tell())

# 2b. StringIO large ASCII (>=64 bytes) with/without trailing newline, empty, single line
for label, text in [
    ("empty", ""),
    ("single_no_nl", "hello"),
    ("single_nl", "hello\n"),
    ("multi_trailing", "".join(f"line_{i:03d}_payload_text\n" for i in range(40))),
    (
        "multi_no_trailing",
        "".join(f"line_{i:03d}_payload_text\n" for i in range(40)) + "tail_no_nl",
    ),
    ("blank_lines", "\n" * 80),
]:
    sio = io.StringIO(text)
    got = sio.readlines()
    print(f"sio_{label}:", len(got), got[:2], got[-2:], sio.tell())

# 2c. StringIO positive hint boundary crossing, negative/zero/None hint, overseek
sio_h = io.StringIO("aa\nbbb\ncccc\ndd\n")
print("sio_hint_pos:", sio_h.readlines(3), sio_h.tell(), sio_h.readlines(1), sio_h.tell())
sio_h.seek(0)
print("sio_hint_exact:", sio_h.readlines(2), sio_h.tell())
sio_h.seek(0)
print("sio_hint_zero:", sio_h.readlines(0), sio_h.tell())
sio_h.seek(0)
print("sio_hint_neg:", sio_h.readlines(-5), sio_h.tell())
sio_h.seek(100)
print("sio_overseek:", sio_h.readlines(), sio_h.tell())

# 2d. StringIO non-ASCII & lone surrogates (surrogateescape)
surr_text = "αβ\n" + ("hello_" + "\udc80" + "_world\n") * 12 + "end_\udcff"
sio_u = io.StringIO(surr_text)
u_lines = sio_u.readlines()
print(
    "sio_surrogate:",
    len(u_lines),
    [len(x) for x in u_lines[:3]],
    len(u_lines[-1]),
    sio_u.tell() == len(surr_text),
    u_lines[1].encode("utf-8", "surrogateescape"),
    u_lines[-1].encode("utf-8", "surrogateescape"),
)
sio_u.seek(3)
u_rest = sio_u.readlines()
print("sio_surrogate_seek:", len(u_rest), sio_u.tell() == len(surr_text))

# 2e. BytesIO large (>=64 bytes), empty, trailing/no-trailing, positive hint, overseek
for label, bdata in [
    ("empty", b""),
    ("single_no_nl", b"hello"),
    ("single_nl", b"hello\n"),
    ("multi_trailing", b"".join(f"line_{i:03d}_payload_bytes\n".encode() for i in range(40))),
    (
        "multi_no_trailing",
        b"".join(f"line_{i:03d}_payload_bytes\n".encode() for i in range(40)) + b"tail",
    ),
    ("blank_lines", b"\n" * 80),
]:
    bio = io.BytesIO(bdata)
    got = bio.readlines()
    print(f"bio_{label}:", len(got), got[:2], got[-2:], bio.tell())

bio_h = io.BytesIO(b"a\nbb\nccc\nd\n")
print("bio_hint_2:", bio_h.readlines(2), bio_h.tell())
bio_h.seek(0)
print("bio_hint_3:", bio_h.readlines(3), bio_h.tell())
bio_h.seek(0)
print("bio_hint_neg:", bio_h.readlines(-1), bio_h.tell())
bio_h.seek(100)
print("bio_overseek:", bio_h.readlines(), bio_h.tell())

# 2f. Closed & uninitialized stream errors (exact message parity)
sio_c = io.StringIO("abc\n")
sio_c.close()
try:
    sio_c.readlines()
except ValueError as e:
    print("sio_closed_err:", repr(str(e)))

bio_c = io.BytesIO(b"abc\n")
bio_c.close()
try:
    bio_c.readlines()
except ValueError as e:
    print("bio_closed_err:", repr(str(e)))

sio_uninit = io.StringIO.__new__(io.StringIO)
try:
    sio_uninit.readlines()
except Exception as e:
    print("sio_uninit_err:", type(e).__name__, repr(str(e)))

# =========================================================================
# 3. V16-W3: dataclasses.__repr__
# =========================================================================


@dataclasses.dataclass
class Primitives:
    i: int
    b: bool
    n: object
    f: float
    s: str


print("dc_prim_basic:", repr(Primitives(42, True, None, 1.0, "hello")))
print("dc_prim_neg:", repr(Primitives(-9223372036854775808, False, None, -0.0, "")))
print("dc_prim_zero:", repr(Primitives(0, True, None, 0.0, "a'b")))
print("dc_prim_quotes:", repr(Primitives(1, False, None, 3.14, 'a"b')))
print("dc_prim_both_q:", repr(Primitives(2, False, None, 1e20, "a'b\"c")))
print("dc_prim_esc:", repr(Primitives(3, False, None, 1e-5, "a\\b\nc\rd\te\x00\x7f")))
print("dc_prim_uni:", repr(Primitives(4, False, None, math.inf, "日本語\u200b")))
print("dc_prim_ninf:", repr(Primitives(5, False, None, -math.inf, "ok")))
print("dc_prim_nan:", repr(Primitives(6, False, None, math.nan, "nan")))


@dataclasses.dataclass(slots=True)
class SlottedPoint:
    x: int
    y: float
    label: str


print("dc_slots:", repr(SlottedPoint(10, -2.5, "pt")))


@dataclasses.dataclass
class EmptyDC:
    pass


print("dc_empty:", repr(EmptyDC()))

# 3b. Self-referential & mutually-referential cycles
@dataclasses.dataclass
class Node:
    name: str
    nxt: object = None


n1 = Node("a")
n1.nxt = n1
print("dc_self_cycle:", repr(n1))

n2 = Node("x")
n3 = Node("y", n2)
n2.nxt = n3
print("dc_mutual_cycle:", repr(n2))

# 3c. int / str / float subclasses overriding __repr__
class CustomInt(int):
    def __repr__(self):
        return f"CI({int.__repr__(self)})"


class CustomStr(str):
    def __repr__(self):
        return f"CS({str.__repr__(self)})"


class CustomFloat(float):
    def __repr__(self):
        return f"CF({float.__repr__(self)})"


print(
    "dc_subclasses:",
    repr(Primitives(CustomInt(7), True, None, CustomFloat(2.0), CustomStr("hi"))),
)

# 3d. Custom __repr__ mutating the dataclass instance & class mid-repr
@dataclasses.dataclass
class MutTarget:
    a: object
    b: int
    c: str


class MutateInstance:
    def __init__(self, target):
        self.target = target

    def __repr__(self):
        self.target.b = 999
        self.target.c = "changed"
        return "MUT"


mt = MutTarget(None, 1, "orig")
mt.a = MutateInstance(mt)
print("dc_mutate_inst:", repr(mt))


@dataclasses.dataclass
class MutClassTarget:
    a: object
    b: int


class MutateClass:
    def __repr__(self):
        MutClassTarget.b = property(lambda self: 777)
        return "MUTCLS"


mct = MutClassTarget(MutateClass(), 1)
print("dc_mutate_cls:", repr(mct))

# 3e. Custom metaclass __qualname__ & dynamic __qualname__ mutation
class MetaQual(type):
    def __new__(mcls, name, bases, ns):
        cls = super().__new__(mcls, name, bases, ns)
        cls.__qualname__ = "CustomMetaQual"
        return cls


@dataclasses.dataclass
class WithMeta(metaclass=MetaQual):
    x: int
    y: str


print("dc_meta_qual:", repr(WithMeta(1, "z")))
WithMeta.__qualname__ = "RenamedMetaQual"
print("dc_meta_qual_renamed:", repr(WithMeta(2, "w")))

@dataclasses.dataclass
class PlainRename:
    x: int


p_ren = PlainRename(1)
print("dc_plain_before_rename:", repr(p_ren))
PlainRename.__qualname__ = "PlainRenamed"
print("dc_plain_after_rename:", repr(p_ren))

# =========================================================================
# 4. V16-7: timedelta keyword & mixed construction parity
# =========================================================================

td_cases = [
    datetime.timedelta(),
    datetime.timedelta(days=3, seconds=45),
    datetime.timedelta(
        weeks=1, days=2, hours=3, minutes=4, seconds=5, milliseconds=6, microseconds=7
    ),
    datetime.timedelta(3, seconds=45, microseconds=10),
    datetime.timedelta(days=True, seconds=False),
    datetime.timedelta(days=-2, seconds=100, microseconds=-1),
    datetime.timedelta(days=1.5, seconds=0.25),
]
print("td_cases:", [(t.days, t.seconds, t.microseconds) for t in td_cases])

for label, fn in [
    ("dup_pos_kw", lambda: datetime.timedelta(1, days=2)),
    ("unknown_kw", lambda: datetime.timedelta(months=1)),
    ("bad_type", lambda: datetime.timedelta(seconds="nope")),
    ("overflow", lambda: datetime.timedelta(days=10**9)),
    ("overflow_and_bad_type", lambda: datetime.timedelta(days=10**18, seconds="bad")),
]:
    try:
        fn()
    except Exception as e:
        print(f"td_err_{label}:", type(e).__name__, repr(str(e)))
