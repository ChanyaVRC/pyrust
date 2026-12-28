"""sys.exit(<int subclass>) uses the integer as the exit status, silently (#4338)."""

import subprocess
import sys

CASES = [
    "import enum\nclass E(enum.IntEnum):\n    OK = 0\n    FAIL = 1\n    B = 3\nsys.exit(E.B)",
    "import enum\nclass E(enum.IntEnum):\n    OK = 0\nsys.exit(E.OK)",
    "class I(int): pass\nsys.exit(I(7))",
    "class I(int): pass\nsys.exit(I(0))",
    "sys.exit(True)",
    "sys.exit(256 + 5)",
    "sys.exit(-1)",
    "sys.exit('msg')",
    "sys.exit(None)",
]

for body in CASES:
    p = subprocess.run(
        [sys.executable, "-c", "import sys\n" + body],
        capture_output=True,
        text=True,
    )
    print(repr(body), p.returncode, repr(p.stdout), repr(p.stderr))
