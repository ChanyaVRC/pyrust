# min()/max() homogeneous inline-int and float lanes: first-extreme rule,
# IEEE NaN behaviour, signed zeros, and fall-through to the generic path for
# anything not purely inline-int / float.

nan = float("nan")
inf = float("inf")

# --- inline-int lane ---------------------------------------------------
print(min([3, 1, 2]), max([3, 1, 2]))
print(min([7]), max([7]))
print(min([-5, -5, -5]), max([-5, -5, -5]))
print(min([5, 4, 3, 2, 1]), max([1, 2, 3, 4, 5]))
print(min([0, -1, 1, -140737488355328, 140737488355327]))
print(max([0, -1, 1, -140737488355328, 140737488355327]))
print(min(list(range(1000, 0, -1))), max(list(range(1000))))

# Wider-than-i48 ints and BigInts mixed with inline ints go via the generic path.
print(min([1, 2**47, 2**48, -(2**48)]), max([1, 2**47, 2**48, -(2**48)]))
print(min([2**70, 1, 2**70 + 1]), max([2**70, 1, 2**70 + 1]))
print(min([1, 2, 2**100]), max([1, 2, 2**100]))

# bool mixed with int: first extreme wins and keeps its type.
print(repr(min([1, True, 0, False])), repr(max([0, False, 1, True])))
print(repr(max([True, 1])), repr(max([1, True])))
print(repr(min([False, 0])), repr(min([0, False])))

# --- float lane --------------------------------------------------------
print(min([1.5, -2.0, 3.0]), max([1.5, -2.0, 3.0]))
print(min([2.5]), max([2.5]))
print(min([inf, 1.0, -inf]), max([inf, 1.0, -inf]))
print(min([1e300, 1e-300, 5e-324]), max([1e300, 1e-300, 5e-324]))

# NaN: comparisons are always False, so a NaN never replaces and is never replaced.
print(max([nan, 1.0]), max([1.0, nan]), min([nan, 1.0]), min([1.0, nan]))
print(max([1.0, nan, 2.0]), min([1.0, nan, 2.0]))
print(max([nan, nan]), min([nan, nan]))
print(max([nan, 1.0, 2.0, 3.0]), min([nan, 1.0, 2.0, 3.0]))
print(max([0.0, nan, 5.0, nan]), min([9.0, nan, 5.0, nan]))
nan1 = float("nan")
nan2 = float("nan")
print(max([nan1, 1.0]) is nan1, min([nan1, 1.0]) is nan1)
print(max([nan1, nan2]) is nan1, min([nan1, nan2]) is nan1)

# Signed zeros compare equal, so the first one is returned.
print(repr(max([0.0, -0.0])), repr(max([-0.0, 0.0])))
print(repr(min([0.0, -0.0])), repr(min([-0.0, 0.0])))
print(repr(max([-0.0, 0.0, -0.0])), repr(min([0.0, -0.0, 0.0])))

# --- tuple fast lanes and subclasses -----------------------------------
print(min((3, 1, 2)), max((3, 1, 2)))
print(min((1.5, -2.0, 3.0)), max((1.5, -2.0, 3.0)))
print(max((nan1, 1.0)) is nan1, min((nan1, 1.0)) is nan1)
print(repr(max((0.0, -0.0))), repr(max((-0.0, 0.0))))
print(repr(min((1, 1.0))), repr(max((True, 1))))
print(min((), default=42), max((), default=-42))
print(min((3, 1, 2), key=lambda x: -x), max((3, 1, 2), key=lambda x: -x))


class SubList(list):
    def __iter__(self):
        return iter([100, 50])


class SubTuple(tuple):
    def __iter__(self):
        return iter([100, 50])


print(min(SubList([1, 2, 3])), max(SubList([1, 2, 3])))
print(min(SubTuple((1, 2, 3))), max(SubTuple((1, 2, 3))))

# --- mixed numeric shapes use the generic comparator --------------------
print(repr(min([1, 1.0])), repr(min([1.0, 1])))
print(repr(max([1, 1.0])), repr(max([1.0, 1])))
print(repr(max([2, 1.5, 3, 2.5])), repr(min([2, 1.5, 3, 2.5])))
print(repr(max([1.0, 2.0, 3])), repr(min([3.0, 2.0, 1])))
print(repr(max([1, 2, 3.5])), repr(min([1, 2, 0.5])))
print(max([1, nan]), max([nan, 1]), min([1, nan]), min([nan, 1]))
print(repr(max([True, 2.5])), repr(min([True, 0.5, 2])))
print(max([2**70, 1.0]), min([2**70, 1.0]))

# --- non-numeric homogeneous lists -------------------------------------
print(min(["banana", "apple", "cherry"]), max(["banana", "apple", "cherry"]))
print(min([(2, 1), (1, 9), (1, 2)]), max([(2, 1), (1, 9), (1, 2)]))
print(min([[3], [1, 2], [1]]), max([[3], [1, 2], [1]]))

# --- unchanged knobs ------------------------------------------------------
print(min([3, 1, 2], key=lambda x: -x), max([3, 1, 2], key=lambda x: -x))
print(min([1.5, 0.5], key=lambda x: -x), max([1.5, 0.5], key=lambda x: -x))
print(min([], default=99), max([], default=-99))
print(min([], default=None), max([], default=0.0))
print(min([4, 2, 3], default=0), max([4.5, 2.5], default=0))
print(min(5, 3, 4), max(5.5, 3.5, 4.5))
print(min((3, 1, 2)), max((3.0, 1.0, 2.0)))
print(min(iter([3, 1, 2])), max(iter([3.0, 1.0, 2.0])))
print(min(range(5, 10)), max(range(5, 10)))
print(min({3, 1, 2}), max({3.5, 1.5, 2.5}))


def show_err(fn):
    try:
        fn()
    except Exception as exc:
        print(type(exc).__name__, exc)


show_err(lambda: min([]))
show_err(lambda: max([]))
show_err(lambda: max([1, "a"]))
show_err(lambda: min([1.5, "a"]))
show_err(lambda: max([1.5, 2.5, None]))
show_err(lambda: min([1, 2, 3, "x"]))
show_err(lambda: max([1, 2, 3], foo=1))


class C:
    def __init__(self, v):
        self.v = v

    def __lt__(self, o):
        return self.v < o.v

    def __gt__(self, o):
        return self.v > o.v

    def __repr__(self):
        return f"C({self.v})"


print(min([C(3), C(1), C(2)]), max([C(3), C(1), C(2)]))
print(max([1, C(2)]) if False else "skip")


# Mutation of the list through __eq__/__lt__ is not reachable from the lanes,
# but make sure results stay correct after list mutation between calls.
xs = [5, 3, 9]
print(min(xs), max(xs))
xs.append(11)
xs.insert(0, -1)
print(min(xs), max(xs))
ys = [1.0, 2.0]
ys.append(nan)
print(min(ys), max(ys))
ys[0] = 7
print(min(ys), max(ys))
