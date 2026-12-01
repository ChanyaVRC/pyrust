# Parity fixture for sum() fast homogeneous sequence & range loops (#3635).
# Covers exact list, tuple (empty, inline SmallTuple 1..3, heap tuple), range,
# BigRange, generators, subclasses, i48/i64/BigInt transitions, Neumaier float
# summation, -0.0/inf/nan, bools, start= positional & kwarg, str/bytes/bytearray
# rejections, sentinels, custom __add__/__radd__, and mid-sum list mutation.

import math

# --- 1. Exact int lists & tuples (empty, SmallTuple 1..3, heap, i48/i64 boundaries) ---
print("list empty:", sum([]))
print("tuple empty:", sum(()))
print("tuple1:", sum((42,)))
print("tuple2:", sum((10, 32)))
print("tuple3:", sum((1, 2, 3)))
print("tuple heap:", sum(tuple(range(100))))
print("list heap:", sum(list(range(100))))
print("list neg:", sum([-5, -10, 3, 12]))
print("i48 edges:", sum([2**47 - 1, -(2**47), 1]))
print("i64 via bigint:", sum([2**50, 2**50, -(2**51)]))
print("i64 tuple:", sum((2**50, 2**50, 7)))

# --- 2. i64 overflow -> BigInt transitions ---
print("overflow pos list:", sum([2**62, 2**62, 1, 2]))
print("overflow pos tuple:", sum((2**62, 2**62, 1, 2)))
print("overflow neg list:", sum([-(2**63), -1, -2]))
print("overflow max+True:", sum([2**63 - 1, True, 1]))
print("bigint mid list:", sum([1, 2, 2**100, 3, 4]))
print("bigint mid tuple:", sum((1, 2, 2**100, 3, 4)))
print("bigint start:", sum([1, 2, 3], 10**30))
print("bigint start tuple:", sum((1, 2, 3), 10**30))

# --- 3. Bool elements & bool start ---
print("bool list:", sum([True, True, False, True]))
print("bool tuple:", sum((True, False, True)))
print("int+bool list:", sum([10, True, False, 5, True]))
print("bool+float list:", repr(sum([True, 0.5, False, True])))
print("bool start empty list:", repr(sum([], True)), type(sum([], True)).__name__)
print("bool start empty tuple:", repr(sum((), False)), type(sum((), False)).__name__)
print("bool start empty range:", repr(sum(range(0), True)), type(sum(range(0), True)).__name__)
print("bool start non-empty list:", repr(sum([1, 2], True)), type(sum([1, 2], True)).__name__)
print("bool start non-empty tuple:", repr(sum((1, 2), True)), type(sum((1, 2), True)).__name__)
print("bool start non-empty range:", repr(sum(range(5), True)), type(sum(range(5), True)).__name__)

# --- 4. Neumaier compensated float summation & IEEE-754 edge cases ---
for label, seq in [
    ("list", [1e16, 1.0, -1e16]),
    ("tuple", (1e16, 1.0, -1e16)),
]:
    print(f"neumaier {label}:", repr(sum(seq)))
    print(f"neumaier {label} start=1.0:", repr(sum(seq, 1.0)))
    print(f"neumaier {label} kw start=1.0:", repr(sum(seq, start=1.0)))

print("tenths list:", repr(sum([0.1] * 10)))
print("tenths tuple:", repr(sum(tuple([0.1] * 10))))
print("tenths 1000:", repr(sum([0.1] * 1000)))
print("cancel 1e100:", repr(sum([1.0, 1e100, 1.0, -1e100])))
print("cancel 1e100 tuple:", repr(sum((1.0, 1e100, 1.0, -1e100))))

# -0.0 sign preservation
print("negzero list default:", repr(sum([-0.0])))
print("negzero list start -0.0:", repr(sum([-0.0], -0.0)))
print("negzero2 list start -0.0:", repr(sum([-0.0, -0.0], -0.0)))
print("negzero empty list:", repr(sum([], -0.0)))
print("negzero empty tuple:", repr(sum((), -0.0)))
print("negzero empty range:", repr(sum(range(0), -0.0)))
print("negzero range(1):", repr(sum(range(1), -0.0)))
print("negzero tuple start -0.0:", repr(sum((-0.0, -0.0), -0.0)))

# inf / -inf / nan
print("inf+1:", repr(sum([float("inf"), 1.0])))
print("inf-1e308+1e308:", repr(sum([float("inf"), -1e308, 1e308])))
print("-inf+1:", repr(sum([float("-inf"), 1.0])))
print("inf+-inf is nan:", math.isnan(sum([float("inf"), float("-inf")])))
print("nan+1 is nan:", math.isnan(sum([float("nan"), 1.0])))
print("1+nan is nan:", math.isnan(sum([1.0, float("nan")])))
print("overflow float:", repr(sum([1e308, 1e308])))
print("tuple inf:", repr(sum((float("inf"), -1e308, 1e308))))

# --- 5. Mixed int + float transition order ---
print("int->float:", repr(sum([1, 2, 0.5, 1.5])))
print("int->float tuple:", repr(sum((1, 2, 0.5, 1.5))))
print("int->float cancel:", repr(sum([1, 1e16, 1.0, -1e16])))
print("float+int no comp:", repr(sum([1, 0.1] * 5)))
print("float+int+bool:", repr(sum([0.5, 1, 2, True, 0.25])))
print("2**53+1+0.5:", repr(sum([2**53, 1, 0.5])))
print("2**53+1.0+1:", repr(sum([2**53, 1.0, 1])))
print("overflow->float:", repr(sum([2**62, 2**62, 0.5])))
print("float->bigint:", repr(sum([2**70, -1e100, 1e100], -3.5)))
print("float->bigint tuple:", repr(sum((2**70, -1e100, 1e100), -3.5)))

# --- 6. Range & BigRange ---
print("range(0):", sum(range(0)))
print("range(1):", sum(range(1)))
print("range(1000):", sum(range(1000)))
print("range(1000) start=10:", sum(range(1000), 10))
print("range(1000) kw start=10:", sum(range(1000), start=10))
print("range(1000) start=0.5:", repr(sum(range(1000), 0.5)))
print("range neg step:", sum(range(0, -100, -3)))
print("range empty neg:", sum(range(0, 10, -1)))
print("range single:", sum(range(7, 8, 5)))
print("range odd len:", sum(range(1, 10, 2)))
print("range even len:", sum(range(1, 11, 2)))
print("range i64 overflow sum:", sum(range(10**18, 10**18 + 100)))
print("range extreme pos step:", sum(range(-(2**63), 2**63 - 1, 2**63 - 1)))
print("range extreme neg step:", sum(range(2**63 - 1, -(2**63), -(2**63))))
print("bigrange:", sum(range(10**20, 10**20 + 5)))
print("range start=10**30:", sum(range(10), 10**30))

# --- 7. Generators, subclasses, start= keyword ---
print("gen int:", sum(x for x in range(50)))
print("gen float:", repr(sum(0.1 for _ in range(10))))
print("kw start list:", sum([1, 2, 3], start=100))
print("kw start tuple:", sum((1, 2, 3), start=100))
print("kw start None empty:", repr(sum([], start=None)))


class SubList(list):
    def __iter__(self):
        yield 100
        yield 200


class SubTuple(tuple):
    def __iter__(self):
        yield 7
        yield 8


print("sublist override:", sum(SubList([1, 2, 3])))
print("subtuple override:", sum(SubTuple((1, 2, 3))))

# --- 8. Custom __add__/__radd__ and mid-iteration list mutation ---
class Acc:
    def __init__(self, v):
        self.v = v

    def __add__(self, other):
        return Acc(self.v + (other.v if isinstance(other, Acc) else other))

    def __radd__(self, other):
        return Acc((other.v if isinstance(other, Acc) else other) + self.v)

    def __repr__(self):
        return f"Acc({self.v})"


print("custom list:", sum([Acc(1), Acc(2), Acc(3)]))
print("custom after ints:", sum([1, 2, Acc(3), 4]))
print("custom tuple after ints:", sum((1, 2, Acc(3), 4)))
print("custom start:", sum([1, 2, 3], Acc(10)))
print("custom range start:", sum(range(4), Acc(10)))


class MutatingAdd:
    def __init__(self, target, to_append=None, do_pop=False):
        self.target = target
        self.to_append = to_append
        self.do_pop = do_pop

    def __radd__(self, other):
        if self.to_append is not None:
            self.target.append(self.to_append)
        if self.do_pop:
            self.target.pop()
        return other + 100


mut_append = [1, 2]
mut_append.append(MutatingAdd(mut_append, to_append=50))
print("mut append:", sum(mut_append))

mut_pop = [1, 2]
mut_pop.append(MutatingAdd(mut_pop, do_pop=True))
mut_pop.append(999)
print("mut pop:", sum(mut_pop))

# --- 9. str / bytes / bytearray & sentinel TypeErrors ---
for expr in [
    'sum([], "")',
    'sum((), "")',
    'sum(range(0), "")',
    'sum([], start="")',
    'sum([], b"")',
    'sum((), start=b"")',
    'sum([], bytearray())',
    'sum(range(0), start=bytearray())',
    'sum([1, NotImplemented])',
    'sum((1, Ellipsis))',
    'sum([1.0, NotImplemented])',
    'sum([1, None])',
    'sum(123)',
]:
    try:
        eval(expr)
        print(expr, "-> NO ERROR")
    except TypeError as e:
        print(expr, "->", e)
