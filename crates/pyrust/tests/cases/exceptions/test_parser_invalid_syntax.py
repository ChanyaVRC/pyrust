# Parser rejects invalid syntax accepted previously (`x = 5 6`, `print 1`,
# `a b`, `def f(*): pass`) and raises compile-time `SyntaxError` (instead of
# `RuntimeError`) for illegal augmented assignment targets such as
# `(a, b) += 1`, matching CPython 3.12's exception class, message, and
# `(filename, lineno, offset, text, end_lineno, end_offset)` (issue #3436).


def attrs(exc):
    return (
        exc.filename,
        exc.lineno,
        exc.offset,
        exc.text,
        exc.end_lineno,
        exc.end_offset,
    )


def full(label, src, mode="exec"):
    try:
        compile(src, "<test>", mode)
    except SyntaxError as exc:
        print(label, type(exc).__name__, ascii(exc.args[0]), ascii(attrs(exc)))
    except Exception as exc:
        print(label, "UNEXPECTED", type(exc).__name__, ascii(str(exc)))
    else:
        print(label, "no error")


print("--- issue #3436 reproducer")
for src in [
    "x = 5 6",
    "print 1",
    "a b",
    "def f(*): pass",
    "(a, b) += 1",
]:
    full(ascii(src), src)

print("--- adjacent statements without separator")
for src in [
    "x = 5 6\n",
    "a = 1\nx = 5 6\n",
    "pass pass",
    "a = 1 b = 2",
    "if True: a = 1 b = 2",
    "if True:\n    a = 1 b = 2\n",
    "if True: pass\nelse: a = 1 b = 2\n",
    "if True: pass x = 1",
    "def f():\n    pass\n    x = 1 2\n",
    "return 1 2",
    "yield 1 2",
    "import os sys",
    "from os import path sep",
    "del a b",
    "global a b",
    "nonlocal a b",
    "assert True False",
    "raise ValueError 1",
    "break continue",
    "continue break",
    "x: int = 1 2",
    "x: int 2",
    "x += 1 2",
    "a = 1, 2 3",
    "a, b = 1, 2 3",
    "type X = int 1",
    "a = 1; b = 2 3",
    "a = 1;; b = 2",
    "; a = 1",
    "if True: if False: pass",
    "a = 1; if True: pass",
    "match x:\n    case 1: pass y = 2\n",
]:
    full(ascii(src), src)

print("--- legacy print / exec missing parentheses")
for src in [
    "print 1",
    "print 1\n",
    "print 1, 2",
    "print 1,",
    "print 'hello'",
    "print a + b",
    "print {1: 2}",
    "print not 1",
    "print True",
    "print None",
    "print lambda: 1",
    "print a := 1",
    "print 1 2",
    "x = 1; print 2",
    "if True: print 1",
    "if True:\n    print 1\n",
    "print 1; x = 2",
    "print pass",
    "(print) 1",
    "print (1) 2",
    "a.print 1",
    "exec 1",
    "exec 'a = 1'",
    "exec a, b",
]:
    full(ascii(src), src)

print("--- bare * and duplicate * in def / lambda")
for src in [
    "def f(*): pass",
    "def f(*,): pass",
    "def f(a, *): pass",
    "def f(*, **kw): pass",
    "def f(a, *, **kw): pass",
    "def f(a, /, *): pass",
    "def f(a, /, *, **kw): pass",
    "def f(*):\n    pass\n",
    "def f(a, *,\n):\n    pass\n",
    "def f(\n    *,\n    **kw\n): pass",
    "def f(*, /): pass",
    "def f(*, *): pass",
    "def f(*args, *): pass",
    "def f(*, a, *): pass",
    "def f(*a, *b): pass",
    "lambda *: 1",
    "lambda *, : 1",
    "lambda *, **kw: 1",
    "lambda a, *: 1",
    "lambda a, /, *: 1",
    "lambda *a, *: 1",
    "lambda *, *: 1",
    "lambda *a, *b: 1",
]:
    full(ascii(src), src)

print("--- illegal augmented assignment targets")
for src in [
    "(a, b) += 1",
    "(a, b) += 1\n",
    "x = 1\n(a, b) += 1\n",
    "x = (a, b)\n(a,\n b) += 1",
    "a, b += 1",
    "(a,) += 1",
    "a, += 1",
    "() += 1",
    "((a, b)) += 1",
    "[a, b] += 1",
    "[] += 1",
    "([a, b]) += 1",
    "*a += 1",
    "*a, b += 1",
    "(a, *b) += 1",
    "f() += 1",
    "(f()) += 1",
    "1 += 1",
    "(1) += 1",
    "((1)) += 1",
    "'a' += 1",
    "f'a' += 1",
    "None += 1",
    "True += 1",
    "False += 1",
    "... += 1",
    "(a + b) += 1",
    "(a < b) += 1",
    "{1: 2} += 1",
    "{1, 2} += 1",
    "{k: v for k, v in x} += 1",
    "{x for x in y} += 1",
    "[x for x in y] += 1",
    "(x for x in y) += 1",
    "(lambda: 1) += 1",
    "(a if b else c) += 1",
    "(yield 1) += 1",
    "(x := 1) += 1",
    "await x += 1",
    "(await x) += 1",
    "x = 1; (a, b) += 1",
    "if True: (a, b) += 1",
]:
    full(ascii(src), src)

print("--- single and eval modes")
for src, mode in [
    ("x = 5 6", "single"),
    ("a b", "single"),
    ("print 1", "single"),
    ("def f(*): pass", "single"),
    ("(a, b) += 1", "single"),
    ("a b", "eval"),
    ("print 1", "eval"),
    ("1, print 2", "eval"),
    ("print\n1", "eval"),
    ("exec 1", "eval"),
    ("lambda *: 1", "eval"),
    ("lambda *, **kw: 1", "eval"),
]:
    full(f"{mode} {src!r}", src, mode)

print("--- valid syntax preserved")
valid_cases = [
    "a = 1; b = 2",
    "a = 1; b = 2;",
    "if True: a = 1; b = 2",
    "if True: a = 1;\n",
    "if True: pass\nelse: pass\n",
    "def f(): a = 1; b = 2",
    "def f(*, a): pass",
    "def f(*, a=1, **kw): pass",
    "def f(a, /, *, b): pass",
    "def f(*args, **kw): pass",
    "lambda *, a=1: a",
    "a = 1\n(a) += 1",
    "a = 1\n((a)) += 1",
    "a.b += 1",
    "(a.b) += 1",
    "a[0] += 1",
    "(a[0]) += 1",
    "a[0:1] += 1",
    "x += 1, 2",
    "x: tuple = 1, 2",
    "a, = [1]",
    "a = 1; type X = int",
    "if True: type X = int",
    "print = 1",
    "print -1",
    "print (1)",
    "print [1]",
    "print if 1 else 2",
    "print and 1",
    "match x:\n    case 1: pass; y = 2\n    case _: pass\n",
]
for src in valid_cases:
    compile(src, "<test>", "exec")
print("valid ok:", len(valid_cases))
