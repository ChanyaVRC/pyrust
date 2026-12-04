# A failing sys.excepthook reports "Error in sys.excepthook:", its own
# traceback, then "Original exception was:" and the original traceback.
import os
import subprocess
import sys
import tempfile

SCRIPT = '''\
import sys


def bad_hook(exc_type, exc_value, exc_tb):
    raise RuntimeError("hook failed")


sys.excepthook = bad_hook
raise KeyError("orig")
'''

with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "failing.py")
    with open(path, "w") as handle:
        handle.write(SCRIPT)
    proc = subprocess.run([sys.executable, path], capture_output=True, text=True)
print(proc.returncode, repr(proc.stdout))
for line in proc.stderr.replace("\r\n", "\n").split("\n"):
    if not line.startswith("  File"):
        print(line)
