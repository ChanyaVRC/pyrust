# Parity fixture (T17, #4259): PEP 442 cyclic __del__ finalization, once-only
# resurrection semantics, __del__ / weakref-callback ordering in cycles, and
# finalizer exceptions routed to sys.unraisablehook.
#
# Automatic collection is disabled for the whole run (restored in `finally`);
# every collection is an explicit gc.collect().  Output only depends on event
# order, booleans and sorted names -- never on addresses or absolute counts.
import gc
import sys
import weakref

_orig_enabled = gc.isenabled()
_orig_hook = sys.unraisablehook
gc.disable()

events = []
keep = []


def section(title):
    print("== " + title + " ==")


def flush(label):
    print(label, events)
    del events[:]


class Tracked:
    def __init__(self, name):
        self.name = name

    def __del__(self):
        events.append("del:" + self.name)


try:
    # 1. plain refcount finalization runs exactly once
    section("refcount: __del__ runs once")
    t = Tracked("r1")
    del t
    flush("after del:")
    gc.collect()
    flush("after collect:")

    # 2. resurrection from refcount __del__ is finalized only once
    section("refcount: resurrection is finalized once")

    class Phoenix:
        count = 0

        def __init__(self, name):
            self.name = name

        def __del__(self):
            Phoenix.count += 1
            events.append("phoenix-del:%s:%d" % (self.name, Phoenix.count))
            keep.append(self)

    p = Phoenix("p1")
    wr = weakref.ref(p)
    del p
    flush("first drop:")
    print("resurrected:", len(keep), keep[0].name, "weakref dead:", wr() is None)
    revived = keep.pop()
    del revived
    flush("second drop (no second __del__):")
    gc.collect()
    flush("collect:")
    print("count:", Phoenix.count)

    # 4. cycle of finalizable objects: PEP 442 collects them, finalizing each once
    section("cycle: both members have __del__")
    a = Tracked("c4a")
    b = Tracked("c4b")
    a.other = b
    b.other = a
    wa = weakref.ref(a)
    wb = weakref.ref(b)
    del a, b
    flush("before collect:")
    gc.collect()
    print("finalized sorted:", sorted(events))
    print("each exactly once:", len(events) == 2)
    del events[:]
    print("weakrefs dead:", wa() is None, wb() is None)
    print("garbage list empty:", gc.garbage == [])

    # 5. a self-referencing finalizable object
    section("cycle: self-referencing object")
    s = Tracked("c5")
    s.me = s
    del s
    flush("before collect:")
    gc.collect()
    flush("after collect:")
    gc.collect()
    flush("second collect:")

    # 6. resurrection inside a cyclic __del__ is finalized once
    section("cycle: resurrection finalized once")
    stash = []

    class CycPhoenix:
        def __init__(self, name):
            self.name = name
            self.me = self

        def __del__(self):
            events.append("cycphoenix-del:" + self.name)
            stash.append(self)

    cp = CycPhoenix("c6")
    wcp = weakref.ref(cp)
    del cp
    gc.collect()
    flush("first collect:")
    print("resurrected objects:", len(stash), "weakref cleared:", wcp() is None)
    print("object usable:", stash[0].name, stash[0].me is stash[0])
    stash.pop().me = None
    flush("after dropping stash (refcount path):")
    gc.collect()
    flush("another collect:")

    # 8. weakref callback fires before __del__ in cyclic garbage
    section("cycle: weakref callback precedes __del__")
    order = []

    class Observed:
        def __init__(self, name):
            self.name = name
            self.me = self

        def __del__(self):
            order.append(("del", self.name, "weakref-visible:%s" % (self.name in registry and registry[self.name]() is not None)))

    registry = {}
    holders = {}

    def make(name):
        o = Observed(name)
        registry[name] = weakref.ref(o, lambda ref, n=name: order.append(("callback", n, ref() is None)))
        return o

    o = make("c8")
    del o
    gc.collect()
    print("order:", order)
    registry.clear()

    # 9. refcount-driven: __del__ versus weakref callback ordering
    section("refcount: __del__ versus weakref callback")
    order = []

    class RefObserved:
        def __del__(self):
            order.append(("del", "weakref-visible:%s" % (wr() is not None)))

    ro = RefObserved()
    wr = weakref.ref(ro, lambda ref: order.append(("callback", ref() is None)))
    del ro
    print("order:", order)

    # 11. exception in refcount __del__ goes to sys.unraisablehook
    section("unraisable: refcount __del__ exception")
    reports = []

    def hook(u):
        obj_name = getattr(u.object, "__qualname__", type(u.object).__name__)
        reports.append(
            (
                type(u.exc_value).__name__,
                str(u.exc_value),
                obj_name,
                u.err_msg,
                u.exc_traceback is not None,
            )
        )

    class Exploding:
        def __init__(self, name):
            self.name = name

        def __del__(self):
            events.append("exploding-del:" + self.name)
            raise RuntimeError("boom " + self.name)

    sys.unraisablehook = hook
    try:
        e = Exploding("u11")
        del e
        flush("events:")
        print("reports:", reports)
        print("execution continues after unraisable:", True)

        # 12. exception in cyclic __del__ does not stop the rest of the collection
        section("unraisable: cyclic __del__ exceptions")
        del reports[:]
        x1 = Exploding("u12a")
        x2 = Exploding("u12b")
        ok = Tracked("u12ok")
        x1.n = x2
        x2.n = ok
        ok.n = x1
        del x1, x2, ok
        gc.collect()
        print("events sorted:", sorted(events))
        del events[:]
        print("reports sorted:", sorted(r[:3] for r in reports))
        print("err_msg values:", sorted(set(map(str, (r[3] for r in reports)))))
    finally:
        sys.unraisablehook = _orig_hook
    print("hook restored:", sys.unraisablehook is _orig_hook)

    # 14. __del__ assigned after instance creation
    section("class: __del__ added after instantiation")

    class Late:
        pass

    late = Late()
    Late.__del__ = lambda self: events.append("late-del")
    del late
    flush("after del:")
    late = Late()
    del Late.__del__
    del late
    flush("after removing __del__:")

    # 20. objects reachable from a resurrected object are not finalized early
    section("cycle: referents of a resurrected object stay usable")
    stash3 = []

    class Owner:
        def __init__(self):
            self.child = Tracked("owned-child")
            self.me = self

        def __del__(self):
            events.append("owner-del")
            stash3.append(self)

    ow = Owner()
    del ow
    gc.collect()
    flush("first collect:")
    print("child still reachable:", stash3[0].child.name)
    stash3[0].me = None
    del stash3[:]
    flush("after dropping owner:")

finally:
    sys.unraisablehook = _orig_hook
    if _orig_enabled:
        gc.enable()
    else:
        gc.disable()

print("== final state ==")
print("hook restored:", sys.unraisablehook is _orig_hook)
print("gc state restored:", gc.isenabled() == _orig_enabled)
print("garbage empty:", gc.garbage == [])
