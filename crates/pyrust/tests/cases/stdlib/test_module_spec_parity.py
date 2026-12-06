# CPython 3.12.3 parity for `module.__spec__` / `__loader__` / `__package__`
# (issue #3851): every imported module carries a real
# `importlib.machinery.ModuleSpec`.
#
# PyRust's stdlib is native, so a module CPython loads from a `.py` file
# (`json`, `email`, `urllib.parse`, ...) is a built-in one here: for those only
# the loader-independent fields are printed.  Filesystem locations are shown
# relative to the temporary directory with forward slashes, and a namespace
# package's `_NamespacePath` is printed as a list.

import importlib
import importlib.machinery
import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile

ModuleSpec = importlib.machinery.ModuleSpec

TMP = os.path.realpath(tempfile.mkdtemp())


def norm(value):
    """Show a path (or list of paths) relative to TMP with forward slashes."""
    if isinstance(value, str):
        if value.startswith(TMP):
            value = "<tmp>" + value[len(TMP):]
        return value.replace("\\", "/")
    if value is None:
        return None
    return [norm(item) for item in value]


def write(rel, text):
    path = os.path.join(TMP, *rel.split("/"))
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)
    return path


def common(module):
    """Fields that hold for every imported module."""
    spec = module.__spec__
    print("  spec type:", type(spec).__name__, isinstance(spec, ModuleSpec))
    print("  name:", spec.name, spec.name == module.__name__)
    print("  parent:", repr(spec.parent), module.__package__ == spec.parent)
    print("  package:", spec.submodule_search_locations is not None)
    print("  __loader__ is spec.loader:", module.__loader__ is spec.loader)
    print("  vars()['__spec__'] is spec:", vars(module)["__spec__"] is spec)
    print("  __dict__['__loader__'] is loader:", module.__dict__["__loader__"] is spec.loader)
    print("  find_spec is spec:", importlib.util.find_spec(module.__name__) is spec)
    print("  attribute is stable:", module.__spec__ is spec)


def builtin(module):
    """A module that is built in under both CPython and PyRust."""
    common(module)
    spec = module.__spec__
    print("  loader:", spec.loader is importlib.machinery.BuiltinImporter)
    print("  origin:", spec.origin, "has_location:", spec.has_location)
    print("  cached:", spec.cached, "loader_state:", spec.loader_state)
    print("  locations:", spec.submodule_search_locations)
    print("  repr:", repr(spec))


# `itertools` is compiled into CPython on both Windows and Linux; `math` is a
# lib-dynload extension module on Linux.
print("== built-in modules")
import builtins
import itertools

for module in (sys, builtins, itertools):
    print(module.__name__)
    builtin(module)

print("sys dict head:", list(vars(sys))[:5])
print("sys.__package__:", repr(sys.__package__), repr(itertools.__package__))

print("== stdlib modules and packages (loader-independent fields)")
import email
import email.message
import json
import json.decoder
import urllib
import urllib.parse
import xml.etree
import xml.etree.ElementTree
import collections
import collections.abc
import logging
import unittest
import encodings
import http
import concurrent.futures

for name in [
    "json", "json.decoder", "email", "email.message", "urllib", "urllib.parse",
    "xml.etree", "xml.etree.ElementTree", "collections", "collections.abc",
    "logging", "unittest", "encodings", "http", "importlib", "importlib.util",
    "importlib.machinery", "concurrent", "concurrent.futures",
]:
    module = sys.modules[name]
    print(name)
    common(module)

for module in (email, unittest):
    print(module.__name__, "__path__ is locations:",
          module.__path__ is module.__spec__.submodule_search_locations)

# `os.path` aliases `ntpath` on Windows and `posixpath` on POSIX (#3907),
# matching CPython 3.12.3: its spec names that platform module, and
# `importlib.reload(os.path)` resolves `spec.name` in `sys.modules`.
print("os.path:", os.path.__name__,
      os.path.__spec__.name == os.path.__name__,
      sys.modules[os.path.__spec__.name] is os.path,
      os.path.__package__ == os.path.__spec__.parent,
      os.path.__loader__ is os.path.__spec__.loader,
      importlib.reload(os.path) is os.path)

print("== source modules, packages and namespace packages")
write("specmod.py",
      "SPEC_NAME = __spec__.name\n"
      "LOADER = type(__loader__).__name__\n"
      "SAME = __loader__ is __spec__.loader\n"
      "ORIGIN_IS_FILE = __spec__.origin == __file__\n")
write("specpkg/__init__.py",
      "from . import sub\n"
      "SPEC_NAME = __spec__.name\n"
      "PATH_IS_LOCATIONS = __path__ is __spec__.submodule_search_locations\n")
write("specpkg/sub.py", "PARENT = __spec__.parent\nPACKAGE = __package__\n")
write("specns/inner.py", "INNER = __spec__.name\n")
sys.path.insert(0, TMP)

import specmod
import specpkg
import specpkg.sub
import specns
import specns.inner


def source(module):
    common(module)
    spec = module.__spec__
    loader = spec.loader
    print("  loader:", type(loader).__name__, loader.name, norm(loader.path))
    print("  origin:", norm(spec.origin), spec.origin == module.__file__)
    print("  has_location:", spec.has_location)
    print("  cached:", norm(spec.cached), spec.cached == module.__cached__)
    print("  locations:", norm(spec.submodule_search_locations))
    print("  is_package:", loader.is_package(module.__name__))
    print("  dunders:", [k for k in vars(module) if k.startswith("__")])


for module in (specmod, specpkg, specpkg.sub, specns.inner):
    print(module.__name__)
    source(module)

print("specmod body:", specmod.SPEC_NAME, specmod.LOADER, specmod.SAME, specmod.ORIGIN_IS_FILE)
print("specpkg body:", specpkg.SPEC_NAME, specpkg.PATH_IS_LOCATIONS)
print("specpkg.sub body:", specpkg.sub.PARENT, specpkg.sub.PACKAGE)
print("specns.inner body:", specns.inner.INNER)
print("get_source:", specmod.__loader__.get_source("specmod").splitlines()[0])

print("specns")
common(specns)
ns_spec = specns.__spec__
print("  loader:", type(ns_spec.loader).__name__)
print("  origin:", ns_spec.origin, "has_location:", ns_spec.has_location, "cached:", ns_spec.cached)
print("  locations:", norm(list(ns_spec.submodule_search_locations)))
print("  __path__ is locations:", specns.__path__ is ns_spec.submodule_search_locations)
print("  __file__:", specns.__file__)

print("== custom sys.meta_path finder")


class Loader:
    def create_module(self, spec):
        return None

    def exec_module(self, module):
        module.SEEN = (module.__spec__.name, module.__package__)


class Finder:
    def __init__(self):
        self.specs = {}

    def find_spec(self, fullname, path, target=None):
        if fullname not in ("metamod", "metapkg", "metapkg.child"):
            return None
        spec = importlib.util.spec_from_loader(
            fullname, LOADER, is_package=fullname == "metapkg")
        self.specs[fullname] = spec
        return spec


LOADER = Loader()
FINDER = Finder()
sys.meta_path.insert(0, FINDER)
try:
    import metamod
    import metapkg
    import metapkg.child
finally:
    sys.meta_path.remove(FINDER)

for module in (metamod, metapkg, metapkg.child):
    spec = FINDER.specs[module.__name__]
    print(module.__name__, module.__spec__ is spec, module.__loader__ is LOADER,
          repr(module.__package__), repr(spec.parent), module.SEEN,
          module.__spec__.submodule_search_locations)

print("== find_spec before import")
for name in ["json.tool", "email.utils", "colorsys"]:
    spec = importlib.util.find_spec(name)
    print(name, type(spec).__name__, spec.name, repr(spec.parent),
          spec.submodule_search_locations is not None, name in sys.modules)

print("== rebinding and deleting import metadata")
import base64
import textwrap
import string

base64.__spec__ = "custom"
print("rebind __spec__:", base64.__spec__, base64.__loader__ is not None)
del textwrap.__loader__
print("del __loader__:", hasattr(textwrap, "__loader__"), textwrap.__spec__.name)
del string.__spec__
print("del __spec__:", hasattr(string, "__spec__"), "__spec__" in vars(string),
      string.__loader__ is not None)

print("== __main__")
print("script __spec__:", __spec__, sys.modules["__main__"].__spec__)

write("mainmod.py",
      "import os, sys\n"
      "spec = __spec__\n"
      "print(__name__, spec.name, repr(__package__), repr(spec.parent))\n"
      "print(type(__loader__).__name__, __loader__ is spec.loader, __loader__.name)\n"
      "print(spec.origin == __file__, os.path.basename(spec.origin))\n"
      "print(spec.cached == __cached__, os.path.basename(spec.cached))\n"
      "print(sys.modules['__main__'].__spec__ is spec)\n")
write("scriptmain.py", "import sys\nprint(__spec__, sys.modules['__main__'].__spec__)\n")
write("mainpkg/__init__.py", "")
write("mainpkg/__main__.py", open(os.path.join(TMP, "mainmod.py"), encoding="utf-8").read())
write("mainpkg/sub.py", open(os.path.join(TMP, "mainmod.py"), encoding="utf-8").read())


def run(*args, stdin=None):
    proc = subprocess.run([sys.executable, *args], cwd=TMP, input=stdin,
                          capture_output=True, text=True)
    for line in proc.stdout.splitlines():
        print("   ", line)
    if proc.returncode:
        print("    exit", proc.returncode, proc.stderr.splitlines()[-1:])


for target in ["mainmod", "mainpkg", "mainpkg.sub"]:
    print("-m", target)
    run("-m", target)
print("-c")
run("-c", "import sys; print(__spec__, sys.modules['__main__'].__spec__)")
print("stdin")
run("-", stdin="import sys; print(__spec__, sys.modules['__main__'].__spec__)\n")
print("script")
run("scriptmain.py")

# In a fresh process `sys`'s spec has not been observed yet: deleting one slot
# of its live namespace must not be undone when the next slot is first touched.
print("-c del sys slots")
run("-c", "import sys; del sys.__package__; del sys.__loader__; "
          "print(hasattr(sys, '__package__'), hasattr(sys, '__loader__'), "
          "'__package__' in vars(sys), sys.__spec__.name)")

shutil.rmtree(TMP, ignore_errors=True)
