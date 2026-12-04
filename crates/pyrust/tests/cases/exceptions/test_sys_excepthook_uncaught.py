# Uncaught top-level exceptions are reported through sys.excepthook
# (CPython PyErr_PrintEx): the hook receives (type, value, traceback), the
# default traceback is not printed, and sys.last_* are published first.
import os
import subprocess
import sys
import tempfile

SCRIPT = '''\
import atexit
import sys


def hook(exc_type, exc_value, exc_tb):
    print("HOOK", exc_type.__name__, exc_value)
    print("instance:", isinstance(exc_value, exc_type))
    print("tb is __traceback__:", exc_tb is exc_value.__traceback__)
    print("last_*:", sys.last_type is exc_type, sys.last_value is exc_value,
          sys.last_exc is exc_value, sys.last_traceback is exc_tb)
    node = exc_tb
    names = []
    while node is not None:
        names.append((node.tb_frame.f_code.co_name, node.tb_lineno))
        node = node.tb_next
    print("frames:", names)


atexit.register(lambda: print("atexit ran"))
sys.excepthook = hook


def inner():
    raise KeyError("boom")


def outer():
    inner()


try:
    outer()
except KeyError as err:
    raise ValueError("second") from err
'''

with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "hooked.py")
    with open(path, "w") as handle:
        handle.write(SCRIPT)
    proc = subprocess.run([sys.executable, path], capture_output=True, text=True)
print(proc.returncode)
print(proc.stdout.replace("\r\n", "\n"), end="")
print(repr(proc.stderr))
