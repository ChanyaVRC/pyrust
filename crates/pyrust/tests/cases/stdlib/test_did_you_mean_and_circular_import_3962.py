# Parity fixture for issue #3962 (U46):
# - CPython 3.12.3 "Did you mean: '...'?" suggestions for AttributeError,
#   ImportError, and NameError in both traceback formatting and uncaught CLI
#   exception output.
# - AttributeError .name/.obj population on builtin get & call paths.
# - ImportError .name/.path/.name_from population on `from mod import name`.
# - Circular-import "partially initialized module ... (most likely due to a
#   circular import)" error message for both `from mod import name` and
#   `mod.attr` access.

import math
import os
import subprocess
import sys
import tempfile
import traceback
import types


def show_attr(label, fn):
    try:
        fn()
    except AttributeError as e:
        te = traceback.TracebackException.from_exception(e)
        lines = traceback.format_exception_only(type(e), e)
        print(
            f"ATTR {label}:",
            repr(e.name),
            type(e.obj).__name__,
            lines[0].strip(),
            "| te:",
            str(te),
        )


# 1. Builtin values (attribute get AND method call)
show_attr("list_get", lambda: [].apend)
show_attr("list_call", lambda: [].apend(1))
show_attr("str_get", lambda: "".lowr)
show_attr("str_call", lambda: "".lowr())
show_attr("dict_get", lambda: {}.item)
show_attr("dict_call", lambda: {}.item())
show_attr("tuple_get", lambda: ().indx)
show_attr("tuple_call", lambda: ().indx())
show_attr("set_get", lambda: set().unio)
show_attr("set_call", lambda: set().unio())
show_attr("int_get", lambda: (1).bit_lenght)
show_attr("int_call", lambda: (1).bit_lenght())
show_attr("float_call", lambda: (1.0).is_integr())
show_attr("complex_call", lambda: (1j).conjugat())
show_attr("bytes_call", lambda: b"".decod())
show_attr("bytearray_call", lambda: bytearray().apend(1))

# 2. Builtin classes, user classes/instances, and modules
class Sample:
    class_flag = 1

    def __init__(self):
        self.valeu_target = 42

    def compute(self):
        return valeu_target  # noqa: F821


sample = Sample()
show_attr("list_cls", lambda: list.apend)
show_attr("str_cls", lambda: str.lowr)
show_attr("dict_cls", lambda: dict.item)
show_attr("user_inst", lambda: sample.valeu_targte)
show_attr("user_cls", lambda: Sample.class_flga)
show_attr("math_mod", lambda: math.sinx)

# 3. Non-suggestion & dunder distance boundaries
show_attr("unrelated_list", lambda: [].zzzzqqqq)
show_attr("unrelated_inst", lambda: sample.completely_unrelated_xyz)
show_attr("dunder_far", lambda: [].repr)
show_attr("dunder_close", lambda: [].__reprx__)


# 4. NameError suggestions via TracebackException
def _name_local():
    counter_value = 1
    return counter_valeu  # noqa: F821


for label, fn in [("local", _name_local), ("self_attr", sample.compute)]:
    try:
        fn()
    except NameError as e:
        te = traceback.TracebackException.from_exception(e)
        print(f"NAME {label}:", repr(e.name), str(te))


# 5. ImportError suggestions and attributes (`name`, `path`, `name_from`)
_MATH_FILE = getattr(math, "__file__", None)


def _normalize_loc(text, tmpdir=None):
    if _MATH_FILE:
        text = text.replace(_MATH_FILE, "unknown location")
    if tmpdir:
        text = text.replace(tmpdir, "<TMP>").replace("\\", "/")
    return text


def show_imp(label, code, tmpdir=None):
    try:
        exec(code, {})
    except ImportError as e:
        msg = _normalize_loc(traceback.format_exception_only(type(e), e)[0].strip(), tmpdir)
        path = e.path
        if e.name == "math":
            assert path == _MATH_FILE, (path, _MATH_FILE)
            path = "<MATH_PATH>"
        elif tmpdir and isinstance(path, str):
            path = path.replace(tmpdir, "<TMP>").replace("\\", "/")
        print(
            f"IMP {label}:",
            type(e).__name__,
            repr(e.name),
            repr(path),
            repr(e.name_from),
            msg,
        )


show_imp("math_sinx", "from math import sinx")
show_imp("sys_argx", "from sys import argx")
show_imp("modnotfound", "import nonexistent_module_3962")
show_imp("from_modnotfound", "from nonexistent_module_3962 import foo")


# 6. Filesystem modules, circular imports, and uncaught CLI stderr parity
def run_cli(code, tmpdir):
    proc = subprocess.run(
        [sys.executable, "-c", code],
        capture_output=True,
        text=True,
    )
    stderr = _normalize_loc(proc.stderr.strip(), tmpdir)
    lines = stderr.splitlines()
    return proc.returncode, lines[-1] if lines else "", stderr


with tempfile.TemporaryDirectory() as tmpdir:
    def write_mod(relpath, content):
        full = os.path.join(tmpdir, relpath)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as f:
            f.write(content)

    write_mod("mymod_3962.py", "foo_bar = 123\n")
    write_mod("circ_a_3962.py", "import circ_b_3962\nVALUE = 1\n")
    write_mod("circ_b_3962.py", "from circ_a_3962 import VALUE\n")
    write_mod("circ_a2_3962.py", "VALU = 1\nimport circ_b2_3962\n")
    write_mod("circ_b2_3962.py", "from circ_a2_3962 import VALUE\n")
    write_mod("circ_attr_a_3962.py", "import circ_attr_b_3962\nVALUE = 1\n")
    write_mod(
        "circ_attr_b_3962.py",
        "import circ_attr_a_3962\n_ = circ_attr_a_3962.VALUE\n",
    )
    write_mod(
        "circ_inner_a_3962.py",
        "import circ_inner_b_3962\nVALUE = 1\n",
    )
    write_mod(
        "circ_inner_b_3962.py",
        "import sys\n"
        "try:\n"
        "    from circ_inner_a_3962 import VALUE\n"
        "except ImportError as e:\n"
        "    CAUGHT_INIT = getattr(sys.modules['circ_inner_a_3962'].__spec__, '_initializing', None)\n"
        "    CAUGHT_MSG = str(e)\n",
    )
    write_mod("pkg_circ_3962/__init__.py", "from . import sub\nX = 1\n")
    write_mod("pkg_circ_3962/sub.py", "from pkg_circ_3962 import X\n")

    sys.path.insert(0, tmpdir)
    try:
        show_imp("user_mod", "from mymod_3962 import foo_baz", tmpdir)
        # Verify _initializing is cleared after normal import completes
        import mymod_3962

        print("NORMAL_POST_INIT:", mymod_3962.__spec__._initializing)

        # Circular import: from circ_a import VALUE
        show_imp("circ_1", "import circ_a_3962", tmpdir)
        # Circular import with close name already defined (module removed from sys.modules)
        show_imp("circ_2", "import circ_a2_3962", tmpdir)
        # Package circular import
        show_imp("pkg_circ", "import pkg_circ_3962", tmpdir)

        # Circular import via module.attr access
        try:
            import circ_attr_a_3962
        except AttributeError as e:
            print("CIRC_ATTR:", repr(e.name), type(e.obj).__name__, str(e))

        # Circular import caught inside b while a is still initializing
        import circ_inner_a_3962
        import circ_inner_b_3962

        print("INNER_INIT_FLAG:", circ_inner_b_3962.CAUGHT_INIT)
        print("POST_INIT_FLAG:", circ_inner_a_3962.__spec__._initializing)
        print(
            "INNER_CAUGHT_MSG:",
            circ_inner_b_3962.CAUGHT_MSG.replace(tmpdir, "<TMP>").replace("\\", "/"),
        )
    finally:
        sys.path.remove(tmpdir)
        for modname in list(sys.modules):
            if modname.endswith("_3962") or modname.startswith("pkg_circ_3962"):
                del sys.modules[modname]

    # 7. Uncaught CLI stderr parity
    cli_cases = [
        ("attr_list_get", "[].apend"),
        ("attr_list_call", "[].apend(1)"),
        ("attr_str_call", "''.lowr()"),
        ("attr_dict_call", "{}.item()"),
        ("attr_tuple_call", "().indx()"),
        ("attr_math_mod", "import math; math.sinx"),
        ("attr_unrelated", "[].zzzzqqqq"),
        ("imp_math_sinx", "from math import sinx"),
        ("imp_sys_argx", "from sys import argx"),
        (
            "imp_user_mod",
            f"import sys; sys.path.insert(0, {tmpdir!r}); from mymod_3962 import foo_baz",
        ),
        (
            "imp_circ",
            f"import sys; sys.path.insert(0, {tmpdir!r}); import circ_a_3962",
        ),
        (
            "imp_circ2",
            f"import sys; sys.path.insert(0, {tmpdir!r}); import circ_a2_3962",
        ),
        (
            "imp_circ_attr",
            f"import sys; sys.path.insert(0, {tmpdir!r}); import circ_attr_a_3962",
        ),
        ("name_mod", "x_val = 1; x_vla"),
        (
            "name_func",
            "def f():\n counter_value = 1\n return counter_valeu\nf()",
        ),
        (
            "name_self",
            "class C:\n def __init__(self): self.val = 1\n def f(self): return val\nC().f()",
        ),
        ("name_stdlib", "math.sin(1)"),
        ("name_stdlib_close", "mth = 1; math.sin(1)"),
        (
            "name_unbound",
            "def f():\n x_val = 1\n print(x_vla)\n x_vla = 2\nf()",
        ),
        (
            "sub_attr",
            "class SubAttr(AttributeError): pass\nraise SubAttr('sub', name='apend', obj=[])",
        ),
        (
            "imp_loaded_custom",
            "import math; raise ImportError('custom', name='math', name_from='sinx')",
        ),
        (
            "imp_unloaded_custom",
            "raise ImportError('custom', name='math', name_from='sinx')",
        ),
        (
            "modnotfound_custom",
            "import math; raise ModuleNotFoundError('custom', name='math', name_from='sinx')",
        ),
        (
            "excepthook_func_name",
            "import sys\ndef f():\n counter_value = 1\n return counter_valeu\ntry:\n f()\nexcept NameError as e:\n sys.__excepthook__(type(e), e, e.__traceback__)",
        ),
    ]
    for label, code in cli_cases:
        rc, last_line, _ = run_cli(code, tmpdir)
        print(f"CLI {label}: rc={rc} last={last_line}")

    # Notes & chaining & ExceptionGroup in uncaught CLI stderr
    _, _, note_err = run_cli(
        "try:\n [].apend\nexcept AttributeError as e:\n e.add_note('extra note')\n raise",
        tmpdir,
    )
    print(
        "CLI attr_with_note:",
        note_err.splitlines()[-2:],
    )
    _, _, chain_err = run_cli(
        "try:\n [].apend\nexcept AttributeError:\n 1/0",
        tmpdir,
    )
    print(
        "CLI chained_attr:",
        "AttributeError: 'list' object has no attribute 'apend'. Did you mean: 'append'?"
        in chain_err,
        chain_err.splitlines()[-1],
    )
    _, _, group_err = run_cli(
        "try:\n [].apend\nexcept AttributeError as e:\n raise ExceptionGroup('eg', [e])",
        tmpdir,
    )
    print(
        "CLI exc_group_attr:",
        "AttributeError: 'list' object has no attribute 'apend'. Did you mean: 'append'?"
        in group_err,
    )
