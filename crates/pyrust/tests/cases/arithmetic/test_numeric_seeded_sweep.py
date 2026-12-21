# Fixed-seed numeric, bigint, float repr/round, and int_max_str_digits parity sweep (issue #4276).
import decimal, fractions, hashlib, math, struct, sys

Decimal, Fraction = decimal.Decimal, fractions.Fraction


class LCG:
    def __init__(self, seed):
        self.s = seed & 0xFFFFFFFFFFFFFFFF

    def u64(self):
        self.s = (self.s * 6364136223846793005 + 1442695040888963407) & 0xFFFFFFFFFFFFFFFF
        return self.s

    def bits(self, n):
        out = 0
        while n > 0:
            take = 64 if n >= 64 else n
            out = (out << take) | (self.u64() >> (64 - take))
            n -= take
        return out

    def signed(self, n):
        v = self.bits(n)
        return -v if (self.u64() & 1) else v


def digest(items):
    return hashlib.sha256("\n".join(items).encode("utf-8")).hexdigest()[:16]


def catch(fn):
    try:
        return ("OK", fn())
    except Exception as e:
        return ("ERR", type(e).__name__)


def pack_f64(x):
    return struct.pack("!d", x).hex()


def unpack_f64(u):
    return struct.unpack("!d", struct.pack("!Q", u))[0]


# 1. repr(float) & float(repr(x)) round-trip + struct.pack('!d') bit verification
def section_float_repr():
    rng = LCG(0x123456789ABCDEF0)
    vals = [
        0.0, -0.0, float("inf"), float("-inf"), 5e-324, -5e-324,
        2.225073858507201e-308, -2.225073858507201e-308, 2.2250738585072014e-308,
        -2.2250738585072014e-308, 1.7976931348623157e308, -1.7976931348623157e308,
    ]
    for k in (-1074, -1022, -53, -1, 0, 1, 52, 53, 1023):
        u = struct.unpack("!Q", struct.pack("!d", 2.0 ** k))[0]
        vals += [unpack_f64(u + d) for d in (-1, 0, 1) if 0 <= u + d < 0x7FF0000000000000]
    for k in (-323, -308, -16, -5, -4, 0, 15, 16, 17, 308):
        vals += [10.0 ** k, -(10.0 ** k)]
    for i in range(160):
        raw = rng.u64()
        if i < 40:
            raw &= 0x800FFFFFFFFFFFFF
        elif i < 80:
            raw = (raw & 0x800FFFFFFFFFFFFF) | ([1, 2, 1022, 1023, 1024, 2045, 2046][i % 7] << 52)
        if ((raw >> 52) & 0x7FF) == 0x7FF and (raw & 0xFFFFFFFFFFFFF):
            raw &= ~(1 << 52)
        vals.append(unpack_f64(raw))
    rows = []
    for x in vals:
        r = repr(x)
        assert pack_f64(x) == pack_f64(float(r))
        rows.append(f"{r}|{pack_f64(x)}")
    nan_r = repr(float("nan"))
    assert nan_r == "nan" and math.isnan(float(nan_r))
    rows.append(f"nan:{nan_r}")
    print("S1_float_repr:", len(rows), digest(rows))


# 2. float.hex() / float.fromhex() round-trip + edge strings
def section_float_hex():
    rng = LCG(0x23456789ABCDEF01)
    vals = [0.0, -0.0, float("inf"), float("-inf"), 5e-324, 2.225073858507201e-308,
            2.2250738585072014e-308, 1.7976931348623157e308]
    for i in range(110):
        raw = rng.u64() & (0x800FFFFFFFFFFFFF if i < 30 else 0xFFFFFFFFFFFFFFFF)
        if ((raw >> 52) & 0x7FF) == 0x7FF and (raw & 0xFFFFFFFFFFFFF):
            raw &= ~(1 << 52)
        vals.append(unpack_f64(raw))
    rows = []
    for x in vals:
        h = x.hex()
        y = float.fromhex(h)
        assert pack_f64(x) == pack_f64(y)
        rows.append(f"{h}|{pack_f64(y)}")
    assert float("nan").hex() == "nan" and math.isnan(float.fromhex("  -NaN\t"))
    for s in ("  0X1.8P+1  ", "\t-0x1.fp-4\n", "0x1p0", "1.8p+1", "0x10", "+.8p2",
              "0x0.0000000000001p-1022", "0x0.fffffffffffffp-1022", "0x1.fffffffffffffp+1023",
              "-0x0p0", "INF", "-Infinity", "0x1p-1075", "0x1.0000000000001p-1075", "0x1.8p-1075"):
        y = float.fromhex(s)
        rows.append(f"ok:{s.strip()}:{repr(y)}:{pack_f64(y)}")
    for s in ("0x1p1024", "-0x2p1023", "0x1p9999999", "0x1.fffffffffffff8p+1023", "", "   ",
              "0x", "0x.", "0xp0", "0x1p", "0x1p+", "0x1g", "0x1_0p0", "nan1", "infx"):
        rows.append(f"err:{s!r}:{catch(lambda s=s: float.fromhex(s))}")
    print("S2_float_hex:", len(rows), digest(rows))


# 3. round(x, n) banker's rounding for float and int
def section_round():
    rng = LCG(0x3456789ABCDEF012)
    rows = []
    f_edges = [
        0.0, -0.0, 0.4, -0.4, 0.5, 1.5, 2.5, 3.5, -0.5, -1.5, -2.5, -3.5,
        2.675, 1.005, 1e16 + 0.5, 2.0 ** 52 - 0.5, 2.0 ** 52 + 0.5, 5e-324,
        float(2 ** 63), float(-(2 ** 63)), 1.2345678901234567e50, 3.141592653589793e100,
        1.7976931348623157e308, -1.7976931348623157e308,
    ] + [unpack_f64((rng.u64() & 0x800FFFFFFFFFFFFF) | ((980 + (i % 90)) << 52)) for i in range(60)]
    for x in f_edges:
        r0, rn = round(x), round(x, None)
        assert type(r0) is int and r0 == rn and type(rn) is int
        rows.append(f"f0:{r0}")
        for n in (-1000, -308, -84, -35, -10, -2, -1, 0, 1, 2, 10, 308, 1000):
            res = catch(lambda x=x, n=n: round(x, n))
            rows.append(f"fn:{n}:{type(res[1]).__name__}:{repr(res[1])}:{pack_f64(res[1])}" if res[0] == "OK" else f"fn:{n}:{res}")
    for x in (float("inf"), float("-inf"), float("nan")):
        r2 = round(x, 2)
        rows.append(f"fs:{catch(lambda x=x: round(x))}:{repr(r2)}:{math.isnan(r2)}")
    i_edges = [
        0, 5, 15, 25, 35, -5, -15, -25, -35, 50, 150, -50, -150, 2 ** 200, -(2 ** 200),
        10 ** 50 + 5 * 10 ** 24, 10 ** 50 + 15 * 10 ** 24, -(10 ** 50 + 5 * 10 ** 24),
        10 ** 50 + 5 * 10 ** 24 + 1, 10 ** 50 + 5 * 10 ** 24 - 1,
    ] + [rng.signed(w) for w in (32, 64, 128, 256) for _ in range(10)]
    for x in i_edges:
        assert round(x) == x and round(x, None) == x
        for n in (0, 2, -1, -2, -5, -25, -60, -200):
            r = round(x, n)
            assert type(r) is int
            rows.append(f"in:{n}:{r}")
    print("S3_round:", len(rows), digest(rows))


# 4. divmod(a, b) & //, % algebraic identities across small & multi-limb bigints
def section_divmod():
    rng = LCG(0x456789ABCDEF0123)
    bnds = [0, 1, -1, 2, -2, 7, -7, 2 ** 63 - 1, 2 ** 63, -(2 ** 63), -(2 ** 63) - 1,
            2 ** 64 - 1, 2 ** 64, -(2 ** 64), 2 ** 128 - 1, 2 ** 128, -(2 ** 128)]
    pairs = [(a, b) for a in bnds for b in bnds if b != 0]
    for wa, wb in ((32, 16), (64, 32), (128, 64), (256, 128), (512, 192), (512, 512), (128, 256)):
        for _ in range(8):
            a0, b0 = rng.bits(wa) + 1, rng.bits(wb) + 1
            pairs += [(sa * a0, sb * b0) for sa in (1, -1) for sb in (1, -1)]
    rows = []
    for a, b in pairs:
        q, r = divmod(a, b)
        assert q == a // b and r == a % b and a == q * b + r and ((0 <= r < b) if b > 0 else (b < r <= 0))
        rows.append(f"{q}:{r}")
    for x in (0, 5, -(2 ** 200)):
        rows.append(f"z:{catch(lambda x=x: divmod(x, 0))}:{catch(lambda x=x: x // 0)}:{catch(lambda x=x: x % 0)}")
    print("S4_divmod:", len(rows), digest(rows))


# 5. pow(a, b, m) & isqrt / bit_length / bit_count / to_bytes / from_bytes
def section_pow_and_bits():
    rng = LCG(0x56789ABCDEF01234)
    rows = [f"p0:{pow(a, 0, m)}" for a in (0, 1, -1, 2, -7, 2 ** 128 + 3)
            for m in (1, -1, 7, -7, -(2 ** 63), 2 ** 64 + 13, -(2 ** 64 + 13))]
    rows += [f"pm:{pow(a, b, m)}" for a in (0, 3, -5, 2 ** 100 + 7)
             for b in (1, 2, 17, 65537) for m in (1, -1, 97, -97, -(2 ** 63))]
    rows.append(f"m0:{catch(lambda: pow(2, 3, 0))}")
    for a, b, m in ((2, -1, 4), (6, -3, 9), (0, -1, 5), (2, -1, 1), (2, -1, -1), (3, -1, -7), (3, -5, -11), (1, -1, -(2 ** 63)), (3, -2, -(2 ** 63))):
        rows.append(f"inv:{catch(lambda a=a, b=b, m=m: pow(a, b, m))}")
    for bits in (64, 128, 256, 384):
        for _ in range(10):
            a, b, m = rng.signed(bits), rng.bits(64), (rng.bits(bits) | 1) * (-1 if (rng.u64() & 1) else 1)
            rows.append(f"pb:{pow(a, b, m)}")
            if math.gcd(a, m) == 1 and abs(m) > 1:
                inv, k = pow(a, -1, m), (rng.u64() % 17) + 1
                invk = pow(a, -k, m)
                assert (a * inv) % m == 1 % m and (pow(a, k, m) * invk) % m == 1 % m
                rows.append(f"pi:{inv}:{invk}")
    nums = [0, 1, 2, 3, 4, 2 ** 64 - 1, 2 ** 64, 2 ** 128 - 1, 2 ** 128, 2 ** 512 - 1]
    nums += [rng.bits(w) for w in (16, 63, 64, 127, 256, 512) for _ in range(8)]
    rows.append(f"isqrt_neg:{catch(lambda: math.isqrt(-1))}")
    for n in nums:
        s = math.isqrt(n)
        assert s * s <= n < (s + 1) * (s + 1)
        for v in (n, -n):
            bl, bc = v.bit_length(), v.bit_count()
            assert (v == 0 and bl == 0) or ((1 << (bl - 1)) <= abs(v) < (1 << bl))
            assert bc == bin(abs(v)).count("1")
            sz_s = (bl + 8) // 8 if v != 0 else 1
            for bo in ("big", "little"):
                assert int.from_bytes(v.to_bytes(sz_s, bo, signed=True), bo, signed=True) == v
                if v >= 0:
                    assert int.from_bytes(v.to_bytes((bl + 7) // 8, bo, signed=False), bo, signed=False) == v
            rows.append(f"nb:{s}:{bl}:{bc}")
    rows.append(f"tb_ov:{catch(lambda: (256).to_bytes(1, 'big'))}:{catch(lambda: (-1).to_bytes(1, 'big'))}")
    print("S5_pow_bits:", len(rows), digest(rows))


# 6. sys.get_int_max_str_digits() / sys.set_int_max_str_digits(limit)
def section_int_max_str_digits():
    orig = sys.get_int_max_str_digits()
    rows = [f"default:{orig}"]
    try:
        assert orig == 4300
        ok_n, bad_n = 10 ** (orig - 1), 10 ** orig
        rows.append(f"rok:{len(str(ok_n))}:{len(repr(ok_n))}:{len(format(ok_n, 'd'))}:{len(f'{ok_n}')}")
        for k, fn in (("s", lambda: str(bad_n)), ("r", lambda: repr(bad_n)),
                      ("d", lambda: format(bad_n, "d")), ("f", lambda: f"{bad_n}")):
            rows.append(f"rbad_{k}:{catch(fn)}")
        rows.append(f"p:{int('9' * orig) == 10 ** orig - 1}:{catch(lambda: int('9' * (orig + 1)))}")
        rows.append(f"z:{int('0' * orig)}:{catch(lambda: int('0' * (orig + 1)))}")
        rows.append(f"sg:{int('+' + '9' * orig) == 10 ** orig - 1}:{catch(lambda: int('-' + '9' * (orig + 1)))}")
        u_ok = "  " + "_".join(["9" * 100] * 43) + "  "
        rows.append(f"us:{int(u_ok) == 10 ** orig - 1}:{catch(lambda: int(u_ok + '9'))}")
        for b in (2, 4, 8, 16, 32):
            rows.append(f"be_{b}:{int('1' * 5000, b).bit_length()}")
        for b in (3, 5, 7, 10, 36):
            rows.append(f"bl_{b}:{int('1' * 100, b).bit_length()}:{catch(lambda b=b: int('1' * 5000, b))}")
        for bad_lim in (-1, 1, 639):
            rows.append(f"sb_{bad_lim}:{catch(lambda l=bad_lim: sys.set_int_max_str_digits(l))}")
        sys.set_int_max_str_digits(640)
        rows.append(f"l640:{sys.get_int_max_str_digits()}:{len(str(10 ** 639))}:{catch(lambda: str(10 ** 640))}")
        rows.append(f"p640:{int('9' * 640) == 10 ** 640 - 1}:{catch(lambda: int('9' * 641))}")
        sys.set_int_max_str_digits(0)
        rows.append(f"l0:{sys.get_int_max_str_digits()}:{len(str(10 ** 5000))}:{int('9' * 5000) == 10 ** 5000 - 1}")
    finally:
        sys.set_int_max_str_digits(orig)
    assert sys.get_int_max_str_digits() == orig
    print("S6_max_str_digits:", len(rows), digest(rows))


# 7. Cross-type comparisons & hashing across int, float, Fraction, Decimal
def section_cross_type():
    rng = LCG(0x6789ABCDEF012345)
    pool = [
        0, -0.0, 0.0, Fraction(0), Decimal("0"), Decimal("-0.0"), 1, -1,
        0.5, Fraction(1, 2), Decimal("0.50"), -0.75, Fraction(-3, 4), Decimal("-0.750"),
        2 ** 53 - 1, 2 ** 53, 2 ** 53 + 1, float(2 ** 53), Fraction(2 ** 53 + 1), Decimal(2 ** 53 + 1),
        10 ** 400, -(10 ** 400), 2 ** 1024, Fraction(10 ** 400), Decimal("1e400"),
        float("inf"), float("-inf"), Decimal("Infinity"), Decimal("-Infinity"),
    ]
    for _ in range(16):
        k, e = rng.signed(24), int(rng.u64() % 12)
        f = Fraction(k, 1 << e)
        pool.extend([f, float(f), Decimal(k) / Decimal(1 << e)])
    rows = [f"h:{type(x).__name__}:{hash(x)}" for x in pool]
    for i, a in enumerate(pool):
        for j, b in enumerate(pool):
            eq, lt = (a == b), (a < b)
            if eq:
                assert hash(a) == hash(b) and not lt
            rows.append(f"{i},{j}:{int(eq)}{int(lt)}")
    for nv in (float("nan"), Decimal("NaN")):
        for ot in (0, 0.0, Fraction(0), Decimal("0"), float("inf"), Decimal("Infinity"), float("nan"), Decimal("NaN")):
            rows.append(f"nan:{type(nv).__name__}:{type(ot).__name__}:{nv == ot}:{nv != ot}:{catch(lambda a=nv, b=ot: a < b)}")
    print("S7_cross_type:", len(rows), digest(rows))


# 8. Fraction & Decimal spot checks
def section_fraction_decimal():
    rng = LCG(0x789ABCDEF0123456)
    rows = [f"ff:{Fraction.from_float(x)}" for x in (
        0.0, -0.0, 0.1, 0.25, 5e-324, 2.2250738585072014e-308, 1.7976931348623157e308)]
    rows += [f"ffe:{catch(lambda x=x: Fraction.from_float(x))}" for x in (float("inf"), float("-inf"), float("nan"))]
    pi_f = Fraction(3141592653589793, 10 ** 15)
    rows += [f"ld:{pi_f.limit_denominator(md)}" for md in (1, 7, 100, 1000, 10000)]
    rows += [f"ldr:{Fraction(rng.signed(40), rng.bits(40) | 1).limit_denominator(997)}" for _ in range(15)]
    for fr in (Fraction(1, 3), Fraction(-5, 2), Fraction(3, 4), Fraction(15, 2)):
        rows.append(f"fmt:{format(fr, '')}:{format(fr, '.4f')}:{format(fr, '+08.2f')}:{format(fr, '.1%')}")
    for fr in (Fraction(1, 2), Fraction(3, 2), Fraction(5, 2), Fraction(-5, 2), Fraction(15, 2), Fraction(25, 2)):
        rows += [f"fr:{n}:{type(round(fr, n)).__name__}:{round(fr, n)}" for n in (None, 0, 1, 2, -1)]
    for s in ("0.5", "1.5", "2.5", "-0.5", "-2.5", "1.25", "1.35", "15", "25", "-15", "-25"):
        d = Decimal(s)
        rows.append(f"dr:{round(d)}:{round(d, 0)}:{round(d, 1)}:{round(d, -1)}:{d.quantize(Decimal('1'))}:{d.quantize(Decimal('0.1'))}")
    rows += [f"df:{Decimal.from_float(x)}" for x in (0.0, -0.0, 0.1, -0.25, 5e-324, float("inf"), float("nan"))]
    orig_prec, orig_rnd = decimal.getcontext().prec, decimal.getcontext().rounding
    for mode in (decimal.ROUND_HALF_UP, decimal.ROUND_FLOOR, decimal.ROUND_CEILING, decimal.ROUND_DOWN, decimal.ROUND_UP):
        with decimal.localcontext() as ctx:
            ctx.prec, ctx.rounding = 6, mode
            rows.append(f"lc:{mode}:{Decimal('1') / Decimal('6')}:{Decimal('2.5').quantize(Decimal('1'))}:{Decimal('-2.5').quantize(Decimal('1'))}")
    try:
        with decimal.localcontext() as ctx:
            ctx.prec = 4
            raise RuntimeError("boom")
    except RuntimeError:
        pass
    assert decimal.getcontext().prec == orig_prec and decimal.getcontext().rounding == orig_rnd
    rows += [f"dc:{int(Decimal(s))}:{str(Decimal(s))}" for s in ("12.9", "-12.9", "1e50", "0.0000001", "1e-6", "1e-7", "-0.00")]
    rows += [f"dce:{catch(lambda s=s: int(Decimal(s)))}" for s in ("Infinity", "-Infinity", "NaN")]
    print("S8_frac_dec:", len(rows), digest(rows))


for _fn in (section_float_repr, section_float_hex, section_round, section_divmod,
            section_pow_and_bits, section_int_max_str_digits, section_cross_type, section_fraction_decimal):
    _fn()
