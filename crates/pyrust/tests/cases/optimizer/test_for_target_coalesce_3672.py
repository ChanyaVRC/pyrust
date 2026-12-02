"""Loop-variable coalescing of ForIter / Unpack targets (#3672)."""


def unbound_after_empty():
    try:
        for x in []:
            pass
        return x
    except UnboundLocalError:
        return "unbound"


def keeps_last(xs):
    x = 99
    for x in xs:
        pass
    return x


def keeps_prev_on_empty():
    x = 5
    for x in []:
        x
    return x


def locals_snapshot(xs):
    out = []
    for x in xs:
        out.append(dict(locals())["x"])
    return out


def clobber_in_body(xs):
    out = []
    for x in xs:
        y = x
        x = x * 10
        out.append((y, x))
    return out


def pair_swap(ps):
    out = []
    for a, b in ps:
        a, b = b, a
        out.append((a, b))
    return out


def pair_reuse(ps):
    out = []
    for a, b in ps:
        c = a
        a = 7
        out.append((c, a, b))
    return out


def pair_closure(ps):
    fs = []
    for a, b in ps:
        fs.append(lambda: (a, b))
    return [f() for f in fs]


def unpack_statements():
    t = (1, 2)
    a, b = t
    b, a = a, b
    t = (t, 3)
    t, b = t
    return a, b, t


def unpack_error_keeps_targets(t):
    a, b = 100, 200
    try:
        a, b = t
    except ValueError as e:
        err = str(e)
    return a, b, err


def enumerate_targets(xs):
    r = []
    for i, x in enumerate(xs):
        r.append(i * x)
        i = -1
    return r, i, x


def zip_targets_after_loop(a, b):
    for x, y in zip(a, b):
        pass
    return x, y


def nested_pairs(ps):
    out = []
    for a, b in ps:
        for c, d in [(a, b), (b, a)]:
            out.append((a, b, c, d))
    return out


def break_reads_target(xs):
    for x in xs:
        if x > 2:
            break
    return x


def gen_loop(xs):
    for x in xs:
        yield x
        yield x + 1


print(unbound_after_empty(), keeps_last([1, 2, 3]), keeps_prev_on_empty())
print(locals_snapshot([1, 2]), clobber_in_body([1, 2]))
print(pair_swap([(1, 2), (3, 4)]), pair_reuse([(1, 2), (3, 4)]))
print(pair_closure([(1, 2), (3, 4)]), unpack_statements())
print(unpack_error_keeps_targets((1, 2, 3)), enumerate_targets([1, 2, 3]))
print(zip_targets_after_loop([1, 2], [3, 4]), nested_pairs([(1, 2), (3, 4)]))
print(break_reads_target([1, 2, 3, 4]), list(gen_loop([1, 2])))
