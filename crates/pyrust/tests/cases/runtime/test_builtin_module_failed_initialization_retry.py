import builtins
import sys


# Built-in providers are registered before their Python-source member
# injection so circular imports can observe the partial module.  If that
# injection raises, the partial object must be removed from sys.modules and
# the next import must execute a fresh generation.  (`ipaddress` still
# injects Python source whose class bodies need `property`; `collections`
# became 100% native in issue #3500.)
sys.modules.pop("ipaddress", None)
saved_property = builtins.property
del builtins.property
try:
    import ipaddress
except NameError:
    print("failed", "ipaddress" in sys.modules)
finally:
    builtins.property = saved_property

import ipaddress

print("retried", "ipaddress" in sys.modules)
print(hasattr(ipaddress, "IPv4Address"), hasattr(ipaddress, "ip_network"))
