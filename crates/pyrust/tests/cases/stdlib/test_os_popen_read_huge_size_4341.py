"""os.popen().read(n) with an impossible n raises MemoryError instead of aborting (#4341)."""

import os

with os.popen("exit 0") as p:
    try:
        p.read(1 << 62)
    except MemoryError:
        print("MemoryError")
    print(repr(p.read()))
