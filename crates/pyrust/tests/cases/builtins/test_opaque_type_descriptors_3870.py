# Issue #3870 (U16b): CPython 3.12.3 parity for class-level descriptors and
# unbound methods on memoryview, CodeType, FrameType, TracebackType,
# GeneratorType, CoroutineType, AsyncGeneratorType, and CellType.

import asyncio
import collections.abc as abc
import inspect
import sys
import types


def show(label, fn):
    try:
        res = fn()
    except Exception as exc:
        print(label, "ERR", type(exc).__name__, exc)
    else:
        print(label, "OK", repr(res))


def check_descriptor_meta(cls, attr, expected_kind, via_vars=False):
    d = vars(cls)[attr] if via_vars else getattr(cls, attr)
    assert vars(cls)[attr] is d, (cls, attr)
    expected_type = (
        types.GetSetDescriptorType
        if expected_kind == "getset_descriptor"
        else types.MemberDescriptorType
    )
    print(
        f"META {cls.__name__}.{attr}",
        type(d).__name__,
        type(d) is expected_type,
        repr(d),
        d.__name__,
        d.__qualname__,
        d.__objclass__ is cls,
        repr(d.__doc__),
        inspect.isgetsetdescriptor(d),
        inspect.ismemberdescriptor(d),
        inspect.isdatadescriptor(d),
        d.__get__(None, cls) is d,
        d.__get__(None, object) is d,
        hash(d) == hash(vars(cls)[attr]),
        d == vars(cls)[attr],
    )
    show(f"{cls.__name__}.{attr}.get(None)", lambda: d.__get__(None))
    show(f"{cls.__name__}.{attr}.get(None, None)", lambda: d.__get__(None, None))
    show(f"{cls.__name__}.{attr}.get()", lambda: d.__get__())
    show(f"{cls.__name__}.{attr}.get(1,2,3)", lambda: d.__get__(1, 2, 3))
    show(f"{cls.__name__}.{attr}.get(kw)", lambda: d.__get__(None, owner=cls))
    show(f"{cls.__name__}.{attr}.get(wrong)", lambda: d.__get__(object()))
    show(f"{cls.__name__}.{attr}.set(wrong)", lambda: d.__set__(object(), 1))
    show(f"{cls.__name__}.{attr}.del(wrong)", lambda: d.__delete__(object()))


def check_callable_meta(cls, attr, expected_kind):
    d = getattr(cls, attr)
    assert vars(cls)[attr] is d, (cls, attr)
    print(
        f"CALL {cls.__name__}.{attr}",
        type(d).__name__,
        repr(d),
        d.__name__,
        d.__qualname__,
        d.__objclass__ is cls,
        d.__get__(None, cls) is d,
    )
    show(f"{cls.__name__}.{attr}.get(wrong)", lambda: d.__get__(123))


# ============================================================================
# 1. memoryview
# ============================================================================
MV_GETSETS = (
    "obj",
    "nbytes",
    "readonly",
    "itemsize",
    "format",
    "ndim",
    "shape",
    "strides",
    "suboffsets",
    "c_contiguous",
    "f_contiguous",
    "contiguous",
)
for attr in MV_GETSETS:
    check_descriptor_meta(memoryview, attr, "getset_descriptor")

MV_METHODS = (
    "release",
    "tobytes",
    "hex",
    "tolist",
    "cast",
    "toreadonly",
    "__enter__",
    "__exit__",
)
for attr in MV_METHODS:
    check_callable_meta(memoryview, attr, "method_descriptor")

MV_SLOTS = (
    "__repr__",
    "__hash__",
    "__getattribute__",
    "__lt__",
    "__le__",
    "__eq__",
    "__ne__",
    "__gt__",
    "__ge__",
    "__iter__",
    "__buffer__",
    "__release_buffer__",
    "__len__",
    "__getitem__",
    "__setitem__",
    "__delitem__",
)
for attr in MV_SLOTS:
    check_callable_meta(memoryview, attr, "wrapper_descriptor")

m = memoryview(b"abcd")
ba = bytearray(b"abcd")
mv_rw = memoryview(ba)

print(
    "mv.getsets",
    memoryview.obj.__get__(m),
    memoryview.nbytes.__get__(m),
    memoryview.readonly.__get__(m),
    memoryview.readonly.__get__(mv_rw),
    memoryview.itemsize.__get__(m),
    memoryview.format.__get__(m),
    memoryview.ndim.__get__(m),
    memoryview.shape.__get__(m),
    memoryview.strides.__get__(m),
    memoryview.suboffsets.__get__(m),
    memoryview.c_contiguous.__get__(m),
    memoryview.f_contiguous.__get__(m),
    memoryview.contiguous.__get__(m),
)
for attr in ("obj", "nbytes", "readonly", "format"):
    d = getattr(memoryview, attr)
    show(f"mv.{attr}.set", lambda d=d: d.__set__(m, 1))
    show(f"mv.{attr}.del", lambda d=d: d.__delete__(m))
    show(f"m.{attr}=1", lambda attr=attr: setattr(m, attr, 1))
    show(f"del m.{attr}", lambda attr=attr: delattr(m, attr))

print("mv.tobytes", memoryview.tobytes(m), memoryview.tobytes(m, "A"), memoryview.tobytes.__get__(m)())
print("mv.tolist", memoryview.tolist(m), memoryview.tolist.__get__(m)())
print("mv.hex", memoryview.hex(m), memoryview.hex(m, ":"))
print("mv.cast", memoryview.cast(m, "B").tolist(), memoryview.cast(m, "H").tolist())
print("mv.toreadonly", memoryview.toreadonly(mv_rw).readonly)
print("mv.len", memoryview.__len__(m), memoryview.__len__.__get__(m)())
print("mv.getitem", memoryview.__getitem__(m, 1), memoryview.__getitem__(m, slice(1, 3)).tobytes())
memoryview.__setitem__(mv_rw, 0, 65)
print("mv.setitem", bytes(ba))
show("mv.delitem", lambda: memoryview.__delitem__(mv_rw, 0))
print("mv.iter", list(memoryview.__iter__(m)))
print(
    "mv.cmp",
    memoryview.__eq__(m, b"abcd"),
    memoryview.__eq__(m, bytearray(b"abcd")),
    memoryview.__eq__(m, 123),
    memoryview.__ne__(m, b"abcd"),
    memoryview.__ne__(m, 123),
    memoryview.__lt__(m, m),
    memoryview.__le__(m, b"abcd"),
    memoryview.__gt__(m, 123),
    memoryview.__ge__(m, m),
)
print("mv.repr", memoryview.__repr__(m).startswith("<memory at 0x"))
print("mv.hash", type(memoryview.__hash__(m)).__name__)
print("mv.getattribute", memoryview.__getattribute__(m, "nbytes"))
print("mv.enter", memoryview.__enter__(m) is m)
mv_buf = memoryview.__buffer__(m, 0)
print("mv.buffer", isinstance(mv_buf, memoryview), mv_buf.tobytes())
print("mv.release_buffer", memoryview.__release_buffer__(m, mv_buf))
mv_buf.release()
print("mv.exit", memoryview.__exit__(mv_rw, None, None, None))
show("mv.released.obj", lambda: memoryview.obj.__get__(mv_rw))
show("mv.released.set", lambda: memoryview.obj.__set__(mv_rw, b"x"))

mv_rel = memoryview(b"xy")
print("mv.release", memoryview.release(mv_rel))
show("mv.release.tobytes", lambda: memoryview.tobytes(mv_rel))
show("mv.tobytes()", lambda: memoryview.tobytes())
show("mv.tobytes(wrong)", lambda: memoryview.tobytes(123))
show("mv.__len__()", lambda: memoryview.__len__())
show("mv.__len__(wrong)", lambda: memoryview.__len__(123))
show("mv.__enter__(wrong)", lambda: memoryview.__enter__(123))
show("mv.__buffer__(wrong)", lambda: memoryview.__buffer__(123, 0))
show("mv.__release_buffer__(wrong)", lambda: memoryview.__release_buffer__(123, m))

pub_mv_members = [(k, type(v).__name__) for k, v in inspect.getmembers(memoryview) if not k.startswith("_")]
print("inspect.getmembers(memoryview)", pub_mv_members)
for name in MV_GETSETS + MV_METHODS + MV_SLOTS:
    assert name in dir(memoryview) and hasattr(memoryview, name), name


# ============================================================================
# 2. types.CodeType
# ============================================================================
CODE_MEMBERS = (
    "co_argcount",
    "co_posonlyargcount",
    "co_kwonlyargcount",
    "co_stacksize",
    "co_flags",
    "co_nlocals",
    "co_consts",
    "co_names",
    "co_filename",
    "co_name",
    "co_qualname",
    "co_firstlineno",
    "co_linetable",
    "co_exceptiontable",
)
CODE_GETSETS = (
    "co_lnotab",
    "co_varnames",
    "co_cellvars",
    "co_freevars",
    "co_code",
)
for attr in CODE_MEMBERS:
    check_descriptor_meta(types.CodeType, attr, "member_descriptor")
for attr in CODE_GETSETS:
    check_descriptor_meta(types.CodeType, attr, "getset_descriptor")
for attr in ("__sizeof__", "co_lines", "co_positions", "replace"):
    check_callable_meta(types.CodeType, attr, "method_descriptor")
for attr in ("__repr__", "__hash__", "__getattribute__", "__lt__", "__le__", "__eq__", "__ne__", "__gt__", "__ge__"):
    check_callable_meta(types.CodeType, attr, "wrapper_descriptor")


def sample_fn(a, /, b, *, c=1):
    x = a + b + c
    return x


co = sample_fn.__code__
print(
    "code.fields",
    types.CodeType.co_name.__get__(co),
    types.CodeType.co_qualname.__get__(co),
    types.CodeType.co_argcount.__get__(co),
    types.CodeType.co_posonlyargcount.__get__(co),
    types.CodeType.co_kwonlyargcount.__get__(co),
    types.CodeType.co_varnames.__get__(co),
    types.CodeType.co_freevars.__get__(co),
    types.CodeType.co_cellvars.__get__(co),
    type(types.CodeType.co_code.__get__(co)).__name__,
    type(types.CodeType.co_linetable.__get__(co)).__name__,
    type(types.CodeType.co_exceptiontable.__get__(co)).__name__,
    type(types.CodeType.co_consts.__get__(co)).__name__,
    type(types.CodeType.co_names.__get__(co)).__name__,
    type(types.CodeType.co_firstlineno.__get__(co)).__name__,
    type(types.CodeType.co_flags.__get__(co)).__name__,
    type(types.CodeType.co_nlocals.__get__(co)).__name__,
    type(types.CodeType.co_stacksize.__get__(co)).__name__,
)
show("code.co_name.set", lambda: types.CodeType.co_name.__set__(co, "other"))
show("code.co_name.del", lambda: types.CodeType.co_name.__delete__(co))
show("co.co_name=x", lambda: setattr(co, "co_name", "other"))
show("code.co_varnames.set", lambda: types.CodeType.co_varnames.__set__(co, ()))
show("code.co_varnames.del", lambda: types.CodeType.co_varnames.__delete__(co))
show("co.co_varnames=()", lambda: setattr(co, "co_varnames", ()))

co2 = types.CodeType.replace(co, co_name="renamed")
print("code.replace", co2.co_name, types.CodeType.replace.__get__(co)(co_name="bound_name").co_name)
print("code.co_lines", len(list(types.CodeType.co_lines(co))) > 0)
print("code.co_positions", len(list(types.CodeType.co_positions(co))) > 0)
print(
    "code.cmp",
    types.CodeType.__eq__(co, co),
    types.CodeType.__eq__(co, co2),
    types.CodeType.__eq__(co, 123),
    types.CodeType.__ne__(co, co2),
    types.CodeType.__lt__(co, co),
    types.CodeType.__gt__(co, co2),
)
print("code.hash", type(types.CodeType.__hash__(co)).__name__)
print("code.repr", types.CodeType.__repr__(co).startswith("<code object sample_fn at 0x"))
print("code.sizeof", type(types.CodeType.__sizeof__(co)).__name__)
print("code.getattribute", types.CodeType.__getattribute__(co, "co_name"))
show("code.replace()", lambda: types.CodeType.replace())
show("code.replace(wrong)", lambda: types.CodeType.replace(123))
show("code.__new__(int)", lambda: types.CodeType.__new__(int))
show("code.__new__(CodeType)", lambda: types.CodeType.__new__(types.CodeType))
for name in CODE_MEMBERS + CODE_GETSETS + ("replace", "co_lines", "co_positions"):
    assert name in dir(types.CodeType) and hasattr(types.CodeType, name), name


# ============================================================================
# 3. types.FrameType
# ============================================================================
check_descriptor_meta(types.FrameType, "f_trace_lines", "member_descriptor")
FRAME_GETSETS = (
    "f_back",
    "f_locals",
    "f_lineno",
    "f_trace",
    "f_lasti",
    "f_globals",
    "f_builtins",
    "f_code",
    "f_trace_opcodes",
)
for attr in FRAME_GETSETS:
    check_descriptor_meta(types.FrameType, attr, "getset_descriptor")
for attr in ("clear", "__sizeof__"):
    check_callable_meta(types.FrameType, attr, "method_descriptor")
for attr in ("__repr__", "__getattribute__", "__setattr__", "__delattr__"):
    check_callable_meta(types.FrameType, attr, "wrapper_descriptor")


def make_inactive_frame():
    local_var = 42
    try:
        1 / 0
    except ZeroDivisionError as exc:
        return exc.__traceback__.tb_frame


fr = make_inactive_frame()
print(
    "frame.fields",
    types.FrameType.f_code.__get__(fr).co_name,
    type(types.FrameType.f_lineno.__get__(fr)).__name__,
    type(types.FrameType.f_lasti.__get__(fr)).__name__,
    types.FrameType.f_globals.__get__(fr) is globals(),
    isinstance(types.FrameType.f_builtins.__get__(fr), dict),
    types.FrameType.f_locals.__get__(fr).get("local_var"),
    types.FrameType.f_trace.__get__(fr),
    types.FrameType.f_trace_lines.__get__(fr),
    types.FrameType.f_trace_opcodes.__get__(fr),
)
types.FrameType.f_trace.__set__(fr, "marker")
print("frame.f_trace set", fr.f_trace)
types.FrameType.f_trace.__delete__(fr)
print("frame.f_trace del", fr.f_trace)
types.FrameType.f_trace_lines.__set__(fr, False)
print("frame.f_trace_lines set", fr.f_trace_lines)
show("frame.f_trace_lines set bad", lambda: types.FrameType.f_trace_lines.__set__(fr, 1))
show("frame.f_trace_lines del", lambda: types.FrameType.f_trace_lines.__delete__(fr))
types.FrameType.f_trace_opcodes.__set__(fr, True)
print("frame.f_trace_opcodes set", fr.f_trace_opcodes)
show("frame.f_trace_opcodes set bad", lambda: types.FrameType.f_trace_opcodes.__set__(fr, 1))
show("frame.f_lineno set str", lambda: types.FrameType.f_lineno.__set__(fr, "bad"))
show("frame.f_lineno set int", lambda: types.FrameType.f_lineno.__set__(fr, 1))
show("frame.f_lineno del", lambda: types.FrameType.f_lineno.__delete__(fr))
for ro in ("f_back", "f_locals", "f_lasti", "f_globals", "f_builtins", "f_code"):
    d = getattr(types.FrameType, ro)
    show(f"frame.{ro}.set", lambda d=d: d.__set__(fr, None))
    show(f"frame.{ro}.del", lambda d=d: d.__delete__(fr))
    show(f"fr.{ro}=None", lambda ro=ro: setattr(fr, ro, None))

types.FrameType.__setattr__(fr, "f_trace", "via_slot")
print("frame.__setattr__", fr.f_trace)
types.FrameType.__delattr__(fr, "f_trace")
print("frame.__delattr__", fr.f_trace)
print("frame.__getattribute__", types.FrameType.__getattribute__(fr, "f_code").co_name)
print("frame.__repr__", types.FrameType.__repr__(fr).startswith("<frame at 0x"))
print("frame.__sizeof__", type(types.FrameType.__sizeof__(fr)).__name__)
print("frame.clear", types.FrameType.clear(fr), fr.f_locals == {})
show("frame.clear()", lambda: types.FrameType.clear())
show("frame.clear(wrong)", lambda: types.FrameType.clear(123))
show("frame.__setattr__(wrong)", lambda: types.FrameType.__setattr__(123, "x", 1))
for name in ("f_trace_lines",) + FRAME_GETSETS + ("clear",):
    assert name in dir(types.FrameType) and hasattr(types.FrameType, name), name


# ============================================================================
# 4. types.TracebackType
# ============================================================================
for attr in ("tb_frame", "tb_lasti"):
    check_descriptor_meta(types.TracebackType, attr, "member_descriptor")
for attr in ("tb_next", "tb_lineno"):
    check_descriptor_meta(types.TracebackType, attr, "getset_descriptor")
check_callable_meta(types.TracebackType, "__getattribute__", "wrapper_descriptor")
check_callable_meta(types.TracebackType, "__dir__", "method_descriptor")

tb1 = types.TracebackType(None, fr, 0, 10)
tb2 = types.TracebackType.__new__(types.TracebackType, None, fr, 2, 20)
print(
    "tb.fields",
    types.TracebackType.tb_frame.__get__(tb1) is fr,
    types.TracebackType.tb_lasti.__get__(tb1),
    types.TracebackType.tb_lineno.__get__(tb1),
    types.TracebackType.tb_next.__get__(tb1),
    tb2.tb_lineno,
)
types.TracebackType.tb_next.__set__(tb1, tb2)
print("tb.next set", tb1.tb_next is tb2)
show("tb.next cycle", lambda: types.TracebackType.tb_next.__set__(tb2, tb1))
show("tb.next self cycle", lambda: types.TracebackType.tb_next.__set__(tb1, tb1))
types.TracebackType.tb_next.__set__(tb1, None)
print("tb.next reset", tb1.tb_next)
show("tb.next bad", lambda: types.TracebackType.tb_next.__set__(tb1, 123))
show("tb.next del", lambda: types.TracebackType.tb_next.__delete__(tb1))
show("tb.tb_next=123", lambda: setattr(tb1, "tb_next", 123))
show("del tb.tb_next", lambda: delattr(tb1, "tb_next"))
show("tb.tb_frame.set", lambda: types.TracebackType.tb_frame.__set__(tb1, fr))
show("tb.tb_lasti.set", lambda: types.TracebackType.tb_lasti.__set__(tb1, 1))
show("tb.tb_lineno.set", lambda: types.TracebackType.tb_lineno.__set__(tb1, 1))
print("tb.__dir__", types.TracebackType.__dir__(tb1), dir(tb1))
print("tb.__getattribute__", types.TracebackType.__getattribute__(tb1, "tb_lineno"))
show("tb.__dir__(wrong)", lambda: types.TracebackType.__dir__(123))
show("tb.__new__(int)", lambda: types.TracebackType.__new__(int))
for name in ("tb_frame", "tb_lasti", "tb_next", "tb_lineno", "__dir__"):
    assert name in dir(types.TracebackType) and hasattr(types.TracebackType, name), name


# ============================================================================
# 5. types.GeneratorType
# ============================================================================
for attr in ("__name__", "__qualname__"):
    check_descriptor_meta(types.GeneratorType, attr, "getset_descriptor", via_vars=True)
for attr in ("gi_yieldfrom", "gi_running", "gi_frame", "gi_suspended", "gi_code"):
    check_descriptor_meta(types.GeneratorType, attr, "getset_descriptor")
for attr in ("send", "throw", "close", "__sizeof__"):
    check_callable_meta(types.GeneratorType, attr, "method_descriptor")
for attr in ("__repr__", "__getattribute__", "__iter__", "__next__", "__del__"):
    check_callable_meta(types.GeneratorType, attr, "wrapper_descriptor")

assert types.GeneratorType.__name__ == "generator"
assert types.GeneratorType.__qualname__ == "generator"


def gen_sample():
    x = yield 10
    yield x + 1


g = gen_sample()
print(
    "gen.fields",
    vars(types.GeneratorType)["__name__"].__get__(g),
    vars(types.GeneratorType)["__qualname__"].__get__(g),
    types.GeneratorType.gi_code.__get__(g).co_name,
    types.GeneratorType.gi_frame.__get__(g) is not None,
    types.GeneratorType.gi_running.__get__(g),
    types.GeneratorType.gi_suspended.__get__(g),
    types.GeneratorType.gi_yieldfrom.__get__(g),
)
vars(types.GeneratorType)["__name__"].__set__(g, "custom_gen")
vars(types.GeneratorType)["__qualname__"].__set__(g, "Custom.gen")
print("gen.rename", g.__name__, g.__qualname__)
show("gen.__name__ bad", lambda: vars(types.GeneratorType)["__name__"].__set__(g, 123))
show("gen.__name__ del", lambda: vars(types.GeneratorType)["__name__"].__delete__(g))
show("gen.gi_frame set", lambda: types.GeneratorType.gi_frame.__set__(g, None))
show("gen.gi_code del", lambda: types.GeneratorType.gi_code.__delete__(g))

print("gen.iter", types.GeneratorType.__iter__(g) is g)
print("gen.next", types.GeneratorType.__next__(g))
print("gen.suspended", types.GeneratorType.gi_suspended.__get__(g))
print("gen.send", types.GeneratorType.send(g, 5))
print("gen.close", types.GeneratorType.close(g), types.GeneratorType.gi_frame.__get__(g))
g_throw = gen_sample()
next(g_throw)
show("gen.throw", lambda: types.GeneratorType.throw(g_throw, ValueError("boom")))
g_del = gen_sample()
next(g_del)
print("gen.__del__", types.GeneratorType.__del__(g_del), g_del.gi_frame)
print("gen.__sizeof__", type(types.GeneratorType.__sizeof__(g)).__name__)
print("gen.__repr__", types.GeneratorType.__repr__(g).startswith("<generator object "))
show("gen.send()", lambda: types.GeneratorType.send())
show("gen.send(wrong)", lambda: types.GeneratorType.send(123, None))
show("gen.__next__(wrong)", lambda: types.GeneratorType.__next__(123))


# ============================================================================
# 6. types.CoroutineType
# ============================================================================
check_descriptor_meta(types.CoroutineType, "cr_origin", "member_descriptor")
for attr in ("__name__", "__qualname__"):
    check_descriptor_meta(types.CoroutineType, attr, "getset_descriptor", via_vars=True)
for attr in ("cr_await", "cr_running", "cr_frame", "cr_code", "cr_suspended"):
    check_descriptor_meta(types.CoroutineType, attr, "getset_descriptor")
for attr in ("send", "throw", "close", "__sizeof__"):
    check_callable_meta(types.CoroutineType, attr, "method_descriptor")
for attr in ("__repr__", "__getattribute__", "__del__", "__await__"):
    check_callable_meta(types.CoroutineType, attr, "wrapper_descriptor")

assert types.CoroutineType.__name__ == "coroutine"
assert types.CoroutineType.__qualname__ == "coroutine"


async def coro_sample():
    return 77


cr = coro_sample()
print(
    "coro.fields",
    vars(types.CoroutineType)["__name__"].__get__(cr),
    vars(types.CoroutineType)["__qualname__"].__get__(cr),
    types.CoroutineType.cr_code.__get__(cr).co_name,
    types.CoroutineType.cr_frame.__get__(cr) is not None,
    types.CoroutineType.cr_origin.__get__(cr),
    types.CoroutineType.cr_running.__get__(cr),
    types.CoroutineType.cr_suspended.__get__(cr),
    types.CoroutineType.cr_await.__get__(cr),
)
vars(types.CoroutineType)["__name__"].__set__(cr, "custom_coro")
print("coro.rename", cr.__name__)
show("coro.cr_origin set", lambda: types.CoroutineType.cr_origin.__set__(cr, None))
show("coro.cr_frame set", lambda: types.CoroutineType.cr_frame.__set__(cr, None))
# Cross-type receiver rejection: GeneratorType descriptor rejects coroutine & vice versa
show("gen.gi_frame(coro)", lambda: types.GeneratorType.gi_frame.__get__(cr))
show("gen.send(coro)", lambda: types.GeneratorType.send(cr, None))
show("coro.cr_frame(gen)", lambda: types.CoroutineType.cr_frame.__get__(g))
show("coro.send(gen)", lambda: types.CoroutineType.send(g, None))

show("coro.send", lambda: types.CoroutineType.send(cr, None))
cr2 = coro_sample()
print("coro.close", types.CoroutineType.close(cr2), cr2.cr_frame)
cr3 = coro_sample()
cw = types.CoroutineType.__await__(cr3)
print("coro.__await__", type(cw).__name__, iter(cw) is cw)
show("coro_wrapper next", lambda: next(cw))
print("coro.__sizeof__", type(types.CoroutineType.__sizeof__(cr2)).__name__)
print("coro.abc", abc.Coroutine.__subclasshook__(types.CoroutineType), abc.Awaitable.__subclasshook__(types.CoroutineType))
show("coro.send()", lambda: types.CoroutineType.send())
show("coro.send(wrong)", lambda: types.CoroutineType.send(123, None))
show("coro.__await__(wrong)", lambda: types.CoroutineType.__await__(123))


# ============================================================================
# 7. types.AsyncGeneratorType
# ============================================================================
check_descriptor_meta(types.AsyncGeneratorType, "ag_running", "member_descriptor")
for attr in ("__name__", "__qualname__"):
    check_descriptor_meta(types.AsyncGeneratorType, attr, "getset_descriptor", via_vars=True)
for attr in ("ag_await", "ag_frame", "ag_code", "ag_suspended"):
    check_descriptor_meta(types.AsyncGeneratorType, attr, "getset_descriptor")
for attr in ("asend", "athrow", "aclose", "__sizeof__"):
    check_callable_meta(types.AsyncGeneratorType, attr, "method_descriptor")
for attr in ("__repr__", "__getattribute__", "__del__", "__aiter__", "__anext__"):
    check_callable_meta(types.AsyncGeneratorType, attr, "wrapper_descriptor")

assert types.AsyncGeneratorType.__name__ == "async_generator"
assert types.AsyncGeneratorType.__qualname__ == "async_generator"


async def agen_sample():
    x = yield 100
    yield x + 5


ag = agen_sample()
print(
    "agen.fields",
    vars(types.AsyncGeneratorType)["__name__"].__get__(ag),
    vars(types.AsyncGeneratorType)["__qualname__"].__get__(ag),
    types.AsyncGeneratorType.ag_code.__get__(ag).co_name,
    types.AsyncGeneratorType.ag_frame.__get__(ag) is not None,
    types.AsyncGeneratorType.ag_running.__get__(ag),
    types.AsyncGeneratorType.ag_suspended.__get__(ag),
    types.AsyncGeneratorType.ag_await.__get__(ag),
)
vars(types.AsyncGeneratorType)["__name__"].__set__(ag, "custom_agen")
print("agen.rename", ag.__name__)
show("agen.ag_running set", lambda: types.AsyncGeneratorType.ag_running.__set__(ag, True))
show("agen.ag_frame set", lambda: types.AsyncGeneratorType.ag_frame.__set__(ag, None))
show("agen.ag_frame(gen)", lambda: types.AsyncGeneratorType.ag_frame.__get__(g))
print("agen.__aiter__", types.AsyncGeneratorType.__aiter__(ag) is ag)


async def drive_agen():
    v1 = await types.AsyncGeneratorType.__anext__(ag)
    v2 = await types.AsyncGeneratorType.asend(ag, 20)
    await types.AsyncGeneratorType.aclose(ag)
    return v1, v2


print("agen.drive", asyncio.run(drive_agen()), ag.ag_frame)
print("agen.__sizeof__", type(types.AsyncGeneratorType.__sizeof__(ag)).__name__)
show("agen.asend()", lambda: types.AsyncGeneratorType.asend())
show("agen.asend(wrong)", lambda: types.AsyncGeneratorType.asend(123, None))
show("agen.__aiter__(wrong)", lambda: types.AsyncGeneratorType.__aiter__(123))


# ============================================================================
# 8. types.CellType
# ============================================================================
check_descriptor_meta(types.CellType, "cell_contents", "getset_descriptor")
for attr in ("__repr__", "__getattribute__", "__lt__", "__le__", "__eq__", "__ne__", "__gt__", "__ge__"):
    check_callable_meta(types.CellType, attr, "wrapper_descriptor")
print("cell.__hash__", repr(types.CellType.__hash__), types.CellType.__hash__ is None)

c1 = types.CellType(10)
c2 = types.CellType.__new__(types.CellType, 20)
ce = types.CellType()
print("cell.get", types.CellType.cell_contents.__get__(c1), types.CellType.cell_contents.__get__(c2))
types.CellType.cell_contents.__set__(c1, 15)
print("cell.set", c1.cell_contents)
types.CellType.cell_contents.__delete__(c1)
show("cell.get empty", lambda: types.CellType.cell_contents.__get__(c1))
# Deleting an already-empty cell is idempotent in CPython 3.12.3
types.CellType.cell_contents.__delete__(c1)
print("cell.del empty ok", True)
types.CellType.cell_contents.__set__(c1, 10)
print(
    "cell.cmp",
    types.CellType.__eq__(c1, types.CellType(10)),
    types.CellType.__eq__(c1, c2),
    types.CellType.__eq__(c1, 10),
    types.CellType.__ne__(c1, c2),
    types.CellType.__lt__(c1, c2),
    types.CellType.__lt__(ce, c1),
    types.CellType.__lt__(c1, ce),
    types.CellType.__lt__(ce, ce),
    types.CellType.__lt__(c1, 10),
    types.CellType.__le__(ce, ce),
    types.CellType.__gt__(c2, c1),
    types.CellType.__ge__(c1, ce),
)
print("cell.__repr__", types.CellType.__repr__(c1).startswith("<cell at 0x"))
print("cell.__getattribute__", types.CellType.__getattribute__(c1, "cell_contents"))
show("cell.hash", lambda: hash(c1))
show("cell.__new__(int)", lambda: types.CellType.__new__(int))
assert "cell_contents" in dir(types.CellType) and hasattr(types.CellType, "cell_contents")
assert "cell_contents" in dir(c1)

print("ALL_OK")
