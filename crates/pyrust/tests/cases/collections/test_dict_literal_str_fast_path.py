# Dict displays built by the hot `BuildDict` path (#3589): empty literals,
# all-`str`-key literals, duplicates, mixed-equal keys, evaluation order and
# unhashable-key errors must all match CPython.

# Empty and small str-key literals.
print({}, len({}))
print({"a": 1}, {"a": 1, "b": 2}, {"a": 1, "b": 2, "c": 3, "d": 4})

# Duplicate str keys keep the first key's position, last value wins.
print({"a": 1, "a": 2})
print(list({"a": 1, "b": 2, "a": 3}), {"a": 1, "b": 2, "a": 3})
print({"x": 1, "y": 2, "x": 3, "y": 4, "x": 5})

# More than five entries (presized table) with duplicates.
big = {"a": 1, "b": 2, "c": 3, "d": 4, "e": 5, "f": 6, "g": 7, "a": 8, "f": 9}
print(big, list(big))

# Dynamic str keys (no static hint) take the runtime scan.
k1, k2 = "p", "p"
print({k1: 1, k2: 2}, {k1: 1, "q": 2, k2: 3})
print({"s" + "t": 1, "st": 2})

# Mixed-equal numeric keys unify; first key object, last value.
print({1: "a", True: "b"}, list({1: "a", True: "b"}))
print({1: "a", 1.0: "b"}, list({1: "a", 1.0: "b"}))
print({"a": 1, 1: 2, "a": 3})
print({1: 1, "a": 2, 1.0: 3, "a": 4})

# Static-str keys and a non-str dynamic key.
n = 7
print({"a": 1, n: 2, "b": 3})

# Left-to-right evaluation of keys then values.
log = []


def t(tag, v):
    log.append(tag)
    return v


print({t("k1", "a"): t("v1", 1), t("k2", "b"): t("v2", 2), t("k3", "a"): t("v3", 3)})
print(log)

# An exception in a value stops evaluation of later items.
log.clear()
try:
    {t("k1", "a"): t("v1", 1), t("k2", "b"): 1 // 0, t("k3", "c"): t("v3", 3)}
except ZeroDivisionError as e:
    print("ZDE", e)
print(log)

# Unhashable keys raise the exact CPython TypeError.
for make in (
    lambda: {"a": 1, [1]: 2},
    lambda: {{}: 1},
    lambda: {"a": 1, "b": 2, {1}: 3},
    lambda: {([1], 2): 0},
):
    try:
        make()
    except TypeError as e:
        print("TypeError", e)

# Each evaluation yields a fresh, independent dict.
def mk(i):
    return {"a": i, "b": i}


a, b = mk(1), mk(2)
a["c"] = 3
print(a, b, a is not b, mk(1) == mk(1))
e1, e2 = {}, {}
e1["z"] = 1
print(e1, e2, e1 is not e2)

# Mutation after build still honours key-table conversion.
m = {"a": 1, "b": 2}
m[1] = 3
m["a"] = 4
del m["b"]
print(m, list(m))
m2 = {}
m2[1] = "x"
m2["a"] = "y"
print(m2)

# Values that are themselves dicts / lists keep identity semantics.
inner = [1]
dd = {"a": inner, "b": inner}
print(dd["a"] is dd["b"], dd)
