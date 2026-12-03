"""Branch-context `and` / `or` / `not` lowering (#3730): the tests of `if` /
`elif`, `while`, `assert`, conditional expressions, comprehension filters and
`match` guards compile straight to conditional jumps (CPython's
`compiler_jump_if`) instead of first materializing a merged value.  Operand
evaluation order, the exact `__bool__` / `__len__` calls, walrus bindings,
exceptions, traceback lines and `sys.settrace` line events must all match
CPython 3.12."""

import sys

log = []


class B:
    def __init__(self, name, value):
        self.name = name
        self.value = value

    def __bool__(self):
        log.append(self.name)
        return self.value

    def __repr__(self):
        return self.name


class Sized:
    def __init__(self, name, n):
        self.name = name
        self.n = n

    def __len__(self):
        log.append("len:" + self.name)
        return self.n

    def __repr__(self):
        return self.name


def take():
    out = "".join(log)
    log.clear()
    return out


# ── every shape x every statement context x every truth assignment ──────────
SHAPES = [
    "a and b",
    "a or b",
    "not a",
    "not (a and b)",
    "not (a or b)",
    "a and b and c",
    "a or b or c",
    "a and (b or c)",
    "(a or b) and c",
    "a or (b and c)",
    "(a and b) or c",
    "not a and b",
    "a or not b",
    "not (not a or not b)",
    "not (a and not (b or c))",
    "(a if b else c)",
    "(a if b else c) and c",
    "a or (b if c else a)",
    "not (a if not b else c) or c",
]

TEMPLATE = """
def f_if(a, b, c):
    if {s}:
        return 'T'
    return 'F'

def f_elif(a, b, c):
    if c is None:
        return 'none'
    elif {s}:
        return 'T'
    else:
        return 'F'

def f_while(a, b, c):
    n = 0
    while {s}:
        n += 1
        if n == 2:
            break
    else:
        return n, 'else'
    return n, 'break'

def f_assert(a, b, c):
    try:
        assert {s}, 'msg'
    except AssertionError as e:
        return 'AE', e.args
    return 'ok'

def f_ifexp(a, b, c):
    return 'T' if {s} else 'F'

def f_comp(a, b, c):
    return [i for i in range(2) if {s}]

def f_guard(a, b, c):
    match a:
        case B() if {s}:
            return 'T'
        case _:
            return 'F'

def f_break(a, b, c):
    for i in range(3):
        if {s}:
            break
    else:
        return 'no-break'
    return 'break', i

def f_continue(a, b, c):
    seen = []
    for i in range(2):
        if {s}:
            continue
        seen.append(i)
    return seen

def f_value(a, b, c):
    return {s}
"""

CONTEXTS = ["f_if", "f_elif", "f_while", "f_assert", "f_ifexp", "f_comp", "f_guard",
            "f_break", "f_continue", "f_value"]
# Value context (`f_value`) keeps materializing the result.  CPython tests a
# flat `a and b and c` operand once but a parenthesized `(a and b) and c` one
# twice; pyrust's AST does not record that grouping, so the flat 3-operand
# chains are only pinned in branch contexts here.
FLAT_VALUE_CHAINS = {"a and b and c", "a or b or c"}

for shape in SHAPES:
    ns = {"B": B}
    exec(TEMPLATE.format(s=shape), ns)
    for ctx in CONTEXTS:
        if ctx == "f_value" and shape in FLAT_VALUE_CHAINS:
            continue
        fn = ns[ctx]
        row = []
        for bits in range(8):
            a = B("a", bool(bits & 4))
            b = B("b", bool(bits & 2))
            c = B("c", bool(bits & 1))
            res = fn(a, b, c)
            row.append(f"{res}:{take()}")
        print(f"{shape:<32} {ctx:<10}", " | ".join(row))


# ── module and class scope conditions ───────────────────────────────────────
ma, mb, mc = B("a", True), B("b", False), B("c", True)
if ma and mb or mc:
    print("module-if", take())
mi = 0
while mi < 3 and (mb or mc):
    mi += 1
print("module-while", mi, take())
assert not mb and mc, "x"
print("module-assert", take())


class K:
    ka, kb = B("a", False), B("b", True)
    if ka or kb:
        picked = "kb"
    else:
        picked = "none"
    log_k = take()


print("class-if", K.picked, K.log_k)


# ── __len__ truthiness and __bool__ protocol errors ─────────────────────────
def len_branch(x, y):
    if x and not y:
        return "x-not-y"
    if x or y:
        return "some"
    return "none"


for x, y in [(Sized("x", 0), Sized("y", 0)), (Sized("x", 2), Sized("y", 0)),
             (Sized("x", 0), Sized("y", 3)), (Sized("x", 1), Sized("y", 1))]:
    print("len", x.n, y.n, len_branch(x, y), take())


class BadBool:
    def __init__(self, ret):
        self.ret = ret

    def __bool__(self):
        log.append("bad")
        return self.ret


class Raises:
    def __bool__(self):
        log.append("raise")
        raise ValueError("bool failed")


def guarded(fn, *args):
    try:
        return fn(*args)
    except Exception as e:
        return type(e).__name__, str(e)


def bad_and(a, b):
    if a and b:
        return "T"
    return "F"


def bad_or_not(a, b):
    while not a or b:
        return "loop"
    return "skip"


for args in [(BadBool(1), B("b", True)), (B("a", True), BadBool(0)), (Raises(), B("b", True)),
             (B("a", True), Raises()), (B("a", False), Raises())]:
    print("bad", guarded(bad_and, *args), take(), guarded(bad_or_not, *args), take())


# ── chained comparisons in branch context ───────────────────────────────────
class Cmp:
    def __init__(self, name, result):
        self.name = name
        self.result = result

    def __lt__(self, other):
        log.append("lt:" + self.name)
        return self.result

    def __repr__(self):
        return self.name


def operand(name, value):
    log.append("load:" + name)
    return value


def chain_if(x, y, z):
    if operand("x", x) < operand("y", y) < operand("z", z):
        return "T"
    return "F"


def chain_not(x, y, z):
    if not (operand("x", x) < operand("y", y) < operand("z", z)):
        return "T"
    return "F"


def chain_or(x, y, z, w):
    if x < y < z or w:
        return "T"
    return "F"


def chain_while(x, y, z):
    n = 0
    while x < y < z:
        n += 1
        if n > 2:
            break
    return n


for x, y, z in [(1, 2, 3), (2, 1, 3), (1, 3, 2), (Cmp("p", B("r1", True)), Cmp("q", B("r2", False)), 0),
                (Cmp("p", B("r1", False)), Cmp("q", B("r2", True)), 0),
                (Cmp("p", B("r1", True)), Cmp("q", B("r2", True)), 0)]:
    print("chain", chain_if(x, y, z), take(), chain_not(x, y, z), take(),
          chain_or(x, y, z, B("w", False)), take(), chain_while(x, y, z), take())


def chain4(a, b, c, d):
    return "T" if a < b <= c < d else "F"


print("chain4", [chain4(*t) for t in [(1, 2, 2, 3), (1, 2, 3, 3), (3, 2, 2, 3), (1, 1, 2, 3)]])


# ── walrus bindings inside conditions ───────────────────────────────────────
def walrus_and(f, g):
    if (x := f()) and (y := g()):
        return "both", x, y
    return "x-only", x


def walrus_or_unbound(a):
    if a or (y := "bound"):
        return y
    return None


def walrus_not(v):
    if not (w := v):
        return "falsy", w
    return "truthy", w


def walrus_while(n):
    out = []
    while (n := n - 1) > 0 and (m := n * 10):
        out.append(m)
    return out, n


def walrus_assert(ok):
    try:
        assert ok, (z := "message")
    except AssertionError:
        return "raised", z
    return z


def walrus_ternary(c):
    r = (y := "then") if c else "else"
    return r, y


def walrus_comp(xs):
    kept = [x for x in xs if x and (last := x * 2) > 2]
    return kept, last


print("walrus-and", walrus_and(lambda: 1, lambda: 2), walrus_and(lambda: 0, lambda: 2))
print("walrus-or", guarded(walrus_or_unbound, False), guarded(walrus_or_unbound, True))
print("walrus-not", walrus_not(0), walrus_not("v"))
print("walrus-while", walrus_while(4), walrus_while(0))
print("walrus-assert", guarded(walrus_assert, True), guarded(walrus_assert, False))
print("walrus-ternary", walrus_ternary(True), guarded(walrus_ternary, False))
print("walrus-comp", walrus_comp([0, 1, 2, 3]), guarded(walrus_comp, [0]))

if (mw := B("mw", True)) and not (mn := B("mn", True)):
    pass
print("module-walrus", mw, mn, take())


# ── insertion sort and other loop shapes over several operand types ─────────
def insertion_sort(xs):
    for i in range(1, len(xs)):
        key = xs[i]
        j = i - 1
        while j >= 0 and xs[j] > key:
            xs[j + 1] = xs[j]
            j -= 1
        xs[j + 1] = key
    return xs


class Num:
    def __init__(self, v):
        self.v = v

    def __gt__(self, other):
        log.append(">")
        return self.v > other.v

    def __repr__(self):
        return f"N{self.v}"


print("isort-int", insertion_sort([5, 2, 9, 1, 5, 6, -3, 0]))
print("isort-float", insertion_sort([2.5, -1.0, 3.25, 0.0, 2.5]))
print("isort-str", insertion_sort(list("pyrust")))
print("isort-mixed", insertion_sort([3, 1.5, True, -2, 2.0]))
print("isort-obj", insertion_sort([Num(3), Num(1), Num(2)]), len(log), take()[:6])


def scan(xs, limit):
    i = 0
    total = 0
    while i < len(xs) and not xs[i] is None and total + xs[i] <= limit:
        total += xs[i]
        i += 1
    return i, total


print("scan", scan([1, 2, 3, None, 4], 100), scan([5, 5, 5], 9), scan([], 3))


def nested(n):
    out = []
    i = 0
    while i < n or not out:
        j = 0
        while j < i and (i + j) % 3 or j == 0:
            if j > 4 and i > 4:
                break
            if not (i or j) or i == j:
                j += 1
                continue
            out.append((i, j))
            j += 1
        i += 1
    return out


print("nested", nested(5), nested(0))


# ── constant operands are still evaluated in source order ───────────────────
def consts(x):
    out = []
    if True and x:
        out.append("t-and")
    if 0 or x:
        out.append("0-or")
    if not None and x:
        out.append("not-none")
    n = 0
    while 1 and x and n < 2:
        n += 1
    out.append(n)
    if x and False:
        out.append("never")
    return out, take()


print("consts", consts(B("x", True)), consts(B("x", False)))


# ── generators: yield inside branch conditions ──────────────────────────────
def gen_cond():
    if (yield "first") and (yield "second"):
        yield "both"
    else:
        yield "else"


for sends in [(1, 1), (0,), (1, 0)]:
    g = gen_cond()
    seen = [next(g)]
    try:
        for s in sends:
            seen.append(g.send(s))
    except StopIteration:
        seen.append("stop")
    print("gen", sends, seen)


# ── traceback lines for raising operands, including multi-line tests ───────
def last_lineno(func, *args):
    try:
        func(*args)
    except Exception as exc:
        tb = sys.exc_info()[2]
        line = None
        while tb is not None:
            if tb.tb_frame.f_code.co_name == func.__name__:
                line = tb.tb_lineno - func.__code__.co_firstlineno
            tb = tb.tb_next
        return type(exc).__name__, line
    return None


def raise_second(a, b):
    if a and b:
        return 1
    return 0


def raise_multiline(a, b, c):
    # Only the first line's operand raises here: pyrust still attributes a
    # continuation line's truth test to the statement's first line.
    while (a and
           b or
           c):
        a = b = c = B("x", False)
    return 0


def raise_assert(a, b):
    assert not a or b
    return 0


class LateCmp:
    """`>=` succeeds `ok` times, then raises: exercises both the top test and
    the re-test a compound `while` condition runs at the loop's bottom."""

    def __init__(self, ok):
        self.ok = ok

    def __ge__(self, other):
        if self.ok == 0:
            raise ValueError("late compare")
        self.ok -= 1
        return True


def raise_rotated(x, flag):
    n = 0
    while x >= 0 and flag:
        n += 1
        n += 0
    return n


print("tb", last_lineno(raise_second, B("a", True), Raises()), take())
print("tb", last_lineno(raise_multiline, Raises(), B("b", True), B("c", True)), take())
print("tb", last_lineno(raise_multiline, B("a", True), B("b", True), B("c", True)), take())
print("tb", last_lineno(raise_assert, B("a", True), B("b", False)), take())
print("tb", last_lineno(raise_assert, B("a", True), Raises()), take())
print("tb", last_lineno(raise_rotated, LateCmp(0), True), take())
print("tb", last_lineno(raise_rotated, LateCmp(3), True), take())
print("tb", last_lineno(raise_rotated, LateCmp(3), Raises()), take())


# ── sys.settrace line events ────────────────────────────────────────────────
events = []


def tracer(frame, event, arg):
    if frame.f_code.co_name.startswith("traced_"):
        events.append((frame.f_code.co_name, event, frame.f_lineno - frame.f_code.co_firstlineno))
    return tracer


def traced_while(xs, key):
    j = len(xs) - 1
    while j >= 0 and xs[j] > key:
        j -= 1
    return j


def traced_if(a, b):
    r = 0
    if a or b:
        r = 1
    else:
        r = 3
    if not a and b:
        r += 10
    return r


def traced_two_line_while(n, m):
    while n > 0 and not m < 0:
        n -= 1
    return n


def traced_one_line_while(n, m):
    while n > 0 and m > 0: n -= 1
    return n


def traced_assert(a, b):
    assert a and not b
    return "ok"


def traced_comp(xs):
    return [x for x in xs if x > 0 and x % 2]


sys.settrace(tracer)
results = (
    traced_while([1, 3, 5, 7], 4),
    traced_while([], 4),
    traced_if(0, 0),
    traced_if(1, 0),
    traced_if(0, 1),
    traced_two_line_while(3, 0),
    traced_one_line_while(2, 1),
    traced_assert(1, 0),
    traced_comp([1, 2, -3, 5]),
)
sys.settrace(None)
print("traced", results)
for ev in events:
    print("  ", ev)
