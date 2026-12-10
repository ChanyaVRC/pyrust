# Differential CPython 3.12.3 CLI parity test for issue #4052 (N13b):
# -m shlex, -m cgi, -m pyclbr, package -m error text, and missing-script rc 2 + message.

import os
import re
import subprocess
import sys
import tempfile


def run_child(args, cwd, stdin_text=None):
    env = dict(os.environ)
    env["BROWSER"] = ""
    return subprocess.run(
        [sys.executable, *args],
        cwd=cwd,
        input=stdin_text,
        capture_output=True,
        text=True,
        env=env,
    )


def norm_exe(text):
    return text.replace(sys.executable, "<EXE>")


def last_line(text):
    lines = [line for line in text.splitlines() if line.strip()]
    return lines[-1] if lines else ""


with tempfile.TemporaryDirectory() as td:
    # 1. -m shlex (stdin, file argument, missing file)
    p = run_child(["-m", "shlex"], cwd=td, stdin_text="hello 'world' # comment\nfoo bar\n")
    print("shlex_stdin:", p.returncode, repr(p.stdout), repr(p.stderr))

    tok_file = os.path.join(td, "sample.txt")
    with open(tok_file, "w", encoding="utf-8") as f:
        f.write("alpha 'beta gamma'\n# skip\ndelta\n")
    p = run_child(["-m", "shlex", tok_file], cwd=td)
    print("shlex_file:", p.returncode, repr(p.stdout), repr(p.stderr))

    p = run_child(["-m", "shlex", "missing_shlex_4052.txt"], cwd=td)
    print("shlex_missing:", p.returncode, last_line(p.stderr))

    # 2. -m cgi (default, -h, and -W default)
    p = run_child(["-m", "cgi"], cwd=td)
    headings = [
        line
        for line in p.stdout.splitlines()
        if line.startswith("Content-type:") or line.startswith("<H1>") or line.startswith("<H3>")
    ]
    print("cgi_default:", p.returncode, repr(p.stderr), headings)

    p = run_child(["-m", "cgi", "-h"], cwd=td)
    print("cgi_help:", p.returncode, repr(p.stderr), "'-h'" in p.stdout)

    p = run_child(["-W", "default", "-m", "cgi"], cwd=td)
    print("cgi_warn_default:", p.returncode, p.stderr.strip())

    # 3. -m pyclbr (no args, builtin sys, user module on sys.path, file path, missing)
    p = run_child(["-m", "pyclbr"], cwd=td)
    print("pyclbr_no_arg:", p.returncode, repr(p.stderr))

    p = run_child(["-m", "pyclbr", "sys"], cwd=td)
    print("pyclbr_sys:", p.returncode, repr(p.stdout), repr(p.stderr))

    user_mod = os.path.join(td, "sample_browse_4052.py")
    with open(user_mod, "w", encoding="utf-8") as f:
        f.write(
            "class Base:\n"
            "    def first(self):\n"
            "        pass\n"
            "\n"
            "class Derived(Base):\n"
            "    async def second(self):\n"
            "        pass\n"
            "\n"
            "def top_fn():\n"
            "    def nested():\n"
            "        pass\n"
        )

    def scrub_class_addr(text):
        return re.sub(r"<[^>]*Class object at 0x[0-9a-fA-F]+>", "<Class>", text)

    p = run_child(["-m", "pyclbr", "sample_browse_4052"], cwd=td)
    print("pyclbr_mod:", p.returncode, repr(scrub_class_addr(p.stdout)), repr(p.stderr))

    p = run_child(["-m", "pyclbr", user_mod], cwd=td)
    print("pyclbr_file:", p.returncode, repr(scrub_class_addr(p.stdout)), repr(p.stderr))

    p = run_child(["-m", "pyclbr", "nonexistent_mod_4052"], cwd=td)
    print("pyclbr_missing:", p.returncode, last_line(p.stderr))

    # 4. Package -m error text (stdlib packages + user package + missing __main__ + C builtin)
    for mod in ("json", "email", "urllib", "email.mime", "json.__main__", "sys"):
        p = run_child(["-m", mod], cwd=td)
        print(f"dash_m_{mod}:", p.returncode, norm_exe(p.stderr).strip())

    pkg_dir = os.path.join(td, "userpkg_4052")
    os.mkdir(pkg_dir)
    with open(os.path.join(pkg_dir, "__init__.py"), "w", encoding="utf-8") as f:
        f.write("X = 1\n")
    p = run_child(["-m", "userpkg_4052"], cwd=td)
    print("dash_m_userpkg:", p.returncode, norm_exe(p.stderr).strip())

    # 5. Missing script exit code 2 + exact message
    for script_arg in ("missing_4052.py", os.path.join(".", "sub", "missing_4052.py"), "a'b_4052.py"):
        p = run_child([script_arg], cwd=td)
        expected_abs = os.path.abspath(os.path.join(td, script_arg))
        expected = f"<EXE>: can't open file {expected_abs!r}: [Errno 2] No such file or directory"
        actual = norm_exe(p.stderr).strip()
        print(f"missing_script_{script_arg}:", p.returncode, actual == expected)
