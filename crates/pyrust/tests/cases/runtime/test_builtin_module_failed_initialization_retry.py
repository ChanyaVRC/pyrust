import builtins
import sys


# Built-in providers are registered before their Python-source member
# injection so circular imports can observe the partial module.  If that
# injection raises, the partial object must be removed from sys.modules and
# the next import must execute a fresh generation.  (`inspect` still
# injects Python source whose class bodies need `property`; `logging`
# became 100% native in issue #3662, `zipfile` in issue #3650, `zoneinfo`
# in issue #3628, `ipaddress` in issue #3629, and `collections` in issue #3500.)
sys.modules.pop("inspect", None)
saved_property = builtins.property
del builtins.property
try:
    import inspect
except NameError:
    print("failed", "inspect" in sys.modules)
finally:
    builtins.property = saved_property

import inspect

print("retried", "inspect" in sys.modules)
print(hasattr(inspect, "Signature"), hasattr(inspect, "Parameter"))
