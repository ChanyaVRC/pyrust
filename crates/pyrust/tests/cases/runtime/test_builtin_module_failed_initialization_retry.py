import builtins
import sys


# Built-in providers are registered before their Python-source member
# injection so circular imports can observe the partial module.  If that
# injection raises, the partial object must be removed from sys.modules and
# the next import must execute a fresh generation.  (`logging` still
# injects Python source whose class bodies need `property`; `zipfile`
# became 100% native in issue #3650, `zoneinfo` in issue #3628,
# `ipaddress` in issue #3629, and `collections` in issue #3500.)
sys.modules.pop("logging", None)
saved_property = builtins.property
del builtins.property
try:
    import logging
except NameError:
    print("failed", "logging" in sys.modules)
finally:
    builtins.property = saved_property

import logging

print("retried", "logging" in sys.modules)
print(hasattr(logging, "Logger"), hasattr(logging, "Handler"))
