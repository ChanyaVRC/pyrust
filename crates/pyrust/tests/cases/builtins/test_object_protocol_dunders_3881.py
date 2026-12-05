# Issue #3881 (U16c): CPython 3.12.3 parity for class-level (and instance-level)
# object-protocol dunders and descriptors on `type`, `types.FunctionType`,
# `types.MethodType`, `property`, `classmethod`, `staticmethod`, `super`,
# descriptor types (`method_descriptor`, `member_descriptor`,
# `getset_descriptor`, `wrapper_descriptor`, `classmethod_descriptor`),
# `types.GenericAlias`, and `types.UnionType`.

import abc
import collections
import inspect
import types
import typing


def show(label, fn):
    try:
        res = fn()
    except Exception as exc:
        print(label, "ERR", type(exc).__name__)
    else:
        print(label, "OK", repr(res))


def check_descriptor_meta(cls, attr, expected_kind):
    d = vars(cls)[attr]
    expected_type = (
        types.GetSetDescriptorType
        if expected_kind == "getset_descriptor"
        else types.MemberDescriptorType
    )
    assert type(d) is expected_type, (cls, attr, type(d))
    assert d.__name__ == attr, (cls, attr, d.__name__)
    assert d.__qualname__ == f"{cls.__qualname__}.{attr}", (cls, attr, d.__qualname__)
    assert d.__objclass__ is cls, (cls, attr, d.__objclass__)
    assert inspect.isdatadescriptor(d), (cls, attr)
    assert d.__get__(None, cls) is d, (cls, attr)
    assert d.__get__(None, object) is d, (cls, attr)
    assert hash(d) == hash(vars(cls)[attr])
    assert d == vars(cls)[attr]
    for bad_call in (
        lambda: d.__get__(None),
        lambda: d.__get__(None, None),
        lambda: d.__get__(),
        lambda: d.__get__(1, 2, 3),
        lambda: d.__get__(None, owner=cls),
        lambda: d.__get__(object()),
        lambda: d.__set__(object(), 1),
        lambda: d.__delete__(object()),
    ):
        try:
            bad_call()
        except TypeError:
            pass
        else:
            raise AssertionError(f"Expected TypeError for {cls.__name__}.{attr}")
    print(f"DESC {cls.__name__}.{attr}", type(d).__name__, repr(d), repr(d.__doc__))


def check_callable_meta(cls, attr, expected_kind):
    d = vars(cls)[attr]
    assert type(d).__name__ == expected_kind, (cls, attr, type(d).__name__)
    assert d.__name__ == attr, (cls, attr, d.__name__)
    assert d.__qualname__ == f"{cls.__qualname__}.{attr}", (cls, attr, d.__qualname__)
    assert d.__objclass__ is cls, (cls, attr, d.__objclass__)
    if expected_kind in ("method_descriptor", "wrapper_descriptor"):
        assert d.__get__(None, cls) is d, (cls, attr)
        try:
            d.__get__(object())
        except TypeError:
            pass
        else:
            raise AssertionError(f"Expected TypeError on wrong receiver for {cls.__name__}.{attr}")
    print(f"CALL {cls.__name__}.{attr}", type(d).__name__, repr(d))


# ============================================================================
# 1. type
# ============================================================================
TYPE_MEMBERS = (
    "__base__",
    "__basicsize__",
    "__dictoffset__",
    "__flags__",
    "__itemsize__",
    "__weakrefoffset__",
)
TYPE_GETSETS = (
    "__abstractmethods__",
    "__annotations__",
    "__bases__",
    "__dict__",
    "__doc__",
    "__module__",
    "__mro__",
    "__name__",
    "__qualname__",
    "__text_signature__",
    "__type_params__",
)
TYPE_METHODS = (
    "__dir__",
    "__instancecheck__",
    "__sizeof__",
    "__subclasscheck__",
    "__subclasses__",
    "mro",
)
TYPE_SLOTS = (
    "__call__",
    "__delattr__",
    "__getattribute__",
    "__init__",
    "__or__",
    "__repr__",
    "__ror__",
    "__setattr__",
)

for attr in TYPE_MEMBERS:
    check_descriptor_meta(type, attr, "member_descriptor")
for attr in TYPE_GETSETS:
    check_descriptor_meta(type, attr, "getset_descriptor")
for attr in TYPE_METHODS:
    check_callable_meta(type, attr, "method_descriptor")
for attr in TYPE_SLOTS:
    check_callable_meta(type, attr, "wrapper_descriptor")
check_callable_meta(type, "__prepare__", "classmethod_descriptor")
assert type(vars(type)["__new__"]).__name__ == "builtin_function_or_method"

for name in (
    "mro",
    "__instancecheck__",
    "__subclasscheck__",
    "__or__",
    "__ror__",
    "__type_params__",
    "__abstractmethods__",
    "__basicsize__",
    "__itemsize__",
    "__dictoffset__",
    "__weakrefoffset__",
    "__flags__",
):
    assert name in dir(type), f"{name} missing from dir(type)"

assert type.__instancecheck__(int, 1) is True
assert type.__instancecheck__(int, "x") is False
assert type.__subclasscheck__(int, bool) is True
assert type.__subclasscheck__(bool, int) is False
assert type.__or__(int, str) == (int | str)
assert type.__ror__(int, str) == (str | int)
assert type.__or__(int, 123) is NotImplemented
assert type.__ror__(int, 123) is NotImplemented
assert type.mro(bool) == [bool, int, object]
assert type.__subclasses__(bool) == []
assert type.__repr__(int) == "<class 'int'>"
assert type.__getattribute__(int, "__name__") == "int"
assert isinstance(type.__sizeof__(int), int) and type.__sizeof__(int) > 0
assert "__add__" in type.__dir__(int)
assert type.__prepare__("A", ()) == {}
assert type.__call__(int, "42") == 42
assert int.__instancecheck__(1) is True
assert int.__subclasscheck__(bool) is True
assert str.__or__(int) == (str | int)
assert str.__ror__(int) == (int | str)

# type layout members return ints
for attr in ("__basicsize__", "__itemsize__", "__dictoffset__", "__weakrefoffset__", "__flags__"):
    v_int = vars(type)[attr].__get__(int, type)
    v_type = getattr(type, attr)
    assert isinstance(v_int, int) and isinstance(v_type, int), (attr, v_int, v_type)
    show(f"type.{attr}.set_int", lambda a=attr: vars(type)[a].__set__(int, 0))
    show(f"type.{attr}.del_int", lambda a=attr: vars(type)[a].__delete__(int))

assert vars(type)["__base__"].__get__(bool, type) is int
assert vars(type)["__base__"].__get__(object, type) is None
assert vars(type)["__bases__"].__get__(bool, type) == (int,)
assert vars(type)["__mro__"].__get__(bool, type) == (bool, int, object)
assert vars(type)["__type_params__"].__get__(int, type) == ()
assert type.__type_params__ is vars(type)["__type_params__"]
assert hasattr(type, "__type_params__") is True
assert hasattr(type, "__abstractmethods__") is False
assert hasattr(type, "__annotations__") is False
assert hasattr(int, "__annotations__") is False


class SampleHeap:
    x: int = 1


assert vars(type)["__annotations__"].__get__(SampleHeap, type) == {"x": int}
assert vars(type)["__type_params__"].__get__(SampleHeap, type) == ()
vars(type)["__type_params__"].__set__(SampleHeap, ("T",))
assert SampleHeap.__type_params__ == ("T",)
show("type.__type_params__.set_bad", lambda: vars(type)["__type_params__"].__set__(SampleHeap, 1))
vars(type)["__abstractmethods__"].__set__(SampleHeap, frozenset({"m"}))
assert SampleHeap.__abstractmethods__ == frozenset({"m"})
vars(type)["__abstractmethods__"].__delete__(SampleHeap)
assert not hasattr(SampleHeap, "__abstractmethods__")
vars(type)["__name__"].__set__(SampleHeap, "RenamedHeap")
assert SampleHeap.__name__ == "RenamedHeap"
show("type.__name__.set_int", lambda: vars(type)["__name__"].__set__(int, "X"))
show("type.__instancecheck__.wrong", lambda: type.__instancecheck__(123, 1))
show("type.__subclasscheck__.wrong", lambda: type.__subclasscheck__(123, int))
show("type.__subclasscheck__.bad_arg", lambda: type.__subclasscheck__(int, 123))
show("type.__or__.wrong", lambda: type.__or__(123, str))
show("type.mro.wrong", lambda: type.mro(123))


class MyABC(abc.ABC):
    @abc.abstractmethod
    def req(self):
        pass


assert vars(type)["__abstractmethods__"].__get__(MyABC, type) == frozenset({"req"})

print("TYPE_OK")


# ============================================================================
# 2. types.FunctionType
# ============================================================================
FN_MEMBERS = ("__builtins__", "__closure__", "__doc__", "__globals__", "__module__")
FN_GETSETS = (
    "__annotations__",
    "__code__",
    "__defaults__",
    "__dict__",
    "__kwdefaults__",
    "__name__",
    "__qualname__",
    "__type_params__",
)
FN_SLOTS = ("__call__", "__get__", "__repr__")

for attr in FN_MEMBERS:
    check_descriptor_meta(types.FunctionType, attr, "member_descriptor")
for attr in FN_GETSETS:
    check_descriptor_meta(types.FunctionType, attr, "getset_descriptor")
for attr in FN_SLOTS:
    check_callable_meta(types.FunctionType, attr, "wrapper_descriptor")
assert type(vars(types.FunctionType)["__new__"]).__name__ == "builtin_function_or_method"

captured_var = 10


def make_fn():
    x = 7

    def inner(a, b=2, *, c=3) -> int:
        """inner doc"""
        return a + b + c + x

    return inner


fn = make_fn()
assert isinstance(fn.__builtins__, dict)
assert vars(types.FunctionType)["__builtins__"].__get__(fn, types.FunctionType) is fn.__builtins__
assert vars(types.FunctionType)["__code__"].__get__(fn, types.FunctionType) is fn.__code__
assert vars(types.FunctionType)["__globals__"].__get__(fn, types.FunctionType) is globals()
assert len(vars(types.FunctionType)["__closure__"].__get__(fn, types.FunctionType)) == 1
assert vars(types.FunctionType)["__defaults__"].__get__(fn, types.FunctionType) == (2,)
assert vars(types.FunctionType)["__kwdefaults__"].__get__(fn, types.FunctionType) == {"c": 3}
assert vars(types.FunctionType)["__annotations__"].__get__(fn, types.FunctionType) == {"return": int}
assert vars(types.FunctionType)["__dict__"].__get__(fn, types.FunctionType) is fn.__dict__
assert vars(types.FunctionType)["__name__"].__get__(fn, types.FunctionType) == "inner"
assert vars(types.FunctionType)["__qualname__"].__get__(fn, types.FunctionType) == "make_fn.<locals>.inner"
assert vars(types.FunctionType)["__module__"].__get__(fn, types.FunctionType) == __name__
assert vars(types.FunctionType)["__doc__"].__get__(fn, types.FunctionType) == "inner doc"
assert vars(types.FunctionType)["__type_params__"].__get__(fn, types.FunctionType) == ()

# Writable vs readonly FunctionType descriptors
vars(types.FunctionType)["__name__"].__set__(fn, "renamed_inner")
assert fn.__name__ == "renamed_inner"
vars(types.FunctionType)["__defaults__"].__set__(fn, (20,))
assert fn(1) == 31
vars(types.FunctionType)["__defaults__"].__delete__(fn)
assert fn.__defaults__ is None
show("fn.__builtins__.set", lambda: vars(types.FunctionType)["__builtins__"].__set__(fn, {}))
show("fn.__globals__.set", lambda: vars(types.FunctionType)["__globals__"].__set__(fn, {}))
show("fn.__closure__.set", lambda: vars(types.FunctionType)["__closure__"].__set__(fn, None))

# FunctionType.__get__ / __call__ / __repr__ / __new__
def add_self(self, y):
    return self + y


bound_fn = types.FunctionType.__get__(add_self, 5, int)
assert type(bound_fn) is types.MethodType
assert bound_fn(3) == 8
assert types.FunctionType.__get__(add_self, None, int) is add_self
assert types.FunctionType.__call__(add_self, 10, 20) == 30
assert types.FunctionType.__repr__(add_self).startswith("<function add_self at ")
cloned_fn = types.FunctionType.__new__(types.FunctionType, add_self.__code__, globals())
assert cloned_fn(2, 3) == 5
show("FunctionType.__get__.wrong", lambda: types.FunctionType.__get__(123, 1, int))
show("FunctionType.__call__.wrong", lambda: types.FunctionType.__call__(123))

print("FUNCTION_OK")


# ============================================================================
# 3. types.MethodType
# ============================================================================
METH_MEMBERS = ("__func__", "__self__")
METH_GETSETS = ("__doc__",)
METH_SLOTS = (
    "__call__",
    "__delattr__",
    "__eq__",
    "__ge__",
    "__getattribute__",
    "__gt__",
    "__hash__",
    "__le__",
    "__lt__",
    "__ne__",
    "__repr__",
    "__setattr__",
)

for attr in METH_MEMBERS:
    check_descriptor_meta(types.MethodType, attr, "member_descriptor")
for attr in METH_GETSETS:
    check_descriptor_meta(types.MethodType, attr, "getset_descriptor")
for attr in METH_SLOTS:
    check_callable_meta(types.MethodType, attr, "wrapper_descriptor")
check_callable_meta(types.MethodType, "__reduce__", "method_descriptor")
assert type(vars(types.MethodType)["__new__"]).__name__ == "builtin_function_or_method"
assert not hasattr(types.MethodType, "__get__")


class Box:
    def __init__(self, v):
        self.v = v

    def plus(self, delta):
        """plus doc"""
        return self.v + delta

    @classmethod
    def make(cls, v):
        return cls(v)


box = Box(10)
bm = box.plus
assert vars(types.MethodType)["__func__"].__get__(bm, types.MethodType) is Box.plus
assert vars(types.MethodType)["__self__"].__get__(bm, types.MethodType) is box
assert vars(types.MethodType)["__doc__"].__get__(bm, types.MethodType) == "plus doc"
assert types.MethodType.__call__(bm, 5) == 15
assert types.MethodType.__repr__(bm).startswith("<bound method Box.plus of ")
assert types.MethodType.__hash__(bm) == hash(bm)
assert types.MethodType.__eq__(bm, box.plus) is True
assert types.MethodType.__ne__(bm, box.plus) is False
assert types.MethodType.__lt__(bm, box.plus) is NotImplemented
assert types.MethodType.__le__(bm, box.plus) is NotImplemented
assert types.MethodType.__gt__(bm, box.plus) is NotImplemented
assert types.MethodType.__ge__(bm, box.plus) is NotImplemented
assert types.MethodType.__getattribute__(bm, "__name__") == "plus"
assert types.MethodType.__reduce__(bm) == (getattr, (box, "plus"))
assert bm.__reduce__() == (getattr, (box, "plus"))
assert types.MethodType.__new__(types.MethodType, Box.plus, box) == bm
show("MethodType.__setattr__", lambda: types.MethodType.__setattr__(bm, "x", 1))
show("MethodType.__delattr__", lambda: types.MethodType.__delattr__(bm, "x"))
show("MethodType.__func__.set", lambda: vars(types.MethodType)["__func__"].__set__(bm, Box.plus))
show("MethodType.__call__.wrong", lambda: types.MethodType.__call__(123))

# ClassBoundMethod and arbitrary-receiver MethodType
cbm = Box.make
assert vars(types.MethodType)["__self__"].__get__(cbm, types.MethodType) is Box
assert types.MethodType.__call__(cbm, 7).v == 7
any_m = types.MethodType(add_self, 40)
assert vars(types.MethodType)["__func__"].__get__(any_m, types.MethodType) is add_self
assert vars(types.MethodType)["__self__"].__get__(any_m, types.MethodType) == 40
assert types.MethodType.__call__(any_m, 2) == 42

print("METHOD_OK")


# ============================================================================
# 4. property, classmethod, staticmethod, super
# ============================================================================
for attr in ("fget", "fset", "fdel", "__doc__"):
    check_descriptor_meta(property, attr, "member_descriptor")
check_descriptor_meta(property, "__isabstractmethod__", "getset_descriptor")
for attr in ("getter", "setter", "deleter", "__set_name__"):
    check_callable_meta(property, attr, "method_descriptor")
for attr in ("__get__", "__set__", "__delete__", "__init__", "__getattribute__"):
    check_callable_meta(property, attr, "wrapper_descriptor")


def p_get(self):
    return self._x


def p_set(self, v):
    self._x = v


def p_del(self):
    del self._x


prop = property(p_get)
prop2 = property.setter(prop, p_set)
prop3 = property.deleter(prop2, p_del)
assert property.fget.__get__(prop3, property) is p_get
assert property.fset.__get__(prop3, property) is p_set
assert property.fdel.__get__(prop3, property) is p_del
assert property.__isabstractmethod__.__get__(prop3, property) is False


class PropHolder:
    x = prop3


ph = PropHolder()
property.__set__(prop3, ph, 99)
assert property.__get__(prop3, ph, PropHolder) == 99
property.__delete__(prop3, ph)
assert not hasattr(ph, "_x")

# staticmethod & classmethod (both UserFunction and non-function callables)
for cls in (staticmethod, classmethod):
    for attr in ("__func__", "__wrapped__"):
        check_descriptor_meta(cls, attr, "member_descriptor")
    for attr in ("__dict__", "__isabstractmethod__"):
        check_descriptor_meta(cls, attr, "getset_descriptor")
    for attr in ("__get__", "__init__", "__repr__"):
        check_callable_meta(cls, attr, "wrapper_descriptor")
check_callable_meta(staticmethod, "__call__", "wrapper_descriptor")
assert "__call__" not in vars(classmethod)


def sample_fn(x):
    return x * 2


sm_fn = staticmethod(sample_fn)
cm_fn = classmethod(sample_fn)
assert sm_fn.__func__ is sample_fn and sm_fn.__wrapped__ is sample_fn
assert cm_fn.__func__ is sample_fn and cm_fn.__wrapped__ is sample_fn
assert staticmethod.__func__.__get__(sm_fn, staticmethod) is sample_fn
assert staticmethod.__wrapped__.__get__(sm_fn, staticmethod) is sample_fn
assert classmethod.__func__.__get__(cm_fn, classmethod) is sample_fn
assert classmethod.__wrapped__.__get__(cm_fn, classmethod) is sample_fn
assert vars(staticmethod)["__dict__"].__get__(sm_fn, staticmethod) is sm_fn.__dict__
assert vars(classmethod)["__dict__"].__get__(cm_fn, classmethod) is cm_fn.__dict__
assert staticmethod.__call__(sm_fn, 6) == 12
assert staticmethod.__get__(sm_fn, None, Box) is sample_fn
assert classmethod.__get__(cm_fn, None, Box).__self__ is Box

sm_len = staticmethod(len)
cm_len = classmethod(len)
assert sm_len.__func__ is len and sm_len.__wrapped__ is len
assert cm_len.__func__ is len and cm_len.__wrapped__ is len
assert sm_len.__dict__["__name__"] == "len"
assert cm_len.__dict__["__name__"] == "len"
assert vars(staticmethod)["__dict__"].__get__(sm_len, staticmethod) is sm_len.__dict__
assert vars(classmethod)["__dict__"].__get__(cm_len, classmethod) is cm_len.__dict__
sm_len.tag = "ok"
assert sm_len.tag == "ok" and sm_len.__dict__["tag"] == "ok"
del sm_len.tag
assert not hasattr(sm_len, "tag")

# super
for attr in ("__thisclass__", "__self__", "__self_class__"):
    check_descriptor_meta(super, attr, "member_descriptor")
for attr in ("__get__", "__getattribute__", "__init__", "__repr__"):
    check_callable_meta(super, attr, "wrapper_descriptor")


class Base:
    def hi(self):
        return "base"


class Child(Base):
    def hi(self):
        return "child"


ch = Child()
sup = super(Child, ch)
assert super.__thisclass__.__get__(sup, super) is Child
assert super.__self__.__get__(sup, super) is ch
assert super.__self_class__.__get__(sup, super) is Child
assert super.__getattribute__(sup, "hi")() == "base"
ub_sup = super(Child)
assert super.__get__(ub_sup, ch, Child).__self__ is ch

print("DESCRIPTORS_BUILTIN_OK")


# ============================================================================
# 5. Descriptor types (method / member / getset / wrapper / classmethod)
# ============================================================================
for cls, has_sig, has_call, has_set_del, has_reduce in (
    (types.MethodDescriptorType, True, True, False, True),
    (types.MemberDescriptorType, False, False, True, True),
    (types.GetSetDescriptorType, False, False, True, False),
    (types.WrapperDescriptorType, True, True, False, True),
    (types.ClassMethodDescriptorType, True, True, False, False),
):
    for attr in ("__objclass__", "__name__"):
        check_descriptor_meta(cls, attr, "member_descriptor")
    for attr in ("__doc__", "__qualname__"):
        check_descriptor_meta(cls, attr, "getset_descriptor")
    if has_sig:
        check_descriptor_meta(cls, "__text_signature__", "getset_descriptor")
    for attr in ("__repr__", "__getattribute__", "__get__"):
        check_callable_meta(cls, attr, "wrapper_descriptor")
    if has_call:
        check_callable_meta(cls, "__call__", "wrapper_descriptor")
    if has_set_del:
        for attr in ("__set__", "__delete__"):
            check_callable_meta(cls, attr, "wrapper_descriptor")
    if has_reduce:
        check_callable_meta(cls, "__reduce__", "method_descriptor")


class Slotted:
    __slots__ = ("val",)


sl = Slotted()
md = str.upper
memd = Slotted.val
gsd = vars(type)["__name__"]
wd = int.__add__
cmd = vars(dict)["fromkeys"]

# MethodDescriptorType
assert types.MethodDescriptorType.__objclass__.__get__(md, types.MethodDescriptorType) is str
assert vars(types.MethodDescriptorType)["__name__"].__get__(md, types.MethodDescriptorType) == "upper"
assert vars(types.MethodDescriptorType)["__qualname__"].__get__(md, types.MethodDescriptorType) == "str.upper"
assert types.MethodDescriptorType.__get__(md, "hi", str)() == "HI"
assert types.MethodDescriptorType.__call__(md, "hi") == "HI"
assert types.MethodDescriptorType.__reduce__(md) == (getattr, (str, "upper"))
assert md.__reduce__() == (getattr, (str, "upper"))
assert types.MethodDescriptorType.__repr__(md) == "<method 'upper' of 'str' objects>"
assert types.MethodDescriptorType.__getattribute__(md, "__name__") == "upper"

# Also UnboundMethodDescriptor (OrderedDict.clear) and numeric method_descriptor (int.conjugate)
od_clear = collections.OrderedDict.clear
assert types.MethodDescriptorType.__objclass__.__get__(od_clear, types.MethodDescriptorType) is collections.OrderedDict
assert types.MethodDescriptorType.__reduce__(od_clear) == (getattr, (collections.OrderedDict, "clear"))
int_conj = int.conjugate
assert types.MethodDescriptorType.__objclass__.__get__(int_conj, types.MethodDescriptorType) is int
assert types.MethodDescriptorType.__get__(int_conj, 5, int)() == 5

# MemberDescriptorType
assert types.MemberDescriptorType.__objclass__.__get__(memd, types.MemberDescriptorType) is Slotted
assert vars(types.MemberDescriptorType)["__name__"].__get__(memd, types.MemberDescriptorType) == "val"
assert vars(types.MemberDescriptorType)["__qualname__"].__get__(memd, types.MemberDescriptorType) == "Slotted.val"
types.MemberDescriptorType.__set__(memd, sl, 42)
assert types.MemberDescriptorType.__get__(memd, sl, Slotted) == 42
types.MemberDescriptorType.__delete__(memd, sl)
show("Slotted.val.unset", lambda: types.MemberDescriptorType.__get__(memd, sl, Slotted))
assert types.MemberDescriptorType.__reduce__(memd) == (getattr, (Slotted, "val"))
assert memd.__reduce__() == (getattr, (Slotted, "val"))
assert types.MemberDescriptorType.__reduce__(property.fget) == (getattr, (property, "fget"))

# GetSetDescriptorType
assert types.GetSetDescriptorType.__objclass__.__get__(gsd, types.GetSetDescriptorType) is type
assert vars(types.GetSetDescriptorType)["__name__"].__get__(gsd, types.GetSetDescriptorType) == "__name__"
assert types.GetSetDescriptorType.__get__(gsd, int, type) == "int"
assert types.GetSetDescriptorType.__get__(int.real, 7, int) == 7
assert int.real.__objclass__ is int
show("int.real.set", lambda: types.GetSetDescriptorType.__set__(int.real, 7, 8))
show("int.real.del", lambda: types.GetSetDescriptorType.__delete__(int.real, 7))

# WrapperDescriptorType
assert types.WrapperDescriptorType.__objclass__.__get__(wd, types.WrapperDescriptorType) is int
assert vars(types.WrapperDescriptorType)["__name__"].__get__(wd, types.WrapperDescriptorType) == "__add__"
assert types.WrapperDescriptorType.__get__(wd, 3, int)(4) == 7
assert types.WrapperDescriptorType.__call__(wd, 3, 4) == 7
assert types.WrapperDescriptorType.__reduce__(wd) == (getattr, (int, "__add__"))
assert wd.__reduce__() == (getattr, (int, "__add__"))

# ClassMethodDescriptorType
assert types.ClassMethodDescriptorType.__objclass__.__get__(cmd, types.ClassMethodDescriptorType) is dict
assert vars(types.ClassMethodDescriptorType)["__name__"].__get__(cmd, types.ClassMethodDescriptorType) == "fromkeys"
assert types.ClassMethodDescriptorType.__get__(cmd, None, dict)(["a", "b"], 1) == {"a": 1, "b": 1}
assert types.ClassMethodDescriptorType.__call__(cmd, dict, ["a"], 2) == {"a": 2}

# Wrong receivers across all 5 descriptor types
show("md.wrong", lambda: types.MethodDescriptorType.__get__(123, "a", str))
show("memd.wrong", lambda: types.MemberDescriptorType.__get__(123, sl, Slotted))
show("gsd.wrong", lambda: types.GetSetDescriptorType.__get__(123, int, type))
show("wd.wrong", lambda: types.WrapperDescriptorType.__get__(123, 1, int))
show("cmd.wrong", lambda: types.ClassMethodDescriptorType.__get__(123, None, dict))

print("DESCRIPTOR_TYPES_OK")


# ============================================================================
# 6. types.GenericAlias
# ============================================================================
GA_MEMBERS = ("__args__", "__origin__", "__unpacked__")
GA_GETSETS = ("__parameters__", "__typing_unpacked_tuple_args__")
GA_METHODS = ("__dir__", "__instancecheck__", "__mro_entries__", "__reduce__", "__subclasscheck__")
GA_SLOTS = (
    "__call__",
    "__eq__",
    "__ge__",
    "__getattribute__",
    "__getitem__",
    "__gt__",
    "__hash__",
    "__iter__",
    "__le__",
    "__lt__",
    "__ne__",
    "__or__",
    "__repr__",
    "__ror__",
)

for attr in GA_MEMBERS:
    check_descriptor_meta(types.GenericAlias, attr, "member_descriptor")
for attr in GA_GETSETS:
    check_descriptor_meta(types.GenericAlias, attr, "getset_descriptor")
for attr in GA_METHODS:
    check_callable_meta(types.GenericAlias, attr, "method_descriptor")
for attr in GA_SLOTS:
    check_callable_meta(types.GenericAlias, attr, "wrapper_descriptor")
assert type(vars(types.GenericAlias)["__new__"]).__name__ == "builtin_function_or_method"

ga = list[int]
assert types.GenericAlias.__origin__.__get__(ga, types.GenericAlias) is list
assert types.GenericAlias.__args__.__get__(ga, types.GenericAlias) == (int,)
assert types.GenericAlias.__parameters__.__get__(ga, types.GenericAlias) == ()
assert types.GenericAlias.__unpacked__.__get__(ga, types.GenericAlias) is False
assert types.GenericAlias.__typing_unpacked_tuple_args__.__get__(ga, types.GenericAlias) is None
assert ga.__unpacked__ is False
assert ga.__typing_unpacked_tuple_args__ is None
assert types.GenericAlias.__mro_entries__(ga, (ga,)) == (list,)
assert types.GenericAlias.__or__(ga, str) == (list[int] | str)
assert types.GenericAlias.__ror__(ga, str) == (str | list[int])
assert types.GenericAlias.__call__(ga, (1, 2)) == [1, 2]
assert types.GenericAlias.__repr__(ga) == "list[int]"
assert types.GenericAlias.__hash__(ga) == hash(ga)
assert types.GenericAlias.__eq__(ga, list[int]) is True
assert types.GenericAlias.__ne__(ga, list[str]) is True
assert types.GenericAlias.__lt__(ga, list[str]) is NotImplemented
assert types.GenericAlias.__getattribute__(ga, "__origin__") is list
assert types.GenericAlias.__getattribute__(ga, "append") is list.append
assert types.GenericAlias.__reduce__(ga) == (types.GenericAlias, (list, (int,)))
assert ga.__reduce__() == (types.GenericAlias, (list, (int,)))
assert "append" in types.GenericAlias.__dir__(ga) and "__origin__" in types.GenericAlias.__dir__(ga)
assert types.GenericAlias.__new__(types.GenericAlias, list, int) == list[int]

T = typing.TypeVar("T")
ga_t = list[T]
assert types.GenericAlias.__parameters__.__get__(ga_t, types.GenericAlias) == (T,)
assert types.GenericAlias.__getitem__(ga_t, int) == list[int]

# Unpacked GenericAlias (PEP 646)
unpacked_list = next(types.GenericAlias.__iter__(ga))
assert unpacked_list.__unpacked__ is True
assert unpacked_list.__typing_unpacked_tuple_args__ is None
assert repr(unpacked_list) == "*list[int]"
assert unpacked_list != ga
unpacked_tuple = next(iter(tuple[int, str]))
assert unpacked_tuple.__unpacked__ is True
assert unpacked_tuple.__typing_unpacked_tuple_args__ == (int, str)
assert repr(unpacked_tuple) == "*tuple[int, str]"
red_fn, red_args = unpacked_tuple.__reduce__()
assert red_fn is next and next(red_args[0]) == unpacked_tuple

show("ga.__instancecheck__", lambda: types.GenericAlias.__instancecheck__(ga, [1]))
show("ga.__subclasscheck__", lambda: types.GenericAlias.__subclasscheck__(ga, list))
show("ga.__origin__.set", lambda: types.GenericAlias.__origin__.__set__(ga, dict))
show("ga.__mro_entries__.wrong", lambda: types.GenericAlias.__mro_entries__(123, ()))

print("GENERIC_ALIAS_OK")


# ============================================================================
# 7. types.UnionType
# ============================================================================
check_descriptor_meta(types.UnionType, "__args__", "member_descriptor")
check_descriptor_meta(types.UnionType, "__parameters__", "getset_descriptor")
for attr in (
    "__eq__",
    "__ge__",
    "__getattribute__",
    "__getitem__",
    "__gt__",
    "__hash__",
    "__le__",
    "__lt__",
    "__ne__",
    "__or__",
    "__repr__",
    "__ror__",
):
    check_callable_meta(types.UnionType, attr, "wrapper_descriptor")

u = int | str
assert types.UnionType.__args__.__get__(u, types.UnionType) == (int, str)
assert types.UnionType.__parameters__.__get__(u, types.UnionType) == ()
assert types.UnionType.__parameters__.__get__(list[T] | int, types.UnionType) == (T,)
assert types.UnionType.__repr__(u) == "int | str"
assert types.UnionType.__hash__(u) == hash(str | int)
assert types.UnionType.__eq__(u, str | int) is True
assert types.UnionType.__ne__(u, int | float) is True
assert types.UnionType.__lt__(u, int | float) is NotImplemented
assert types.UnionType.__le__(u, int | float) is NotImplemented
assert types.UnionType.__gt__(u, int | float) is NotImplemented
assert types.UnionType.__ge__(u, int | float) is NotImplemented
assert types.UnionType.__or__(u, float) == (int | str | float)
assert types.UnionType.__ror__(u, float) == (float | int | str)
assert types.UnionType.__getattribute__(u, "__args__") == (int, str)
assert types.UnionType.__getitem__(list[T] | int, str) == (list[str] | int)
show("UnionType.__args__.set", lambda: types.UnionType.__args__.__set__(u, (int,)))
show("UnionType.__repr__.wrong", lambda: types.UnionType.__repr__(123))

print("UNION_TYPE_OK")
print("ALL_3881_PASSED")
