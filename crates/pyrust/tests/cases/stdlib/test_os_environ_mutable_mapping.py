# os.environ — `collections.abc.MutableMapping` API of `os._Environ` (#4317).
#
# Only keys written here are printed; every other process variable differs
# across machines.  `clear()` runs last, against a saved snapshot that is
# restored afterwards.

import collections.abc
import os

PREFIX = "PYRUST_TEST_ENVIRON_MM_4317_"
A, B, C, D = (PREFIX + name for name in "ABCD")


def attempt(label, func):
    try:
        print(label, repr(func()))
    except BaseException as exc:
        print(label, type(exc).__name__)


def ours(mapping):
    return {k: v for k, v in mapping.items() if k.startswith(PREFIX)}


for name in (A, B, C, D):
    os.environ.pop(name, None)

# ── class identity and ABC registration ──────────────────────────────
print("type-is-_Environ", type(os.environ) is os._Environ)
print("isinstance-_Environ", isinstance(os.environ, os._Environ))
print("isinstance-MutableMapping", isinstance(os.environ, collections.abc.MutableMapping))
print("issubclass-MutableMapping", issubclass(os._Environ, collections.abc.MutableMapping))
print("_Environ-module-name", os._Environ.__module__, os._Environ.__name__)

# ── setdefault ───────────────────────────────────────────────────────
print("setdefault-missing", os.environ.setdefault(A, "1"))
print("setdefault-present", os.environ.setdefault(A, "2"))
print("setdefault-visible", os.environ[A])
attempt("setdefault-no-value", lambda: os.environ.setdefault(B))
attempt("setdefault-non-str-value", lambda: os.environ.setdefault(B, 5))
attempt("setdefault-non-str-key", lambda: os.environ.setdefault(5, "x"))
print("setdefault-failed-not-set", B in os.environ)

# ── update ───────────────────────────────────────────────────────────
print("update-result", os.environ.update({B: "b"}, **{C: "c"}))
os.environ.update([(D, "d")])
print("update-visible", ours(os.environ) == {A: "1", B: "b", C: "c", D: "d"})
os.environ.update()
attempt("update-non-iterable", lambda: os.environ.update(1))
attempt("update-non-str-value", lambda: os.environ.update({B: 1}))
attempt("update-two-positional", lambda: os.environ.update({}, {}))

# ── pop / popitem ────────────────────────────────────────────────────
print("pop-present", os.environ.pop(D))
print("pop-removed", D in os.environ)
attempt("pop-missing", lambda: os.environ.pop(D))
print("pop-missing-default", os.environ.pop(D, "dflt"))
attempt("pop-non-str", lambda: os.environ.pop(5))
attempt("pop-no-args", lambda: os.environ.pop())

# ── copy ─────────────────────────────────────────────────────────────
snapshot = os.environ.copy()
print("copy-type", type(snapshot).__name__)
print("copy-contents", ours(snapshot) == {A: "1", B: "b", C: "c"})
snapshot[PREFIX + "ONLY_IN_COPY"] = "x"
print("copy-is-detached", PREFIX + "ONLY_IN_COPY" in os.environ)
os.environ[A] = "changed"
print("copy-is-a-snapshot", snapshot[A])

# ── | and |= ─────────────────────────────────────────────────────────
merged = os.environ | {D: "d"}
print("or-type", type(merged).__name__)
print("or-contents", merged[D], merged[A])
print("or-does-not-write", D in os.environ)
merged = {D: "d", A: "shadowed"} | os.environ
print("ror-type", type(merged).__name__)
print("ror-environ-wins", merged[D], merged[A])
print("or-int", os.environ.__or__(1))
print("ror-int", os.environ.__ror__(1))
print("or-pairs", os.environ.__or__([(D, "d")]))
attempt("or-operator-int", lambda: os.environ | 1)
attempt("ror-operator-int", lambda: 1 | os.environ)

env = os.environ
env |= {D: "ior"}
print("ior-identity", env is os.environ)
print("ior-visible", os.environ[D])
print("ior-method-returns-self", os.environ.__ior__([(D, "pairs")]) is os.environ)
print("ior-pairs-visible", os.environ[D])
attempt("ior-int", lambda: os.environ.__ior__(1))

# ── key / value validation shared with putenv ────────────────────────
attempt("setitem-equals-in-key", lambda: os.environ.__setitem__(PREFIX + "a=b", "c"))
attempt("setitem-empty-key", lambda: os.environ.__setitem__("", "c"))
attempt("setitem-nul-value", lambda: os.environ.__setitem__(A, "c\0"))
attempt("setdefault-equals-in-key", lambda: os.environ.setdefault(PREFIX + "a=b", "c"))
attempt("update-equals-in-key", lambda: os.environ.update({PREFIX + "a=b": "c"}))
print("validation-left-value", os.environ[A])

# ── encode/decode helpers ────────────────────────────────────────────
print("encode-roundtrip-key", os.environ.decodekey(os.environ.encodekey("abc")) in ("abc", "ABC"))
print("encode-roundtrip-value", os.environ.decodevalue(os.environ.encodevalue("abc")))
attempt("encodekey-int", lambda: os.environ.encodekey(5))
attempt("encodevalue-int", lambda: os.environ.encodevalue(5))
print("encodekey-type", type(os.environ.encodekey("abc")).__name__)
print("encodevalue-type", type(os.environ.encodevalue("abc")).__name__)

# ── popitem / clear (destructive: snapshot is restored) ──────────────
saved = os.environ.copy()
try:
    count = len(os.environ)
    key, value = os.environ.popitem()
    print("popitem-removed", key not in os.environ, len(os.environ) == count - 1)
    print("popitem-pair-was-live", saved[key] == value)
    print("clear-result", os.environ.clear())
    print("clear-empty", len(os.environ), list(os.environ))
    attempt("popitem-empty", lambda: os.environ.popitem())
    print("clear-again", os.environ.clear())
    print("pop-after-clear", os.environ.pop(A, "gone"))
finally:
    os.environ.update(saved)

print("restored", ours(os.environ) == {A: "changed", B: "b", C: "c", D: "pairs"})
print("restored-len", len(os.environ) == len(saved))

for name in (A, B, C, D):
    os.environ.pop(name, None)
