# Dropping or repr()-ing a very deeply nested container must not overflow the
# native stack (#4325).  Drops run in a worker thread (smaller stack than the
# main thread); the process dying with a stack overflow fails the fixture.
import sys
import threading

DEPTH = 200_000


def nest_list(n):
    x = []
    for _ in range(n):
        x = [x]
    return x


def nest_tuple1(n):
    x = ()
    for _ in range(n):
        x = (x,)
    return x


def nest_tuple4(n):
    x = ()
    for _ in range(n):
        x = (x, 1, 2, 3)
    return x


def nest_dict(n):
    x = {}
    for _ in range(n):
        x = {1: x}
    return x


def nest_mixed(n):
    x = []
    for i in range(n):
        if i % 3 == 0:
            x = [x]
        elif i % 3 == 1:
            x = (x,)
        else:
            x = {"k": x}
    return x


def nest_frozenset(n):
    x = frozenset()
    for _ in range(n):
        x = frozenset([x])
    return x


class Node:
    def __init__(self, nxt):
        self.nxt = nxt


def nest_instance(n):
    x = None
    for _ in range(n):
        x = Node(x)
    return x


BUILDERS = [
    ("list", nest_list),
    ("tuple1", nest_tuple1),
    ("tuple4", nest_tuple4),
    ("dict", nest_dict),
    ("mixed", nest_mixed),
    ("frozenset", nest_frozenset),
    ("instance", nest_instance),
]


def drop_in_thread(name, build):
    def work():
        x = build(DEPTH)
        del x
        print("dropped", name)

    t = threading.Thread(target=work)
    t.start()
    t.join()


for name, build in BUILDERS:
    drop_in_thread(name, build)

# Everything nested below the limit still drops and reprs normally.
shallow = nest_mixed(30)
print(len(repr(shallow)))
del shallow

# A container whose elements are released in order still releases them all.
freed = []


class Probe:
    def __init__(self, tag):
        self.tag = tag

    def __del__(self):
        freed.append(self.tag)


def drop_probes():
    chain = [Probe(0)]
    for tag in range(1, 300):
        chain = [chain, Probe(tag)]
    del chain


drop_probes()
print(len(freed), sorted(freed) == list(range(300)))


# --- repr() / str() of deep nesting raises RecursionError, like CPython ---
def outcome(label, operation):
    try:
        print(label, "value", len(operation()))
    except RecursionError as exc:
        print(label, "RecursionError", exc)


for name, build in BUILDERS[:6]:
    deep = build(DEPTH)
    outcome("repr " + name, lambda: repr(deep))
    outcome("str " + name, lambda: str(deep))
    del deep
for name, build in BUILDERS[:6]:
    ok = build(200)
    outcome("repr ok " + name, lambda: repr(ok))
    del ok
