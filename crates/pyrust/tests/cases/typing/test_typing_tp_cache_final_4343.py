"""typing._tp_cache, _Final, _prohibited and _special, as pip's vendored typing_extensions uses them (#4343)."""

import inspect
import typing

print(inspect.signature(typing._tp_cache))

calls = []


@typing._tp_cache
def double(value):
    "Doubles."
    calls.append(value)
    return value * 2


print(double(2), double(2), calls)
print(double([1]), double([1]), calls)
print(double.__name__, double.__doc__, double.__wrapped__.__name__)
print(double(2) == 4, double(True), calls)

typed_calls = []


@typing._tp_cache(typed=True)
def echo(value):
    typed_calls.append(value)
    return value


print(echo(1), echo(1.0), echo(1), typed_calls)
try:
    echo()
except TypeError as error:
    print("TypeError", error)


class Box:
    @typing._tp_cache
    def pick(self, key):
        return (type(self).__name__, key)


print(Box().pick("a"), Box().pick(["unhashable"]), Box.pick(Box(), "b"))

print(typing._Final.__doc__, typing._Final.__slots__)
print(typing._Final in typing._SpecialForm.__mro__)
try:
    class Plain(typing._Final):
        pass
except TypeError as error:
    print("TypeError", error)


class Form(typing._Final, _root=True):
    __slots__ = ("_name", "__doc__", "_getitem")

    def __init__(self, getitem):
        self._getitem = getitem
        self._name = getitem.__name__
        self.__doc__ = getitem.__doc__

    @typing._tp_cache
    def __getitem__(self, parameters):
        return self._getitem(self, parameters)


@Form
def Special(self, params):
    "Special doc."
    return (self._name, params)


print(Special[int], Special[[int]], Special.__doc__)
print(sorted(typing._prohibited), sorted(typing._special))
print(type(typing._prohibited).__name__, type(typing._special).__name__)

# The wrappers are plain functions in CPython: an unbound __call__() needs a receiver.
for wrapper in (double, typing.dataclass_transform(), typing.no_type_check_decorator(lambda f: f)):
    try:
        type(wrapper).__call__()
    except TypeError as error:
        print("TypeError", error)
