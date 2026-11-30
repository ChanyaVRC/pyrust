# Issue #3588: isinstance()/issubclass() iterate a tuple classinfo in place
# instead of copying it.  Pin the observable contract: flat / nested / empty
# tuples, PEP 604 unions, non-type leaves (lazy per-leaf TypeError), and
# user-defined metaclass hooks that run (and re-enter isinstance) mid-loop.

# ---- flat tuples -----------------------------------------------------------
print(isinstance(1, (str, int)))
print(isinstance("s", (int, float, str)))
print(isinstance(b"x", (str, bytes, float)))
print(isinstance(1, (str, bytes, float)))
print(isinstance(True, (str, int)))
print(isinstance(None, (int, type(None))))
print(isinstance(1.5, (int, float)))
print(isinstance([], (tuple, list)))
print(isinstance({}, (tuple, list, dict)))
print(isinstance((), (list, tuple)))
print(isinstance(1, (object,)))
print(isinstance(1, (int,)))
print(isinstance(1, (str,)))

# ---- empty tuple -----------------------------------------------------------
print(isinstance(1, ()))
print(isinstance(1, ((), ())))
print(issubclass(int, ()))
print(issubclass(int, ((), ())))

# ---- nested tuples ---------------------------------------------------------
print(isinstance(1, (str, (bytes, (int,)))))
print(isinstance(1, (str, (bytes, (float,)))))
print(isinstance("a", ((), (((str,),),))))
print(issubclass(bool, (str, (bytes, (int,)))))
print(issubclass(bool, (str, (bytes, (float,)))))

# ---- issubclass ------------------------------------------------------------
print(issubclass(bool, (str, int)))
print(issubclass(bool, (str, bytes)))
print(issubclass(int, (bool, str)))
print(issubclass(str, (int, float, str)))
print(issubclass(list, (object,)))


class A:
    pass


class B(A):
    pass


class C:
    pass


print(isinstance(B(), (C, A)))
print(isinstance(B(), (C, int)))
print(isinstance(A(), (B, C)))
print(issubclass(B, (C, A)))
print(issubclass(A, (B, C)))

# ---- PEP 604 unions --------------------------------------------------------
print(isinstance(1, int | str))
print(isinstance("s", int | str))
print(isinstance(1.5, int | str))
print(isinstance(None, int | None))
print(isinstance(B(), int | A))
print(issubclass(bool, int | str))
print(issubclass(bytes, int | str))
print(issubclass(B, str | A))
print(isinstance(1, (str, int | bytes)))
print(isinstance(b"", (str, int | bytes)))
print(isinstance(1.5, (str, int | bytes)))

# ---- tuple subclass as classinfo -------------------------------------------
class T(tuple):
    pass


print(isinstance(1, T((str, int))))
print(isinstance(1, T((str, bytes))))
print(issubclass(bool, T((str, int))))
print(isinstance(1, (str, T((bytes, int)))))

# ---- non-type leaves: validated lazily, per leaf ---------------------------
def show(fn):
    try:
        print(fn())
    except TypeError as exc:
        print("TypeError:", exc)


show(lambda: isinstance(1, (str, 3)))
show(lambda: isinstance(1, (int, 3)))
show(lambda: isinstance(1, (str, (bytes, "x"))))
show(lambda: isinstance(1, (int, (bytes, "x"))))
show(lambda: isinstance(1, [int]))
show(lambda: isinstance(1, (str, [int])))
show(lambda: issubclass(bool, (str, 3)))
show(lambda: issubclass(bool, (int, 3)))
show(lambda: issubclass(bool, (str, (bytes, "x"))))
show(lambda: issubclass(3, (int,)))
show(lambda: issubclass(bool, [int]))


# ---- metaclass hooks: short-circuit order and re-entrancy ------------------
log = []


class Meta(type):
    def __instancecheck__(cls, inst):
        log.append(("ic", cls.__name__))
        return cls.__name__ in inst

    def __subclasscheck__(cls, sub):
        log.append(("sc", cls.__name__))
        return cls.__name__ in sub


class X(metaclass=Meta):
    pass


class Y(metaclass=Meta):
    pass


class Z(metaclass=Meta):
    pass


print(isinstance("Y", (X, Y, Z)))
print(log)
log.clear()
print(isinstance("Q", (X, Y, Z)))
print(log)
log.clear()
print(isinstance("X", (X, Y, Z)))
print(log)
log.clear()
print(issubclass("Z", (X, Y, Z)))
print(log)
log.clear()
print(issubclass("Q", (X, (Y, (Z,)))))
print(log)
log.clear()
print(isinstance("Y", (int, X, Y)))
print(log)
log.clear()

# A hook that re-enters isinstance()/issubclass() with the very same tuple
# object (bounded by a depth counter so it terminates).
depth = [0]
PAIR = None


class Reenter(type):
    def __instancecheck__(cls, inst):
        depth[0] += 1
        try:
            if depth[0] < 4:
                inner = isinstance(inst, PAIR)
                return inner
            return inst == "deep"
        finally:
            depth[0] -= 1

    def __subclasscheck__(cls, sub):
        depth[0] += 1
        try:
            if depth[0] < 4:
                return issubclass(sub, PAIR)
            return sub == "deep"
        finally:
            depth[0] -= 1


class R1(metaclass=Reenter):
    pass


class R2(metaclass=Reenter):
    pass


PAIR = (str, R1, R2)
print(isinstance("deep", PAIR))
print(isinstance(1, PAIR))
print(depth[0])
PAIR = (R1, R2)
print(isinstance("deep", PAIR))
print(isinstance("shallow", PAIR))
print(depth[0])
print(issubclass("deep", PAIR))
print(issubclass("shallow", PAIR))
print(depth[0])

# A hook that raises propagates, and leaves later leaves unvisited.
class Boom(type):
    def __instancecheck__(cls, inst):
        raise ValueError("boom")


class Bomb(metaclass=Boom):
    pass


try:
    isinstance(1, (str, Bomb, int))
except ValueError as exc:
    print("ValueError:", exc)
print(isinstance(1, (int, Bomb)))

# Tuples stay intact after the checks.
classinfo = (str, int, (bytes, float))
isinstance(1, classinfo)
isinstance(1.5, classinfo)
issubclass(bool, classinfo)
print(classinfo)
