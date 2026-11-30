# Insn::Unpack inline fast path for exact-length tuple/list (#3563): the
# source/destination register aliasing, error wording, and non-exact sources
# must behave exactly like CPython.


def aliasing():
    t = (1, 2)
    t, b = t
    print("alias tuple", t, b)

    t = (1, 2)
    a, t = t
    print("alias tuple 2", a, t)

    lst = [10, 20, 30]
    lst, y, z = lst
    print("alias list", lst, y, z)

    # the only strong reference to the source lives in a destination
    x, y = (object(), 5)[0:2][::-1]
    print("fresh tuple", type(y).__name__, x)

    p = [[1, 2], [3, 4]]
    p, q = p
    print("nested", p, q)


def sizes():
    (one,) = (7,)
    print(one)
    (one,) = [8]
    print(one)
    a, b, c = (1, 2, 3)
    print(a, b, c)
    a, b, c = [1, 2, 3]
    print(a, b, c)
    a, b, c, d, e = (1, "x", None, 2.5, [1])
    print(a, b, c, d, e)
    # empty target list
    [] = ()
    [] = []
    (*_,) = ()


def errors():
    for src in [(1,), (1, 2, 3), [1], [1, 2, 3], (), []]:
        try:
            a, b = src
        except ValueError as e:
            print(type(src).__name__, len(src), "->", e)
    try:
        a, b = 5
    except TypeError:
        print("int not iterable")
    try:
        a, b = None
    except TypeError:
        print("None not iterable")


def error_leaves_destinations_untouched():
    a, b = "old-a", "old-b"
    try:
        a, b = (1, 2, 3)
    except ValueError:
        pass
    print(a, b)
    try:
        a, b = [1]
    except ValueError:
        pass
    print(a, b)


class T2(tuple):
    def __iter__(self):
        return iter(("sub", "iter"))


class L2(list):
    def __iter__(self):
        return iter(("lsub", "iter"))


class Plain(tuple):
    pass


def subclasses():
    a, b = T2((1, 2))
    print(a, b)
    a, b = L2([1, 2])
    print(a, b)
    a, b = Plain((3, 4))
    print(a, b)
    a, b = T2((1, 2, 3))
    print(a, b)
    try:
        a, b = Plain((1, 2, 3))
    except ValueError as e:
        print(e)


def other_iterables():
    def gen():
        yield 1
        yield 2

    a, b = gen()
    print(a, b)
    a, b = {"k": 1, "j": 2}
    print(a, b)
    a, b = {1, 2} - {1} | {9}
    print(sorted([a, b]))
    a, b = "xy"
    print(a, b)
    a, b = b"ab"
    print(a, b)
    a, b = range(2)
    print(a, b)
    a, b = iter((5, 6))
    print(a, b)
    a, b = {"k": 1}.items().__iter__().__next__()
    print(a, b)
    try:
        a, b = gen(),
        print("tuple of gen", a)
    except ValueError as e:
        print(e)


def loops():
    pairs = [(i, i * 2) for i in range(5)]
    tot = 0
    for a, b in pairs:
        tot += a * b
    print(tot)
    for a, b in [[1, 2], [3, 4]]:
        print(a, b)
    for a, b in {"x": 1, "y": 2}.items():
        print(a, b)
    for i, (a, b) in enumerate(pairs[:2]):
        print(i, a, b)
    for a, b, c in [(1, 2, 3), [4, 5, 6]]:
        print(a, b, c)
    try:
        for a, b in [(1, 2), (3,)]:
            print(a, b)
    except ValueError as e:
        print(e)
    try:
        for a, b in [(1, 2), [3, 4, 5]]:
            print(a, b)
    except ValueError as e:
        print(e)


def mutation_during_unpack():
    class Evil:
        def __del__(self):
            print("del Evil")

    a, b = Evil(), 1
    a, b = (1, 2)
    print("after overwrite", a, b)

    holder = [Evil(), 2]
    first, second = holder
    holder = None
    print("holder dropped")
    first = None
    print("first dropped")


def del_on_overwritten_source():
    class Evil:
        def __del__(self):
            print("del Evil")

    # The tuple holding the Evil is only reachable through `t`; unpacking into
    # `t` itself must keep the element alive in its new register.
    t = (Evil(), 3)
    t, n = t
    print(type(t).__name__, n)
    t = None
    print("end")


def call_args():
    def f():
        return 1, 2

    a, b = f()
    print(a, b)
    a, b = (lambda: [3, 4])()
    print(a, b)
    a, b = divmod(7, 2)
    print(a, b)


def swap_and_chain():
    a, b = 1, 2
    a, b = b, a
    print(a, b)
    x = y = (1, 2)
    p, q = x
    r, s = y
    print(p, q, r, s, x is y)
    (a, b), c = (1, 2), 3
    print(a, b, c)
    a, (b, c) = 1, [2, 3]
    print(a, b, c)


def shared_list_mutated_after():
    lst = [1, 2]
    a, b = lst
    lst.append(3)
    lst[0] = 99
    print(a, b, lst)


aliasing()
sizes()
errors()
error_leaves_destinations_untouched()
subclasses()
other_iterables()
loops()
mutation_during_unpack()
del_on_overwritten_source()
call_args()
swap_and_chain()
shared_list_mutated_after()
