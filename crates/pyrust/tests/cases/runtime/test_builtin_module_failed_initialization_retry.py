import builtins
import sys

# Import the dependencies first, so only `unittest.mock` itself re-executes.
import unittest.mock

# Built-in providers are registered before their Python-source member
# injection so circular imports can observe the partial module.  If that
# injection raises, the partial object must be removed from sys.modules and
# the next import must execute a fresh generation.  (`unittest.mock` still
# injects Python source whose class bodies need `property`; `inspect` became
# 100% native in issue #3696, `logging` in issue #3662, `zipfile` in issue
# #3650, `zoneinfo` in issue #3628, `ipaddress` in issue #3629, and
# `collections` in issue #3500.)
first = unittest.mock
sys.modules.pop("unittest.mock", None)
saved_property = builtins.property
del builtins.property
try:
    import unittest.mock
except NameError:
    print("failed", "unittest.mock" in sys.modules)
finally:
    builtins.property = saved_property

import unittest.mock

print("retried", "unittest.mock" in sys.modules)
print(sys.modules["unittest.mock"] is not first)
print(hasattr(unittest.mock, "Mock"), hasattr(unittest.mock, "patch"))
print(unittest.mock.Mock(return_value=3)())
