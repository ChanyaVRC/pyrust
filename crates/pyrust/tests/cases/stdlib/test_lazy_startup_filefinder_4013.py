# Differential CPython 3.12.3 parity test for issue #4013 (W3):
# Deferring default FileFinder materialization during startup site customize
# probes must preserve 100% observable import-system semantics across:
# 1. sys.path_importer_cache key order & value types for -c, script, and -m
# 2. Custom sys.path_hooks inserted before first user import
# 3. Real sitecustomize.py on sys.path
# 4. Zip archive on PYTHONPATH (eager zipimporter activation)
# 5. importlib.invalidate_caches() as very first statement
# 6. -S and -I startup modes
# 7. Sourceless .pyc module & package as very first import
# 8. PEP 420 namespace packages (_NamespacePath) as very first import
# 9. pkgutil.get_importer / pkgutil.iter_modules as very first statements
# 10. .pth / site.addsitedir, sys.path_importer_cache rebinding, and os.chdir

import os
import py_compile
import subprocess
import sys
import tempfile
import zipfile


def run_child(args, env=None, cwd=None):
    merged_env = dict(os.environ)
    if env is not None:
        merged_env.update(env)
    proc = subprocess.run(
        [sys.executable, *args],
        cwd=cwd,
        env=merged_env,
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"child {args!r} failed (rc={proc.returncode}):\n"
            f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc.stdout.replace("\r\n", "\n").strip()


with tempfile.TemporaryDirectory() as td:
    dir_a = os.path.join(td, "dir_a")
    missing_b = os.path.join(td, "missing_b")
    dir_c = os.path.join(td, "dir_c")
    os.makedirs(dir_a)
    os.makedirs(dir_c)

    # --- 1. -c, script, and -m startup path_importer_cache order & types -----
    probe_code = (
        "import sys\n"
        f"targets = {{{dir_a!r}: 'dir_a', {missing_b!r}: 'missing_b', {dir_c!r}: 'dir_c'}}\n"
        "items = [\n"
        "    (targets[k], type(v).__name__, (v.path == k if v is not None else None))\n"
        "    for k, v in sys.path_importer_cache.items()\n"
        "    if k in targets\n"
        "]\n"
        "import importlib.machinery\n"
        "is_ff = isinstance(sys.path_importer_cache["
        f"{dir_a!r}"
        "], importlib.machinery.FileFinder)\n"
        "print(items, is_ff)\n"
    )
    script_path = os.path.join(td, "run_script_4013.py")
    with open(script_path, "w", encoding="utf-8") as fp:
        fp.write(probe_code)
    mod_path = os.path.join(dir_a, "run_mod_4013.py")
    with open(mod_path, "w", encoding="utf-8") as fp:
        fp.write(probe_code)

    pp_env = {"PYTHONPATH": os.pathsep.join([dir_a, missing_b, dir_c])}
    print("mode_c:", run_child(["-c", probe_code], env=pp_env, cwd=td))
    print("mode_script:", run_child([script_path], env=pp_env, cwd=td))
    print("mode_m:", run_child(["-m", "run_mod_4013"], env=pp_env, cwd=td))

    # --- 2. Custom sys.path_hooks inserted before first import ---------------
    with open(os.path.join(dir_a, "probed_mod_4013.py"), "w", encoding="utf-8") as fp:
        fp.write("SOURCE = 'disk'\n")
    dir_unprobed = os.path.join(td, "dir_unprobed")
    os.makedirs(dir_unprobed)
    with open(os.path.join(dir_unprobed, "fresh_mod_4013.py"), "w", encoding="utf-8") as fp:
        fp.write("FRESH = 1\n")

    hook_code = (
        "import sys\n"
        "hook_calls = []\n"
        "def my_hook(path):\n"
        "    hook_calls.append(path)\n"
        "    raise ImportError('declined')\n"
        "sys.path_hooks.insert(0, my_hook)\n"
        "import probed_mod_4013\n"
        f"seen_before_clear = {dir_a!r} in hook_calls\n"
        f"finder_type = type(sys.path_importer_cache[{dir_a!r}]).__name__\n"
        f"sys.path.insert(0, {dir_unprobed!r})\n"
        "import fresh_mod_4013\n"
        f"seen_unprobed = {dir_unprobed!r} in hook_calls\n"
        "sys.path_importer_cache.clear()\n"
        "sys.modules.pop('probed_mod_4013', None)\n"
        "import probed_mod_4013 as pm2\n"
        f"seen_after_clear = {dir_a!r} in hook_calls\n"
        "print(probed_mod_4013.SOURCE, pm2.SOURCE, fresh_mod_4013.FRESH, "
        "seen_before_clear, finder_type, seen_unprobed, seen_after_clear)\n"
    )
    print("custom_hook:", run_child(["-c", hook_code], env={"PYTHONPATH": dir_a}, cwd=td))

    # --- 3. Real sitecustomize.py on sys.path --------------------------------
    dir_sc = os.path.join(td, "dir_sc")
    os.makedirs(dir_sc)
    with open(os.path.join(dir_sc, "sitecustomize.py"), "w", encoding="utf-8") as fp:
        fp.write(
            "import sys\n"
            f"targets = {{{dir_a!r}: 'dir_a', {dir_sc!r}: 'dir_sc'}}\n"
            "sys._sc_4013_cache_during = [\n"
            "    (targets[k], type(v).__name__)\n"
            "    for k, v in sys.path_importer_cache.items()\n"
            "    if k in targets\n"
            "]\n"
            "sys._sc_4013_ran = True\n"
        )
    sc_code = (
        "import sys\n"
        f"targets = {{{dir_a!r}: 'dir_a', {dir_sc!r}: 'dir_sc', {dir_c!r}: 'dir_c'}}\n"
        "after = [(targets[k], type(v).__name__) for k, v in sys.path_importer_cache.items() if k in targets]\n"
        "print(getattr(sys, '_sc_4013_ran', False), getattr(sys, '_sc_4013_cache_during', None), "
        f"type(sys.path_importer_cache[{dir_sc!r}]).__name__, after[:2])\n"
    )
    sc_env = {"PYTHONPATH": os.pathsep.join([dir_a, dir_sc, dir_c])}
    print("sitecustomize:", run_child(["-c", sc_code], env=sc_env, cwd=td))

    # --- 4. Zip archive on PYTHONPATH ----------------------------------------
    archive_zip = os.path.join(td, "bundle_4013.zip")
    with zipfile.ZipFile(archive_zip, "w") as zf:
        zf.writestr("zipped_4013.py", "ZIP_VAL = 4013\n")
    zip_code = (
        "import zipped_4013, sys, zipimport\n"
        f"targets = {{{dir_a!r}: 'dir_a', {missing_b!r}: 'missing_b', {archive_zip!r}: 'zip', {dir_c!r}: 'dir_c'}}\n"
        "order = [(targets[k], type(v).__name__) for k, v in sys.path_importer_cache.items() if k in targets]\n"
        f"is_zi = isinstance(sys.path_importer_cache[{archive_zip!r}], zipimport.zipimporter)\n"
        "print(zipped_4013.ZIP_VAL, is_zi, order)\n"
    )
    zip_env = {"PYTHONPATH": os.pathsep.join([dir_a, missing_b, archive_zip, dir_c])}
    print("zip_pythonpath:", run_child(["-c", zip_code], env=zip_env, cwd=td))

    # --- 5. importlib.invalidate_caches() as very first statement ------------
    late_missing = os.path.join(td, "late_created_4013")
    inv_code = (
        "import importlib\n"
        "importlib.invalidate_caches()\n"
        "import os, sys\n"
        f"os.makedirs({late_missing!r})\n"
        f"with open(os.path.join({late_missing!r}, 'born_4013.py'), 'w', encoding='utf-8') as fp:\n"
        "    fp.write('BORN = 7\\n')\n"
        "importlib.invalidate_caches()\n"
        "import born_4013\n"
        "import importlib.metadata\n"
        "importlib.invalidate_caches()\n"
        f"after = ({missing_b!r} in sys.path_importer_cache, {dir_a!r} in sys.path_importer_cache, "
        f"sys.path_importer_cache[{dir_a!r}]._path_mtime, type(sys.path_importer_cache[{late_missing!r}]).__name__)\n"
        "print(born_4013.BORN, after)\n"
    )
    inv_env = {"PYTHONPATH": os.pathsep.join([dir_a, missing_b, late_missing, dir_c])}
    print("invalidate_first:", run_child(["-c", inv_code], env=inv_env, cwd=td))

    # --- 6. -S and -I modes --------------------------------------------------
    dir_s_extra = os.path.join(td, "dir_s_extra")
    missing_s_extra = os.path.join(td, "missing_s_extra")
    os.makedirs(dir_s_extra)
    s_code = (
        "import sys\n"
        f"sys.path.insert(0, {missing_s_extra!r})\n"
        f"sys.path.insert(0, {dir_s_extra!r})\n"
        f"start_has = ({dir_s_extra!r} in sys.path_importer_cache, {missing_s_extra!r} in sys.path_importer_cache)\n"
        "try:\n"
        "    import definitely_missing_4013\n"
        "except ImportError:\n"
        "    pass\n"
        f"targets = {{{dir_s_extra!r}: 'dir_s', {missing_s_extra!r}: 'missing_s'}}\n"
        "after = [(targets[k], type(v).__name__) for k, v in sys.path_importer_cache.items() if k in targets]\n"
        "print(sys.flags.no_site, 'site' in sys.modules, start_has, after)\n"
    )
    print("mode_S:", run_child(["-S", "-c", s_code], env={"PYTHONPATH": os.pathsep.join([dir_a, missing_b])}, cwd=td))

    i_code = (
        "import sys\n"
        f"print(sys.flags.isolated, {dir_a!r} in sys.path, {dir_a!r} in sys.path_importer_cache)\n"
    )
    print("mode_I:", run_child(["-I", "-c", i_code], env={"PYTHONPATH": dir_a}, cwd=td))

    # --- 7. Sourceless .pyc as very first import -----------------------------
    dir_pyc = os.path.join(td, "dir_pyc")
    os.makedirs(dir_pyc)
    sl_src = os.path.join(dir_pyc, "sl_first_4013.py")
    sl_pyc = os.path.join(dir_pyc, "sl_first_4013.pyc")
    with open(sl_src, "w", encoding="utf-8") as fp:
        fp.write("SL_VAL = 99\n")
    py_compile.compile(sl_src, cfile=sl_pyc, doraise=True)
    os.remove(sl_src)

    sl_pkg_dir = os.path.join(dir_pyc, "slpkg_first_4013")
    os.makedirs(sl_pkg_dir)
    sl_pkg_src = os.path.join(sl_pkg_dir, "__init__.py")
    sl_pkg_pyc = os.path.join(sl_pkg_dir, "__init__.pyc")
    with open(sl_pkg_src, "w", encoding="utf-8") as fp:
        fp.write("SL_PKG = 100\n")
    py_compile.compile(sl_pkg_src, cfile=sl_pkg_pyc, doraise=True)
    os.remove(sl_pkg_src)

    pyc_code = (
        "import sl_first_4013, slpkg_first_4013, sys\n"
        "print(sl_first_4013.SL_VAL, type(sl_first_4013.__loader__).__name__, "
        "slpkg_first_4013.SL_PKG, type(slpkg_first_4013.__loader__).__name__, "
        f"type(sys.path_importer_cache[{dir_pyc!r}]).__name__)\n"
    )
    print("sourceless_first:", run_child(["-c", pyc_code], env={"PYTHONPATH": dir_pyc}, cwd=td))

    # --- 8. Namespace package (_NamespacePath) as very first import ----------
    ns_d1 = os.path.join(td, "ns_d1")
    ns_d2 = os.path.join(td, "ns_d2")
    os.makedirs(os.path.join(ns_d1, "nspkg4013"))
    os.makedirs(os.path.join(ns_d2, "nspkg4013"))
    with open(os.path.join(ns_d1, "nspkg4013", "a.py"), "w", encoding="utf-8") as fp:
        fp.write("A = 1\n")
    with open(os.path.join(ns_d2, "nspkg4013", "b.py"), "w", encoding="utf-8") as fp:
        fp.write("B = 2\n")
    ns_code = (
        "import nspkg4013, nspkg4013.a, nspkg4013.b, sys\n"
        "print(type(nspkg4013.__path__).__name__, nspkg4013.a.A, nspkg4013.b.B, "
        f"type(sys.path_importer_cache[{ns_d1!r}]).__name__, "
        f"type(sys.path_importer_cache[{ns_d2!r}]).__name__)\n"
    )
    print("namespace_first:", run_child(["-c", ns_code], env={"PYTHONPATH": os.pathsep.join([ns_d1, ns_d2])}, cwd=td))

    # --- 9. pkgutil.get_importer / iter_modules as very first statements -----
    dir_pkg = os.path.join(td, "dir_pkg")
    os.makedirs(dir_pkg)
    with open(os.path.join(dir_pkg, "pk_alpha_4013.py"), "w", encoding="utf-8") as fp:
        fp.write("X = 1\n")
    pkg_code = (
        "import pkgutil, sys\n"
        f"imp_dir = pkgutil.get_importer({dir_pkg!r})\n"
        f"imp_missing = pkgutil.get_importer({missing_b!r})\n"
        f"mods = sorted(m.name for m in pkgutil.iter_modules([{dir_pkg!r}]))\n"
        f"print(type(imp_dir).__name__, imp_dir is sys.path_importer_cache[{dir_pkg!r}], imp_missing, mods)\n"
    )
    print("pkgutil_first:", run_child(["-c", pkg_code], env={"PYTHONPATH": os.pathsep.join([dir_pkg, missing_b])}, cwd=td))

    # --- 10. .pth / addsitedir, cache rebinding, and os.chdir before observe -
    site_extra = os.path.join(td, "site_extra")
    pth_target = os.path.join(td, "pth_target")
    os.makedirs(site_extra)
    os.makedirs(pth_target)
    with open(os.path.join(pth_target, "pth_mod_4013.py"), "w", encoding="utf-8") as fp:
        fp.write("PTH = 'ok'\n")
    with open(os.path.join(site_extra, "extra_4013.pth"), "w", encoding="utf-8") as fp:
        fp.write(pth_target + "\n")
    pth_code = (
        f"import site, sys\nsite.addsitedir({site_extra!r})\n"
        "import pth_mod_4013\n"
        f"print(pth_mod_4013.PTH, type(sys.path_importer_cache[{pth_target!r}]).__name__)\n"
    )
    print("pth_addsitedir:", run_child(["-c", pth_code], env={}, cwd=td))

    rebind_code = (
        "import sys\n"
        "sys.path_importer_cache = {}\n"
        "was_empty = sys.path_importer_cache == {}\n"
        "import probed_mod_4013\n"
        f"print(was_empty, probed_mod_4013.SOURCE, {dir_a!r} in sys.path_importer_cache, "
        f"{dir_c!r} in sys.path_importer_cache, type(sys.path_importer_cache[{dir_a!r}]).__name__)\n"
    )
    print("rebind_cache:", run_child(["-c", rebind_code], env={"PYTHONPATH": os.pathsep.join([dir_a, dir_c])}, cwd=td))

    chdir_code = (
        "import os, sys\n"
        "sys.path.insert(0, '.')\n"
        "try:\n"
        "    import never_exists_4013\n"
        "except ImportError:\n"
        "    pass\n"
        f"os.chdir({dir_c!r})\n"
        "f = sys.path_importer_cache['.']\n"
        f"print(type(f).__name__, os.path.samefile(f.path, {dir_a!r}))\n"
    )
    print("chdir_before_observe:", run_child(["-S", "-c", chdir_code], env={}, cwd=dir_a))

print("done")
