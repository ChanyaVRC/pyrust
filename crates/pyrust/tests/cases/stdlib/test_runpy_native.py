# Parity fixture for the native `runpy` module (issue #3597).
#
# Everything printed is deterministic: temporary paths are printed relative
# to their root, warnings are recorded instead of shown, and `sys.argv[0]` /
# `sys.modules` / `sys.path` are checked around every call.

import importlib
import importlib.machinery
import importlib.util
import io
import os
import pathlib
import runpy
import shutil
import sys
import tempfile
import types
import warnings
import zipfile


def catch(fn):
    try:
        result = fn()
    except BaseException as exc:
        return (type(exc).__name__, str(exc))
    return ("OK", result)


def write(path, text="", mode="w", **kw):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, mode, **kw) as f:
        f.write(text)


ROOT = tempfile.mkdtemp(prefix="runpy_native_")


def norm(text):
    return str(text).replace("\\\\", "/").replace("\\", "/")


def rel(text):
    return norm(text).replace(norm(ROOT), "<tmp>").replace(norm(sys.executable), "<exe>")


def restore_main(main, saved):
    namespace = main.__dict__
    for key in [k for k in namespace if k not in saved]:
        del namespace[key]
    namespace.update(saved)


ARGV0 = sys.argv[0]
SYS_PATH = list(sys.path)


def intact(tag):
    print(
        tag,
        "argv0 restored:", sys.argv[0] == ARGV0,
        "path restored:", sys.path == SYS_PATH,
    )


def public(g):
    return sorted(k for k in g if not k.startswith("__"))


# ── 1. Module metadata ─────────────────────────────────────────────────────────

print("all:", runpy.__all__)
print("doc:", runpy.__doc__)
print("globals:", [k for k in vars(runpy) if not k.startswith("__")])
print("imports:", runpy.sys is sys, runpy.importlib is importlib, runpy.io is io, runpy.os is os)
print("ModuleType:", runpy.ModuleType is types.ModuleType)
for name in [
    "run_module",
    "run_path",
    "_run_code",
    "_run_module_code",
    "_get_module_details",
    "_run_module_as_main",
    "_get_main_module_details",
    "_get_code_from_file",
]:
    fn = getattr(runpy, name)
    print("def:", name, fn.__name__, fn.__module__, repr(fn.__doc__))
for name in ["_TempModule", "_ModifiedArgv0", "_Error"]:
    cls = getattr(runpy, name)
    print(
        "class:", name, cls.__name__, cls.__module__,
        [b.__name__ for b in cls.__mro__], repr(cls.__doc__),
    )
print("_Error is Exception:", issubclass(runpy._Error, Exception))
print("not in __all__ -> not star exported:", "_TempModule" not in runpy.__all__)
ns = {}
exec("from runpy import *", ns)
print("star import:", sorted(k for k in ns if not k.startswith("__")))

# ── 2. _TempModule ─────────────────────────────────────────────────────────────

tm = runpy._TempModule("tm_fresh_3597")
print("tm attrs:", list(vars(tm)), tm.mod_name, type(tm.module).__name__, tm.module.__name__, tm._saved_module)
print("tm not yet in sys.modules:", "tm_fresh_3597" in sys.modules)
with tm as entered:
    print("tm entered is self:", entered is tm, sys.modules["tm_fresh_3597"] is tm.module)
print("tm after exit:", "tm_fresh_3597" in sys.modules, tm._saved_module)

original = types.ModuleType("tm_existing_3597")
sys.modules["tm_existing_3597"] = original
tm2 = runpy._TempModule("tm_existing_3597")
with tm2:
    print("tm2 swapped:", sys.modules["tm_existing_3597"] is tm2.module, tm2._saved_module == [original])
print("tm2 restored:", sys.modules["tm_existing_3597"] is original, tm2._saved_module)
del sys.modules["tm_existing_3597"]

tm3 = runpy._TempModule("tm_exc_3597")
print("tm exception:", catch(lambda: tm3.__enter__() and None or tm3.__exit__(ValueError, ValueError("x"), None)))
print("tm3 exit returns None; removed:", "tm_exc_3597" not in sys.modules)


def boom_in_temp():
    with runpy._TempModule("tm_boom_3597"):
        raise ValueError("inside")


print("tm boom:", catch(boom_in_temp), "tm_boom_3597" in sys.modules)
print("tm exit without enter:", catch(lambda: runpy._TempModule("tm_never_3597").__exit__()))
print("tm bad init:", catch(lambda: runpy._TempModule()))
print("tm re-enter:", catch(lambda: [type(x).__name__ for x in (lambda t: (t.__enter__(), t.__enter__(), t.__exit__(), t.__exit__()))(runpy._TempModule("tm_twice_3597"))]))
sys.modules.pop("tm_twice_3597", None)

# ── 3. _ModifiedArgv0 ──────────────────────────────────────────────────────────

m0 = runpy._ModifiedArgv0("replacement")
print("argv0 attrs:", list(vars(m0)), m0.value, m0._saved_value is m0._sentinel)
with m0 as entered:
    print("argv0 entered:", entered, sys.argv[0], m0._saved_value == ARGV0)
    print("argv0 double enter:", catch(m0.__enter__))
print("argv0 after exit:", sys.argv[0] == ARGV0, m0.value is m0._sentinel)
print("argv0 double enter again:", catch(m0.__enter__), sys.argv[0] == ARGV0 or sys.argv[0])
sys.argv[0] = ARGV0


def boom_in_argv0():
    with runpy._ModifiedArgv0("temporary"):
        raise KeyError("inside")


print("argv0 boom:", catch(boom_in_argv0), sys.argv[0] == ARGV0)

saved_argv = sys.argv[:]
sys.argv[:] = []
print("argv0 empty argv:", catch(lambda: runpy._ModifiedArgv0("x").__enter__()))
sys.argv[:] = saved_argv
intact("argv0 final:")

# ── 4. Fixture files ───────────────────────────────────────────────────────────

write(
    os.path.join(ROOT, "mods", "plain_3597.py"),
    '"""Plain docstring."""\n'
    "import sys\n"
    "SEEN = (__name__, __package__, __doc__ is not None, getattr(__spec__, 'name', None), type(__loader__).__name__)\n"
    "SEEN_ARGV0_IS_FILE = sys.argv[0] == __file__\n"
    "SEEN_IN_MODULES = sys.modules.get(__name__) is not None\n"
    "SEEN_MODULE_IS_GLOBALS = (\n"
    "    __name__ in sys.modules and sys.modules[__name__].__dict__ is globals()\n"
    ")\n"
    "SEEN_SEED = globals().get('SEED', 'unset')\n"
    "def func(x):\n"
    "    return x * 2\n",
)
write(os.path.join(ROOT, "mods", "raises_3597.py"), "raise RuntimeError('boom_3597')\n")
write(os.path.join(ROOT, "mods", "exits_3597.py"), "import sys\nsys.exit(3)\n")
write(os.path.join(ROOT, "mods", "syntax_3597.py"), "def broken(:\n")
write(os.path.join(ROOT, "mods", "pkg_3597", "__init__.py"), "INIT_RAN = True\n")
write(
    os.path.join(ROOT, "mods", "pkg_3597", "sub.py"),
    "from . import helper\n"
    "from .helper import VALUE\n"
    "SUB_SEEN = (__name__, __package__, getattr(__spec__, 'name', None), getattr(__spec__, 'parent', None))\n"
    "SUB_VALUE = VALUE + helper.VALUE\n",
)
write(os.path.join(ROOT, "mods", "pkg_3597", "helper.py"), "VALUE = 21\n")
write(
    os.path.join(ROOT, "mods", "pkg_3597", "__main__.py"),
    "import sys\n"
    "from . import helper\n"
    "MAIN_SEEN = (__name__, __package__, __spec__.name, __spec__.parent, helper.VALUE)\n"
    "MAIN_ARGV0_IS_FILE = sys.argv[0] == __file__\n",
)
write(os.path.join(ROOT, "mods", "nomain_3597", "__init__.py"), "")
write(os.path.join(ROOT, "mods", "nspkg_3597", "inner.py"), "INNER = 1\n")
write(os.path.join(ROOT, "mods", "deep_3597", "__init__.py"), "")
write(os.path.join(ROOT, "mods", "deep_3597", "mid", "__init__.py"), "")
write(os.path.join(ROOT, "mods", "deep_3597", "mid", "__main__.py"), "DEEP = __name__\n")
write(os.path.join(ROOT, "mods", "initboom_3597", "__init__.py"), "raise ValueError('init failed')\n")
write(os.path.join(ROOT, "mods", "initboom_3597", "child.py"), "X = 1\n")
write(os.path.join(ROOT, "mods", "missingparent_3597", "__init__.py"), "import nonexistent_dep_3597\n")
write(os.path.join(ROOT, "mods", "missingparent_3597", "child.py"), "X = 1\n")
write(os.path.join(ROOT, "mods", "dupe_3597", "__init__.py"), "")
write(os.path.join(ROOT, "mods", "dupe_3597", "twice.py"), "TWICE = 1\n")

write(
    os.path.join(ROOT, "scripts", "script_3597.py"),
    '"""Script docstring."""\n'
    "import sys\n"
    "SCRIPT = (__name__, __package__, __file__, __cached__, __loader__, __spec__)\n"
    "SCRIPT_ARGV0_IS_FILE = sys.argv[0] == __file__\n"
    "SCRIPT_IN_MODULES = __name__ in sys.modules\n"
    "SCRIPT_BASE = globals().get('BASE', 'unset')\n",
)
write(os.path.join(ROOT, "scripts", "raises_3597.py"), "raise OSError('script boom')\n")
write(os.path.join(ROOT, "scripts", "syntax_3597.py"), "x = (\n")
write(os.path.join(ROOT, "scripts", "bom_3597.py"), b"\xef\xbb\xbfBOM_OK = 'bom'\n", mode="wb")
write(
    os.path.join(ROOT, "scripts", "latin1_3597.py"),
    "# -*- coding: latin-1 -*-\nTEXT = 'é'\n".encode("latin-1"),
    mode="wb",
)
write(os.path.join(ROOT, "scripts", "empty_3597.py"), "")

write(
    os.path.join(ROOT, "dirapp", "__main__.py"),
    "import sys\n"
    "import dirhelper_3597\n"
    "DIR_SEEN = (__name__, __package__, __spec__.name, __spec__.parent, sys.argv[0] == __file__)\n"
    "DIR_HELPER = dirhelper_3597.VALUE\n"
    "DIR_BASE = globals().get('BASE', 'unset')\n",
)
write(os.path.join(ROOT, "dirapp", "dirhelper_3597.py"), "VALUE = 'dir helper'\n")
write(os.path.join(ROOT, "dirapp_raises", "__main__.py"), "raise LookupError('dir boom')\n")
os.makedirs(os.path.join(ROOT, "emptydir"))

zip_path = os.path.join(ROOT, "zipapp.zip")
with zipfile.ZipFile(zip_path, "w") as zf:
    zf.writestr("ziphelper_3597.py", "VALUE = 'zip helper'\n")
    zf.writestr(
        "__main__.py",
        "import sys\n"
        "import ziphelper_3597\n"
        "ZIP_SEEN = (__name__, __package__, __spec__.name, sys.argv[0].endswith('zipapp.zip'))\n"
        "ZIP_HELPER = ziphelper_3597.VALUE\n",
    )
nomain_zip = os.path.join(ROOT, "nomain.zip")
with zipfile.ZipFile(nomain_zip, "w") as zf:
    zf.writestr("other.py", "X = 1\n")

sys.path.insert(0, os.path.join(ROOT, "mods"))
SYS_PATH = list(sys.path)

# ── 5. run_module ──────────────────────────────────────────────────────────────

g = runpy.run_module("plain_3597", init_globals={"SEED": 7})
print("plain:", g["SEEN"], g["SEEN_ARGV0_IS_FILE"], g["SEEN_IN_MODULES"], g["SEEN_SEED"], g["func"](4))
print("plain keys:", public(g), "__builtins__" in g)
print("plain dunders:", g["__name__"], g["__package__"], repr(g["__doc__"]), rel(g["__file__"]), g["__cached__"] is not None or g["__cached__"], g["__spec__"].name, type(g["__loader__"]).__name__)
print("plain not imported:", "plain_3597" in sys.modules)
intact("plain:")

g = runpy.run_module("plain_3597", run_name="renamed", init_globals={"__name__": "ignored", "__doc__": "ignored", "SEED": 1})
print("run_name:", g["SEEN"][0], g["__name__"], g["SEEN_IN_MODULES"], g["SEEN_SEED"], repr(g["__doc__"]))

g = runpy.run_module("plain_3597", None, "positional_run", False)
print("positional:", g["__name__"])

g = runpy.run_module("plain_3597", run_name="altered", alter_sys=True, init_globals={"SEED": 2})
print("alter_sys:", g["SEEN_ARGV0_IS_FILE"], g["SEEN_IN_MODULES"], g["SEEN_MODULE_IS_GLOBALS"], "altered" in sys.modules)
print("alter_sys keys:", public(g), "__builtins__" in g)
intact("alter_sys:")

print("alter_sys default name:", runpy.run_module("plain_3597", alter_sys=True)["SEEN"][0], "plain_3597" in sys.modules)
sys.modules["existing_run_3597"] = types.ModuleType("preexisting")
g = runpy.run_module("plain_3597", run_name="existing_run_3597", alter_sys=True)
print("alter_sys preserves existing:", sys.modules["existing_run_3597"].__name__, g["SEEN_MODULE_IS_GLOBALS"])
del sys.modules["existing_run_3597"]

print("raises:", catch(lambda: runpy.run_module("raises_3597")))
print("raises alter_sys:", catch(lambda: runpy.run_module("raises_3597", run_name="boom_run", alter_sys=True)), "boom_run" in sys.modules)
intact("raises:")
print("exits:", catch(lambda: runpy.run_module("exits_3597", alter_sys=True)), "exits_3597" in sys.modules)
intact("exits:")
print("syntax:", catch(lambda: runpy.run_module("syntax_3597"))[0])

g = runpy.run_module("pkg_3597.sub")
print("submodule:", g["SUB_SEEN"], g["SUB_VALUE"], "pkg_3597" in sys.modules, "pkg_3597.sub" in sys.modules, "pkg_3597.helper" in sys.modules)
g = runpy.run_module("pkg_3597.sub", alter_sys=True, run_name="pkg_3597.altered")
print("submodule alter_sys:", g["SUB_SEEN"], "pkg_3597.altered" in sys.modules)

g = runpy.run_module("pkg_3597")
print("package main:", g["MAIN_SEEN"], g["MAIN_ARGV0_IS_FILE"], rel(g["__file__"]).endswith("pkg_3597/__main__.py"))
g = runpy.run_module("pkg_3597", run_name="__main__", alter_sys=True)
print("package main as __main__:", g["MAIN_SEEN"], g["MAIN_ARGV0_IS_FILE"])
intact("package main:")
g = runpy.run_module("deep_3597.mid")
print("deep package:", g["DEEP"])

# errors
for name in [
    ".relative",
    "..twice",
    "missing_3597",
    "missing_3597.child",
    "pkg_3597.missing",
    "nomain_3597",
    "nspkg_3597",
    "nspkg_3597.inner",
    "__main__",
    "pkg_3597.__main__",
    "plain_3597.py",
    "pkg_3597.sub.py",
    "sys",
    "_frozen_importlib_missing_3597",
]:
    r = catch(lambda: runpy.run_module(name))
    print("error:", name, r[0], rel(r[1]) if r[0] != "OK" else "ran")
print("not a str:", catch(lambda: runpy.run_module(42)))
print("none name:", catch(lambda: runpy.run_module(None)))
print("no args:", catch(lambda: runpy.run_module()))
print("too many:", catch(lambda: runpy.run_module("a", None, None, False, 1)))
print("bad keyword:", catch(lambda: runpy.run_module("a", bogus=1)))
print("dup keyword:", catch(lambda: runpy.run_module("a", mod_name="b")))

# an __init__ that raises is not an ImportError for the package, but a
# missing grandparent is reported by find_spec
print("init raises:", catch(lambda: runpy.run_module("initboom_3597.child")))
print("missing dependency in parent:", catch(lambda: runpy.run_module("missingparent_3597.child")))
sys.modules.pop("initboom_3597", None)
sys.modules.pop("missingparent_3597", None)

# chaining of the wrapped errors
try:
    runpy.run_module("nomain_3597")
except ImportError as exc:
    print("chain nomain:", type(exc).__name__, rel(exc), exc.__cause__, type(exc.__context__).__name__)
try:
    runpy.run_module("plain_3597.py")
except ImportError as exc:
    print("chain .py:", rel(exc), exc.__cause__ is None, type(exc.__context__).__name__)
# a package whose __main__ is found is not an error; a loaded package whose
# __main__ is missing adds the "cannot be directly executed" suffix
import nomain_3597
try:
    runpy.run_module("nomain_3597")
except ImportError as exc:
    print("loaded package:", rel(exc))
del sys.modules["nomain_3597"]

# RuntimeWarning when the module was already imported under its own name
import pkg_3597.helper  # noqa: E402,F401

with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    g = runpy.run_module("pkg_3597.helper")
print("warning:", [(w.category.__name__, rel(w.message)) for w in caught], g["VALUE"])
with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    runpy.run_module("pkg_3597")
print("no warning for packages:", [(w.category.__name__, rel(w.message)) for w in caught])
with warnings.catch_warnings():
    warnings.simplefilter("error")
    print("warning as error:", catch(lambda: runpy.run_module("pkg_3597.helper"))[0])
for name in list(sys.modules):
    if name == "pkg_3597" or name.startswith("pkg_3597."):
        del sys.modules[name]

# ── 6. _get_module_details / helpers ───────────────────────────────────────────

d = runpy._get_module_details("plain_3597")
print("details:", d[0], d[1].name, type(d[2]).__name__, len(d))
d = runpy._get_module_details("pkg_3597")
print("details package:", d[0], d[1].name)
print("details error class:", catch(lambda: runpy._get_module_details("missing_3597", KeyError)))
print("details error keyword:", catch(lambda: runpy._get_module_details("missing_3597", error=RuntimeError)))
print("details relative custom:", catch(lambda: runpy._get_module_details(".x", ValueError)))
print("details default error:", catch(lambda: runpy._get_module_details("missing_3597")))
print("details namespace:", catch(lambda: runpy._get_module_details("nspkg_3597.inner"))[0])
class CustomError(Exception):
    pass
print("details custom error:", catch(lambda: runpy._get_module_details("nspkg_3597", CustomError)))
print("details no code:", catch(lambda: runpy._get_module_details("sys")))
sys.modules.pop("pkg_3597", None)
sys.modules.pop("deep_3597", None)

# _run_code
target = {}
r = runpy._run_code(compile("RESULT = (__name__, __file__, __cached__, __doc__, __loader__, __package__, __spec__)", "<c>", "exec"), target)
print("_run_code defaults:", r is target, target["RESULT"])
r = runpy._run_code(compile("X = INIT + 1", "<c>", "exec"), {}, {"INIT": 41}, "named", None, "the_pkg", "the_script.py")
print("_run_code args:", public(r), r["X"], r["__name__"], r["__file__"], r["__package__"], r["__spec__"], r["__cached__"], r["__loader__"])
spec = importlib.machinery.ModuleSpec("specced", None, origin="/somewhere/specced.py")
spec.cached = "/somewhere/__pycache__/specced.pyc"
r = runpy._run_code(compile("pass", "<c>", "exec"), {}, None, "specced", spec)
print("_run_code spec:", r["__file__"], r["__cached__"], repr(r["__package__"]), r["__loader__"], r["__spec__"] is spec)
r = runpy._run_code(compile("pass", "<c>", "exec"), {}, None, "specced", spec, "forced_pkg", "ignored.py")
print("_run_code spec pkg:", repr(r["__package__"]), r["__file__"])
print("_run_code raises:", catch(lambda: runpy._run_code(compile("1/0", "<c>", "exec"), {})))
print("_run_code bad init:", catch(lambda: runpy._run_code(compile("pass", "<c>", "exec"), {}, 5)))

# _run_module_code
r = runpy._run_module_code(compile("import sys\nA0 = sys.argv[0]\nMOD = sys.modules[__name__].__dict__ is globals()", "<c>", "exec"), {"I": 1}, "mmc_3597", None, "pk", "script_arg.py")
print("_run_module_code:", public(r), r["A0"], r["MOD"], r["__name__"], r["__package__"], r["__file__"], "mmc_3597" in sys.modules, type(r).__name__)
intact("_run_module_code:")
r = runpy._run_module_code(compile("pass", "<c>", "exec"), mod_name="kw_3597", script_name="kw.py")
print("_run_module_code kwargs:", r["__name__"], r["__file__"], r["__package__"])
print("_run_module_code raises:", catch(lambda: runpy._run_module_code(compile("raise KeyError('k')", "<c>", "exec"), None, "mmc_boom_3597", None, None, "x.py")), "mmc_boom_3597" in sys.modules)
intact("_run_module_code raises:")

# _get_code_from_file
code, fname = runpy._get_code_from_file("<run>", os.path.join(ROOT, "scripts", "script_3597.py"))
print("_get_code_from_file:", type(code).__name__, rel(fname))
code, fname = runpy._get_code_from_file("<run>", pathlib.Path(ROOT) / "scripts" / "script_3597.py")
print("_get_code_from_file Path:", type(code).__name__, type(fname).__name__)
print("_get_code_from_file missing:", rel(catch(lambda: runpy._get_code_from_file("<run>", os.path.join(ROOT, "nope.py")))[0]))
print("_get_code_from_file bad arity:", catch(lambda: runpy._get_code_from_file("only one")))
bom = {}
exec(runpy._get_code_from_file("r", os.path.join(ROOT, "scripts", "bom_3597.py"))[0], bom)
latin = {}
exec(runpy._get_code_from_file("r", os.path.join(ROOT, "scripts", "latin1_3597.py"))[0], latin)
print("_get_code_from_file encodings:", bom["BOM_OK"], latin["TEXT"] == "é")

# ── 7. run_path ────────────────────────────────────────────────────────────────

script = os.path.join(ROOT, "scripts", "script_3597.py")
g = runpy.run_path(script, init_globals={"BASE": 5})
print("path script:", g["SCRIPT"][0], repr(g["SCRIPT"][1]), g["SCRIPT"][2] == script, g["SCRIPT"][3:], g["SCRIPT_ARGV0_IS_FILE"], g["SCRIPT_IN_MODULES"], g["SCRIPT_BASE"])
print("path script keys:", public(g), repr(g["__doc__"]), "__builtins__" in g)
intact("path script:")
print("not registered:", "<run_path>" in sys.modules)

g = runpy.run_path(pathlib.Path(script), run_name="pkg.mod.runner")
print("path Path:", g["SCRIPT"][0], repr(g["SCRIPT"][1]), g["SCRIPT"][2] == script, type(g["__file__"]).__name__)
g = runpy.run_path(script, None, "positional_name")
print("path positional:", g["__name__"], repr(g["__package__"]))
g = runpy.run_path(script, run_name="__main__")
print("path as __main__:", g["__name__"], repr(g["__package__"]))
g = runpy.run_path(script, init_globals={"__name__": "ignored", "BASE": 1}, run_name="winner")
print("path init __name__:", g["__name__"], g["SCRIPT_BASE"])
rg = runpy.run_path(os.path.join(ROOT, "scripts", "empty_3597.py"))
print("path empty:", public(rg), rg["__name__"])
rg = runpy.run_path(os.path.join(ROOT, "scripts", "bom_3597.py"))
print("path bom:", rg["BOM_OK"])
rg = runpy.run_path(os.path.join(ROOT, "scripts", "latin1_3597.py"))
print("path latin1:", rg["TEXT"] == "é")
relative_dir = os.getcwd()
os.chdir(os.path.join(ROOT, "scripts"))
try:
    g = runpy.run_path("script_3597.py")
    print("path relative:", g["SCRIPT"][2], g["SCRIPT_ARGV0_IS_FILE"])
finally:
    os.chdir(relative_dir)
print("path bytes:", catch(lambda: runpy.run_path(os.fsencode(script))[0:0] or "ran")[0])
print("path raises:", catch(lambda: runpy.run_path(os.path.join(ROOT, "scripts", "raises_3597.py"), run_name="boom_path")), "boom_path" in sys.modules)
intact("path raises:")
print("path syntax:", catch(lambda: runpy.run_path(os.path.join(ROOT, "scripts", "syntax_3597.py")))[0])
intact("path syntax:")
print("path missing:", catch(lambda: runpy.run_path(os.path.join(ROOT, "scripts", "missing_3597.py")))[0])
print("path not str:", catch(lambda: runpy.run_path(None))[0], catch(lambda: runpy.run_path(5))[0])
print("path no args:", catch(lambda: runpy.run_path()))
print("path bad run_name:", catch(lambda: runpy.run_path(script, run_name=5))[0])
intact("path errors:")

# directories and zip files
dirapp = os.path.join(ROOT, "dirapp")
g = runpy.run_path(dirapp, init_globals={"BASE": 9}, run_name="dir_runner")
print("path dir:", g["DIR_SEEN"], g["DIR_HELPER"], g["DIR_BASE"], rel(g["__file__"]).endswith("__main__.py"), "dir_runner" in sys.modules, "dirhelper_3597" in sys.modules)
intact("path dir:")
sys.modules.pop("dirhelper_3597", None)
g = runpy.run_path(dirapp)
print("path dir default name:", g["__name__"], repr(g["__package__"]), g["DIR_SEEN"][2:4])
sys.modules.pop("dirhelper_3597", None)
g = runpy.run_path(dirapp, run_name="a.b.c")
print("path dir dotted name:", g["__name__"], repr(g["__package__"]))
sys.modules.pop("dirhelper_3597", None)
print("path dir Path:", rel(catch(lambda: sorted(public(runpy.run_path(pathlib.Path(dirapp), run_name="dir_path"))))))
sys.modules.pop("dirhelper_3597", None)
intact("path dir Path:")
print("path dir raises:", catch(lambda: runpy.run_path(os.path.join(ROOT, "dirapp_raises"), run_name="dir_boom")), "dir_boom" in sys.modules)
intact("path dir raises:")
print("path empty dir:", rel(catch(lambda: runpy.run_path(os.path.join(ROOT, "emptydir")))[1]) if catch(lambda: runpy.run_path(os.path.join(ROOT, "emptydir")))[0] == "ImportError" else "?")
intact("path empty dir:")

g = runpy.run_path(zip_path, run_name="zip_runner")
print("path zip:", g["ZIP_SEEN"], g["ZIP_HELPER"], "zip_runner" in sys.modules)
intact("path zip:")
sys.modules.pop("ziphelper_3597", None)
r = catch(lambda: runpy.run_path(nomain_zip))
print("path zip no main:", r[0], rel(r[1]))
intact("path zip no main:")
sys.path_importer_cache.pop(zip_path, None)

# sys.modules['__main__'] is moved out of the way while the code is located,
# then put back
main_before = sys.modules["__main__"]
runpy.run_path(dirapp)
print("__main__ restored:", sys.modules["__main__"] is main_before)
sys.modules.pop("dirhelper_3597", None)
del sys.modules["__main__"]
print("no __main__:", catch(lambda: runpy._get_main_module_details())[0])
sys.modules["__main__"] = main_before

# ── 8. _get_main_module_details / _run_module_as_main ─────────────────────────

sys.path.insert(0, dirapp)
d = runpy._get_main_module_details()
print("main details:", d[0], d[1].name, type(d[2]).__name__, sys.modules["__main__"] is main_before)
sys.path.remove(dirapp)
sys.modules.pop("dirhelper_3597", None)
sys.path.insert(0, os.path.join(ROOT, "emptydir"))
print("main details missing:", rel(catch(lambda: runpy._get_main_module_details())[1]))
print("main details custom error:", rel(catch(lambda: runpy._get_main_module_details(CustomError))[1]), catch(lambda: runpy._get_main_module_details(CustomError))[0])
sys.path.pop(0)
print("main restored:", sys.modules["__main__"] is main_before)

write(os.path.join(ROOT, "mods", "asmain_3597.py"), "import sys\nASMAIN = (__name__, __package__, sys.argv[0] == __file__)\n")
saved_main = dict(vars(main_before))
try:
    r = runpy._run_module_as_main("asmain_3597")
    print("as main:", r is vars(main_before), main_before.ASMAIN, main_before.__name__, main_before.__package__, main_before.__spec__.name, sys.argv[0] == main_before.__file__)
finally:
    restore_main(main_before, saved_main)
    sys.argv[0] = ARGV0
r = catch(lambda: runpy._run_module_as_main("missing_3597"))
print("as main missing:", r[0], rel(r[1]))
r = catch(lambda: runpy._run_module_as_main("nomain_3597"))
print("as main package:", r[0], rel(r[1]))
r = catch(lambda: runpy._run_module_as_main(".relative"))
print("as main relative:", r[0], rel(r[1]))
saved_main = dict(vars(main_before))
sys.path.insert(0, dirapp)
try:
    r = runpy._run_module_as_main("__main__", alter_argv=False)
    print("as main dir:", r is vars(main_before), main_before.DIR_SEEN[:2], main_before.DIR_HELPER, sys.argv[0] == ARGV0)
finally:
    sys.path.remove(dirapp)
    restore_main(main_before, saved_main)
    sys.modules.pop("dirhelper_3597", None)
    sys.argv[0] = ARGV0
sys.path.insert(0, os.path.join(ROOT, "emptydir"))
r = catch(lambda: runpy._run_module_as_main("__main__", False))
print("as main dir missing:", r[0], rel(r[1]))
sys.path.pop(0)
print("_Error:", issubclass(runpy._Error, Exception), runpy._Error("x").args, runpy._Error.__doc__)
intact("as main:")

# ── 9. Globals are read at call time ───────────────────────────────────────────

calls = []
real_run_code = runpy._run_code


def spy_run_code(*args, **kwargs):
    calls.append((len(args), sorted(kwargs), args[3] if len(args) > 3 else None))
    return real_run_code(*args, **kwargs)


runpy._run_code = spy_run_code
try:
    runpy.run_module("plain_3597", run_name="spied")
    runpy.run_path(script, run_name="spied_path")
finally:
    runpy._run_code = real_run_code
print("patched _run_code:", calls)

calls = []
real_details = runpy._get_module_details


def spy_details(mod_name, error=ImportError):
    calls.append((mod_name, error.__name__))
    return real_details(mod_name, error)


runpy._get_module_details = spy_details
try:
    runpy.run_module("plain_3597")
    catch(lambda: runpy._run_module_as_main("missing_3597"))
finally:
    runpy._get_module_details = real_details
print("patched _get_module_details:", calls)

calls = []
real_rmc = runpy._run_module_code


def spy_rmc(*args, **kwargs):
    calls.append((len(args), sorted(kwargs)))
    return real_rmc(*args, **kwargs)


runpy._run_module_code = spy_rmc
try:
    runpy.run_module("plain_3597", alter_sys=True)
    runpy.run_path(script)
finally:
    runpy._run_module_code = real_rmc
print("patched _run_module_code:", calls)

events = []


class TracingTemp(runpy._TempModule):
    def __enter__(self):
        events.append("enter")
        return super().__enter__()

    def __exit__(self, *args):
        events.append(("exit", args[0].__name__ if args[0] else None))
        return super().__exit__(*args)


real_temp = runpy._TempModule
runpy._TempModule = TracingTemp
try:
    runpy.run_module("plain_3597", alter_sys=True)
    catch(lambda: runpy.run_module("raises_3597", alter_sys=True))
    runpy.run_path(script)
finally:
    runpy._TempModule = real_temp
print("patched _TempModule:", events)

events = []
real_argv = runpy._ModifiedArgv0


class TracingArgv(runpy._ModifiedArgv0):
    def __enter__(self):
        events.append(("enter", rel(self.value)))
        return super().__enter__()


runpy._ModifiedArgv0 = TracingArgv
try:
    runpy.run_module("plain_3597", alter_sys=True)
    runpy.run_path(script)
finally:
    runpy._ModifiedArgv0 = real_argv
print("patched _ModifiedArgv0:", events)

# subclasses of the context managers behave as in the source
class SubTemp(runpy._TempModule):
    pass


st = SubTemp("sub_temp_3597")
with st:
    print("subclass temp:", "sub_temp_3597" in sys.modules)
print("subclass temp after:", "sub_temp_3597" in sys.modules)

# ── 10. Cleanup ────────────────────────────────────────────────────────────────

for name in list(sys.modules):
    if name.endswith("_3597") or name.startswith(("pkg_3597", "deep_3597")):
        del sys.modules[name]
sys.path[:] = [p for p in sys.path if not p.startswith(ROOT)]
intact("final:")

shutil.rmtree(ROOT, ignore_errors=True)
print("cleanup:", not os.path.exists(ROOT))
