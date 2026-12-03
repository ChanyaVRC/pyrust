# Issue #3765: float hex / __getformat__ (L5), PEP 682 'z' format option (L6),
# printf '%' with flags/width (L7), str.format recursion limit (L8) and
# struct float packing edge cases (L12), all pinned against CPython 3.12.3.
# NaN *sign* cases are deliberately absent: pyrust floats do not carry a NaN sign.
import struct, sys
from decimal import Decimal

def t(label, f):
    try:
        print(label, "->", repr(f()))
    except BaseException as e:
        print(label, "-> EXC", type(e).__name__, e)

# L5
for s in ["0x.8", " 0x1 ", "  -0x.fp-2\t\n", "inf", "-infinity", "nan", "  +NaN  ", "0x1.", "1.8p1", "0x.", "", "0x1p", "0x1p10000", "0x", "-", "+0x1", "0x1p-2000", "0x1p-1074", "0x1p-1075", "0x1.fffffffffffff8p1023", "0x1.fffffffffffffp1023", "0X1P3", "1", "0x1 2", "0x1p+", "0x1_0", "infx", "iNf", "-INFINITY", "+inf", "nano", "0x1p1p1", "0x.p1", "0x.1p", "00x1", "0x00000000000000000000000000000001.8", "0x0.0000000000000000000000000000000000000000000000000000000000000001p64", " 0x1", "0x1\x00", "0x1.8p1 ", "0x1.8p1x", "-0x0", "-0x0p5", "0x1p-9999999999999999999", "0x1p99999999999999999999", "0x1.8", ".8", "8.", "ab", "0xg", "0x1P+3", "infinity", "nan(1)", "  \t", "0x7fffffffffffffffffffffff", "0x1.0000000000000000001p0", "0x1.00000000000008p0", "0x1.00000000000018p0"]:
    t("fromhex(%r)" % s, lambda: float.fromhex(s))
t("fromhex(1)", lambda: float.fromhex(1))
t("fromhex(b'1')", lambda: float.fromhex(b"1"))
t("fromhex()", lambda: float.fromhex())
t("fromhex strsub", lambda: float.fromhex(type("S", (str,), {})("0x1")))
class F(float): pass
t("F.fromhex", lambda: type(F.fromhex("0x1")).__name__)
t("getformat double", lambda: float.__getformat__("double"))
t("getformat float", lambda: float.__getformat__("float"))
t("getformat invalid", lambda: float.__getformat__("invalid"))
t("getformat int", lambda: float.__getformat__(1))
t("getformat none", lambda: float.__getformat__())
t("(1.0).__getformat__", lambda: (1.0).__getformat__("double"))
t("setformat", lambda: float.__setformat__)
t("set_format", lambda: float.__set_format__)
t("getformat in dir", lambda: "__getformat__" in dir(float))
t("getformat type", lambda: type(float.__dict__["__getformat__"]).__name__)
t("fromhex name", lambda: (float.fromhex.__name__, float.fromhex.__qualname__))
t("getformat name", lambda: (float.__getformat__.__name__, float.__getformat__.__qualname__))

# L6
for v, spec in [(-0.001, "z.1f"), (-0.0, "z.2f"), (-0.0, "+z.1f"), (-0.0, " z.1f"), (-0.001, "z.1e"), (-0.0, "z.1e"), (-0.001, "z.1g"), (-0.0001, "z.1%"), (-0.0, "z"), (-0.0, "zg"), (-0.0, "zr"), (-1e-9, "zf"), (-0.5, "z.0f"), (-0.4, "z.0f"), (-0.5, "z"), (-0.0, "z>8.1f"), (-0.001, "<+z8.1f"), (-0.0, "z08.1f"), (-0.0, "0z8.1f"), (-0.0, "z#.0f"), (-0.0, "#z.0f"), (-0.0, ",z.1f"), (-0.0, "z,.1f"), (-0.0, "z_.1f"), (-0.0, "zz.1f"), (-0.0, "z+.1f"), (-0.0, "z n"), (-0.0, "zn"), (-0.0, "z.1n"), (-0.0, "z=8.1f"), (-0.0, "=z8.1f"), (-0.0, "^z10.1f"), (float("-inf"), "zf"), (-0.0, "zF"), (-0.0, "zE"), (-0.0, "zG"), (-0.0, "z.3%"), (-0.0, "z10"), (-1.0, "z.1f"), (-0.04, "z.1f"), (-0.05, "z.1f"), (-0.06, "z.1f"),
    (-0, "z.1f"), (-0, "zd"), (1, "zd"), (1, "z"), (1, "zx"), (1, "zn"), (1, "zc"), (1, "zf"), (1, "ze"), (1, "z%"), (True, "zd"), (True, "zf"),
    ("a", "zs"), ("a", "z"), ("a", "z>3"), (b"a", "z"),
    (complex(-0.001, -0.001), "z.1f"), (complex(-0.0, -0.0), "z.1f"), (complex(-0.0, -0.0), "z"), (complex(-0.0, -0.0), "zg"), (complex(-0.0, 0.0), "z.1f"), (complex(0.0, -0.0), "z.1f"), (complex(-0.001, -0.0), "z.1e"), (complex(-0.0, -0.0), "z.0f"), (complex(-0.0, -0.0), "z.1n"), (complex(-0.0,-0.0), "+z.1f"), (complex(-0.0,-0.0), "z10.1f"), (complex(-0.0,-0.0), "z#.0f"), (complex(-0.0,-0.0), "zr"),
    (Decimal("-0.001"), "z.1f"), (Decimal("-0.0"), "z.1f"), (Decimal("-0"), "z"), (Decimal("-0.001"), "z"), (Decimal("-0.001"), "z.1e"), (Decimal("-0.001"), "z.1g"), (Decimal("-0.001"), "z.1%"), (Decimal("-0.0"), "zf"), (Decimal("-0.5"), "z.0f"), (Decimal("-0.4"), "z.0f"), (Decimal("-1.5"), "z.0f"), (Decimal("-0.001"), "+z.1f"), (Decimal("-0.001"), "z010.1f"), (Decimal("-0.001"), "z,.1f"), (Decimal("-0.001"), "zn"), (Decimal("-0.001"), "zF"), (Decimal("-0.001"), "zE"), (Decimal("-0.001"), "zG"), (Decimal("-0.001"), "zd"), (Decimal("-0.001"), "zs"), (Decimal("-0.001"), "zq"), (Decimal("-Infinity"), "zf"), (Decimal("-NaN"), "zf"), (Decimal("-0.001"), "z.0f"), (Decimal("-0.001"), "z.2f"), (Decimal("-0.001"), "z.3f"),
    ]:
    t("format(%r, %r)" % (v, spec), lambda: format(v, spec))
t("f-string", lambda: f"{-0.001:z.1f}")
t("str.format", lambda: "{:z.1f}".format(-0.001))
t("str.format n", lambda: "{:z.1f}|{:z.1f}".format(-0.001, 0.5))
t("float.__format__", lambda: (-0.001).__format__("z.1f"))
t("int.__format__", lambda: (1).__format__("z.1f"))
t("int big", lambda: format(-10**30, "z.1f"))
import fractions
t("Fraction", lambda: format(fractions.Fraction(-1, 1000), "z.1f"))
t("Fraction", lambda: format(fractions.Fraction(-1, 1000), "z"))
t("bool z", lambda: format(True, "z"))
t("bytes % z", lambda: "%z" % 1)

# L7
for fmt, args in [("%5%", ()), ("%5%", (1,)), ("%-5%", ()), ("%*%", (5,)), ("%*%", ()), ("%%", ()), ("%%", (1,)), ("%5%", 1), ("%-5%", (1,)), ("%.2%", ()), ("%05%", ()), ("%+%", ()), ("% %", ()), ("%#%", ()), ("%5.2%", ()), ("%(a)%", {"a": 1}), ("%(a)5%", {"a": 1}), ("%(a)%", ()), ("%l%", ()), ("%ld%%", (1,)), ("%5%%", ()), ("%5%", {}), ("%(a)s %5%", {"a": 1}), ("%.*%", ()), ("%.*%", (3,)), ("%*.*%", (3,4)), ("%-*%", (3,)), ("%5%", [1]), ("%5%d", ()), ("%5%", None), ("%hhh%", ()), ("%5", ()), ("%", ()), ("%5%s", (1,)), ("%s%5%", (1,)), ("%5%s", ("a",)), ("%5%", {"a": 1}), ("%(a)5%", ())]:
    t("%r %% %r" % (fmt, args), lambda: fmt % args)
    t("b%r %% %r" % (fmt, args), lambda: fmt.encode() % args)
    t("ba%r %% %r" % (fmt, args), lambda: bytearray(fmt.encode()) % args)

# L8
for fmt, args in [("{:{:{}}}", (1, 2, 3)), ("{:{}}", (1, 5)), ("{:{:{}}}", ()), ("{0:{1:{2}}}", (1, 2, 3)), ("{:{:{:{}}}}", (1, 2, 3, 4)), ("{:{}{}}", (1, 2, 3)), ("{:{}}}", (1, 5)), ("{:{:}}", (1, 2)), ("{:{:{}}", (1, 2, 3)), ("{0:{1:}}", (1, 2)), ("{0:{1:{2:{3}}}}", (1, 2, 3, 4)), ("{:{:{}}}}", (1,2,3)), ("{a:{b:{c}}}", ()), ("{:{!r}}", (1, 2)), ("{:{x}}", (1,)), ("{:{}}", (1,)), ("{:>{}} {:>{}}", ("a", 3, "b", 3)), ("{:{}{:}}", (1, 2, 3)), ("{:}{:{}}", (1, 2, 3)), ("{:{{}}", (1,)), ("{:{:{}", (1,2,3)), ("{:{:{", (1,2,3)),("{:{:", (1,2,3)),("{:{:{}", (1,2,3)),("{:{:x}}", (1,5)), ("{:{:{}}} {}", (1,2,3,4))]:
    t("%r.format(*%r)" % (fmt, args), lambda: fmt.format(*args))
t("fmt a", lambda: "{a:{b:{c}}}".format(a=1, b=2, c=3))
t("format_map", lambda: "{a:{b:{c}}}".format_map({"a": 1, "b": 2, "c": 3}))
import string
t("Formatter", lambda: string.Formatter().format("{:{:{}}}", 1, 2, 3))
t("Formatter2", lambda: string.Formatter().format("{:{}}", 1, 5))
t("f-string nested", lambda: f"{1:{2:{3}}}")
t("f-string nested2", lambda: f"{1:{2}}")
t("format() spec", lambda: format(1, "{}"))
t("vformat", lambda: string.Formatter().vformat("{:{:{}}}", (1,2,3), {}))
t("format_field recursion", lambda: string.Formatter().format("{0:{1:{2}}}", 1, 2, 3))

# L12
for fmt, v in [("<e", float("nan")), (">e", float("nan")), ("<e", float("inf")), ("<e", float("-inf")), ("<e", 1e10), ("<e", 65504.0), ("<e", 65519.9), ("<e", 65520.0), ("<e", -65520.0), ("<e", 6e-8), ("<e", 5.960464477539063e-08), ("<e", 2.9802322387695312e-08), ("<e", 2.98023223876953e-08),("<e", 1e-10), ("<e", 0.0), ("<e", -0.0),
    ("<f", float("nan")), (">f", float("nan")), ("<f", float("inf")), ("<f", 1e39), ("<f", 3.4028235677973366e38), ("<f", 3.4028235677973362e38), ("<f", -1e39), ("<f", 1e-50), ("<f", 1e-45), ("<f", 7e-46), ("<f", 0.7e-45),
    ("<d", float("nan")), ("<d", float("inf")), ("<d", 1e308), ("<d", 5e-324),
    ("<d", 10**400), ("<f", 10**400), ("<e", 10**400), ("<d", -10**400), ("<f", -10**400), ("<e", -10**400), ("<d", 10**308), ("<f", 10**39), ("<f", 10**38), ("<e", 10**5), ("<e", 10**4), ("<d", 2**1024), ("<d", 2**1024-1), ("<d", 2**1023), ("<d", 2**1024 - 2**970), ("<d", 2**1024 - 2**971), ("<f", 2**128), ("<f", 2**128-2**103), ("<f", 2**128 - 2**104), ("<e", 2**16), ("<e", 65520), ("<e", 65519),
    ("<d", True), ("<d", "a"), ("<f", "a"), ("<e", "a"), ("<d", None), ("<d", 1+2j), ("<e", b"a"),
    ("<d", 10**30), ("<d", 2**53+1),
    ("<d", fractions.Fraction(1, 3)), ("<e", fractions.Fraction(1, 3)),
    ]:
    t("pack(%r, %s)" % (fmt, repr(v)[:30]), lambda: struct.pack(fmt, v))
class FF:
    def __float__(self): return 1.5
class II:
    def __index__(self): return 10**400
class FI:
    def __float__(self): return 2.5
    def __index__(self): return 10**400
t("pack FF", lambda: struct.pack("<d", FF()))
t("pack II", lambda: struct.pack("<d", II()))
t("pack FI", lambda: struct.pack("<d", FI()))
t("pack FI e", lambda: struct.pack("<e", FI()))
t("pack_into", lambda: struct.pack_into("<d", bytearray(8), 0, 10**400))
t("Struct pack", lambda: struct.Struct("<d").pack(10**400))
t("Struct pack_into", lambda: struct.Struct("<e").pack_into(bytearray(8), 0, 10**400))
t("pack d d", lambda: struct.pack("<dd", 1.0, 10**400))
t("pack native d", lambda: struct.pack("d", 10**400))
t("pack native f", lambda: struct.pack("f", 10**400))
t("pack native f", lambda: struct.pack("@e", 1e10))
t("pack native f", lambda: struct.pack("@f", 1e39))
t("pack =f", lambda: struct.pack("=f", 1e39))
t("pack =d", lambda: struct.pack("=d", 10**400))
t("pack 2e", lambda: struct.pack("<2e", 1.0, float("nan")))
# unpack
for fmt, b in [("<e", b"\x00~"), (">e", b"~\x00"), ("<e", b"\x01~"), ("<e", b"\x00\xfe"), ("<e", b"\x00\xfc"), ("<e", b"\x00|"), ("<f", b"\x00\x00\xc0\x7f"), ("<d", b"\x00\x00\x00\x00\x00\x00\xf8\x7f"), ("<d", b"\x00\x00\x00\x00\x00\x00\xf8\xff"), ("<f", b"\x00\x00\xc0\xff")]:
    t("unpack(%r,%r)" % (fmt, b), lambda: struct.unpack(fmt, b))
t("nan bits", lambda: struct.pack("<d", float("nan")))
t("nan unpack->pack", lambda: struct.pack("<e", struct.unpack("<d", b"\x01\x00\x00\x00\x00\x00\xf8\x7f")[0]))
t("nan unpack->pack", lambda: struct.pack("<e", struct.unpack("<d", b"\x00\x00\x00\x00\x00\x00\xf0\x7f")[0]))
