"""CPython 3.12.3 differential parity tests for the Windows `_wmi` module (#4053).

- Off Windows (`sys.platform != "win32"`): `import _wmi` raises
  `ModuleNotFoundError`, as on CPython for Linux and macOS.
- On Windows: module surface, `exec_query` result format (property order,
  NUL separators, rows, empty results, booleans, NULLs, arrays, skipped system
  properties), argument errors, the `SELECT`-only and embedded-NUL checks,
  `OSError` mapping of WMI `HRESULT`s, oversized results, the
  `_wmi.exec_query` audit event and `platform.win32_ver()`.

Every query reads machine-wide facts that are identical for the CPython and
PyRust runs on the same host (OS caption, build number, process 0 and 4).
"""

import sys

if sys.platform != "win32":
    try:
        import _wmi  # noqa: F401
    except ModuleNotFoundError as exc:
        print("_wmi: ModuleNotFoundError", exc.name)
    else:
        raise AssertionError("expected ModuleNotFoundError for _wmi")
else:
    import inspect
    import platform

    import _wmi

    def query(text, attempts=3):
        """`exec_query`, retried when a slow WMI service times out (258)."""
        for attempt in range(attempts):
            try:
                return _wmi.exec_query(text)
            except OSError as exc:
                if getattr(exc, "winerror", None) != 258 or attempt == attempts - 1:
                    raise
        raise AssertionError("unreachable")

    def show_error(label, func, *args, **kwargs):
        try:
            result = func(*args, **kwargs)
        except Exception as exc:  # noqa: BLE001 - the type is what is compared
            print(label, "->", type(exc).__name__, exc.args)
        else:
            print(label, "-> ok", type(result).__name__)

    # =====================================================================
    # 1. Module surface
    # =====================================================================
    print("== 1. module surface")
    print("public:", sorted(n for n in dir(_wmi) if not n.startswith("__")))
    print("__name__:", _wmi.__name__)
    print("__doc__:", repr(_wmi.__doc__))
    print("exec_query type:", type(_wmi.exec_query).__name__)
    print("exec_query __name__:", _wmi.exec_query.__name__)
    print("exec_query __doc__:", repr(_wmi.exec_query.__doc__))
    print("exec_query __text_signature__:", repr(_wmi.exec_query.__text_signature__))
    print("signature:", inspect.signature(_wmi.exec_query))
    print("callable:", callable(_wmi.exec_query))

    # =====================================================================
    # 2. Result format
    # =====================================================================
    print("== 2. result format")
    os_info = query("SELECT Caption, BuildNumber, Version FROM Win32_OperatingSystem")
    print("os_info:", repr(os_info))
    items = os_info.split("\0")
    print("keys:", [item.partition("=")[0] for item in items])
    print("type:", type(os_info).__name__)
    print("no trailing NUL:", not os_info.endswith("\0"))
    print("every item has '=':", all("=" in item for item in items))

    caption = query("SELECT Caption FROM Win32_OperatingSystem")
    print("caption prefix:", caption.startswith("Caption="))
    print("caption matches:", caption == next(i for i in items if i.startswith("Caption=")))

    # Two rows are separated by an empty item (a doubled NUL).
    rows = query("SELECT Name, ProcessId FROM Win32_Process WHERE ProcessId = 0 OR ProcessId = 4")
    print("rows:", repr(rows))
    print("row count:", len(rows.split("\0\0")))

    # Lower/mixed-case SELECT, extra blanks after it, selected order ignored.
    print("lower:", repr(query("select caption from win32_operatingsystem")))
    print("mixed:", repr(query("SeLeCt    Version, Caption FROM Win32_OperatingSystem")))

    # No matching object: an empty string.
    print("empty:", repr(query("SELECT Version FROM Win32_OperatingSystem WHERE Version = 'no-such'")))

    # VariantToString formatting: booleans (-1 / 0), integers, NULL, arrays.
    typed = query(
        "SELECT Primary, Debug, Distributed, OSLanguage, ProductType, "
        "MUILanguages, CSDVersion FROM Win32_OperatingSystem"
    )
    print("typed:", repr(typed))

    # System properties (`__CLASS`, `__PATH`, ...) are never reported.
    system = query("SELECT __CLASS, __PATH, Caption FROM Win32_OperatingSystem")
    print("system keys:", [item.partition("=")[0] for item in system.split("\0")])

    # A str subclass is accepted.
    class Query(str):
        pass

    print("str subclass:", query(Query("SELECT Caption FROM Win32_OperatingSystem")) == caption)

    # =====================================================================
    # 3. Argument errors
    # =====================================================================
    print("== 3. argument errors")
    for bad in (123, b"SELECT Caption FROM Win32_OperatingSystem", None, ["SELECT"], 1.5):
        show_error(f"exec_query({type(bad).__name__})", _wmi.exec_query, bad)
    show_error("exec_query()", _wmi.exec_query)
    show_error("exec_query(a, b)", _wmi.exec_query, "a", "b")
    show_error(
        "exec_query(query=...)",
        _wmi.exec_query,
        query="SELECT Caption FROM Win32_OperatingSystem",
    )
    show_error("exec_query(bogus=...)", _wmi.exec_query, bogus="x")
    show_error("exec_query(a, b, c)", _wmi.exec_query, "a", "b", "c")
    show_error("exec_query(q, bogus=...)", _wmi.exec_query, "SELECT x", bogus=1)
    show_error("exec_query(q, query=...)", _wmi.exec_query, "SELECT x", query="SELECT x")
    show_error("exec_query(query=..., bogus=...)", _wmi.exec_query, query="SELECT x", bogus=1)
    show_error("exec_query(query=1)", _wmi.exec_query, query=1)

    # =====================================================================
    # 4. SELECT-only and embedded NUL checks
    # =====================================================================
    print("== 4. ValueError")
    for text in (
        "",
        "garbage",
        "SELECT",
        "SELECT ",
        "select\tCaption FROM Win32_OperatingSystem",
        "  SELECT Caption FROM Win32_OperatingSystem",
        "DELETE FROM Win32_OperatingSystem",
        "SELECT Caption FROM Win32_OperatingSystem\0trailing",
        "\0SELECT",
    ):
        show_error(f"exec_query({text!r})", _wmi.exec_query, text)

    # =====================================================================
    # 5. OSError from WMI HRESULTs
    # =====================================================================
    print("== 5. OSError")
    for text in (
        "SELECT * FROM NonExistent_Class_XYZ",
        "SELECT Caption FROM Win32_OperatingSystem WHERE",
        "SELECT Bogus FROM Win32_OperatingSystem",
        "SELECT FROM",
    ):
        try:
            query(text)
        except OSError as exc:
            print(
                repr(text),
                type(exc).__name__,
                exc.args,
                exc.errno,
                exc.winerror,
                repr(exc.strerror),
                exc.filename,
                hex(exc.winerror & 0xFFFFFFFF),
            )
        else:
            raise AssertionError(f"expected OSError for {text!r}")

    # A result larger than the 8192-character buffer fails with OSError.
    try:
        query("SELECT * FROM Win32_Process")
    except OSError as exc:
        print("oversized:", isinstance(exc, OSError))
    else:
        raise AssertionError("expected OSError for an oversized result")

    # =====================================================================
    # 6. Audit event
    # =====================================================================
    print("== 6. audit")
    events = []

    def hook(event, args):
        if event.startswith("_wmi."):
            events.append((event, type(args[0]).__name__, args))
            if args[0] == "SELECT blocked FROM Win32_OperatingSystem":
                raise RuntimeError("blocked by audit hook")

    sys.addaudithook(hook)
    query("SELECT Caption FROM Win32_OperatingSystem")
    show_error("audited ValueError", _wmi.exec_query, "garbage")
    show_error("audited NUL", _wmi.exec_query, "SELECT a\0b")
    show_error("TypeError before audit", _wmi.exec_query, 42)
    show_error("hook raises", _wmi.exec_query, "SELECT blocked FROM Win32_OperatingSystem")
    query(Query("SELECT Caption FROM Win32_OperatingSystem"))
    for event in events:
        print(event)

    # =====================================================================
    # 7. platform
    # =====================================================================
    print("== 7. platform")
    print("win32_ver:", platform.win32_ver())
    release, version, csd, ptype = platform.win32_ver()
    print("version matches WMI:", "Version=" + version in os_info.split("\0"))
