"""Multi-use loop-carried phi args and chained params coalesce into the local (#3677)."""


def true_break(n):
    i = 0
    while True:
        i += 1
        if i >= n:
            break
    return i


def continue_loop(n):
    i = 0
    s = 0
    while i < n:
        i += 1
        if i & 1:
            continue
        s += i
    return i, s


def grid(g):
    s = 0
    for row in g:
        for v in row:
            s += v
    return s


def str_cmp(st):
    c = 0
    for ch in st:
        if ch == "a":
            c += 1
    return c


def insertion(a):
    for i in range(1, len(a)):
        key = a[i]
        j = i - 1
        while j >= 0 and a[j] > key:
            a[j + 1] = a[j]
            j -= 1
        a[j + 1] = key
    return a


def old_value_read_after_update(n):
    # `old` keeps the pre-update value of `i` alive across the store.
    i = 0
    out = []
    while i < n:
        old = i
        i += 1
        out.append((old, i))
    return out


def old_value_read_late(n):
    i = 0
    out = []
    while True:
        old = i
        i = i + 1
        if i > n:
            break
        out.append(old + i)
    return out, i


def value_used_after_overwrite(n):
    # The new value is overwritten before the back-edge.
    i = 0
    seen = []
    while i < n:
        i += 1
        seen.append(i)
        i += 1
    return i, seen


def reassigned_between(n):
    i = 0
    t = 0
    while i < n:
        i += 1
        t = i
        i = 10 * i
        if i > 50:
            break
    return i, t


def delete_in_loop(n):
    i = 0
    out = []
    while i < n:
        i += 1
        out.append(i)
        if i == 2:
            del i
            i = 5
    return out, i


def locals_in_loop(n):
    i = 0
    snap = []
    while i < n:
        i += 1
        snap.append(dict(locals())["i"])
    return snap


def closure_cell(n):
    i = 0
    fs = []
    while i < n:
        i += 1
        fs.append(lambda: i)
    return [f() for f in fs]


def try_in_loop(xs):
    i = 0
    n = 0
    while i < len(xs):
        i += 1
        try:
            n += 10 // xs[i - 1]
        except ZeroDivisionError:
            n += 1000
            continue
    return i, n


def nested_swap(n):
    a = 0
    b = 1
    for _ in range(n):
        a, b = b, a + b
    return a, b


def nested_while(n):
    t = 0
    i = 0
    while i < n:
        j = 0
        while j < i:
            t += j
            j += 1
        i += 1
    return t, i


def nested_for_acc(m):
    t = 0
    for r in range(m):
        for c in range(r):
            t += c
        t += 1
    return t


def branch_join(xs):
    c = 0
    d = 0
    for x in xs:
        if x % 3 == 0:
            c += 1
        else:
            d += x
    return c, d


def generator_loop(n):
    i = 0
    while i < n:
        i += 1
        yield i
        i += 1


print(true_break(5), continue_loop(7), grid([[1, 2], [3], []]), str_cmp("banana"))
print(insertion([5, 2, 9, 1, 5, 6]), old_value_read_after_update(3), old_value_read_late(3))
print(value_used_after_overwrite(5), reassigned_between(9), delete_in_loop(4))
print(locals_in_loop(3), closure_cell(3))
print(try_in_loop([1, 0, 2, 5]), nested_swap(10), nested_while(5))
print(nested_for_acc(5), branch_join(range(10)), list(generator_loop(5)))
