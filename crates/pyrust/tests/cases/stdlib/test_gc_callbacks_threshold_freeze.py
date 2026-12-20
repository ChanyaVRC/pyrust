# Parity fixture (T17, #4259): gc.callbacks start/stop sequence and `info`
# keys on explicit collections, gc.freeze/unfreeze/get_freeze_count
# invariants, gc.set_threshold/get_threshold round-trips and gc.garbage with
# DEBUG_SAVEALL.
#
# Every collection is explicit.  Automatic collection is disabled for the whole
# run (and restored in `finally`) so callback traffic is deterministic, and
# absolute object counts are never printed -- only booleans, deltas and event
# order.
import gc
import weakref

_orig_enabled = gc.isenabled()
_orig_threshold = gc.get_threshold()
_orig_debug = gc.get_debug()
_orig_callbacks = list(gc.callbacks)
gc.disable()


class Node:
    def __init__(self, name):
        self.name = name
        self.peer = None


def make_cycle(name):
    a = Node(name + "-a")
    b = Node(name + "-b")
    a.peer = b
    b.peer = a
    return weakref.ref(a), weakref.ref(b)


def section(title):
    print("== " + title + " ==")


try:
    # 1. start/stop sequence for each explicit generation
    section("callbacks: start/stop sequence per generation")
    events = []

    def recorder(phase, info):
        events.append((phase, info["generation"]))

    gc.callbacks.append(recorder)
    try:
        for gen in (0, 1, 2):
            del events[:]
            r = gc.collect(gen)
            print("gen", gen, "events", events, "ret_int", isinstance(r, int))
        del events[:]
        gc.collect()
        print("default collect events", events)
    finally:
        gc.callbacks.remove(recorder)
    print("recorder removed:", recorder not in gc.callbacks)

    # 2. info dict shape and value types
    section("callbacks: info dict keys and types")
    infos = []

    def info_recorder(phase, info):
        infos.append((phase, dict(info)))

    gc.callbacks.append(info_recorder)
    try:
        gc.collect(2)
    finally:
        gc.callbacks.remove(info_recorder)
    for phase, info in infos:
        print(
            phase,
            sorted(info),
            [type(info[k]).__name__ for k in sorted(info)],
        )
    start_info = infos[0][1]
    stop_info = infos[1][1]
    print("start generation:", start_info["generation"])
    print("start collected/uncollectable:", start_info["collected"], start_info["uncollectable"])
    print("stop generation:", stop_info["generation"])
    print("stop uncollectable:", stop_info["uncollectable"])

    # 4. multiple callbacks run in list order, for both phases
    section("callbacks: multiple callbacks and ordering")
    order = []

    def first(phase, info):
        order.append(("first", phase))

    def second(phase, info):
        order.append(("second", phase))

    gc.callbacks.append(first)
    gc.callbacks.append(second)
    try:
        gc.collect(0)
        print("order:", order)
        del order[:]
        gc.callbacks.reverse()
        gc.collect(0)
        print("reversed order:", order)
    finally:
        gc.callbacks[:] = [cb for cb in gc.callbacks if cb not in (first, second)]
    print("callbacks restored:", gc.callbacks == _orig_callbacks)

    # 5. a callback removing itself / a callback that raises
    section("callbacks: self-removal and failing callback")
    calls = []

    def one_shot(phase, info):
        calls.append(phase)
        if one_shot in gc.callbacks:
            gc.callbacks.remove(one_shot)

    gc.callbacks.append(one_shot)
    try:
        gc.collect()
        print("one_shot calls:", calls, "still registered:", one_shot in gc.callbacks)
        gc.collect()
        print("one_shot calls after second collect:", calls)
    finally:
        if one_shot in gc.callbacks:
            gc.callbacks.remove(one_shot)

    import sys

    hook_calls = []
    old_hook = sys.unraisablehook

    def hook(unraisable):
        hook_calls.append(
            (type(unraisable.exc_value).__name__, str(unraisable.exc_value))
        )

    def bad_callback(phase, info):
        raise RuntimeError("callback boom " + phase)

    good = []

    def good_callback(phase, info):
        good.append(phase)

    sys.unraisablehook = hook
    gc.callbacks.append(bad_callback)
    gc.callbacks.append(good_callback)
    try:
        r = gc.collect()
        print("collect after failing callback returns int:", isinstance(r, int))
    finally:
        sys.unraisablehook = old_hook
        gc.callbacks[:] = [cb for cb in gc.callbacks if cb not in (bad_callback, good_callback)]
    print("unraisable reports:", hook_calls)
    print("later callback still ran:", good)

    # 6. callback sees collection progress through a weakref
    section("callbacks: victims visible at start, gone at stop")
    ra, rb = make_cycle("c6")
    snapshots = []

    def observer(phase, info):
        snapshots.append((phase, ra() is not None, rb() is not None))

    gc.callbacks.append(observer)
    try:
        gc.collect()
    finally:
        gc.callbacks.remove(observer)
    print("snapshots:", snapshots)

    # 7. freeze / unfreeze / get_freeze_count invariants
    section("freeze: count invariants")
    print("count is int:", isinstance(gc.get_freeze_count(), int))
    gc.collect()
    base = gc.get_freeze_count()
    marker = [Node("frozen-%d" % i) for i in range(5)]
    gc.freeze()
    try:
        frozen = gc.get_freeze_count()
        print("frozen >= base:", frozen >= base)
        print("frozen >= base + 5:", frozen >= base + 5)
    finally:
        gc.unfreeze()
    print("unfrozen count:", gc.get_freeze_count())
    gc.unfreeze()
    print("second unfreeze keeps zero:", gc.get_freeze_count())

    # 8. frozen cycles survive collections until unfrozen
    section("freeze: frozen cycle is not collected")
    ra, rb = make_cycle("c8")
    gc.freeze()
    try:
        print("count > 0 after freeze:", gc.get_freeze_count() > 0)
        # The cycle is only reachable from itself once the locals are gone, but
        # it lives in the permanent generation and must not be collected.
        for _ in range(3):
            gc.collect()
        print("cycle alive after collect while frozen:", ra() is not None, rb() is not None)
    finally:
        gc.unfreeze()
    gc.collect()
    print("cycle dead after unfreeze+collect:", ra() is None, rb() is None)

    # 11. threshold round trip
    section("threshold: round trip")
    print("shape:", type(_orig_threshold).__name__, len(_orig_threshold))
    gc.set_threshold(1000, 11, 12)
    print("full set:", gc.get_threshold())
    gc.set_threshold(2000)
    print("first only:", gc.get_threshold())
    gc.set_threshold(3000, 21)
    print("first two:", gc.get_threshold())
    gc.set_threshold(*_orig_threshold)
    print("restored:", gc.get_threshold() == _orig_threshold)

    # 14. DEBUG_SAVEALL puts unreachable objects in gc.garbage
    section("garbage: DEBUG_SAVEALL")
    del gc.garbage[:]
    gc.set_debug(gc.DEBUG_SAVEALL)
    try:
        print("debug flag:", gc.get_debug() == gc.DEBUG_SAVEALL)
        ra, rb = make_cycle("c14")
        gc.collect()
        print("cycle weakrefs dead:", ra() is None, rb() is None)
        names = sorted(o.name for o in gc.garbage if isinstance(o, Node))
        print("garbage Node names:", names)
        print("garbage is list:", isinstance(gc.garbage, list))
    finally:
        gc.set_debug(_orig_debug)
        del gc.garbage[:]
    print("debug restored:", gc.get_debug() == _orig_debug)
    print("garbage cleared:", gc.garbage)

    # 15. garbage keeps cycles alive until cleared
    section("garbage: saved objects stay alive until cleared")
    gc.set_debug(gc.DEBUG_SAVEALL)
    try:
        a = Node("keep-a")
        b = Node("keep-b")
        a.peer = b
        b.peer = a
        wa = weakref.ref(a)
        del a, b
        gc.collect()
    finally:
        gc.set_debug(_orig_debug)
    print("alive via gc.garbage:", wa() is not None)
    saved = [o for o in gc.garbage if isinstance(o, Node)]
    print("saved names:", sorted(o.name for o in saved))
    del saved
    del gc.garbage[:]
    gc.collect()
    print("dead after clearing garbage:", wa() is None)

finally:
    gc.set_threshold(*_orig_threshold)
    gc.set_debug(_orig_debug)
    del gc.garbage[:]
    gc.callbacks[:] = _orig_callbacks
    gc.unfreeze()
    if _orig_enabled:
        gc.enable()
    else:
        gc.disable()

print("== final state ==")
print("enabled restored:", gc.isenabled() == _orig_enabled)
print("threshold restored:", gc.get_threshold() == _orig_threshold)
print("debug restored:", gc.get_debug() == _orig_debug)
print("callbacks restored:", gc.callbacks == _orig_callbacks)
print("garbage empty:", gc.garbage == [])
