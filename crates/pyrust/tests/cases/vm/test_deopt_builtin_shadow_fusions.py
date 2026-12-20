"""Parity: fused builtin calls must deopt when the builtin name is shadowed (#4256).

Hot loops call a fused builtin (`CallGlobalUnary`, `IsInstanceGlobal`,
`IsSubclassGlobal`, `type(x) is T`, ...) BEFORE, DURING (mid-loop) and AFTER the
name is rebound, deleted or replaced, through every mutation mechanism:
module assignment/`del`, `global` in a callee, `globals()`, `builtins.X`,
`setattr`/`delattr(builtins, ..)`, closures, nested defs, `exec` with a custom
`__builtins__` (dict, module, mapping subclass) and non-callable rebinding.
Results are run-length encoded so the switch iterations are observable without
raw `id()` addresses.  Every section runs <= 5000 loop iterations.
"""
import builtins
import types

G = globals()
S = "abcd"
L = [1, 2, 3]
NAMES = ["len", "abs", "id", "bool", "str", "ord", "chr", "set", "type", "callable", "range",
         "isinstance", "issubclass", "int", "list", "dict", "min", "max", "sum"]
ORIG = {k: getattr(builtins, k) for k in NAMES}


def mk(tag):
    def f(*a, **k):
        return tag
    return f


CUSTOM = {k: mk(k + "*") for k in NAMES}
CUSTOM["id"] = mk(7)
CUSTOM["range"] = mk("xy")


NOVAL = object()


def rle(out):
    res = []
    prev = None
    cnt = 0
    for x in out:
        if cnt and x == prev:
            cnt += 1
        else:
            if cnt:
                res.append(prev + " x" + repr(cnt))
            prev = x
            cnt = 1
    if cnt:
        res.append(prev + " x" + repr(cnt))
    return " | ".join(res)


def E(expr):
    return ["out.append(repr(%s))" % expr]


def IF(cond):
    return ["if %s:" % cond, "    r = 'yes'", "else:", "    r = 'no'", "out.append(r)"]


# (label, shadowed builtin, body lines of the hot loop)
PR = [
    ("len", "len", E("len(S)")), ("abs", "abs", E("abs(-3)")), ("id", "id", E("id(S) == 7")),
    ("bool", "bool", E("bool(S)")), ("str", "str", E("str(5)")), ("ord", "ord", E("ord('a')")),
    ("chr", "chr", E("chr(65)")), ("set", "set", E("set((1, 2))")), ("type", "type", E("type(S)")),
    ("type_is", "type", E("type(S) is str")), ("callable", "callable", E("callable(S)")),
    ("range", "range", ["t = 0", "for j in range(3):", "    t += 1", "out.append(repr(t))"]),
    ("isinstance", "isinstance", E("isinstance(1.5, int)")),
    ("isinstance_if", "isinstance", IF("isinstance(1.5, (int, str))")),
    ("issubclass", "issubclass", E("issubclass(bool, int)")),
    ("issubclass_if", "issubclass", IF("issubclass(str, int)")),
    ("int", "int", E("int('7')")), ("list", "list", E("list((1, 2))")), ("dict", "dict", E("dict()")),
    ("min", "min", E("min(3, 1)")), ("max", "max", E("max(3, 1)")), ("sum", "sum", E("sum((1, 2))")),
]
PROBE_SRC = ("def probe(st, n, tick, out):\n    i = st[0]\n    while i < n:\n        st[0] = i\n"
             "        tick(i)\n        %s\n        i += 1\n    st[0] = n\n")


def compile_probe(body, env):
    exec(PROBE_SRC % "\n        ".join(body), env)
    return env["probe"]


PROBES = [(lab, nm, compile_probe(body, G)) for lab, nm, body in PR]


def reset(name):
    G.pop(name, None)
    setattr(builtins, name, ORIG[name])


def window(k1, k2, ap, un):
    def tick(i):
        if i == k1:
            ap()
        elif i == k2:
            un()
    return tick


def toggle(per, ap, un):
    def tick(i):
        if i and i % per == 0:
            if (i // per) % 2:
                ap()
            else:
                un()
    return tick


def run(probe, name, tick, n=150):
    out = []
    st = [0]
    try:
        while st[0] < n:
            try:
                probe(st, n, tick, out)
            except Exception as e:
                out.append(repr(e))
                st[0] += 1
    finally:
        reset(name)
    return rle(out)


def sweep(title, mech, n=150, k1=50, k2=100, probes=PROBES, val=NOVAL):
    for idx, (lab, nm, probe) in enumerate(probes):
        ap, un = mech(nm, CUSTOM[nm] if val is NOVAL else val, idx)
        print(title, lab, run(probe, nm, window(k1, k2, ap, un), n))
    print(title, "pristine", all(getattr(builtins, k) is v for k, v in ORIG.items()),
          all(k not in G for k in NAMES))


def m_globals(name, val, idx):  # globals()[k] = v ... globals().pop(k) / del globals()[k]
    def ap():
        G[name] = val

    def un():
        if idx % 2:
            del G[name]
        else:
            G.pop(name)
    return ap, un


def m_global_stmt(name, val, idx):  # `global X; X = v` / `global X; del X` inside callees
    G["_V"] = val
    exec("def _ap():\n    global %s\n    %s = _V\ndef _un():\n    global %s\n    del %s\n"
         % (name, name, name, name), G)
    return G["_ap"], G["_un"]


def m_bi_attr(name, val, idx):  # builtins.X = v
    G["_V"] = val
    G["_O"] = ORIG[name]
    a = compile("builtins.%s = _V" % name, "<ap>", "exec")
    u = compile("builtins.%s = _O" % name, "<un>", "exec")
    return (lambda: exec(a, G)), (lambda: exec(u, G))


def m_bi_setattr(name, val, idx):  # setattr(builtins, X, v)
    return (lambda: setattr(builtins, name, val)), (lambda: setattr(builtins, name, ORIG[name]))


def m_bi_del(name, val, idx):  # del builtins.X  /  delattr(builtins, X)
    d = compile("del builtins.%s" % name, "<del>", "exec")
    ap = (lambda: exec(d, G)) if idx % 2 else (lambda: delattr(builtins, name))
    return ap, (lambda: setattr(builtins, name, ORIG[name]))


# ── 1. baseline: no mutation, every fused builtin behaves natively ───────────
sweep("base", lambda nm, v, i: (lambda: None, lambda: None))

# ── 2. module-level assignment mid-loop, `del` restores the builtin ──────────
MODSRC = "i = 0\nwhile i < 90:\n    if i == 30:\n        %s = CUSTOM[%r]\n    elif i == 60:\n        del %s\n    %s\n    i += 1\n"
for lab, nm, body in PR:
    out = []
    exec(MODSRC % (nm, nm, nm, "\n    ".join(body)), G)
    print("mod", lab, rle(out), nm in G)
out = []
i = 0
while i < 60:
    if i == 20:
        len = lambda x: -1  # noqa: E731
    if i == 40:
        del len
    out.append(repr(len("ab")))
    i += 1
print("mod literal", rle(out))

# ── 3. `global X` rebind / `global X; del X` inside a callee, mid-loop ───────
sweep("global", m_global_stmt)

# ── 4. globals()[k] = v mid-loop, globals().pop(k) / del globals()[k] ────────
sweep("globals", m_globals)

# ── 5. builtins.X = custom mid-loop, restored in finally ─────────────────────
try:
    sweep("bi.attr", m_bi_attr)
finally:
    for k in NAMES:
        setattr(builtins, k, ORIG[k])

# ── 6. setattr(builtins, X, custom) mid-loop ─────────────────────────────────
try:
    sweep("bi.setattr", m_bi_setattr)
finally:
    for k in NAMES:
        setattr(builtins, k, ORIG[k])

# ── 7. del builtins.X / delattr(builtins, X) mid-loop -> NameError, restore ──
try:
    sweep("bi.del", m_bi_del)
finally:
    for k in NAMES:
        setattr(builtins, k, ORIG[k])

# ── 8. closure-captured rebinding and nested function shadowing ──────────────
CLO = ("def outer(n, out):\n    %s = ORIG[%r]\n    def sw(v):\n        nonlocal %s\n        %s = v\n"
       "    i = 0\n    while i < n:\n        if i == 20:\n            sw(CUSTOM[%r])\n        elif i == 40:\n"
       "            sw(ORIG[%r])\n        %s\n        i += 1\n")
NST = ("def outer(n, out):\n    def %s(*a, **k):\n        return 'inner'\n    i = 0\n    while i < n:\n"
       "        %s\n        i += 1\n")
for lab, nm, body in PR:
    out = []
    exec(CLO % (nm, nm, nm, nm, nm, nm, "\n        ".join(body)), G)
    G["outer"](60, out)
    out2 = []
    exec(NST % (nm, "\n        ".join(body)), G)
    G["outer"](60, out2)
    print("closure", lab, rle(out), "||", rle(out2))
    out3 = []
    compile_probe(body, G)([0], 3, lambda i: None, out3)
    print("after", lab, rle(out3))
del G["outer"]

# ── 9. exec(code, {'__builtins__': custom_dict}) incl. dict mutated mid-loop ──
for idx, (lab, nm, body) in enumerate(PR):
    bd = dict(builtins.__dict__)
    env = {"__builtins__": bd, "S": S, "L": L}
    probe = compile_probe(body, env)
    if idx % 3 == 0:
        bd[nm] = CUSTOM[nm]  # custom from the very first iteration, removed mid-loop
        ap, un = (lambda: bd.__setitem__(nm, ORIG[nm])), (lambda: bd.__setitem__(nm, CUSTOM[nm]))
    elif idx % 3 == 1:
        ap, un = (lambda: bd.__setitem__(nm, CUSTOM[nm])), (lambda: bd.pop(nm))
    else:
        ap, un = (lambda: bd.pop(nm)), (lambda: bd.__setitem__(nm, ORIG[nm]))
    print("exec.dict", lab, run(probe, nm, window(20, 40, ap, un), 60))

# ── 10. exec with a module / dict-subclass `__builtins__` ────────────────────
class SwitchBuiltins(dict):
    over = None

    def __getitem__(self, k):
        if self.over is not None and k == self.over[0]:
            return self.over[1]
        return dict.__getitem__(self, k)


for idx, (lab, nm, body) in enumerate(PR):
    mod = types.ModuleType("fake_builtins")
    mod.__dict__.update(builtins.__dict__)
    probe = compile_probe(body, {"__builtins__": mod, "S": S, "L": L})
    if idx % 2:
        ap, un = (lambda: delattr(mod, nm)), (lambda: setattr(mod, nm, ORIG[nm]))
    else:
        ap, un = (lambda: setattr(mod, nm, CUSTOM[nm])), (lambda: setattr(mod, nm, ORIG[nm]))
    print("exec.module", lab, run(probe, nm, window(20, 40, ap, un), 60))
    sb = SwitchBuiltins(builtins.__dict__)
    probe = compile_probe(body, {"__builtins__": sb, "S": S, "L": L})
    ap, un = (lambda: setattr(sb, "over", (nm, CUSTOM[nm]))), (lambda: setattr(sb, "over", None))
    print("exec.mapping", lab, run(probe, nm, window(20, 40, ap, un), 60))

# ── 11. non-callable rebinding (exact TypeError text) and restoring back ─────
sweep("noncall.globals", m_globals, 40, 10, 25, val=5)
sweep("noncall.global", m_global_stmt, 40, 10, 25, val=None)
try:
    sweep("noncall.setattr", m_bi_setattr, 40, 10, 25, val="s")
finally:
    for k in NAMES:
        setattr(builtins, k, ORIG[k])

# ── 12. ping-pong toggles, protocol hooks and comprehension-time shadowing ───
for lab, nm, probe in PROBES:
    if lab in ("len", "type_is", "range", "isinstance", "isinstance_if", "issubclass_if", "callable"):
        ap, un = m_globals(nm, CUSTOM[nm], 0)
        print("toggle", lab, run(probe, nm, toggle(40, ap, un), 400))


class Meta(type):
    sub = True

    def __instancecheck__(cls, x):
        return Meta.sub

    def __subclasscheck__(cls, x):
        return Meta.sub


class Hooked(metaclass=Meta):
    n = 2

    def __len__(self):
        return Hooked.n


class Prop:
    kind = int

    @property
    def __class__(self):
        return Prop.kind


h = Hooked()
p = Prop()
out = []
for i in range(60):
    if i == 20:
        Meta.sub = False
        Hooked.n = 9
        Prop.kind = str
    out.append(repr((isinstance(3, Hooked), issubclass(int, Hooked), len(h), isinstance(p, int),
                     type(p) is Prop, callable(h))))
print("hooks", rle(out))

CALLS = []


def bump(i):
    if i == 3:
        G["len"] = CUSTOM["len"]
    elif i == 6:
        del G["len"]
    return i


print("comp", [bump(i) and len(S) for i in range(9)], [len(S) for _ in "ab"])
print("final", all(getattr(builtins, k) is v for k, v in ORIG.items()), all(k not in G for k in NAMES))
