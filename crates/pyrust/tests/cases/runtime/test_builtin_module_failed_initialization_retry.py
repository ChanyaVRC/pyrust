import builtins
import sys


# Built-in providers are registered before their Python-source member
# injection so circular imports can observe the partial module.  If that
# injection raises, the partial object must be removed from sys.modules and
# the next import must execute a fresh generation.  (`zoneinfo` still
# injects Python source whose class bodies need `property`; `ipaddress`
# became 100% native in issue #3629 and `collections` in issue #3500.)
sys.modules.pop("zoneinfo", None)
saved_property = builtins.property
del builtins.property
try:
    import zoneinfo
except NameError:
    print("failed", "zoneinfo" in sys.modules)
finally:
    builtins.property = saved_property

import zoneinfo

print("retried", "zoneinfo" in sys.modules)
print(hasattr(zoneinfo, "ZoneInfo"), hasattr(zoneinfo, "ZoneInfoNotFoundError"))
