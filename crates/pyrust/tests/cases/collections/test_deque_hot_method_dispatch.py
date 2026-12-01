# Parity fixture for fast CallMethod dispatch on collections.deque hot methods (#3632).
# Covers warm-loop append/appendleft/pop/popleft, maxlen eviction (including maxlen=0),
# empty IndexError, len()/bool(), subclasses, dynamic shadowing, class mutation,
# polymorphic sites, uninitialized deque.__new__, arity errors, and iteration guards.

from collections import deque


def hot_fifo(d, n):
    out = []
    for i in range(n):
        d.append(i)
        out.append(d.popleft())
    return out


def hot_reverse_fifo(d, n):
    out = []
    for i in range(n):
        d.appendleft(i)
        out.append(d.pop())
    return out


def hot_bounded_right(d, n):
    for i in range(n):
        d.append(i)
    return list(d)


def hot_bounded_left(d, n):
    for i in range(n):
        d.appendleft(i)
    return list(d)


# 1. Exact deque warm loops
print("fifo", hot_fifo(deque(), 8))
print("rfifo", hot_reverse_fifo(deque(), 8))
print("maxlen3_r", hot_bounded_right(deque(maxlen=3), 8))
print("maxlen3_l", hot_bounded_left(deque(maxlen=3), 8))
print("maxlen1_r", hot_bounded_right(deque(maxlen=1), 5))
print("maxlen1_l", hot_bounded_left(deque(maxlen=1), 5))
print("maxlen0_r", hot_bounded_right(deque(maxlen=0), 5))
print("maxlen0_l", hot_bounded_left(deque(maxlen=0), 5))

# 2. Empty pop / popleft on warm sites
def warm_pop(d):
    return d.pop()


def warm_popleft(d):
    return d.popleft()


d = deque([1, 2])
print("warm_pops", warm_pop(d), warm_popleft(d))
for label, fn in [("pop", warm_pop), ("popleft", warm_popleft)]:
    try:
        fn(d)
    except IndexError as e:
        print("empty", label, type(e).__name__, str(e))

# 3. len(d) and bool(d) / while d: on exact deque and subclasses
def drain_with_while(d):
    acc = []
    lens = []
    while d:
        lens.append(len(d))
        acc.append(d.popleft())
    lens.append(len(d))
    return acc, lens


print("drain", drain_with_while(deque([10, 20, 30])))


class InheritDeque(deque):
    pass


class OverrideDeque(deque):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.log = []

    def append(self, x):
        self.log.append(("append", x))
        return super().append(x * 10)

    def appendleft(self, x):
        self.log.append(("appendleft", x))
        return super().appendleft(x * 100)

    def pop(self):
        v = super().pop()
        self.log.append(("pop", v))
        return v

    def popleft(self):
        v = super().popleft()
        self.log.append(("popleft", v))
        return v

    def __len__(self):
        return super().__len__() + 100

    def __bool__(self):
        return False


inh = InheritDeque([1, 2, 3])
print("inherit_len_bool", len(inh), bool(inh))
print("inherit_drain", drain_with_while(inh))

ov = OverrideDeque()
for i in range(3):
    ov.append(i)
    ov.appendleft(i)
print("override_state", list(ov), len(ov), bool(ov), ov.pop(), ov.popleft(), ov.log)

# 4. Dynamic instance attribute shadowing on a deque subclass after warming
def call_append(obj, x):
    return obj.append(x)


s1 = InheritDeque()
s2 = InheritDeque()
for i in range(4):
    call_append(s1, i)
shadow_log = []
s2.append = lambda x: shadow_log.append(x) or "shadowed"
print("shadow_hit", call_append(s2, 42), shadow_log, list(s2))
print("unshadowed_after", call_append(s1, 99), list(s1))
del s2.append
call_append(s2, 7)
print("shadow_deleted", list(s2))

# 5. Dynamic class mutation on a deque subclass after warming
class MutableDeque(deque):
    pass


def call_mut_append(obj, x):
    return obj.append(x)


m = MutableDeque()
for i in range(3):
    call_mut_append(m, i)
MutableDeque.append = lambda self, x: deque.append(self, x + 1000)
call_mut_append(m, 5)
print("after_class_patch", list(m))
del MutableDeque.append
call_mut_append(m, 6)
print("after_class_unpatch", list(m))

# 6. Polymorphic call site mixing deque, list, subclass, and user class
class Box:
    def __init__(self):
        self.items = []

    def append(self, x):
        self.items.append(x)


def poly_append(obj, x):
    obj.append(x)


targets = [deque(), InheritDeque(), [], Box()]
for i in range(4):
    for t in targets:
        poly_append(t, i)
print(
    "poly",
    list(targets[0]),
    list(targets[1]),
    targets[2],
    targets[3].items,
)

# 7. Uninitialized deque via deque.__new__(deque)
raw = deque.__new__(deque)
print("raw_init", len(raw), bool(raw))
try:
    raw.popleft()
except IndexError as e:
    print("raw_popleft", type(e).__name__, str(e))
for i in range(3):
    raw.append(i)
print("raw_after_append", len(raw), bool(raw), list(raw))

# 8. Mutation during iteration on warm fast paths (including maxlen eviction & maxlen=0)
def check_iter_mut(label, make_d, mutate):
    d = make_d()
    # Warm the mutate site first on a separate deque
    tmp = make_d()
    for _ in range(3):
        mutate(tmp)
    try:
        for _ in d:
            mutate(d)
        print("iter_mut", label, "no-error")
    except RuntimeError as e:
        print("iter_mut", label, type(e).__name__, str(e))


check_iter_mut("append", lambda: deque([1, 2, 3]), lambda d: d.append(9))
check_iter_mut("appendleft", lambda: deque([1, 2, 3]), lambda d: d.appendleft(9))
check_iter_mut("pop", lambda: deque([1, 2, 3]), lambda d: d.pop())
check_iter_mut("popleft", lambda: deque([1, 2, 3]), lambda d: d.popleft())
check_iter_mut(
    "maxlen_append",
    lambda: deque([1, 2, 3], maxlen=3),
    lambda d: d.append(9),
)
check_iter_mut(
    "maxlen_appendleft",
    lambda: deque([1, 2, 3], maxlen=3),
    lambda d: d.appendleft(9),
)

# Empty pop does NOT mutate an active iterator's state
d_empty_check = deque([1, 2])
it = iter(d_empty_check)
print("iter_first", next(it))
# pop on a DIFFERENT empty deque doesn't affect d_empty_check
try:
    deque().pop()
except IndexError:
    pass
print("iter_second", next(it))

# 9. Wrong arity on warm sites still raises TypeError
def warm_arity_append():
    d = deque()
    for i in range(3):
        d.append(i)
    for call in (lambda: d.append(), lambda: d.append(1, 2), lambda: d.pop(1), lambda: d.popleft(1)):
        try:
            call()
            print("arity", "OK")
        except TypeError:
            print("arity", "TypeError")


warm_arity_append()

# 10. Eviction of objects with __del__ finalizers
del_log = []


class Tracked:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        del_log.append(self.tag)


def test_evict_del():
    d = deque(maxlen=2)
    for i in range(4):
        d.append(Tracked(i))
    return [x.tag for x in d]


kept = test_evict_del()
print("evict_del_kept", kept)
print("evict_del_01_gone", 0 in del_log and 1 in del_log)
