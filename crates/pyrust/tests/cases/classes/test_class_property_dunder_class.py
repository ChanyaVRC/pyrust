# A class-level `__class__` data descriptor overrides `object.__class__` on
# instance lookup, and `isinstance` consults it (CPython resolves `__class__`
# through the type's MRO like any other attribute).  `unittest.mock` relies on
# this for spec'd mocks (issue #3705).


class Spoof:
    @property
    def __class__(self):
        return int


s = Spoof()
print(s.__class__, type(s).__name__)
print(isinstance(s, int), isinstance(s, Spoof), isinstance(s, str))
print(issubclass(type(s), Spoof))


class Child(Spoof):
    pass


c = Child()
print(c.__class__, isinstance(c, int), isinstance(c, Child))


class Settable:
    def _get(self):
        return self.__dict__.get("_fake", type(self))

    def _set(self, value):
        self.__dict__["_fake"] = value

    __class__ = property(_get, _set)


t = Settable()
print(t.__class__.__name__)
t.__class__ = dict
print(t.__class__, isinstance(t, dict), type(t).__name__)


class Raising:
    @property
    def __class__(self):
        raise AttributeError("no class")

    def __getattr__(self, name):
        return f"fallback:{name}"


print(Raising().__class__)


class Plain:
    pass


p = Plain()
print(p.__class__ is Plain, isinstance(p, Plain), p.__class__.__name__)
