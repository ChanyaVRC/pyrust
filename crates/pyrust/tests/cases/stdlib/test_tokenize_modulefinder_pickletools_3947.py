# CPython 3.12.3 differential parity tests for issue #3947 (U40):
# `tokenize` regex constants & helpers, `modulefinder.ModuleFinder` internals
# and subclass override hooks, and `pickletools` module/descriptor attributes.

import contextlib
import inspect
import io
import modulefinder
import os
import pickle
import pickletools
import re
import sys
import tempfile
import tokenize

# ===========================================================================
# 1. tokenize — regex constants, tables, compiled patterns, and helpers
# ===========================================================================

print("tok_group:", tokenize.group(), tokenize.group("a"), tokenize.group("a", "b", "c"))
print("tok_any:", tokenize.any(), tokenize.any("a", "b"))
print("tok_maybe:", tokenize.maybe(), tokenize.maybe("a", "b"))
try:
    tokenize.group("a", 1)
    print("tok_group_err: UNEXPECTED_OK")
except TypeError as exc:
    print("tok_group_err:", type(exc).__name__)

DETERMINISTIC_TOK_CONSTS = [
    "Whitespace",
    "Comment",
    "Ignore",
    "Name",
    "Hexnumber",
    "Binnumber",
    "Octnumber",
    "Decnumber",
    "Intnumber",
    "Exponent",
    "Pointfloat",
    "Expfloat",
    "Floatnumber",
    "Imagnumber",
    "Number",
    "Single",
    "Double",
    "Single3",
    "Double3",
    "Special",
    "Funny",
    "tabsize",
]
for cname in DETERMINISTIC_TOK_CONSTS:
    print(f"tok_{cname}:", repr(getattr(tokenize, cname)))

# StringPrefix uses set iteration order in CPython; compare canonical prefix set
# and verify exact formula relationships for dependent regexes.
prefixes = tokenize._all_string_prefixes()
print("tok_prefixes:", sorted(prefixes), len(prefixes))
sp_inner = tokenize.StringPrefix[1:-1].split("|")
print("tok_StringPrefix_set_eq:", set(sp_inner) == prefixes and len(sp_inner) == len(prefixes))

sp = tokenize.StringPrefix
print("tok_Triple_eq:", tokenize.Triple == tokenize.group(sp + "'''", sp + '"""'))
print(
    "tok_String_eq:",
    tokenize.String
    == tokenize.group(
        sp + r"'[^\n'\\]*(?:\\.[^\n'\\]*)*'",
        sp + r'"[^\n"\\]*(?:\\.[^\n"\\]*)*"',
    ),
)
print(
    "tok_PlainToken_eq:",
    tokenize.PlainToken
    == tokenize.group(tokenize.Number, tokenize.Funny, tokenize.String, tokenize.Name),
)
print("tok_Token_eq:", tokenize.Token == tokenize.Ignore + tokenize.PlainToken)
print(
    "tok_ContStr_eq:",
    tokenize.ContStr
    == tokenize.group(
        sp + r"'[^\n'\\]*(?:\\.[^\n'\\]*)*" + tokenize.group("'", r"\\\r?\n"),
        sp + r'"[^\n"\\]*(?:\\.[^\n"\\]*)*' + tokenize.group('"', r"\\\r?\n"),
    ),
)
print(
    "tok_PseudoExtras_eq:",
    tokenize.PseudoExtras == tokenize.group(r"\\\r?\n|\Z", tokenize.Comment, tokenize.Triple),
)
print(
    "tok_PseudoToken_eq:",
    tokenize.PseudoToken
    == tokenize.Whitespace
    + tokenize.group(
        tokenize.PseudoExtras,
        tokenize.Number,
        tokenize.Funny,
        tokenize.ContStr,
        tokenize.Name,
    ),
)

print("tok_endpats_len:", len(tokenize.endpats))
print(
    "tok_endpats_samples:",
    tokenize.endpats["'"] == tokenize.Single,
    tokenize.endpats['"'] == tokenize.Double,
    tokenize.endpats["r'''"] == tokenize.Single3,
    tokenize.endpats['FR"""'] == tokenize.Double3,
    sorted(tokenize.endpats.keys())[:6],
)
print("tok_single_quoted:", len(tokenize.single_quoted), sorted(tokenize.single_quoted)[:8])
print("tok_triple_quoted:", len(tokenize.triple_quoted), sorted(tokenize.triple_quoted)[:8])

# cookie_re, blank_re, _compile, _transform_msg
print("tok_cookie_re:", tokenize.cookie_re.pattern, tokenize.cookie_re.flags)
print("tok_blank_re:", tokenize.blank_re.pattern, tokenize.blank_re.flags)
m_cookie = tokenize.cookie_re.match("  # -*- coding: utf-8 -*-")
print("tok_cookie_match:", m_cookie.group(1) if m_cookie else None)
print("tok_blank_match:", bool(tokenize.blank_re.match(b"  # hi\n")), bool(tokenize.blank_re.match(b"x = 1\n")))

c1 = tokenize._compile(tokenize.Number)
c2 = tokenize._compile(tokenize.Number)
print("tok_compile_cached:", c1 is c2, bool(c1.flags & re.UNICODE))
print(
    "tok_number_matches:",
    [bool(c1.fullmatch(s)) for s in ("0xdead_beef", "0b1010", "3.14e-2", "5j", "abc")],
)
pt_re = tokenize._compile(tokenize.PseudoToken)
print(
    "tok_pseudotoken_matches:",
    [pt_re.match(s).group(0) for s in ("  0xff", "  foo_bar", "  +=", "  'hi'")],
)
print(
    "tok_transform_msg:",
    tokenize._transform_msg("unterminated triple-quoted string literal (detected at line 1)"),
    tokenize._transform_msg("other error"),
)

# ===========================================================================
# 2. modulefinder — constants, helpers, ModuleFinder internals & overrides
# ===========================================================================

print(
    "mf_consts:",
    modulefinder._SEARCH_ERROR,
    modulefinder._PY_SOURCE,
    modulefinder._PY_COMPILED,
    modulefinder._C_EXTENSION,
    modulefinder._PKG_DIRECTORY,
    modulefinder._C_BUILTIN,
    modulefinder._PY_FROZEN,
)

EXPECTED_MF_METHODS = [
    "_add_badmodule",
    "_safe_import_hook",
    "add_module",
    "any_missing",
    "any_missing_maybe",
    "determine_parent",
    "ensure_fromlist",
    "find_all_submodules",
    "find_head_package",
    "find_module",
    "import_hook",
    "import_module",
    "load_file",
    "load_module",
    "load_package",
    "load_tail",
    "msg",
    "msgin",
    "msgout",
    "replace_paths_in_code",
    "report",
    "run_script",
    "scan_code",
    "scan_opcodes",
]
print(
    "mf_has_all_methods:",
    all(hasattr(modulefinder.ModuleFinder, m) for m in EXPECTED_MF_METHODS),
)

# msg / msgin / msgout formatting and indent tracking
mf_dbg = modulefinder.ModuleFinder(path=[], debug=4)
buf = io.StringIO()
with contextlib.redirect_stdout(buf):
    mf_dbg.msg(1, "top", "a", 42)
    mf_dbg.msgin(2, "enter", "x")
    mf_dbg.msg(2, "mid")
    mf_dbg.msgout(2, "exit", None)
    mf_dbg.msg(5, "suppressed")
print("mf_msg_out:", repr(buf.getvalue()), mf_dbg.indent)

# scan_opcodes on compiled code
sample_src = (
    "import alpha\n"
    "import beta.gamma\n"
    "import delta.eps as alias_e\n"
    "from zeta import x, y as z\n"
    "from omega import *\n"
    "from . import rel_a\n"
    "from .sub import rel_b, rel_c\n"
    "TOP_CONST = 123\n"
    "def inner_fn():\n"
    "    local_v = 1\n"
    "    global GLOB_V\n"
    "    GLOB_V = 2\n"
    "    import inside_fn_mod\n"
)
sample_co = compile(sample_src, "sample_3947.py", "exec")
op_gen = mf_dbg.scan_opcodes(sample_co)
print("mf_scan_opcodes_isgen:", inspect.isgenerator(op_gen))
print("mf_scan_opcodes:", list(op_gen))

# replace_paths_in_code
mf_rep = modulefinder.ModuleFinder(
    path=[],
    debug=0,
    replace_paths=[(os.path.normpath("/old/root"), "/new/root")],
)
co_orig = compile("x = 1\n", "/old/root/mod.py", "exec")
co_rep = mf_rep.replace_paths_in_code(co_orig)
print("mf_replace_paths:", co_rep.co_filename.replace("\\", "/"))

# Full package/submodule/relative-import/star-import/fromlist/override tests
with tempfile.TemporaryDirectory() as tmpdir:
    pkg_dir = os.path.join(tmpdir, "mypkg")
    subpkg_dir = os.path.join(pkg_dir, "subpkg")
    extra_dir = os.path.join(tmpdir, "extra_pkg_dir")
    os.makedirs(subpkg_dir)
    os.makedirs(extra_dir)

    with open(os.path.join(pkg_dir, "__init__.py"), "w", encoding="utf-8") as f:
        f.write("PKG_VAR = 10\nfrom . import mod_a\n")
    with open(os.path.join(pkg_dir, "mod_a.py"), "w", encoding="utf-8") as f:
        f.write("import sys\nfrom .subpkg import leaf\nA_VAL = 1\n")
    with open(os.path.join(pkg_dir, "mod_b.py"), "w", encoding="utf-8") as f:
        f.write("B_VAL = 2\n")
    with open(os.path.join(subpkg_dir, "__init__.py"), "w", encoding="utf-8") as f:
        f.write("SUB_INIT = 3\n")
    with open(os.path.join(subpkg_dir, "leaf.py"), "w", encoding="utf-8") as f:
        f.write("from .. import mod_b\nLEAF_VAL = 4\n")
    with open(os.path.join(extra_dir, "extra_mod.py"), "w", encoding="utf-8") as f:
        f.write("EXTRA = 99\n")

    star_pkg = os.path.join(tmpdir, "starpkg")
    os.makedirs(star_pkg)
    with open(os.path.join(star_pkg, "__init__.py"), "w", encoding="utf-8") as f:
        f.write("from nonexistent_c_ext_3947 import *\nKNOWN = 1\n")

    script_path = os.path.join(tmpdir, "driver.py")
    with open(script_path, "w", encoding="utf-8") as f:
        f.write(
            "import mypkg\n"
            "from starpkg import KNOWN, unknown_maybe_3947\n"
            "import totally_missing_3947\n"
            "def f():\n"
            "    import nested_missing_3947\n"
        )

    # Direct method exercise: add_module, determine_parent, find_head_package,
    # load_tail, find_all_submodules, ensure_fromlist, find_module, import_module
    mf = modulefinder.ModuleFinder(path=[tmpdir])
    m1 = mf.add_module("synthetic")
    m2 = mf.add_module("synthetic")
    print("mf_add_module_idemp:", m1 is m2, m1.__name__)

    q = mf.import_hook("mypkg")
    print("mf_import_hook_ret:", q.__name__, "mypkg.mod_a" in mf.modules, "mypkg.subpkg.leaf" in mf.modules, "mypkg.mod_b" in mf.modules)

    parent_pkg = mf.determine_parent(mf.modules["mypkg"], level=1)
    parent_leaf_1 = mf.determine_parent(mf.modules["mypkg.subpkg.leaf"], level=1)
    parent_leaf_2 = mf.determine_parent(mf.modules["mypkg.subpkg.leaf"], level=2)
    parent_abs = mf.determine_parent(mf.modules["mypkg.subpkg.leaf"], level=0)
    print(
        "mf_determine_parent:",
        parent_pkg.__name__,
        parent_leaf_1.__name__,
        parent_leaf_2.__name__,
        parent_abs,
    )
    try:
        mf.determine_parent(mf.modules["mypkg.mod_a"], level=5)
        print("mf_rel_too_deep: UNEXPECTED_OK")
    except ImportError as exc:
        print("mf_rel_too_deep:", str(exc))

    all_subs = sorted(mf.find_all_submodules(mf.modules["mypkg"]))
    print("mf_find_all_submodules:", all_subs)

    q_head, tail = mf.find_head_package(None, "mypkg.subpkg.leaf")
    loaded_tail = mf.load_tail(q_head, tail)
    print("mf_head_tail:", q_head.__name__, tail, loaded_tail.__name__)

    # _find_module direct check
    fp, fpath, stuff = modulefinder._find_module("mod_b", [pkg_dir])
    fp.close()
    print("mf__find_module:", os.path.basename(fpath), stuff)

    # run_script + starimport maybe classification + nested function import
    mf2 = modulefinder.ModuleFinder(path=[tmpdir])
    mf2.run_script(script_path)
    missing2, maybe2 = mf2.any_missing_maybe()
    print(
        "mf_run_script_loaded:",
        sorted(k for k in mf2.modules if k in ("__main__", "mypkg", "mypkg.mod_a", "mypkg.mod_b", "mypkg.subpkg", "mypkg.subpkg.leaf", "starpkg", "sys")),
    )
    print("mf_missing_maybe:", missing2, maybe2, mf2.any_missing())

    # load_file
    mf_lf = modulefinder.ModuleFinder(path=[tmpdir])
    mf_lf.load_file(os.path.join(pkg_dir, "mod_b.py"))
    print("mf_load_file:", sorted(mf_lf.modules.keys()), "B_VAL" in mf_lf.modules["mod_b"].globalnames)

    # AddPackagePath & ReplacePackage
    saved_ppm = dict(modulefinder.packagePathMap)
    saved_rpm = dict(modulefinder.replacePackageMap)
    try:
        modulefinder.AddPackagePath("mypkg", extra_dir)
        modulefinder.ReplacePackage("starpkg", "aliased_starpkg")
        mf_pkg = modulefinder.ModuleFinder(path=[tmpdir])
        mf_pkg.import_hook("mypkg.extra_mod")
        mf_pkg.import_hook("starpkg")
        print(
            "mf_pkg_maps:",
            "mypkg.extra_mod" in mf_pkg.modules,
            "aliased_starpkg" in mf_pkg.modules,
        )
    finally:
        modulefinder.packagePathMap.clear()
        modulefinder.packagePathMap.update(saved_ppm)
        modulefinder.replacePackageMap.clear()
        modulefinder.replacePackageMap.update(saved_rpm)

    # Subclass override verification: every hook must dispatch through `self`
    calls = []

    class RecordingFinder(modulefinder.ModuleFinder):
        def add_module(self, fqname):
            calls.append(("add_module", fqname))
            return super().add_module(fqname)

        def find_module(self, name, path, parent=None):
            calls.append(("find_module", name))
            return super().find_module(name, path, parent)

        def load_module(self, fqname, fp, pathname, file_info):
            calls.append(("load_module", fqname))
            return super().load_module(fqname, fp, pathname, file_info)

        def scan_code(self, co, m):
            calls.append(("scan_code", m.__name__))
            return super().scan_code(co, m)

        def scan_opcodes(self, co):
            calls.append(("scan_opcodes", co.co_name))
            return super().scan_opcodes(co)

        def import_hook(self, name, caller=None, fromlist=None, level=-1):
            calls.append(("import_hook", name))
            return super().import_hook(name, caller, fromlist, level)

    rec = RecordingFinder(path=[tmpdir])
    rec.load_file(os.path.join(pkg_dir, "mod_a.py"))
    hook_names_seen = sorted({c[0] for c in calls})
    print("mf_subclass_hooks:", hook_names_seen)
    print("mf_subclass_saw_sys:", ("import_hook", "sys") in calls, ("find_module", "sys") in calls)

# ===========================================================================
# 3. pickletools — constants, readers, descriptors, _genops, _Example
# ===========================================================================

print(
    "pt_consts:",
    pickletools.UP_TO_NEWLINE,
    pickletools.TAKEN_FROM_ARGUMENT1,
    pickletools.TAKEN_FROM_ARGUMENT4,
    pickletools.TAKEN_FROM_ARGUMENT4U,
    pickletools.TAKEN_FROM_ARGUMENT8U,
    pickletools.bytes_types == (bytes, bytearray),
)

print("pt_decode_long:", pickletools.decode_long(b""), pickletools.decode_long(b"\xff\x00"), pickletools.decode_long(b"\x00\xff"))
print("pt_unpack:", pickletools._unpack("<H", b"\x34\x12"))
ex = pickletools._Example(99)
print("pt_example:", ex.value)
print("pt_test_dict_keys:", sorted(pickletools.__test__.keys()), isinstance(pickletools._dis_test, str), isinstance(pickletools._memo_test, str))
print(
    "pt_modules_present:",
    all(hasattr(pickletools, m) for m in ("codecs", "io", "pickle", "re", "sys")),
)

# _genops with yield_end_pos=True vs False, and generator check
sample_pkl = pickle.dumps([1, "hi"], protocol=2)
g1 = pickletools.genops(sample_pkl)
g2 = pickletools._genops(sample_pkl, yield_end_pos=True)
print("pt_genops_isgen:", inspect.isgenerator(g1), inspect.isgenerator(g2))
ops_with_end = [(op.name, arg, pos, end_pos) for op, arg, pos, end_pos in g2]
print("pt_genops_end_pos:", ops_with_end)

# Descriptor __slots__ and all 20 StackObject + 24 ArgumentDescriptor attributes
print("pt_slots:", pickletools.OpcodeInfo.__slots__, pickletools.ArgumentDescriptor.__slots__, pickletools.StackObject.__slots__)
STACK_NAMES = [
    "pyint", "pylong", "pyinteger_or_bool", "pybool", "pyfloat",
    "pybytes_or_str", "pystring", "pybytes", "pybytearray", "pyunicode",
    "pynone", "pytuple", "pylist", "pydict", "pyset", "pyfrozenset",
    "pybuffer", "anyobject", "markobject", "stackslice",
]
print("pt_stacks:", [(n, getattr(pickletools, n).name) for n in STACK_NAMES])

ARG_NAMES = [
    "uint1", "uint2", "int4", "uint4", "uint8",
    "stringnl", "stringnl_noescape", "stringnl_noescape_pair",
    "string1", "string4", "bytes1", "bytes4", "bytes8", "bytearray8",
    "unicodestringnl", "unicodestring1", "unicodestring4", "unicodestring8",
    "decimalnl_short", "decimalnl_long", "floatnl", "float8", "long1", "long4",
]
print("pt_args:", [(n, getattr(pickletools, n).n, getattr(pickletools, n).reader.__name__) for n in ARG_NAMES])
print("pt_code2op_len:", len(pickletools.code2op), len(pickletools.opcodes))
