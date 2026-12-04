# pathlib.Path.glob()/rglob() and Path.mkdir() (CPython 3.12.3 parity, M23).
#
# Covers the 3.12 selector chain: `**` matches directories only (including
# zero levels), a trailing separator restricts the match to directories,
# `rglob()` prepends `**`, `..` segments are kept in the yielded path, a
# non-directory receiver selects nothing, `case_sensitive=` and the lazily
# raised pattern errors. For `mkdir()`: an existing target raises
# FileExistsError unless `exist_ok` is true and the target is a directory,
# a missing parent raises FileNotFoundError unless `parents` is true.
#
# Deterministic and offline: everything happens inside a fresh temporary
# directory and only paths relative to it (with `/` separators), exception
# types, filenames relative to it, and CPython-exact messages are printed, so
# CPython and PyRust agree on POSIX and Windows. Case-sensitivity cases pass
# `case_sensitive=` explicitly because the default depends on the host.

import os
import shutil
import sys
import tempfile
from pathlib import Path

WINDOWS = sys.platform == "win32"
ROOT = Path(tempfile.mkdtemp())
ROOT_TEXT = ROOT.as_posix()


def rel(path):
    text = Path(path).as_posix()
    if text == ROOT_TEXT:
        return "<root>"
    if text.startswith(ROOT_TEXT + "/"):
        return text[len(ROOT_TEXT) + 1 :]
    return text


def show(label, make):
    """Print the sorted relative results, or the exception type and text."""
    try:
        results = sorted(rel(p) for p in make())
    except Exception as exc:
        print(label, "->", type(exc).__name__, exc)
    else:
        print(label, "->", results)


def mk(label, fn):
    """Print None, or the exception type and its filename relative to ROOT."""
    try:
        result = fn()
    except Exception as exc:
        print(label, "->", type(exc).__name__, rel(exc.filename) if getattr(exc, "filename", None) else None)
    else:
        print(label, "->", result)


try:
    (ROOT / "a" / "b").mkdir(parents=True)
    (ROOT / "a" / "b" / "c.txt").write_text("x")
    (ROOT / "a" / "f.py").write_text("x")
    (ROOT / "top.txt").write_text("x")
    (ROOT / "A2").mkdir()
    (ROOT / ".hid").mkdir()
    (ROOT / ".hid" / "h.txt").write_text("x")
    d = ROOT

    print("== ** is directories only, trailing / restricts to directories")
    for pattern in [
        "a/**",
        "**",
        "a/**/*",
        "a/**/",
        "a/*/",
        "*",
        "*/",
        "**/",
        "**/*",
        "**/*/",
        "**/**",
        "a/**/**",
        "a/**/b",
        "a/**/**/*.txt",
        "a/b/**",
        "a/b/**/",
        "a/b/**/*",
        "a/*/**",
        "*/**",
        "**/**/*",
        "**/.*",
        "**/h.txt",
        "a/",
        "a/b/c.txt/",
        "a/b/c.txt/*",
        "a/b/c.txt",
    ]:
        show(f"glob({pattern!r})", lambda: d.glob(pattern))

    print("== rglob prepends **")
    for pattern in [
        "*",
        "",
        ".",
        "*.txt",
        "a",
        "a/",
        "b/",
        "**",
        "**/",
        "**/*",
        "*/",
        "c.txt",
        ".*",
        "a/**",
        "a//b",
        "a/b/c.txt",
        "a/..",
        "../x",
    ]:
        show(f"rglob({pattern!r})", lambda: d.rglob(pattern))

    print("== . and empty path parts")
    for pattern in ["a/.", "./a", "a/./b", "a//b", "[a]/*", "?", ".*"]:
        show(f"glob({pattern!r})", lambda: d.glob(pattern))

    print("== .. parent segments are kept in the yielded path")
    for pattern in [
        "a/..",
        "a/../a/*",
        "a/b/..",
        "a/b/../*",
        "nonexistent/../*",
        "nonexistent/*",
        "a/../..",
        "top.txt/..",
        "top.txt/../*",
        "a/**/..",
        "**/..",
        "a/**/../*",
    ]:
        show(f"glob({pattern!r})", lambda: d.glob(pattern))
    print("glob('..') from a/b ->", sorted(rel(p) for p in (d / "a" / "b").glob("..")))
    print("glob('../*') from a/b ->", sorted(rel(p) for p in (d / "a" / "b").glob("../*")))
    print("glob('../../*') from a/b ->", sorted(rel(p) for p in (d / "a" / "b").glob("../../*")))

    print("== invalid patterns")
    for pattern in ["a/**b", "**b", "a/***", "a/b**/c", "/abs", "", "."]:
        show(f"glob({pattern!r})", lambda: d.glob(pattern))
    for pattern in ["a/**b", "/abs", "x/**y"]:
        show(f"rglob({pattern!r})", lambda: d.rglob(pattern))

    print("== errors are raised on first next(), not at the call")
    for name in ["glob", "rglob"]:
        for pattern in ["", "/abs", "a/**b", "."]:
            try:
                gen = getattr(d, name)(pattern)
            except Exception as exc:
                print(name, repr(pattern), "call ->", type(exc).__name__)
                continue
            print(name, repr(pattern), "call -> generator", type(gen).__name__)
            try:
                first = next(gen)
            except StopIteration:
                print(name, repr(pattern), "next -> StopIteration")
            except Exception as exc:
                print(name, repr(pattern), "next ->", type(exc).__name__, exc)
                try:
                    next(gen)
                except StopIteration:
                    print(name, repr(pattern), "again -> StopIteration")
            else:
                print(name, repr(pattern), "next ->", rel(first))

    print("== receiver that is not a directory")
    for target in [d / "nope", d / "top.txt"]:
        for pattern in ["**", "**/", "*", "*/", ".", ".."]:
            show(f"{target.name}.glob({pattern!r})", lambda: target.glob(pattern))
        for pattern in ["**", "*", "", "."]:
            show(f"{target.name}.rglob({pattern!r})", lambda: target.rglob(pattern))

    print("== argument binding")
    for label, call in [
        ("no args", lambda: d.glob()),
        ("two positionals", lambda: d.glob("a", "b")),
        ("case_sensitive positional", lambda: d.glob("*", True)),
        ("unexpected keyword", lambda: d.glob("*", foo=1)),
        ("rglob no args", lambda: d.rglob()),
        ("rglob two positionals", lambda: d.rglob("a", "b")),
        ("pattern keyword", lambda: list(d.glob(pattern="top.txt"))),
        ("case_sensitive keyword", lambda: list(d.glob("TOP.TXT", case_sensitive=False))),
        ("multiple values", lambda: d.glob("a", pattern="b")),
    ]:
        try:
            result = call()
            if not isinstance(result, list):
                result = list(result)
        except Exception as exc:
            print(label, "->", type(exc).__name__, exc)
        else:
            print(label, "->", sorted(rel(p) for p in result))

    print("== case_sensitive=")
    for pattern in ["*.TXT", "a/F.PY", "A/*", "**/C.TXT", "*/B", "[A]/*", "[!a]*"]:
        for cs in (True, False):
            show(f"glob({pattern!r}, cs={cs})", lambda: d.glob(pattern, case_sensitive=cs))
            show(f"rglob({pattern!r}, cs={cs})", lambda: d.rglob(pattern, case_sensitive=cs))
    host_cs = not WINDOWS
    print(
        "default follows the host flavour ->",
        sorted(d.glob("*.TXT")) == sorted(d.glob("*.TXT", case_sensitive=host_cs)),
        sorted(d.rglob("C.TXT")) == sorted(d.rglob("C.TXT", case_sensitive=host_cs)),
        sorted(d.glob("*.TXT")) == sorted(d.glob("*.TXT", case_sensitive=None)),
    )

    print("== wildcard syntax")
    (d / "w").mkdir()
    for name in ["f1.py", "f2.py", "fa.py", "g1.py", "f[1].py", "x", "xx", "E.txt"]:
        (d / "w" / name).write_text("x")
    for pattern in ["f?.py", "f[12].py", "f[!1].py", "f[a-z].py", "f[z-a].py", "f[[]1].py", "*.py", "x*", "?", "??", "[ab", "?.txt", "f[1]*"]:
        show(f"w glob({pattern!r})", lambda: (d / "w").glob(pattern, case_sensitive=True))
    show("w glob('F?.PY', cs=False)", lambda: (d / "w").glob("F?.PY", case_sensitive=False))
    show("w glob('[E]*', cs=False)", lambda: (d / "w").glob("[E]*", case_sensitive=False))
    show("w glob('[a-f]1.py', cs=False)", lambda: (d / "w").glob("[A-F]1.py", case_sensitive=False))

    print("== relative receiver")
    old = os.getcwd()
    os.chdir(d)
    try:
        for target in [Path("."), Path(), Path("a")]:
            for pattern in ["*", "**", "**/*", "*/", ".."]:
                try:
                    out = sorted(p.as_posix() for p in target.glob(pattern))
                except Exception as exc:
                    out = type(exc).__name__
                print(f"{target.as_posix()!r}.glob({pattern!r}) ->", out)
            print(f"{target.as_posix()!r}.rglob('*.txt') ->", sorted(p.as_posix() for p in target.rglob("*.txt")))
    finally:
        os.chdir(old)

    print("== result types and laziness")
    print(type(next(d.glob("a"))).__name__ == type(d).__name__)
    print(type(next(d.rglob("c.txt"))).__name__ == type(d).__name__)

    class MyPath(type(d)):
        pass

    print([type(p).__name__ for p in MyPath(d).glob("a")], [type(p).__name__ for p in MyPath(d).rglob("c.txt")])
    gen = d.glob("late*")
    (d / "late.txt").write_text("x")
    print("created after the call, before the first next ->", [rel(p) for p in gen])
    (d / "late.txt").unlink()
    gen = d.glob("*/")
    first = next(gen)
    rest = list(gen)
    print("exhausted ->", len(rest) + 1 == len(list(d.glob("*/"))), list(gen))

    print("== symlinked directories are not part of ** and are not recursed into")
    try:
        os.symlink(str(d / "a"), str(d / "link"), target_is_directory=True)
    except (OSError, NotImplementedError, AttributeError):
        print("symlinks unavailable")
    else:
        show("glob('**')", lambda: d.glob("**"))
        show("glob('link/*')", lambda: d.glob("link/*"))
        show("glob('*/')", lambda: d.glob("*/"))
        show("rglob('c.txt')", lambda: d.rglob("c.txt"))

    print("== mkdir with an existing target")
    mk("a parents", lambda: (d / "a").mkdir(parents=True))
    mk("a parents exist_ok=False", lambda: (d / "a").mkdir(parents=True, exist_ok=False))
    mk("a parents exist_ok=True", lambda: (d / "a").mkdir(parents=True, exist_ok=True))
    mk("a exist_ok=True", lambda: (d / "a").mkdir(exist_ok=True))
    mk("a plain", lambda: (d / "a").mkdir())
    mk("a positional", lambda: (d / "a").mkdir(0o777, True, False))
    mk("a positional exist_ok", lambda: (d / "a").mkdir(0o777, True, True))
    mk("file parents exist_ok", lambda: (d / "a" / "b" / "c.txt").mkdir(parents=True, exist_ok=True))
    mk("file exist_ok", lambda: (d / "a" / "b" / "c.txt").mkdir(exist_ok=True))
    mk("file plain", lambda: (d / "a" / "b" / "c.txt").mkdir())

    print("== mkdir parents")
    mk("x/y parents, x existing", lambda: (d / "A2" / "y").mkdir(parents=True))
    print((d / "A2" / "y").is_dir())
    mk("x/y parents=False, x missing", lambda: (d / "x" / "y").mkdir(parents=False))
    mk("x/y default, x missing", lambda: (d / "x" / "y").mkdir())
    print((d / "x").exists())
    mk("x/y parents, x missing", lambda: (d / "x" / "y").mkdir(parents=True))
    print((d / "x" / "y").is_dir())
    mk("x/y again, exist_ok", lambda: (d / "x" / "y").mkdir(parents=True, exist_ok=True))
    mk("x/y again", lambda: (d / "x" / "y").mkdir(parents=True))
    mk("deep new, exist_ok", lambda: (d / "p" / "q" / "r").mkdir(parents=True, exist_ok=True))
    mk("deep again, exist_ok", lambda: (d / "p" / "q" / "r").mkdir(parents=True, exist_ok=True))
    mk("deep again", lambda: (d / "p" / "q" / "r").mkdir(parents=True))
    mk("positional all", lambda: (d / "m3" / "n").mkdir(0o777, True, True))
    mk("positional exist again", lambda: (d / "m3" / "n").mkdir(0o777, True, False))
    mk("mode keyword", lambda: (d / "m2").mkdir(mode=0o700))
    mk("exist_ok=1", lambda: (d / "m2").mkdir(exist_ok=1))
    mk("exist_ok='yes'", lambda: (d / "m2").mkdir(exist_ok="yes"))
    mk("exist_ok=None", lambda: (d / "m2").mkdir(exist_ok=None))
    mk("exist_ok=0", lambda: (d / "m2").mkdir(exist_ok=0))
    mk("parents=[] x missing", lambda: (d / "z" / "y").mkdir(parents=[]))
    mk("parents='yes' x missing", lambda: (d / "z" / "y").mkdir(parents="yes"))
    mk("cwd exist_ok", lambda: Path(".").mkdir(exist_ok=True))
    mk("cwd", lambda: Path(".").mkdir())
    mk("empty path exist_ok", lambda: Path("").mkdir(exist_ok=True))
    mk("anchor exist_ok", lambda: Path(d.anchor).mkdir(parents=True, exist_ok=True))

    print("== mkdir argument errors")
    for label, call in [
        ("bad mode", lambda: (d / "e1").mkdir("x")),
        ("too many", lambda: (d / "e2").mkdir(0o777, True, True, 1)),
        ("unexpected keyword", lambda: (d / "e3").mkdir(foo=1)),
        ("multiple values", lambda: (d / "e4").mkdir(0o777, mode=0o777)),
    ]:
        try:
            call()
        except Exception as exc:
            print(label, "->", type(exc).__name__, exc)
        else:
            print(label, "-> None")
    print([(d / e).exists() for e in ["e1", "e2", "e3", "e4"]])

    if not WINDOWS:
        print("== mkdir mode (POSIX)")
        old_umask = os.umask(0o022)
        try:
            (d / "mode700").mkdir(mode=0o700)
            (d / "mode755" / "inner").mkdir(0o755, parents=True)
            print(oct((d / "mode700").stat().st_mode & 0o777), oct((d / "mode755").stat().st_mode & 0o777), oct((d / "mode755" / "inner").stat().st_mode & 0o777))
        finally:
            os.umask(old_umask)
finally:
    shutil.rmtree(ROOT, ignore_errors=True)
