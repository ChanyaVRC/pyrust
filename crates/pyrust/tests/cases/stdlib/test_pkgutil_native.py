# Parity fixture for the native `pkgutil` module (issue #3596).
#
# Everything printed is deterministic: temporary paths are printed relative to
# their root, warnings are recorded instead of shown, and `sys.meta_path` /
# `sys.path` are swapped for known lists around the calls that read them.

import functools
import importlib
import importlib.machinery
import io
import marshal
import os
import pathlib
import pkgutil
import sys
import tempfile
import types
import warnings
import zipfile
import zipimport


def catch(fn):
    try:
        result = fn()
    except BaseException as exc:
        return (type(exc).__name__, str(exc))
    return ("OK", result)


def write(path, text=""):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


# ── 1. Module metadata ─────────────────────────────────────────────────────────

print("all:", pkgutil.__all__)
print("doc:", pkgutil.__doc__)
print("globals:", sorted(k for k in vars(pkgutil) if not k.startswith("__")))
print("simplegeneric is singledispatch:", pkgutil.simplegeneric is functools.singledispatch)
print("imports:", pkgutil.importlib is importlib, pkgutil.os is os, pkgutil.sys is sys)
print("ModuleType:", pkgutil.ModuleType is types.ModuleType, pkgutil.warnings is warnings)
print("zipimport:", pkgutil.zipimport is zipimport, pkgutil.zipimporter is zipimport.zipimporter)
print("_NAME_PATTERN before use:", pkgutil._NAME_PATTERN)
for name in [
    "read_code",
    "walk_packages",
    "iter_modules",
    "iter_importer_modules",
    "_iter_file_finder_modules",
    "iter_zipimport_modules",
    "get_importer",
    "iter_importers",
    "get_loader",
    "find_loader",
    "extend_path",
    "get_data",
    "resolve_name",
]:
    obj = getattr(pkgutil, name)
    print("doc of", name, repr(obj.__doc__), obj.__name__)
print("generator types:", type(pkgutil.iter_modules()).__name__,
      type(pkgutil.walk_packages()).__name__, type(pkgutil.iter_importers()).__name__,
      type(pkgutil._iter_file_finder_modules(None)).__name__,
      type(pkgutil.iter_zipimport_modules(None)).__name__)

# ── 2. ModuleInfo ──────────────────────────────────────────────────────────────

MI = pkgutil.ModuleInfo
print("ModuleInfo:", MI.__name__, MI.__qualname__, MI.__module__, MI.__doc__)
print("fields:", MI._fields, MI._field_defaults, MI.__match_args__)
mi = MI("finder", "alpha.beta", True)
print("repr:", repr(mi), str(mi))
print("index:", mi[0], mi[1], mi[2], mi[-1], mi[0:2])
finder, name, ispkg = mi
print("unpack:", finder, name, ispkg)
print("attrs:", mi.module_finder, mi.name, mi.ispkg)
print("replace:", mi._replace(name="gamma"), mi._asdict())
print("make:", MI._make(["f", "n", False]), MI(module_finder=1, name=2, ispkg=3))
print("tuple:", isinstance(mi, tuple), tuple(mi), mi == ("finder", "alpha.beta", True), len(mi))
print("bad arity:", catch(lambda: MI(1, 2)))

# ── 3. simplegeneric / iter_importer_modules dispatch ──────────────────────────


@pkgutil.simplegeneric
def describe(obj):
    return "object"


@describe.register(int)
def _(obj):
    return "int"


print("simplegeneric:", describe("x"), describe(3), describe(True), describe(2.5))
registry = pkgutil.iter_importer_modules.registry
print("iter_importer_modules registry:",
      sorted(getattr(k, "__qualname__", "?") for k in registry))
print("dispatch FileFinder:",
      pkgutil.iter_importer_modules.dispatch(importlib.machinery.FileFinder)
      is pkgutil._iter_file_finder_modules)
print("dispatch zipimporter:",
      pkgutil.iter_importer_modules.dispatch(zipimport.zipimporter)
      is pkgutil.iter_zipimport_modules)
print("default no iter_modules:", pkgutil.iter_importer_modules(object()),
      type(pkgutil.iter_importer_modules(object(), "p.")).__name__)


class ListImporter:
    def iter_modules(self, prefix=""):
        return [(prefix + "listed", False)]


print("default with iter_modules:", pkgutil.iter_importer_modules(ListImporter(), "q."))
print("wrapped:", pkgutil.iter_importer_modules.__wrapped__.__name__)
print("arg errors:", catch(lambda: pkgutil.iter_importer_modules.__wrapped__()))


class NoPath:
    path = None


print("file finder None path:", list(pkgutil._iter_file_finder_modules(NoPath())))

# ── 4. read_code ───────────────────────────────────────────────────────────────

MAGIC = importlib.util.MAGIC_NUMBER
print("read_code wrong magic:", pkgutil.read_code(io.BytesIO(b"abcdefgh")))
print("read_code empty:", pkgutil.read_code(io.BytesIO(b"")))
payload = MAGIC + b"\0" * 12 + marshal.dumps((1, "two", 3.0, None))
print("read_code marshal:", pkgutil.read_code(io.BytesIO(payload)))
print("read_code truncated:", catch(lambda: pkgutil.read_code(io.BytesIO(MAGIC + b"\0" * 12)))[0])
stream = io.BytesIO(b"xyzw-rest")
pkgutil.read_code(stream)
print("read_code consumed:", stream.tell())
print("read_code arg error:", catch(lambda: pkgutil.read_code()))

# ── 5. resolve_name (stdlib) ───────────────────────────────────────────────────

print("resolve colon:", pkgutil.resolve_name("os.path:join") is os.path.join,
      pkgutil.resolve_name("os.path:") is os.path,
      pkgutil.resolve_name("collections:OrderedDict.fromkeys").__name__)
print("resolve dotted:", pkgutil.resolve_name("os.path.join") is os.path.join,
      pkgutil.resolve_name("collections.abc.Mapping").__name__,
      pkgutil.resolve_name("os") is os)
for bad in ["", ".a", "a.", "a..b", "1abc", "a.1b", "a:b:c", "a:.b", "a:1",
            "a-b", "a b", ":a", "\u0663abc", "os\n\n", "a:\nb"]:
    print("resolve bad", repr(bad), catch(lambda: pkgutil.resolve_name(bad)))
print("resolve trailing newline:", catch(lambda: pkgutil.resolve_name("os\n")) == ("OK", os),
      catch(lambda: pkgutil.resolve_name("os:\n")) == ("OK", os))
print("resolve newline attr:", catch(lambda: pkgutil.resolve_name("os.path\n"))[0])
print("resolve \\w digit:", catch(lambda: pkgutil.resolve_name("mod²_3596"))[0])
print("resolve missing attr:", catch(lambda: pkgutil.resolve_name("os:no_such_attr_3596")))
print("resolve missing module:", catch(lambda: pkgutil.resolve_name("no_such_mod_3596:x")))
print("resolve missing dotted:", catch(lambda: pkgutil.resolve_name("no_such_mod_3596.x")))
print("resolve bytes:", catch(lambda: pkgutil.resolve_name(b"os")))
print("resolve bytearray:", catch(lambda: pkgutil.resolve_name(bytearray(b"os"))))
print("resolve int:", catch(lambda: pkgutil.resolve_name(42)))
print("resolve None:", catch(lambda: pkgutil.resolve_name(None)))

# ── 6. Filesystem fixtures ─────────────────────────────────────────────────────

with tempfile.TemporaryDirectory() as tmp:
    root = os.path.join(tmp, "root")
    root2 = os.path.join(tmp, "root2")

    def rel(p):
        return os.path.relpath(p, tmp).replace(os.sep, "/")

    write(os.path.join(root, "nat_mod_a.py"), "A = 1\n")
    write(os.path.join(root, "nat_mod_b.pyw"), "B = 1\n")
    write(os.path.join(root, "__init__.py"), "")
    write(os.path.join(root, "notes.txt"), "text\n")
    write(os.path.join(root, ".py"), "")
    write(os.path.join(root, "dotted.name.py"), "")
    write(os.path.join(root, "nat_plain_dir", "inner.py"), "")
    write(os.path.join(root, "nat.dir", "__init__.py"), "")
    # A package and a module with the same name: the package wins.
    write(os.path.join(root, "nat_dup", "__init__.py"), "")
    write(os.path.join(root, "nat_dup.py"), "")
    write(os.path.join(root, "nat_pkg", "__init__.py"), "PKG = 'nat_pkg'\n")
    write(os.path.join(root, "nat_pkg", "helper.py"),
          "class Box:\n    class Inner:\n        ANSWER = 42\n"
          "def double(n):\n    return n * 2\n")
    write(os.path.join(root, "nat_pkg", "sub", "__init__.py"), "")
    write(os.path.join(root, "nat_pkg", "sub", "leaf.py"), "LEAF = 'leaf'\n")
    write(os.path.join(root, "nat_pkg", "res", "data.txt"), "nested-data\n")
    with open(os.path.join(root, "nat_pkg", "blob.bin"), "wb") as f:
        f.write(b"\x00\x01payload\xff")
    write(os.path.join(root, "nat_broken_imp", "__init__.py"),
          "raise ImportError('broken import 3596')\n")
    write(os.path.join(root, "nat_broken_imp", "never.py"), "")
    write(os.path.join(root2, "nat_broken_rt", "__init__.py"),
          "raise RuntimeError('broken runtime 3596')\n")
    write(os.path.join(root2, "nat_mod_a.py"), "A = 2\n")
    write(os.path.join(root2, "nat_mod_c.py"), "C = 3\n")
    # Sibling packages sharing one __path__ entry (walk_packages `seen`).
    write(os.path.join(root2, "nat_share_a", "__init__.py"), "")
    write(os.path.join(root2, "nat_share_a", "shared_leaf.py"), "")
    write(os.path.join(root2, "nat_share_b", "__init__.py"),
          "import nat_share_a\n__path__ = list(nat_share_a.__path__)\n")
    write(os.path.join(root, "nat_data_only", "__init__.py"), "LOADED = True\n")
    write(os.path.join(root, "nat_data_only", "info.txt"), "data-only\n")

    zip_path = os.path.join(tmp, "bundle.zip")
    with zipfile.ZipFile(zip_path, "w") as zf:
        zf.writestr("zmod.py", "Z = 1\n")
        zf.writestr("zpkg/__init__.py", "")
        zf.writestr("zpkg/zsub.py", "")
        zf.writestr("zpkg/inner/__init__.py", "")
        zf.writestr("zdir/x.py", "")
        zf.writestr("zdata.txt", "data")

    cached_keys = set(sys.path_importer_cache)
    saved_path = sys.path[:]
    saved_meta = sys.meta_path[:]
    saved_modules = set(sys.modules)

    # ── 7. get_importer ────────────────────────────────────────────────────────
    imp = pkgutil.get_importer(root)
    print("get_importer type:", type(imp).__name__, rel(imp.path))
    print("get_importer cached:", sys.path_importer_cache.get(root) is imp)
    print("get_importer PathLike:", pkgutil.get_importer(pathlib.Path(root)) is imp)
    print("get_importer bytes:", pkgutil.get_importer(os.fsencode(root)) is imp)
    missing = os.path.join(tmp, "missing_3596")
    print("get_importer missing:", pkgutil.get_importer(missing),
          missing in sys.path_importer_cache)
    a_file = os.path.join(root, "notes.txt")
    print("get_importer file:", pkgutil.get_importer(a_file), a_file in sys.path_importer_cache)
    zimp = pkgutil.get_importer(zip_path)
    print("get_importer zip:", type(zimp).__name__, sys.path_importer_cache.get(zip_path) is zimp)
    print("get_importer int:", catch(lambda: pkgutil.get_importer(5)))
    print("get_importer arg error:", catch(lambda: pkgutil.get_importer()))

    hook_calls = []
    token = os.path.join(tmp, "custom_hook_token")
    none_token = os.path.join(tmp, "none_hook_token")
    os.makedirs(none_token)

    class HookFinder:
        def __init__(self, path):
            self.path = path

        def iter_modules(self, prefix=""):
            yield prefix + "hooked_mod", False
            yield prefix + "hooked_pkg", True
            yield prefix + "hooked_mod", True

    def my_hook(path):
        hook_calls.append(rel(path))
        if path == token:
            return HookFinder(path)
        if path == none_token:
            return None
        raise ImportError("not mine")

    sys.path_hooks.insert(0, my_hook)
    try:
        custom = pkgutil.get_importer(token)
        print("custom hook:", type(custom).__name__, sys.path_importer_cache.get(token) is custom)
        print("custom hook cached reuse:", pkgutil.get_importer(token) is custom)
        print("hook returning None:", pkgutil.get_importer(none_token),
              none_token in sys.path_importer_cache)
        print("hook calls:", hook_calls)
        print("iter_modules custom:",
              [(m.name, m.ispkg) for m in pkgutil.iter_modules([token], "pre.")])
    finally:
        sys.path_hooks.remove(my_hook)

    # ── 8. iter_modules ────────────────────────────────────────────────────────
    found = list(pkgutil.iter_modules([root]))
    print("iter_modules root:", [(m.name, m.ispkg) for m in found])
    print("iter_modules finder:", found[0].module_finder is imp, type(found[0]).__name__)
    print("iter_modules prefix:", [m.name for m in pkgutil.iter_modules([root], "p.")])
    print("iter_modules dedup:", [(m.name, rel(m.module_finder.path))
                                  for m in pkgutil.iter_modules([root, root2])
                                  if m.name.startswith("nat_mod")])
    print("iter_modules PathLike:", [m.name for m in pkgutil.iter_modules([pathlib.Path(root2)])])
    print("iter_modules missing dir:", list(pkgutil.iter_modules([missing])))
    print("iter_modules empty:", list(pkgutil.iter_modules([])))
    lazy = pkgutil.iter_modules(root)
    print("iter_modules str lazy:", type(lazy).__name__, catch(lambda: next(lazy)))
    print("iter_modules bytes:", catch(lambda: list(pkgutil.iter_modules(b"ab"))))
    print("iter_modules int:", catch(lambda: list(pkgutil.iter_modules(5))))
    print("iter_modules arg error:", catch(lambda: pkgutil.iter_modules(None, "", 3)))

    class BadPairs:
        def __init__(self, items):
            self.items = items

        def iter_modules(self, prefix=""):
            return self.items

    def bad_pairs(items):
        importers = [BadPairs(items)]
        orig = pkgutil.get_importer
        pkgutil.get_importer = lambda item: item
        try:
            return catch(lambda: list(pkgutil.iter_modules(importers)))
        finally:
            pkgutil.get_importer = orig

    print("unpack one:", bad_pairs([("only",)]))
    print("unpack three:", bad_pairs([("a", True, 3)]))
    print("unpack int:", bad_pairs([7]))
    print("patched get_importer:", bad_pairs([("x", False)])[1][0][1:])

    gen = pkgutil.iter_modules([root])
    first = next(gen)
    print("throw:", first.name, catch(lambda: gen.throw(KeyError("boom"))),
          catch(lambda: next(gen))[0])
    gen = pkgutil.iter_modules([root])
    next(gen)
    gen.close()
    print("close:", catch(lambda: next(gen))[0])

    # iter_modules(None): sys.meta_path finders, then sys.path importers.
    class MetaFinder:
        def iter_modules(self, prefix=""):
            yield prefix + "from_meta", False

    meta = MetaFinder()
    sys.meta_path[:] = [meta]
    sys.path[:] = [root2]
    try:
        importers = list(pkgutil.iter_importers())
        top = [(m.name, m.ispkg) for m in pkgutil.iter_modules()]
    finally:
        sys.meta_path[:] = saved_meta
        sys.path[:] = saved_path
    print("iter_importers():", importers[0] is meta, type(importers[1]).__name__, len(importers))
    print("iter_modules(None):", top)

    # zip archives
    print("iter_modules zip:", [(m.name, m.ispkg) for m in pkgutil.iter_modules([zip_path])])
    print("iter_modules zip prefix:",
          [(m.name, m.ispkg) for m in pkgutil.iter_modules([os.path.join(zip_path, "zpkg")], "z.")])

    # ── 9. iter_importers ──────────────────────────────────────────────────────
    print("iter_importers relative:", catch(lambda: list(pkgutil.iter_importers(".rel"))))
    print("iter_importers int:", catch(lambda: list(pkgutil.iter_importers(5))))
    print("iter_importers non-package:", list(pkgutil.iter_importers("math.sin")))
    print("iter_importers missing package:",
          catch(lambda: list(pkgutil.iter_importers("no_such_pkg_3596.mod")))[0])
    sys.path.insert(0, root)
    sys.path.insert(1, root2)
    try:
        pkg_importers = list(pkgutil.iter_importers("nat_pkg.helper"))
        print("iter_importers dotted:", [rel(i.path) for i in pkg_importers])

        # ── 10. walk_packages ──────────────────────────────────────────────────
        walked = [(m.name, m.ispkg) for m in pkgutil.walk_packages([root])]
        print("walk_packages root:", walked)
        errors = []
        walked = [m.name for m in pkgutil.walk_packages([root], onerror=errors.append)]
        print("walk_packages onerror:", errors, len(walked))
        print("walk_packages prefix:",
              [m.name for m in pkgutil.walk_packages([root], "pre.", errors.append)], errors)
        print("walk runtime error:",
              catch(lambda: [m.name for m in pkgutil.walk_packages([root2])]))
        sys.modules.pop("nat_broken_rt", None)

        def onerror_info(name):
            print("  onerror:", name, type(sys.exception()).__name__, sys.exception())

        print("walk runtime caught:",
              [m.name for m in pkgutil.walk_packages([root2], onerror=onerror_info)])
        sys.modules.pop("nat_broken_rt", None)

        def onerror_reraise(name):
            raise

        print("walk reraise:", catch(lambda: list(pkgutil.walk_packages([root2], "", onerror_reraise))))
        sys.modules.pop("nat_broken_rt", None)

        def onerror_raise_new(name):
            raise ValueError("from onerror " + name)

        try:
            list(pkgutil.walk_packages([root2], onerror=onerror_raise_new))
        except ValueError as exc:
            print("walk new error:", exc, type(exc.__context__).__name__)
        sys.modules.pop("nat_broken_rt", None)

        walker = pkgutil.walk_packages([root])
        names = []
        for info in walker:
            names.append(info.name)
            if info.name == "nat_pkg.sub":
                break
        walker.close()
        print("walk close:", names, catch(lambda: next(walker))[0])

        class Stop(Exception):
            pass

        walker = pkgutil.walk_packages([root])
        while next(walker).name != "nat_pkg.helper":
            pass
        print("walk throw in sub:", catch(lambda: walker.throw(Stop("halt"))),
              catch(lambda: next(walker))[0])

        orig_iter_modules = pkgutil.iter_modules
        pkgutil.iter_modules = lambda path=None, prefix="": iter(
            [pkgutil.ModuleInfo(None, prefix + "patched", False)])
        try:
            print("walk patched iter_modules:", [m.name for m in pkgutil.walk_packages([root])])
        finally:
            pkgutil.iter_modules = orig_iter_modules

        # ── 11. get_data ───────────────────────────────────────────────────────
        print("get_data:", pkgutil.get_data("nat_pkg", "blob.bin"),
              pkgutil.get_data("nat_pkg", "res/data.txt"))
        print("get_data module:", pkgutil.get_data("nat_pkg.helper", "blob.bin"))
        print("get_data missing pkg:", pkgutil.get_data("no_such_pkg_3596", "x"))
        print("get_data builtin:", pkgutil.get_data("sys", "x"))
        print("get_data missing resource:",
              catch(lambda: pkgutil.get_data("nat_pkg", "nope.bin"))[0])
        print("get_data bytes resource:", catch(lambda: pkgutil.get_data("nat_pkg", b"blob.bin")))
        print("data-only before:", "nat_data_only" in sys.modules)
        print("get_data loads:", pkgutil.get_data("nat_data_only", "info.txt"),
              "nat_data_only" in sys.modules, sys.modules["nat_data_only"].LOADED)

        # ── 12. resolve_name (fixtures) ────────────────────────────────────────
        print("resolve:", pkgutil.resolve_name("nat_pkg.helper:double")(21),
              pkgutil.resolve_name("nat_pkg.helper:Box.Inner.ANSWER"),
              pkgutil.resolve_name("nat_pkg.helper.Box.Inner.ANSWER"),
              pkgutil.resolve_name("nat_pkg.sub.leaf").LEAF,
              pkgutil.resolve_name("nat_pkg.sub.leaf:LEAF"))
        print("resolve attr error:",
              catch(lambda: pkgutil.resolve_name("nat_pkg.helper.Box.Missing")))
        print("resolve import error:", catch(lambda: pkgutil.resolve_name("nat_broken_imp.x")))

        # ── 13. get_loader / find_loader ───────────────────────────────────────
        def record(fn):
            with warnings.catch_warnings(record=True) as caught:
                warnings.simplefilter("always")
                result = catch(fn)
            return result, [(w.category.__name__, str(w.message)) for w in caught], caught

        result, ws, caught = record(lambda: type(pkgutil.find_loader("nat_pkg.helper")).__name__)
        print("find_loader:", result, ws)
        print("find_loader warning at caller:", caught[0].filename == __file__)
        result, ws, caught = record(lambda: type(pkgutil.get_loader("nat_pkg")).__name__)
        print("get_loader in sys.modules:", result, ws)
        print("get_loader warning at caller:", caught[0].filename == __file__)
        result, ws, _ = record(lambda: type(pkgutil.get_loader("nat_mod_c")).__name__)
        print("get_loader not imported:", result, ws)
        fake = types.ModuleType("fake_3596")
        result, ws, _ = record(lambda: pkgutil.get_loader(fake))
        print("get_loader bare module:", result, ws)
        fake.__spec__ = importlib.machinery.ModuleSpec("fake_3596", None)
        result, ws, caught = record(lambda: pkgutil.get_loader(fake))
        print("get_loader spec without loader:", result, ws)
        print("nested find_loader warning:", caught[1].lineno, caught[1].filename != __file__)
        sys.modules["nat_none_3596"] = None
        result, ws, _ = record(lambda: pkgutil.get_loader("nat_none_3596"))
        print("get_loader None in sys.modules:", result, ws)
        del sys.modules["nat_none_3596"]
        print("get_loader int:", record(lambda: pkgutil.get_loader(123))[:2])
        print("find_loader relative:", record(lambda: pkgutil.find_loader(".rel"))[:2])
        print("find_loader missing:", record(lambda: pkgutil.find_loader("no_such_mod_3596"))[:2])
        print("find_loader missing parent:",
              record(lambda: pkgutil.find_loader("no_such_pkg_3596.mod"))[:2])
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                pkgutil.find_loader("")
        except ImportError as exc:
            print("find_loader wrapped:", exc, type(exc.__cause__).__name__,
                  exc.__context__ is exc.__cause__, exc.__suppress_context__)
        with warnings.catch_warnings():
            warnings.simplefilter("error", DeprecationWarning)
            print("get_loader as error:", catch(lambda: pkgutil.get_loader("nat_pkg")))

        # ── 14. extend_path ────────────────────────────────────────────────────
        ext_a = os.path.join(tmp, "ext_a")
        ext_b = os.path.join(tmp, "ext_b")
        ext_c = os.path.join(tmp, "ext_c")
        write(os.path.join(ext_a, "nat_ns", "__init__.py"), "")
        write(os.path.join(ext_b, "nat_ns", "mod.py"), "")
        os.makedirs(ext_c)
        write(os.path.join(ext_c, "nat_ns.pkg"),
              "# a comment\n\n/virtual/one\n  indented\n#another\n/virtual/two")
        write(os.path.join(ext_b, "nat_ns", "child", "x.py"), "")
        write(os.path.join(ext_a, "nat_ns", "nat_ns.child.pkg"), "/virtual/child\n")
        sys.path[:0] = [ext_a, ext_b, ext_c, 42, b"bytes-entry"]
        try:
            base = [os.path.join(ext_a, "nat_ns")]
            extended = pkgutil.extend_path(base, "nat_ns")
            print("extend_path:", [rel(p) if os.path.isabs(p) and p.startswith(tmp) else p
                                   for p in extended])
            print("extend_path copy:", extended is not base, len(base))

            class L(list):
                pass

            sub = pkgutil.extend_path(L(base), "nat_ns")
            print("extend_path list subclass:", type(sub).__name__, len(sub))
            print("extend_path non-list:", pkgutil.extend_path(("a",), "nat_ns"),
                  pkgutil.extend_path(None, "nat_ns"))
            print("extend_path missing parent:",
                  pkgutil.extend_path(["x"], "no_parent_3596.child"))
            print("extend_path parent without __path__:", pkgutil.extend_path(["y"], "math.child"))
            ns = types.ModuleType("nat_ns")
            ns.__path__ = [os.path.join(ext_a, "nat_ns"), os.path.join(ext_b, "nat_ns")]
            sys.modules["nat_ns"] = ns
            child = pkgutil.extend_path([], "nat_ns.child")
            print("extend_path dotted:", [rel(p) if p.startswith(tmp) else p for p in child])
            print("extend_path int name:", catch(lambda: pkgutil.extend_path([], 5)))
        finally:
            del sys.path[:5]
            sys.modules.pop("nat_ns", None)
    finally:
        sys.path[:] = saved_path
        sys.meta_path[:] = saved_meta
        for key in set(sys.modules) - saved_modules:
            del sys.modules[key]
        for key in set(sys.path_importer_cache) - cached_keys:
            del sys.path_importer_cache[key]

print("done")
