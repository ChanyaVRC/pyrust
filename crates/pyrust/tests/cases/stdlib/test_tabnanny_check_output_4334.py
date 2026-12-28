"""tabnanny.check output parity: TabError-driven NannyNag and tokenizer errors (#4334 S1)."""

import contextlib
import io
import os
import tabnanny
import tempfile

SOURCES = {
    "tab_after_spaces": "if 1:\n    a = 1\n\tb = 2\n",
    "tab_vs_eight_spaces": "if 1:\n        a = 1\n\tb = 2\n",
    "tab_in_def": "class C:\n  def f(self):\n\tpass\n",
    "crlf_tab": "if 1:\n    a = 1\r\n\tb = 2\r\n",
    "open_paren": "x = (1,\n",
    "open_string": 'x = """abc\n',
    "bad_dedent": "if 1:\n  a=1\n b=2\n",
    "clean": "ok = 1\n",
}

with tempfile.TemporaryDirectory() as tmp:
    for name, source in SOURCES.items():
        path = os.path.join(tmp, name + ".py")
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(source)
        for verbose in (0, 1):
            tabnanny.verbose = verbose
            out, err = io.StringIO(), io.StringIO()
            code = None
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                try:
                    tabnanny.check(path)
                except SystemExit as e:
                    code = e.code
            norm = lambda s: s.replace(path, "<f>").replace(repr(path), "<f>")
            print(name, verbose, code, repr(norm(out.getvalue())), repr(norm(err.getvalue())))
tabnanny.verbose = 0
