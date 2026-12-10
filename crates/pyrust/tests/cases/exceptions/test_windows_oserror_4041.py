# CPython 3.12.3 parity (#4041):
# Windows OSError Win32-to-POSIX errno mapping, OSError.winerror population,
# [WinError N] vs [Errno N] formatting, CRT open() vs Win32 API distinction,
# and OSError(..., winerror) constructor semantics.

import errno
import io
import os
import pathlib
import shutil
import sys
import tempfile

IS_WIN = sys.platform == "win32"


def clean(text, root):
    return text.replace(root, "<TMP>").replace(root.replace("\\", "\\\\"), "<TMP>")


def inspect_exc(label, fn, root):
    try:
        fn()
        print(label, "NO_ERROR")
    except OSError as e:
        we = getattr(e, "winerror", None)
        s = str(e)
        if s.startswith("[WinError "):
            prefix = s.split("]", 1)[0] + "]"
        elif s.startswith("[Errno "):
            prefix = s.split("]", 1)[0] + "]"
        else:
            prefix = "OTHER"
        has_arrow = " -> " in s
        fn1 = None if e.filename is None else clean(str(e.filename), root)
        fn2 = None if e.filename2 is None else clean(str(e.filename2), root)
        print(
            label,
            type(e).__name__,
            e.errno,
            we,
            prefix,
            has_arrow,
            fn1,
            fn2,
            len(e.args),
            e.args[0] if e.args else None,
        )


td = tempfile.mkdtemp(prefix="pyrust_4041_")
try:
    existing_file = os.path.join(td, "exists.txt")
    with open(existing_file, "w") as f:
        f.write("hello")

    existing_dir = os.path.join(td, "subdir")
    os.mkdir(existing_dir)

    nonempty_dir = os.path.join(td, "nonempty")
    os.mkdir(nonempty_dir)
    with open(os.path.join(nonempty_dir, "child.txt"), "w") as f:
        f.write("x")

    missing_file = os.path.join(td, "no_such_file")
    missing_nested = os.path.join(td, "no_such_dir", "child")

    # ── Win32 API / OS filesystem operations ─────────────────────────────────
    inspect_exc("os.stat(missing_file)", lambda: os.stat(missing_file), td)
    inspect_exc("os.stat(missing_nested)", lambda: os.stat(missing_nested), td)
    inspect_exc("os.lstat(missing_file)", lambda: os.lstat(missing_file), td)
    inspect_exc("os.mkdir(existing_dir)", lambda: os.mkdir(existing_dir), td)
    inspect_exc("os.mkdir(missing_nested)", lambda: os.mkdir(missing_nested), td)
    inspect_exc("os.makedirs(existing_dir)", lambda: os.makedirs(existing_dir), td)
    inspect_exc("os.listdir(missing_file)", lambda: os.listdir(missing_file), td)
    inspect_exc("os.listdir(existing_file)", lambda: os.listdir(existing_file), td)
    inspect_exc("os.scandir(missing_file)", lambda: os.scandir(missing_file), td)
    inspect_exc("os.scandir(existing_file)", lambda: os.scandir(existing_file), td)
    inspect_exc("os.remove(missing_file)", lambda: os.remove(missing_file), td)
    inspect_exc("os.unlink(missing_file)", lambda: os.unlink(missing_file), td)
    inspect_exc("os.remove(existing_dir)", lambda: os.remove(existing_dir), td)
    inspect_exc("os.rmdir(missing_file)", lambda: os.rmdir(missing_file), td)
    inspect_exc("os.rmdir(nonempty_dir)", lambda: os.rmdir(nonempty_dir), td)
    inspect_exc("os.rmdir(existing_file)", lambda: os.rmdir(existing_file), td)
    inspect_exc(
        "os.rename(missing)",
        lambda: os.rename(missing_file, os.path.join(td, "dst")),
        td,
    )
    inspect_exc(
        "os.replace(missing)",
        lambda: os.replace(missing_file, os.path.join(td, "dst")),
        td,
    )
    inspect_exc("os.chdir(missing_file)", lambda: os.chdir(missing_file), td)
    inspect_exc("os.chdir(existing_file)", lambda: os.chdir(existing_file), td)
    inspect_exc("os.chmod(missing_file)", lambda: os.chmod(missing_file, 0o644), td)
    inspect_exc("os.utime(missing_file)", lambda: os.utime(missing_file), td)
    inspect_exc("os.readlink(missing_file)", lambda: os.readlink(missing_file), td)
    inspect_exc("os.readlink(existing_file)", lambda: os.readlink(existing_file), td)
    inspect_exc(
        "os.link(missing)",
        lambda: os.link(missing_file, os.path.join(td, "link_dst")),
        td,
    )
    inspect_exc("os.fstat(99999)", lambda: os.fstat(99999), td)

    # ── CRT open() / io.FileIO / os.open / fd ops ────────────────────────────
    inspect_exc("open(missing_nested)", lambda: open(missing_nested), td)
    inspect_exc("open(missing_file)", lambda: open(missing_file), td)
    inspect_exc("open(existing_dir)", lambda: open(existing_dir), td)
    inspect_exc("open(existing_file, 'x')", lambda: open(existing_file, "x"), td)
    inspect_exc("io.FileIO(missing_file)", lambda: io.FileIO(missing_file), td)
    inspect_exc("io.FileIO(existing_dir)", lambda: io.FileIO(existing_dir), td)
    inspect_exc(
        "os.open(missing_file)",
        lambda: os.open(missing_file, os.O_RDONLY),
        td,
    )
    inspect_exc(
        "os.open(existing_excl)",
        lambda: os.open(existing_file, os.O_CREAT | os.O_EXCL),
        td,
    )
    inspect_exc("os.close(99999)", lambda: os.close(99999), td)
    inspect_exc("os.read(99999, 1)", lambda: os.read(99999, 1), td)
    inspect_exc("os.write(99999, b'x')", lambda: os.write(99999, b"x"), td)
    inspect_exc("os.lseek(99999, 0, 0)", lambda: os.lseek(99999, 0, 0), td)
    inspect_exc("os.dup(99999)", lambda: os.dup(99999), td)
    inspect_exc("os.truncate(missing_file)", lambda: os.truncate(missing_file, 0), td)

    # ── pathlib parity (Win32 vs CRT) ────────────────────────────────────────
    p_missing = pathlib.Path(missing_file)
    p_missing_nested = pathlib.Path(missing_nested)
    inspect_exc("Path.stat(missing)", lambda: p_missing.stat(), td)
    inspect_exc("Path.unlink(missing)", lambda: p_missing.unlink(), td)
    inspect_exc("Path.rmdir(missing)", lambda: p_missing.rmdir(), td)
    inspect_exc("Path.iterdir(missing)", lambda: list(p_missing.iterdir()), td)
    inspect_exc("Path.open(missing)", lambda: p_missing.open(), td)
    inspect_exc("Path.read_bytes(missing)", lambda: p_missing.read_bytes(), td)
    inspect_exc("Path.read_text(missing)", lambda: p_missing.read_text(), td)
    inspect_exc(
        "Path.write_bytes(missing_nested)",
        lambda: p_missing_nested.write_bytes(b"abc"),
        td,
    )

    # ── Explicit errno checks from #4041 ─────────────────────────────────────
    try:
        os.stat(missing_nested)
    except OSError as e:
        print("stat-enoent:", e.errno == errno.ENOENT)

    try:
        os.mkdir(existing_dir)
    except OSError as e:
        print("mkdir-eexist:", e.errno == errno.EEXIST)

    try:
        open(missing_nested)
    except OSError as e:
        print("open-enoent:", e.errno == errno.ENOENT, getattr(e, "winerror", None))

    # ── os.strerror parity ───────────────────────────────────────────────────
    for name in ("EPERM", "ENOENT", "EBADF", "EACCES", "EEXIST", "ENOTDIR", "EISDIR", "EINVAL"):
        code = getattr(errno, name)
        print("strerror", name, os.strerror(code))

    # ── Windows-only OSError(..., winerror) & ctypes.WinError parity ─────────
    if IS_WIN:
        import ctypes

        # Verify exact Win32 -> POSIX errno & subclass table across PC/errmap.h
        win_codes = [
            0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 15, 16, 17, 18, 19, 32, 33, 36,
            53, 65, 67, 80, 82, 83, 87, 89, 108, 109, 112, 114, 123, 128, 129,
            130, 132, 145, 158, 161, 164, 167, 183, 188, 202, 206, 215, 232,
            267, 1113, 1816, 4390,
            10004, 10009, 10013, 10014, 10022, 10024, 10035, 10036, 10037,
            10053, 10054, 10058, 10060, 10061,
        ]
        for code in win_codes:
            e = OSError(0, "msg", "fn", code)
            print("errmap", code, type(e).__name__, e.errno, e.winerror, str(e))

        # Constructor edge cases
        ctor_cases = [
            (2, "msg"),
            (2, "msg", "fn"),
            (2, "msg", "fn", 3),
            (2, "msg", None, 3),
            (2, "msg", "fn", 3, "fn2"),
            (2, "msg", None, 3, "fn2"),
            (None, "msg", "fn", 3),
            (2, "msg", "fn", None),
            (2, "msg", "fn", 0),
            (2, "msg", "fn", -1),
            (2, "msg", "fn", "notint"),
            (999, "msg", None, 10054),
        ]
        for args in ctor_cases:
            e = OSError(*args)
            print(
                "ctor",
                args,
                type(e).__name__,
                e.errno,
                e.winerror,
                e.args,
                e.filename,
                e.filename2,
                str(e),
                e.__reduce__(),
            )

        # OverflowError when winerror does not fit in C long (32-bit signed on Windows)
        for bad in (0x80070002, 1 << 40):
            try:
                OSError(0, "msg", None, bad)
            except OverflowError as ov:
                print("overflow", hex(bad), type(ov).__name__, str(ov))

        # Subclass constructor translates errno from winerror without remapping class
        for cls in (FileNotFoundError, PermissionError):
            e = cls(99, "msg", "fn", 3)
            print("subctor", cls.__name__, type(e).__name__, e.errno, e.winerror, e.args, str(e))

        # Attribute mutation and deletion effect on str(e)
        e = OSError(2, "msg")
        print("mut-0", str(e), e.winerror)
        e.winerror = None
        print("mut-1", str(e))
        del e.winerror
        print("mut-2", str(e))
        e.winerror = 5
        print("mut-3", str(e))
        del e.errno
        print("mut-4", str(e))
        del e.strerror
        print("mut-5", str(e))

        e2 = OSError(2, "msg", "fn", 3)
        del e2.strerror
        print("mut-fn-del-strerror", str(e2))

        # ctypes.WinError parity
        for code in (2, 3, 5, 183):
            we = ctypes.WinError(code)
            print("ctypes.WinError", code, type(we).__name__, we.errno, we.winerror, len(we.args))
finally:
    shutil.rmtree(td, ignore_errors=True)
