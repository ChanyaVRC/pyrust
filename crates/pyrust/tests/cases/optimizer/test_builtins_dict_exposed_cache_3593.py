# Builtin `LoadGlobal` caches stay valid after `builtins.__dict__` is exposed
# (#3593).
#
# Reading `vars(builtins)`, `builtins.__dict__`, or `frame.f_builtins` used to
# disable the builtin lookup cache for the rest of the process. It now stays
# enabled, and every mutation through any alias of the dictionary (or through
# the module object) invalidates it at the dictionary-storage boundary. Each
# section warms its reader functions first and then changes a binding through
# one particular operation, so a stale cached resolution would print the old
# value.
import builtins
import sys


def warm(reader, *args):
    result = None
    for _ in range(4):
        result = reader(*args)
    return result


def outcome(reader, *args):
    try:
        return reader(*args)
    except NameError as error:
        return "NameError: " + str(error)


def read_len(xs):
    return len(xs)


def read_abs(i):
    return abs(i)


def read_isinstance(x):
    return isinstance(x, int)


def read_abs_value():
    return abs


original_len = len
original_abs = abs
original_isinstance = isinstance
xs = [1, 2, 3]

# --- read-only exposure ------------------------------------------------------
print("warm", warm(read_len, xs), warm(read_abs, -4), warm(read_isinstance, 1))
items = list(vars(builtins).items())
d = builtins.__dict__
print("same dict", d is vars(builtins), sys._getframe().f_builtins is d)
print("read-only", "len" in d, d["len"] is original_len, len(items) == len(d))
print("still", warm(read_len, xs), warm(read_abs, -5), warm(read_isinstance, "s"))
print("abs value", read_abs_value() is original_abs)

# --- d[k] = v / del d[k] -----------------------------------------------------
d["len"] = lambda seq: -1
print("setitem", read_len(xs))
del d["len"]
print("delitem", outcome(read_len, xs))
d["len"] = original_len
print("restored", warm(read_len, xs))

# --- update / |= --------------------------------------------------------------
d.update(len=lambda seq: -2)
print("update kw", read_len(xs))
d.update({"len": original_len})
print("update dict", warm(read_len, xs))
d.update([("abs", lambda i: "pairs")])
print("update pairs", read_abs(-1))
d |= {"abs": original_abs}
print("ior", warm(read_abs, -6))

# --- pop / setdefault / popitem ----------------------------------------------
popped = d.pop("isinstance")
print("pop", popped is original_isinstance, outcome(read_isinstance, 1))
fake_isinstance = lambda x, t: "fake"
print("setdefault", d.setdefault("isinstance", fake_isinstance) is fake_isinstance, read_isinstance(1))
d["isinstance"] = original_isinstance
print("reset", warm(read_isinstance, 2))
d["_probe_3593"] = "tail"
print("popitem", d.popitem(), "_probe_3593" in d)
print("after popitem", warm(read_len, xs))

# --- setattr / delattr on the module -----------------------------------------
builtins.abs = lambda i: "attr"
print("setattr", read_abs(-2), d["abs"]("x"))
del builtins.abs
print("delattr", outcome(read_abs, -2), "abs" in d)
setattr(builtins, "abs", original_abs)
print("setattr restore", warm(read_abs, -7))

# --- f_builtins alias ---------------------------------------------------------
fb = sys._getframe().f_builtins
fb["len"] = lambda seq: "frame"
print("f_builtins write", read_len(xs))
fb["len"] = original_len
print("f_builtins restore", warm(read_len, xs))

# --- clear and restore --------------------------------------------------------
saved = dict(d)
d.clear()
d.update(saved)
print("clear/update", warm(read_len, xs), warm(read_abs, -8), warm(read_isinstance, 3))

# --- loaded value identity ----------------------------------------------------
d["abs"] = original_len
print("value swap", read_abs_value() is original_len)
d["abs"] = original_abs
print("value restore", read_abs_value() is original_abs)

# --- custom __builtins__ dict stays authoritative ----------------------------
src = "def probe(seq):\n    return len(seq)\n"
custom = {"len": lambda seq: "custom"}
ns = {"__builtins__": custom}
exec(src, ns)
print("custom", warm(ns["probe"], xs))
custom["len"] = lambda seq: "custom2"
print("custom write", ns["probe"](xs))
shared = {"__builtins__": d}
exec(src, shared)
print("shared", warm(shared["probe"], xs))
d["len"] = lambda seq: "shared"
print("shared write", shared["probe"](xs), read_len(xs))
d["len"] = original_len
print("final", warm(read_len, xs), warm(read_abs, -9), warm(read_isinstance, 4.0))
