# Parity test for PEP 442 cyclic finalization (`gc.collect()`, U14d, #3876):
# weakref clearing and callbacks, `__del__` on cyclic garbage, resurrection,
# suspended generators, exceptions and classes in cycles.
# Automatic collection is disabled so only the explicit `gc.collect()` calls
# below run a collection. Every cycle is built inside a helper function so
# dead module-level VM temporaries cannot keep it alive. Prints relations and
# logs only (never raw ids or exact object counts).
import gc
import weakref

gc.disable()


class Node:
    pass


class Payload:
    pass


# 1. Weakref callbacks run before `__del__`, and `__del__` runs exactly once
#    with every weakref to its object already cleared.
log1 = []


class Del1:
    def __del__(self):
        log1.append("del " + str(self.inner() is None) + " " + str(outer1() is None))


def make_del_cycle():
    a = Del1()
    a.me = a
    a.inner = weakref.ref(a)
    return weakref.ref(a, lambda r: log1.append("cb " + str(r() is None)))


outer1 = make_del_cycle()
gc.collect()
print("1_log:", log1)
gc.collect()
print("1_once:", log1.count("del True True") == 1, outer1() is None)


# 2. A reachable weakref to garbage calls back, most recent first.
log2 = []


def make_two_callbacks():
    a = Node()
    a.me = a
    r1 = weakref.ref(a, lambda r: log2.append("cb1"))
    r2 = weakref.ref(a, lambda r: log2.append("cb2"))
    return r1, r2


refs2 = make_two_callbacks()
gc.collect()
print("2_log:", log2, refs2[0]() is None, refs2[1]() is None)


# 3. A weakref that is garbage itself never calls back, even when its
#    referent is garbage too, or alive.
log3 = []
survivor3 = Payload()


def make_garbage_weakref():
    a = Node()
    a.me = a
    a.r = weakref.ref(a, lambda r: log3.append("cb self"))
    a.r_live = weakref.ref(survivor3, lambda r: log3.append("cb live"))
    return weakref.ref(a)


outer3 = make_garbage_weakref()
gc.collect()
print("3_dead:", outer3() is None, "log:", log3)
del survivor3
print("3_after_survivor_dies:", log3)


# 4. Resurrection: `__del__` stores `self`; a second collection keeps it and
#    does not finalize it again; once unreachable again it is freed silently.
log4 = []
saved4 = []


class Phoenix:
    def __del__(self):
        log4.append("del")
        saved4.append(self)


def make_phoenix():
    p = Phoenix()
    p.me = p
    return weakref.ref(p)


ref4 = make_phoenix()
gc.collect()
print("4_resurrected:", ref4() is not None, len(saved4) == 1, log4)
print("4_is_finalized:", gc.is_finalized(saved4[0]))
gc.collect()
print("4_second_collect:", ref4() is not None, log4)
saved4.clear()
gc.collect()
print("4_freed:", ref4() is None, log4)


# 5. A suspended generator in a cycle runs its `finally` block when
#    collected.
log5 = []


def guarded(holder):
    try:
        yield 1
        yield 2
    finally:
        log5.append("finally " + str(holder.tag))


def make_generator_cycle():
    holder = Node()
    holder.tag = "ok"
    g = guarded(holder)
    next(g)
    holder.g = g
    return weakref.ref(holder)


ref5 = make_generator_cycle()
print("5_before:", log5)
gc.collect()
print("5_after:", log5, ref5() is None)


# 6. A class holding an instance of itself dies (`A.inst = A()`).
def make_class_cycle():
    class A:
        pass

    A.inst = A()
    return weakref.ref(A), weakref.ref(A.inst)


ref6_class, ref6_inst = make_class_cycle()
gc.collect()
print("6_class_dead:", ref6_class() is None, ref6_inst() is None)


# 6b. A class built by three-argument `type()` with a `__del__` instance.
log6 = []


def make_type_cycle():
    B = type("B", (), {"__del__": lambda self: log6.append("del B")})
    B.inst = B()
    return weakref.ref(B)


ref6b = make_type_cycle()
gc.collect()
print("6b_class_dead:", ref6b() is None, log6)


# 7. Every `__del__` of a two-object cycle runs before either object is
#    cleared, so each still sees its peer's attributes.
log7 = []


class Peer:
    def __init__(self, name):
        self.name = name

    def __del__(self):
        log7.append(self.name + "->" + self.peer.name)


def make_peer_cycle():
    a = Peer("a")
    b = Peer("b")
    a.peer = b
    b.peer = a


make_peer_cycle()
gc.collect()
print("7_log:", sorted(log7))


# 8. An exception kept in a frame local (exception -> traceback -> frame ->
#    locals -> exception) with a `__del__` is finalized and freed.
log8 = []


class TrackedError(Exception):
    def __del__(self):
        log8.append("del " + str(self.args))


def make_exception_cycle():
    try:
        raise TrackedError("boom")
    except TrackedError as exc:
        saved = exc
    saved.payload = Payload()
    return weakref.ref(saved.payload)


ref8 = make_exception_cycle()
gc.collect()
print("8_exception:", ref8() is None, log8)


# 8b. A built-in exception in the same kind of cycle.
def make_builtin_exception_cycle():
    try:
        {}["missing"]
    except KeyError as exc:
        saved = exc
    saved.payload = Payload()
    return weakref.ref(saved.payload)


ref8b = make_builtin_exception_cycle()
gc.collect()
print("8b_builtin_exception:", ref8b() is None)


# 9. A callback that resurrects the garbage cannot: the weakref is cleared
#    before it is called, and the object is still freed.
log9 = []


def make_callback_probe():
    a = Node()
    a.me = a
    a.payload = Payload()
    payload_ref = weakref.ref(a.payload)
    return weakref.ref(a, lambda r: log9.append(r() is None)), payload_ref


ref9, payload9 = make_callback_probe()
gc.collect()
print("9_callback_saw_cleared_ref:", log9, payload9() is None)

gc.enable()
print("done")
