"""typing._SpecialForm rejects subclasses unless they pass _root=True (#4338)."""

import typing


def attempt(label, make):
    try:
        cls = make()
    except TypeError as e:
        print(label, "TypeError", e)
    else:
        print(label, "ok", cls.__name__, issubclass(cls, typing._SpecialForm))


attempt("plain", lambda: type("A", (typing._SpecialForm,), {}))
attempt("root", lambda: type("B", (typing._SpecialForm,), {}, _root=True))
attempt("root-false", lambda: type("C", (typing._SpecialForm,), {}, _root=False))
