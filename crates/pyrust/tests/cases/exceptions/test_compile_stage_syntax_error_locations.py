# SyntaxErrors that CPython 3.12 raises from its compiler and symtable passes
# (rather than from the parser) carry their source location (issue #3434):
# `(filename, lineno, offset, text, end_lineno, end_offset)` spans the
# offending node, offsets count UTF-8 bytes, `text` is read back from the
# named file only (None for pseudo filenames), and `len(exc.args)` is 2 for
# compiler errors but 1 for symtable / __future__ errors, which set the
# location as attributes only.
import os
import tempfile
import traceback


def attrs(exc):
    return (
        exc.filename,
        exc.lineno,
        exc.offset,
        exc.text,
        exc.end_lineno,
        exc.end_offset,
    )


def show(label, run):
    try:
        run()
    except SyntaxError as exc:
        print(label, type(exc).__name__, ascii(exc.msg), ascii(attrs(exc)), len(exc.args))
        return exc
    except Exception as exc:
        print(label, "UNEXPECTED", type(exc).__name__, ascii(str(exc)))
    else:
        print(label, "no error")
    return None


def full(src, mode="exec", filename="<p>"):
    return show(ascii(src), lambda: compile(src, filename, mode))


print("--- issue #3434 reproducer")
for src in [
    "return 1",
    "def f():\n    continue\n",
    "yield 1",
    "nonlocal x",
    "def f(a, a): pass",
    "f(a=1, a=2)",
    "x = 1\nfrom __future__ import division\n",
    "a, *b, *c = d",
]:
    full(src)

print("--- return / break / continue")
for src in [
    "return",
    "return (1,\n        2)",
    "break",
    "if x:\n    break\n",
    "x = 1; break",
    "for x in y:\n    def f():\n        break\n",
    "while 1:\n    class C:\n        continue\n",
    "if 0:\n    return 1\n",
    "def f():\n    return\n    continue\n",
    "async def f():\n    yield 1\n    return 2\n",
    "class C:\n    return 1\n",
]:
    full(src)

print("--- yield / await outside their functions")
for src in [
    "x = yield",
    "yield from g",
    "async def f():\n    yield from g\n",
    "await x",
    "def f():\n    await x\n",
    "def f():\n    x = [await y]\n",
    "class C:\n    yield 1\n",
    "def f():\n    return\n    yield from g\nasync def h():\n    yield from g\n",
]:
    full(src)

print("--- async statements and comprehensions")
for src in [
    "def f():\n    async for x in y: pass\n",
    "def f():\n    async with x: pass\n",
    "async for x in y: pass",
    "async with x: pass",
    "def f():\n    async for x in y:\n        pass\n    z = 1\n",
    "def f():\n    [x async for x in y]\n",
    "def f():\n    [await x for x in y]\n",
    "def f():\n    {k: v async for k, v in y}\n",
    "def f():\n    {x async for x in y}\n",
]:
    full(src)

print("--- symtable: declarations")
for src in [
    "def f(x):\n    global x\n",
    "def f(x):\n    nonlocal x\n",
    "def f():\n    nonlocal x\n",
    "def f():\n    x = 1\n    global x\n",
    "def f():\n    print(x)\n    global x\n",
    "def f():\n    x = 1\n    nonlocal x\n",
    "def f():\n    print(x)\n    nonlocal x\n",
    "def f():\n    x: int\n    global x\n",
    "def f():\n    global x\n    x: int = 1\n",
    "def g():\n    x = 1\n    def f():\n        nonlocal x\n        x: int\n",
    "class C:\n    x: int\n    global x\n",
    "class C:\n    nonlocal q\n",
    "x = 1\nglobal x\n",
    "print(x)\nglobal x\n",
    "if 1:\n    x = 1\n    global x\n",
    "class A:\n    def f(self):\n        def g():\n            nonlocal q\n",
]:
    full(src)

print("--- symtable: arguments and imports")
for src in [
    "lambda a, a: 0",
    "def f(a, *, a): pass",
    "def f(a, **a): pass",
    "def f(*a, a): pass",
    "def f(*, a, a): pass",
    "def f(a,\n      a): pass",
    "lambda a, b=lambda c: c, a=1: 0",
    "def f():\n    from os import *\n",
    "class C:\n    from os import *\n",
    "def f():\n    from os import *  # comment\n",
    "def f[T, T](): pass",
    "class C[T, T: int]: pass",
    "type X[T, T] = int",
    "def f[T, *T](): pass",
]:
    full(src)

print("--- __future__")
for src in [
    "x = 1\nfrom __future__ import division\n",
    "x = 1\nfrom __future__ import (division,\n    annotations)\n",
    "def f():\n    from __future__ import annotations\n",
    "from __future__ import braces",
    "from __future__ import nope",
    "'''doc'''\nfrom __future__ import nope",
]:
    full(src)

print("--- repeated keywords and starred expressions")
for src in [
    "f(x, a=1, b=2, a=3)",
    "f(a=1,\n  a=(2,\n3))",
    "f(\n  a=1,\n  a=2,\n)",
    "f'{f(a=1, a=2)}'",
    "*a = b",
    "print(*a)\n*a\n",
    "x = *a",
    "[*a, *b] = c",
    "(a, *b, *c) = d",
    "x = a, *b, *c = d",
    "for *a, *b in c: pass",
    "for *a in b: pass",
    "def f():\n    return *a",
    "def f():\n    yield *a",
    "for x in *a: pass",
]:
    full(src)

print("--- UTF-8 byte offsets")
for src in [
    "x = '\u00e9'; return 1",
    "\u00e9 = 1; f(a=1, a=2)",
    "def f(\u00e9, \u00e9): pass",
    "'\u3042\u3044'; nonlocal x",
]:
    full(src)

print("--- other entry points")
show("exec", lambda: exec("x = 1\nreturn x"))
show("exec dict", lambda: exec("x = '\u00e9'; return 1", {}))
show("exec dict locals", lambda: exec("nonlocal y", {}, {}))
show("eval", lambda: eval("await x"))
show("eval yield", lambda: eval("(yield)"))
full("return 1\n", "single")
full("nonlocal x\n", "single")
full("(yield)", "eval")
full("f(a=1, a=2)", "eval")

print("--- str() and traceback rendering")
for src in ["return 1", "nonlocal x", "def f(a, a): pass", "from __future__ import nope"]:
    try:
        compile(src, "<p>", "exec")
    except SyntaxError as exc:
        print(ascii(str(exc)))
        print(ascii(exc.args))
        print(ascii("".join(traceback.format_exception_only(type(exc), exc))))

print("--- text read back from a real file")


def from_file(label, src, path, mode="exec"):
    # The temporary path differs between runs, so only compare it.
    try:
        compile(src, path, mode)
    except SyntaxError as exc:
        print(label, ascii(exc.msg), exc.filename == path, ascii(attrs(exc)[1:]), len(exc.args))
    else:
        print(label, "no error")


with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "mod.py")
    sources = [
        "x = 1\nreturn x\n",
        "def f(a, a): pass\n",
        "x = 'é'; return 1\n",
        "def f():\n    nonlocal x\n",
        "x = 1\nfrom __future__ import nope\n",
        "def f():\n    from os import *\n",
        "x = 1\r\nreturn x\r\n",
    ]
    for src in sources:
        with open(path, "w", encoding="utf-8", newline="") as handle:
            handle.write(src)
        from_file(ascii(src), src, path)
    # The text comes from the file, not from the compiled source, whatever
    # the mode; unlike a parser error's, it keeps a UTF-8 BOM.
    from_file("other source", "return 2", path)
    from_file("eval mode", "(yield)", path, "eval")
    with open(path, "wb") as handle:
        handle.write(b"\xef\xbb\xbfx = '\xc3\xa9'; return 1\n")
    from_file("bom file", "x = 'é'; return 1\n", path)
    from_file("missing file", "return 2", os.path.join(tmp, "missing.py"))
