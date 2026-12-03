"""Anonymous temporary phi coalescing for short-circuit and/or and ternaries (#3720)."""


def insertion_sort(arr):
    a = list(arr)
    for i in range(1, len(a)):
        key = a[i]
        j = i - 1
        while j >= 0 and a[j] > key:
            a[j + 1] = a[j]
            j -= 1
        a[j + 1] = key
    return a


def chained_and(xs):
    out = []
    for x in xs:
        if x > 0 and x < 10 and (x & 1):
            out.append(x)
    return out


def chained_and_values(triples):
    out = []
    for a, b, c in triples:
        out.append(a and b and c)
    return out


def chained_or(xs):
    out = []
    for x in xs:
        if x < -5 or x == 0 or x > 5:
            out.append(x)
    return out


def chained_or_values(triples):
    out = []
    for a, b, c in triples:
        out.append(a or b or c)
    return out


def mixed_and_or(xs):
    c = 0
    for x in xs:
        if (x > 0 and x < 10) or (x > 20 and x < 30):
            c += 1
    return c


def while_or_loop(xs):
    i = len(xs) - 1
    steps = 0
    while i > 0 or (i == 0 and xs[0] > 0):
        steps += 1
        i -= 1
    return i, steps


def reused_operands_locals(pairs):
    out = []
    for a, b in pairs:
        x = a and b
        y = a or b
        out.append((a, b, x, y))
    return out


def reused_operands_temps(pairs):
    out = []
    for a, b in pairs:
        t = a + 1
        u = b + 2
        x = t and u
        y = t or u
        z = (a * 2) and (b * 3)
        out.append((t, u, x, y, z))
    return out


def reused_live_temp_direct(a, b):
    t = a + 1
    x = t and (b + 2)
    y = t or (b + 3)
    return (t, x, y)


def nested_ternaries(xs):
    s1 = 0
    s2 = 0
    v_acc = 0
    vals = []
    for x in xs:
        s1 += x + 1 if x > 0 else x - 1
        v = (x + 1 if x > 10 else x - 1) if x > 0 else (x * 2 if x < -10 else 0)
        s2 += v
        v_acc = v_acc + 1 if x >= 0 else v_acc - 1
        vals.append(v)
    return s1, s2, v_acc, vals


def ternary_reused_operands(xs):
    out = []
    for a, b, flag in xs:
        t = a + 10
        u = b + 20
        r = t if flag else u
        out.append((t, u, r))
    return out


def short_circuit_side_effects():
    log = []

    def rec(tag, val):
        log.append(tag)
        return val

    r1 = rec("a1", 0) and rec("b1", 1)
    r2 = rec("a2", 2) and rec("b2", 3)
    r3 = rec("a3", 4) or rec("b3", 5)
    r4 = rec("a4", 0) or rec("b4", 6)
    r5 = rec("t1", 7) if rec("c1", True) else rec("f1", 8)
    r6 = rec("t2", 9) if rec("c2", False) else rec("f2", 10)
    return (r1, r2, r3, r4, r5, r6), log


def exceptions_in_rhs():
    def boom():
        raise ValueError("boom")

    def ok(v):
        return v

    # Prior local value must survive when RHS raises inside try/except.
    x = 99
    try:
        x = ok(1) and boom()
    except ValueError:
        pass
    r1 = x

    y = 88
    try:
        y = ok(0) or boom()
    except ValueError:
        pass
    r2 = y

    z = 77
    try:
        z = ok(1) if False else boom()
    except ValueError:
        pass
    r3 = z

    # Short-circuited RHS must NOT raise.
    r4 = ok(0) and boom()
    r5 = ok(5) or boom()
    r6 = ok(11) if True else boom()

    # Exception in loop with short-circuit condition.
    items = [2, 1, 0, 3, -1]
    seen = []
    for k in items:
        try:
            if k >= 0 and (10 // k) > 2:
                seen.append(k)
        except ZeroDivisionError:
            seen.append("div0")

    return r1, r2, r3, r4, r5, r6, seen


def del_and_reassignment(xs):
    out = []
    for x in xs:
        a = x + 1
        b = x - 1
        r = a and b
        del a
        b = b * 10
        out.append((r, b))
    # Delete and rebind inside a loop with ternary and short-circuit merge.
    acc = 0
    for x in xs:
        v = x * 2 if x > 0 else -x
        acc += v
        if x == 2:
            del v
            v = 100
        acc += v
    return out, acc


def walrus_and_rebind(xs):
    out = []
    for x in xs:
        t = x
        res = (t := t + 1) and (t * 2)
        out.append((t, res))
    return out


print(insertion_sort([5, 2, 9, 1, 5, 6, 0, -3, 4]))
print(insertion_sort([]), insertion_sort([1]), insertion_sort([3, 2, 1]))
print(chained_and(range(-5, 15)))
print(chained_and_values([(0, 1, 2), (1, 0, 2), (1, 2, 3), ("", "x", "y"), ("a", "b", "c")]))
print(chained_or(range(-8, 9)))
print(chained_or_values([(0, 0, 0), (0, 0, 7), (0, 5, 7), (3, 5, 7), ("", [], "ok")]))
print(mixed_and_or(range(-5, 35)))
print(while_or_loop([1, 2, 3]), while_or_loop([0, 2, 3]), while_or_loop([-1]))
print(reused_operands_locals([(0, 5), (3, 0), (3, 5), (0, 0), ("a", ""), ("", "b")]))
print(reused_operands_temps([(-1, -2), (-1, 3), (2, -2), (2, 3)]))
print(reused_live_temp_direct(-1, 5), reused_live_temp_direct(2, 5), reused_live_temp_direct(2, -2))
print(nested_ternaries([-20, -10, -1, 0, 1, 10, 11, 25]))
print(ternary_reused_operands([(1, 2, True), (1, 2, False), (0, 5, True), (0, 5, False)]))
print(short_circuit_side_effects())
print(exceptions_in_rhs())
print(del_and_reassignment([-2, 0, 1, 2, 3]))
print(walrus_and_rebind([-2, -1, 0, 1, 2]))
