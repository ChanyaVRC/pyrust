# Issue #3751: reflected dict/list/tuple/set/frozenset/bytes comparison when a
# subclass __eq__/__ne__ answers NotImplemented (CPython do_richcompare order).
from http.cookies import Morsel


def show(label, *vals):
    print(label, *vals)

# --- Morsel
m = Morsel(); m.set("k", "v", "v")
m2 = Morsel(); m2.set("k", "v", "v")
m3 = Morsel(); m3.set("k", "x", "x")
show("morsel/dict", m == dict(m), dict(m) == m, m != dict(m), dict(m) != m)
show("morsel/morsel", m == m2, m != m2, m == m3, m != m3, m == m, m != m)
show("morsel/other", m == 1, 1 == m, m == [], [] == m, m == None, m != "x", "x" != m)

# --- NotImplemented-returning subclasses
class NI(dict):
    def __eq__(self, other):
        return NotImplemented
class NIL(list):
    def __eq__(self, other):
        return NotImplemented
class NIT(tuple):
    def __eq__(self, other):
        return NotImplemented
class NIS(set):
    def __eq__(self, other):
        return NotImplemented
class NIF(frozenset):
    def __eq__(self, other):
        return NotImplemented

d = NI(a=1)
show("ni dict", NI(a=1) == {"a": 1}, {"a": 1} == NI(a=1), NI(a=1) != {"a": 1}, {"a": 1} != NI(a=1))
show("ni dict2", NI(a=1) == {"a": 2}, {"a": 2} == NI(a=1), NI(a=1) != {"a": 2}, {"a": 2} != NI(a=1))
show("ni self", d == d, d != d, NI(a=1) == NI(a=1), NI(a=1) != NI(a=1))
show("ni other", NI(a=1) == 1, 1 == NI(a=1), NI(a=1) == [], [] == NI(a=1), NI(a=1) == [("a", 1)])

show("ni list", NIL([1]) == [1], [1] == NIL([1]), NIL([1]) != [1], [1] != NIL([1]), NIL([1]) == (1,), (1,) == NIL([1]))
l = NIL([1]); show("ni list self", l == l, l != l, NIL([1]) == NIL([1]), NIL([1]) != NIL([1]))
show("ni tuple", NIT((1,)) == (1,), (1,) == NIT((1,)), NIT((1,)) != (1,), (1,) != NIT((1,)))
t = NIT((1,)); show("ni tuple self", t == t, t != t, NIT((1,)) == NIT((1,)))
show("ni set", NIS({1}) == {1}, {1} == NIS({1}), NIS({1}) != {1}, {1} != NIS({1}),
     NIS({1}) == frozenset({1}), frozenset({1}) == NIS({1}))
s = NIS({1}); show("ni set self", s == s, s != s, NIS({1}) == NIS({1}))
show("ni fset", NIF({1}) == frozenset({1}), frozenset({1}) == NIF({1}), NIF({1}) != frozenset({1}),
     frozenset({1}) != NIF({1}), NIF({1}) == {1}, {1} == NIF({1}))
f = NIF({1}); show("ni fset self", f == f, f != f, NIF({1}) == NIF({1}))
show("ni mixed kinds", NI(a=1) == NIL([1]), NIL([1]) == NI(a=1), NIL([1]) == NIT((1,)))

# --- subclass-first rule: concrete values
class Ret(dict):
    def __init__(self, v, **kw):
        super().__init__(**kw)
        self.v = v
    def __eq__(self, other):
        return self.v
for v in (False, True, "custom", 0, None):
    r = Ret(v, a=1)
    show("ret", repr(v), r == {"a": 1}, {"a": 1} == r, r != {"a": 1}, {"a": 1} != r)

class Calls(dict):
    def __eq__(self, other):
        print("  Calls.__eq__", type(other).__name__)
        return NotImplemented
class Plain(dict):
    pass
class Child(Calls):
    pass
class Loud(dict):
    def __eq__(self, other):
        print("  Loud.__eq__", type(other).__name__)
        return False
print("-- order")
show("plain/calls", Plain(a=1) == Calls(a=1))
show("calls/plain", Calls(a=1) == Plain(a=1))
show("dict/calls", {"a": 1} == Calls(a=1))
show("calls/dict", Calls(a=1) == {"a": 1})
show("plain/loud", Plain(a=1) == Loud(a=1))
show("loud/plain", Loud(a=1) == Plain(a=1))
show("dict/loud", {"a": 1} == Loud(a=1))
show("loud/dict", Loud(a=1) == {"a": 1})
show("calls/child", Calls(a=1) == Child(a=1))
show("child/calls", Child(a=1) == Calls(a=1))
show("plain/calls ne", Plain(a=1) != Calls(a=1))
show("loud ne", Loud(a=1) != {"a": 1}, {"a": 1} != Loud(a=1), Loud(a=1) != Plain(a=1))
show("calls vs loud", Calls(a=1) == Loud(a=1), Loud(a=1) == Calls(a=1))
show("calls vs ni", Calls(a=1) == NI(a=1), NI(a=1) == Calls(a=1))

# --- dict vs non-dict custom
class CE:
    def __init__(self, v): self.v = v
    def __eq__(self, other):
        return self.v
class CNE(CE):
    def __ne__(self, other):
        return self.v
for v in (True, False, NotImplemented):
    c = CE(v)
    show("ce", repr(v), {"a": 1} == c, c == {"a": 1}, {"a": 1} != c, c != {"a": 1})
    c = CNE(v)
    show("cne", repr(v), {"a": 1} == c, c == {"a": 1}, {"a": 1} != c, c != {"a": 1})
    c = CE(v)
    show("ce list", repr(v), [1] == c, c == [1], [1] != c, c != [1], {1} == c, (1,) == c)

# --- direct calls
show("dict.__eq__", {"a": 1}.__eq__({"a": 1}), {"a": 1}.__eq__({"a": 2}), {"a": 1}.__eq__([1]), {"a": 1}.__eq__(1))
show("dict.__ne__", {"a": 1}.__ne__({"a": 1}), {"a": 1}.__ne__({"a": 2}), {"a": 1}.__ne__([1]), {"a": 1}.__ne__(None))
show("dict.__eq__ unbound", dict.__eq__({"a": 1}, NI(a=1)), dict.__eq__(NI(a=1), {"a": 1}), dict.__eq__(NI(a=1), NI(a=1)),
     dict.__ne__({"a": 1}, NI(a=1)), dict.__ne__(NI(a=1), {"a": 2}), dict.__eq__(NI(a=1), 3), dict.__ne__(NI(a=1), 3))
show("list.__eq__", [1].__eq__([1]), [1].__eq__((1,)), list.__eq__([1], NIL([1])), list.__ne__([1], NIL([1])), list.__eq__(NIL([1]), [1]))
show("tuple.__eq__", (1,).__eq__((1,)), (1,).__eq__([1]), tuple.__eq__((1,), NIT((1,))), tuple.__ne__((1,), NIT((1,))))
show("set.__eq__", {1}.__eq__({1}), {1}.__eq__(frozenset({1})), {1}.__eq__([1]), set.__eq__({1}, NIS({1})), set.__ne__({1}, NIS({1})))
show("fset.__eq__", frozenset({1}).__eq__({1}), frozenset({1}).__eq__([1]), frozenset.__eq__(frozenset({1}), NIF({1})), frozenset.__ne__(frozenset({1}), NIF({1})))
show("obj.__eq__", object.__eq__(d, d), object.__eq__(d, {"a": 1}))
show("ne vs eq", NI.__ne__(NI(a=1), {"a": 1}), NI.__ne__(NI(a=1), 1))
show("ne inherited", Calls(a=1).__ne__({"a": 1}), Loud(a=1).__ne__({"a": 1}), Loud(a=1).__eq__({"a": 1}))

# --- == with only __ne__ overridden
class OnlyNe(dict):
    def __ne__(self, other):
        return NotImplemented
show("onlyne", OnlyNe(a=1) == {"a": 1}, OnlyNe(a=1) != {"a": 1}, {"a": 1} != OnlyNe(a=1), OnlyNe(a=1) != OnlyNe(a=1))

class NeNI(dict):
    def __eq__(self, other): return NotImplemented
    def __ne__(self, other): return NotImplemented
show("both NI", NeNI(a=1) == {"a": 1}, NeNI(a=1) != {"a": 1}, {"a": 1} != NeNI(a=1), NeNI(a=1) != NeNI(a=1))

# --- nested containers
show("nested", [NI(a=1)] == [{"a": 1}], [{"a": 1}] == [NI(a=1)], {"k": NI(a=1)} == {"k": {"a": 1}}, {"k": {"a": 1}} == {"k": NI(a=1)},
     (NI(a=1),) == ({"a": 1},), [NIL([1])] == [[1]], [[1]] == [NIL([1])])
show("contains", {"a": 1} in [NI(a=1)], NI(a=1) in [{"a": 1}], [NI(a=1)].index({"a": 1}), [NI(a=1)].count({"a": 1}))

# --- bytes / bytearray
class NIB(bytes):
    def __eq__(self, other): return NotImplemented
class NIBA(bytearray):
    def __eq__(self, other): return NotImplemented
show("ni bytes", NIB(b"a") == b"a", b"a" == NIB(b"a"), NIB(b"a") != b"a", b"a" != NIB(b"a"), NIB(b"a") == NIB(b"a"))
show("ni bytearray", NIBA(b"a") == bytearray(b"a"), bytearray(b"a") == NIBA(b"a"), NIBA(b"a") == b"a", b"a" == NIBA(b"a"))

# --- str / int subclasses for good measure
class NIS2(str):
    def __eq__(self, other): return NotImplemented
class NII(int):
    def __eq__(self, other): return NotImplemented
show("ni str", NIS2("a") == "a", "a" == NIS2("a"), NIS2("a") != "a", "a" != NIS2("a"))
show("ni int", NII(1) == 1, 1 == NII(1), NII(1) != 1, 1 != NII(1))

print("-- ne variants")
class UserNe(dict):
    def __ne__(self, other):
        print("  UserNe.__ne__", type(other).__name__)
        return "ne!"
class NeObj(dict):
    def __eq__(self, other):
        print("  NeObj.__eq__", type(other).__name__)
        return NotImplemented
    __ne__ = object.__ne__
class NeObjFalse(dict):
    def __eq__(self, other):
        return False
    __ne__ = object.__ne__
class NeChild(UserNe):
    pass
show("userne", UserNe(a=1) != {"a": 1}, {"a": 1} != UserNe(a=1), UserNe(a=1) == {"a": 1}, {"a": 1} == UserNe(a=1))
show("userne2", UserNe(a=1) != UserNe(a=1), UserNe(a=1) != NeChild(a=1), NeChild(a=1) != UserNe(a=1))
show("neobj", NeObj(a=1) != {"a": 1}, {"a": 1} != NeObj(a=1), NeObj(a=1) != NeObj(a=1))
show("neobj false", NeObjFalse(a=1) != {"a": 1}, {"a": 1} != NeObjFalse(a=1), NeObjFalse(a=1) == {"a": 1})
show("plain != loud", Plain(a=1) != Loud(a=1), Loud(a=1) != Plain(a=1), Plain(a=1) != Calls(a=1))
show("calls != child", Calls(a=1) != Child(a=1), Child(a=1) != Calls(a=1))

print("-- sets / bytes")
class LoudSet(set):
    def __eq__(self, other):
        print("  LoudSet.__eq__", type(other).__name__)
        return NotImplemented
class LoudFS(frozenset):
    def __eq__(self, other):
        print("  LoudFS.__eq__", type(other).__name__)
        return NotImplemented
show("set/fs", LoudSet({1}) == frozenset({1}), frozenset({1}) == LoudSet({1}), LoudFS({1}) == {1}, {1} == LoudFS({1}),
     LoudSet({1}) == LoudFS({1}), LoudFS({1}) == LoudSet({1}))
show("set != fs", LoudSet({1}) != frozenset({1}), frozenset({1}) != LoudSet({1}), LoudFS({1}) != {1}, {1} != LoudFS({1}))
class LoudB(bytes):
    def __eq__(self, other):
        print("  LoudB.__eq__", type(other).__name__)
        return NotImplemented
class LoudBA(bytearray):
    def __eq__(self, other):
        print("  LoudBA.__eq__", type(other).__name__)
        return NotImplemented
show("bytes", LoudB(b"a") == bytearray(b"a"), bytearray(b"a") == LoudB(b"a"), LoudBA(b"a") == b"a", b"a" == LoudBA(b"a"),
     LoudB(b"a") == LoudBA(b"a"), LoudBA(b"a") == LoudB(b"a"))
show("list/tuple", NIL([1]) == NIT((1,)), NIT((1,)) == NIL([1]), NIL([1]) != NIT((1,)), NIL([1]) == [1], [1] == NIL([1]))

class ML(list):
    def __eq__(self, other):
        print("  ML.__eq__", type(other).__name__)
        return NotImplemented
    def __ne__(self, other):
        print("  ML.__ne__", type(other).__name__)
        return NotImplemented
class MLChild(ML):
    pass
show("ml", ML([1]) == [1], [1] != ML([1]), ML([1]) == MLChild([1]), MLChild([1]) != ML([1]), ML([1]) != ML([1]))
show("unequal", ML([1]) == [2], [2] != ML([1]), NI(a=1) == {"b": 1}, {"b": 1} != NI(a=1))
show("nested ne", [NI(a=1)] != [{"a": 1}], [{"a": 1}] != [NI(a=1)])
