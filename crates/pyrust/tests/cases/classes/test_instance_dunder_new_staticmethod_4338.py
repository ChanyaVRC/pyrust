"""__new__ is an implicit staticmethod: reaching it through an instance does not bind (#4338)."""


class P:
    pass


p = P()
print(type(p.__new__(P)).__name__, type(P.__new__(P)).__name__, type(object.__new__(P)).__name__)
print(type(p.__new__).__name__, type(P.__new__).__name__, p.__new__ is object.__new__)


class C:
    def __new__(cls, x):
        print("C.__new__", cls.__name__, x)
        return super().__new__(cls)

    def __init__(self, x):
        self.x = x


c = C(1)
print(type(C.__new__).__name__, type(c.__new__).__name__, c.__new__ is C.__new__)
d = c.__new__(C, 2)
print(type(d).__name__, hasattr(d, "x"))


class D(C):
    pass


print(type(D(3).__new__(D, 4)).__name__)

# An explicit staticmethod and a plain function both stay unbound on instances.
class S:
    @staticmethod
    def __new__(cls):
        return object.__new__(cls)


print(type(S().__new__(S)).__name__, type(S().__new__).__name__)
try:
    p.__new__()
except TypeError as e:
    print("TypeError", e)
try:
    p.__new__(1)
except TypeError as e:
    print("TypeError", e)

# Repeated execution of the same site must not install an instance-binding cache.
for i in range(3):
    print(type(c.__new__(C, i)).__name__)
    g = c.__new__
    print(type(g).__name__, g is C.__new__)
