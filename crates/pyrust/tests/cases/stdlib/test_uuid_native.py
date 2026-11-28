# CPython 3.12.3 parity for the native `uuid` module (issue #3508).

import copy
import pickle
import sys
import uuid
from uuid import (
    NAMESPACE_DNS,
    NAMESPACE_OID,
    NAMESPACE_URL,
    NAMESPACE_X500,
    RESERVED_FUTURE,
    RESERVED_MICROSOFT,
    RESERVED_NCS,
    RFC_4122,
    UUID,
    SafeUUID,
    getnode,
    uuid1,
    uuid3,
    uuid4,
    uuid5,
)


def show(label, *values):
    print(label, *values)


def err(label, fn):
    try:
        result = fn()
    except Exception as e:
        print(label, type(e).__name__, e)
    else:
        print(label, "no error", repr(result))


# 1. Module surface -----------------------------------------------------------
show("mod:", uuid.__name__, uuid.UUID.__module__, uuid.SafeUUID.__module__)
show("author:", uuid.__author__)
show("has_all:", hasattr(uuid, "__all__"))
show("variants:", RESERVED_NCS, "|", RFC_4122, "|", RESERVED_MICROSOFT, "|", RESERVED_FUTURE)
show("doc_head:", uuid.__doc__.splitlines()[0])
show("class_doc_head:", UUID.__doc__.splitlines()[0])
show("slots:", UUID.__slots__)
show("callables:", all(callable(f) for f in (uuid1, uuid3, uuid4, uuid5, getnode)))
show("helpers:", uuid.int_ is int, uuid.bytes_ is bytes, uuid.Enum.__name__)

# 2. SafeUUID -----------------------------------------------------------------
show("safe_members:", [m.name for m in SafeUUID], [m.value for m in SafeUUID])
show("safe_repr:", repr(SafeUUID.safe), repr(SafeUUID.unsafe), repr(SafeUUID.unknown))
show("safe_str:", str(SafeUUID.safe), str(SafeUUID.unknown))
show("safe_lookup:", SafeUUID(0) is SafeUUID.safe, SafeUUID(-1) is SafeUUID.unsafe, SafeUUID(None) is SafeUUID.unknown)
show("safe_bases:", SafeUUID.__mro__[1].__name__, isinstance(SafeUUID.safe, uuid.Enum))
err("safe_bad:", lambda: SafeUUID(7))

# 3. NAMESPACE_* --------------------------------------------------------------
for name, ns in (
    ("DNS", NAMESPACE_DNS),
    ("URL", NAMESPACE_URL),
    ("OID", NAMESPACE_OID),
    ("X500", NAMESPACE_X500),
):
    show("namespace:", name, type(ns).__name__, ns, ns.version, ns.variant, ns.is_safe)
show("namespace_same_module:", uuid.NAMESPACE_DNS is NAMESPACE_DNS)

# 4. Five construction forms ----------------------------------------------------
want = "12345678-1234-5678-1234-567812345678"
forms = {
    "hex": UUID(want),
    "hex_braces": UUID("{" + want + "}"),
    "hex_plain": UUID(want.replace("-", "")),
    "hex_upper": UUID(want.upper()),
    "hex_urn": UUID("urn:uuid:" + want),
    "hex_uuid_prefix": UUID("uuid:" + want),
    "hex_kw": UUID(hex=want),
    "bytes": UUID(bytes=b"\x12\x34\x56\x78" * 4),
    "bytes_le": UUID(bytes_le=b"\x78\x56\x34\x12\x34\x12\x78\x56\x12\x34\x56\x78\x12\x34\x56\x78"),
    "fields": UUID(fields=(0x12345678, 0x1234, 0x5678, 0x12, 0x34, 0x567812345678)),
    "fields_list": UUID(fields=[0x12345678, 0x1234, 0x5678, 0x12, 0x34, 0x567812345678]),
    "int": UUID(int=0x12345678123456781234567812345678),
}
for name, u in forms.items():
    show("form:", name, str(u), u == forms["hex"], hash(u) == hash(forms["hex"]))
show("form_positional:", UUID(want, None, None, None, None, None) == forms["hex"])
show("form_hex_odd:", UUID("0x" + "a" * 30), UUID("+" + "1" * 31), UUID(" " * 2 + "a" * 30))
show("form_bytes_subclass:", UUID(bytes=type("B", (bytes,), {})(b"\x01" * 16)))

# version override / is_safe ------------------------------------------------------
for ver in range(1, 6):
    uv = UUID(int=0, version=ver)
    show("version_override:", ver, uv.version, uv.variant, uv)
    uv = UUID(int=(1 << 128) - 1, version=ver)
    show("version_override_ones:", ver, uv.version, uv.variant, uv)
show("version_hex:", UUID(want, version=4))
show("is_safe_default:", UUID(int=1).is_safe is SafeUUID.unknown)
for member in SafeUUID:
    show("is_safe_kw:", member, UUID(int=1, is_safe=member).is_safe is member)
show("is_safe_positional_kwonly:", UUID(int=2, is_safe=SafeUUID.unsafe).is_safe)

# 5. Error cases ---------------------------------------------------------------
err("no_args:", lambda: UUID())
err("all_none:", lambda: UUID(None, None, None, None, None, None))
err("two_args:", lambda: UUID(hex="0" * 32, int=0))
err("three_args:", lambda: UUID(hex="0" * 32, bytes=b"0" * 16, int=0))
err("bad_hex_short:", lambda: UUID("1234"))
err("bad_hex_long:", lambda: UUID("1" * 33))
err("bad_hex_chars:", lambda: UUID("z" * 32))
err("bad_hex_type:", lambda: UUID(hex=12))
err("bad_hex_bytes:", lambda: UUID(hex=b"0" * 32))
err("bad_bytes_len:", lambda: UUID(bytes=b"short"))
err("bad_bytes_long:", lambda: UUID(bytes=b"x" * 17))
err("bad_bytes_type:", lambda: UUID(bytes=bytearray(16)))
err("bad_bytes_unsized:", lambda: UUID(bytes=5))
err("bad_bytes_le_len:", lambda: UUID(bytes_le=b"short"))
err("bad_bytes_le_type:", lambda: UUID(bytes_le=bytearray(16)))
err("bad_fields_len:", lambda: UUID(fields=(1, 2, 3)))
err("bad_fields_type:", lambda: UUID(fields=5))
err("bad_field1:", lambda: UUID(fields=(1 << 32, 0, 0, 0, 0, 0)))
err("bad_field1_neg:", lambda: UUID(fields=(-1, 0, 0, 0, 0, 0)))
err("bad_field2:", lambda: UUID(fields=(0, 1 << 16, 0, 0, 0, 0)))
err("bad_field3:", lambda: UUID(fields=(0, 0, 1 << 16, 0, 0, 0)))
err("bad_field4:", lambda: UUID(fields=(0, 0, 0, 1 << 8, 0, 0)))
err("bad_field5:", lambda: UUID(fields=(0, 0, 0, 0, 1 << 8, 0)))
err("bad_field6:", lambda: UUID(fields=(0, 0, 0, 0, 0, 1 << 48)))
err("bad_field_type:", lambda: UUID(fields=("a", 0, 0, 0, 0, 0)))
err("ok_field_max:", lambda: UUID(fields=((1 << 32) - 1, 0xFFFF, 0xFFFF, 0xFF, 0xFF, (1 << 48) - 1)))
err("bad_int_neg:", lambda: UUID(int=-1))
err("bad_int_big:", lambda: UUID(int=1 << 128))
err("ok_int_max:", lambda: UUID(int=(1 << 128) - 1))
err("bad_int_type:", lambda: UUID(int="1"))
err("bad_ver_0:", lambda: UUID(int=0, version=0))
err("bad_ver_6:", lambda: UUID(int=0, version=6))
err("bad_ver_neg:", lambda: UUID(int=0, version=-1))
err("bad_ver_type:", lambda: UUID(int=0, version="1"))
err("bad_kwarg:", lambda: UUID(foo=1))
err("too_many_positional:", lambda: UUID(1, 2, 3, 4, 5, 6, 7))
err("is_safe_positional:", lambda: UUID(None, None, None, None, 1, None, SafeUUID.safe))

# 6. Immutability ----------------------------------------------------------------
u = UUID(want)


def set_int():
    u.int = 0


def set_new():
    u.foo = 1


def set_is_safe():
    u.is_safe = SafeUUID.safe


def set_prop():
    u.hex = "x"


err("immutable_int:", set_int)
err("immutable_new:", set_new)
err("immutable_is_safe:", set_is_safe)
err("immutable_prop:", set_prop)
err("setattr_builtin:", lambda: setattr(u, "version", 4))
show("no_dict:", hasattr(u, "__dict__"))
show("unchanged:", u)

# 7. Properties ------------------------------------------------------------------
u = UUID("a8098c1a-f86e-11da-bd1a-00112444be1e")
show("str:", str(u))
show("repr:", repr(u))
show("hex:", u.hex)
show("urn:", u.urn)
show("int:", hex(u.int), int(u) == u.int, u.__int__() == u.int)
show("bytes:", u.bytes, type(u.bytes).__name__)
show("bytes_le:", u.bytes_le)
show("bytes_roundtrip:", UUID(bytes=u.bytes) == u, UUID(bytes_le=u.bytes_le) == u)
show("fields:", tuple(hex(f) for f in u.fields), type(u.fields).__name__)
show("fields_roundtrip:", UUID(fields=u.fields) == u)
show(
    "field_attrs:",
    hex(u.time_low),
    hex(u.time_mid),
    hex(u.time_hi_version),
    hex(u.clock_seq_hi_variant),
    hex(u.clock_seq_low),
    hex(u.node),
)
show("time_clock_seq:", hex(u.time), hex(u.clock_seq))
show("variant_version:", u.variant, u.version)
show("is_safe:", u.is_safe)
show("int_types:", type(u.int).__name__, type(u.time_low).__name__, type(u.node).__name__)
big = UUID(int=(1 << 128) - 1)
show("big:", big, big.int, hex(big.time), hex(big.clock_seq), hex(big.node), big.bytes)
zero = UUID(int=0)
show("zero:", zero, zero.int, zero.fields, zero.bytes, zero.bytes_le, zero.version, zero.variant)

variants = {
    "ncs": UUID(int=0x7FFF << 48),
    "rfc": UUID(int=0x8000 << 48),
    "rfc_high": UUID(int=0xBFFF << 48),
    "ms": UUID(int=0xC000 << 48),
    "ms_high": UUID(int=0xDFFF << 48),
    "future": UUID(int=0xE000 << 48),
    "future_high": UUID(int=0xFFFF << 48),
}
for name, v in variants.items():
    show("variant:", name, v.variant, v.version)
for ver in range(0, 16):
    show("version_nibble:", ver, UUID(int=(0x8000 << 48) | (ver << 76)).version)
show("version_non_rfc:", UUID(int=5 << 76).version, UUID(int=(0xC000 << 48) | (5 << 76)).version)

# 8. Comparison, hashing -----------------------------------------------------------
a, b = UUID(int=1), UUID(int=2)
show("order:", a < b, a <= b, a <= a, b > a, b >= a, a >= a, a != b, a == a, a == UUID(int=1))
show("order_neg:", b < a, b <= a, a > b, a >= b, a == b)
show("vs_other:", a == "x", a != "x", a == 1, a == None, a.__eq__(1), a.__lt__(1), a.__ge__("x"))
for op in ("<", "<=", ">", ">="):
    err("order_type:" + op, lambda op=op: eval("a " + op + " 1"))
show("hash:", hash(a) == hash(1), hash(UUID(int=(1 << 127) + 3)) == hash((1 << 127) + 3))
show("hash_big:", hash(UUID(int=(1 << 128) - 1)) == hash((1 << 128) - 1))
show("dict_key:", {a: "one", b: "two"}[UUID(int=2)])
show("set:", len({a, UUID(int=1), b}), sorted(map(int, {b, a})))
show("sorted:", [int(x) for x in sorted([UUID(int=5), UUID(int=3), UUID(int=9)])])
show("max_min:", int(max(a, b)), int(min(a, b)))
show("bool:", bool(UUID(int=0)), bool(UUID(int=1)))

# 9. Subclassing -----------------------------------------------------------------------
class MyUUID(UUID):
    __slots__ = ()


mu = MyUUID(int=7)
show("subclass:", repr(mu), mu == UUID(int=7), UUID(int=7) == mu, isinstance(mu, UUID), mu.version)
show("subclass_hash:", hash(mu) == hash(UUID(int=7)), mu < UUID(int=8))
err("subclass_setattr:", lambda: setattr(mu, "x", 1))


class LoudUUID(UUID):
    def __str__(self):
        return "loud:" + UUID.__str__(self)


lu = LoudUUID(int=1)
show("subclass_str:", str(lu), repr(lu), lu.urn)

# 10. Pickle / copy ----------------------------------------------------------------------
cases = [
    UUID(want),
    UUID(int=0),
    UUID(int=(1 << 128) - 1),
    UUID(int=42, is_safe=SafeUUID.safe),
    UUID(int=43, is_safe=SafeUUID.unsafe),
    uuid3(NAMESPACE_DNS, "python.org"),
]
for case in cases:
    for proto in range(0, pickle.HIGHEST_PROTOCOL + 1):
        again = pickle.loads(pickle.dumps(case, proto))
        assert again == case and again.is_safe is case.is_safe and type(again) is UUID, (case, proto)
    cp = copy.copy(case)
    dc = copy.deepcopy(case)
    show("copy:", case, cp == case, dc == case, cp.is_safe is case.is_safe, dc.is_safe is case.is_safe, cp is case, dc is case)
show("pickle_subclass:", repr(pickle.loads(pickle.dumps(MyUUID(int=9)))))
show("pickle_in_container:", pickle.loads(pickle.dumps({"k": [UUID(int=1), UUID(int=2)]})))

st = UUID(int=42, is_safe=SafeUUID.safe).__getstate__()
show("getstate_safe:", st)
show("getstate_unknown:", UUID(int=42).__getstate__())
show("getstate_unsafe:", UUID(int=42, is_safe=SafeUUID.unsafe).__getstate__())
fresh = object.__new__(UUID)
err("fresh_int:", lambda: fresh.int)
err("fresh_str:", lambda: str(fresh))
fresh.__setstate__(st)
show("setstate:", fresh == UUID(int=42), fresh.is_safe is SafeUUID.safe)
fresh2 = object.__new__(UUID)
fresh2.__setstate__({"int": 5})
show("setstate_default:", fresh2, fresh2.is_safe is SafeUUID.unknown)
err("setstate_missing:", lambda: object.__new__(UUID).__setstate__({}))
show("reduce_ex:", UUID(int=1).__reduce_ex__(2)[1], UUID(int=1).__reduce_ex__(2)[2])

# 11. Deterministic generators --------------------------------------------------------------
show("uuid3_dns:", uuid3(NAMESPACE_DNS, "python.org"))
show("uuid3_dns_bytes:", uuid3(NAMESPACE_DNS, b"python.org"))
show("uuid3_bytearray:", uuid3(NAMESPACE_DNS, bytearray(b"python.org")))
show("uuid3_url:", uuid3(NAMESPACE_URL, "https://python.org/"))
show("uuid3_oid:", uuid3(NAMESPACE_OID, "1.2.3.4"))
show("uuid3_x500:", uuid3(NAMESPACE_X500, "cn=test"))
show("uuid3_empty:", uuid3(NAMESPACE_DNS, ""), uuid3(NAMESPACE_DNS, b""))
show("uuid3_unicode:", uuid3(NAMESPACE_DNS, "ユニコードé\U0001f600"))
show("uuid3_custom_ns:", uuid3(UUID(int=0), "x"), uuid3(UUID(int=(1 << 128) - 1), "x"))
show("uuid5_dns:", uuid5(NAMESPACE_DNS, "python.org"))
show("uuid5_dns_bytes:", uuid5(NAMESPACE_DNS, b"python.org"))
show("uuid5_bytearray:", uuid5(NAMESPACE_DNS, bytearray(b"python.org")))
show("uuid5_url:", uuid5(NAMESPACE_URL, "https://python.org/"))
show("uuid5_oid:", uuid5(NAMESPACE_OID, "1.2.3.4"))
show("uuid5_x500:", uuid5(NAMESPACE_X500, "cn=test"))
show("uuid5_empty:", uuid5(NAMESPACE_DNS, ""), uuid5(NAMESPACE_DNS, b""))
show("uuid5_unicode:", uuid5(NAMESPACE_DNS, "ユニコードé\U0001f600"))
for fn in (uuid3, uuid5):
    r = fn(NAMESPACE_DNS, "python.org")
    show("hashed_meta:", fn.__name__, r.version, r.variant, r.is_safe, type(r).__name__)
    err("hashed_bad_name:" + fn.__name__, lambda fn=fn: fn(NAMESPACE_DNS, 5))
    err("hashed_bad_ns:" + fn.__name__, lambda fn=fn: fn("not-a-uuid", "x"))
    err("hashed_surrogate:" + fn.__name__, lambda fn=fn: fn(NAMESPACE_DNS, "\ud800"))
    err("hashed_missing:" + fn.__name__, lambda fn=fn: fn(NAMESPACE_DNS))
    err("hashed_kw:" + fn.__name__, lambda fn=fn: fn(namespace=NAMESPACE_DNS, name="python.org"))

# 12. uuid4 ----------------------------------------------------------------------------------------
seen = set()
ok = True
for _ in range(200):
    r = uuid4()
    ok = ok and type(r) is UUID and r.version == 4 and r.variant == RFC_4122 and len(str(r)) == 36
    ok = ok and r.is_safe is SafeUUID.unknown and 0 <= r.int < (1 << 128)
    seen.add(r)
show("uuid4_props:", ok, len(seen))
err("uuid4_args:", lambda: uuid4(1))

# 13. getnode ------------------------------------------------------------------------------------------
n1, n2 = getnode(), getnode()
show("getnode_props:", type(n1).__name__, 0 <= n1 < (1 << 48), n1 == n2)
err("getnode_args:", lambda: getnode(1))

# 14. uuid1 -----------------------------------------------------------------------------------------------
u1a = uuid1(node=0x112233445566, clock_seq=0x1234)
u1b = uuid1(node=0x112233445566, clock_seq=0x1234)
show(
    "uuid1_fixed:",
    type(u1a).__name__,
    u1a.version,
    u1a.variant == RFC_4122,
    hex(u1a.node),
    hex(u1a.clock_seq),
    u1a.clock_seq_low,
    u1a.clock_seq_hi_variant,
    u1b.time > u1a.time,
    u1a != u1b,
    u1a.is_safe is SafeUUID.unknown,
)
show("uuid1_clock_seq_masked:", uuid1(node=1, clock_seq=0xFFFF).clock_seq, uuid1(node=1, clock_seq=0x3FFF).clock_seq, uuid1(node=1, clock_seq=0).clock_seq)
show("uuid1_clock_seq_neg:", uuid1(node=1, clock_seq=-1).clock_seq)
show("uuid1_node_zero:", uuid1(node=0, clock_seq=0).node)
show("uuid1_node_max:", hex(uuid1(node=(1 << 48) - 1, clock_seq=1).node))
u1d = uuid1()
show("uuid1_default:", u1d.version, u1d.variant == RFC_4122, 0 <= u1d.node < (1 << 48), u1d.node == getnode(), 0 <= u1d.clock_seq < (1 << 14))
err("uuid1_bad_node:", lambda: uuid1(node=1 << 48))
err("uuid1_bad_node_neg:", lambda: uuid1(node=-1))
err("uuid1_bad_node_type:", lambda: uuid1(node="x"))
err("uuid1_bad_clock:", lambda: uuid1(clock_seq="x"))
err("uuid1_too_many:", lambda: uuid1(1, 2, 3))
err("uuid1_bad_kw:", lambda: uuid1(foo=1))
stamps = [uuid1(node=1, clock_seq=1).time for _ in range(500)]
show("uuid1_monotonic:", all(x < y for x, y in zip(stamps, stamps[1:])), len(set(stamps)))
now = uuid1()
show("uuid1_epoch:", 140_000_000_000_000_000 < now.time < 160_000_000_000_000_000 or now.time)
import random

random.seed(12345)
seeded = [uuid1(node=1).clock_seq for _ in range(4)]
random.seed(12345)
show("uuid1_seeded_clock_seq:", seeded)
random.seed(12345)
show("uuid1_seeded_repeat:", seeded == [uuid1(node=1).clock_seq for _ in range(4)])
random.seed(12345)
show("uuid1_seed_values:", seeded[0] == random.getrandbits(14))
show("uuid1_keywords:", uuid1(clock_seq=5, node=6).node, uuid1(None, None).version)

# 15. Misc ------------------------------------------------------------------------------------------------
show("sys_modules:", uuid is sys.modules["uuid"])
show("isinstance:", isinstance(uuid4(), UUID), type(NAMESPACE_DNS) is UUID)
show("str_roundtrip:", all(UUID(str(x)) == x for x in (u, big, zero, uuid4(), uuid1())))
show("hex_roundtrip:", all(UUID(x.hex) == x for x in (u, big, zero)))
show("urn_roundtrip:", all(UUID(x.urn) == x for x in (u, big, zero)))
show("bytes_swap_involution:", UUID(bytes_le=u.bytes) .bytes_le == u.bytes)
import weakref

wr = weakref.ref(u)
show("weakref:", wr() is u)
show("class_attrs:", UUID.__name__, UUID.__qualname__, UUID.__bases__, type(UUID.__dict__["int"]).__name__ in ("property", "member_descriptor"))
show("format:", f"{u}", "%s" % u, "{}".format(u), f"{u!r}")
show("list_repr:", [UUID(int=1)], (UUID(int=2),))
