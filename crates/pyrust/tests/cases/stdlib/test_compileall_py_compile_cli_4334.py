"""compileall listing/error output and py_compile missing-path errors (#4334 S4/S5)."""

import compileall
import contextlib
import io
import os
import py_compile
import shutil
import sys
import tempfile


def capture(func, *args, **kwargs):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        try:
            result = func(*args, **kwargs)
        except SystemExit as e:
            result = ("exit", e.code)
        except Exception as e:
            result = (type(e).__name__, str(e))
    return result, out.getvalue(), err.getvalue()


def clean_pycache(root):
    for dirpath, dirnames, _ in os.walk(root):
        if "__pycache__" in dirnames:
            shutil.rmtree(os.path.join(dirpath, "__pycache__"))


with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    os.mkdir("sub")
    os.mkdir("empty")
    with open("a.py", "w") as f:
        f.write("x = 1\n")
    with open("bad.py", "w") as f:
        f.write("def f(:\n")
    with open(os.path.join("sub", "b.py"), "w") as f:
        f.write("y = 2\n")

    for quiet in (0, 1, 2):
        clean_pycache(".")
        print("compile_dir", quiet, capture(compileall.compile_dir, ".", quiet=quiet))
    clean_pycache(".")
    print("compile_dir_sub", capture(compileall.compile_dir, "sub"))
    print("compile_dir_missing", capture(compileall.compile_dir, "nonexist"))
    print("compile_dir_missing_q1", capture(compileall.compile_dir, "nonexist", quiet=1))
    print("compile_dir_missing_q2", capture(compileall.compile_dir, "nonexist", quiet=2))

    # py_compile: the missing-file error is CRT-style ([Errno 2]), not [WinError N]
    for path in ("nodir/x.py", "nofile.py"):
        print("py_compile", path, capture(py_compile.compile, path, doraise=True))

    saved = sys.argv, sys.stdin
    try:
        sys.argv = ["py_compile", "-"]
        sys.stdin = io.StringIO("nodir/x.py\n")
        print("py_compile_main_stdin", capture(py_compile.main))
    finally:
        sys.argv, sys.stdin = saved
    os.chdir(os.path.dirname(tmp))
