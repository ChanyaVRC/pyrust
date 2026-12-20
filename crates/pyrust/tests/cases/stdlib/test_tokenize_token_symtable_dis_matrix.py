# Differential CPython 3.12.3 parity matrix for tokenize, token, symtable,
# dis, opcode, and keyword (issue #4270, T11).

import dis, io, keyword, opcode, symtable, token, tokenize


def capture_err(fn, *args, **kwargs):
    try:
        return ("OK", fn(*args, **kwargs))
    except BaseException as exc:
        return ("ERR", type(exc).__name__, str(exc))


def tok_summary(src):
    return [(token.tok_name[t.type], token.tok_name[t.exact_type], t.string, t.start, t.end) for t in tokenize.generate_tokens(io.StringIO(src).readline)]


def sym_flags(s):
    return (
        s.get_name(), s.is_local(), s.is_global(), s.is_declared_global(), s.is_nonlocal(),
        s.is_free(), s.is_referenced(), s.is_assigned(), s.is_parameter(), s.is_imported(),
        s.is_annotated(), s.is_namespace(), len(s.get_namespaces()),
    )


# == 1. tokenize.generate_tokens: PEP 701 f-strings ===========================

FSTRING_CASES = [
    'f"plain {x} end"\n',
    'f"same {f"inner {y}"}"\n',
    'f"deep {f"mid {f"leaf {z}"}"}"\n',
    'f"{d["key"]}"\n',
    'f"{x = }"\n',
    'f"{x = !r:.2f}"\n',
    'f"{x!a:>{w}.{p}f}"\n',
    'f"{x:=10}"\n',
    'f"{(x:=10):=+10}"\n',
    'f"{x!r:=10}"\n',
    'f"{x!=1}"\n',
    'f"{x:}"\n',
    'f"{{escaped}} {a} {{{b}}}"\n',
    'rf"raw\\n{x}"\n',
    'f"\\N{DIGIT ONE} {x}"\n',
    'f"{x:\\N{DIGIT ONE}}"\n',
    'f"""a\n\\N{DIGIT ONE}b"""\n',
    'f"""line1\n{\n    x + 1  # comment inside fstring\n}\nline2"""\n',
    'f"""{x:\n>5\n}"""\n',
    'f"""{x:\n{w}\n}"""\n',
    'f"""{x:\n{w}}"""\n',
]
for idx, src in enumerate(FSTRING_CASES):
    print(f"S1_{idx}:", tok_summary(src))


# == 2. tokenize.generate_tokens: continuations, async/await, comments, NL ====

LAYOUT_CASES = [
    "a = 1 + \\\n    2 + \\\n    3\n",
    "vals = (\n    1,  # first\n    2,\n)\n",
    "async def fetch(x):\n    return await x\n",
    "x = 1  # no trailing newline",
    "# comment only no newline",
    "a = 1\r\nb = 2\r\n",
    "if a:\n    if b:\n        c = 1",
    "if a:\n    x = 1\n\n    # mid comment\n\n    y = 2\nz = 3\n",
    "\x0cif True:\n    pass\n",
    "match cmd:\n    case _:\n        pass\n",
]
for idx, src in enumerate(LAYOUT_CASES):
    print(f"S2_{idx}:", tok_summary(src))


# == 3. tokenize.generate_tokens: TokenError / IndentationError / TabError ====

ERR_CASES = [
    ("unterm_triple_dq", 'x = """unterminated\nline2\n'),
    ("unterm_triple_sq", "x = '''unterminated"),
    ("unterm_single", "x = 'abc\n"),
    ("unterm_fstr", "x = f'abc\n"),
    ("unterm_fstr_triple", "x = f'''abc\ndef\n"),
    ("unclosed_paren", "x = (1 + 2\n"),
    ("unclosed_bracket", "x = [1, 2\n"),
    ("bad_dedent", "if True:\n    x = 1\n  y = 2\n"),
    ("mixed_tabs_spaces", "if True:\n\tx = 1\n        y = 2\n"),
    ("bad_continuation", "x = 1 \\ y\n"),
    ("null_byte", "x = 1\x00\n"),
]
for label, src in ERR_CASES:
    res = capture_err(tok_summary, src)
    print(f"S3_{label}:", res[0], res[1], bool(res[2]) if res[0] == "ERR" else res[1])


# == 4. tokenize.tokenize, detect_encoding, and untokenize ====================

ENC_CASES = [
    ("default", b"x = 1\n"),
    ("utf8_bom", b"\xef\xbb\xbfx = 1\n"),
    ("cookie_l1", b"# coding: latin-1\nx = 1\n"),
    ("cookie_l2", b"#!/usr/bin/env python3\n# -*- coding: cp1252 -*-\nx = 1\n"),
    ("cookie_vim", b"# vim: set fileencoding=utf-8 :\nx = 1\n"),
    ("bom_utf8", b"\xef\xbb\xbf# coding: utf-8\nx = 1\n"),
    ("bom_conflict", b"\xef\xbb\xbf# coding: latin-1\nx = 1\n"),
    ("bad_codec", b"# coding: no-such-encoding-4270\n"),
]
for label, raw in ENC_CASES:
    res = capture_err(tokenize.detect_encoding, io.BytesIO(raw).readline)
    print(f"S4_enc_{label}:", res[0], res[1])

btoks = list(tokenize.tokenize(io.BytesIO(b"# coding: latin-1\nx = '\xe9'\n").readline))
print("S4_bytes_toks:", [(token.tok_name[t.type], t.string, t.start, t.end) for t in btoks])

ROUNDTRIP_CASES = [
    "def f(a, b):\n    # add\n    return a + b\n",
    's = f"a {f"b {x!r:10}"} c"\n',
    's = f"{x = !s:>4} {{ok}}"\n',
    's = f"{x:=10} \\N{DIGIT ONE} tail"\n',
    "x = 1 + \\\n    2\n",
    "a = 1\r\nb = 2\r\n",
    "x = 42  # eof comment",
]
for idx, src in enumerate(ROUNDTRIP_CASES):
    toks = list(tokenize.generate_tokens(io.StringIO(src).readline))
    rt = tokenize.untokenize(toks)
    print(f"S4_rt_{idx}:", rt == src, repr(rt))

print("S4_compat:", repr(tokenize.untokenize([(token.NAME, "x"), (token.OP, "="), (token.NUMBER, "7")])))
print("S4_bytes_rt:", repr(tokenize.untokenize(btoks)))


# == 5. token module metadata & predicates ====================================

KEY_TOKEN_NAMES = [
    "ENDMARKER", "NAME", "NUMBER", "STRING", "NEWLINE", "INDENT", "DEDENT",
    "OP", "AWAIT", "ASYNC", "TYPE_IGNORE", "TYPE_COMMENT", "SOFT_KEYWORD",
    "FSTRING_START", "FSTRING_MIDDLE", "FSTRING_END", "COMMENT", "NL",
    "ERRORTOKEN", "ENCODING", "N_TOKENS", "NT_OFFSET",
]
print("S5_has_key_names:", all(hasattr(token, n) for n in KEY_TOKEN_NAMES))
print("S5_all_subset:", set(KEY_TOKEN_NAMES) <= set(token.__all__))
print("S5_tok_name_roundtrip:", all(token.tok_name[getattr(token, n)] == n for n in KEY_TOKEN_NAMES))
print("S5_tok_name_dense:", all(i in token.tok_name for i in range(token.N_TOKENS)), token.tok_name[token.NT_OFFSET])
print("S5_exact_sample:", [(op, token.tok_name[token.EXACT_TOKEN_TYPES[op]]) for op in ("!", "!=", "->", "...", ":=", "**=", "//=", "@=", "<<=", ">>=")])
print("S5_exact_all_valid:", len(token.EXACT_TOKEN_TYPES), all(token.tok_name[v] in token.__all__ for v in token.EXACT_TOKEN_TYPES.values()))
print("S5_predicates:", token.ISTERMINAL(token.NAME), token.ISTERMINAL(token.FSTRING_START), token.ISTERMINAL(token.NT_OFFSET), token.ISNONTERMINAL(token.NAME), token.ISNONTERMINAL(token.NT_OFFSET), token.ISEOF(token.ENDMARKER), token.ISEOF(token.NAME), token.ISEOF("x"))
print("S5_pred_errs:", capture_err(token.ISTERMINAL, "x")[:2], capture_err(token.ISNONTERMINAL, None)[:2])


# == 6. symtable: nested functions, closures, global/nonlocal =================

CLOSURE_SRC = """
import math
from os import path as osp
mod_x: int = 10
mod_ann_only: str

def outer(p, /, q=mod_x, *args, k=1, **kwargs):
    global g_decl
    g_decl = p + g_impl
    cell_v = q
    def middle():
        def inner():
            nonlocal cell_v
            cell_v += 1
            return p + cell_v + g_decl + g_impl
        return inner
    return middle
"""

st_mod = symtable.symtable(CLOSURE_SRC, "closure.py", "exec")
print("S6_mod:", st_mod.get_type(), st_mod.get_name(), st_mod.is_optimized(), st_mod.is_nested(), st_mod.has_children(), sorted(st_mod.get_identifiers()))
for nm in ("math", "osp", "mod_x", "mod_ann_only", "outer", "g_decl"):
    print(f"S6_mod_sym_{nm}:", sym_flags(st_mod.lookup(nm)))

fn_outer = st_mod.lookup("outer").get_namespace()
fn_middle = fn_outer.lookup("middle").get_namespace()
fn_inner = fn_middle.lookup("inner").get_namespace()
for label, fn_tbl in (("outer", fn_outer), ("middle", fn_middle), ("inner", fn_inner)):
    print(f"S6_{label}:", isinstance(fn_tbl, symtable.Function), fn_tbl.get_type(), fn_tbl.is_optimized(), fn_tbl.is_nested(), fn_tbl.has_children(), "params:", fn_tbl.get_parameters(), "locals:", sorted(fn_tbl.get_locals()), "globals:", sorted(fn_tbl.get_globals()), "nonlocals:", sorted(fn_tbl.get_nonlocals()), "frees:", sorted(fn_tbl.get_frees()))
for nm in ("p", "cell_v", "g_decl", "g_impl"):
    print(f"S6_inner_{nm}:", sym_flags(fn_inner.lookup(nm)))


# == 7. symtable: class scopes, mangling, get_methods, multi-namespace ========

CLASS_SRC = """
class Outer:
    cls_attr = 1
    __secret = 2
    __dunder__ = 3
    f_lam = lambda self: self
    gen = (i for i in range(2))
    class Nested:
        def nm(self):
            return 1
    def method(self, x):
        return self.__secret + x
    def uses_super(self):
        return super()
    def nested_super(self):
        def inner():
            return super()
        return inner
    async def amethod(self):
        return 0

def free_super():
    return super()

def dup():
    return 1

def dup():
    return 2
"""

st_cls = symtable.symtable(CLASS_SRC, "cls.py", "exec")
outer_cls = st_cls.lookup("Outer").get_namespace()
print("S7_cls:", isinstance(outer_cls, symtable.Class), outer_cls.get_type(), outer_cls.is_optimized(), outer_cls.is_nested(), "_Outer__secret" in outer_cls.get_identifiers(), "__dunder__" in outer_cls.get_identifiers(), "methods:", outer_cls.get_methods())
print("S7_super_frees:", sorted(outer_cls.lookup("uses_super").get_namespace().get_frees()))
ns_tbl = outer_cls.lookup("nested_super").get_namespace()
print("S7_nested_super:", sorted(ns_tbl.get_frees()), sorted(ns_tbl.lookup("inner").get_namespace().get_frees()))
fs_tbl = st_cls.lookup("free_super").get_namespace()
print("S7_free_super:", sorted(fs_tbl.get_frees()), "__class__" in fs_tbl.get_globals())

dup_sym = st_cls.lookup("dup")
print("S7_dup_ns_count:", dup_sym.is_namespace(), len(dup_sym.get_namespaces()))
print("S7_dup_get_ns_err:", capture_err(dup_sym.get_namespace)[:2])
print("S7_no_ns_err:", capture_err(outer_cls.lookup("cls_attr").get_namespace)[:2])
print("S7_missing_err:", capture_err(st_cls.lookup, "no_such_name")[:2])


# == 8. symtable: comprehensions, walrus, match, eval/single, PEP 695 =========

COMP_SRC = """
def comp_holder(xs):
    lc = [w := x * 2 for x in xs]
    sc = {a for a in xs}
    dc = {k: k + 1 for k in xs}
    ge = (g for g in xs)
    async def acomp():
        a1 = [u async for u in xs]
        a2 = {v async for v in xs}
        a3 = {k2: v2 async for k2, v2 in xs}
        ag = (g2 async for g2 in xs)
        return a1, a2, a3, ag
    match xs:
        case [head, *tail]:
            pass
    try:
        pass
    except ValueError as err:
        pass
    return w, lc, sc, dc, ge, head, tail, err

type Box[T: int] = list[T]
"""

st_comp = symtable.symtable(COMP_SRC, "comp.py", "exec")
ch_tbl = st_comp.lookup("comp_holder").get_namespace()
print(
    "S8_comp_holder:", "locals:", sorted(ch_tbl.get_locals()),
    "children:", [(c.get_name(), c.get_type(), c.is_nested()) for c in ch_tbl.get_children()],
)
acomp_tbl = ch_tbl.lookup("acomp").get_namespace()
print("S8_acomp:", sorted(acomp_tbl.get_locals()), [(c.get_name(), c.get_type()) for c in acomp_tbl.get_children()])
box_sym = st_comp.lookup("Box")
print("S8_pep695_box:", box_sym.is_local(), box_sym.is_assigned(), len(box_sym.get_namespaces()))

st_eval = symtable.symtable("a + b * c", "<eval>", "eval")
st_single = symtable.symtable("z = 1", "<single>", "single")
print("S8_eval:", st_eval.get_type(), sorted(st_eval.get_identifiers()))
print("S8_single:", st_single.get_type(), sorted(st_single.get_identifiers()))
print("S8_bad_mode:", capture_err(symtable.symtable, "x = 1", "<x>", "invalid")[:2])


# == 9. opcode: stable metadata & stack_effect ================================

STANDARD_OPS = [
    "POP_TOP", "RESUME", "RETURN_VALUE", "RETURN_CONST",
    "LOAD_CONST", "LOAD_NAME", "LOAD_GLOBAL", "LOAD_FAST", "LOAD_DEREF",
    "STORE_NAME", "STORE_GLOBAL", "STORE_FAST", "STORE_DEREF",
    "BINARY_OP", "COMPARE_OP", "CALL", "MAKE_FUNCTION",
    "BUILD_LIST", "BUILD_TUPLE", "BUILD_MAP",
    "FOR_ITER", "JUMP_FORWARD", "JUMP_BACKWARD", "POP_JUMP_IF_FALSE",
]
print("S9_std_ops_present:", all(name in opcode.opmap for name in STANDARD_OPS))
print("S9_opname_roundtrip:", all(opcode.opname[opcode.opmap[n]] == n for n in STANDARD_OPS))
print("S9_has_tables:", opcode.opmap["LOAD_CONST"] in opcode.hasconst, opcode.opmap["LOAD_GLOBAL"] in opcode.hasname, opcode.opmap["LOAD_FAST"] in opcode.haslocal, opcode.opmap["LOAD_DEREF"] in opcode.hasfree, opcode.opmap["COMPARE_OP"] in opcode.hascompare, opcode.opmap["JUMP_FORWARD"] in opcode.hasjrel, opcode.opmap["LOAD_CONST"] in opcode.hasarg, opcode.opmap["POP_TOP"] not in opcode.hasarg)
print("S9_cmp_op:", opcode.cmp_op)
print("S9_is_pseudo:", opcode.is_pseudo(opcode.opmap["POP_TOP"]), opcode.is_pseudo(opcode.MIN_PSEUDO_OPCODE))
print("S9_stack_effect:", opcode.stack_effect(opcode.opmap["POP_TOP"]), opcode.stack_effect(opcode.opmap["LOAD_CONST"], 0), opcode.stack_effect(opcode.opmap["BUILD_LIST"], 3), opcode.stack_effect(opcode.opmap["POP_JUMP_IF_FALSE"], 2, jump=True), opcode.stack_effect(opcode.opmap["POP_JUMP_IF_FALSE"], 2, jump=False))
print("S9_se_errs:", capture_err(opcode.stack_effect, opcode.opmap["LOAD_CONST"])[:2], capture_err(opcode.stack_effect, opcode.opmap["POP_TOP"], 0)[:2], capture_err(opcode.stack_effect, -1)[:2])


# == 10. dis: code_info, show_code, pretty_flags, Instruction, Positions ======

def sample_dis_fn(a, /, b, *args, c=1, **kw):
    acc = a + b + c
    for item in args:
        if item > 0:
            acc += item
    return acc


def closure_maker(base):
    def adder(delta):
        return base + delta
    return adder


def gen_sample(n):
    for i in range(n):
        yield i


async def coro_sample(v):
    return v + 1


info_fn = dis.code_info(sample_dis_fn)
print(
    "S10_code_info:",
    "Name:              sample_dis_fn" in info_fn,
    "Argument count:    2" in info_fn,
    "Positional-only arguments: 1" in info_fn,
    "Kw-only arguments: 1" in info_fn,
    "VARARGS" in info_fn and "VARKEYWORDS" in info_fn and "OPTIMIZED" in info_fn,
)
print("S10_closures:", "Cell variables:" in dis.code_info(closure_maker), "Free variables:" in dis.code_info(closure_maker(5)))
g_obj, c_obj = gen_sample(2), coro_sample(2)
print("S10_gen_coro:", "GENERATOR" in dis.code_info(g_obj), "COROUTINE" in dis.code_info(c_obj))
c_obj.close()

sc_buf = io.StringIO()
dis.show_code(sample_dis_fn, file=sc_buf)
print("S10_show_code_eq:", sc_buf.getvalue() == info_fn + "\n")
print("S10_pretty_flags:", [dis.pretty_flags(f) for f in (0, 3, 67, 128, 0x10000)])
pos = dis.Positions(10, 10, 2, 8)
ins = dis.Instruction("LOAD_CONST", opcode.opmap["LOAD_CONST"], 1, 99, "99", 0, 10, False, pos)
print("S10_ins_fmt:", repr(ins._disassemble()), repr(ins._disassemble(mark_as_current=True)))


# == 11. dis: get_instructions, Bytecode, findlinestarts, raw bytes, distb ====

insns = list(dis.get_instructions(sample_dis_fn))
starts = dict(dis.findlinestarts(sample_dis_fn.__code__))
print(
    "S11_insns_struct:",
    len(insns) > 0, all(isinstance(i, dis.Instruction) for i in insns),
    all(isinstance(i.opname, str) and bool(i.opname) for i in insns),
    all(insns[k].offset < insns[k + 1].offset for k in range(len(insns) - 1)),
    any(i.is_jump_target for i in insns),
    all(i.starts_line == starts.get(i.offset) for i in insns),
)
shifted = list(dis.get_instructions(sample_dis_fn, first_line=500))
delta = 500 - sample_dis_fn.__code__.co_firstlineno
print(
    "S11_first_line:",
    len(shifted) == len(insns),
    all((a.starts_line is None and b.starts_line is None) or (a.starts_line + delta == b.starts_line) for a, b in zip(insns, shifted)),
)
bc = dis.Bytecode(sample_dis_fn)
bc_marked = dis.Bytecode(sample_dis_fn, current_offset=insns[0].offset)
print("S11_bytecode:", bc.codeobj is sample_dis_fn.__code__, bc.info() == info_fn, list(bc) == insns, "-->" not in bc.dis(), bc_marked.dis().count("-->") == 1)

buf_all, buf_d0 = io.StringIO(), io.StringIO()
dis.dis(closure_maker, file=buf_all)
dis.dis(closure_maker, file=buf_d0, depth=0)
print("S11_depth:", "Disassembly of <code object adder" in buf_all.getvalue(), "Disassembly of <code object adder" not in buf_d0.getvalue())

raw_bc = bytes([
    opcode.opmap["LOAD_CONST"], 0, opcode.opmap["POP_JUMP_IF_FALSE"], 2,
    opcode.opmap["LOAD_CONST"], 1, opcode.opmap["JUMP_FORWARD"], 1,
    opcode.opmap["LOAD_CONST"], 2, opcode.opmap["RETURN_VALUE"], 0,
])
print("S11_raw_findlabels:", dis.findlabels(raw_bc))
raw_buf = io.StringIO()
dis.dis(raw_bc, file=raw_buf)
print("S11_raw_dis:", ">>" in raw_buf.getvalue(), "JUMP_FORWARD" in raw_buf.getvalue())

try:
    1 / 0
except ZeroDivisionError as exc:
    tb = exc.__traceback__
bc_tb = dis.Bytecode.from_traceback(tb)
tb_buf = io.StringIO()
dis.distb(tb, file=tb_buf)
ns_exec = {}
exec("try:\n    1 / 0\nexcept ZeroDivisionError as e:\n    saved_exc = e\n", ns_exec)
bc_exec_tb = dis.Bytecode.from_traceback(ns_exec["saved_exc"].__traceback__)
print("S11_tb:", bc_tb.codeobj.co_name, len(list(bc_tb)) > 0, len(tb_buf.getvalue().strip()) > 0, bc_exec_tb.codeobj.co_name, len(list(bc_exec_tb)) > 0)
print("S11_bad_target:", capture_err(dis.dis, 123)[:2], capture_err(dis.Bytecode, 123)[:2])


# == 12. keyword: kwlist, softkwlist, iskeyword, issoftkeyword ================

print("S12_all:", keyword.__all__)
print("S12_kwlist:", len(keyword.kwlist), keyword.kwlist == sorted(keyword.kwlist), keyword.kwlist)
print("S12_softkwlist:", keyword.softkwlist)
print("S12_all_kw_true:", all(keyword.iskeyword(k) and not keyword.issoftkeyword(k) for k in keyword.kwlist))
print("S12_all_soft_true:", all(keyword.issoftkeyword(k) and not keyword.iskeyword(k) for k in keyword.softkwlist))
print("S12_non_kw:", [(w, keyword.iskeyword(w), keyword.issoftkeyword(w)) for w in ("", "DEF", "True ", " match", "print", "self", "async_")])
print("S12_non_str:", [(type(v).__name__, keyword.iskeyword(v), keyword.issoftkeyword(v)) for v in (None, 0, b"def", ("if",), {"if"}, frozenset({"if"}))])
print("S12_unhashable:", capture_err(keyword.iskeyword, [])[:2], capture_err(keyword.issoftkeyword, {})[:2])

orig_kw, orig_soft = list(keyword.kwlist), list(keyword.softkwlist)
keyword.kwlist.append("__fake_kw__")
keyword.softkwlist.append("__fake_soft__")
print("S12_mutation_isolated:", keyword.iskeyword("__fake_kw__"), keyword.issoftkeyword("__fake_soft__"))
keyword.kwlist[:] = orig_kw
keyword.softkwlist[:] = orig_soft
