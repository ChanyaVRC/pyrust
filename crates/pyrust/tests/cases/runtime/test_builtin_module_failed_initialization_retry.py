import sys

# Import the dependencies first, so only `unittest.mock` itself re-executes.
import unittest.mock

# Built-in providers are registered in `sys.modules` before their
# initialisation hook runs, so circular imports can observe the partial
# module.  If that initialisation raises, the partial object must be removed
# from sys.modules and the next import must execute a fresh generation.
# `unittest.mock` (100% native since issue #3705) imports `threading` while it
# initialises, exactly like CPython's `mock.py` (`from threading import
# RLock`), so blocking that import makes the first re-import fail.
first = unittest.mock
sys.modules.pop("unittest.mock", None)
saved_threading = sys.modules["threading"]
sys.modules["threading"] = None
try:
    import unittest.mock
except ImportError as exc:
    print("failed", type(exc).__name__, "unittest.mock" in sys.modules)
finally:
    sys.modules["threading"] = saved_threading

import unittest.mock

print("retried", "unittest.mock" in sys.modules)
print(sys.modules["unittest.mock"] is not first)
print(unittest.mock is sys.modules["unittest.mock"])
print(hasattr(unittest.mock, "Mock"), hasattr(unittest.mock, "patch"))
print(unittest.mock.Mock(return_value=3)())
