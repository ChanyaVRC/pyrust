# Parity test for explicit cyclic garbage collection (`gc.collect()`, U14c, #3875).
# All cycles are built inside helper functions so dead module-level VM
# temporaries cannot keep them alive. Prints identity/boolean relations only
# (never raw ids or exact object counts).
import gc
import sys
import weakref


class Node:
    pass


class Payload:
    pass


# 1. Audit acceptance repro: self-referencing instance with weakref.
def make_self_cycle():
    a = Node()
    a.me = a
    r = weakref.ref(a)
    del a
    return r


r1 = make_self_cycle()
gc.collect()
print("1_self_cycle_dead:", r1() is None)


# 2. List self-cycle holding a Payload instance with weakref.
def make_list_cycle():
    p = Payload()
    r = weakref.ref(p)
    l = [p]
    l.append(l)
    del p, l
    return r


r2 = make_list_cycle()
gc.collect()
print("2_list_cycle_dead:", r2() is None)


# 3. sys.getrefcount(payload) drops after collecting a cycle referencing payload.
def make_cycle_holding(target):
    a = Node()
    b = Node()
    a.b = b
    b.a = a
    a.target = target
    d = {"node": a}
    b.d = d


shared_payload = Payload()
gc.collect()
rc_base = sys.getrefcount(shared_payload)
make_cycle_holding(shared_payload)
rc_with_cycle = sys.getrefcount(shared_payload)
gc.collect()
rc_after_collect = sys.getrefcount(shared_payload)
print(
    "3_refcount_drops:",
    rc_with_cycle > rc_base,
    rc_after_collect < rc_with_cycle,
    rc_after_collect == rc_base,
)


# 4. Closure cycle: lambda referencing itself via closure cell + attribute payload.
def make_closure_cycle():
    x = lambda: x
    x.p = Payload()
    return weakref.ref(x.p)


r4 = make_closure_cycle()
gc.collect()
print("4_closure_cycle_dead:", r4() is None)


# 5. Exception-traceback-frame cycle: caught exception saved in local variable.
def make_exc_tb_cycle():
    try:
        1 / 0
    except Exception as e:
        saved = e
        saved.p = Payload()
        return weakref.ref(saved.p)


r5 = make_exc_tb_cycle()
gc.collect()
print("5_exc_tb_cycle_dead:", r5() is None)


# 6. gc.collect() > 0, gc.get_stats() collected increments, and callbacks see collected > 0.
def make_multiple_cycles():
    for _ in range(5):
        a = Node()
        a.me = a
        l = []
        l.append(l)


gc.collect()
stats_before = [dict(s) for s in gc.get_stats()]
cb_events = []


def on_gc(phase, info):
    cb_events.append((phase, info["generation"], info["collected"] > 0, info["uncollectable"] == 0))


gc.callbacks.append(on_gc)
try:
    make_multiple_cycles()
    n_collected = gc.collect()
finally:
    gc.callbacks.clear()
stats_after = gc.get_stats()
print("6_collect_positive:", n_collected > 0)
print(
    "6_stats_collected_grew:",
    stats_after[2]["collected"] > stats_before[2]["collected"],
    stats_after[2]["collections"] == stats_before[2]["collections"] + 1,
)
print("6_callbacks_observed:", cb_events)


# 7. DEBUG_SAVEALL places collected objects in gc.garbage instead of clearing them.
def make_saveall_cycle(tag):
    x = Node()
    x.tag = tag
    x.me = x


saveall_marker = object()
gc.collect()
gc.garbage.clear()
rc_marker_base = sys.getrefcount(saveall_marker)
gc.set_debug(gc.DEBUG_SAVEALL)
try:
    make_saveall_cycle(saveall_marker)
    n_saved = gc.collect()
    found = [
        o for o in gc.garbage if isinstance(o, Node) and getattr(o, "tag", None) is saveall_marker
    ]
    in_garbage = len(found) == 1 and any(o is found[0] for o in gc.garbage)
    link_intact = len(found) == 1 and found[0].me is found[0]
    del found
finally:
    gc.set_debug(0)
    gc.garbage.clear()

gc.collect()
print("7_saveall_in_garbage:", n_saved > 0, in_garbage, link_intact)
print("7_freed_after_clear:", sys.getrefcount(saveall_marker) == rc_marker_base)


# 8. Reachable self-cycle stays alive and intact after gc.collect().
def make_live_cycle():
    a = Node()
    a.label = "alive"
    a.me = a
    return a


live = make_live_cycle()
gc.collect()
print("8_live_cycle_intact:", live.me is live, live.label == "alive")


# 9. Nested gc.collect() inside a gc callback returns 0.
nested_results = []


def nested_cb(phase, info):
    nested_results.append((phase, gc.collect()))


gc.callbacks.append(nested_cb)
try:
    gc.collect()
finally:
    gc.callbacks.clear()
print("9_nested_collect:", nested_results)

# Restore clean state.
gc.set_debug(0)
gc.garbage.clear()
gc.callbacks.clear()
