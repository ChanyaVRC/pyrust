"""Differential CPython 3.12.3 parity tests for stdlib `__all__` and 3.13+ extras (issue #3869 / U19).

Verifies:
1. Exact `__all__` type, order, and contents on `io`, `warnings`, `pathlib`,
   `__future__`, `_strptime`, `_threading_local`, `asyncio.base_futures`,
   `ntpath`, `posixpath`, `genericpath`, `os.path`, `concurrent.futures`, and
   `wsgiref.util`.
2. `__all__` type, head/tail order, non-duplication, and `hasattr` invariant on
   `os`, `socket`, and `asyncio`.
3. `from <mod> import *` succeeds cleanly and binds exact objects for all
   modules above.
4. Removal of CPython 3.13+-only attributes (`posixpath.isdevdrive`,
   `genericpath.isdevdrive`, `genericpath.isjunction`, POSIX `os.path.isdevdrive`,
   `sys.monitoring.clear_tool_id`, Windows `sys.abiflags`) and `__all__` leakage.
"""

import __future__
import _strptime
import _threading_local
import asyncio
import asyncio.base_futures
import concurrent.futures
import genericpath
import io
import ntpath
import os
import os.path
import pathlib
import posixpath
import socket
import sys
import warnings
import wsgiref.util

# ── 1. Exact `__all__` parity (type + order + contents) ──────────────────────
EXACT_ALL_MODULES = [
    ("io", io),
    ("warnings", warnings),
    ("pathlib", pathlib),
    ("__future__", __future__),
    ("_strptime", _strptime),
    ("_threading_local", _threading_local),
    ("asyncio.base_futures", asyncio.base_futures),
    ("ntpath", ntpath),
    ("posixpath", posixpath),
    ("genericpath", genericpath),
    ("os.path", os.path),
    ("concurrent.futures", concurrent.futures),
    ("wsgiref.util", wsgiref.util),
]

for mod_name, mod in EXACT_ALL_MODULES:
    all_val = getattr(mod, "__all__", None)
    print(f"exact:{mod_name}", type(all_val).__name__, all_val)
    assert all(isinstance(n, str) for n in all_val), mod_name
    assert len(all_val) == len(set(all_val)), mod_name
    assert all(hasattr(mod, n) for n in all_val), mod_name

assert io.BlockingIOError is BlockingIOError
assert os.path.__all__ == (ntpath.__all__ if os.name == "nt" else posixpath.__all__)

# ── 2. Platform-filtered `__all__` modules (`os`, `socket`, `asyncio`) ───────
for mod_name, mod, expected_type in [
    ("os", os, list),
    ("socket", socket, list),
    ("asyncio", asyncio, tuple),
]:
    all_val = getattr(mod, "__all__", None)
    assert type(all_val) is expected_type, (mod_name, type(all_val))
    assert len(all_val) > 0, mod_name
    assert all(isinstance(n, str) for n in all_val), mod_name
    assert len(all_val) == len(set(all_val)), mod_name
    missing = [n for n in all_val if not hasattr(mod, n)]
    assert missing == [], (mod_name, missing)
    print(f"meta:{mod_name}", type(all_val).__name__, len(all_val) > 0, missing == [])

# `os.__all__` head, required core names, and excluded public names.
print("os_head:", os.__all__[:18])
for req in [
    "DirEntry", "EX_OK", "F_OK", "R_OK", "W_OK", "X_OK",
    "O_RDONLY", "O_WRONLY", "O_RDWR", "O_CREAT", "O_EXCL", "O_TRUNC", "O_APPEND",
    "environ", "error", "fspath", "getcwd", "listdir", "mkdir", "open", "stat",
    "stat_result", "terminal_size", "times_result",
    "makedirs", "removedirs", "renames", "walk", "getenv", "supports_bytes_environ", "popen",
]:
    assert req in os.__all__, req
for excluded in [
    "PathLike", "supports_dir_fd", "supports_effective_ids",
    "supports_fd", "supports_follow_symlinks", "add_dll_directory",
]:
    assert excluded not in os.__all__, excluded
if os.name == "posix":
    for req in ["_exit", "environb", "getenvb", "uname", "fork", "statvfs_result", "uname_result"]:
        assert req in os.__all__, req
else:
    for req in ["O_BINARY", "O_TEXT", "startfile", "listdrives", "listmounts", "listvolumes"]:
        assert req in os.__all__, req

# `socket.__all__` head & platform-gated names.
print("socket_head:", socket.__all__[:7])
for req in ["socket", "SocketType", "socketpair", "AF_INET", "SOCK_STREAM", "getaddrinfo", "has_ipv6"]:
    assert req in socket.__all__, req
if os.name == "nt":
    assert "errorTab" in socket.__all__
    assert "fromshare" in socket.__all__
else:
    assert "errorTab" not in socket.__all__
    assert "fromshare" not in socket.__all__

# `asyncio.__all__` cross-platform core order & platform tail order.
core_without_unix_streams = tuple(
    n for n in asyncio.__all__ if n not in ("open_unix_connection", "start_unix_server")
)
print("asyncio_core_86:", core_without_unix_streams[:86])
tail = asyncio.__all__[asyncio.__all__.index("SubprocessTransport") + 1:]
assert "SelectorEventLoop" in tail
assert "DefaultEventLoopPolicy" in tail
assert tail.index("SelectorEventLoop") < tail.index("DefaultEventLoopPolicy")

# ── 3. `from <mod> import *` succeeds cleanly on every module ────────────────
STAR_IMPORT_MODULES = [
    ("os", os),
    ("os.path", os.path),
    ("io", io),
    ("warnings", warnings),
    ("pathlib", pathlib),
    # Note: `from __future__ import *` is a SyntaxError in Python by design.
    ("_strptime", _strptime),
    ("_threading_local", _threading_local),
    ("asyncio.base_futures", asyncio.base_futures),
    ("socket", socket),
    ("asyncio", asyncio),
    ("ntpath", ntpath),
    ("posixpath", posixpath),
    ("genericpath", genericpath),
    ("concurrent.futures", concurrent.futures),
    ("wsgiref.util", wsgiref.util),
]

for mod_name, mod in STAR_IMPORT_MODULES:
    ns = {}
    exec(f"from {mod_name} import *", ns)
    for sym in mod.__all__:
        assert sym in ns, (mod_name, sym)
        assert ns[sym] is getattr(mod, sym), (mod_name, sym)
    print(f"star:{mod_name}", len(mod.__all__) == sum(1 for k in ns if k != "__builtins__"))

# ── 4. CPython 3.13+ extras & `__all__` leakage checks ───────────────────────
print("posixpath.isdevdrive:", hasattr(posixpath, "isdevdrive"))
print("genericpath.isdevdrive:", hasattr(genericpath, "isdevdrive"))
print("genericpath.isjunction:", hasattr(genericpath, "isjunction"))
print("ntpath.isdevdrive:", hasattr(ntpath, "isdevdrive"), "isdevdrive" in ntpath.__all__)
print("os.path.isdevdrive:", hasattr(os.path, "isdevdrive"))
print("sys.monitoring.clear_tool_id:", hasattr(sys.monitoring, "clear_tool_id"))
print("sys.abiflags:", hasattr(sys, "abiflags"))
print(
    "concurrent.futures.InvalidStateError:",
    hasattr(concurrent.futures, "InvalidStateError"),
    "InvalidStateError" in concurrent.futures.__all__,
)
print(
    "wsgiref.util.is_hop_by_hop:",
    hasattr(wsgiref.util, "is_hop_by_hop"),
    "is_hop_by_hop" in wsgiref.util.__all__,
)
