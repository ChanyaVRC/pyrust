"""Comprehensive CPython 3.12.3 parity tests for native Rust `ast` (#3648)."""

import ast
import types
import warnings

# ── 1. Constants & module surface ────────────────────────────────────────────
print("PyCF_ONLY_AST:", ast.PyCF_ONLY_AST)
print("PyCF_TYPE_COMMENTS:", ast.PyCF_TYPE_COMMENTS)
print("PyCF_ALLOW_TOP_LEVEL_AWAIT:", ast.PyCF_ALLOW_TOP_LEVEL_AWAIT)
print("has___all__:", hasattr(ast, "__all__"))

# ── 2. Class hierarchy, _fields, _attributes, __match_args__, construction ───
print("AST_meta:", ast.AST._fields, ast.AST._attributes, ast.AST.__match_args__)
print(
    "FunctionDef_meta:",
    ast.FunctionDef._fields,
    ast.FunctionDef._attributes,
    ast.FunctionDef.__match_args__,
)
print(
    "TypeAlias_meta:",
    ast.TypeAlias._fields,
    ast.TypeAlias._attributes,
    ast.TypeAlias.__match_args__,
)
print(
    "TypeVar_meta:",
    ast.TypeVar._fields,
    ast.TypeVar._attributes,
    ast.TypeVar.__match_args__,
)
print(
    "ParamSpec_meta:",
    ast.ParamSpec._fields,
    ast.ParamSpec._attributes,
    ast.ParamSpec.__match_args__,
)
print(
    "TypeVarTuple_meta:",
    ast.TypeVarTuple._fields,
    ast.TypeVarTuple._attributes,
    ast.TypeVarTuple.__match_args__,
)
print(
    "MatchMapping_meta:",
    ast.MatchMapping._fields,
    ast.MatchMapping._attributes,
    ast.MatchMapping.__match_args__,
)
print(
    "TryStar_meta:",
    ast.TryStar._fields,
    ast.TryStar._attributes,
    ast.TryStar.__match_args__,
)
print(
    "Constant_meta:",
    ast.Constant._fields,
    ast.Constant._attributes,
    ast.Constant.__match_args__,
)

# Positional & keyword construction
n1 = ast.Name("x", ast.Load())
n2 = ast.Name(id="y", ctx=ast.Store(), lineno=5, col_offset=2, extra_attr="ok")
print("ctor_pos:", n1.id, type(n1.ctx).__name__, n1.end_lineno, n1.end_col_offset)
print("ctor_kw:", n2.id, type(n2.ctx).__name__, n2.lineno, n2.col_offset, n2.extra_attr)

# Too many positional arguments & duplicate positional+keyword arguments
for label, fn in [
    ("too_many_2", lambda: ast.Name("a", ast.Load(), "extra")),
    ("too_many_1", lambda: ast.Expr(ast.Constant(1), "extra")),
    ("too_many_0", lambda: ast.Pass("extra")),
    ("dup_kw", lambda: ast.Name("x", id="y")),
]:
    try:
        fn()
        print(label, "FAIL")
    except TypeError as e:
        print(label, type(e).__name__, str(e))


# Subclassing ast.AST
class CustomNode(ast.AST):
    _fields = ("alpha", "beta")
    _attributes = ("lineno", "col_offset")


cn = CustomNode(10, beta=20, lineno=3, col_offset=4)
print(
    "custom_node:",
    isinstance(cn, ast.AST),
    cn.alpha,
    cn.beta,
    ast.dump(cn),
    ast.dump(cn, include_attributes=True),
)

# Legacy / deprecated compatibility classes & properties
with warnings.catch_warnings():
    warnings.simplefilter("ignore")
    c_num = ast.Num(42)
    c_num_kw = ast.Num(n=43)
    c_str = ast.Str(s="hello")
    c_bytes = ast.Bytes(s=b"abc")
    c_nc = ast.NameConstant(True)
    c_ell = ast.Ellipsis()
    print(
        "legacy_ctors:",
        type(c_num).__name__,
        c_num.value,
        c_num_kw.value,
        c_str.value,
        c_bytes.value,
        c_nc.value,
        c_ell.value is ...,
    )
    print(
        "legacy_isinstance:",
        isinstance(c_num, ast.Num),
        isinstance(c_nc, ast.Num),
        isinstance(c_nc, ast.NameConstant),
        isinstance(c_str, ast.Str),
        isinstance(c_bytes, ast.Bytes),
        isinstance(c_ell, ast.Ellipsis),
    )
    print("const_ns:", c_num.n, c_str.s)
    c_num.n = 99
    c_str.s = "world"
    print("const_ns_set:", c_num.value, c_str.value)
    idx_res = ast.Index(c_num)
    ext_res = ast.ExtSlice([c_num, c_str])
    print("index_extslice:", idx_res is c_num, ast.dump(ext_res))
    t_node = ast.Tuple(elts=[c_num], ctx=ast.Load())
    print("tuple_dims:", len(t_node.dims))
    t_node.dims = [c_num, c_str]
    print("tuple_dims_set:", len(t_node.elts))

# ── 3. parse modes, bytes, feature_version, type_comments, compile roundtrip ─
print("parse_exec:", ast.dump(ast.parse("a = 1\nb = 2", mode="exec")))
print("parse_eval:", ast.dump(ast.parse("1 + 2 * 3", mode="eval")))
print("parse_single:", ast.dump(ast.parse("x = 1", mode="single")))
print("parse_func_type:", ast.dump(ast.parse("(int, *str) -> None", mode="func_type")))
print(
    "parse_bytes_bom:",
    ast.dump(ast.parse(b"\xef\xbb\xbfx = 'ok'\n")),
)
print(
    "parse_bytes_latin1:",
    ast.dump(ast.parse(b"# coding: latin-1\ns = '\xe9'\n")),
)
print(
    "parse_fv_tuple:",
    ast.dump(ast.parse("x = 1", feature_version=(3, 12))),
)
print(
    "parse_fv_int:",
    ast.dump(ast.parse("x = 1", feature_version=12)),
)
try:
    ast.parse("x = 1", feature_version=(2, 7))
except ValueError as e:
    print("bad_major:", type(e).__name__, str(e))

tc_tree = ast.parse(
    "x = 1  # type: int\n"
    "y = 2  # type: ignore[misc]\n"
    "def f(a):\n"
    "    # type: (int) -> int\n"
    "    return a\n",
    type_comments=True,
)
print("type_comments:", ast.dump(tc_tree))

# compile() integration with ast.PyCF_ONLY_AST and AST -> code execution
compiled_ast = compile("res = (3 + 4) * 5", "<ast-test>", "exec", ast.PyCF_ONLY_AST)
print("compile_only_ast:", isinstance(compiled_ast, ast.Module), ast.dump(compiled_ast))
ns = {}
exec(compile(compiled_ast, "<ast-test>", "exec"), ns)
print("compile_exec_res:", ns["res"])

# ── 4. literal_eval ──────────────────────────────────────────────────────────
for expr in [
    "0",
    "-5",
    "+3.5",
    "1+2j",
    "-1-2j",
    "1.5-0.5j",
    "+4j",
    "-4j",
    "'text'",
    "b'raw'",
    "True",
    "False",
    "None",
    "...",
    "()",
    "(1,)",
    "(1, (2, [3, {'k': {4}}]))",
    "[]",
    "{}",
    "set()",
    "  \t  [1, 2, 3]",
]:
    print("le_ok:", expr, "->", repr(ast.literal_eval(expr)))

# Direct AST node inputs to literal_eval
print("le_expr_node:", ast.literal_eval(ast.parse("[1, 2]", mode="eval")))
print("le_const_node:", ast.literal_eval(ast.Constant((1, "a"))))

for bad in [
    "x",
    "1 + 2",
    "True + 1",
    "-True",
    "+False",
    "-(1 + 2j)",
    "1j + 2",
    "f()",
    "set([1])",
    "{**{}}",
    "a.b",
    "[x for x in [1]]",
]:
    try:
        ast.literal_eval(bad)
        print("le_bad: FAIL", bad)
    except ValueError:
        print("le_bad: ValueError", bad)

# ── 5. dump options ──────────────────────────────────────────────────────────
d_tree = ast.parse("def f(x):\n    return x + 1\n")
print("dump_default:", ast.dump(d_tree))
print("dump_no_ann:", ast.dump(d_tree, annotate_fields=False))
print("dump_attrs:", ast.dump(d_tree, include_attributes=True))
print("dump_indent_2:\n" + ast.dump(d_tree, indent=2))
print("dump_indent_tab:\n" + ast.dump(d_tree, indent="\t"))
print("dump_indent_0:\n" + ast.dump(d_tree, indent=0))
try:
    ast.dump(123)
except TypeError as e:
    print("dump_bad:", type(e).__name__, str(e))

# ── 6. iter_fields, iter_child_nodes, walk (generator types & BFS order) ─────
wt = ast.parse("a = b + c * 2")
g_fields = ast.iter_fields(wt.body[0])
g_children = ast.iter_child_nodes(wt.body[0])
g_walk = ast.walk(wt)
print(
    "gen_types:",
    isinstance(g_fields, types.GeneratorType),
    isinstance(g_children, types.GeneratorType),
    isinstance(g_walk, types.GeneratorType),
)
print("fields_list:", [(k, type(v).__name__) for k, v in g_fields])
print("children_list:", [type(x).__name__ for x in g_children])
print("walk_bfs:", [type(x).__name__ for x in g_walk])

# Missing field skipped by iter_fields
partial = ast.Name(id="only_id")
print("partial_fields:", list(ast.iter_fields(partial)))

# ── 7. get_docstring (module, class, def, async def, clean=True/False) ───────
doc_src = '''"""Module line 1.

    Module line 2.
"""

def sync_fn():
    """Sync doc.

    Indented body.
    """
    pass

async def async_fn():
    """Async doc.
        Nested indent.
    """
    return 1

class MyCls:
    """Class doc."""
    pass

def no_doc_int():
    42
'''
dt = ast.parse(doc_src)
print("doc_mod_clean:", repr(ast.get_docstring(dt, clean=True)))
print("doc_mod_raw:", repr(ast.get_docstring(dt, clean=False)))
print("doc_sync:", repr(ast.get_docstring(dt.body[1])))
print("doc_async:", repr(ast.get_docstring(dt.body[2])))
print("doc_cls:", repr(ast.get_docstring(dt.body[3])))
print("doc_none:", ast.get_docstring(dt.body[4]))
try:
    ast.get_docstring(ast.Pass())
except TypeError as e:
    print("doc_err:", type(e).__name__, str(e))

# ── 8. get_source_segment (padded=True/False, UTF-8, CRLF, missing attrs) ────
seg_src = "if cond:\n    def foo(α):\n        return α + 1\n"
st = ast.parse(seg_src)
foo_def = st.body[0].body[0]
ret_node = foo_def.body[0]
print("seg_unpadded:", repr(ast.get_source_segment(seg_src, foo_def, padded=False)))
print("seg_padded:", repr(ast.get_source_segment(seg_src, foo_def, padded=True)))
print("seg_utf8_single:", repr(ast.get_source_segment(seg_src, ret_node)))
crlf_src = "if True:\r\n    x = 1\r\n"
crlf_tree = ast.parse(crlf_src)
print("seg_crlf:", repr(ast.get_source_segment(crlf_src, crlf_tree.body[0])))
print("seg_missing_loc:", ast.get_source_segment("x = 1", ast.Pass()))

# ── 9. copy_location, fix_missing_locations, increment_lineno ────────────────
src_node = ast.parse("x = 1 + 2").body[0]
new_stmt = ast.Pass()
ret_cp = ast.copy_location(new_stmt, src_node)
print(
    "copy_loc:",
    ret_cp is new_stmt,
    new_stmt.lineno,
    new_stmt.col_offset,
    new_stmt.end_lineno,
    new_stmt.end_col_offset,
)

synth_tree = ast.Module(
    body=[
        ast.FunctionDef(
            name="f",
            args=ast.arguments(
                posonlyargs=[],
                args=[],
                vararg=None,
                kwonlyargs=[],
                kw_defaults=[],
                kwarg=None,
                defaults=[],
            ),
            body=[ast.Return(value=ast.Constant(value=7))],
            decorator_list=[],
            type_params=[],
        )
    ],
    type_ignores=[ast.TypeIgnore(lineno=2, tag="")],
)
ast.fix_missing_locations(synth_tree)
fn_node = synth_tree.body[0]
print(
    "fix_loc:",
    fn_node.lineno,
    fn_node.col_offset,
    fn_node.body[0].lineno,
    fn_node.body[0].value.end_lineno,
)
ast.increment_lineno(synth_tree, 5)
print(
    "inc_loc:",
    fn_node.lineno,
    fn_node.end_lineno,
    fn_node.body[0].lineno,
    synth_tree.type_ignores[0].lineno,
)

# ── 10. NodeVisitor & NodeTransformer subclasses ─────────────────────────────
class OpCounter(ast.NodeVisitor):
    def __init__(self):
        self.counts = {}

    def visit_BinOp(self, node):
        k = type(node.op).__name__
        self.counts[k] = self.counts.get(k, 0) + 1
        self.generic_visit(node)

    def visit_Name(self, node):
        self.counts["Name"] = self.counts.get("Name", 0) + 1
        return node.id


oc = OpCounter()
oc.visit(ast.parse("a + b * c - d"))
print("visitor_counts:", sorted(oc.counts.items()))
print("visitor_retval:", oc.visit(ast.Name("hello", ast.Load())))


class ComplexRewriter(ast.NodeTransformer):
    def visit_Pass(self, node):
        # Delete pass statements by returning None
        return None

    def visit_Expr(self, node):
        # Expand `expand_me` into 2 statements!
        if isinstance(node.value, ast.Name) and node.value.id == "expand_me":
            return [
                ast.Assign(
                    targets=[ast.Name(id="a", ctx=ast.Store())],
                    value=ast.Constant(value=1),
                ),
                ast.Assign(
                    targets=[ast.Name(id="b", ctx=ast.Store())],
                    value=ast.Constant(value=2),
                ),
            ]
        return self.generic_visit(node)

    def visit_Constant(self, node):
        if isinstance(node.value, int) and not isinstance(node.value, bool):
            return ast.copy_location(ast.Constant(value=node.value + 10), node)
        return node


rw_tree = ast.parse("pass\nexpand_me\nx = 5\npass\n")
orig_body_list = rw_tree.body
rw_res = ComplexRewriter().visit(rw_tree)
ast.fix_missing_locations(rw_res)
print("transformer_same_list:", rw_res.body is orig_body_list)
print("transformer_unparsed:\n" + ast.unparse(rw_res))

# Transformer deleting a single-node attribute (returning None)
class DropReturnVal(ast.NodeTransformer):
    def visit_Constant(self, node):
        return None


rt = ast.parse("def f():\n    return 1\n")
DropReturnVal().visit(rt)
print("drop_attr:", hasattr(rt.body[0].body[0], "value"))

# ── 11. unparse & _Unparser parity across Python 3.12 constructs ─────────────
UNPARSE_CASES = [
    # Arithmetic, bitwise, boolean, precedence & associativity
    "x = 1 + 2 * 3",
    "y = (1 + 2) * 3",
    "z = 2 ** 3 ** 4",
    "w = (2 ** 3) ** 4",
    "a = -2 ** 3",
    "b = (-2) ** 3",
    "c = a and b or c",
    "d = a and (b or c)",
    "e = not a and b",
    "f = (1 | 2) ^ (3 & 4) << (5 + 6) * 7",
    # Chained comparisons
    "1 < x <= 10 == y != z is not None in s not in t",
    # Ternary
    "a if cond else b if cond2 else c",
    "(a if c1 else b) if c2 else d",
    # Lambda
    "lambda: 42",
    "lambda x, y=1, /, z=2, *args, k=3, **kw: x + y",
    # Walrus
    "if (n := len(xs)) > 0:\n    print(n)",
    "x = (a := 1) + (b := 2)",
    # Comprehensions
    "[x * 2 for x in xs if x > 0 if x < 10]",
    "{x for row in grid for x in row}",
    "{k: v for k, v in items}",
    "sum(x for x in xs)",
    "[x async for x in aiter if x]",
    # F-strings
    "f'hello {name!r:>10}'",
    "f'{val!s}'",
    "f'{val!a}'",
    "f'{val:{width}.{prec}f}'",
    "f'{{literal}} { {1: 2}}'",
    'f"a\'b\\"c"',
    # Match / case (PEP 634)
    """match subject:
    case None | True | False:
        pass
    case 1 | 2 as num:
        pass
    case [first, *rest, last] if first > 0:
        pass
    case {"k": v, **extra}:
        pass
    case Point(0, y=y_val) as pt:
        pass
    case _:
        pass""",
    # Try / except / else / finally & TryStar (PEP 654)
    """try:
    risky()
except ValueError as e:
    handle(e)
except:
    raise
else:
    ok()
finally:
    done()""",
    """try:
    task()
except* ValueError as eg:
    handle(eg)
except* KeyError:
    pass""",
    # With / AsyncWith (multi-item)
    "with a() as x, b() as y:\n    pass",
    "async def run(x):\n    async with ctx1() as a, ctx2():\n        async for item in x:\n            await process(item)",
    # Class with bases, keywords, decorators, PEP 695
    """@dec1
@dec2(1)
class Box[T: int, *Ts, **P](Base, *extra, metaclass=Meta, **kw):
    \"\"\"Box docstring.\"\"\"
    x: int = 1
    (y): str""",
    # PEP 695 TypeAlias & generic FunctionDef
    "type X[T] = list[T]",
    "def f[T: int](x: T) -> T:\n    return x",
    # Yield / yield from
    """def gen():
    yield
    yield 1
    yield (1, 2)
    v = (yield 3)
    yield from other()""",
    # Statements: global, nonlocal, del, assert, raise ... from ..., imports
    "global g1, g2\nnonlocal n1, n2",
    "del a, b.c, d[0]",
    "assert x > 0\nassert y > 0, 'must be positive'",
    "raise\nraise ValueError('bad')\nraise RuntimeError('wrap') from err",
    "import os, sys as s\nfrom ..pkg.sub import a, b as c",
    # Subscripts, slices, int attribute, dicts, tuples
    "a[1]\na[1:2]\na[1:2:3]\na[:]\na[1, 2]\na[()]\n1 .real\n{'a': 1, **d}\n()\n(1,)",
]

for idx, src in enumerate(UNPARSE_CASES):
    t1 = ast.parse(src)
    u1 = ast.unparse(t1)
    u2 = ast._Unparser().visit(t1)
    t2 = ast.parse(u1)
    print(f"UNPARSE {idx} match={u1 == u2} rt={ast.dump(t1) == ast.dump(t2)}:")
    print(u1)

# Special constants in unparse
print("unparse_empty_set:", ast.unparse(ast.Set(elts=[])))
print("unparse_inf:", ast.unparse(ast.Constant(float("inf"))))
print("unparse_nan:", ast.unparse(ast.Constant(float("nan"))))
print("unparse_ellipsis:", ast.unparse(ast.Constant(...)))
print("unparse_const_tuple:", ast.unparse(ast.Constant((1, 2))))
print("unparse_func_type:", ast.unparse(ast.parse("(int, str) -> bool", mode="func_type")))
