"""lru_cache wrapper is a method descriptor: instance access binds, class access does not (#4338)."""

import abc
import functools
import types


class A:
    calls = 0

    @functools.lru_cache
    def m(self, x=1):
        A.calls += 1
        return (type(self).__name__, x)

    @functools.lru_cache(maxsize=None)
    def n(self, x):
        return x * 2

    @functools.cache
    def c(self):
        return "c"


a = A()
print(a.m(), a.m(5), a.m(5), A.calls)
print(A.m(a), A.m(a, 3))
print(a.n(4), a.c())
print(hasattr(A.m, "__get__"))
print(type(a.m).__name__, type(a.n).__name__, type(a.c).__name__)
print(isinstance(a.m, types.MethodType), a.m.__self__ is a, a.m.__func__ is A.m)
print(A.m.__get__(None, A) is A.m, A.m.__get__(a) .__self__ is a)
print(type(A.m).__name__, A.m.cache_info().hits >= 0)


class B(metaclass=abc.ABCMeta):
    @functools.lru_cache(maxsize=2)
    def f(self):
        return 1

    @abc.abstractmethod
    def g(self):
        ...


class C(B):
    def g(self):
        return 2


print(C().f(), C().g(), C().f.__func__ is B.f)
