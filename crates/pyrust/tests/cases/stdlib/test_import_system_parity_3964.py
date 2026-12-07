# Differential CPython 3.12.3 parity test for issue #3964 (U47):
# 1. FileFinder path hook in sys.path_hooks & sys.path_importer_cache population
# 2. _NamespacePath for PEP 420 namespace packages
# 3. Sourceless .pyc import (top-level & package)
# 4. importlib._bootstrap, importlib._bootstrap_external, importlib._abc, and
#    _frozen_importlib.__name__ parity

import sys
import _frozen_importlib
import _frozen_importlib_external

# --- 4a. _frozen_importlib* names BEFORE importing importlib -----------------
print(
    "before_importlib:",
    _frozen_importlib.__name__,
    _frozen_importlib.__package__,
    _frozen_importlib_external.__name__,
    _frozen_importlib_external.__package__,
    "_frozen_importlib" in sys.modules,
    "_frozen_importlib_external" in sys.modules,
)

import abc
import importlib
import importlib._abc
import importlib._bootstrap
import importlib._bootstrap_external
import importlib.abc
import importlib.machinery
import importlib.metadata
import importlib.util
import os
import py_compile
import shutil
import tempfile
import warnings
import zipimport

# --- 4b. importlib._bootstrap*, importlib._abc, and identity parity ----------
print(
    "after_importlib:",
    _frozen_importlib.__name__,
    _frozen_importlib.__package__,
    _frozen_importlib_external.__name__,
    _frozen_importlib_external.__package__,
)
print(
    "bootstrap_identity:",
    importlib._bootstrap is _frozen_importlib,
    importlib._bootstrap is sys.modules["importlib._bootstrap"],
    importlib._bootstrap is sys.modules["_frozen_importlib"],
    importlib._bootstrap_external is _frozen_importlib_external,
    importlib._bootstrap_external is sys.modules["importlib._bootstrap_external"],
    importlib._bootstrap_external is sys.modules["_frozen_importlib_external"],
)
print(
    "bootstrap_exports:",
    importlib.machinery.FileFinder is importlib._bootstrap_external.FileFinder,
    importlib.machinery.ModuleSpec is importlib._bootstrap.ModuleSpec,
    importlib.machinery.SourcelessFileLoader is importlib._bootstrap_external.SourcelessFileLoader,
    importlib.util.spec_from_file_location is importlib._bootstrap_external.spec_from_file_location,
    importlib.util.spec_from_loader is importlib._bootstrap.spec_from_loader,
    importlib._pack_uint32(0x12345678),
    importlib._unpack_uint32(b"\x78\x56\x34\x12"),
)
print(
    "private_abc:",
    importlib._abc.__name__,
    importlib._abc.__package__,
    importlib._abc._bootstrap is importlib._bootstrap,
    importlib._abc.abc is abc,
    importlib._abc.Loader is importlib.abc.Loader,
    importlib._abc.Loader is importlib.util.Loader,
    type(importlib._abc.Loader) is abc.ABCMeta,
    importlib._abc.Loader.__bases__ == (object,),
    importlib._abc.Loader().create_module(None),
    issubclass(importlib.machinery.SourceFileLoader, importlib._abc.Loader),
    issubclass(importlib.machinery.SourcelessFileLoader, importlib._abc.Loader),
    issubclass(importlib.machinery.NamespaceLoader, importlib._abc.Loader),
)

try:
    importlib._abc.Loader().load_module("no_exec_3964")
    print("loader_no_exec: unexpected")
except ImportError:
    print("loader_no_exec: ImportError")


class ShimLoader(importlib._abc.Loader):
    def exec_module(self, module):
        module.SHIM_OK = 99


with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    shim_mod = ShimLoader().load_module("shim_mod_3964")
print(
    "loader_shim:",
    shim_mod.SHIM_OK,
    sys.modules["shim_mod_3964"] is shim_mod,
    any(w.category is DeprecationWarning for w in caught),
)
sys.modules.pop("shim_mod_3964", None)

# --- 1. sys.path_hooks & sys.path_importer_cache -----------------------------
print(
    "path_hooks:",
    len(sys.path_hooks) >= 2,
    sys.path_hooks[0] is zipimport.zipimporter,
    sys.path_hooks[1].__name__,
    sys.path_hooks[1].__qualname__,
    sys.path_hooks[1].__module__,
)

ff_hook = sys.path_hooks[1]
with tempfile.TemporaryDirectory() as td:
    def norm(p):
        return os.path.relpath(p, td).replace("\\", "/")

    valid_dir = os.path.join(td, "valid_dir")
    os.makedirs(valid_dir)
    missing_dir = os.path.join(td, "does_not_exist_3964")
    plain_file = os.path.join(td, "plain.txt")
    with open(plain_file, "w", encoding="utf-8") as fp:
        fp.write("hello")

    finder = ff_hook(valid_dir)
    print(
        "hook_valid:",
        isinstance(finder, importlib.machinery.FileFinder),
        finder.path == valid_dir,
    )
    for label, bad_path in [("missing", missing_dir), ("file", plain_file)]:
        try:
            ff_hook(bad_path)
            print(f"hook_{label}: unexpected")
        except ImportError as exc:
            print(f"hook_{label}:", str(exc), exc.path == bad_path)

    mod_a_path = os.path.join(valid_dir, "cached_mod_3964.py")
    with open(mod_a_path, "w", encoding="utf-8") as fp:
        fp.write("VAL = 123\n")

    sys.path.insert(0, valid_dir)
    sys.path.insert(0, missing_dir)
    try:
        import cached_mod_3964

        cached_finder = sys.path_importer_cache.get(valid_dir)
        print(
            "cache_populated:",
            cached_mod_3964.VAL,
            valid_dir in sys.path_importer_cache,
            isinstance(cached_finder, importlib.machinery.FileFinder),
            cached_finder.path == valid_dir,
            missing_dir in sys.path_importer_cache,
            sys.path_importer_cache.get(missing_dir) is None,
        )

        # invalidate_caches drops None entries and resets FileFinder._path_mtime
        epoch_before = importlib._bootstrap_external._NamespacePath._epoch
        importlib.invalidate_caches()
        epoch_after = importlib._bootstrap_external._NamespacePath._epoch
        print(
            "invalidate_caches:",
            missing_dir in sys.path_importer_cache,
            valid_dir in sys.path_importer_cache,
            sys.path_importer_cache[valid_dir]._path_mtime,
            epoch_after > epoch_before,
        )

        # Newly created module in cached directory is discoverable after invalidate_caches
        mod_b_path = os.path.join(valid_dir, "late_mod_3964.py")
        with open(mod_b_path, "w", encoding="utf-8") as fp:
            fp.write("LATE = 456\n")
        importlib.invalidate_caches()
        import late_mod_3964
        print("late_import:", late_mod_3964.LATE)
    finally:
        sys.path.remove(valid_dir)
        sys.path.remove(missing_dir)
        sys.path_importer_cache.pop(valid_dir, None)
        sys.path_importer_cache.pop(missing_dir, None)
        for k in ("cached_mod_3964", "late_mod_3964"):
            sys.modules.pop(k, None)

# --- 2. _NamespacePath for namespace packages --------------------------------
NP = importlib._bootstrap_external._NamespacePath
print("ns_path_cls:", NP is _frozen_importlib_external._NamespacePath, NP.__name__, NP.__module__)

with tempfile.TemporaryDirectory() as td:
    def norm(p):
        return os.path.relpath(p, td).replace("\\", "/")

    d1 = os.path.join(td, "d1")
    d2 = os.path.join(td, "d2")
    os.makedirs(os.path.join(d1, "nspkg3964", "sub"))
    with open(os.path.join(d1, "nspkg3964", "a.py"), "w", encoding="utf-8") as fp:
        fp.write("A = 10\n")
    with open(os.path.join(d1, "nspkg3964", "sub", "x.py"), "w", encoding="utf-8") as fp:
        fp.write("X = 11\n")

    sys.path.insert(0, d1)
    try:
        import nspkg3964
        p = nspkg3964.__path__
        d1_ns = os.path.join(d1, "nspkg3964")
        print(
            "ns_type:",
            isinstance(p, NP),
            type(p) is not list,
            p is nspkg3964.__spec__.submodule_search_locations,
            p is nspkg3964.__loader__._path,
            nspkg3964.__file__,
        )
        print(
            "ns_seq:",
            len(p),
            [norm(x) for x in p],
            norm(p[0]),
            [norm(x) for x in p[:]],
            d1_ns in p,
            "missing" in p,
            p == list(p),
            p._name,
            p._find_parent_path_names(),
            p._get_parent_path() is sys.path,
            repr(p).startswith("_NamespacePath(["),
        )

        # Dynamic directory addition -> recalculation
        os.makedirs(os.path.join(d2, "nspkg3964", "sub"))
        with open(os.path.join(d2, "nspkg3964", "b.py"), "w", encoding="utf-8") as fp:
            fp.write("B = 20\n")
        with open(os.path.join(d2, "nspkg3964", "sub", "y.py"), "w", encoding="utf-8") as fp:
            fp.write("Y = 22\n")
        sys.path.insert(0, d2)

        print("ns_dynamic:", len(p), [norm(x) for x in p])
        import nspkg3964.a
        import nspkg3964.b
        import nspkg3964.sub
        import nspkg3964.sub.x
        import nspkg3964.sub.y
        sub_p = nspkg3964.sub.__path__
        print(
            "ns_sub:",
            nspkg3964.a.A,
            nspkg3964.b.B,
            nspkg3964.sub.x.X,
            nspkg3964.sub.y.Y,
            isinstance(sub_p, NP),
            sub_p._find_parent_path_names(),
            [norm(x) for x in sub_p],
        )

        # Mutation via append / __setitem__ and reset via invalidate_caches()
        p.append("manual_extra")
        print("ns_append:", len(p), p[-1])
        p[0] = "manual_override"
        print("ns_setitem:", p[0])
        importlib.invalidate_caches()
        print("ns_after_invalidate:", len(p), [norm(x) for x in p])
    finally:
        for d in (d1, d2):
            if d in sys.path:
                sys.path.remove(d)
            sys.path_importer_cache.pop(d, None)
            sys.path_importer_cache.pop(os.path.join(d, "nspkg3964"), None)
            sys.path_importer_cache.pop(os.path.join(d, "nspkg3964", "sub"), None)
        for k in list(sys.modules):
            if k == "nspkg3964" or k.startswith("nspkg3964."):
                del sys.modules[k]

# --- 3. Sourceless .pyc import -----------------------------------------------
with tempfile.TemporaryDirectory() as td:
    def norm(p):
        return os.path.relpath(p, td).replace("\\", "/")

    # 3a. Top-level sourceless module via py_compile(cfile=...)
    src_mod = os.path.join(td, "slmod3964.py")
    pyc_mod = os.path.join(td, "slmod3964.pyc")
    with open(src_mod, "w", encoding="utf-8") as fp:
        fp.write(
            "VALUE = 42\n"
            "def compute(n):\n"
            "    base = VALUE\n"
            "    def inner(k):\n"
            "        return base + n + k\n"
            "    return inner(3)\n"
            "class Box:\n"
            "    def __init__(self, v):\n"
            "        self.v = v\n"
            "def meta():\n"
            "    return __name__, __file__, __cached__\n"
        )
    py_compile.compile(src_mod, cfile=pyc_mod, doraise=True)
    os.remove(src_mod)

    # 3b. Compile to __pycache__, copy to <mod>.pyc, remove .py
    src_copy = os.path.join(td, "slcopy3964.py")
    pyc_copy = os.path.join(td, "slcopy3964.pyc")
    with open(src_copy, "w", encoding="utf-8") as fp:
        fp.write("COPIED = 'yes'\n")
    cached_copy = py_compile.compile(src_copy, doraise=True)
    shutil.copyfile(cached_copy, pyc_copy)
    os.remove(src_copy)

    # 3c. __pycache__-only (no .py, no direct .pyc) must fail with ModuleNotFoundError
    src_onlycache = os.path.join(td, "slcacheonly3964.py")
    with open(src_onlycache, "w", encoding="utf-8") as fp:
        fp.write("NOPE = 1\n")
    py_compile.compile(src_onlycache, doraise=True)
    os.remove(src_onlycache)

    # 3d. Sourceless package (__init__.pyc + submodule .pyc + relative import)
    pkg_dir = os.path.join(td, "slpkg3964")
    os.makedirs(pkg_dir)
    pkg_init_py = os.path.join(pkg_dir, "__init__.py")
    pkg_init_pyc = os.path.join(pkg_dir, "__init__.pyc")
    pkg_sub_py = os.path.join(pkg_dir, "helper.py")
    pkg_sub_pyc = os.path.join(pkg_dir, "helper.pyc")
    with open(pkg_sub_py, "w", encoding="utf-8") as fp:
        fp.write("HELPER_VAL = 77\n")
    with open(pkg_init_py, "w", encoding="utf-8") as fp:
        fp.write("from . import helper\nPKG_VAL = helper.HELPER_VAL + 1\n")
    py_compile.compile(pkg_sub_py, cfile=pkg_sub_pyc, doraise=True)
    py_compile.compile(pkg_init_py, cfile=pkg_init_pyc, doraise=True)
    os.remove(pkg_sub_py)
    os.remove(pkg_init_py)

    sys.path.insert(0, td)
    try:
        import slmod3964
        m_name, m_file, m_cached = slmod3964.meta()
        print(
            "slmod:",
            slmod3964.VALUE,
            slmod3964.compute(5),
            slmod3964.Box(9).v,
            m_name,
            norm(m_file),
            norm(m_cached),
            slmod3964.__file__ == pyc_mod,
            slmod3964.__cached__ == pyc_mod,
            isinstance(slmod3964.__loader__, importlib.machinery.SourcelessFileLoader),
            slmod3964.__loader__.get_source("slmod3964"),
            slmod3964.__loader__.is_package("slmod3964"),
            slmod3964.__spec__.origin == pyc_mod,
            slmod3964.__spec__.cached == pyc_mod,
        )

        import slcopy3964
        print("slcopy:", slcopy3964.COPIED, isinstance(slcopy3964.__loader__, importlib.machinery.SourcelessFileLoader))

        try:
            import slcacheonly3964
            print("slcacheonly: unexpected")
        except ModuleNotFoundError as exc:
            print("slcacheonly:", type(exc).__name__, exc.name)

        import slpkg3964
        print(
            "slpkg:",
            slpkg3964.PKG_VAL,
            slpkg3964.helper.HELPER_VAL,
            norm(slpkg3964.__file__),
            norm(slpkg3964.__cached__),
            [norm(x) for x in slpkg3964.__path__],
            isinstance(slpkg3964.__loader__, importlib.machinery.SourcelessFileLoader),
            slpkg3964.__loader__.is_package("slpkg3964"),
            isinstance(slpkg3964.helper.__loader__, importlib.machinery.SourcelessFileLoader),
            slpkg3964.helper.__loader__.is_package("slpkg3964.helper"),
        )
    finally:
        sys.path.remove(td)
        sys.path_importer_cache.pop(td, None)
        sys.path_importer_cache.pop(pkg_dir, None)
        for k in ("slmod3964", "slcopy3964", "slpkg3964", "slpkg3964.helper"):
            sys.modules.pop(k, None)

print("done")
