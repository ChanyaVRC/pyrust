# Parity fixture for #3715: a module-scope walrus (`res = f(x := g())`) must
# publish its binding to the live module namespace like every other
# module-scope store (`SyncModuleGlobal`, #820).
#
# The walrus wrote only the fast-local register. Once the module namespace is
# exposed (`globals()`, `sys.modules[__name__]`, an exec dict, pickle looking
# up `__main__`), the exposed mapping kept the old value. A module name whose
# register is >= 64 is never tracked as definitely bound, so even a bare read
# of it compiles to `LoadGlobal` and returned that stale value. The 120
# globals and 40 functions below push every later name past register 63.
#
# Shape constraints that keep this fixture on the buggy path:
# - Script modules with more than 200 names fall back to all-env mode (no
#   fast-local registers at all), so the sections reuse two targets, `t` and
#   `u`, rebinding them to "old" before each walrus.
# - A function that reads a name as a global publishes it through a live
#   register mirror, which hid the bug. Only `show` reads a module name (`xr`),
#   to pin that semantics separately.
import sys

G = globals()
M = sys.modules[__name__]

# A name first bound here gets a fast-local register below 64.
early = 0


def g():
    return 42


def h():
    return 7


def f(v):
    return v * 2


print("== small-register walrus, exposed namespace ==")
res = f(early := g())
print(res, early, G["early"], M.early)

(g0, g1, g2, g3, g4, g5, g6, g7, g8, g9, g10, g11) = range(0, 12)
(g12, g13, g14, g15, g16, g17, g18, g19, g20, g21, g22, g23) = range(12, 24)
(g24, g25, g26, g27, g28, g29, g30, g31, g32, g33, g34, g35) = range(24, 36)
(g36, g37, g38, g39, g40, g41, g42, g43, g44, g45, g46, g47) = range(36, 48)
(g48, g49, g50, g51, g52, g53, g54, g55, g56, g57, g58, g59) = range(48, 60)
(g60, g61, g62, g63, g64, g65, g66, g67, g68, g69, g70, g71) = range(60, 72)
(g72, g73, g74, g75, g76, g77, g78, g79, g80, g81, g82, g83) = range(72, 84)
(g84, g85, g86, g87, g88, g89, g90, g91, g92, g93, g94, g95) = range(84, 96)
(g96, g97, g98, g99, g100, g101, g102, g103, g104, g105, g106, g107) = range(96, 108)
(g108, g109, g110, g111, g112, g113, g114, g115, g116, g117, g118, g119) = range(108, 120)
def fn0(a): return a + 0
def fn1(a): return a + 1
def fn2(a): return a + 2
def fn3(a): return a + 3
def fn4(a): return a + 4
def fn5(a): return a + 5
def fn6(a): return a + 6
def fn7(a): return a + 7
def fn8(a): return a + 8
def fn9(a): return a + 9
def fn10(a): return a + 10
def fn11(a): return a + 11
def fn12(a): return a + 12
def fn13(a): return a + 13
def fn14(a): return a + 14
def fn15(a): return a + 15
def fn16(a): return a + 16
def fn17(a): return a + 17
def fn18(a): return a + 18
def fn19(a): return a + 19
def fn20(a): return a + 20
def fn21(a): return a + 21
def fn22(a): return a + 22
def fn23(a): return a + 23
def fn24(a): return a + 24
def fn25(a): return a + 25
def fn26(a): return a + 26
def fn27(a): return a + 27
def fn28(a): return a + 28
def fn29(a): return a + 29
def fn30(a): return a + 30
def fn31(a): return a + 31
def fn32(a): return a + 32
def fn33(a): return a + 33
def fn34(a): return a + 34
def fn35(a): return a + 35
def fn36(a): return a + 36
def fn37(a): return a + 37
def fn38(a): return a + 38
def fn39(a): return a + 39


print("== padding sanity ==")
print(g0 + g119, fn39(1), sum(1 for k in G if k.startswith("fn")))


def pair(a, b):
    return (a, b)


def kw(*, a):
    return a + 1


def probe(tag):
    order.append((tag, G["t"], M.t))
    return tag


def callee(*args):
    order.append(("callee", G["t"], M.t))
    return args


print("== issue repro: previously assigned global ==")
x = 0
res = f(x := g())
print(res, x)
print(G["x"], M.x, "x" in dir(), vars()["x"])

print("== not previously assigned ==")
res = f(fresh := g())
print(res, fresh, G["fresh"], M.fresh)

print("== two walrus targets in one call ==")
t = u = "old"
res = pair(t := g(), u := h())
print(res, t, u, G["t"], G["u"], M.t, M.u)

print("== keyword arguments ==")
t = "old"
res = kw(a=(t := g()))
print(res, t, G["t"], M.t)
t = u = "old"
res = dict(a=(t := 3), b=(u := t + 1))
print(res, t, u, G["t"], G["u"])

print("== later arguments and the callee see the new binding ==")
t = "old"
order = []
res = callee(probe("before"), (t := "new"), probe("after"))
print(res, t, G["t"])
print(order)

print("== global read inside the callee ==")
xr = "old"


def show(v):
    return (v, xr)


print(show(xr := 11), xr, G["xr"])
print(show(xr := xr + 1), xr, M.xr)

print("== if / while / conditional expression ==")
t = "old"
if (t := g()) > 40:
    print("if body", t, G["t"], M.t)
t = "old"
seen = []
it = iter([3, 2, 1, 0])
while (t := next(it)) > 0:
    seen.append((t, G["t"]))
print(seen, t, G["t"])
t = "old"
print("ternary", "skip" if (t := 0) else "taken", t, G["t"])

print("== comprehensions bind the module scope ==")
# A comprehension's walrus target is captured like a function's global read,
# so it gets its own name instead of masking `t` for the whole module.
c = "old"
res = [i for i in range(3) if (c := i) >= 0]
print(res, c, G["c"], M.c)
c = "old"
res = {i for i in range(4) if (c := i * 2) >= 0}
print(sorted(res), c, G["c"])
c = "old"
res = {i: (c := i + 10) for i in range(2)}
print(res, c, G["c"])
c = "old"
res = list(i for i in range(3) if (c := i) >= 0)
print(res, c, G["c"])
c = "old"
res = sum((c := v) for v in range(5))
print(res, c, G["c"])
print("i" in G, "v" in G, "k" in G)

print("== nested and compound expressions ==")
t = "old"
y = (t := g()) + 1
print(y, t, G["t"])
t = u = "old"
res = (t := (u := g()) + 1)
print(res, t, u, G["t"], G["u"])
t = u = "old"
res = [(t := 5), (u := t + 1)]
print(res, t, u, G["t"], G["u"])
t = u = "old"
res = {(t := "k"): (u := 9)}
print(res, t, u, G["t"], G["u"])
t = "old"
res = {(t := 4)}
print(res, t, G["t"])
t = "old"
res = ((t := 8),)
print(res, t, G["t"])
t = u = "old"
res = (t := 0) or (u := 5)
print(res, t, u, G["t"], G["u"])
t = u = "old"
res = (t := 1) and (u := 6)
print(res, t, u, G["t"], G["u"])
t = u = "old"
res = (t := g()) if (u := True) else (never := 0)
print(res, t, u, "never" in G, G["t"], G["u"])
t = "old"
res = f"{(t := 9)}"
print(res, t, G["t"])
t = "old"
res = [10, 20, 30][(t := 1)]
print(res, t, G["t"])
t, u = 1, "old"
t += (u := 4)
print(t, u, G["t"], G["u"])
t = "old"
res = (lambda a=(t := 3): a)()
print(res, t, G["t"])
t = "old"
for i in (t := [1, 2]):
    pass
print(t, i, G["t"])
t = "old"
assert (t := 1)
print(t, G["t"])
t = "old"
match (t := 5):
    case 5:
        print("match", t, G["t"])

print("== rebinding after del and in a loop ==")
del x
print("x" in G)
res = f(x := 13)
print(res, x, G["x"], M.x)
t = "old"
res = 0
for i in range(4):
    res += pair(t := i * 3, 0)[0]
    res += G["t"] + M.t + t
print(res, t, G["t"])

print("== class body walrus stays in the class ==")


class C:
    res = (cb := 1)
    alias = cb


print(C.res, C.alias, C.cb, "cb" in G)

print("== function scope with more than 120 locals ==")
res = ["def big():"]
res += [f"    l{i} = {i}" for i in range(130)]
res += [
    "    def inner():",
    "        return cell",
    "    res = f(cell := g())",
    "    res2 = f(last := l129)",
    "    return res, cell, inner(), res2, last, 'last' in locals()",
]
exec("\n".join(res))
print(big())

print("== exec and compile at module scope ==")
body = (
    "G2 = globals()\n"
    + "".join(f"q{i} = {i}\n" for i in range(130))
    + "ex = ec = 0\n"
    + "def gg(): return 42\n"
    + "res = abs(ex := -gg())\n"
    + "print('inner', res, ex, G2['ex'])\n"
    + "res = [j for j in range(2) if (ec := j + 5) >= 0]\n"
    + "print('inner comp', res, ec, G2['ec'])\n"
)
d = {}
exec(body, d)
print(d["ex"], d["ec"], d["res"])
ex = None
exec(compile(body, "<walrus-3715>", "exec"))
print(ex, G["ex"], G["ec"])
d = {}
print(eval("((ev := 5), globals()['ev'])", d), d["ev"])
t = "old"
print(eval("(t := 6)"), t, G["t"])
