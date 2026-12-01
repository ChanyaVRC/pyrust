import builtins
import sys


# Built-in providers are registered before their Python-source member
# injection so circular imports can observe the partial module.  If that
# injection raises, the partial object must be removed from sys.modules and
# the next import must execute a fresh generation.  (`zipfile` still
# injects Python source whose class bodies need `property`; `zoneinfo`
# became 100% native in issue #3628, `ipaddress` in issue #3629, and
# `collections` in issue #3500.)
sys.modules.pop("zipfile", None)
saved_property = builtins.property
del builtins.property
try:
    import zipfile
except NameError:
    print("failed", "zipfile" in sys.modules)
finally:
    builtins.property = saved_property

import zipfile

print("retried", "zipfile" in sys.modules)
print(hasattr(zipfile, "ZipFile"), hasattr(zipfile, "BadZipFile"))
