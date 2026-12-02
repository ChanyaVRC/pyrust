"""Parity tests for native-frame and range-cell ForIter loop cursors (#3675)."""

from collections import deque


def test_reversed_list_live_mutation_and_aliasing():
    # Live element replacement is observed; post-construction append is ignored.
    xs = [10, 20, 30, 40]
    it = reversed(xs)
    out = []
    for x in it:
        out.append((x, it.__length_hint__()))
        if x == 40:
            xs.append(50)
            xs[1] = 200
    assert out == [(40, 3), (30, 2), (200, 1), (10, 0)]
    assert list(it) == []
    assert it.__length_hint__() == 0

    # Shrinking below the cursor ends iteration immediately and permanently.
    ys = [1, 2, 3, 4, 5]
    it2 = reversed(ys)
    seen = []
    for y in it2:
        seen.append(y)
        if y == 5:
            ys.pop()
            ys.pop()
            ys.pop()
    assert seen == [5]
    ys.extend([10, 20, 30, 40, 50])
    assert list(it2) == []

    # Aliased next(it) inside the loop body shares the exact same cursor.
    zs = [1, 2, 3, 4, 5, 6]
    it3 = reversed(zs)
    pairs = []
    for z in it3:
        pairs.append((z, next(it3)))
    assert pairs == [(6, 5), (4, 3), (2, 1)]
    assert list(it3) == []

    # break + list(it) drains the exact remainder.
    ws = [10, 20, 30, 40, 50]
    it4 = reversed(ws)
    head = []
    for w in it4:
        head.append(w)
        if w == 40:
            break
    assert head == [50, 40]
    assert it4.__length_hint__() == 3
    assert list(it4) == [30, 20, 10]
    assert list(it4) == []

    # __setstate__ mid-loop on reversed(tuple) updates the shared cursor.
    ss = (100, 200, 300, 400)
    it5 = reversed(ss)
    got = []
    jumped = False
    for v in it5:
        got.append(v)
        if not jumped and v == 400:
            jumped = True
            it5.__setstate__(1)
    assert got == [400, 200, 100]


def test_reversed_sequences_and_range():
    # tuple, ASCII str, non-ASCII str, bytes, bytearray
    assert list(reversed((1, 2, 3))) == [3, 2, 1]
    t_out = []
    for x in reversed((1, 2, 3)):
        t_out.append(x)
    assert t_out == [3, 2, 1]

    s_out = []
    for ch in reversed("abc"):
        s_out.append(ch)
    assert s_out == ["c", "b", "a"]

    u_out = []
    for ch in reversed("a\u00e9\u2603\U0001f600"):
        u_out.append(ch)
    assert u_out == ["\U0001f600", "\u2603", "\u00e9", "a"]

    b_out = []
    for b in reversed(b"xyz"):
        b_out.append(b)
    assert b_out == [122, 121, 120]

    ba = bytearray(b"abcd")
    ba_it = reversed(ba)
    ba_out = []
    for b in ba_it:
        ba_out.append(b)
        if b == ord("d"):
            ba[1] = ord("Z")
            ba.append(ord("!"))
    assert ba_out == [ord("d"), ord("c"), ord("Z"), ord("a")]

    # reversed(range(...)) with aliasing, break, length_hint, negative step, empty
    r_it = reversed(range(10, 0, -2))
    r_out = []
    for x in r_it:
        r_out.append((x, r_it.__length_hint__()))
        if x == 4:
            break
    assert r_out == [(2, 4), (4, 3)]
    assert list(r_it) == [6, 8, 10]

    r_it2 = reversed(range(6))
    r_pairs = []
    for x in r_it2:
        r_pairs.append((x, next(r_it2)))
    assert r_pairs == [(5, 4), (3, 2), (1, 0)]

    empty_out = []
    for x in reversed(range(0)):
        empty_out.append(x)
    assert empty_out == []


def test_iter_sequence_and_range_shared_cursor():
    # iter(list) with live append, aliased next, break + list(it), length_hint
    xs = [1, 2, 3]
    it = iter(xs)
    out = []
    for x in it:
        out.append((x, it.__length_hint__()))
        if x == 2:
            xs.append(4)
    assert out == [(1, 2), (2, 1), (3, 1), (4, 0)]

    xs2 = [10, 20, 30, 40, 50]
    it2 = iter(xs2)
    stepped = []
    for x in it2:
        stepped.append(x)
        if x == 10:
            stepped.append(next(it2))
        elif x == 30:
            break
    assert stepped == [10, 20, 30]
    assert it2.__length_hint__() == 2
    assert list(it2) == [40, 50]

    # iter(range) with aliased next, break + list(it), length_hint
    rit = iter(range(1, 12, 2))
    rout = []
    for x in rit:
        rout.append((x, rit.__length_hint__()))
        if x == 1:
            rout.append((next(rit), rit.__length_hint__()))
        elif x == 5:
            break
    assert rout == [(1, 5), (3, 4), (5, 3)]
    assert list(rit) == [7, 9, 11]

    # iter(tuple), iter(str), iter(bytes), iter(bytearray)
    assert [x for x in iter((7, 8, 9))] == [7, 8, 9]
    assert [c for c in iter("hi\u2603")] == ["h", "i", "\u2603"]
    assert [b for b in iter(b"ab")] == [97, 98]
    ba = bytearray(b"ab")
    ba_out = []
    for b in iter(ba):
        ba_out.append(b)
        if b == 97:
            ba.append(99)
    assert ba_out == [97, 98, 99]


def test_guarded_iterators_keep_mutation_guards():
    # iter(dict), reversed(dict), iter(dict.items()), iter(set), iter(deque)
    d = {1: "a", 2: "b"}
    raised = False
    try:
        for k in iter(d):
            d[3] = "c"
    except RuntimeError:
        raised = True
    assert raised

    d2 = {1: "a", 2: "b"}
    raised = False
    try:
        for k in reversed(d2):
            d2[3] = "c"
    except RuntimeError:
        raised = True
    assert raised

    d3 = {1: "a", 2: "b"}
    raised = False
    try:
        for k, v in iter(d3.items()):
            d3[3] = "c"
    except RuntimeError:
        raised = True
    assert raised

    s = {1, 2}
    raised = False
    try:
        for x in iter(s):
            s.add(3)
    except RuntimeError:
        raised = True
    assert raised

    dq = deque([1, 2, 3])
    raised = False
    try:
        for x in iter(dq):
            dq.append(4)
    except RuntimeError:
        raised = True
    assert raised


def test_map_and_filter_fast_paths_and_reentrancy():
    assert [x for x in map(abs, [-3, -1, 2])] == [3, 1, 2]
    assert [x for x in map(abs, range(-3, 2))] == [3, 2, 1, 0, 1]
    assert [x for x in map(abs, reversed([-3, -1, 2]))] == [2, 1, 3]
    assert [x for x in map(lambda a, b: a + b, [1, 2, 3], range(10, 13))] == [11, 13, 15]

    # Re-entrant next() on the same map object inside its callback
    src = [1, 2, 3, 4]
    re_out = []
    m = None

    def f(x):
        if x == 1:
            re_out.append(("inner", next(m)))
        return x * 10

    m = map(f, src)
    for v in m:
        re_out.append(("outer", v))
    assert re_out == [("inner", 20), ("outer", 10), ("outer", 30), ("outer", 40)]

    # break + list(m)
    m2 = map(abs, [-1, -2, -3, -4])
    got = []
    for v in m2:
        got.append(v)
        if v == 2:
            break
    assert got == [1, 2]
    assert list(m2) == [3, 4]

    # filter over list, range, reversed, and re-entrant next()
    assert [x for x in filter(None, [0, 1, 0, 2, 3])] == [1, 2, 3]
    assert [x for x in filter(lambda x: x % 2 == 0, range(6))] == [0, 2, 4]
    assert [x for x in filter(lambda x: x > 1, reversed([0, 1, 2, 3]))] == [3, 2]

    f_out = []
    flt = None

    def pred(x):
        if x == 1:
            f_out.append(("inner", next(flt)))
        return x % 2 == 1

    flt = filter(pred, [1, 2, 3, 4, 5])
    for v in flt:
        f_out.append(("outer", v))
    assert f_out == [("inner", 3), ("outer", 1), ("outer", 5)]


def test_custom_iter_returning_native_cursors():
    class RevBox:
        def __init__(self, xs):
            self.xs = xs

        def __iter__(self):
            return reversed(self.xs)

    class RangeBox:
        def __iter__(self):
            return iter(range(4))

    assert [x for x in RevBox([1, 2, 3])] == [3, 2, 1]
    assert [x for x in RangeBox()] == [0, 1, 2, 3]


test_reversed_list_live_mutation_and_aliasing()
test_reversed_sequences_and_range()
test_iter_sequence_and_range_shared_cursor()
test_guarded_iterators_keep_mutation_guards()
test_map_and_filter_fast_paths_and_reentrancy()
test_custom_iter_returning_native_cursors()
print("OK")
