# Issue #4260 (T4): re-entrant protocol container-mutation safety matrix.
#
# User-defined __eq__, __hash__, __lt__, __repr__, __len__, __next__, and key=
# callbacks mutate the active container during optimized operations across
# list, dict, set, and collections.deque. Pins exact exception types, error
# messages, and post-mutation container state against CPython 3.12.3.
from collections import deque


def capture(fn):
    try:
        return ("ok", fn())
    except Exception as e:
        return (type(e).__name__, str(e))


class Ctl:
    def __init__(self, at=1):
        self.at, self.calls, self.act = at, 0, None

    def fire(self):
        self.calls += 1
        if self.calls == self.at and self.act is not None:
            self.act()


class H:
    def __init__(self, n, ctl=None):
        self.n, self.ctl = n, ctl

    def __lt__(self, other):
        if self.ctl: self.ctl.fire()
        return self.n < other.n

    def __eq__(self, other):
        if self.ctl: self.ctl.fire()
        return isinstance(other, H) and self.n == other.n

    def __hash__(self):
        if self.ctl: self.ctl.fire()
        return hash(self.n)

    def __repr__(self):
        return f"H{self.n}"


def ns(c):
    return [getattr(x, "n", x) for x in c]


def seq_muts(c):
    return {
        "append": lambda: c.append(H(99)), "pop": lambda: c.pop(),
        "clear": lambda: c.clear(), "insert": lambda: c.insert(0, H(98)),
        "del": lambda: c.__delitem__(0), "extend": lambda: c.extend([H(7), H(8)]),
        "setitem": lambda: c.__setitem__(0, H(55)),
    }


def armed(cls, nums, mut, at=1):
    ctl = Ctl(at)
    c = cls(H(n, ctl) for n in nums)
    ctl.act = seq_muts(c)[mut]
    return c, ctl


print("== 1. list.sort: __lt__ mutates list ==")
for mut in ("append", "clear", "insert", "extend"):
    lst, ctl = armed(list, [3, 1, 2, 0], mut, 2)
    print(mut, capture(lst.sort), ns(lst), ctl.calls >= 2)
for mut in ("pop", "del", "setitem"):
    lst, ctl = armed(list, [3, 1, 2, 0], mut, 2)
    print(mut, capture(lst.sort), sorted(ns(lst)), ctl.calls)
lst, _ = armed(list, [3, 1, 2, 0], "append", 2)
print("reverse", capture(lambda: lst.sort(reverse=True)), ns(lst))

print("== 2. list.sort(key=): key / key.__lt__ mutates list ==")
for mut in ("append", "pop", "clear", "insert", "del", "setitem", "reverse"):
    lst, seen = [5, 3, 4, 1, 2], []
    key_muts = {
        "append": lambda: lst.append(100), "pop": lst.pop, "clear": lst.clear,
        "insert": lambda: lst.insert(0, 100), "del": lambda: lst.__delitem__(0),
        "setitem": lambda: lst.__setitem__(0, 100), "reverse": lst.reverse,
    }
    def key_fn(x):
        seen.append(x)
        if len(seen) == 2: key_muts[mut]()
        return x
    print(mut, capture(lambda: lst.sort(key=key_fn)), lst, len(seen))
lst = [3, 1, 2]
print("rev", capture(lambda: lst.sort(key=lambda x: lst.append(0) or x, reverse=True)), lst)
lst = [3, 1, 2]
print("len", capture(lambda: lst.sort(key=lambda x: len(lst))), lst)
lst, ctl = [3, 1, 2], Ctl(1)
ctl.act = lambda: lst.append(99)
print("key_lt", capture(lambda: lst.sort(key=lambda x: H(x, ctl))), lst, ctl.calls >= 1)

print("== 3. sorted(): key / __lt__ mutates source list ==")
src = [4, 2, 3, 1]
print("key_app", capture(lambda: sorted(src, key=lambda x: src.append(9) or x)), src)
src = [3, 1, 2]
print("key_clr", capture(lambda: sorted(src, key=lambda x: src.clear() or x)), src)
for mut in ("append", "clear", "pop"):
    src, ctl = armed(list, [2, 1, 3], mut, 1)
    print(mut, capture(lambda: ns(sorted(src))), ns(src), ctl.calls >= 1)

print("== 4. min()/max(): __lt__ and key mutate list ==")
for fn in (min, max):
    for mut in ("append", "clear", "pop"):
        lst, _ = armed(list, [1, 3, 2], mut, 1)
        r = capture(lambda: fn(lst))
        print(fn.__name__, mut, r[0], getattr(r[1], "n", r[1]), ns(lst))
    lst, calls = [3, 1, 2], []
    def k_app(x):
        calls.append(x)
        if len(calls) == 1: lst.append(0)
        return x
    print(fn.__name__, "k_app", capture(lambda: fn(lst, key=k_app)), lst, calls)
    lst = [3, 1, 2]
    print(fn.__name__, "k_clr", capture(lambda: fn(lst, key=lambda x: lst.clear() or x)), lst)
    lst = [3, 1, 2]
    print(fn.__name__, "k_pop", capture(lambda: fn(lst, key=lambda x: lst.pop() if len(lst) > 1 else x)), lst)

print("== 5. in / index / count / remove: __eq__ mutates list ==")
ops = {
    "in": lambda l: H(7, l[1].ctl) in l, "index": lambda l: l.index(H(7, l[1].ctl)),
    "count": lambda l: l.count(H(7, l[1].ctl)), "remove": lambda l: l.remove(H(7, l[1].ctl)),
}
for op, f in ops.items():
    for mut in ("append", "pop", "clear", "insert", "del", "setitem"):
        lst, ctl = armed(list, [1, 2, 3, 7], mut, 2)
        print(op, mut, capture(lambda: f(lst)), ns(lst), ctl.calls)
lst, _ = armed(list, [1, 2, 3], "append", 1)
print("index_bnd", capture(lambda: lst.index(H(5), 0, 2)), ns(lst))
lst, _ = armed(list, [1, 2], "append", 1)
print("index_hi", capture(lambda: lst.index(H(99), 0, 10)), ns(lst))

print("== 6. list == / != / < / <=: __eq__/__lt__ mutate operands ==")
for mut in ("append", "pop", "clear", "insert"):
    a, _ = armed(list, [1, 2, 3], mut, 1)
    b = [H(n) for n in (1, 2, 3)]
    print(mut, "eq_a", capture(lambda: a == b), ns(a), ns(b))
    ctl = Ctl(2)
    a, b = [H(n, ctl) for n in (1, 2, 3)], [H(n) for n in (1, 2, 3)]
    ctl.act = seq_muts(b)[mut]
    print(mut, "eq_b", capture(lambda: a == b), ns(a), ns(b))
    a, _ = armed(list, [1, 2, 3], mut, 3)
    b = [H(n) for n in (1, 2, 4)]
    print(mut, "lt_a", capture(lambda: a < b), ns(a), ns(b))
    ctl = Ctl(1)
    a, b = [H(n, ctl) for n in (1, 2)], [H(n) for n in (1, 2, 3)]
    ctl.act = seq_muts(b)[mut]
    print(mut, "le_b", capture(lambda: a <= b), ns(a), ns(b))
    a, _ = armed(list, [1, 2], mut, 1)
    b = [H(1), H(2), H(3)]
    print(mut, "ne_a", capture(lambda: a != b), ns(a), ns(b))

print("== 7. repr(list/dict/set): __repr__ mutates + self-cycles ==")
for mut in ("append", "pop", "clear", "insert"):
    lst, ctl = [], Ctl(1)
    ctl.act = seq_muts(lst)[mut]
    class R:
        def __init__(self, n): self.n = n
        def __repr__(self):
            if self.n == 1: ctl.fire()
            return f"R{self.n}"
    lst.extend([R(0), R(1), R(2)])
    print("list", mut, capture(lambda: repr(lst)), len(lst))
lst = []
class Cyc:
    def __repr__(self):
        lst.append(lst)
        return "Cyc"
lst.extend([Cyc(), 1])
print("list_cyc", capture(lambda: repr(lst)), len(lst))
lst = [1, 2]; lst.append(lst)
print("list_self", repr(lst), str(lst), lst == lst, capture(lambda: lst < lst))
d = {}
class DR:
    def __repr__(self):
        d["added"] = 1
        return "DR"
d[1] = DR()
print("dict_repr", capture(lambda: repr(d)), len(d))
d = {}; d["me"] = d
print("dict_self", repr(d))
d = {1: 2}; d["me"] = [d]
print("dict_nest", repr(d), len(d))
s = set()
class SR:
    def __hash__(self): return 1
    def __eq__(self, other): return isinstance(other, SR)
    def __repr__(self):
        s.add(2)
        return "SR"
s.add(SR())
sr_res = capture(lambda: repr(s))
print("set_repr", sr_res[0], "SR" in sr_res[1], len(s), 2 in s)

print("== 8. dict iteration / update / lookup with mutations ==")
for name, fn in (
    ("add", lambda d: [d.__setitem__("new", 0) for _ in d]),
    ("del", lambda d: [d.__delitem__(k) for k in d]),
    ("pop", lambda d: [d.pop(k) for k in d]),
    ("same", lambda d: ([d.__setitem__(k, 1) for k in d], sorted(d.values()))[1]),
    ("swap", lambda d: [(d.__delitem__(k), d.__setitem__("x", 0)) for k in d]),
    ("items", lambda d: [d.__setitem__(k + "!", v) for k, v in d.items()]),
    ("values", lambda d: [d.clear() for _ in d.values()]),
    ("keys", lambda d: [d.setdefault(k + "?", 0) for k in d.keys()]),
    ("popitem", lambda d: [d.popitem() for _ in d]),
):
    d = {"a": 1, "b": 2, "c": 3}
    print(name, capture(lambda: fn(d)), sorted(d))
d = {"a": 1}; it = iter(d); d["b"] = 2
print("stale", capture(lambda: next(it)), capture(lambda: next(it)))
d = {1: 1, 2: 2}; it = iter(d.items()); next(it); d.clear()
print("items_clr", capture(lambda: next(it)))
d = {1: 1, 2: 2}; it = iter(d); d.clear(); d.update({5: 5, 6: 6})
print("same_sz", capture(lambda: list(it)))
for mut in ("clear", "pop", "grow"):
    d, ctl = {1: "a", 2: "b"}, Ctl()
    ctl.act = {"clear": d.clear, "pop": lambda: d.pop(2, None), "grow": lambda: d.update({i: i for i in range(10, 26)})}[mut]
    other = {H(2, ctl): "z", H(3): "y"}
    print("upd", mut, capture(lambda: d.update(other)), len(d), ctl.calls)
    d, ctl = {H(1): "a", H(2): "b"}, Ctl()
    ctl.act = {"clear": d.clear, "pop": lambda: d.pop(H(2), None), "grow": lambda: d.update({i: i for i in range(10, 26)})}[mut]
    print("get", mut, capture(lambda: d.get(H(2, ctl))), len(d), ctl.calls)
d, ctl = {1: 1, 2: 2}, Ctl()
ctl.act = lambda: d.update({i: i for i in range(10, 26)})
print("setitem", capture(lambda: d.__setitem__(H(3, ctl), "x")), len(d), H(3) in d)

print("== 9. set iteration / == / <= / in / discard with mutations ==")
for name, fn in (
    ("add", lambda s: [s.add(x + 10) for x in s]),
    ("discard", lambda s: [s.discard(x) for x in s]),
    ("clear", lambda s: [s.clear() for _ in s]),
    ("pop", lambda s: [s.pop() for _ in s]),
    ("update", lambda s: [s.update([x + 10]) for x in s]),
    ("same", lambda s: ([s.add(x) for x in s], sorted(s))[1]),
):
    s = {1, 2, 3}
    print(name, capture(lambda: fn(s)), len(s))
s = {1, 2, 3}; it = iter(s); next(it); s.clear()
print("stale_clr", capture(lambda: next(it)))
s = {1, 2, 3}; it = iter(s); s.add(4)
print("stale_add", capture(lambda: list(it)))
for mut in ("clear", "grow"):
    s, ctl = {H(1), H(2)}, Ctl()
    ctl.act = {"clear": s.clear, "grow": lambda: s.update(range(50, 70))}[mut]
    print("in", mut, capture(lambda: H(1, ctl) in s), len(s), ctl.calls)
    s, ctl = {H(1), H(2)}, Ctl()
    ctl.act = {"clear": s.clear, "grow": lambda: s.update(range(50, 70))}[mut]
    print("disc", mut, capture(lambda: s.discard(H(2, ctl))), len(s), ctl.calls)
    s1, s2, ctl = {H(1), H(2), H(3)}, {H(1), H(2), H(3)}, Ctl()
    ctl.act = {"clear": s2.clear, "grow": lambda: s2.add(H(77))}[mut]
    for h in s1: h.ctl = ctl
    print("eq", mut, capture(lambda: s1 == s2), len(s1), len(s2), ctl.calls)
    s1, s2, ctl = {H(1), H(2)}, {H(1), H(2), H(3)}, Ctl()
    ctl.act = {"clear": s1.clear, "grow": lambda: s1.add(H(77))}[mut]
    for h in s2: h.ctl = ctl
    print("le", mut, capture(lambda: s1 <= s2), len(s1), len(s2), ctl.calls)
s1, s2, ctl = {H(1), H(2)}, {H(1), H(2), H(3)}, Ctl()
ctl.act = s2.clear
for h in s2: h.ctl = ctl
print("le_clr_rhs", capture(lambda: s1 <= s2), len(s1), len(s2), ctl.calls)

print("== 10. list.extend(gen/it) & __next__ mutating target ==")
lst = [1, 2]
def gen_append():
    for i in range(3):
        lst.append(i + 10)
        yield i
print("gen_app", capture(lambda: lst.extend(gen_append())), lst)
lst = [1, 2, 3]
def gen_clear():
    yield "a"; lst.clear(); yield "b"
print("gen_clr", capture(lambda: lst.extend(gen_clear())), lst)
lst = [1, 2, 3]
print("self", capture(lambda: lst.extend(lst)), lst)
class It:
    def __init__(self, n, target): self.i, self.n, self.target = 0, n, target
    def __iter__(self): return self
    def __next__(self):
        if self.i >= self.n: raise StopIteration
        self.i += 1
        self.target.insert(0, -self.i)
        return self.i
for label, f in (
    ("extend", lambda l: l.extend(It(3, l))), ("list", lambda l: list(It(3, l))),
    ("slice", lambda l: l.__setitem__(slice(0, 1), It(2, l))), ("sorted", lambda l: sorted(It(3, l))),
    ("iadd", lambda l: l.__iadd__(It(2, l))), ("tuple", lambda l: tuple(It(2, l))),
):
    lst = [0, 1]
    print(label, capture(lambda: f(lst)), lst)
lst = [1, 2, 3]
print("comp_pop", capture(lambda: [(lst.pop(), x) for x in lst]), lst)

print("== 11. __len__ / __iter__ re-entrancy ==")
class LenMut:
    def __init__(self, target): self.target = target
    def __len__(self):
        self.target.append("len")
        return 2
    def __iter__(self): return iter(("p", "q"))
for label, f in (
    ("extend", lambda l: l.extend(LenMut(l))), ("list", lambda l: list(LenMut(l))),
    ("tuple", lambda l: tuple(LenMut(l))), ("sorted", lambda l: sorted(LenMut(l))),
    ("bool", lambda l: bool(LenMut(l))), ("len", lambda l: len(LenMut(l))),
    ("fromkeys", lambda l: dict.fromkeys(LenMut(l))),
):
    lst = [0]
    print(label, capture(lambda: f(lst)), lst)

print("== 12. collections.deque mutated during iteration / comparison ==")
def dq_loop(mutate):
    dq = deque([1, 2, 3])
    return capture(lambda: [mutate(dq) for _ in dq]), list(dq)
for label, m in (
    ("append", lambda d: d.append(0)), ("pop", lambda d: d.pop()),
    ("popleft", lambda d: d.popleft()), ("rotate", lambda d: d.rotate(1)),
    ("swap", lambda d: (d.pop(), d.append(9))), ("clear", lambda d: d.clear()),
):
    print(label, dq_loop(m))
dq = deque([1, 2, 3]); it = iter(dq); next(it); dq.append(4)
print("stale", capture(lambda: next(it)))
dq = deque([1, 2, 3]); it = reversed(dq); dq.clear()
print("stale_rev", capture(lambda: next(it)))
for op, f in (
    ("in", lambda d: H(3, d[0].ctl) in d), ("index", lambda d: d.index(H(3, d[0].ctl))),
    ("count", lambda d: d.count(H(3, d[0].ctl))), ("remove", lambda d: d.remove(H(3, d[0].ctl))),
):
    for mut in ("append", "pop", "clear"):
        dq, ctl = armed(deque, [1, 2, 3], mut, 2)
        print(op, mut, capture(lambda: f(dq)), ns(dq), ctl.calls)
d1, _ = armed(deque, [1, 2], "append", 1)
print("dq_eq", capture(lambda: d1 == deque([H(1), H(2)])), ns(d1))
d1, _ = armed(deque, [1, 2], "clear", 1)
print("dq_lt", capture(lambda: d1 < deque([H(1), H(3)])), ns(d1))
dq = deque([1, 2]); dq.append(dq)
print("dq_cyc", repr(dq))

print("== 13. exception precedence & re-entrant list ops ==")
ctl = Ctl(2); lst = [H(2, ctl), H(1, ctl), H(3, ctl)]
ctl.act = lambda: (lst.append(H(0)), 1 / 0)
print("zdiv_sort", capture(lst.sort), sorted(ns(lst)))
lst = [3, 1, 2]
print("key_err", capture(lambda: lst.sort(key=lambda x: (lst.append(x), (_ for _ in ()).throw(KeyError(x))))), lst)
for label, mk in (
    ("sort", lambda l: l.sort), ("reverse", lambda l: l.reverse),
    ("slice_clr", lambda l: (lambda: l.__setitem__(slice(None), []))),
    ("copy", lambda l: l.copy), ("extend_empty", lambda l: (lambda: l.extend([]))),
):
    ctl = Ctl(2); lst = [H(2, ctl), H(1, ctl), H(3, ctl)]; ctl.act = mk(lst)
    print("reent", label, capture(lst.sort), ns(lst))

print("== 14. post-error container usability ==")
ctl = Ctl(2); lst = [H(3, ctl), H(1, ctl), H(2, ctl)]; ctl.act = lambda: lst.append(H(0))
capture(lst.sort); lst.pop(); lst.sort()
print("list_ok", ns(lst), ns(sorted(lst)), len(lst))
d = {1: 1, 2: 2}; capture(lambda: [d.__setitem__(k + 10, 0) for k in d])
print("dict_ok", sorted(d), sum(d.values()), len(d), {**d} == d)
s = {1, 2}; capture(lambda: [s.add(k + 10) for k in s])
print("set_ok", sorted(s), len(s), s | {99} >= s)
dq = deque([1, 2]); capture(lambda: [dq.append(k) for k in dq])
print("dq_ok", list(dq), sum(dq), len(dq))
