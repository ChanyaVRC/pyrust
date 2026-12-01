# PEP 709 (#3594): list / set / dict comprehensions run inline in the
# enclosing frame.  Iteration targets stay isolated from same-named enclosing
# bindings (also when the body raises), walrus targets bind the enclosing
# scope, closures and introspection behave as in CPython 3.12, and the
# comprehension's source / targets are released when it finishes.
import sys
import weakref


def show(label, fn):
    try:
        print(label, fn())
    except Exception as exc:  # noqa: BLE001 - print the CPython-visible error
        print(label, "EXC", type(exc).__name__, exc)


print([x for x in (1, 2, 3)], sorted({x for x in (1, 2, 3)}), {k: k for k in (1, 2, 3)})
print([x * y for x in range(3) for y in range(3) if x != y])
print([[y for y in range(x)] for x in range(4)])
print({k: [v for v in range(k)] for k in range(3)})
print([(a, rest) for a, *rest in [(1, 2, 3), (4,)]])
print([x for x in range(10) if x % 2 if x > 3], [x for x in []])


def target_does_not_leak():
    x = "outer"
    return x, [x for x in range(3)]


def unbound_outer_stays_unbound():
    r = [x for x in range(3)]
    return r, x  # noqa: F821 - UnboundLocalError, not the loop value
    x = 1


def outer_restored_after_raise():
    x = "outer"
    try:
        [1 // (x - 2) for x in range(3)]
    except ZeroDivisionError:
        pass
    return x


def unbound_after_raise():
    try:
        [1 // (x - 2) for x in range(3)]
    except ZeroDivisionError:
        pass
    return x  # noqa: F821
    x = 0


def first_iterable_is_outer():
    x = [10, 20]
    return [x for x in x]


def unbound_free_read():
    return [y for _ in range(1)]  # noqa: F821
    y = 1


def target_declared_global():
    global GX
    GX = "g"
    return [GX for GX in range(2)], GX


for label, fn in [
    ("isolation", target_does_not_leak),
    ("unbound", unbound_outer_stays_unbound),
    ("raise restores", outer_restored_after_raise),
    ("raise unbound", unbound_after_raise),
    ("first iterable", first_iterable_is_outer),
    ("free unbound", unbound_free_read),
    ("global target", target_declared_global),
]:
    show(label, fn)

x = "module"
print(x, [x for x in range(2)], globals()["x"])


def walrus():
    r = [(last := v) for v in range(4)]
    return last, r


def walrus_nested():
    total = 0
    r = [[(total := total + y) for y in range(x)] for x in range(4)]
    return total, r


show("walrus", walrus)
show("walrus nested", walrus_nested)
print([(MW := i * 2) for i in range(4)], MW)
print([(MW := i * 3) for i in range(4)], MW)
g_ns, l_ns = {}, {}
print(eval("[(w := i) for i in range(3)]", g_ns, l_ns), sorted(k for k in g_ns if k != "__builtins__"), l_ns)


def closures():
    late = [lambda: i for i in range(3)]
    early = [lambda i=i: i for i in range(3)]
    n = 10
    outer = [lambda: n + 1 for _ in range(2)]
    n = 20
    return [f() for f in late], [f() for f in early], [f() for f in outer]


def nested_generators():
    m = [[1, 2], [3, 4]]
    return [sum(v for v in row) for row in m], [list(v * k for v in row) for k, row in enumerate(m)]


def nested_function():
    k = 2

    def inner():
        return [k * i for i in range(3)]

    return inner()


show("closures", closures)
show("nested generators", nested_generators)
show("nested function", nested_function)


def comp_locals():
    a = 1
    return [sorted(locals()) for x in range(1)]


def comp_eval_nested():
    a = 10
    return [[eval("a + i + j") for j in range(2)] for i in range(2)]


def comp_frame():
    return [sys._getframe().f_code.co_name for _ in range(1)]


show("locals", comp_locals)
show("eval nested", comp_eval_nested)
show("frame", comp_frame)


class C:
    y = 5
    vals = [i * 2 for i in range(3)]
    try:
        bad = [y for _ in range(1)]
    except NameError as exc:
        bad = str(exc)


print(C.vals, C.bad)


class Obj:
    pass


def lifetime():
    o = Obj()
    w = weakref.ref(o)
    src = [o]
    [id(v) for v in src]
    [id(v) for v in [o] if v]
    del o, src
    return w() is None


def shadowed_builtins(set, list, dict):
    return sorted({x for x in set}), [x for x in list], {k: v for k, v in dict.items()}


def in_generator():
    yield [x for x in range(3)]


def in_method():
    class B:
        def f(self):
            return 1

    class D(B):
        def f(self):
            return [super().f() + i for i in range(2)]

    return D().f()


show("lifetime", lifetime)
show("shadowed builtins", lambda: shadowed_builtins([3, 1, 2], [1], {"a": 1}))
show("generator", lambda: list(in_generator()))
show("super", in_method)
show("not iterable", lambda: [x for x in 5])
