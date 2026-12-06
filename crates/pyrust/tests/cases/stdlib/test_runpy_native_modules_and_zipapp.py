# CPython 3.12.3 parity tests for `runpy.run_module` on native stdlib modules,
# `runpy.run_path` on `.py` / directories / `.zip` / `.pyz` archives, and
# executing directories / `.zip` / `.pyz` archives via the CLI (issue #3888).

import io
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
import warnings
import zipapp
import zipfile


class NoCloseStringIO(io.StringIO):
    def close(self):
        pass

    def __exit__(self, *args):
        return False


TMP = os.path.realpath(tempfile.mkdtemp(prefix="runpy_3888_"))


def norm(text):
    out = str(text).replace("\\\\", "/").replace("\\", "/")
    out = out.replace(sys.executable.replace("\\", "/"), "<exe>")
    out = out.replace(os.path.basename(sys.executable), "<exe_name>")
    out = out.replace(TMP.replace("\\", "/"), "<tmp>")
    return out


try:
    # ── 1. runpy.run_module on json.tool (non-main, __main__ stdin/stdout, -h) ──
    with warnings.catch_warnings(record=True) as w1:
        warnings.simplefilter("always")
        g1 = runpy.run_module("json.tool", init_globals={"TAG": 42})
    print(
        "json.tool non-main:",
        g1["__name__"],
        repr(g1["__package__"]),
        g1["__spec__"].name,
        g1["__spec__"].parent,
        g1["TAG"],
        callable(g1["main"]),
        "json.tool" in sys.modules,
        len(w1),
    )

    # Second call should not emit a spurious RuntimeWarning.
    with warnings.catch_warnings(record=True) as w2:
        warnings.simplefilter("always")
        g2 = runpy.run_module("json.tool")
    print("json.tool second call warnings:", len(w2), "json.tool" in sys.modules)

    old_in, old_out, old_argv = sys.stdin, sys.stdout, sys.argv[:]
    buf = NoCloseStringIO()
    sys.stdin = NoCloseStringIO('{"b": 1, "a": 2}')
    sys.stdout = buf
    sys.argv = ["probe", "--sort-keys"]
    try:
        g_main = runpy.run_module("json.tool", run_name="__main__")
    finally:
        sys.stdin, sys.stdout, sys.argv[:] = old_in, old_out, old_argv
    print(
        "json.tool __main__:",
        repr(buf.getvalue()),
        g_main["__name__"],
        repr(g_main["__package__"]),
        sys.argv == old_argv,
    )

    old_out, old_argv = sys.stdout, sys.argv[:]
    buf = NoCloseStringIO()
    sys.stdout = buf
    sys.argv = ["probe", "-h"]
    try:
        try:
            runpy.run_module("json.tool", run_name="__main__", alter_sys=True)
        except SystemExit as e:
            print(
                "json.tool -h:",
                e.code,
                buf.getvalue().splitlines()[0],
                sys.argv == old_argv,
            )
    finally:
        sys.stdout, sys.argv[:] = old_out, old_argv

    # ── 2. runpy.run_module on calendar ─────────────────────────────────────────
    old_out, old_argv = sys.stdout, sys.argv[:]
    buf = NoCloseStringIO()
    sys.stdout = buf
    sys.argv = ["probe", "2024", "2"]
    try:
        g_cal = runpy.run_module("calendar", run_name="__main__", alter_sys=True)
    finally:
        sys.stdout, sys.argv[:] = old_out, old_argv
    print(
        "calendar 2024 2:",
        repr(buf.getvalue()),
        g_cal["__name__"],
        repr(g_cal["__package__"]),
        g_cal["__spec__"].name,
        sys.argv == old_argv,
    )

    # ── 3. runpy.run_module on package __main__ & other native CLI modules ──────
    g_zf = runpy.run_module("zipfile")
    print(
        "zipfile non-main:",
        g_zf["__name__"],
        repr(g_zf["__package__"]),
        g_zf["__spec__"].name,
    )

    for mod, argv in [
        ("zipfile", ["probe", "-h"]),
        ("gzip", ["probe", "-h"]),
        ("tarfile", ["probe", "-h"]),
        ("ast", ["probe", "-h"]),
        ("compileall", ["probe", "-h"]),
        ("py_compile", ["probe", "-h"]),
        ("doctest", ["probe", "-h"]),
        ("zipapp", ["probe", "-h"]),
        ("dis", ["probe", "-h"]),
        ("timeit", ["probe", "-h"]),
        ("cProfile", ["probe", "-h"]),
        ("profile", ["probe", "-h"]),
        ("trace", ["probe", "-h"]),
        ("code", ["probe", "-h"]),
        ("http.server", ["probe", "-h"]),
        ("ensurepip", ["probe", "-h"]),
        ("ensurepip._uninstall", ["probe", "-h"]),
        ("unittest", ["probe", "-h"]),
        ("venv", ["probe", "-h"]),
        ("base64", ["probe", "-x"]),
        ("quopri", ["probe", "-h"]),
        ("tabnanny", ["probe", "-h"]),
        ("pdb", ["probe", "-h"]),
    ]:
        old_out, old_err, old_argv = sys.stdout, sys.stderr, sys.argv[:]
        out_buf, err_buf = NoCloseStringIO(), NoCloseStringIO()
        sys.stdout, sys.stderr = out_buf, err_buf
        sys.argv = list(argv)
        try:
            try:
                runpy.run_module(mod, run_name="__main__", alter_sys=True)
                print("cli mod ok:", mod)
            except SystemExit as e:
                first = (out_buf.getvalue() or err_buf.getvalue()).splitlines()[:1]
                first = [norm(line) for line in first]
                print("cli mod exit:", mod, e.code, first, sys.argv == old_argv)
        finally:
            sys.stdout, sys.stderr, sys.argv[:] = old_out, old_err, old_argv

    # Non-main execution of pure-Python stdlib modules
    for mod in ["base64", "gzip", "ensurepip", "dis", "timeit", "colorsys"]:
        gm = runpy.run_module(mod)
        print("non-main mod:", mod, gm["__name__"], repr(gm["__package__"]), gm["__spec__"].name)

    # ── 4. runpy.run_module error cases ─────────────────────────────────────────
    for bad in ["json", "http", "email", "sys", "math", "nonexistent_mod_3888"]:
        try:
            runpy.run_module(bad)
            print("UNEXPECTED OK:", bad)
        except ImportError as e:
            print("run_module error:", bad, str(e))

    # ── 5. runpy.run_path on .py, dir, .zip, and .pyz (with shebang) ────────────
    plain_py = os.path.join(TMP, "plain.py")
    with open(plain_py, "w", encoding="utf-8") as f:
        f.write("VAL = globals().get('SEED', 0) + 10\nWHO = __name__\n")

    app_dir = os.path.join(TMP, "appdir")
    os.makedirs(app_dir)
    with open(os.path.join(app_dir, "helper_3888.py"), "w", encoding="utf-8") as f:
        f.write("MSG = 'from-helper'\n")
    with open(os.path.join(app_dir, "__main__.py"), "w", encoding="utf-8") as f:
        f.write(
            "import sys\n"
            "from helper_3888 import MSG\n"
            "SEEN = (__name__, repr(__package__), MSG, type(__loader__).__name__, __spec__.name)\n"
        )

    app_zip = os.path.join(TMP, "app.zip")
    with zipfile.ZipFile(app_zip, "w") as zf:
        zf.writestr("zhelper_3888.py", "ZMSG = 'from-zip'\n")
        zf.writestr(
            "__main__.py",
            "from zhelper_3888 import ZMSG\n"
            "SEEN = (__name__, repr(__package__), ZMSG, type(__loader__).__name__, __spec__.name)\n",
        )

    app_pyz = os.path.join(TMP, "app.pyz")
    zipapp.create_archive(app_dir, app_pyz, interpreter="/usr/bin/env python3", compressed=True)

    saved_path = list(sys.path)
    saved_argv0 = sys.argv[0]

    gp = runpy.run_path(plain_py, init_globals={"SEED": 5})
    print("run_path .py:", gp["VAL"], gp["WHO"], sys.path == saved_path, sys.argv[0] == saved_argv0)

    gd = runpy.run_path(app_dir, run_name="dir_run")
    print("run_path dir:", gd["SEEN"], sys.path == saved_path, sys.argv[0] == saved_argv0, "dir_run" in sys.modules)
    sys.modules.pop("helper_3888", None)

    gz = runpy.run_path(app_zip, run_name="zip_run")
    print("run_path zip:", gz["SEEN"], sys.path == saved_path, sys.argv[0] == saved_argv0, "zip_run" in sys.modules)
    sys.modules.pop("zhelper_3888", None)

    gpz = runpy.run_path(app_pyz, run_name="pyz_run")
    print("run_path pyz:", gpz["SEEN"], sys.path == saved_path, sys.argv[0] == saved_argv0, "pyz_run" in sys.modules)
    sys.modules.pop("helper_3888", None)

    # ── 6. CLI subprocess execution of dir, .zip, .pyz, and missing __main__.py ─
    cli_dir = os.path.join(TMP, "clidir")
    os.makedirs(cli_dir)
    with open(os.path.join(cli_dir, "cli_helper.py"), "w", encoding="utf-8") as f:
        f.write("TAG = 'cli-ok'\n")
    with open(os.path.join(cli_dir, "__main__.py"), "w", encoding="utf-8") as f:
        f.write(
            "import sys\n"
            "from cli_helper import TAG\n"
            "print(TAG, __name__, repr(__package__), type(__loader__).__name__, __spec__.name, sys.argv[1:])\n"
        )
    cli_pyz = os.path.join(TMP, "cli.pyz")
    zipapp.create_archive(cli_dir, cli_pyz, interpreter="/usr/bin/env python3", compressed=True)

    for label, target in [("cli dir", cli_dir), ("cli pyz", cli_pyz)]:
        proc = subprocess.run([sys.executable, target, "a", "b"], capture_output=True, text=True)
        print(label, proc.returncode, proc.stdout.strip(), proc.stderr.strip())

    empty_dir = os.path.join(TMP, "emptydir")
    os.makedirs(empty_dir)
    proc_empty = subprocess.run([sys.executable, empty_dir], capture_output=True, text=True)
    print("cli empty dir:", proc_empty.returncode, norm(proc_empty.stderr.strip()))
finally:
    for modname in ["helper_3888", "zhelper_3888"]:
        sys.modules.pop(modname, None)
    shutil.rmtree(TMP, ignore_errors=True)
