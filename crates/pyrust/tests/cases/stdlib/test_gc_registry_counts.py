# Parity test for the generational GC tracking registry (U14b, #3874):
# gc.get_count(), gc.get_objects(generation), gc.freeze() / gc.unfreeze() /
# gc.get_freeze_count(). Exact counts and ids differ between implementations,
# so only relations and identity membership are printed.
import gc


class Node:
    def __init__(self, value):
        self.value = value


def contains(objects, target):
    return any(o is target for o in objects)


def in_generation(target, generation):
    return contains(gc.get_objects(generation), target)


was_enabled = gc.isenabled()
gc.disable()
gc.collect()


# 1. Allocating tracked containers raises the young count; freeing lowers it.
def allocation_counts():
    before = gc.get_count()[0]
    xs = [[] for _ in range(100)]
    grown = gc.get_count()[0]
    del xs
    shrunk = gc.get_count()[0]
    return grown - before >= 100, shrunk < grown


grew, shrank = allocation_counts()
print("count_grows:", grew)
print("count_shrinks:", shrank)


def mixed_allocations():
    before = gc.get_count()[0]
    keep = [{"k": i} for i in range(20)] + [{i} for i in range(20)] + [Node(i) for i in range(20)]
    return gc.get_count()[0] - before >= 60, len(keep)


mixed_ok, _ = mixed_allocations()
print("count_mixed:", mixed_ok)

counts = gc.get_count()
print("count_shape:", isinstance(counts, tuple), len(counts), all(type(c) is int for c in counts))

# 2. collect(n) resets the young count and bumps the next generation's count.
gc.collect()
print("after_full_collect:", gc.get_count()[1:] == (0, 0))
gc.collect(0)
print("after_collect0:", gc.get_count()[0] == 0, gc.get_count()[1] == 1, gc.get_count()[2] == 0)
gc.collect(1)
print("after_collect1:", gc.get_count()[0] == 0, gc.get_count()[1] == 0, gc.get_count()[2] == 1)
gc.collect()

# 3. A new object starts young and moves to older generations on collection.
young = [1, 2, 3]
young_dict = {"a": [young]}
young_node = Node(young)
print("young_in_gen0:", in_generation(young, 0), in_generation(young_dict, 0), in_generation(young_node, 0))
print("young_not_gen1:", in_generation(young, 1))
gc.collect(0)
print("after_collect0_gen0:", in_generation(young, 0))
print("after_collect0_gen1:", in_generation(young, 1), in_generation(young_dict, 1), in_generation(young_node, 1))
gc.collect(1)
print("after_collect1_gen2:", in_generation(young, 2), in_generation(young_dict, 2), in_generation(young_node, 2))
print("after_collect1_gen1:", in_generation(young, 1))

# 4. get_objects() (all generations) lists live tracked objects.
objs2 = [Node(0), {"x": 1}]
print("in_all_objects:", contains(gc.get_objects(), objs2), contains(gc.get_objects(), objs2[0]))
print("in_all_objects_none:", contains(gc.get_objects(None), objs2))
print("generation_lists:", all(isinstance(gc.get_objects(g), list) for g in (0, 1, 2)))
print("result_not_listed:", not any(o is objs2 for o in gc.get_objects(1)))


def make_function():
    def inner():
        return 1

    return inner


fn = make_function()
print("function_tracked:", in_generation(fn, 0) or in_generation(fn, 1) or in_generation(fn, 2))


def gen():
    yield 1


g = gen()
print("generator_tracked:", contains(gc.get_objects(), g))

# 5. freeze() moves everything to the permanent generation and hides it.
gc.collect()
gc.collect(0)
gc.freeze()
counts_after_freeze = gc.get_count()
frozen = gc.get_freeze_count()
print("freeze_count_positive:", frozen > 0)
print("freeze_resets_count:", counts_after_freeze == (0, 0, 0))
print("frozen_hidden:", contains(gc.get_objects(), young), in_generation(young, 2))
fresh = [young]
print("fresh_after_freeze:", in_generation(fresh, 0), contains(gc.get_objects(), fresh))
print("freeze_count_stable:", gc.get_freeze_count() == frozen)

# Freeing a frozen object shrinks the permanent generation.
gc.freeze()
before = gc.get_freeze_count()
del fresh
print("freeze_count_drops:", gc.get_freeze_count() < before)

# 6. unfreeze() moves the permanent generation into the oldest one.
gc.unfreeze()
print("unfreeze_count:", gc.get_freeze_count())
print("unfrozen_in_gen2:", in_generation(young, 2), in_generation(young_node, 2))
print("unfrozen_visible:", contains(gc.get_objects(), young))
gc.unfreeze()
print("unfreeze_twice:", gc.get_freeze_count())

# 7. Argument validation.
print("minus_one_is_all:", contains(gc.get_objects(-1), young))
for bad in (-2, 3, 99):
    try:
        gc.get_objects(bad)
        print("bad_generation_no_error:", bad)
    except ValueError as exc:
        print("bad_generation:", bad, exc)
for bad in ("1", 1.0, []):
    try:
        gc.get_objects(bad)
        print("bad_type_no_error:", type(bad).__name__)
    except TypeError as exc:
        print("bad_type:", exc)
print("keyword_generation:", isinstance(gc.get_objects(generation=0), list))


class Index:
    def __index__(self):
        return 2


print("index_generation:", contains(gc.get_objects(Index()), young))

# 8. set_threshold is still reflected by get_threshold.
orig = gc.get_threshold()
gc.set_threshold(123, 4, 5)
print("threshold:", gc.get_threshold())
gc.set_threshold(*orig)

gc.unfreeze()
if was_enabled:
    gc.enable()
print("enabled_restored:", gc.isenabled() == was_enabled)
