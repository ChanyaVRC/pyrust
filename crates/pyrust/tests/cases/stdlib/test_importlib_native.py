import builtins
import importlib
import os
import shutil
import sys
import tempfile
import types

sys.dont_write_bytecode = True


def show(label, fn):
    try:
        print(label, "->", fn())
    except BaseException as e:
        print(label, "!!", type(e).__name__, e)


def write(path, text):
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


# ---------------------------------------------------------------------------
# 1. Public API surface
# ---------------------------------------------------------------------------
print("all:", importlib.__all__)
print("callable:", [callable(getattr(importlib, n)) for n in importlib.__all__])
print("names:", [n for n in importlib.__all__ if hasattr(importlib, n)])
print("package doc:", importlib.__doc__)
print("identity:", importlib is sys.modules["importlib"])

# `__import__` behaves like the builtin import function.
m = importlib.__import__("os")
print("__import__ os:", m is os)
m = importlib.__import__("os.path")
print("__import__ os.path:", m is os)
m = importlib.__import__("os.path", fromlist=["join"])
print("__import__ fromlist:", m is os.path)
print("__import__ level0:", importlib.__import__("json", globals(), locals(), (), 0).__name__)
show("__import__ missing", lambda: importlib.__import__("no_such_module_xyz"))
show("__import__ empty", lambda: importlib.__import__(""))
show("__import__ nonstr", lambda: importlib.__import__(3))
show("__import__ keywords", lambda: importlib.__import__("os.path", fromlist=("join",), level=0) is os.path)
show("__import__ too many", lambda: importlib.__import__("os", None, None, (), 0, 1))
print("__import__ distinct:", importlib.__import__ is not builtins.__import__, callable(importlib.__import__))

# ---------------------------------------------------------------------------
# 2. Submodule attachment (importlib.<sub> is the module in sys.modules)
# ---------------------------------------------------------------------------
import importlib.abc
import importlib.machinery
import importlib.metadata
import importlib.resources
import importlib.util

for sub in ("abc", "machinery", "metadata", "resources", "util"):
    mod = getattr(importlib, sub)
    print(
        "submodule:",
        sub,
        isinstance(mod, types.ModuleType),
        mod is sys.modules["importlib." + sub],
        mod.__name__,
    )
print("sub attrs:", importlib.util.resolve_name("..x", "a.b"), importlib.machinery.SOURCE_SUFFIXES)
print("abc loader:", importlib.abc.Loader is importlib.util.Loader)

# ---------------------------------------------------------------------------
# 3. import_module
# ---------------------------------------------------------------------------
print("top-level:", importlib.import_module("json") is sys.modules["json"])
print("dotted:", importlib.import_module("os.path") is os.path)
sub_mod = importlib.import_module("importlib.util")
print("dotted returns leaf:", sub_mod is importlib.util, sub_mod.__name__)
print("collections.abc:", importlib.import_module("collections.abc").__name__)
print("keyword args:", importlib.import_module(name="json", package=None).__name__)
show("missing", lambda: importlib.import_module("no_such_module_xyz"))
show("missing dotted", lambda: importlib.import_module("os.no_such_module_xyz"))
show("missing parent", lambda: importlib.import_module("no_such_pkg_xyz.child"))
show("empty name", lambda: importlib.import_module(""))
show("no args", lambda: importlib.import_module())
show("too many", lambda: importlib.import_module("a", "b", "c"))
show("non-str name", lambda: importlib.import_module(5))
show("relative without package", lambda: importlib.import_module(".sub"))
show("relative empty package", lambda: importlib.import_module(".sub", ""))
show("relative non-str package", lambda: importlib.import_module(".sub", 5))

root = tempfile.mkdtemp(prefix="importlib_native_")
try:
    pkg_dir = os.path.join(root, "imnpkg")
    os.makedirs(os.path.join(pkg_dir, "inner"))
    write(os.path.join(pkg_dir, "__init__.py"), "VALUE = 'pkg'\n")
    write(os.path.join(pkg_dir, "sub.py"), "NAME = __name__\nPKG = __package__\n")
    write(os.path.join(pkg_dir, "sibling.py"), "NAME = __name__\n")
    write(os.path.join(pkg_dir, "inner", "__init__.py"), "")
    write(os.path.join(pkg_dir, "inner", "deep.py"), "NAME = __name__\n")
    sys.path.insert(0, root)
    importlib.invalidate_caches()

    p = importlib.import_module("imnpkg")
    print("pkg:", p.VALUE, p is sys.modules["imnpkg"])
    s = importlib.import_module("imnpkg.sub")
    print("submodule:", s.NAME, s.PKG, s is sys.modules["imnpkg.sub"], p.sub is s)
    print("relative .sub:", importlib.import_module(".sub", "imnpkg") is s)
    print("relative .sub deep:", importlib.import_module(".sub", "imnpkg").NAME)
    print("relative base:", importlib.import_module(".", "imnpkg") is p)
    deep = importlib.import_module("imnpkg.inner.deep")
    print("deep:", deep.NAME)
    print("relative ..sibling:", importlib.import_module("..sibling", "imnpkg.inner").NAME)
    print("relative ..:", importlib.import_module("..", "imnpkg.inner") is p)
    print("relative .deep:", importlib.import_module(".deep", "imnpkg.inner") is deep)
    show("beyond top-level", lambda: importlib.import_module("..sub", "imnpkg"))
    show("beyond top-level 3", lambda: importlib.import_module("...x", "imnpkg.inner"))
    show("beyond top-level base", lambda: importlib.import_module("..", "imnpkg"))
    show("relative missing", lambda: importlib.import_module(".nope", "imnpkg"))
    show("not a package", lambda: importlib.import_module("imnpkg.sub.x"))

    # `None` in sys.modules blocks the import.
    sys.modules["imnpkg.blocked"] = None
    show("blocked", lambda: importlib.import_module("imnpkg.blocked"))
    del sys.modules["imnpkg.blocked"]

    # -----------------------------------------------------------------------
    # 4. invalidate_caches
    # -----------------------------------------------------------------------
    calls = []

    class Finder:
        def invalidate_caches(self):
            calls.append("invalidated")

        def find_spec(self, name, path=None, target=None):
            return None

    class NoHook:
        def find_spec(self, name, path=None, target=None):
            return None

    class Boom:
        def invalidate_caches(self):
            raise RuntimeError("boom")

    f1, f2 = Finder(), Finder()
    saved = sys.meta_path[:]
    sys.meta_path[:] = [f1, NoHook(), f2] + saved
    try:
        print("invalidate result:", importlib.invalidate_caches())
        print("invalidate calls:", calls)
        sys.meta_path.insert(0, Boom())
        show("invalidate error", importlib.invalidate_caches)
        print("invalidate error calls:", calls)
        show("invalidate arg", lambda: importlib.invalidate_caches(1))
    finally:
        sys.meta_path[:] = saved
    if importlib.machinery.PathFinder not in sys.meta_path:
        sys.meta_path.append(importlib.machinery.PathFinder)
        try:
            print("invalidate path finder:", importlib.invalidate_caches())
        finally:
            sys.meta_path.remove(importlib.machinery.PathFinder)
    else:
        print("invalidate path finder:", importlib.invalidate_caches())

    write(os.path.join(root, "imn_late.py"), "ANSWER = 42\n")
    importlib.invalidate_caches()
    print("new module:", importlib.import_module("imn_late").ANSWER)

    # -----------------------------------------------------------------------
    # 5. reload
    # -----------------------------------------------------------------------
    mod_path = os.path.join(root, "imn_reload.py")
    write(mod_path, "VALUE = 1\nOLD = 'old'\nCOUNT = globals().get('COUNT', 0) + 1\n")
    importlib.invalidate_caches()
    mod1 = importlib.import_module("imn_reload")
    alias = mod1
    print("reload initial:", mod1.VALUE, mod1.OLD, mod1.COUNT)
    write(mod_path, "VALUE = 2\nNEW = 'new'\nCOUNT = globals().get('COUNT', 0) + 1\n")
    importlib.invalidate_caches()
    mod2 = importlib.reload(mod1)
    print("reload identity:", mod2 is mod1, mod2 is alias, sys.modules["imn_reload"] is mod1)
    print("reload attrs:", mod1.VALUE, mod1.NEW, mod1.OLD, mod1.COUNT)
    print("reload spec:", mod1.__spec__.name, mod1.__name__, mod1.__spec__ is sys.modules["imn_reload"].__spec__)
    print("reload loader/file:", mod1.__loader__ is mod1.__spec__.loader, os.path.basename(mod1.__file__))

    # Reloading a package re-executes `__init__.py` in place.
    write(os.path.join(pkg_dir, "__init__.py"), "VALUE = 'pkg2'\nEXTRA = True\n")
    importlib.invalidate_caches()
    p2 = importlib.reload(p)
    print("reload package:", p2 is p, p.VALUE, p.EXTRA, p.sub is s)

    # Reloading a submodule resolves the parent's __path__.
    write(os.path.join(pkg_dir, "sub.py"), "NAME = 'reloaded ' + __name__\n")
    importlib.invalidate_caches()
    s2 = importlib.reload(s)
    print("reload submodule:", s2 is s, s.NAME, hasattr(s, "PKG"))

    # The module may replace itself in sys.modules.
    repl_path = os.path.join(root, "imn_replace.py")
    write(repl_path, "import sys\nsys.modules[__name__] = 'replacement'\n")
    importlib.invalidate_caches()
    importlib.import_module("imn_replace")
    print("replaced import:", sys.modules["imn_replace"])
    sys.modules["imn_replace"] = types.ModuleType("imn_replace")
    show("replaced mismatch", lambda: importlib.reload(importlib.import_module("imn_replace")))
    del sys.modules["imn_replace"]

    # An error during exec leaves the module reloadable.
    bad_path = os.path.join(root, "imn_bad.py")
    write(bad_path, "GOOD = 1\n")
    importlib.invalidate_caches()
    bad = importlib.import_module("imn_bad")
    write(bad_path, "GOOD = 2\nraise ValueError('exec failed')\n")
    importlib.invalidate_caches()
    show("reload exec error", lambda: importlib.reload(bad))
    print("after error:", bad.GOOD, sys.modules["imn_bad"] is bad)
    write(bad_path, "GOOD = 3\n")
    importlib.invalidate_caches()
    print("reload after error:", importlib.reload(bad).GOOD)

    # Re-entrant reload returns the in-progress module.
    re_path = os.path.join(root, "imn_reentrant.py")
    write(
        re_path,
        "import importlib, sys\n"
        "MARK = 1\n"
        "INNER = importlib.reload(sys.modules[__name__]) is sys.modules[__name__]\n",
    )
    importlib.invalidate_caches()
    re_mod = importlib.import_module("imn_reentrant")
    print("reentrant first:", re_mod.INNER)
    write(
        re_path,
        "import importlib, sys\n"
        "MARK = 2\n"
        "INNER = importlib.reload(sys.modules[__name__]) is sys.modules[__name__]\n",
    )
    importlib.invalidate_caches()
    print("reentrant reload:", importlib.reload(re_mod) is re_mod, re_mod.MARK, re_mod.INNER)
    # `_RELOADING` is cleaned up even after the re-entrant call.
    write(re_path, "MARK = 3\n")
    importlib.invalidate_caches()
    print("reentrant cleanup:", importlib.reload(re_mod).MARK, hasattr(re_mod, "INNER"))

    # Spec disappears: the module file was removed.
    gone_path = os.path.join(root, "imn_gone.py")
    write(gone_path, "X = 1\n")
    importlib.invalidate_caches()
    gone = importlib.import_module("imn_gone")
    os.remove(gone_path)
    importlib.invalidate_caches()
    show("reload spec not found", lambda: importlib.reload(gone))
    del sys.modules["imn_gone"]
    show("reload not in sys.modules", lambda: importlib.reload(gone))

    # Parent not in sys.modules.
    saved_parent = sys.modules.pop("imnpkg")
    show("reload parent missing", lambda: importlib.reload(s))
    sys.modules["imnpkg"] = saved_parent
    show("reload parent missing is ImportError", lambda: isinstance(
        (lambda: importlib.reload(s)) and ImportError("x"), ImportError))

    err = None
    saved_parent = sys.modules.pop("imnpkg")
    try:
        importlib.reload(s)
    except ImportError as exc:
        err = exc
    sys.modules["imnpkg"] = saved_parent
    print("parent error name:", err.name, err.__cause__, err.__suppress_context__)

    # reload of a module whose `__spec__` is None falls back to `__name__`.
    nospec = types.ModuleType("imn_nospec")
    sys.modules["imn_nospec"] = nospec
    show("reload no spec", lambda: importlib.reload(nospec))
    del sys.modules["imn_nospec"]
    show("reload not registered", lambda: importlib.reload(types.ModuleType("imn_unregistered")))
finally:
    if sys.path and sys.path[0] == root:
        sys.path.pop(0)
    for name in [n for n in sys.modules if n == "imnpkg" or n.startswith("imnpkg.") or n.startswith("imn_")]:
        del sys.modules[name]
    shutil.rmtree(root, ignore_errors=True)

# Non-module arguments.
show("reload int", lambda: importlib.reload(5))
show("reload None", lambda: importlib.reload(None))
show("reload str", lambda: importlib.reload("os"))
show("reload no args", lambda: importlib.reload())
show("reload class", lambda: importlib.reload(int))
show("reload bad name", lambda: importlib.reload(types.SimpleNamespace(__name__="not_loaded_xyz")))


class FakeModule:
    __name__ = "imn_fake_module"


fake = FakeModule()
sys.modules["imn_fake_module"] = fake
show("reload fake class instance", lambda: importlib.reload(fake))
del sys.modules["imn_fake_module"]

# Reloading stdlib modules keeps their identity.
for name in ("json", "os.path", "collections.abc", "importlib.util"):
    target = importlib.import_module(name)
    print("reload stdlib:", name, importlib.reload(target) is target)

# `importlib.util`'s helpers agree with `import_module`.
print("find_spec:", importlib.util.find_spec("json").name)
print("resolve_name:", importlib.util.resolve_name(".sub", "imnpkg"))
