import builtins
import sys
import types
import warnings


def err(fn):
    try:
        fn()
    except BaseException as exc:
        return (type(exc).__name__, str(exc))
    return ("OK", None)


# ============================================================================
# 1. f.__builtins__ on user Python functions & bound methods & descriptor
# ============================================================================
def plain_fn():
    pass


lam_fn = lambda: 1
assert isinstance(plain_fn.__builtins__, dict)
assert plain_fn.__builtins__ is builtins.__dict__
assert lam_fn.__builtins__ is builtins.__dict__
assert "__builtins__" in dir(plain_fn)

# FunctionType.__builtins__ descriptor
desc = types.FunctionType.__builtins__
print("fn_builtins_desc:", repr(desc), type(desc).__name__)
print("fn_builtins_desc_get:", desc.__get__(plain_fn) is builtins.__dict__)
print("fn_builtins_desc_class:", repr(desc.__get__(None, types.FunctionType)))
print("fn_builtins_set:", err(lambda: setattr(plain_fn, "__builtins__", {})))
print("fn_builtins_del:", err(lambda: delattr(plain_fn, "__builtins__")))
print("fn_builtins_desc_set:", err(lambda: desc.__set__(plain_fn, {})))
print("fn_builtins_desc_del:", err(lambda: desc.__delete__(plain_fn)))

# exec() with custom __builtins__ (dict, module, ModuleType subclass, non-module object, empty)
ns_dict = {"__builtins__": {"custom_key": 123}}
exec("def f_dict(): pass", ns_dict)
print(
    "exec_dict:",
    ns_dict["f_dict"].__builtins__ is ns_dict["__builtins__"],
    ns_dict["f_dict"].__builtins__,
)
# Mutating globals['__builtins__'] after def must NOT change captured f.__builtins__
orig_dict = ns_dict["__builtins__"]
ns_dict["__builtins__"] = {"custom_key": 999}
print("exec_dict_snapshot:", ns_dict["f_dict"].__builtins__ is orig_dict)

ns_bmod = {"__builtins__": builtins}
exec("def f_bmod(): pass", ns_bmod)
print("exec_builtins_mod:", ns_bmod["f_bmod"].__builtins__ is builtins.__dict__)

custom_mod = types.ModuleType("custom_b_mod")
custom_mod.marker = 42
ns_cmod = {"__builtins__": custom_mod}
exec("def f_cmod(): pass", ns_cmod)
print("exec_custom_mod:", ns_cmod["f_cmod"].__builtins__ is custom_mod.__dict__)


class ModSub(types.ModuleType):
    pass


mod_sub = ModSub("sub_b_mod")
mod_sub.v = 7
ns_msub = {"__builtins__": mod_sub}
exec("def f_msub(): pass", ns_msub)
print("exec_mod_sub:", ns_msub["f_msub"].__builtins__ is mod_sub.__dict__)


class NonModuleWithDict:
    def __init__(self):
        self.x = 1


non_mod = NonModuleWithDict()
ns_obj = {"__builtins__": non_mod}
exec("def f_obj(): pass", ns_obj)
print("exec_non_mod:", ns_obj["f_obj"].__builtins__ is non_mod)

ns_empty = {}
exec("def f_empty(): pass", ns_empty)
print("exec_empty:", ns_empty["f_empty"].__builtins__ is builtins.__dict__)

# types.FunctionType(code, globals) directly
f_ft_empty = types.FunctionType(plain_fn.__code__, {})
print("ft_empty:", f_ft_empty.__builtins__ is builtins.__dict__)

ft_g = {"__builtins__": {"k": 1}}
f_ft_dict = types.FunctionType(plain_fn.__code__, ft_g)
ft_g["__builtins__"] = {"k": 2}
print("ft_dict_snapshot:", f_ft_dict.__builtins__)

f_ft_mod = types.FunctionType(plain_fn.__code__, {"__builtins__": custom_mod})
print("ft_mod:", f_ft_mod.__builtins__ is custom_mod.__dict__)

f_ft_int = types.FunctionType(plain_fn.__code__, {"__builtins__": 456})
print("ft_int:", f_ft_int.__builtins__)

# Bound methods forward __builtins__ to __func__
class MethodHost:
    def inst_m(self):
        pass

    @classmethod
    def cls_m(cls):
        pass


mh = MethodHost()
print("bound_inst_m:", mh.inst_m.__builtins__ is MethodHost.inst_m.__builtins__)
print("bound_cls_m:", MethodHost.cls_m.__builtins__ is MethodHost.cls_m.__func__.__builtins__)
bm_any = types.MethodType(f_ft_dict, 123)
print("bound_any_m:", bm_any.__builtins__ is f_ft_dict.__builtins__)
print("builtin_has_builtins:", hasattr(len, "__builtins__"))


# ============================================================================
# 2. C.__type_params__ on plain classes, generic classes, and builtin types
# ============================================================================
class PlainClass:
    pass


class PlainSub(PlainClass):
    pass


class GenericClass[T]:
    pass


class GenericSub(GenericClass):
    pass


print("plain_tp:", PlainClass.__type_params__, "__type_params__" in PlainClass.__dict__)
print("plain_dir:", "__type_params__" in dir(PlainClass))
print("type_dir:", "__type_params__" in dir(type))
print("int_dir:", "__type_params__" in dir(int))
print("int_tp:", int.__type_params__, "obj_tp:", object.__type_params__)
print("type_tp_desc:", repr(type.__type_params__), type(type.__type_params__).__name__)
print("type_tp_get_none:", repr(type.__type_params__.__get__(None, type)))
print("type_tp_get_cls:", type.__type_params__.__get__(PlainClass, type))
print("plain_inst_tp:", err(lambda: PlainClass().__type_params__))
print("gen_tp_len:", len(GenericClass.__type_params__), "sub_gen_tp:", GenericSub.__type_params__)

# Writable on user classes, does not leak to subclass's own __type_params__
PlainClass.__type_params__ = ("T1", "T2")
print(
    "plain_tp_after_set:",
    PlainClass.__type_params__,
    "__type_params__" in PlainClass.__dict__,
    PlainClass().__type_params__,
    PlainSub.__type_params__,
)
type.__type_params__.__set__(PlainClass, ("T3",))
print("plain_tp_after_desc_set:", PlainClass.__type_params__)

# Deleting __type_params__ on user class & via descriptor raises TypeError
print("plain_tp_del:", err(lambda: delattr(PlainClass, "__type_params__")))
print("plain_tp_desc_del:", err(lambda: type.__type_params__.__delete__(PlainClass)))
print("plain_sub_tp_del:", err(lambda: delattr(PlainSub, "__type_params__")))

# Builtin / immutable types reject set & del
print("int_tp_set:", err(lambda: setattr(int, "__type_params__", ())))
print("int_tp_del:", err(lambda: delattr(int, "__type_params__")))
print("type_tp_set:", err(lambda: setattr(type, "__type_params__", ())))


# ============================================================================
# 3. Writable tb.tb_next (mutation, validation, cycles, descriptor)
# ============================================================================
def make_tb(depth):
    def inner(n):
        if n <= 0:
            raise ValueError("tb_boom")
        return inner(n - 1)

    try:
        inner(depth)
    except ValueError as exc:
        return exc.__traceback__


def tb_depth(tb):
    n = 0
    while tb is not None:
        n += 1
        tb = tb.tb_next
    return n


tb_a = make_tb(2)
tb_b = make_tb(1)
print("tb_desc:", repr(types.TracebackType.tb_next), type(types.TracebackType.tb_next).__name__)
print("tb_initial_depth:", tb_depth(tb_a), tb_depth(tb_b))

# Truncate with None
tb_a.tb_next = None
print("tb_after_none:", tb_a.tb_next, tb_depth(tb_a))

# Reattach another traceback
tb_a.tb_next = tb_b
print("tb_after_reattach:", tb_a.tb_next is tb_b, tb_depth(tb_a))

# Self cycle and indirect cycle detection
print("tb_self_cycle:", err(lambda: setattr(tb_a, "tb_next", tb_a)))
tail = tb_b
while tail.tb_next is not None:
    tail = tail.tb_next
print("tb_indirect_cycle:", err(lambda: setattr(tail, "tb_next", tb_a)))


class DummyObj:
    pass


# Invalid type errors
print("tb_bad_int:", err(lambda: setattr(tb_a, "tb_next", 123)))
print("tb_bad_str:", err(lambda: setattr(tb_a, "tb_next", "nope")))
print("tb_bad_obj:", err(lambda: setattr(tb_a, "tb_next", DummyObj())))

# Deletion forbidden
print("tb_del:", err(lambda: delattr(tb_a, "tb_next")))

# Descriptor access (__get__, __set__, __delete__)
print("tb_desc_get:", types.TracebackType.tb_next.__get__(tb_a, types.TracebackType) is tb_b)
types.TracebackType.tb_next.__set__(tb_a, None)
print("tb_desc_set_none:", tb_a.tb_next)
types.TracebackType.tb_next.__set__(tb_a, tb_b)
print("tb_desc_set_tb:", tb_a.tb_next is tb_b)
print("tb_desc_del:", err(lambda: types.TracebackType.tb_next.__delete__(tb_a)))


# ============================================================================
# 4. 2/3-arg throw() / athrow() DeprecationWarning
# ============================================================================
def sample_gen():
    try:
        yield 1
    except ValueError as exc:
        yield ("caught", str(exc))


# 1-arg throw: no warning
with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    g1 = sample_gen()
    next(g1)
    r1 = g1.throw(ValueError("one"))
    g1.close()
    print("gen_throw_1arg:", r1, [(x.category.__name__, str(x.message)) for x in w])

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    g1t = sample_gen()
    next(g1t)
    r1t = g1t.throw(ValueError)
    g1t.close()
    print("gen_throw_1arg_type:", r1t, [(x.category.__name__, str(x.message)) for x in w])

# 2-arg and 3-arg gen.throw: DeprecationWarning
with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    g2 = sample_gen()
    next(g2)
    r2 = g2.throw(ValueError, ValueError("two"))
    g2.close()
    print("gen_throw_2arg:", r2, [(x.category.__name__, str(x.message)) for x in w])

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    g2n = sample_gen()
    next(g2n)
    r2n = g2n.throw(ValueError, None)
    g2n.close()
    print("gen_throw_2arg_none:", r2n, [(x.category.__name__, str(x.message)) for x in w])

with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    g3 = sample_gen()
    next(g3)
    r3 = g3.throw(ValueError, ValueError("three"), None)
    g3.close()
    print("gen_throw_3arg:", r3, [(x.category.__name__, str(x.message)) for x in w])

# Unbound GeneratorType.throw
with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    gu = sample_gen()
    next(gu)
    ru = types.GeneratorType.throw(gu, ValueError, "unbound", None)
    gu.close()
    print("gen_throw_unbound:", ru, [(x.category.__name__, str(x.message)) for x in w])

# Warning fires before bad-arg / bad-tb TypeError
with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    gb = sample_gen()
    next(gb)
    res_bad = err(lambda: gb.throw(123, 456))
    res_bad_tb = err(lambda: gb.throw(ValueError, None, 123))
    gb.close()
    print(
        "gen_throw_bad_order:",
        res_bad,
        res_bad_tb,
        len(w),
        [(x.category.__name__, str(x.message)) for x in w],
    )

# Warning escalated to error via simplefilter('error', DeprecationWarning)
with warnings.catch_warnings():
    warnings.simplefilter("error", DeprecationWarning)
    ge = sample_gen()
    next(ge)
    print("gen_throw_warn_error:", err(lambda: ge.throw(ValueError, ValueError("err"))))
    ge.close()


# Coroutine throw 1/2/3-arg
async def sample_coro():
    return 1


for label, call_args in [
    ("1arg", (ValueError("c1"),)),
    ("2arg", (ValueError, ValueError("c2"))),
    ("3arg", (ValueError, ValueError("c3"), None)),
]:
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        co = sample_coro()
        res = err(lambda: co.throw(*call_args))
        print(f"coro_throw_{label}:", res, [(x.category.__name__, str(x.message)) for x in w])


# Async generator athrow 1/2/3-arg
async def sample_agen():
    try:
        yield 1
    except ValueError as exc:
        yield ("acaught", str(exc))


for label, call_args in [
    ("1arg", (ValueError("a1"),)),
    ("2arg", (ValueError, "a2")),
    ("3arg", (ValueError, ValueError("a3"), None)),
]:
    with warnings.catch_warnings(record=True) as w:
        warnings.simplefilter("always")
        ag = sample_agen()
        try:
            ag.__anext__().send(None)
        except StopIteration:
            pass
        ath = ag.athrow(*call_args)
        w_call = [(x.category.__name__, str(x.message)) for x in w]
        try:
            ath.send(None)
            got = None
        except StopIteration as stop:
            got = stop.value
        print(f"agen_athrow_{label}:", got, w_call)

# Unbound AsyncGeneratorType.athrow
with warnings.catch_warnings(record=True) as w:
    warnings.simplefilter("always")
    agu = sample_agen()
    athu = types.AsyncGeneratorType.athrow(agu, ValueError, "u", None)
    print("agen_athrow_unbound:", [(x.category.__name__, str(x.message)) for x in w])


# ============================================================================
# 5. sys.set_coroutine_origin_tracking_depth(depth) & coro.cr_origin
# ============================================================================
print("coro_origin_initial:", sys.get_coroutine_origin_tracking_depth())
print("coro_origin_desc:", repr(types.CoroutineType.cr_origin), type(types.CoroutineType.cr_origin).__name__)


async def tracked_coro():
    return 42


def level_outer():
    return level_inner()


def level_inner():
    return tracked_coro()


c_off = level_outer()
print("coro_origin_depth0:", c_off.cr_origin)
c_off.close()

try:
    sys.set_coroutine_origin_tracking_depth(1)
    print("coro_origin_get1:", sys.get_coroutine_origin_tracking_depth())
    c1 = level_outer()
    o1 = c1.cr_origin
    print(
        "coro_origin_depth1:",
        isinstance(o1, tuple),
        len(o1),
        [(fn == __file__, isinstance(ln, int) and ln > 0, name) for fn, ln, name in o1],
        o1 is c1.cr_origin,
        types.CoroutineType.cr_origin.__get__(c1, types.CoroutineType) is o1,
    )
    c1.close()
    print("coro_origin_after_close:", c1.cr_origin is o1)

    sys.set_coroutine_origin_tracking_depth(2)
    c2 = level_outer()
    o2 = c2.cr_origin
    print(
        "coro_origin_depth2:",
        len(o2),
        [(fn == __file__, name) for fn, ln, name in o2],
    )
    # Verify exact line numbers relative to def lines
    inner_line = level_inner.__code__.co_firstlineno + 1
    outer_line = level_outer.__code__.co_firstlineno + 1
    print("coro_origin_lines_match:", o2[0][1] == inner_line, o2[1][1] == outer_line)
    c2.close()

    sys.set_coroutine_origin_tracking_depth(10)
    c10 = level_outer()
    o10 = c10.cr_origin
    print("coro_origin_depth10:", [(fn == __file__, name) for fn, ln, name in o10])
    # Read-only attribute
    print("coro_origin_set:", err(lambda: setattr(c10, "cr_origin", None)))
    print("coro_origin_del:", err(lambda: delattr(c10, "cr_origin")))
    c10.close()

    # Readable while coroutine is running and after completion
    holder = []

    async def self_reading_coro():
        return holder[0].cr_origin

    def make_self_reading():
        co = self_reading_coro()
        holder.append(co)
        return co

    cs = make_self_reading()
    orig_before = cs.cr_origin
    try:
        cs.send(None)
        orig_during = None
    except StopIteration as stop:
        orig_during = stop.value
    print(
        "coro_origin_while_running:",
        orig_during is orig_before,
        cs.cr_origin is orig_before,
        [name for _, _, name in orig_before[:2]],
    )

    # Coroutine created inside another coroutine
    async def async_caller():
        return tracked_coro()

    ac = async_caller()
    try:
        ac.send(None)
        inner_c = None
    except StopIteration as stop:
        inner_c = stop.value
    print("coro_origin_async_caller:", [name for _, _, name in inner_c.cr_origin[:2]])
    inner_c.close()

    # Keyword argument and bool conversion
    sys.set_coroutine_origin_tracking_depth(depth=True)
    print("coro_origin_kw_bool:", sys.get_coroutine_origin_tracking_depth())

    # Error validation
    print("coro_origin_neg:", err(lambda: sys.set_coroutine_origin_tracking_depth(-1)))
    print("coro_origin_str:", err(lambda: sys.set_coroutine_origin_tracking_depth("1")))
    print("coro_origin_none:", err(lambda: sys.set_coroutine_origin_tracking_depth(None)))
    print("coro_origin_overflow:", err(lambda: sys.set_coroutine_origin_tracking_depth(2**31)))
finally:
    sys.set_coroutine_origin_tracking_depth(0)

print("coro_origin_reset:", sys.get_coroutine_origin_tracking_depth())
c_after = level_outer()
print("coro_origin_after_reset:", c_after.cr_origin)
c_after.close()
