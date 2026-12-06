# Parity test for automatic generational collection (U14e, #3877): cyclic
# garbage is reclaimed without an explicit `gc.collect()` once the young
# generation passes `gc.get_threshold()[0]`, unless `gc.disable()` or
# `gc.set_threshold(0)` turned automatic collection off. `gc.callbacks` see the
# automatic runs, failing callbacks go to `sys.unraisablehook`, and the
# interrupted code's exception state survives the collection.
# Every cycle is built inside a helper function so dead module-level VM
# temporaries cannot keep it alive. Prints relations only (never raw ids,
# exact counts, or which collection freed what).
import gc
import sys
import weakref


class Node:
    pass


def make_cycles(n, hits, fail=(False,)):
    """Create `n` self-cycles, each watched by a weakref whose callback counts
    into `hits[0]` (and raises while `fail[0]`). Returns the weakrefs, which
    outlive their referents so their callbacks run."""
    refs = []

    def cb(_ref):
        hits[0] += 1
        if fail[0]:
            raise ValueError("weakref callback failed")

    for _ in range(n):
        o = Node()
        o.me = o
        refs.append(weakref.ref(o, cb))
    return refs, cb


DEFAULT_THRESHOLD = gc.get_threshold()
print("0_defaults:", gc.isenabled(), DEFAULT_THRESHOLD)

# 1. Enabled: cycles are reclaimed (their weakref callbacks run) without any
#    explicit collection, and the generation-0 statistics record it.
gc.collect()
hits1 = [0]
collections_before = gc.get_stats()[0]["collections"]
refs1, _ = make_cycles(5000, hits1)
print("1_auto_reclaimed:", hits1[0] > 0)
print("1_gen0_collections_grew:", gc.get_stats()[0]["collections"] > collections_before)
print("1_young_count_reset:", gc.get_count()[0] < 5000)

# 2. Disabled: the same loop reclaims nothing until `gc.collect()`.
gc.disable()
gc.collect()
hits2 = [0]
refs2, _ = make_cycles(5000, hits2)
print("2_disabled_untouched:", hits2[0] == 0, gc.isenabled())
gc.collect()
print("2_explicit_collect_reclaims:", hits2[0] > 0)
gc.enable()

# 3. `gc.callbacks` observe the automatic runs: balanced "start" / "stop"
#    phases of generation 0, 1 or 2 with the CPython `info` keys. A nested
#    `gc.collect()` from a callback returns 0 without collecting.
events = []
nested = []


def observe(phase, info):
    events.append((phase, info["generation"], sorted(info)))
    if phase == "stop" and len(nested) < 3:
        nested.append(gc.collect())


gc.collect()
gc.callbacks.append(observe)
hits3 = [0]
refs3, _ = make_cycles(5000, hits3)
gc.callbacks.remove(observe)
starts = [e for e in events if e[0] == "start"]
stops = [e for e in events if e[0] == "stop"]
print("3_events_seen:", len(starts) > 0, len(starts) == len(stops))
print("3_generations_valid:", all(g in (0, 1, 2) for _, g, _ in events))
print("3_info_keys:", events[0][2] if events else None)
print("3_alternating:", all(events[i][0] == ("start" if i % 2 == 0 else "stop") for i in range(len(events))))
print("3_nested_collect_is_noop:", nested == [0] * len(nested), len(nested) > 0)
print("3_reclaimed:", hits3[0] > 0)

# 4. `gc.set_threshold(0)` turns automatic collection off; restoring the
#    threshold turns it back on.
gc.set_threshold(0)
gc.collect()
print("4_threshold:", gc.get_threshold()[0], gc.isenabled())
hits4 = [0]
refs4, _ = make_cycles(5000, hits4)
print("4_threshold0_untouched:", hits4[0] == 0)
gc.set_threshold(*DEFAULT_THRESHOLD)
refs4b, _ = make_cycles(2000, [0])
print("4_restored_reclaims:", hits4[0] > 0)

# 5. Sustained cyclic allocation keeps the live set bounded.


def churn(n):
    for _ in range(n):
        a = Node()
        a.me = a


churn(100000)
live_nodes = sum(1 for o in gc.get_objects() if type(o) is Node)
print("5_bounded:", live_nodes < 5000)

# 6. Exceptions from weakref callbacks and `gc.callbacks` during automatic
#    runs go to `sys.unraisablehook` (object = the callback, no err_msg), and
#    the exception being handled by the interrupted code is untouched.
unraisable = []


def record_unraisable(args):
    unraisable.append((args.exc_type.__name__, args.object, args.err_msg))


def failing_gc_callback(phase, info):
    if phase == "start":
        raise RuntimeError("gc callback failed")


gc.collect()
sys.unraisablehook = record_unraisable
gc.callbacks.append(failing_gc_callback)
hits6 = [0]
fail6 = [True]


def allocate_while_handling():
    try:
        raise KeyError("outer")
    except KeyError:
        refs, cb = make_cycles(5000, hits6, fail6)
        return type(sys.exc_info()[1]).__name__, refs, cb


handled, refs6, failing_weakref_cb = allocate_while_handling()
gc.callbacks.remove(failing_gc_callback)
# Cycles not collected yet call back later, silently.
fail6[0] = False
sys.unraisablehook = sys.__unraisablehook__
weakref_reports = [u for u in unraisable if u[0] == "ValueError"]
gc_reports = [u for u in unraisable if u[0] == "RuntimeError"]
weakref_calls = hits6[0]
print("6_exception_state_kept:", handled)
print("6_weakref_cb_reported:", weakref_calls > 0, len(weakref_reports) == weakref_calls)
print("6_weakref_cb_object:", all(u[1] is failing_weakref_cb and u[2] is None for u in weakref_reports))
print("6_gc_cb_reported:", len(gc_reports) > 0)
print("6_gc_cb_object:", all(u[1] is failing_gc_callback and u[2] is None for u in gc_reports))
print("6_only_expected:", len(weakref_reports) + len(gc_reports) == len(unraisable))

# Restore the defaults.
gc.callbacks.clear()
gc.enable()
gc.set_threshold(*DEFAULT_THRESHOLD)
print("7_restored:", gc.isenabled(), gc.get_threshold() == DEFAULT_THRESHOLD, gc.callbacks)
