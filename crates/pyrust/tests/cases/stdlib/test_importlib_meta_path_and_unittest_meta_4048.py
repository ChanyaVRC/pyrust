# Issue #4048 (N10): CPython 3.12.3's import-system metadata.
#
# - `sys.meta_path` starts as `[BuiltinImporter, FrozenImporter, PathFinder]`
#   and keeps CPython's ordering for user finders (`insert(0, ...)` runs
#   before the defaults, `append(...)` only sees what they miss).
# - `PathFinder.find_spec`, `BuiltinImporter.find_spec` and
#   `importlib.util.find_spec` resolve stdlib modules.
# - `sys.builtin_module_names` is CPython's sorted tuple for the platform.
# - The `unittest.*` submodules carry `__spec__`, `__loader__`,
#   `__package__` and `__doc__`.
#
# PyRust compiles the stdlib in, so a module CPython loads from `Lib/*.py`
# has a built-in spec here (issue #3851): only loader-independent fields of
# such specs are printed.

import builtins
import importlib
import importlib.machinery as machinery
import importlib.util as util
import os
import pkgutil
import subprocess
import sys

import _frozen_importlib
import _frozen_importlib_external

DEFAULTS = (machinery.BuiltinImporter, machinery.FrozenImporter, machinery.PathFinder)


def default_names(finders):
    return [f.__name__ for f in finders if any(f is d for d in DEFAULTS)]


# -- 1. sys.meta_path ---------------------------------------------------------

print("== sys.meta_path")
print("defaults:", default_names(sys.meta_path))
positions = [sys.meta_path.index(d) for d in DEFAULTS]
print("ordered:", positions == sorted(positions))
print("last is PathFinder:", sys.meta_path[-1] is machinery.PathFinder)
print("classes:", [isinstance(d, type) for d in DEFAULTS])
print("modules:", [d.__module__ for d in DEFAULTS])
print("bootstrap identity:",
      machinery.BuiltinImporter is _frozen_importlib.BuiltinImporter,
      machinery.FrozenImporter is _frozen_importlib.FrozenImporter,
      machinery.PathFinder is _frozen_importlib_external.PathFinder)
print("list type:", type(sys.meta_path).__name__)
print("pkgutil.iter_importers:", default_names(pkgutil.iter_importers()))

# Without `site`, the startup list is exactly CPython's three finders.
out = subprocess.run(
    [sys.executable, "-I", "-S", "-c",
     "import sys; print([f.__name__ for f in sys.meta_path])"],
    capture_output=True, text=True,
)
print("isolated startup:", out.stdout.strip(), out.returncode)


# -- 2. user finders keep CPython's ordering ---------------------------------

class Loader:
    def __init__(self, value):
        self.value = value

    def create_module(self, spec):
        return None

    def exec_module(self, module):
        module.VALUE = self.value


class Recorder:
    def __init__(self, serves, value):
        self.serves = serves
        self.value = value
        self.calls = []

    def find_spec(self, name, path, target=None):
        self.calls.append(name)
        if name in self.serves:
            return util.spec_from_loader(name, Loader(self.value))
        return None


WATCHED = {"virt_4048_front", "virt_4048_back", "colorsys", "keyword"}


def watched(calls):
    return [name for name in calls if name in WATCHED]


print("== user finders")
front = Recorder({"virt_4048_front", "colorsys"}, "front")
back = Recorder({"virt_4048_back", "keyword"}, "back")
sys.meta_path.insert(0, front)
sys.meta_path.append(back)
try:
    print("meta_path:", sys.meta_path[0] is front, sys.meta_path[-1] is back,
          default_names(sys.meta_path))

    import virt_4048_front
    print("front module:", virt_4048_front.VALUE, virt_4048_front.__spec__.name,
          sys.modules["virt_4048_front"] is virt_4048_front)

    # A finder before the defaults shadows a stdlib module ...
    sys.modules.pop("colorsys", None)
    import colorsys
    print("front shadows stdlib:", getattr(colorsys, "VALUE", None))
    del sys.modules["colorsys"]

    # ... while one after them never sees what the defaults find.
    sys.modules.pop("keyword", None)
    import keyword
    print("back skipped for stdlib:", getattr(keyword, "VALUE", None),
          keyword.iskeyword("def"))

    import virt_4048_back
    print("back module:", virt_4048_back.VALUE, virt_4048_back.__spec__.name)

    # Cached imports never reach a finder again.
    before = (len(front.calls), len(back.calls))
    import virt_4048_front
    import virt_4048_back
    print("cached:", (len(front.calls), len(back.calls)) == before)

    try:
        import no_such_module_4048
    except ModuleNotFoundError as exc:
        print("missing:", exc.name, "no_such_module_4048" in front.calls,
              "no_such_module_4048" in back.calls)

    print("front calls:", watched(front.calls))
    print("back calls:", watched(back.calls))
finally:
    sys.meta_path.remove(front)
    sys.meta_path.remove(back)
    for name in ("virt_4048_front", "virt_4048_back"):
        sys.modules.pop(name, None)
print("restored:", default_names(sys.meta_path), front not in sys.meta_path)


# -- 3. finders resolve stdlib modules ----------------------------------------

import collections.abc
import email
import email.message
import json
import unittest.case

def describe(spec):
    if spec is None:
        return None
    return (type(spec).__name__, spec.name, spec.parent, spec.loader is not None,
            spec.submodule_search_locations is not None)


print("== PathFinder.find_spec")
print("json:", describe(machinery.PathFinder.find_spec("json")))
print("email.message (top level):", machinery.PathFinder.find_spec("email.message"))
print("json.decoder on json.__path__:",
      describe(machinery.PathFinder.find_spec("json.decoder", json.__path__)))
print("email.message on email.__path__:",
      describe(machinery.PathFinder.find_spec("email.message", email.__path__)))
print("sys:", machinery.PathFinder.find_spec("sys"))
print("builtins:", machinery.PathFinder.find_spec("builtins"))
print("missing:", machinery.PathFinder.find_spec("no_such_module_4048"))
print("fresh spec:", machinery.PathFinder.find_spec("json") is not json.__spec__)

print("== BuiltinImporter.find_spec")
for name in ("sys", "builtins", "itertools", "marshal", "_imp", "json", "os",
             "email.message", "no_such_module_4048"):
    spec = machinery.BuiltinImporter.find_spec(name)
    if spec is None:
        print(name, None)
    else:
        print(name, spec.name, spec.loader is machinery.BuiltinImporter, spec.origin,
              spec.submodule_search_locations)

print("== importlib.util.find_spec")
for name in ("sys", "itertools", "json", "email.message", "collections.abc",
             "unittest.case"):
    spec = util.find_spec(name)
    print(name, describe(spec), spec is sys.modules[name].__spec__)
print("sys loader:", util.find_spec("sys").loader is machinery.BuiltinImporter)
sys.modules.pop("colorsys", None)
print("colorsys (not imported):", describe(util.find_spec("colorsys")))
print("missing:", util.find_spec("no_such_module_4048"))
print("missing submodule:", util.find_spec("json.no_such_module_4048"))
print("invalidate_caches:", importlib.invalidate_caches())
import textwrap
print("reload:", importlib.reload(textwrap) is textwrap, importlib.reload(json) is json)


# -- 4. sys.builtin_module_names ----------------------------------------------

print("== sys.builtin_module_names")
names = sys.builtin_module_names
print("type:", type(names).__name__, all(type(n) is str for n in names))
print("sorted:", list(names) == sorted(names), "unique:", len(set(names)) == len(names))
COMMON = (
    "_abc", "_ast", "_codecs", "_collections", "_functools", "_imp", "_io",
    "_locale", "_operator", "_signal", "_sre", "_stat", "_string", "_symtable",
    "_thread", "_tokenize", "_tracemalloc", "_typing", "_warnings", "_weakref",
    "atexit", "builtins", "errno", "faulthandler", "gc", "itertools", "marshal",
    "sys", "time",
)
print("common missing:", [n for n in COMMON if n not in names])
print("os module:", ("nt" in names) == (os.name == "nt"),
      ("posix" in names) == (os.name == "posix"))
windows = sys.platform == "win32"
print("windows-only:", all((n in names) == windows for n in ("msvcrt", "winreg", "_winapi")))
print("file-based stdlib absent:",
      [n for n in ("json", "os", "collections", "email", "unittest", "importlib",
                   "re", "typing") if n in names])
print("all found by BuiltinImporter:",
      all(machinery.BuiltinImporter.find_spec(n) is not None for n in names))
print("none found by PathFinder:",
      [n for n in names if machinery.PathFinder.find_spec(n) is not None])


# -- 5. loaders -----------------------------------------------------------------

print("== loaders")
for module in (sys, builtins):
    spec = module.__spec__
    print(module.__name__, module.__loader__ is machinery.BuiltinImporter,
          spec.loader is module.__loader__, spec.origin, spec.has_location)
print("json:", json.__loader__ is not None, json.__loader__ is json.__spec__.loader,
      json.__spec__.name, json.__spec__.parent)


# -- 6. unittest.* submodules --------------------------------------------------

print("== unittest submodules")
import unittest

for short in ("async_case", "case", "loader", "main", "result", "runner",
              "signals", "suite", "util", "_log"):
    name = "unittest." + short
    module = importlib.import_module(name)
    spec = module.__spec__
    print(name, repr(module.__package__), repr(module.__doc__))
    print("  spec:", type(spec).__name__, spec.name, repr(spec.parent),
          spec.submodule_search_locations)
    print("  loader:", module.__loader__ is not None, module.__loader__ is spec.loader,
          vars(module)["__spec__"] is spec)
    print("  find_spec:", util.find_spec(name) is spec,
          sys.modules[name] is module, getattr(unittest, short) is module)
    print("  head:", list(vars(module))[:5])
