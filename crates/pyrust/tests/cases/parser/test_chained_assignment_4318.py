"""Chained-assignment semantics and repeated compile/exec stability (#4318)."""

log = []


class Rec:
    def __setattr__(self, name, value):
        log.append(("attr", name, value))
        object.__setattr__(self, name, value)


class Box:
    def __init__(self):
        self.d = {}

    def __setitem__(self, k, v):
        log.append(("item", k, v))
        self.d[k] = v


def idx(i):
    log.append(("idx", i))
    return i


def rhs():
    log.append("rhs")
    return [1, 2, 3]


# Evaluation order: RHS once, then targets left to right with their subexpressions.
r, bx = Rec(), Box()
r.x = bx[idx(0)] = y = rhs()
print(log, r.x is bx.d[0] is y)

# Tuple and starred groups.
a, b = c, *d = (1, 2)
print(a, b, c, d)
*e, f = [g, h] = "xy"
print(e, f, g, h)

# Walrus on the RHS.
p = q = (w := 5) + 1
print(p, q, w)

# Subscript / slice / attribute targets in one chain.
lst = [0, 0, 0, 0]
lst[1] = lst[2:4] = obj = [7, 8]
print(lst, obj)

# Nested scopes: each frame keeps its own temporary.
def outer():
    u = v = 10

    def inner():
        s = t = u + 1
        return s, t

    comp = [(m := n) for n in range(3) for z in [n] if (zz := z) or True]
    k = l = [i for i in range(3)]
    return u, v, inner(), comp, k, l


print(outer())


class C:
    x = y = 3


print(C.x, C.y)

# Chains inside loops and with generators.
out = []
for i in range(3):
    j = k = i * 2
    out.append((j, k))
print(out)


def gen():
    a = b = yield 1
    yield a, b


g2 = gen()
next(g2)
print(g2.send(9))

# Repeated compile/exec of the same chained source stays correct.
ns = {}
for n in range(5000):
    exec("a = b = n", {"n": n}, ns)
    if ns["a"] != n or ns["b"] != n or ns["a"] is not ns["b"]:
        print("mismatch", n)
        break
else:
    print("exec ok", ns["a"], ns["b"])
for src in ("a = b = c = 1", "x = y = [1]", "a = b = 0"):
    code = compile(src, "<s>", "exec")
    for _ in range(100):
        exec(code, {})
print("done")
