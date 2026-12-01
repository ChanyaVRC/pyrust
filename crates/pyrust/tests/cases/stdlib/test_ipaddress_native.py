import ipaddress
import pickle
import sys


def expect_error(exc_type, fn, *args, msg_contains=None, exact_msg=None, **kwargs):
    try:
        fn(*args, **kwargs)
    except Exception as exc:
        assert type(exc) is exc_type, (
            f"expected {exc_type.__name__}, got {type(exc).__name__}: {exc}"
        )
        if exact_msg is not None:
            assert str(exc) == exact_msg, f"expected {exact_msg!r}, got {str(exc)!r}"
        if msg_contains is not None:
            assert msg_contains in str(exc), (
                f"expected {msg_contains!r} in {str(exc)!r}"
            )
        return
    raise AssertionError(f"expected {exc_type.__name__} to be raised")


# ── 1. Module metadata, constants, exceptions, MRO, slots, docstrings ────────

assert ipaddress.IPV4LENGTH == 32
assert ipaddress.IPV6LENGTH == 128
assert ipaddress.__version__ == "1.0"
assert not hasattr(ipaddress, "__all__")
assert issubclass(ipaddress.AddressValueError, ValueError)
assert issubclass(ipaddress.NetmaskValueError, ValueError)
assert ipaddress.AddressValueError.__module__ == "ipaddress"
assert ipaddress.NetmaskValueError.__module__ == "ipaddress"
assert "IPv4/IPv6" in ipaddress.__doc__
assert "address" in ipaddress.AddressValueError.__doc__.lower()
assert "netmask" in ipaddress.NetmaskValueError.__doc__.lower()
assert "Take an IP" in ipaddress.ip_address.__doc__
assert "Summarize" in ipaddress.summarize_address_range.__doc__
assert "Collapse" in ipaddress.collapse_addresses.__doc__

# Public exports from `from ipaddress import *`
star_ns = {}
exec("from ipaddress import *", star_ns)
star_names = sorted(k for k in star_ns if not k.startswith("__") and k != "functools")
print("star_exports:", star_names)

# Exact MROs
for name in [
    "_IPAddressBase",
    "_BaseAddress",
    "_BaseNetwork",
    "_BaseV4",
    "_BaseV6",
    "IPv4Address",
    "IPv6Address",
    "IPv4Network",
    "IPv6Network",
    "IPv4Interface",
    "IPv6Interface",
]:
    cls = getattr(ipaddress, name)
    print("mro", name, [c.__name__ for c in cls.__mro__])

# __slots__ vs __dict__
assert not hasattr(ipaddress.IPv4Address("1.2.3.4"), "__dict__")
assert not hasattr(ipaddress.IPv6Address("::1"), "__dict__")
assert hasattr(ipaddress.IPv4Network("1.2.3.0/24"), "__dict__")
assert hasattr(ipaddress.IPv6Network("2001:db8::/32"), "__dict__")
assert hasattr(ipaddress.IPv4Interface("1.2.3.4/24"), "__dict__")
assert hasattr(ipaddress.IPv6Interface("2001:db8::1/64"), "__dict__")
print("meta_ok")

# ── 2. IPv4Address parsing, errors, formatting, arithmetic, flags ────────────

a = ipaddress.IPv4Address("192.0.2.1")
assert a == ipaddress.IPv4Address(0xC0000201)
assert a == ipaddress.IPv4Address(b"\xc0\x00\x02\x01")
assert a == ipaddress.IPv4Address(a)
assert ipaddress.IPv4Address(True) == ipaddress.IPv4Address("0.0.0.1")
assert ipaddress.IPv4Address(False) == ipaddress.IPv4Address("0.0.0.0")
assert int(a) == 0xC0000201
assert a._ip == 0xC0000201
assert a.version == 4
assert a.max_prefixlen == 32
assert a.packed == b"\xc0\x00\x02\x01"
assert a.compressed == "192.0.2.1"
assert a.exploded == "192.0.2.1"
assert a.reverse_pointer == "1.2.0.192.in-addr.arpa"
assert hash(a) == hash(hex(int(a)))
assert a.__reduce__() == (ipaddress.IPv4Address, (0xC0000201,))
assert pickle.loads(pickle.dumps(a)) == a

# Exact IPv4Address error types & messages (including CVE-2021-29921 leading zeros)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "",
    exact_msg="Address cannot be empty",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3",
    exact_msg="Expected 4 octets in '1.2.3'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.4.5",
    exact_msg="Expected 4 octets in '1.2.3.4.5'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.",
    exact_msg="Empty octet not permitted in '1.2.3.'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.a",
    exact_msg="Only decimal digits permitted in 'a' in '1.2.3.a'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.1234",
    exact_msg="At most 3 characters permitted in '1234' in '1.2.3.1234'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "01.2.3.4",
    exact_msg="Leading zeros are not permitted in '01' in '01.2.3.4'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.00",
    exact_msg="Leading zeros are not permitted in '00' in '1.2.3.00'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.256",
    exact_msg="Octet 256 (> 255) not permitted in '1.2.3.256'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    "1.2.3.4/24",
    exact_msg="Unexpected '/' in '1.2.3.4/24'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    ipaddress.IPv4Interface("192.0.2.1/24"),
    exact_msg="Unexpected '/' in IPv4Interface('192.0.2.1/24')",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    -1,
    exact_msg="-1 (< 0) is not permitted as an IPv4 address",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    2**32,
    exact_msg="4294967296 (>= 2**32) is not permitted as an IPv4 address",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    b"\x01\x02\x03",
    exact_msg="b'\\x01\\x02\\x03' (len 3 != 4) is not permitted as an IPv4 address",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv4Address,
    bytearray(4),
    msg_contains="Expected 4 octets",
)

# IPv4Address formatting
for spec in [
    "",
    "s",
    ">20s",
    "b",
    "x",
    "X",
    "n",
    "#b",
    "#x",
    "#X",
    "#n",
    "_b",
    "_x",
    "_X",
    "_n",
    "#_b",
    "#_x",
    "#_X",
    "#_n",
]:
    print("v4fmt", repr(spec), repr(format(a, spec)))

expect_error(TypeError, format, a, "08x")
expect_error(TypeError, format, a, "d")

# IPv4Address arithmetic & overflow
assert a + 1 == ipaddress.IPv4Address("192.0.2.2")
assert a + True == ipaddress.IPv4Address("192.0.2.2")
assert a - 1 == ipaddress.IPv4Address("192.0.2.0")
expect_error(ipaddress.AddressValueError, lambda: ipaddress.IPv4Address("255.255.255.255") + 1)
expect_error(ipaddress.AddressValueError, lambda: ipaddress.IPv4Address("0.0.0.0") - 1)
expect_error(TypeError, lambda: a + "1")
expect_error(TypeError, lambda: a - a)

# IPv4Address RFC boundary flags
v4_boundaries = [
    "0.0.0.0",
    "0.255.255.255",
    "1.0.0.0",
    "10.0.0.0",
    "10.255.255.255",
    "100.63.255.255",
    "100.64.0.0",
    "100.127.255.255",
    "100.128.0.0",
    "127.0.0.0",
    "127.255.255.255",
    "169.254.0.0",
    "169.254.255.255",
    "172.15.255.255",
    "172.16.0.0",
    "172.31.255.255",
    "172.32.0.0",
    "192.0.0.0",
    "192.0.0.7",
    "192.0.0.8",
    "192.0.0.170",
    "192.0.0.171",
    "192.0.0.172",
    "192.0.2.0",
    "192.0.2.255",
    "192.168.0.0",
    "192.168.255.255",
    "198.18.0.0",
    "198.19.255.255",
    "198.51.100.1",
    "203.0.113.1",
    "224.0.0.0",
    "239.255.255.255",
    "240.0.0.0",
    "255.255.255.255",
]
for s in v4_boundaries:
    ip = ipaddress.IPv4Address(s)
    print(
        "v4flag",
        s,
        ip.is_multicast,
        ip.is_private,
        ip.is_global,
        ip.is_unspecified,
        ip.is_reserved,
        ip.is_loopback,
        ip.is_link_local,
    )

# ── 3. IPv6Address parsing, errors, scope_id, formatting, flags ──────────────

v6 = ipaddress.IPv6Address("2001:db8::1")
assert v6 == ipaddress.IPv6Address(0x20010DB8000000000000000000000001)
assert v6 == ipaddress.IPv6Address(
    b"\x20\x01\x0d\xb8" + b"\x00" * 11 + b"\x01"
)
assert v6 == ipaddress.IPv6Address(v6)
assert v6.version == 6
assert v6.max_prefixlen == 128
assert v6.scope_id is None
assert v6.compressed == "2001:db8::1"
assert v6.exploded == "2001:0db8:0000:0000:0000:0000:0000:0001"
assert v6.reverse_pointer == (
    "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa"
)
assert hash(v6) == hash((int(v6), None))
assert v6.__reduce__() == (ipaddress.IPv6Address, ("2001:db8::1",))
assert pickle.loads(pickle.dumps(v6)) == v6

# IPv6Address formatting
for spec in ["", "s", "<30s", "b", "x", "X", "n", "#x", "_x", "#_X", "#_n", "_b"]:
    print("v6fmt", repr(spec), repr(format(v6, spec)))
expect_error(TypeError, format, v6, "032x")

# IPv6Address scope_id semantics (exact CPython 3.12.3 behavior!)
sc0 = ipaddress.IPv6Address("fe80::1%eth0")
sc1 = ipaddress.IPv6Address("fe80::1%eth1")
nosc = ipaddress.IPv6Address("fe80::1")
assert sc0.scope_id == "eth0"
assert str(sc0) == "fe80::1%eth0"
assert repr(sc0) == "IPv6Address('fe80::1%eth0')"
assert sc0 == ipaddress.IPv6Address("fe80::1%eth0")
assert sc0 != sc1
assert sc0 != nosc
assert hash(sc0) == hash((int(sc0), "eth0"))
assert sc0.__reduce__() == (ipaddress.IPv6Address, ("fe80::1%eth0",))
assert pickle.loads(pickle.dumps(sc0)) == sc0
print(
    "v6_scope_cmp",
    sc0 < sc1,
    sc0 <= sc1,
    sc0 > sc1,
    sc0 >= sc1,
    sc0 < nosc,
    sc0 <= nosc,
    sc0 > nosc,
    sc0 >= nosc,
)
expect_error(ipaddress.AddressValueError, lambda: sc0.exploded)

# Exact IPv6Address error types & messages
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "",
    exact_msg="Address cannot be empty",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2",
    exact_msg="At least 3 parts expected in '1:2'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "::1::2",
    exact_msg="At most one '::' permitted in '::1::2'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    ":1:2:3:4:5:6:7",
    exact_msg="Leading ':' only permitted as part of '::' in ':1:2:3:4:5:6:7'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2:3:4:5:6:7:",
    exact_msg="Trailing ':' only permitted as part of '::' in '1:2:3:4:5:6:7:'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2:3:4:5:6:7:8:9:a",
    exact_msg="At most 8 colons permitted in '1:2:3:4:5:6:7:8:9:a'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2:3:4:5:6:7:8:9",
    exact_msg="Exactly 8 parts expected without '::' in '1:2:3:4:5:6:7:8:9'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2:3:4:5:6:7::8",
    exact_msg="Expected at most 7 other parts with '::' in '1:2:3:4:5:6:7::8'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2:3:4:5:6:7:89abc",
    exact_msg="At most 4 characters permitted in '89abc' in '1:2:3:4:5:6:7:89abc'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "1:2:3:4:5:6:7:gggg",
    exact_msg="Only hex digits permitted in 'gggg' in '1:2:3:4:5:6:7:gggg'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "fe80::1%",
    exact_msg="Invalid IPv6 address: \"'fe80::1%'\"",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "fe80::1%a%b",
    exact_msg="Invalid IPv6 address: \"'fe80::1%a%b'\"",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    "::ffff:01.0.2.1",
    exact_msg="Leading zeros are not permitted in '01' in '01.0.2.1' in '::ffff:01.0.2.1'",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    -1,
    exact_msg="-1 (< 0) is not permitted as an IPv6 address",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    2**128,
    exact_msg=f"{2**128} (>= 2**128) is not permitted as an IPv6 address",
)
expect_error(
    ipaddress.AddressValueError,
    ipaddress.IPv6Address,
    b"\x00" * 15,
    msg_contains="len 15 != 16",
)

# IPv6Address RFC boundary flags (including ipv4_mapped is_private delegation!)
v6_boundaries = [
    "::",
    "::1",
    "::ffff:8.8.8.8",
    "::ffff:10.0.0.1",
    "::ffff:100.64.0.1",
    "::ffff:192.0.2.1",
    "100::1",
    "2001::1",
    "2001:2::1",
    "2001:10::1",
    "2001:db8::1",
    "2001:0000:4136:e378:8000:63bf:3fff:fdd2",
    "2002:c000:0201::1",
    "2606:4700:4700::1111",
    "fc00::1",
    "fd12:3456::1",
    "fe80::1",
    "fec0::1",
    "ff02::1",
]
for s in v6_boundaries:
    ip = ipaddress.IPv6Address(s)
    print(
        "v6flag",
        s,
        ip.is_multicast,
        ip.is_private,
        ip.is_global,
        ip.is_unspecified,
        ip.is_reserved,
        ip.is_loopback,
        ip.is_link_local,
        ip.is_site_local,
        ip.ipv4_mapped,
        ip.sixtofour,
        ip.teredo,
    )

# ── 4. IPv4Network & IPv6Network ─────────────────────────────────────────────

n4 = ipaddress.IPv4Network("192.0.2.0/24")
assert ipaddress.IPv4Network("192.0.2.0/255.255.255.0") == n4
assert ipaddress.IPv4Network("192.0.2.0/0.0.0.255") == n4
assert ipaddress.IPv4Network(("192.0.2.0", 24)) == n4
assert ipaddress.IPv4Network((0xC0000200, 24)) == n4
assert ipaddress.IPv4Network((b"\xc0\x00\x02\x00", 24)) == n4
assert ipaddress.IPv4Network(("192.0.2.1",)) == ipaddress.IPv4Network("192.0.2.1/32")
assert ipaddress.IPv4Network(0xC0000201) == ipaddress.IPv4Network("192.0.2.1/32")
assert ipaddress.IPv4Network(b"\xc0\x00\x02\x01") == ipaddress.IPv4Network("192.0.2.1/32")
assert ipaddress.IPv4Network("192.0.2.1/0.0.0.0", strict=False) == ipaddress.IPv4Network("0.0.0.0/0")
assert ipaddress.IPv4Network("192.0.2.1/255.255.255.255") == ipaddress.IPv4Network("192.0.2.1/32")

expect_error(ValueError, ipaddress.IPv4Network, "192.0.2.1/24", exact_msg="192.0.2.1/24 has host bits set")
expect_error(ipaddress.NetmaskValueError, ipaddress.IPv4Network, ("192.0.2.0", -1), exact_msg="-1 is not a valid netmask")
expect_error(ipaddress.NetmaskValueError, ipaddress.IPv4Network, ("192.0.2.0", 33), exact_msg="33 is not a valid netmask")
expect_error(ipaddress.NetmaskValueError, ipaddress.IPv4Network, "192.0.2.0/255.0.255.0", exact_msg="'255.0.255.0' is not a valid netmask")
expect_error(ipaddress.AddressValueError, ipaddress.IPv4Network, "192.0.2.0/24/16", exact_msg="Only one '/' permitted in '192.0.2.0/24/16'")
expect_error(IndexError, ipaddress.IPv4Network, ())
expect_error(ValueError, ipaddress.IPv4Network, (1, 2, 3))
expect_error(ipaddress.NetmaskValueError, ipaddress.IPv6Network, "2001:db8::/ffff::", exact_msg="'ffff::' is not a valid netmask")
expect_error(ipaddress.NetmaskValueError, ipaddress.IPv6Network, "2001:db8::/129", exact_msg="'129' is not a valid netmask")

# hosts() return types & RFC 3021 / RFC 4291 semantics
n4_32 = ipaddress.IPv4Network("192.0.2.1/32")
n4_31 = ipaddress.IPv4Network("192.0.2.0/31")
n4_30 = ipaddress.IPv4Network("192.0.2.0/30")
assert isinstance(n4_32.hosts(), list) and n4_32.hosts() == [ipaddress.IPv4Address("192.0.2.1")]
assert list(n4_31.hosts()) == [ipaddress.IPv4Address("192.0.2.0"), ipaddress.IPv4Address("192.0.2.1")]
assert list(n4_30.hosts()) == [ipaddress.IPv4Address("192.0.2.1"), ipaddress.IPv4Address("192.0.2.2")]

n6_128 = ipaddress.IPv6Network("2001:db8::1/128")
n6_127 = ipaddress.IPv6Network("2001:db8::/127")
n6_126 = ipaddress.IPv6Network("2001:db8::/126")
assert isinstance(n6_128.hosts(), list) and n6_128.hosts() == [ipaddress.IPv6Address("2001:db8::1")]
assert list(n6_127.hosts()) == [ipaddress.IPv6Address("2001:db8::"), ipaddress.IPv6Address("2001:db8::1")]
assert list(n6_126.hosts()) == [
    ipaddress.IPv6Address("2001:db8::1"),
    ipaddress.IPv6Address("2001:db8::2"),
    ipaddress.IPv6Address("2001:db8::3"),
]

# Lazy iteration & huge-index indexing on IPv6 ::/0
all6 = ipaddress.IPv6Network("::/0")
assert all6.num_addresses == 2**128
assert next(iter(all6)) == ipaddress.IPv6Address("::")
assert next(all6.hosts()) == ipaddress.IPv6Address("::1")
assert all6[0] == ipaddress.IPv6Address("::")
assert all6[2**128 - 1] == ipaddress.IPv6Address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff")
assert all6[-1] == ipaddress.IPv6Address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff")
assert all6[-2**128] == ipaddress.IPv6Address("::")
expect_error(IndexError, lambda: all6[2**128], exact_msg="address out of range")
expect_error(IndexError, lambda: all6[-2**128 - 1], exact_msg="address out of range")
expect_error(TypeError, lambda: n4[0:2])
expect_error(TypeError, len, n4)
assert next(all6.subnets(new_prefix=128)) == ipaddress.IPv6Network("::/128")

# Containment, overlaps, subnets, supernet, compare_networks, address_exclude
expect_error(AttributeError, lambda: "192.0.2.1" in n4)
assert (ipaddress.IPv6Address("::1") in n4) is False
assert (ipaddress.IPv4Network("192.0.2.0/25") in n4) is False
assert n4.compare_networks(ipaddress.IPv4Network("192.0.2.0/24")) == 0
assert n4.compare_networks(ipaddress.IPv4Network("192.0.2.0/25")) == -1
assert ipaddress.IPv4Network("192.0.2.0/25").compare_networks(n4) == 1
expect_error(TypeError, n4.compare_networks, n6_126)

assert list(n4_32.subnets()) == [n4_32]
expect_error(ValueError, lambda: list(n4.subnets(prefixlen_diff=-1)), exact_msg="prefix length diff must be > 0")
expect_error(ValueError, lambda: list(n4.subnets(new_prefix=23)), exact_msg="new prefix must be longer")
expect_error(ValueError, lambda: list(n4.subnets(prefixlen_diff=2, new_prefix=26)), exact_msg="cannot set prefixlen_diff and new_prefix")
expect_error(ValueError, lambda: list(n4.subnets(prefixlen_diff=9)), exact_msg="prefix length diff 33 is invalid for netblock 192.0.2.0/24")

assert ipaddress.IPv4Network("0.0.0.0/0").supernet() == ipaddress.IPv4Network("0.0.0.0/0")
expect_error(ValueError, n4.supernet, new_prefix=25, exact_msg="new prefix must be shorter")
expect_error(ValueError, n4.supernet, prefixlen_diff=2, new_prefix=22, exact_msg="cannot set prefixlen_diff and new_prefix")
expect_error(ValueError, n4.supernet, prefixlen_diff=25, exact_msg="current prefixlen is 24, cannot have a prefixlen_diff of 25")
expect_error(ValueError, n4.supernet, prefixlen_diff=-1, exact_msg="negative shift count")

assert list(n4.address_exclude(n4)) == []
expect_error(ValueError, lambda: list(n4.address_exclude(ipaddress.IPv4Network("10.0.0.0/8"))))
expect_error(TypeError, lambda: list(n4.address_exclude(n6_126)))
expect_error(TypeError, lambda: list(n4.address_exclude(ipaddress.IPv4Address("192.0.2.1"))))

# Network RFC flags
for s in [
    "10.0.0.0/8",
    "10.0.0.0/7",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "224.0.0.0/4",
    "240.0.0.0/4",
    "0.0.0.0/32",
    "8.8.8.0/24",
]:
    net = ipaddress.IPv4Network(s, strict=False)
    print(
        "v4netflag",
        s,
        net.is_multicast,
        net.is_private,
        net.is_global,
        net.is_unspecified,
        net.is_reserved,
        net.is_loopback,
        net.is_link_local,
    )

for s in ["::/128", "::1/128", "::ffff:0:0/96", "fc00::/7", "fe80::/10", "fec0::/10", "ff00::/8", "2606:4700::/32"]:
    net = ipaddress.IPv6Network(s)
    print(
        "v6netflag",
        s,
        net.is_multicast,
        net.is_private,
        net.is_global,
        net.is_unspecified,
        net.is_reserved,
        net.is_loopback,
        net.is_link_local,
        net.is_site_local,
    )

# ── 5. IPv4Interface & IPv6Interface ─────────────────────────────────────────

if4_a = ipaddress.IPv4Interface("192.0.2.1/24")
if4_b = ipaddress.IPv4Interface("192.0.2.2/24")
if4_c = ipaddress.IPv4Interface("192.0.2.1/16")
addr4 = ipaddress.IPv4Address("192.0.2.2")
assert if4_a < if4_b
assert if4_c < if4_a  # 192.0.0.0/16 < 192.0.2.0/24
assert (if4_a < addr4) is False
assert (addr4 < if4_a) is True
assert (if4_a > addr4) is True
assert (if4_a == ipaddress.IPv4Address("192.0.2.1")) is False
assert (ipaddress.IPv4Address("192.0.2.1") == if4_a) is False
assert hash(if4_a) == hash((int(if4_a.ip), 24, int(if4_a.network.network_address)))
assert if4_a.__reduce__() == (ipaddress.IPv4Interface, ("192.0.2.1/24",))
assert pickle.loads(pickle.dumps(if4_a)) == if4_a

if6_s = ipaddress.IPv6Interface("fe80::1%eth0/64")
assert str(if6_s) == "fe80::1%eth0/64"
assert if6_s.scope_id == "eth0"
assert if6_s.ip == ipaddress.IPv6Address("fe80::1")
assert if6_s.network == ipaddress.IPv6Network("fe80::/64")
assert if6_s.with_prefixlen == "fe80::1/64"
assert ipaddress.IPv6Interface("::/128").is_unspecified is True
assert ipaddress.IPv6Interface("::/64").is_unspecified is False
assert ipaddress.IPv6Interface("::1/128").is_loopback is True
assert ipaddress.IPv6Interface("::1/64").is_loopback is False
assert pickle.loads(pickle.dumps(ipaddress.IPv6Interface("2001:db8::5/64"))) == ipaddress.IPv6Interface("2001:db8::5/64")
print("interfaces_native_ok")

# ── 6. Module functions ──────────────────────────────────────────────────────

expect_error(ValueError, ipaddress.ip_address, "not-an-ip", exact_msg="'not-an-ip' does not appear to be an IPv4 or IPv6 address")
expect_error(ValueError, ipaddress.ip_network, "not-a-net", exact_msg="'not-a-net' does not appear to be an IPv4 or IPv6 network")
expect_error(ValueError, ipaddress.ip_network, "192.0.2.1/24", exact_msg="192.0.2.1/24 has host bits set")
assert ipaddress.ip_network("192.0.2.1/24", strict=False) == n4
expect_error(ValueError, ipaddress.ip_interface, "not-an-iface", exact_msg="'not-an-iface' does not appear to be an IPv4 or IPv6 interface")

assert ipaddress.v4_int_to_packed(True) == b"\x00\x00\x00\x01"
assert ipaddress.v6_int_to_packed(2**128 - 1) == b"\xff" * 16
expect_error(ValueError, ipaddress.v4_int_to_packed, -1, exact_msg="Address negative or too large for IPv4")
expect_error(ValueError, ipaddress.v4_int_to_packed, 2**32, exact_msg="Address negative or too large for IPv4")
expect_error(AttributeError, ipaddress.v4_int_to_packed, "1")
expect_error(ValueError, ipaddress.v6_int_to_packed, -1, exact_msg="Address negative or too large for IPv6")
expect_error(ValueError, ipaddress.v6_int_to_packed, 2**128, exact_msg="Address negative or too large for IPv6")

# summarize_address_range full-space edge cases & lazy errors
assert list(
    ipaddress.summarize_address_range(
        ipaddress.IPv4Address("0.0.0.0"),
        ipaddress.IPv4Address("255.255.255.255"),
    )
) == [ipaddress.IPv4Network("0.0.0.0/0")]
assert list(
    ipaddress.summarize_address_range(
        ipaddress.IPv6Address("::"),
        ipaddress.IPv6Address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
    )
) == [ipaddress.IPv6Network("::/0")]
gen_bad = ipaddress.summarize_address_range("a", "b")
expect_error(TypeError, next, gen_bad, exact_msg="first and last must be IP addresses, not networks")
expect_error(
    TypeError,
    lambda: list(ipaddress.summarize_address_range(ipaddress.IPv4Address("1.1.1.1"), ipaddress.IPv6Address("::1"))),
)
expect_error(
    ValueError,
    lambda: list(ipaddress.summarize_address_range(ipaddress.IPv4Address("1.1.1.2"), ipaddress.IPv4Address("1.1.1.1"))),
    exact_msg="last IP address must be greater than first",
)

# collapse_addresses: overlapping, subsumed, empty, mixed v4/v6
assert list(ipaddress.collapse_addresses([])) == []
assert list(
    ipaddress.collapse_addresses(
        [
            ipaddress.IPv4Network("192.0.2.0/24"),
            ipaddress.IPv4Network("192.0.2.0/25"),
            ipaddress.IPv4Network("192.0.2.128/26"),
            ipaddress.IPv4Address("192.0.2.200"),
        ]
    )
) == [ipaddress.IPv4Network("192.0.2.0/24")]
assert list(
    ipaddress.collapse_addresses(
        [
            ipaddress.IPv6Network("2001:db8::/33"),
            ipaddress.IPv6Network("2001:db8:8000::/33"),
        ]
    )
) == [ipaddress.IPv6Network("2001:db8::/32")]
expect_error(
    TypeError,
    ipaddress.collapse_addresses,
    [ipaddress.IPv4Address("1.1.1.1"), ipaddress.IPv6Address("::1")],
)
expect_error(
    TypeError,
    lambda: list(
        ipaddress.collapse_addresses(
            [ipaddress.IPv4Address("1.1.1.1"), ipaddress.IPv6Network("2001:db8::/32")]
        )
    ),
)

# get_mixed_type_key
assert ipaddress.get_mixed_type_key(42) is NotImplemented
mixed_all = [
    ipaddress.IPv6Address("2001:db8::1"),
    ipaddress.IPv4Address("192.0.2.1"),
    ipaddress.IPv4Address("10.0.0.1"),
    ipaddress.IPv6Address("::1"),
]
print("mixed_all:", [str(x) for x in sorted(mixed_all, key=ipaddress.get_mixed_type_key)])

# User subclass & module reload
class CustomV4(ipaddress.IPv4Address):
    pass


c4 = CustomV4("10.0.0.1")
assert isinstance(c4, ipaddress.IPv4Address)
assert type(c4 + 1) is CustomV4
assert str(c4 + 1) == "10.0.0.2"

sys.modules.pop("ipaddress", None)
import ipaddress as ipaddress_reloaded

assert ipaddress_reloaded.ip_address("10.0.0.1") == ipaddress_reloaded.IPv4Address("10.0.0.1")
assert isinstance(c4, ipaddress.IPv4Address)
print("all_native_ipaddress_ok")
