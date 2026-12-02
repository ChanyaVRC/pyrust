"""
Parity fixture for issue #3713: `sys.exception()` / `sys.exc_info()` must be
restored on every control-flow exit from an `except` / `except*` handler.

An exception raised inside an `except` body and caught by an outer handler
leaves the inner handler: once the outer handler finishes, the active
exception is whatever it was before the outer `try` (None at top level, or the
exception of an enclosing handler), never the inner handler's stale one.
"""

import sys


def show(label):
    exc = sys.exception()
    info = sys.exc_info()
    assert info[1] is exc, (label, info, exc)
    assert info[0] is (None if exc is None else type(exc)), (label, info)
    print(f"{label}: {exc!r}")


def chain(exc):
    parts = []
    seen = 0
    while exc is not None and seen < 10:
        link = repr(exc)
        if exc.__cause__ is not None:
            link += " (cause)"
            nxt = exc.__cause__
        else:
            if exc.__suppress_context__:
                link += " (suppressed)"
            nxt = exc.__context__
        parts.append(link)
        exc = nxt
        seen += 1
    return " <- ".join(parts)


# ── 1. Issue reproducer: raise in except caught by an outer except ──────────
try:
    try:
        raise ValueError("v")
    except ValueError:
        raise KeyError("k")
except KeyError as e:
    inside = repr(sys.exception())
    print("1 chain:", chain(e))
after = repr(sys.exception())
print("1:", inside, after)

# ── 2. Same, nested inside an active outer handler ───────────────────────────
try:
    raise RuntimeError("outer")
except RuntimeError:
    try:
        try:
            raise ValueError("v")
        except ValueError:
            raise KeyError("k")
    except KeyError as e:
        show("2 inside")
        print("2 chain:", chain(e))
    show("2 after")
show("2 top")

# ── 3. Three-level nesting, raise from the innermost except ─────────────────
try:
    try:
        raise TypeError("L1")
    except TypeError:
        try:
            raise ValueError("L2")
        except ValueError:
            raise KeyError("L3")
except KeyError as e:
    show("3 inside")
    print("3 chain:", chain(e))
show("3 after")

try:
    raise RuntimeError("outer3")
except RuntimeError:
    try:
        try:
            raise TypeError("L1")
        except TypeError:
            try:
                raise ValueError("L2")
            except ValueError:
                raise KeyError("L3")
    except KeyError as e:
        show("3b inside")
        print("3b chain:", chain(e))
    show("3b after")
show("3b top")

# Three-level where the middle handler catches the innermost raise.
try:
    try:
        raise TypeError("M1")
    except TypeError:
        try:
            try:
                raise ValueError("M2")
            except ValueError:
                raise KeyError("M3")
        except KeyError:
            show("3c middle")
        show("3c back in M1")
        raise IndexError("M4")
except IndexError as e:
    show("3c outer")
    print("3c chain:", chain(e))
show("3c after")

# ── 4. Bare re-raise inside except caught by an outer except ────────────────
try:
    try:
        raise ValueError("rr")
    except ValueError:
        raise
except ValueError as e:
    show("4 inside")
    print("4 chain:", chain(e))
show("4 after")

try:
    raise RuntimeError("outer4")
except RuntimeError:
    try:
        try:
            raise TypeError("r1")
        except TypeError:
            try:
                raise ValueError("r2")
            except ValueError:
                raise
    except ValueError as e:
        show("4b inside")
        print("4b chain:", chain(e))
    show("4b after")
show("4b top")

# `raise e` (explicit) of the handled exception
try:
    try:
        raise ValueError("explicit")
    except ValueError as inner:
        raise inner
except ValueError as e:
    show("4c inside")
    print("4c chain:", chain(e))
show("4c after")

# ── 5. `raise ... from ...` inside except ───────────────────────────────────
try:
    try:
        raise ValueError("cause")
    except ValueError as c:
        raise KeyError("from") from c
except KeyError as e:
    show("5 inside")
    print("5 chain:", chain(e))
show("5 after")

try:
    try:
        raise ValueError("ctx")
    except ValueError:
        raise KeyError("from-none") from None
except KeyError as e:
    show("5b inside")
    print("5b chain:", chain(e))
show("5b after")


# ── 6. Exception raised by a helper called from an except body ─────────────
def helper_raises():
    show("6 helper sees")
    raise KeyError("helper")


try:
    try:
        raise ValueError("h")
    except ValueError:
        helper_raises()
except KeyError as e:
    show("6 inside")
    print("6 chain:", chain(e))
show("6 after")


def helper_with_handler():
    try:
        raise ValueError("in-helper")
    except ValueError:
        try:
            raise TypeError("deeper")
        except TypeError:
            raise KeyError("escapes")


try:
    raise RuntimeError("outer6")
except RuntimeError:
    try:
        helper_with_handler()
    except KeyError as e:
        show("6b inside")
        print("6b chain:", chain(e))
    show("6b after")
show("6b top")


def helper_catches_own():
    try:
        try:
            raise ValueError("own")
        except ValueError:
            raise KeyError("own2")
    except KeyError:
        show("6c helper inside")
    show("6c helper after")
    return "done"


try:
    raise RuntimeError("caller6c")
except RuntimeError:
    print("6c:", helper_catches_own())
    show("6c caller")
show("6c top")


# ── 7. return out of except blocks ──────────────────────────────────────────
def return_from_except():
    try:
        raise ValueError("ret")
    except ValueError:
        return repr(sys.exception())


def return_from_nested_excepts():
    try:
        raise ValueError("a")
    except ValueError:
        try:
            raise TypeError("b")
        except TypeError:
            try:
                raise KeyError("c")
            except KeyError:
                return repr(sys.exception())


def return_after_inner_raise():
    try:
        try:
            raise ValueError("x")
        except ValueError:
            raise KeyError("y")
    except KeyError:
        return repr(sys.exception())


print("7:", return_from_except())
show("7 after return_from_except")
print("7b:", return_from_nested_excepts())
show("7b after")
print("7c:", return_after_inner_raise())
show("7c after")

try:
    raise RuntimeError("outer7")
except RuntimeError:
    print("7d:", return_from_nested_excepts())
    show("7d after")
    print("7e:", return_after_inner_raise())
    show("7e after")
show("7 top")


def return_from_except_in_finally():
    try:
        try:
            raise ValueError("rf")
        except ValueError:
            return repr(sys.exception())
    finally:
        show("7f finally")


print("7f:", return_from_except_in_finally())
show("7f after")

# ── 8. break / continue out of except blocks ────────────────────────────────
for i in range(2):
    try:
        raise ValueError(i)
    except ValueError:
        if i == 0:
            continue
        break
show("8 after loop")

for i in range(3):
    try:
        raise ValueError("outer-loop")
    except ValueError:
        try:
            raise TypeError("inner-loop")
        except TypeError:
            if i < 2:
                continue
            break
show("8b after loop")

try:
    raise RuntimeError("outer8")
except RuntimeError:
    while True:
        try:
            try:
                raise ValueError("w")
            except ValueError:
                raise KeyError("wk")
        except KeyError:
            break
    show("8c after break")
show("8c top")

for i in range(2):
    try:
        try:
            raise ValueError("cont")
        except ValueError:
            raise KeyError("cont2")
    except KeyError:
        show(f"8d iteration {i}")
        continue
show("8d after loop")

# ── 9. except inside finally, finally during unwind out of except ───────────
try:
    try:
        try:
            raise ValueError("f1")
        except ValueError:
            raise KeyError("f2")
        finally:
            show("9 finally during unwind")
            try:
                raise TypeError("in-finally")
            except TypeError:
                show("9 except in finally")
            show("9 finally after except")
    except KeyError as e:
        show("9 caught")
        print("9 chain:", chain(e))
    show("9 after")
except Exception as e:
    print("9 unexpected:", repr(e))
show("9 top")

try:
    raise RuntimeError("outer9")
except RuntimeError:
    try:
        try:
            raise ValueError("g1")
        finally:
            show("9b finally")
            try:
                raise TypeError("g2")
            except TypeError:
                raise KeyError("g3")
    except KeyError as e:
        show("9b caught")
        print("9b chain:", chain(e))
    show("9b after")
show("9b top")

try:
    try:
        pass
    finally:
        try:
            raise ValueError("nf1")
        except ValueError:
            try:
                raise TypeError("nf2")
            except TypeError:
                raise KeyError("nf3")
except KeyError as e:
    show("9c caught")
    print("9c chain:", chain(e))
show("9c after")


# ── 10. except* handlers raising into outer handlers ────────────────────────
def eg(*excs):
    return ExceptionGroup("eg", list(excs))


try:
    try:
        raise eg(ValueError("s1"))
    except* ValueError:
        show("10 in except*")
        raise KeyError("s2")
except* KeyError as g:
    # The naked KeyError is wrapped in a new group; compare its parts, not
    # its repr (the wrapper's args spelling is outside this fixture's scope).
    print("10 outer except*:", sys.exception() is g, type(g).__name__)
    print("10 group:", repr(g.exceptions))
show("10 after")

try:
    try:
        raise eg(ValueError("s1"), TypeError("s2"))
    except* ValueError:
        raise KeyError("from-star")
    except* TypeError:
        show("10b second handler")
except (ExceptionGroup, KeyError) as g:
    show("10b plain outer")
    print("10b chain:", chain(g))
show("10b after")

try:
    raise RuntimeError("outer10")
except RuntimeError:
    try:
        try:
            raise ValueError("plain")
        except ValueError:
            raise eg(KeyError("grp"))
    except* KeyError as g:
        show("10c except* catching plain-raised group")
        print("10c group:", repr(g.exceptions))
    show("10c after")
show("10c top")

try:
    try:
        raise eg(ValueError("rr*"))
    except* ValueError:
        raise
except* ValueError as g:
    show("10d reraise caught")
    print("10d group:", repr(g.exceptions))
show("10d after")

# ── 11. Generators ──────────────────────────────────────────────────────────
def gen_raise_in_except():
    try:
        try:
            raise ValueError("gv")
        except ValueError:
            raise KeyError("gk")
    except KeyError:
        yield repr(sys.exception())
    yield repr(sys.exception())


print("11:", list(gen_raise_in_except()))
show("11 after")


def gen_yield_inside_nested_excepts():
    try:
        raise ValueError("y1")
    except ValueError:
        try:
            raise TypeError("y2")
        except TypeError:
            yield repr(sys.exception())
        yield repr(sys.exception())
    yield repr(sys.exception())


g = gen_yield_inside_nested_excepts()
print("11b:", next(g))
show("11b between")
print("11b:", next(g))
print("11b:", next(g))
show("11b after")


def gen_escapes_from_except():
    try:
        raise ValueError("ge")
    except ValueError:
        yield "in except"
        raise KeyError("escape")


try:
    for item in gen_escapes_from_except():
        show(f"11c loop {item}")
except KeyError as e:
    show("11c caught")
    print("11c chain:", chain(e))
show("11c after")

# ── 12. with-statement suppression around raise in except ───────────────────
class Suppress:
    def __enter__(self):
        return self

    def __exit__(self, tp, val, tb):
        show("12 __exit__ sees")
        return True


with Suppress():
    try:
        raise ValueError("w1")
    except ValueError:
        raise KeyError("w2")
show("12 after with")

try:
    raise RuntimeError("outer12")
except RuntimeError:
    with Suppress():
        try:
            raise ValueError("w3")
        except ValueError:
            raise KeyError("w4")
    show("12b after with")
show("12b top")

# ── 13. Later raises get the right implicit __context__ ─────────────────────
try:
    try:
        raise ValueError("stale")
    except ValueError:
        raise KeyError("k13")
except KeyError:
    pass
try:
    raise IndexError("fresh")
except IndexError as e:
    print("13 chain:", chain(e))
show("13 after")

try:
    raise RuntimeError("outer13")
except RuntimeError:
    try:
        try:
            raise ValueError("stale")
        except ValueError:
            raise KeyError("k13b")
    except KeyError:
        pass
    try:
        raise IndexError("fresh-b")
    except IndexError as e:
        print("13b chain:", chain(e))
show("13b after")

# ── 14. Unmatched inner handler falls through to outer ──────────────────────
try:
    try:
        try:
            raise ValueError("u1")
        except ValueError:
            raise KeyError("u2")
    except TypeError:
        print("14 wrong handler")
except KeyError as e:
    show("14 inside")
    print("14 chain:", chain(e))
show("14 after")


# ── 15. Class body and comprehension inside except ──────────────────────────
try:
    try:
        raise ValueError("c1")
    except ValueError:
        class C:
            seen = repr(sys.exception())
            raise KeyError("from-class")
except KeyError as e:
    show("15 inside")
    print("15 chain:", chain(e))
show("15 after")

try:
    try:
        raise ValueError("lc")
    except ValueError:
        [1 // 0 for _ in range(1)]
except ZeroDivisionError as e:
    show("15b inside")
    print("15b chain:", chain(e))
show("15b after")

# ── 16. break / continue / return inside a finally run by an exception ──────
for i in range(2):
    try:
        raise ValueError("fin-break")
    finally:
        show(f"16 finally {i}")
        break
show("16 after break")

for i in range(2):
    try:
        try:
            raise ValueError("fin-cont")
        except ValueError:
            raise KeyError("fin-cont2")
    finally:
        show(f"16b finally {i}")
        continue
show("16b after continue")


def return_in_finally():
    try:
        try:
            raise ValueError("fr1")
        except ValueError:
            raise KeyError("fr2")
    finally:
        return repr(sys.exception())


try:
    raise RuntimeError("outer16")
except RuntimeError:
    print("16c:", return_in_finally())
    show("16c after")
show("16c top")


# ── 17. Bare raise of the caller's exception inside a handler-owning frame ──
def reraise_callers():
    try:
        raise
    except ValueError:
        show("17 caught caller's exception")
    show("17 after own handler")


try:
    raise ValueError("callers")
except ValueError:
    reraise_callers()
    show("17 caller after call")
show("17 top")


# ── 18. generator.throw() into a suspended except body ──────────────────────
def gen_throw_target():
    try:
        raise ValueError("gt1")
    except ValueError:
        try:
            yield "suspended"
        except KeyError:
            show("18 inner caught thrown")
        yield repr(sys.exception())


g = gen_throw_target()
print("18:", next(g))
print("18:", g.throw(KeyError("thrown")))
show("18 after")


def gen_throw_escapes():
    try:
        raise ValueError("ge1")
    except ValueError:
        yield "suspended"


g = gen_throw_escapes()
next(g)
try:
    g.throw(KeyError("ge2"))
except KeyError as e:
    show("18b caught")
    print("18b chain:", chain(e))
show("18b after")


# ── 19. Coroutine raising out of an except body ─────────────────────────────
async def coro_raises():
    try:
        raise ValueError("co1")
    except ValueError:
        raise KeyError("co2")


async def coro_main():
    try:
        await coro_raises()
    except KeyError as e:
        show("19 inside")
        print("19 chain:", chain(e))
    show("19 after")


c = coro_main()
try:
    c.send(None)
except StopIteration:
    pass
show("19 top")

print("done")
