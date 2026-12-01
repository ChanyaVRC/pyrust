"""The weakref / ``__del__`` safepoint skips dead temporaries that hold ints,
floats, strings or ``None`` (#3639). Every value that can own an object must
still be released the moment it dies: containers, tuples, bound methods,
closures, generators and iterators holding a weakref target or a finalizable
instance, including registers written only on some paths (``for`` targets,
``match`` class captures, ``except*`` groups)."""

import weakref

log = []


class Plain:
    def __init__(self, tag):
        self.tag = tag

    def method(self):
        return self.tag


class Finalized:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        log.append(("del", self.tag))


def cb(tag):
    def inner(ref):
        log.append(("cb", tag))

    return inner


def flush(title):
    print(title, log)
    log.clear()


def ident(x):
    return x


def size(x):
    return len(x)


# Keep the hooks armed for the whole file, as in a real program.
keep_plain = Plain("keep")
keep_ref = weakref.ref(keep_plain)
keep_fin = Finalized("keep")


# 1. Int / float / str temporaries in hot loops around the deaths.
def unboxed_loop(n):
    acc = 0
    xs = [1, 2, 3]
    for i in range(n):
        acc += xs[i % 3] + len(xs)
        acc += int(1.5 * i) + len(str(i))
        if i == n // 2:
            Finalized(("mid", i))
            log.append(("after-mid", acc))
    return acc


print(unboxed_loop(10))
flush("unboxed loop")


# 2. Owners reached through containers held only by dead temporaries.
def through_containers():
    size([Finalized("in-list")])
    log.append("after-list")
    size((Finalized("in-tuple"), 1))
    log.append("after-tuple")
    size({"k": Finalized("in-dict")})
    log.append("after-dict")
    size({ident(Plain("in-set-holder")).tag})
    r = weakref.ref(ident(Plain("plain")), cb("plain"))
    log.append(("after-ref", r() is None))
    ident([[Finalized("nested")]])
    log.append("after-nested")


through_containers()
flush("containers")


# 3. Bound methods, closures, generators and iterators as the owners.
def through_callables():
    Finalized("bm").__del__.__self__.tag
    log.append("after-bound")
    obj = Finalized("bm2")
    m = obj.method if hasattr(obj, "method") else obj.__init__
    del obj
    log.append("after-del-obj")
    del m
    log.append("after-del-m")

    def make(o):
        return lambda: o.tag

    make(Finalized("closure"))()
    log.append("after-closure")
    next(iter([Finalized("iter")]))
    log.append("after-iter")

    def g(o):
        yield o.tag

    next(g(Finalized("gen")))
    log.append("after-gen")


through_callables()
flush("callables")


# 4. Registers written on some paths only.
def fresh(tag):
    yield Finalized(tag)


def partial_writes():
    for f in fresh("for-target"):
        log.append(("loop", f.tag))
        del f
    log.append("after-for")

    match Plain(Finalized("match")):
        case Plain(tag=t):
            log.append(("matched", t.tag))
    del t
    log.append("after-match")

    try:
        raise ExceptionGroup("g", [ValueError(Finalized("star"))])
    except* ValueError as eg:
        log.append(("star", len(eg.exceptions)))
    log.append("after-star")


partial_writes()
flush("partial writes")


# 5. Floats and strings flowing next to owners in one expression.
def mixed(n):
    total = 0.0
    for i in range(n):
        total += float(i) + size([Finalized(("m", i))]) * 0.5
        log.append(("step", i, str(i) + "!"))
    return total


print(mixed(3))
flush("mixed")

del keep_fin
log.append("keep-fin-gone")
del keep_plain
log.append(("keep-ref", keep_ref() is None))
flush("end")
