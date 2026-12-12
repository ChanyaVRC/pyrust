# Issue #4110: rebinding or deleting a bare-local `with` / `async with`
# context manager in the `as` target, subsequent items, or body must still run
# `__exit__` / `__aexit__` on the original context manager evaluated on entry.

import asyncio


class CM:
    def __init__(self, log, tag, enter_val=None, suppress=False):
        self.log = log
        self.tag = tag
        self.enter_val = self if enter_val is None else enter_val
        self.suppress = suppress

    def __enter__(self):
        self.log.append(f"enter:{self.tag}")
        return self.enter_val

    def __exit__(self, exc_type, exc_val, tb):
        tname = None if exc_type is None else exc_type.__name__
        self.log.append(f"exit:{self.tag}:{tname}:{exc_val}:{tb is not None}")
        return self.suppress


class AddCM(CM):
    def __iadd__(self, other):
        self.log.append(f"iadd:{self.tag}:{other}")
        return 999


class ACM:
    def __init__(self, log, tag, enter_val=None, suppress=False):
        self.log = log
        self.tag = tag
        self.enter_val = self if enter_val is None else enter_val
        self.suppress = suppress

    async def __aenter__(self):
        self.log.append(f"aenter:{self.tag}")
        return self.enter_val

    async def __aexit__(self, exc_type, exc_val, tb):
        tname = None if exc_type is None else exc_type.__name__
        self.log.append(f"aexit:{self.tag}:{tname}:{exc_val}:{tb is not None}")
        return self.suppress


# 1. Function-scope rebind to non-CM int
def test_rebind_int():
    log = []
    cm = CM(log, "orig")
    with cm:
        cm = 123
        log.append(f"body:{cm}")
    return log, cm


print("1.rebind_int", test_rebind_int())


# 2. Function-scope del cm
def test_del_cm():
    log = []
    cm = CM(log, "del")
    with cm:
        del cm
        log.append("deleted")
    try:
        _ = cm
        after = "bound"
    except UnboundLocalError:
        after = "UnboundLocalError"
    return log, after


print("2.del_cm", test_del_cm())


# 3. `with cm as cm:` (enter returns non-CM int or another object)
def test_as_same_name():
    log = []
    cm = CM(log, "as_int", enter_val=42)
    with cm as cm:
        log.append(f"body:{cm}")
    out1 = (list(log), cm)

    log.clear()
    other = CM(log, "other")
    cm = CM(log, "outer", enter_val=other)
    with cm as cm:
        log.append(f"body:{cm.tag}")
    out2 = (list(log), cm.tag)
    return out1, out2


print("3.as_same_name", test_as_same_name())


# 4. Tuple-unpack `with cm as (cm, y):`
def test_as_tuple_unpack():
    log = []
    cm = CM(log, "unpack", enter_val=(77, 88))
    with cm as (cm, y):
        log.append(f"body:{cm}:{y}")
    return log, cm, y


print("4.as_tuple_unpack", test_as_tuple_unpack())


# 5. Rebind to another CM (must exit original, NOT replacement)
def test_rebind_other_cm():
    log = []
    cm = CM(log, "first")
    with cm:
        cm = CM(log, "second")
        log.append(f"body:{cm.tag}")
    return log, cm.tag


print("5.rebind_other_cm", test_rebind_other_cm())


# 6. Rebind + raise (suppressing and non-suppressing)
def test_rebind_and_raise():
    log = []
    cm = CM(log, "sup", suppress=True)
    with cm:
        cm = 123
        raise ValueError("boom1")
    res_sup = (list(log), cm)

    log.clear()
    cm = CM(log, "prop", suppress=False)
    caught = None
    try:
        with cm:
            cm = 456
            raise ValueError("boom2")
    except ValueError as e:
        caught = str(e)
    res_prop = (list(log), cm, caught)
    return res_sup, res_prop


print("6.rebind_and_raise", test_rebind_and_raise())


# 7. Multi-item `with`: rebind in body, walrus in second item, `as` in second item, `with a as a, a:`
def test_multi_item():
    log = []
    a = CM(log, "a1")
    b = CM(log, "b1")
    with a, b:
        a = 1
        b = 2
        log.append(f"body:{a}:{b}")
    r1 = (list(log), a, b)

    log.clear()
    a = CM(log, "a2")
    with a, (a := CM(log, "b2")):
        log.append(f"body:{a.tag}")
    r2 = (list(log), a.tag)

    log.clear()
    a = CM(log, "a3")
    with a, CM(log, "b3", enter_val="entered_b3") as a:
        log.append(f"body:{a}")
    r3 = (list(log), a)

    log.clear()
    inner = CM(log, "inner")
    a = CM(log, "outer", enter_val=inner)
    with a as a, a:
        log.append(f"body:{a.tag}")
    r4 = (list(log), a.tag)
    return r1, r2, r3, r4


print("7.multi_item", test_multi_item())


# 8. Loop + rebind + raise (combining #4034 and #4110)
def test_loop_rebind_raise():
    log = []
    for i in range(3):
        cm = CM(log, f"loop{i}", suppress=True)
        with cm:
            cm = i * 10
            raise KeyError(f"k{i}")
        log.append(f"after:{cm}")
    return log


print("8.loop_rebind_raise", test_loop_rebind_raise())


# 9. Early exits (`break`, `continue`, `return`, `return (cm := 123)`)
def test_early_exits():
    log = []
    for i in range(3):
        cm = CM(log, f"bc{i}")
        with cm:
            cm = i + 100
            if i == 0:
                continue
            if i == 1:
                break
        log.append("unreachable")

    def ret_after_rebind():
        cm = CM(log, "ret1")
        with cm:
            cm = 777
            return cm

    def ret_walrus():
        cm = CM(log, "ret2")
        with cm:
            return (cm := 888)

    r1 = ret_after_rebind()
    r2 = ret_walrus()
    return log, r1, r2


print("9.early_exits", test_early_exits())


# 10. All binding forms inside `with cm:`
def test_all_binding_forms():
    results = []

    # Walrus in body + walrus in comprehension + walrus in with header
    log = []
    cm = CM(log, "walrus")
    with cm:
        v = (cm := 11)
    results.append(("walrus", log, cm, v))

    log = []
    cm = CM(log, "walrus_comp")
    with cm:
        xs = [(cm := 22) for _ in range(1)]
    results.append(("walrus_comp", log, cm, xs))

    log = []
    cm = CM(log, "walrus_hdr")
    with (alias := cm):
        cm = 33
    results.append(("walrus_hdr", log, cm, alias.tag))

    # Augmented assign (+=)
    log = []
    cm = AddCM(log, "iadd")
    with cm:
        cm += 5
    results.append(("iadd", log, cm))

    # Annotated assign
    log = []
    cm = CM(log, "ann")
    with cm:
        cm: int = 44
    results.append(("ann", log, cm))

    # `for cm in ...:`
    log = []
    cm = CM(log, "for")
    with cm:
        for cm in [10, 20]:
            pass
    results.append(("for", log, cm))

    # `except ValueError as cm:` (binds AND deletes cm on handler exit!)
    log = []
    cm = CM(log, "except_as")
    with cm:
        try:
            raise ValueError("e")
        except ValueError as cm:
            log.append(f"caught:{cm}")
    try:
        _ = cm
        after_exc = "bound"
    except UnboundLocalError:
        after_exc = "UnboundLocalError"
    results.append(("except_as", log, after_exc))

    # `def cm(): pass`
    log = []
    cm = CM(log, "def")
    with cm:
        def cm():
            return "fn"
    results.append(("def", log, cm()))

    # `class cm: pass`
    log = []
    cm = CM(log, "class")
    with cm:
        class cm:
            val = "cls"
    results.append(("class", log, cm.val))

    # `import ... as cm` and `from ... import ... as cm`
    log = []
    cm = CM(log, "import_as")
    with cm:
        import math as cm
    results.append(("import_as", log, cm.__name__))

    log = []
    cm = CM(log, "from_import_as")
    with cm:
        from math import floor as cm
    results.append(("from_import_as", log, cm(3.9)))

    # `match` capture, sequence star, `as`, mapping `**rest`, guard walrus
    log = []
    cm = CM(log, "match_cap")
    with cm:
        match 123:
            case cm:
                pass
    results.append(("match_cap", log, cm))

    log = []
    cm = CM(log, "match_star")
    with cm:
        match [1, 2, 3]:
            case [head, *cm]:
                pass
    results.append(("match_star", log, head, cm))

    log = []
    cm = CM(log, "match_as")
    with cm:
        match 99:
            case int() as cm:
                pass
    results.append(("match_as", log, cm))

    log = []
    cm = CM(log, "match_map")
    with cm:
        match {"k": 1, "extra": 2}:
            case {"k": 1, **cm}:
                pass
    results.append(("match_map", log, cm))

    log = []
    cm = CM(log, "match_guard")
    with cm:
        match 5:
            case x if (cm := x + 1) > 0:
                pass
    results.append(("match_guard", log, cm))

    # `try/finally` rebind while unwinding
    log = []
    cm = CM(log, "try_finally", suppress=True)
    with cm:
        try:
            raise RuntimeError("fin")
        finally:
            cm = 555
    results.append(("try_finally", log, cm))

    # PEP 695 `type cm = int`
    log = []
    cm = CM(log, "type_alias")
    with cm:
        type cm = int
    results.append(("type_alias", log, cm.__name__))

    return results


for row in test_all_binding_forms():
    print("10.binding", row)


# 11. Closure cell: `nonlocal cm` mutated/deleted by helper called inside `with cm:`
def test_closure_cell():
    log = []
    cm = CM(log, "cell_rebind")

    def mutate():
        nonlocal cm
        cm = 321

    with cm:
        mutate()
        log.append(f"body:{cm}")
    r1 = (list(log), cm)

    log.clear()
    cm2 = CM(log, "cell_del")

    def wipe():
        nonlocal cm2
        del cm2

    with cm2:
        wipe()
        log.append("wiped")
    try:
        _ = cm2
        after = "bound"
    except UnboundLocalError:
        after = "UnboundLocalError"
    r2 = (list(log), after)
    return r1, r2


print("11.closure_cell", test_closure_cell())


# 12. Module-scope rebind, del, helper `global cm`, and `__enter__` mutating `global cm`
mod_log = []
mod_cm = CM(mod_log, "mod_rebind")
with mod_cm:
    mod_cm = 123
print("12a.mod_rebind", mod_log, mod_cm)

mod_log = []
mod_cm_del = CM(mod_log, "mod_del")
with mod_cm_del:
    del mod_cm_del
try:
    _ = mod_cm_del
    mod_del_after = "bound"
except NameError:
    mod_del_after = "NameError"
print("12b.mod_del", mod_log, mod_del_after)

mod_log = []
mod_cm_helper = CM(mod_log, "mod_helper")


def mutate_mod_cm():
    global mod_cm_helper
    mod_cm_helper = "replaced_by_helper"


with mod_cm_helper:
    mutate_mod_cm()
print("12c.mod_helper", mod_log, mod_cm_helper)


class SelfMutatingModCM:
    def __init__(self, log):
        self.log = log

    def __enter__(self):
        global mod_cm_enter
        self.log.append("enter:self_mut")
        mod_cm_enter = "replaced_in_enter"
        return 1

    def __exit__(self, *args):
        self.log.append("exit:self_mut")
        return False


mod_log = []
mod_cm_enter = SelfMutatingModCM(mod_log)
with mod_cm_enter:
    pass
print("12d.mod_enter_mut", mod_log, mod_cm_enter)


# 13. `async with` parity suite
async def test_async_with_all():
    out = []

    # a. rebind to int
    log = []
    acm = ACM(log, "a_rebind")
    async with acm:
        acm = 123
        log.append(f"body:{acm}")
    out.append(("a_rebind", log, acm))

    # b. del acm
    log = []
    acm = ACM(log, "a_del")
    async with acm:
        del acm
        log.append("deleted")
    try:
        _ = acm
        after = "bound"
    except UnboundLocalError:
        after = "UnboundLocalError"
    out.append(("a_del", log, after))

    # c. `async with acm as acm:`
    log = []
    acm = ACM(log, "a_as", enter_val=99)
    async with acm as acm:
        log.append(f"body:{acm}")
    out.append(("a_as", log, acm))

    # d. `async with acm as (acm, y):`
    log = []
    acm = ACM(log, "a_unpack", enter_val=(10, 20))
    async with acm as (acm, y):
        log.append(f"body:{acm}:{y}")
    out.append(("a_unpack", log, acm, y))

    # e. rebind to another ACM
    log = []
    acm = ACM(log, "a_first")
    async with acm:
        acm = ACM(log, "a_second")
        log.append(f"body:{acm.tag}")
    out.append(("a_other", log, acm.tag))

    # f. rebind + raise (suppressing and non-suppressing)
    log = []
    acm = ACM(log, "a_sup", suppress=True)
    async with acm:
        acm = 123
        raise KeyError("k1")
    out.append(("a_raise_sup", log, acm))

    log = []
    acm = ACM(log, "a_prop", suppress=False)
    caught = None
    try:
        async with acm:
            acm = 456
            raise KeyError("k2")
    except KeyError as e:
        caught = e.args[0]
    out.append(("a_raise_prop", log, acm, caught))

    # g. multi-item `async with`
    log = []
    a = ACM(log, "aa")
    b = ACM(log, "bb")
    async with a, b:
        a = 1
        b = 2
    out.append(("a_multi", log, a, b))

    log = []
    a = ACM(log, "aa2")
    async with a, (a := ACM(log, "bb2")):
        log.append(f"body:{a.tag}")
    out.append(("a_multi_walrus", log, a.tag))

    # h. async early exit with walrus return
    log = []

    async def async_ret_walrus():
        acm = ACM(log, "a_ret")
        async with acm:
            return (acm := 333)

    rv = await async_ret_walrus()
    out.append(("a_ret_walrus", log, rv))

    return out


for row in asyncio.run(test_async_with_all()):
    print("13.async", row)
