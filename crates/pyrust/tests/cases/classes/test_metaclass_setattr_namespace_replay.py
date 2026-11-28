# Issue #3501: class-protocol behaviours the native `enum` relies on.
#
# - a metaclass `__setattr__` / `__delattr__` intercepts `Cls.x = v` /
#   `del Cls.x` and reaches the default through `type.__setattr__` /
#   `type.__delattr__` (also via `super()`);
# - a custom `__prepare__` mapping sees every class-body store and deletion in
#   order (CPython calls `__setitem__` / `__delitem__` once per statement), and
#   the class docstring as the body's first assignment;
# - `type.__new__` accepts a `dict`-subclass namespace.


class Meta(type):
    def __setattr__(cls, name, value):
        print("setattr", name, value)
        if name == "frozen":
            raise AttributeError("cannot reassign 'frozen'")
        super().__setattr__(name, value)

    def __delattr__(cls, name):
        print("delattr", name)
        type.__delattr__(cls, name)


class C(metaclass=Meta):
    frozen = 1


C.x = 2
print(C.x, C.__dict__["x"])
try:
    C.frozen = 3
except AttributeError as exc:
    print("AttributeError", exc)
setattr(C, "y", 4)
del C.y
print(hasattr(C, "y"))
try:
    del C.missing
except AttributeError as exc:
    print("AttributeError", exc)
type.__setattr__(C, "z", 5)
print(C.z)
type.__delattr__(C, "z")
print(hasattr(C, "z"))
for bad in ((C, 1, 2), (1, "a", 2), (C,)):
    try:
        type.__setattr__(*bad)
    except TypeError as exc:
        print("TypeError", exc)


class Sub(C):
    pass


Sub.w = 1
print(Sub.w)


class Recorder(dict):
    def __setitem__(self, key, value):
        print("set", key, value if not callable(value) else "<callable>")
        super().__setitem__(key, value)

    def __delitem__(self, key):
        print("del", key)
        super().__delitem__(key)


class RecMeta(type):
    @classmethod
    def __prepare__(mcls, name, bases, **kwds):
        return Recorder()

    def __new__(mcls, name, bases, ns, **kwds):
        print("namespace", sorted(k for k in ns if not k.startswith("__")))
        return super().__new__(mcls, name, bases, ns)


class Body(metaclass=RecMeta):
    "Body docstring."
    a = 1
    b = 2
    a = 3
    del b
    b = 4

    def method(self):
        return self.a


print(Body.__doc__, Body.a, Body.b, Body().method())


class Plain(metaclass=RecMeta):
    x = 1
    y = 2


print(Plain.__doc__, Plain.x, Plain.y)


class Documented(metaclass=Meta):
    """Only a docstring."""


print(Documented.__doc__)
