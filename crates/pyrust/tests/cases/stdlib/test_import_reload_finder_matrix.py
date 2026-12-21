# Differential CPython 3.12.3 parity matrix for issue #4283 (T30):
# reload, sys.modules mid-import mutation, sys.meta_path, sys.path_hooks /
# path_importer_cache, PEP 420 namespace merge, circular & relative imports,
# zipimport, and importlib.import_module / importlib.util helpers.

import importlib, importlib.machinery, importlib.metadata, importlib.util
import os, sys, tempfile, types, zipfile, zipimport


def make_norm(tmpdir):
    roots = sorted({tmpdir, os.path.abspath(tmpdir), os.path.realpath(tmpdir)}, key=len, reverse=True)

    def norm(val):
        if val is None:
            return None
        s = str(val)
        for r in roots:
            s = s.replace(r, "<TMP>").replace(r.replace("\\", "/"), "<TMP>")
        return s.replace("\\", "/")

    return norm


def write_file(root, relpath, content):
    full = os.path.join(root, *relpath.split("/"))
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "w", encoding="utf-8") as fp:
        fp.write(content)
    return full


def capture_err(fn, norm=None):
    try:
        fn()
        return ("OK", None)
    except Exception as exc:
        return (type(exc).__name__, norm(str(exc)) if norm is not None else str(exc))


_ORIG_PATH = list(sys.path)
_ORIG_META_PATH = list(sys.meta_path)
_ORIG_PATH_HOOKS = list(sys.path_hooks)
_ORIG_CACHE_KEYS = set(sys.path_importer_cache.keys())
_ORIG_MODULES = set(sys.modules.keys())

try:
    with tempfile.TemporaryDirectory() as tmpdir:
        norm = make_norm(tmpdir)

        # 1. importlib.reload() on regular module + disk rewrite + invalidate_caches
        d1 = os.path.join(tmpdir, "s1")
        rel_path = write_file(d1, "relmod_4283.py", "VAL = 1\nOLD_ONLY = 'kept'\ndef fn(): return 10\n")
        sys.path.insert(0, d1)
        import relmod_4283

        relmod_4283.DYNAMIC = "dyn"
        write_file(d1, "relmod_4283.py", "VAL = 2\nNEW_ONLY = 'added'\ndef fn(): return 20\n")
        importlib.invalidate_caches()
        r1 = importlib.reload(relmod_4283)
        print(
            "S1_reload_mod:", r1 is relmod_4283, r1 is sys.modules["relmod_4283"],
            r1.VAL, r1.fn(), r1.OLD_ONLY, r1.DYNAMIC, r1.NEW_ONLY,
        )

        # 2. importlib.reload() on package + submodule + error cases
        write_file(d1, "relpkg_4283/__init__.py", "PKG = 1\nKEEP = 'p'\n")
        write_file(d1, "relpkg_4283/sub.py", "from . import PKG\nSUB = PKG + 10\n")
        import relpkg_4283, relpkg_4283.sub

        old_sub = relpkg_4283.sub
        write_file(d1, "relpkg_4283/__init__.py", "PKG = 2\n")
        write_file(d1, "relpkg_4283/sub.py", "from . import PKG\nSUB = PKG + 100\n")
        importlib.invalidate_caches()
        pkg2 = importlib.reload(relpkg_4283)
        print("S2_reload_pkg:", pkg2 is relpkg_4283, pkg2.PKG, pkg2.KEEP, pkg2.sub is old_sub, pkg2.sub.SUB)
        sub2 = importlib.reload(relpkg_4283.sub)
        print("S2_reload_sub:", sub2 is old_sub, sub2 is relpkg_4283.sub, sub2.SUB)

        ghost = types.ModuleType("ghost_4283")
        nospec = types.ModuleType("nospec_4283")
        nospec.__spec__ = None
        sys.modules["nospec_4283"] = nospec
        mismatched = types.ModuleType("mis_a_4283")
        sys.modules["mis_b_4283"] = mismatched
        os.remove(rel_path)
        importlib.invalidate_caches()
        print(
            "S2_reload_errs:",
            capture_err(lambda: importlib.reload(123)),
            capture_err(lambda: importlib.reload(ghost)),
            capture_err(lambda: importlib.reload(nospec)),
            capture_err(lambda: importlib.reload(mismatched)),
            capture_err(lambda: importlib.reload(relmod_4283)),
        )

        # 3. sys.modules mutation mid-import & None/prepopulated sentinels
        d3 = os.path.join(tmpdir, "s3")
        write_file(
            d3, "selfrep_mod_4283.py",
            "import sys, types\nrep = types.ModuleType(__name__)\n"
            "rep.TAG = 'replaced_mod'\nsys.modules[__name__] = rep\n",
        )
        write_file(
            d3, "selfrep_obj_4283.py",
            "import sys\nclass Proxy:\n    TAG = 'replaced_proxy'\nsys.modules[__name__] = Proxy()\n",
        )
        sys.path.insert(0, d3)
        import selfrep_mod_4283, selfrep_obj_4283

        sys.modules["blocked_4283"] = None
        sys.modules["blkpkg_4283"] = None
        prepop = types.SimpleNamespace(VAL=777)
        sys.modules["prepop_4283"] = prepop
        import prepop_4283

        try:
            import blocked_4283  # noqa: F401
        except ModuleNotFoundError as exc:
            blocked_info = (type(exc).__name__, str(exc), exc.name)

        def _imp_blksub():
            import blkpkg_4283.sub  # noqa: F401

        print(
            "S3_sys_modules:",
            selfrep_mod_4283.TAG, selfrep_mod_4283 is sys.modules["selfrep_mod_4283"],
            selfrep_obj_4283.TAG, type(selfrep_obj_4283).__name__,
            selfrep_obj_4283 is sys.modules["selfrep_obj_4283"],
            prepop_4283 is prepop, prepop_4283.VAL, blocked_info, capture_err(_imp_blksub),
        )

        # 4. sys.meta_path ordering, None fallthrough, loader lifecycle & errors
        mp_events = []

        class CustomMod(types.ModuleType):
            pass

        class MetaLoader:
            def __init__(self, src, custom=False):
                self.src, self.custom = src, custom

            def create_module(self, spec):
                mp_events.append(("create", spec.name, self.custom))
                if self.custom:
                    m = CustomMod(spec.name)
                    m.FROM_CREATE = "yes"
                    return m
                return None

            def exec_module(self, mod):
                mp_events.append(("exec", mod.__name__))
                exec(self.src, mod.__dict__)

        class FinderA:
            def find_spec(self, fullname, path, target=None):
                if fullname.startswith("mp4283_"):
                    mp_events.append(("A", fullname))
                if fullname == "mp4283_boom":
                    raise ValueError("finder_a_boom")
                return None

        class FinderB:
            def find_spec(self, fullname, path, target=None):
                if fullname.startswith("mp4283_"):
                    mp_events.append(("B", fullname))
                if fullname == "mp4283_default":
                    return importlib.machinery.ModuleSpec(fullname, MetaLoader("X = 11\n"), origin="meta://def")
                if fullname == "mp4283_custom":
                    src = "Y = FROM_CREATE + '_exec'\ndef get_y(): return Y\n"
                    return importlib.machinery.ModuleSpec(fullname, MetaLoader(src, True), origin="meta://cus")
                return None

        sys.meta_path.insert(0, FinderB())
        sys.meta_path.insert(0, FinderA())
        import mp4283_default, mp4283_custom

        y_before = mp4283_custom.get_y()
        mp4283_custom.Y = "mutated"
        mp_boom = capture_err(lambda: importlib.import_module("mp4283_boom"))
        print(
            "S4_meta_path:",
            mp4283_default.X, type(mp4283_default) is types.ModuleType,
            mp4283_default.__spec__.origin, mp4283_default.__loader__ is mp4283_default.__spec__.loader,
            mp4283_default.__package__, y_before, mp4283_custom.get_y(),
            type(mp4283_custom) is CustomMod, type(mp4283_custom.__dict__) is dict,
            mp_boom, mp_events,
        )

        # 5. sys.path_hooks fallthrough, path_importer_cache & invalidate_caches
        hook_log, inv_log = [], []
        pa, pb, pbad = (os.path.join(tmpdir, n) for n in ("v4283a", "v4283b", "v4283bad"))

        class VPathLoader:
            def __init__(self, src): self.src = src
            def create_module(self, spec): return None
            def exec_module(self, mod): exec(self.src, mod.__dict__)

        class VPathFinder:
            def __init__(self, tag, table): self.tag, self.table = tag, table
            def find_spec(self, fullname, target=None):
                if fullname in self.table:
                    return importlib.machinery.ModuleSpec(fullname, VPathLoader(self.table[fullname]), origin=f"{self.tag}/{fullname}")
                return None
            def invalidate_caches(self): inv_log.append(self.tag)

        def hook1(entry):
            if entry in (pa, pb, pbad, "v4283rel://x"):
                hook_log.append(("h1", norm(entry)))
            if entry == pa:
                return VPathFinder("A", {"ph_a_4283": "A_VAL = 'from_a'\n"})
            raise ImportError("not h1")

        def hook2(entry):
            if entry in (pa, pb, pbad, "v4283rel://x"):
                hook_log.append(("h2", norm(entry)))
            if entry == pb:
                return VPathFinder("B", {"ph_b_4283": "B_VAL = 'from_b'\n"})
            if entry == "v4283rel://x":
                return VPathFinder("R", {"ph_r_4283": "R_VAL = 'from_r'\n"})
            raise ImportError("not h2")

        sys.path_hooks.insert(0, hook2)
        sys.path_hooks.insert(0, hook1)
        for p in (pa, pb, "v4283rel://x", pbad):
            sys.path.insert(0, p)
        import ph_a_4283, ph_b_4283, ph_r_4283

        bad_before = hook_log.count(("h1", norm(pbad)))
        capture_err(lambda: importlib.import_module("ph_missing_4283"))
        bad_after = hook_log.count(("h1", norm(pbad)))
        pre_cache = (
            isinstance(sys.path_importer_cache.get(pa), VPathFinder),
            isinstance(sys.path_importer_cache.get(pb), VPathFinder),
            isinstance(sys.path_importer_cache.get("v4283rel://x"), VPathFinder),
            pbad in sys.path_importer_cache and sys.path_importer_cache[pbad] is None,
        )
        importlib.invalidate_caches()
        post_cache = (
            isinstance(sys.path_importer_cache.get(pa), VPathFinder),
            isinstance(sys.path_importer_cache.get(pb), VPathFinder),
            "v4283rel://x" in sys.path_importer_cache,
            pbad in sys.path_importer_cache,
        )
        print(
            "S5_path_hooks:", ph_a_4283.A_VAL, ph_b_4283.B_VAL, ph_r_4283.R_VAL,
            pre_cache, post_cache, bad_before, bad_after, sorted(inv_log), hook_log,
        )

        # 6. Multi-entry PEP 420 namespace package merge + dynamic dir_c
        dir_a, dir_b, dir_c = (os.path.join(tmpdir, n) for n in ("ns_a", "ns_b", "ns_c"))
        write_file(dir_a, "ns4283/mod_a.py", "A = 'from_a'\n")
        write_file(dir_a, "ns4283/sub/x.py", "X = 1\n")
        write_file(dir_b, "ns4283/mod_b.py", "from . import mod_a\nB = mod_a.A + '+b'\n")
        sys.path.insert(0, dir_b)
        sys.path.insert(0, dir_a)
        import ns4283, ns4283.mod_a, ns4283.mod_b, ns4283.sub.x

        locs_before = [norm(p) for p in ns4283.__spec__.submodule_search_locations]
        write_file(dir_c, "ns4283/mod_c.py", "C = 'from_c'\n")
        write_file(dir_c, "ns4283/sub/y.py", "Y = 2\n")
        sys.path.append(dir_c)
        import ns4283.mod_c, ns4283.sub.y
        print(
            "S6_namespace:", ns4283.__file__ is None, type(ns4283.__loader__).__name__,
            ns4283.__spec__.origin is None, ns4283.__spec__.has_location,
            locs_before, [norm(p) for p in ns4283.__path__], [norm(p) for p in ns4283.sub.__path__],
            ns4283.mod_a.A, ns4283.mod_b.B, ns4283.mod_c.C, ns4283.sub.x.X, ns4283.sub.y.Y,
        )

        # 7. Circular imports & partial initialization errors
        d7 = os.path.join(tmpdir, "s7")
        write_file(d7, "circ_ok_a_4283.py", "import circ_ok_b_4283\nA_VAL = 10\n")
        write_file(d7, "circ_ok_b_4283.py", "import circ_ok_a_4283\nB_VAL = 20\ndef get_a(): return circ_ok_a_4283.A_VAL\n")
        write_file(d7, "circ_bad_a_4283.py", "import circ_bad_b_4283\nMISSING = 1\n")
        write_file(d7, "circ_bad_b_4283.py", "from circ_bad_a_4283 import MISSING\n")
        write_file(d7, "self_circ_4283.py", "from self_circ_4283 import X\nX = 1\n")
        sys.path.insert(0, d7)
        import circ_ok_a_4283

        def _check_circ(name):
            try:
                importlib.import_module(name)
                return ("OK",)
            except ImportError as exc:
                return (type(exc).__name__, norm(str(exc)), exc.name, exc.name_from, norm(exc.path), name in sys.modules)

        print(
            "S7_circular:", circ_ok_a_4283.A_VAL, circ_ok_a_4283.circ_ok_b_4283.B_VAL,
            circ_ok_a_4283.circ_ok_b_4283.get_a(), _check_circ("circ_bad_a_4283"), _check_circ("self_circ_4283"),
        )

        # 8. Relative imports (multi-level & error cases)
        d8 = os.path.join(tmpdir, "s8")
        write_file(d8, "relh_4283/__init__.py", "ROOT = 'root'\n")
        write_file(d8, "relh_4283/sibling.py", "SIB = 'sib'\n")
        write_file(d8, "relh_4283/sub/__init__.py", "from .. import ROOT\nSUB_ROOT = ROOT\n")
        write_file(d8, "relh_4283/sub/leaf.py", "from . import SUB_ROOT\nfrom ..sibling import SIB\nLEAF = SUB_ROOT + ':' + SIB\n")
        write_file(d8, "relh_4283/sub/beyond.py", "from ... import sibling\n")
        sys.path.insert(0, d8)
        import relh_4283.sub.leaf
        print(
            "S8_relative:", relh_4283.sub.leaf.LEAF,
            capture_err(lambda: importlib.import_module("relh_4283.sub.beyond")),
            capture_err(lambda: exec("from . import foo", {"__name__": "solo_4283", "__package__": ""})),
            capture_err(lambda: exec("from . import foo", {"__name__": "solo_4283", "__package__": None})),
        )

        # 9. zipimport via sys.path (module, package, submodule, reload)
        zpath = os.path.join(tmpdir, "bundle_4283.zip")
        with zipfile.ZipFile(zpath, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("ztop_4283.py", "ZVAL = 42\ndef dbl(n): return n * 2\n")
            zf.writestr("zpkg_4283/__init__.py", "ZPKG = 'zroot'\n")
            zf.writestr("zpkg_4283/sub.py", "from . import ZPKG\nZSUB = ZPKG + ':sub'\n")
            zf.writestr("zpkg_4283/data.bin", b"zip-payload-4283")
        sys.path.insert(0, zpath)
        import ztop_4283, zpkg_4283, zpkg_4283.sub
        print(
            "S9_zip_syspath:", ztop_4283.ZVAL, ztop_4283.dbl(21), importlib.reload(ztop_4283) is ztop_4283,
            zpkg_4283.ZPKG, zpkg_4283.sub.ZSUB, zpkg_4283.sub.__package__,
            norm(ztop_4283.__file__), norm(zpkg_4283.__file__),
            isinstance(ztop_4283.__spec__.loader, zipimport.zipimporter),
            isinstance(sys.path_importer_cache.get(zpath), zipimport.zipimporter),
        )

        # 10. Direct zipimport.zipimporter API & error cases
        zi = zipimport.zipimporter(zpath)
        zi_sub = zipimport.zipimporter(os.path.join(zpath, "zpkg_4283"))
        zspec_mod, zspec_pkg, zcode = zi.find_spec("ztop_4283"), zi.find_spec("zpkg_4283"), zi.get_code("ztop_4283")
        corrupt_zip = write_file(tmpdir, "corrupt_4283.zip", "not a valid zip file")
        print(
            "S10_zipimporter:", norm(zi.archive), norm(zi.prefix), norm(zi_sub.prefix),
            (zspec_mod.name, norm(zspec_mod.origin), zspec_mod.submodule_search_locations is None),
            (zspec_pkg.name, norm(zspec_pkg.origin), [norm(p) for p in zspec_pkg.submodule_search_locations]),
            zi.find_spec("no_such_zmod_4283") is None, zi.is_package("ztop_4283"), zi.is_package("zpkg_4283"),
            "ZVAL = 42" in zi.get_source("ztop_4283"), zi.get_data(os.path.join(zpath, "zpkg_4283", "data.bin")),
            zcode.co_name, "dbl" in zcode.co_names, norm(zi.get_filename("ztop_4283")),
        )
        print(
            "S10_zip_errs:",
            capture_err(lambda: zipimport.zipimporter(os.path.join(tmpdir, "missing.zip")))[0],
            capture_err(lambda: zipimport.zipimporter(corrupt_zip))[0],
            capture_err(lambda: zi.get_source("missing_zmod"))[0],
            capture_err(lambda: zi.is_package("missing_zmod"))[0],
            capture_err(lambda: zi.get_code("missing_zmod"))[0],
            capture_err(lambda: zi.get_data(os.path.join(zpath, "zpkg_4283", "nope.bin")), norm),
        )

        # 11. importlib.import_module & importlib.util.resolve_name
        print(
            "S11_import_module:",
            importlib.import_module("relh_4283.sub.leaf") is relh_4283.sub.leaf,
            importlib.import_module(".leaf", package="relh_4283.sub") is relh_4283.sub.leaf,
            importlib.import_module("..sibling", package="relh_4283.sub").SIB,
            capture_err(lambda: importlib.import_module(".leaf")),
            capture_err(lambda: importlib.import_module("...sibling", package="relh_4283.sub")),
            capture_err(lambda: importlib.import_module("definitely_missing_4283")),
        )
        print(
            "S11_resolve_name:",
            importlib.util.resolve_name("pkg.mod", None),
            importlib.util.resolve_name(".leaf", "relh_4283.sub"),
            importlib.util.resolve_name("..sibling", "relh_4283.sub"),
            capture_err(lambda: importlib.util.resolve_name(".leaf", None)),
            capture_err(lambda: importlib.util.resolve_name("...x", "relh_4283.sub")),
        )

        # 12. importlib.util.find_spec, spec_from_loader, module_from_spec
        sp_mod = importlib.util.find_spec("relh_4283.sub.leaf")
        sp_rel = importlib.util.find_spec(".leaf", package="relh_4283.sub")
        sp_ns = importlib.util.find_spec("ns4283")

        class SimpleLoader:
            def create_module(self, spec): return None
            def exec_module(self, mod): mod.BUILT = f"{mod.__name__}|{mod.__package__}"

        sl_mod = importlib.util.spec_from_loader("syn_mod_4283", SimpleLoader(), origin="syn://mod", is_package=False)
        built_mod = importlib.util.module_from_spec(sl_mod)
        sl_mod.loader.exec_module(built_mod)
        sl_pkg = importlib.util.spec_from_loader("syn_pkg_4283", SimpleLoader(), origin="syn://pkg", is_package=True)
        built_pkg = importlib.util.module_from_spec(sl_pkg)
        sl_pkg.loader.exec_module(built_pkg)
        print(
            "S12_util:", sp_mod.name, norm(sp_mod.origin), sp_rel.name, sp_ns.name, sp_ns.origin is None,
            importlib.util.find_spec("no_such_top_4283") is None,
            capture_err(lambda: importlib.util.find_spec("no_such_parent_4283.child")),
            capture_err(lambda: importlib.util.find_spec(".leaf")),
            capture_err(lambda: importlib.util.find_spec("nospec_4283")),
            built_mod.BUILT, built_mod.__spec__ is sl_mod, built_mod.__loader__ is sl_mod.loader,
            hasattr(built_mod, "__path__"), built_pkg.BUILT, built_pkg.__package__, list(built_pkg.__path__),
        )
finally:
    sys.path[:] = _ORIG_PATH
    sys.meta_path[:] = _ORIG_META_PATH
    sys.path_hooks[:] = _ORIG_PATH_HOOKS
    for k in list(sys.path_importer_cache.keys()):
        if k not in _ORIG_CACHE_KEYS:
            sys.path_importer_cache.pop(k, None)
    for k in list(sys.modules.keys()):
        if k not in _ORIG_MODULES:
            sys.modules.pop(k, None)
