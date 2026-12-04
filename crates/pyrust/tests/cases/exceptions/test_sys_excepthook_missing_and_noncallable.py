# Deleting sys.excepthook prints "sys.excepthook is missing" before the
# default traceback; a non-callable hook reports a TypeError.
import subprocess
import sys

CODE = {
    "deleted": "import sys\ndel sys.excepthook\nraise KeyError('orig')\n",
    "none": "import sys\nsys.excepthook = None\nraise KeyError('orig')\n",
    "int": "import sys\nsys.excepthook = 123\nraise KeyError('orig')\n",
    "exit": "import sys\n"
            "def h(t, v, tb):\n    sys.exit(42)\n"
            "sys.excepthook = h\nraise KeyError('orig')\n",
    "systemexit": "import sys\n"
                  "sys.excepthook = lambda *a: print('SHOULD NOT RUN')\n"
                  "raise SystemExit(5)\n",
}
for name, code in CODE.items():
    proc = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True)
    err = [line for line in proc.stderr.replace("\r\n", "\n").split("\n")
           if not line.startswith(("  File", "    ", "Traceback"))]
    print(name, proc.returncode, repr(proc.stdout), err)
