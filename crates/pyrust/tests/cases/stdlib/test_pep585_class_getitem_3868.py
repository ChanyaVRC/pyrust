"""CPython 3.12.3 parity: PEP 585 `__class_getitem__` across 16 builtin and
stdlib classes (ChanyaVRC/pyrust#3868, U18)."""

import ctypes
import functools
import itertools
import multiprocessing
import multiprocessing.dummy
import multiprocessing.managers
import multiprocessing.pool
import multiprocessing.queues
import multiprocessing.shared_memory
import os
import types

ALL_TARGETS = [
    ("enumerate", enumerate),
    ("BaseExceptionGroup", BaseExceptionGroup),
    ("ExceptionGroup", ExceptionGroup),
    ("itertools.chain", itertools.chain),
    ("functools.cached_property", functools.cached_property),
    ("os.DirEntry", os.DirEntry),
    ("types.AsyncGeneratorType", types.AsyncGeneratorType),
    ("ctypes.Array", ctypes.Array),
    ("ctypes.LibraryLoader", ctypes.LibraryLoader),
    ("multiprocessing.queues.Queue", multiprocessing.queues.Queue),
    ("multiprocessing.queues.JoinableQueue", multiprocessing.queues.JoinableQueue),
    ("multiprocessing.queues.SimpleQueue", multiprocessing.queues.SimpleQueue),
    ("multiprocessing.pool.ApplyResult", multiprocessing.pool.ApplyResult),
    ("multiprocessing.pool.AsyncResult", multiprocessing.pool.AsyncResult),
    ("multiprocessing.pool.MapResult", multiprocessing.pool.MapResult),
    ("multiprocessing.managers.ValueProxy", multiprocessing.managers.ValueProxy),
    ("multiprocessing.shared_memory.ShareableList", multiprocessing.shared_memory.ShareableList),
    ("multiprocessing.dummy.dict", multiprocessing.dummy.dict),
    ("multiprocessing.dummy.list", multiprocessing.dummy.list),
]

# 1. Core GenericAlias properties for every target + inherited siblings
for name, cls in ALL_TARGETS:
    assert hasattr(cls, "__class_getitem__"), name
    ga1 = cls[int]
    ga2 = cls[int, str]
    ga0 = cls[()]
    direct = cls.__class_getitem__(int)
    direct_multi = cls.__class_getitem__((int, str))
    assert isinstance(ga1, types.GenericAlias), (name, ga1)
    assert isinstance(ga2, types.GenericAlias), (name, ga2)
    assert isinstance(ga0, types.GenericAlias), (name, ga0)
    assert ga1.__origin__ is cls, (name, ga1.__origin__)
    assert ga2.__origin__ is cls, (name, ga2.__origin__)
    assert ga1.__args__ == (int,), (name, ga1.__args__)
    assert ga2.__args__ == (int, str), (name, ga2.__args__)
    assert ga0.__args__ == (), (name, ga0.__args__)
    assert ga1 == direct, (name, ga1, direct)
    assert ga2 == direct_multi, (name, ga2, direct_multi)
    assert ga1 != cls[str], name
    assert hash(ga1) == hash(direct), name
    print(f"ok:{name}", ga1.__args__, ga2.__args__, ga0.__args__)

# 2. Repr parity (excluding platform-prefixed os.DirEntry module name)
for name, cls in ALL_TARGETS:
    if cls is os.DirEntry:
        continue
    print(f"repr:{name}", repr(cls[int]), repr(cls[int, str]))

# 3. Ownership and descriptor kind parity
C_LEVEL_OWN = [
    ("enumerate", enumerate),
    ("BaseExceptionGroup", BaseExceptionGroup),
    ("itertools.chain", itertools.chain),
    ("os.DirEntry", os.DirEntry),
    ("types.AsyncGeneratorType", types.AsyncGeneratorType),
    ("ctypes.Array", ctypes.Array),
]
for name, cls in C_LEVEL_OWN:
    assert "__class_getitem__" in cls.__dict__, name
    raw = cls.__dict__["__class_getitem__"]
    bound = getattr(cls, "__class_getitem__")
    print(f"c_desc:{name}", type(raw).__name__, type(bound).__name__)

PURE_PY_OWN = [
    ("functools.cached_property", functools.cached_property),
    ("ctypes.LibraryLoader", ctypes.LibraryLoader),
    ("multiprocessing.queues.Queue", multiprocessing.queues.Queue),
    ("multiprocessing.queues.SimpleQueue", multiprocessing.queues.SimpleQueue),
    ("multiprocessing.pool.ApplyResult", multiprocessing.pool.ApplyResult),
    ("multiprocessing.managers.ValueProxy", multiprocessing.managers.ValueProxy),
    ("multiprocessing.shared_memory.ShareableList", multiprocessing.shared_memory.ShareableList),
]
for name, cls in PURE_PY_OWN:
    assert "__class_getitem__" in cls.__dict__, name
    raw = cls.__dict__["__class_getitem__"]
    bound = getattr(cls, "__class_getitem__")
    print(f"py_desc:{name}", type(raw).__name__, raw.__func__ is types.GenericAlias, type(bound).__name__)

# Inherited classes do not duplicate __class_getitem__ in their own __dict__
for name, cls in [
    ("ExceptionGroup", ExceptionGroup),
    ("JoinableQueue", multiprocessing.queues.JoinableQueue),
    ("MapResult", multiprocessing.pool.MapResult),
]:
    print(f"inherited:{name}", "__class_getitem__" in cls.__dict__)

# 4. Exact error messages on direct __class_getitem__ arity/kwarg misuse
for name, cls in C_LEVEL_OWN + [("ExceptionGroup", ExceptionGroup)] + PURE_PY_OWN:
    for label, call in [
        ("0", lambda c=cls: c.__class_getitem__()),
        ("2", lambda c=cls: c.__class_getitem__(int, str)),
        ("kw", lambda c=cls: c.__class_getitem__(item=int)),
    ]:
        try:
            call()
            print(f"err:{name}:{label}", "NO_ERROR")
        except TypeError as exc:
            print(f"err:{name}:{label}", str(exc))

# 5. Identity checks matching CPython 3.12.3
print("dummy.dict is dict:", multiprocessing.dummy.dict is dict)
print("dummy.list is list:", multiprocessing.dummy.list is list)
print("ApplyResult is AsyncResult:", multiprocessing.pool.ApplyResult is multiprocessing.pool.AsyncResult)

# 6. Subclass inheritance (both built-in derived classes and user subclasses)
arr_cls = ctypes.c_int * 3
arr_ga = arr_cls[int]
print("ctypes_array_sub:", isinstance(arr_ga, types.GenericAlias), arr_ga.__origin__ is arr_cls, arr_ga.__args__)

for name, cls in [
    ("enumerate", enumerate),
    ("BaseExceptionGroup", BaseExceptionGroup),
    ("ExceptionGroup", ExceptionGroup),
    ("itertools.chain", itertools.chain),
    ("functools.cached_property", functools.cached_property),
    ("ctypes.LibraryLoader", ctypes.LibraryLoader),
    ("multiprocessing.queues.Queue", multiprocessing.queues.Queue),
    ("multiprocessing.queues.SimpleQueue", multiprocessing.queues.SimpleQueue),
    ("multiprocessing.pool.ApplyResult", multiprocessing.pool.ApplyResult),
    ("multiprocessing.managers.ValueProxy", multiprocessing.managers.ValueProxy),
    ("multiprocessing.shared_memory.ShareableList", multiprocessing.shared_memory.ShareableList),
    ("multiprocessing.dummy.dict", multiprocessing.dummy.dict),
    ("multiprocessing.dummy.list", multiprocessing.dummy.list),
]:
    class Sub(cls):
        pass

    sub_ga = Sub[int]
    sub_ga2 = Sub[int, str]
    print(f"sub:{name}", isinstance(sub_ga, types.GenericAlias), sub_ga.__origin__ is Sub, sub_ga.__args__, sub_ga2.__args__)

# 7. Instantiation through GenericAlias where constructible
print("call:enumerate", list(enumerate[str](["a", "b"])))
print("call:BaseExceptionGroup", repr(BaseExceptionGroup[ValueError]("msg", [ValueError(1)])))
print("call:ExceptionGroup", repr(ExceptionGroup[ValueError]("msg", [ValueError(1)])))
print("call:chain", list(itertools.chain[int]([1, 2], [3])))
cp_inst = functools.cached_property[int](lambda self: 42)
print("call:cached_property", type(cp_inst) is functools.cached_property)
ll_inst = ctypes.LibraryLoader[ctypes.CDLL](ctypes.CDLL)
print("call:LibraryLoader", type(ll_inst) is ctypes.LibraryLoader)
print("call:dummy.dict", multiprocessing.dummy.dict[str, int](a=1, b=2))
print("call:dummy.list", multiprocessing.dummy.list[int]([10, 20]))
ctx = multiprocessing.get_context()
q_inst = multiprocessing.queues.Queue[int](ctx=ctx)
print("call:mp.Queue", type(q_inst) is multiprocessing.queues.Queue)
q_inst.close()
sq_inst = multiprocessing.queues.SimpleQueue[int](ctx=ctx)
print("call:mp.SimpleQueue", type(sq_inst) is multiprocessing.queues.SimpleQueue)
sq_inst.close()
