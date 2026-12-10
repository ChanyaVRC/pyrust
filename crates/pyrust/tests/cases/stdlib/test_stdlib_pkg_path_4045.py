# Issue #4045: every native stdlib package carries CPython 3.12.3's package
# metadata -- `__package__`, a `__path__` list shared with
# `__spec__.submodule_search_locations` -- so `importlib.resources.files()`
# returns a `Traversable` for it and `pkgutil.iter_modules()` /
# `pkgutil.walk_packages()` list its submodules from `pkg.__path__`.
#
# The absolute locations differ (CPython's `Lib/` directory, PyRust's matching
# location under `sys._stdlib_dir`), so only their shape is printed.  User
# on-disk and namespace packages are checked to behave exactly as before.

import importlib
import importlib.resources as ir
import importlib.resources.abc
import importlib.util
import os
import pathlib
import pkgutil
import shutil
import sys
import tempfile

sys.dont_write_bytecode = True


def catch(fn):
    try:
        return ("OK", fn())
    except Exception as exc:
        return (type(exc).__name__,)


# -- 1. The issue's reproduction ---------------------------------------------

import json

assert hasattr(json, "__path__")
assert json.__spec__.submodule_search_locations is not None
assert ir.files("json") is not None
mods = [m.name for m in pkgutil.iter_modules(json.__path__)]
assert "decoder" in mods and "encoder" in mods
print("repro ok")

# -- 2. Package metadata -------------------------------------------------------

PACKAGES = [
    "json", "email", "email.mime", "xml", "xml.etree", "xml.dom", "xml.parsers",
    "xml.sax", "urllib", "http", "importlib", "importlib.resources",
    "importlib.metadata", "asyncio", "collections", "concurrent",
    "concurrent.futures", "logging", "unittest", "sqlite3", "wsgiref", "re",
    "html", "encodings", "zoneinfo", "tomllib", "xmlrpc", "dbm", "ctypes",
    "ctypes.macholib", "multiprocessing", "multiprocessing.dummy", "venv",
    "ensurepip", "pydoc_data", "zipfile", "zipfile._path",
]

for name in PACKAGES:
    module = importlib.import_module(name)
    path = module.__path__
    spec = module.__spec__
    locations = spec.submodule_search_locations
    tail = os.path.normcase(os.path.join(*name.split(".")))
    print(
        name,
        module.__package__ == name,
        spec.parent == name,
        type(path).__name__,
        len(path),
        path is locations,
        locations is not None,
        all(isinstance(entry, str) for entry in path),
        os.path.normcase(path[0]).endswith(tail),
        importlib.util.find_spec(name) is spec,
    )

# CPython's `_init_module_attrs` binds `__path__` right after the module slots.
print("json head:", list(vars(json))[:6])

for name in ["json.decoder", "os", "sys", "string", "collections.abc", "unittest.mock",
             "email.message", "xml.etree.ElementTree", "importlib.util"]:
    module = importlib.import_module(name)
    spec = module.__spec__
    print(name, "not a package:", hasattr(module, "__path__"),
          spec.submodule_search_locations, repr(spec.parent))

# -- 3. importlib.resources.files() --------------------------------------------

import email
import xml

for anchor in ["json", "email", "xml", "xml.etree", "importlib.resources",
               "concurrent.futures", "urllib", "http", "collections", "asyncio"]:
    files = ir.files(anchor)
    print("files", anchor,
          isinstance(files, importlib.resources.abc.Traversable),
          files.is_dir(), files.is_file(), files.name)

print("files(module):", ir.files(json).is_dir(), ir.files(email).name,
      ir.files(xml).is_dir())

root = ir.files("xml")
etree = root / "etree"
print("joinpath:", etree.is_dir(), etree.is_file(), etree.name,
      root.joinpath("etree").is_dir(), root.joinpath("etree", "x").name)
print("iterdir has etree:", "etree" in [child.name for child in root.iterdir()])
etree_child = [child for child in root.iterdir() if child.name == "etree"][0]
print("iterdir child is_dir:", etree_child.is_dir())
missing = ir.files("json").joinpath("no_such_resource_4045.txt")
print("missing:", missing.name, missing.is_file(), missing.is_dir())
print("missing read_bytes:", catch(missing.read_bytes))
print("missing read_text:", catch(missing.read_text))
print("missing open:", catch(lambda: missing.open("rb")))
# `as_file()` of a package directory yields a real directory (CPython's is the
# package's own `Lib/` directory, PyRust's a temporary copy of the tree).
with ir.as_file(ir.files("xml")) as copied:
    print("as_file copy:", copied.is_dir(), copied.name, (copied / "etree").is_dir())

# -- 4. pkgutil.iter_modules / walk_packages ------------------------------------

def listing(package):
    return {info.name: info.ispkg for info in pkgutil.iter_modules(package.__path__)}


# A failed submodule import probes (and caches) the package's path entry first.
print("missing submodule:", catch(lambda: importlib.import_module("json.no_such_4045")),
      importlib.util.find_spec("json.no_such_4045"))

json_mods = listing(json)
print("json:", {name: json_mods.get(name) for name in ("decoder", "encoder", "scanner")})
names = [info.name for info in pkgutil.iter_modules(json.__path__)]
print("json sorted:", names == sorted(names), len(names) == len(set(names)))
info = next(pkgutil.iter_modules(json.__path__))
print("module_finder:", type(info).__name__, type(info.module_finder).__name__)
print("get_importer stable:",
      pkgutil.get_importer(json.__path__[0]) is pkgutil.get_importer(json.__path__[0]))

xml_mods = listing(xml)
print("xml:", {name: xml_mods.get(name) for name in ("dom", "etree", "parsers", "sax")})

import xml.etree

etree_mods = listing(xml.etree)
print("xml.etree:", {name: etree_mods.get(name) for name in ("ElementTree", "ElementPath")})

print("email.mime:", listing(email).get("mime"), listing(email).get("message"))
import concurrent

print("concurrent:", listing(concurrent))
print("importlib:", {name: listing(importlib).get(name)
                     for name in ("machinery", "util", "metadata", "resources", "abc")})
print("prefixed:", sorted(info.name for info in pkgutil.iter_modules(json.__path__, "json.")
                          if info.name in ("json.decoder", "json.encoder")))

walked = [info.name for info in pkgutil.walk_packages(xml.__path__, "xml.")]
print("walk xml:", all(name.startswith("xml.") for name in walked),
      [name in walked for name in ("xml.etree", "xml.etree.ElementTree",
                                   "xml.dom", "xml.dom.minidom", "xml.sax",
                                   "xml.sax.handler", "xml.parsers",
                                   "xml.parsers.expat")])
walked = [info.name for info in pkgutil.walk_packages(email.__path__, "email.")]
print("walk email:", "email.mime" in walked, "email.mime.text" in walked,
      "email.message" in walked)

# -- 5. User on-disk and namespace packages are unchanged -----------------------

tmp = os.path.realpath(tempfile.mkdtemp())


def write(rel, text=""):
    full = os.path.join(tmp, *rel.split("/"))
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "w", encoding="utf-8") as f:
        f.write(text)


write("pkg4045/__init__.py")
write("pkg4045/mod.py", "X = 1\n")
write("pkg4045/data.txt", "hello 4045")
write("pkg4045/sub/__init__.py")
write("pkg4045/sub/leaf.py")
write("ns4045/res.txt", "namespace 4045")
sys.path.insert(0, tmp)
try:
    import pkg4045
    import ns4045

    print("user path:", pkg4045.__path__ is pkg4045.__spec__.submodule_search_locations,
          [os.path.relpath(entry, tmp) for entry in pkg4045.__path__])
    files = ir.files("pkg4045")
    print("user files:", isinstance(files, pathlib.Path), files.is_dir(),
          (files / "data.txt").read_text(), files.joinpath("sub").is_dir())
    print("user iterdir:", sorted(child.name for child in files.iterdir()
                                  if child.name != "__pycache__"))
    print("user iter_modules:", sorted((info.name, info.ispkg)
                                       for info in pkgutil.iter_modules(pkg4045.__path__)))
    print("user walk:", [info.name for info in pkgutil.walk_packages(pkg4045.__path__, "pkg4045.")])
    print("user get_data:", pkgutil.get_data("pkg4045", "data.txt"))
    print("user get_data missing:", catch(lambda: pkgutil.get_data("pkg4045", "nope.txt")))
    print("namespace:", [os.path.relpath(entry, tmp) for entry in ns4045.__path__],
          ns4045.__spec__.submodule_search_locations is not None,
          ir.files("ns4045").joinpath("res.txt").read_text())
    print("namespace iter_modules:", list(pkgutil.iter_modules(ns4045.__path__)))
finally:
    sys.path.remove(tmp)
    shutil.rmtree(tmp, ignore_errors=True)
