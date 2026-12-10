# Differential parity test for ChanyaVRC/pyrust#4057 (N16):
# CPython 3.12.3 gc.get_referents / gc.get_referrers object graph between
# instances and __dict__, __slots__, hybrid __slots__, builtin subclasses,
# containers, functions, modules, classes, and cyclic GC invariance.
import gc
import types
import weakref


def has_id(seq, target):
    return any(o is target for o in seq)


def has_eq(seq, target):
    return any(o == target for o in seq)


# 1. Issue #4057 exact reproduction snippet
class H:
    pass


h_repro = H()
marker_repro = object()
h_repro.x = marker_repro
assert has_id(gc.get_referents(h_repro.__dict__), marker_repro)
assert not has_id(gc.get_referents(h_repro), marker_repro)
assert has_id(gc.get_referents(h_repro), h_repro.__dict__)
print("repro_4057: ok")

# 2. Plain instance: inline values before __dict__ exposure vs materialized __dict__
h_tracked = H()
m_tracked = ["tracked_4057"]
h_tracked.x = m_tracked
print(
    "tracked_before_dict:",
    has_id(gc.get_referents(h_tracked), m_tracked),
    has_id(gc.get_referents(h_tracked), H),
    has_id(gc.get_referrers(m_tracked), h_tracked),
)
d_tracked = h_tracked.__dict__
print(
    "tracked_after_dict:",
    gc.is_tracked(d_tracked),
    has_id(gc.get_referents(h_tracked), d_tracked),
    has_id(gc.get_referents(h_tracked), H),
    has_id(gc.get_referents(h_tracked), m_tracked),
    has_id(gc.get_referents(d_tracked), m_tracked),
    has_eq(gc.get_referents(d_tracked), "x"),
    has_id(gc.get_referrers(d_tracked), h_tracked),
    has_id(gc.get_referrers(m_tracked), d_tracked),
    has_id(gc.get_referrers(m_tracked), h_tracked),
    has_id(gc.get_objects(), d_tracked),
)

# 3. Exposure via vars() also transitions the instance -> __dict__ -> values graph
h_vars = H()
m_vars = ["vars_4057"]
h_vars.v = m_vars
d_vars = vars(h_vars)
print(
    "vars_graph:",
    d_vars is h_vars.__dict__,
    has_id(gc.get_referents(h_vars), d_vars),
    has_id(gc.get_referents(h_vars), m_vars),
    has_id(gc.get_referents(d_vars), m_vars),
    has_id(gc.get_referrers(d_vars), h_vars),
    has_id(gc.get_referrers(m_vars), d_vars),
    has_id(gc.get_referrers(m_vars), h_vars),
)

# 4. Untracked instance __dict__ (atomic values / object()) and lazy tracking transition
h_atom = H()
m_atom = object()
h_atom.x = m_atom
d_atom = h_atom.__dict__
print(
    "atom_dict_before:",
    gc.is_tracked(d_atom),
    has_id(gc.get_objects(), d_atom),
    has_id(gc.get_referents(h_atom), d_atom),
    has_id(gc.get_referents(h_atom), m_atom),
    has_id(gc.get_referents(d_atom), m_atom),
    has_id(gc.get_referrers(d_atom), h_atom),
    has_id(gc.get_referrers(m_atom), d_atom),
    has_id(gc.get_referrers(m_atom), h_atom),
)
h_atom.y = ["promote"]
print(
    "atom_dict_promoted:",
    gc.is_tracked(d_atom),
    has_id(gc.get_objects(), d_atom),
    has_id(gc.get_referrers(m_atom), d_atom),
    has_id(gc.get_referrers(m_atom), h_atom),
)
del h_atom.y
print("atom_dict_after_del:", gc.is_tracked(d_atom))

# Add+del tracked value BEFORE __dict__ access leaves __dict__ untracked
h_transient = H()
h_transient.tmp = ["gone"]
del h_transient.tmp
d_transient = h_transient.__dict__
print("transient_untracked:", gc.is_tracked(d_transient), gc.get_referents(d_transient))

# 5. Empty instance before and after accessing __dict__
h_empty = H()
refs_empty_before = gc.get_referents(h_empty)
print(
    "empty_before:",
    len(refs_empty_before),
    has_id(refs_empty_before, H),
)
d_empty = h_empty.__dict__
refs_empty_after = gc.get_referents(h_empty)
print(
    "empty_after:",
    len(refs_empty_after),
    has_id(refs_empty_after, d_empty),
    has_id(refs_empty_after, H),
    gc.is_tracked(d_empty),
    gc.get_referents(d_empty),
    has_id(gc.get_referrers(d_empty), h_empty),
)

# 6. Replaced __dict__ (without reading old __dict__ first, and after reading old __dict__)
h_rep1 = H()
m_old1 = ["old1"]
m_new1 = ["new1"]
h_rep1.x = m_old1
custom1 = {"y": m_new1}
h_rep1.__dict__ = custom1
print(
    "replaced_unread:",
    has_id(gc.get_referents(h_rep1), custom1),
    has_id(gc.get_referents(h_rep1), H),
    has_id(gc.get_referents(h_rep1), m_old1),
    has_id(gc.get_referents(h_rep1), m_new1),
    has_id(gc.get_referents(custom1), m_new1),
    has_eq(gc.get_referents(custom1), "y"),
    has_id(gc.get_referrers(custom1), h_rep1),
    has_id(gc.get_referrers(m_new1), custom1),
    has_id(gc.get_referrers(m_new1), h_rep1),
)

h_rep2 = H()
m_old2 = ["old2"]
m_new2 = ["new2"]
h_rep2.x = m_old2
old_d2 = h_rep2.__dict__
custom2 = {"y": m_new2}
h_rep2.__dict__ = custom2
print(
    "replaced_read:",
    has_id(gc.get_referents(h_rep2), custom2),
    has_id(gc.get_referents(h_rep2), old_d2),
    has_id(gc.get_referents(h_rep2), m_old2),
    has_id(gc.get_referents(old_d2), m_old2),
    has_id(gc.get_referrers(old_d2), h_rep2),
    has_id(gc.get_referrers(custom2), h_rep2),
    has_id(gc.get_referrers(m_old2), old_d2),
    has_id(gc.get_referrers(m_old2), h_rep2),
    has_id(gc.get_referrers(m_new2), custom2),
    has_id(gc.get_referrers(m_new2), h_rep2),
)

# 7. __slots__-only instance (no __dict__) and empty __slots__
class Slotted:
    __slots__ = ("a",)


class EmptySlots:
    __slots__ = ()


s = Slotted()
m_slot = ["slot_only"]
s.a = m_slot
print(
    "slots_only:",
    has_id(gc.get_referents(s), m_slot),
    has_id(gc.get_referents(s), Slotted),
    has_id(gc.get_referrers(m_slot), s),
)
es = EmptySlots()
print("empty_slots:", len(gc.get_referents(es)), has_id(gc.get_referents(es), EmptySlots))

# 8. Hybrid __slots__ = ('a', '__dict__')
class Hybrid:
    __slots__ = ("a", "__dict__")


hyb = Hybrid()
m_a = ["hyb_slot_a"]
m_b = ["hyb_dict_b"]
hyb.a = m_a
hyb.b = m_b
print(
    "hybrid_before:",
    has_id(gc.get_referents(hyb), m_a),
    has_id(gc.get_referents(hyb), m_b),
    has_id(gc.get_referents(hyb), Hybrid),
)
hd = hyb.__dict__
print(
    "hybrid_after:",
    gc.is_tracked(hd),
    has_id(gc.get_referents(hyb), m_a),
    has_id(gc.get_referents(hyb), m_b),
    has_id(gc.get_referents(hyb), hd),
    has_id(gc.get_referents(hyb), Hybrid),
    has_id(gc.get_referents(hd), m_b),
    has_id(gc.get_referents(hd), m_a),
    has_id(gc.get_referrers(m_a), hyb),
    has_id(gc.get_referrers(m_a), hd),
    has_id(gc.get_referrers(m_b), hd),
    has_id(gc.get_referrers(m_b), hyb),
    has_id(gc.get_referrers(hd), hyb),
)

# 9. Bare object()
o_bare = object()
print("bare_object:", gc.is_tracked(o_bare), gc.get_referents(o_bare))
print("dict_with_object_tracked:", gc.is_tracked({"k": o_bare}))

# 10. Builtin subclasses (list & Exception)
class MyList(list):
    pass


ml = MyList([["list_elem"]])
m_extra = ["list_extra"]
ml.extra = m_extra
print(
    "subclass_list_before:",
    has_id(gc.get_referents(ml), ml[0]),
    has_id(gc.get_referents(ml), m_extra),
    has_id(gc.get_referents(ml), MyList),
)
ml_d = ml.__dict__
print(
    "subclass_list_after:",
    has_id(gc.get_referents(ml), ml_d),
    has_id(gc.get_referents(ml), ml[0]),
    has_id(gc.get_referents(ml), m_extra),
    has_id(gc.get_referents(ml_d), m_extra),
    has_id(gc.get_referrers(ml_d), ml),
    has_id(gc.get_referrers(m_extra), ml_d),
    has_id(gc.get_referrers(m_extra), ml),
)


class MyExc(Exception):
    pass


exc = MyExc("boom")
m_exc = ["exc_extra"]
exc.extra = m_exc
exc_d = exc.__dict__
print(
    "subclass_exc:",
    has_id(gc.get_referents(exc), exc_d),
    has_id(gc.get_referents(exc), exc.args),
    has_id(gc.get_referents(exc), MyExc),
    has_id(gc.get_referents(exc), m_exc),
    has_id(gc.get_referents(exc_d), m_exc),
    has_id(gc.get_referrers(exc_d), exc),
    has_id(gc.get_referrers(m_exc), exc_d),
    has_id(gc.get_referrers(m_exc), exc),
)

# 11. Builtin containers, functions/closures, modules, and classes
m_box = ["box_4057"]
m_set_obj = object()
lst = [m_box]
tup = (m_box,)
dct = {"k": m_box}
key_obj = H()
dct_general = {"k": m_box, 42: "int_val", key_obj: "obj_val"}
st_key = (m_box[0], 1)
st = {m_set_obj, st_key}
fs = frozenset([m_set_obj, st_key])
print(
    "containers:",
    has_id(gc.get_referents(lst), m_box),
    has_id(gc.get_referents(tup), m_box),
    has_id(gc.get_referents(dct), m_box),
    has_eq(gc.get_referents(dct), "k"),
    has_id(gc.get_referents(dct_general), m_box),
    has_eq(gc.get_referents(dct_general), "k"),
    has_eq(gc.get_referents(dct_general), 42),
    has_id(gc.get_referents(dct_general), key_obj),
    has_id(gc.get_referents(st), m_set_obj),
    has_eq(gc.get_referents(st), st_key),
    has_id(gc.get_referents(fs), m_set_obj),
    has_eq(gc.get_referents(fs), st_key),
    has_id(gc.get_referrers(m_box), lst),
    has_id(gc.get_referrers(m_box), dct),
    has_id(gc.get_referrers(key_obj), dct_general),
)


def make_fn(captured):
    def f():
        return captured

    return f


m_cap = ["cap_4057"]
m_fn_attr = ["fn_attr_4057"]
fn = make_fn(m_cap)
fn.attr = m_fn_attr
print(
    "function:",
    has_id(gc.get_referents(fn), fn.__dict__),
    has_id(gc.get_referents(fn), m_fn_attr),
    has_id(gc.get_referents(fn.__dict__), m_fn_attr),
    has_id(gc.get_referrers(fn.__dict__), fn),
    has_id(gc.get_referrers(m_fn_attr), fn.__dict__),
    has_id(gc.get_referrers(m_fn_attr), fn),
    has_id(gc.get_referents(fn.__closure__[0]), m_cap),
)

mod = types.ModuleType("gc_mod_4057")
m_mod = ["mod_val_4057"]
mod.item = m_mod
print(
    "module:",
    has_id(gc.get_referents(mod), mod.__dict__),
    has_id(gc.get_referents(mod), m_mod),
    has_id(gc.get_referents(mod.__dict__), m_mod),
    has_id(gc.get_referrers(mod.__dict__), mod),
    has_id(gc.get_referrers(m_mod), mod.__dict__),
    has_id(gc.get_referrers(m_mod), mod),
)

# 12. Cyclic GC collection invariance:
#     mutual instance cycles, exposed-dict self-cycles, weakref callbacks, and __del__
gc.collect()
events = []


class CycleNode:
    def __init__(self, name):
        self.name = name

    def __del__(self):
        events.append(("del", self.name))


def make_cycles():
    a = CycleNode("a")
    b = CycleNode("b")
    _ = a.__dict__
    _ = b.__dict__
    a.peer = b
    b.peer = a

    c = CycleNode("c")
    d = c.__dict__
    c.my_dict = d
    d["owner"] = c

    wrs = [
        weakref.ref(a, lambda _r: events.append(("wr", "a"))),
        weakref.ref(b, lambda _r: events.append(("wr", "b"))),
        weakref.ref(c, lambda _r: events.append(("wr", "c"))),
    ]
    return wrs


wrs = make_cycles()
print("cycles_before:", [r() is not None for r in wrs])
gc.collect()
print("cycles_after:", [r() is not None for r in wrs])
print("cycle_events:", sorted(events))
