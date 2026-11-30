# Regression for issue #3565: the InstanceAttr / SetInstanceAttr inline caches
# carry an entry-index hint into the instance's attribute storage.  The hint is
# only a verified guess; every case here drives ONE read site and ONE write
# site (so the caches fill and the hint is learned) and then changes the
# instance layout behind them.


def read_x(o):
    return o.x


def write_x(o, v):
    o.x = v


def warm(o):
    for i in range(5):
        write_x(o, i)
    return read_x(o)


# --- different insertion orders share one site -------------------------------
class P:
    pass


a = P()
a.x = 0
a.y = 1
a.z = 2
b = P()
b.z = 2
b.y = 1
b.x = 0
c = P()
c.y = 1
c.x = 0
for o in (a, b, c, a, c, b, a):
    write_x(o, 10)
    print("order", read_x(o), list(vars(o)))
write_x(b, 99)
print("after", read_x(a), read_x(b), read_x(c))

# --- del shifts indices ------------------------------------------------------
d = P()
d.p = 1
d.q = 2
d.x = 3
warm(d)
print("before del", read_x(d), list(vars(d)))
del d.p
print("after del", read_x(d), list(vars(d)))
write_x(d, "w")
print("write after del", d.x, list(vars(d)))
del d.x
try:
    read_x(d)
except AttributeError as e:
    print("deleted", e)
write_x(d, "re")
print("re-set appends", list(vars(d)), read_x(d))

# --- missing attribute at a hinted site ---------------------------------------
e = P()
try:
    read_x(e)
except AttributeError as ex:
    print("missing", ex)
e.x = 1
print("now present", read_x(e))

# --- hinted write appends a new key at the end --------------------------------
f = P()
f.a = 1
f.b = 2
write_x(f, 7)
print("append", list(vars(f)), f.x)
g = P()
write_x(g, 8)
print("first", list(vars(g)))

# --- transition from linear storage to the wide (indexed) form ----------------
w = P()
w.x = 0
warm(w)
for i in range(40):
    setattr(w, "f%d" % i, i)
print("wide", read_x(w), len(vars(w)))
write_x(w, "wide-w")
print("wide write", w.x, list(vars(w))[:3])
del w.f3
print("wide del", read_x(w), len(vars(w)))
w2 = P()
for i in range(40):
    setattr(w2, "g%d" % i, i)
w2.x = "late"
print("wide late", read_x(w2), list(vars(w2))[-1])
write_x(w2, "late2")
print("wide late write", read_x(w2), len(vars(w2)))

# --- direct __dict__ mutation --------------------------------------------------
m = P()
m.x = 1
m.y = 2
warm(m)
m.__dict__["x"] = "viadict"
print("dict write seen", read_x(m))
m.__dict__.pop("x")
print("dict pop", list(vars(m)))
try:
    read_x(m)
except AttributeError as ex:
    print("dict popped", ex)
m.__dict__["x"] = "back"
print("dict readd", read_x(m), list(vars(m)))
write_x(m, "wr")
print("write", m.__dict__["x"], list(vars(m)))

# --- __dict__ replaced wholesale ----------------------------------------------
r = P()
r.y = 1
r.x = 2
warm(r)
nd = {"k": 0, "x": "fresh"}
r.__dict__ = nd
print("replaced read", read_x(r))
write_x(r, "into-nd")
print("replaced write", nd, r.__dict__ is nd)
nd2 = {"x": "second"}
r.__dict__ = nd2
write_x(r, "second2")
print("second", nd2, nd)

# --- subclass instances (different layout) via the same site -------------------
class Q(P):
    def __init__(self):
        self.a = 1
        self.b = 2
        self.x = 3


q = Q()
write_x(q, 4)
print("subclass", read_x(q), list(vars(q)))
q.__dict__.clear()
q.x = "cleared"
print("clear", list(vars(q)), read_x(q))


# --- old value is released on hinted overwrite --------------------------------
class Tracked:
    log = []

    def __init__(self, n):
        self.n = n

    def __del__(self):
        Tracked.log.append(self.n)


t = P()
t.pad = 0
t.x = None
warm(t)
write_x(t, Tracked(1))
write_x(t, Tracked(2))
write_x(t, 0)
print("released", Tracked.log)


# --- one class, many instances, hot loop --------------------------------------
class Pt:
    def __init__(self, i):
        self.a = i
        self.x = i
        self.b = i


pts = [Pt(i) for i in range(5)]
tot = 0
for _ in range(3):
    for p in pts:
        write_x(p, read_x(p) + 1)
        tot += read_x(p)
print("hot", tot, [p.x for p in pts])
del pts[2].a
for _ in range(3):
    for p in pts:
        write_x(p, read_x(p) + 1)
print("hot after del", [p.x for p in pts], list(vars(pts[2])))
