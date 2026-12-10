# Differential CPython 3.12.3 parity test for SyntaxError.msg wording and
# location attributes across invalid syntax forms (issue #4046, N8).

Q3 = '"' * 3
S3 = "'" * 3

CASES = [
    # Issue #4046 core reproducers
    "1+",
    "x =",
    "def f(:",
    "class",
    "if x",
    "for in x:",
    "f(**)",
    "x = = 1",
    "else:",
    '"abc',
    # Compound statement missing ':'
    "if x\n",
    "if x:\n    pass\nelif y\n",
    "if x:\n    pass\nelse\n",
    "def f()",
    "def f()\n",
    "def f() -> int",
    "class C",
    "class C\n",
    "class C()",
    "for x in y",
    "for x in y\n",
    "while x",
    "while x\n",
    "try",
    "try\n",
    "try:\n    pass\nexcept\n",
    "try:\n    pass\nexcept Exception\n",
    "try:\n    pass\nfinally\n",
    "try:\n    pass\n",
    "with x",
    "with x\n",
    "match x:\n    case 1\n",
    # Stray tokens where CPython reports 'invalid syntax' rather than "expected ':'"
    "if x y:",
    "while x y:",
    "for x in y z:",
    "def f() y:",
    "class C y:",
    "try y:",
    "with x y:",
    "lambda x",
    "lambda x 1",
    # Ternary expression missing 'else'
    "1 if True",
    "1 if True 2",
    # Dictionary & missing-comma diagnostics
    "{1 2}",
    "{1: 2, 3}",
    "{1: 2, 3 4}",
    "{1: 2, 3:}",
    "{1:}",
    "{1: 2 3: 4}",
    "[1 2]",
    "(1 2)",
    "f(1 2)",
    "class C(a b):",
    "(1 2",
    "f(1 2",
    # Unterminated string / bytes / f-string literals & bytes ASCII check
    "'abc\ndef'",
    Q3 + "abc",
    S3 + "abc\ndef",
    "y = 1\nx = \"ab\nz = 3",
    "y = 1\nx = \"ab\\\ncd\nz = 3",
    "x = 1\ny = " + Q3 + "a\nb\nc\n",
    "r\"abc\\",
    "b\"abc",
    "b" + S3 + "abc\ndef",
    "b\"\u00e9\"",
    "f\"abc",
    "f" + Q3 + "abc\ndef",
    # Parameter, attribute, import, global/nonlocal, invalid operator
    "a.",
    "a.1",
    "def ()",
    "def 1():",
    "def f(1):",
    "def f(**1):",
    "def f(a b):",
    "def f(**",
    "(a.",
    "class 1:",
    "import",
    "import 1",
    "import a as",
    "from",
    "from a",
    "from a import",
    "from a import 1",
    "from a import b as",
    "for x y:",
    "global",
    "nonlocal",
    "a!b",
    "x = !1",
    "type T[1] = int",
    "type T[A B] = int",
    # Preserved specialized diagnostics
    "x = (1 +",
    "1 = 2",
    "x = *a",
    "return 5",
    "def g(x, x): pass",
    "f(a=1, a=2)",
    "def f(*): pass",
    "def f(a=1, b): pass",
]

FORBIDDEN_LEAKS = ("Some(", "Token::", "Colon", "Newline", "RParen", "Assign")

for src in CASES:
    try:
        compile(src, "<s>", "exec")
    except SyntaxError as exc:
        for leak in FORBIDDEN_LEAKS:
            assert leak not in exc.msg, f"Rust debug leak {leak!r} in {exc.msg!r} for {src!r}"
        print(
            ascii(src),
            type(exc).__name__,
            ascii(exc.msg),
            exc.lineno,
            exc.offset,
            exc.end_lineno,
            exc.end_offset,
            ascii(exc.text),
        )
    else:
        print(ascii(src), "UNEXPECTED_OK")
