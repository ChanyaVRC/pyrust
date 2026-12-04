"""CPython 3.12.3 parity for `ast` / `compile()` residuals (#3798, M47).

1. ``a[*b]`` parses to ``Tuple(elts=[Starred(...)], ctx=Load())``.
2. ``compile(<AST>)`` demands required fields / location attributes and
   validates the tree shape with CPython's wording.
3. ``ast.parse(..., feature_version=...)`` raises version-gated SyntaxErrors.
"""

import ast
import re


def err(fn):
    try:
        r = fn()
    except BaseException as e:
        extra = ""
        if isinstance(e, SyntaxError):
            extra = f" @{e.lineno},{e.offset},{e.end_lineno},{e.end_offset}"
        return re.sub(r" at 0x[0-9A-Fa-f]+", "", f"{type(e).__name__}: {e}{extra}")
    return "OK" if r is None or isinstance(r, ast.AST) else repr(r)


def dump(src, **kw):
    return ast.dump(ast.parse(src, **kw), include_attributes=True)


# ── 1. a[*b] ─────────────────────────────────────────────────────────────────
for src in [
    "a[*b]",
    "a[*b,]",
    "a[1, *b]",
    "a[*b, 1]",
    "a[*b, *c]",
    "a[*b] = 1",
    "del a[*b]",
    "a[*b] += 1",
    "a[*b][*c]",
    "a[ * b ]",
    "a[*(1, 2)]",
]:
    print("slice:", repr(src), dump(src))
    print("unparse:", repr(src), ast.unparse(ast.parse(src)))

print("slice_nodes:", ast.parse("a[*b]").body[0].value.slice.__class__.__name__)
print("slice_ctx:", ast.dump(ast.parse("a[*b]").body[0].value.slice))
print("no_star_unchanged:", ast.dump(ast.parse("a[b]").body[0].value.slice))
print("tuple_unchanged:", ast.dump(ast.parse("a[b, c]").body[0].value.slice))


class C:
    def __getitem__(self, k):
        return k

    def __setitem__(self, k, v):
        print("set", k, v)

    def __delitem__(self, k):
        print("del", k)


c = C()
args = (1, 2)
print("run:", c[*args], c[*args,], c[0, *args], c[*args, 3], c[*args, *args])
c[*args] = 9
del c[*args]
print("compile_roundtrip:", eval(compile(ast.parse("c[*args]", mode="eval"), "s", "eval")))
print("exec_roundtrip:", eval(ast.unparse(ast.parse("c[*args, 5]", mode="eval"))))

# ── 2. compile(AST) required fields ──────────────────────────────────────────
def comp(tree, mode="exec"):
    return err(lambda: compile(tree, "s", mode) and None)


print("pass_nolineno:", comp(ast.Module(body=[ast.Pass()], type_ignores=[])))
print("pass_nocol:", comp(ast.Module(body=[ast.Pass(lineno=1)], type_ignores=[])))
print("pass_ok:", comp(ast.Module(body=[ast.Pass(lineno=1, col_offset=0)], type_ignores=[])))
print(
    "pass_end_optional:",
    comp(ast.Module(body=[ast.Pass(lineno=1, col_offset=0, end_lineno=1, end_col_offset=4)], type_ignores=[])),
)
print("module_no_type_ignores:", comp(ast.Module(body=[])))
print("module_no_body:", comp(ast.Module(type_ignores=[])))
print("expr_nolineno:", comp(ast.Expression(body=ast.Constant(value=1)), "eval"))
print("expr_ok:", comp(ast.Expression(body=ast.Constant(value=1, lineno=1, col_offset=0)), "eval"))
print("interactive:", comp(ast.Interactive(body=[ast.Pass(lineno=1, col_offset=0)]), "single"))
print("expr_stmt_noval:", comp(ast.Module(body=[ast.Expr(lineno=1, col_offset=0)], type_ignores=[])))
print(
    "name_noid:",
    comp(ast.Expression(body=ast.Name(ctx=ast.Load(), lineno=1, col_offset=0)), "eval"),
)
print(
    "name_noctx:",
    comp(ast.Expression(body=ast.Name(id="x", lineno=1, col_offset=0)), "eval"),
)
print(
    "name_badid:",
    comp(ast.Expression(body=ast.Name(id=3, ctx=ast.Load(), lineno=1, col_offset=0)), "eval"),
)
print(
    "const_novalue:",
    comp(ast.Expression(body=ast.Constant(lineno=1, col_offset=0)), "eval"),
)
print(
    "const_badvalue:",
    comp(ast.Expression(body=ast.Constant(value=object(), lineno=1, col_offset=0)), "eval"),
)
print(
    "const_list_value:",
    comp(ast.Expression(body=ast.Constant(value=[1], lineno=1, col_offset=0)), "eval"),
)
print(
    "const_tuple_value:",
    comp(ast.Expression(body=ast.Constant(value=(1, "a", None, 2.5), lineno=1, col_offset=0)), "eval"),
)

# nodes of every located kind
LOC = dict(lineno=1, col_offset=0, end_lineno=1, end_col_offset=1)
name_x = lambda ctx=None: ast.Name(id="x", ctx=ctx or ast.Load(), **LOC)

print(
    "arg_noloc:",
    comp(
        ast.Module(
            body=[
                ast.FunctionDef(
                    name="f",
                    args=ast.arguments(
                        posonlyargs=[], args=[ast.arg(arg="a")], kwonlyargs=[], kw_defaults=[], defaults=[]
                    ),
                    body=[ast.Pass(**LOC)],
                    decorator_list=[],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "arg_ok:",
    comp(
        ast.Module(
            body=[
                ast.FunctionDef(
                    name="f",
                    args=ast.arguments(
                        posonlyargs=[],
                        args=[ast.arg(arg="a", **LOC)],
                        kwonlyargs=[],
                        kw_defaults=[],
                        defaults=[],
                    ),
                    body=[ast.Pass(**LOC)],
                    decorator_list=[],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "arguments_missing_ok:",
    comp(
        ast.Module(
            body=[
                ast.FunctionDef(
                    name="f",
                    args=ast.arguments(),
                    body=[ast.Pass(**LOC)],
                    decorator_list=[],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "keyword_noloc:",
    comp(
        ast.Expression(
            body=ast.Call(
                func=name_x(),
                args=[],
                keywords=[ast.keyword(arg="k", value=name_x())],
                **LOC,
            )
        ),
        "eval",
    ),
)
print(
    "keyword_ok:",
    comp(
        ast.Expression(
            body=ast.Call(
                func=name_x(),
                args=[],
                keywords=[ast.keyword(arg="k", value=name_x(), **LOC)],
                **LOC,
            )
        ),
        "eval",
    ),
)
print(
    "alias_noloc:",
    comp(ast.Module(body=[ast.Import(names=[ast.alias(name="os")], **LOC)], type_ignores=[])),
)
print(
    "alias_ok:",
    comp(ast.Module(body=[ast.Import(names=[ast.alias(name="os", **LOC)], **LOC)], type_ignores=[])),
)
print(
    "alias_noname:",
    comp(ast.Module(body=[ast.Import(names=[ast.alias(**LOC)], **LOC)], type_ignores=[])),
)
print(
    "handler_noloc:",
    comp(
        ast.Module(
            body=[
                ast.Try(
                    body=[ast.Pass(**LOC)],
                    handlers=[ast.ExceptHandler(type=None, name=None, body=[ast.Pass(**LOC)])],
                    orelse=[],
                    finalbody=[],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "handler_ok:",
    comp(
        ast.Module(
            body=[
                ast.Try(
                    body=[ast.Pass(**LOC)],
                    handlers=[ast.ExceptHandler(type=None, name=None, body=[ast.Pass(**LOC)], **LOC)],
                    orelse=[],
                    finalbody=[],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "match_case_ok:",
    comp(
        ast.Module(
            body=[
                ast.Match(
                    subject=name_x(),
                    cases=[
                        ast.match_case(
                            pattern=ast.MatchValue(value=ast.Constant(value=1, **LOC), **LOC),
                            guard=None,
                            body=[ast.Pass(**LOC)],
                        )
                    ],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "pattern_noloc:",
    comp(
        ast.Module(
            body=[
                ast.Match(
                    subject=name_x(),
                    cases=[
                        ast.match_case(
                            pattern=ast.MatchValue(value=ast.Constant(value=1, **LOC)),
                            guard=None,
                            body=[ast.Pass(**LOC)],
                        )
                    ],
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "type_param_noloc:",
    comp(
        ast.Module(
            body=[
                ast.TypeAlias(
                    name=ast.Name(id="X", ctx=ast.Store(), **LOC),
                    type_params=[ast.TypeVar(name="T")],
                    value=ast.Constant(value=1, **LOC),
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)
print(
    "type_param_ok:",
    comp(
        ast.Module(
            body=[
                ast.TypeAlias(
                    name=ast.Name(id="X", ctx=ast.Store(), **LOC),
                    type_params=[ast.TypeVar(name="T", **LOC)],
                    value=ast.Constant(value=1, **LOC),
                    **LOC,
                )
            ],
            type_ignores=[],
        )
    ),
)

# Missing / ill-typed fields of statements and expressions.
bad = {
    "assign_no_targets": ast.Assign(value=ast.Constant(value=1, **LOC), **LOC),
    "assign_no_value": ast.Assign(targets=[name_x(ast.Store())], **LOC),
    "assign_targets_not_list": ast.Assign(targets=name_x(ast.Store()), value=ast.Constant(value=1, **LOC), **LOC),
    "assign_target_wrong_node": ast.Assign(targets=[ast.Pass(**LOC)], value=ast.Constant(value=1, **LOC), **LOC),
    "assign_store_vs_load": ast.Assign(targets=[name_x(ast.Load())], value=ast.Constant(value=1, **LOC), **LOC),
    "assign_empty_targets": ast.Assign(targets=[], value=ast.Constant(value=1, **LOC), **LOC),
    "funcdef_no_name": ast.FunctionDef(
        args=ast.arguments(), body=[ast.Pass(**LOC)], decorator_list=[], **LOC
    ),
    "funcdef_empty_body": ast.FunctionDef(
        name="f", args=ast.arguments(), body=[], decorator_list=[], **LOC
    ),
    "funcdef_noargs": ast.FunctionDef(name="f", body=[ast.Pass(**LOC)], decorator_list=[], **LOC),
    "if_empty_body": ast.If(test=name_x(), body=[], orelse=[], **LOC),
    "while_empty_body": ast.While(test=name_x(), body=[], orelse=[], **LOC),
    "for_empty_body": ast.For(
        target=name_x(ast.Store()), iter=name_x(), body=[], orelse=[], **LOC
    ),
    "try_nothing": ast.Try(body=[ast.Pass(**LOC)], handlers=[], orelse=[], finalbody=[], **LOC),
    "try_orelse_nohandlers": ast.Try(
        body=[ast.Pass(**LOC)], handlers=[], orelse=[ast.Pass(**LOC)], finalbody=[ast.Pass(**LOC)], **LOC
    ),
    "with_no_items": ast.With(items=[], body=[ast.Pass(**LOC)], **LOC),
    "delete_no_targets": ast.Delete(targets=[], **LOC),
    "global_no_names": ast.Global(names=[], **LOC),
    "import_no_names": ast.Import(names=[], **LOC),
    "import_from_level_neg": ast.ImportFrom(
        module="os", names=[ast.alias(name="x", **LOC)], level=-1, **LOC
    ),
    "classdef_empty_body": ast.ClassDef(
        name="C", bases=[], keywords=[], body=[], decorator_list=[], **LOC
    ),
    "expr_stmt_in_expr_slot": ast.Expr(value=ast.Pass(**LOC), **LOC),
}
for k, node in bad.items():
    print(k + ":", comp(ast.Module(body=[node], type_ignores=[])))

badx = {
    "boolop_one_value": ast.BoolOp(op=ast.And(), values=[name_x()], **LOC),
    "boolop_no_values": ast.BoolOp(op=ast.And(), values=[], **LOC),
    "binop_no_op": ast.BinOp(left=name_x(), right=name_x(), **LOC),
    "binop_bad_op": ast.BinOp(left=name_x(), op=ast.And(), right=name_x(), **LOC),
    "unaryop_bad": ast.UnaryOp(op=ast.Add, operand=name_x(), **LOC),
    "lambda_no_args": ast.Lambda(body=name_x(), **LOC),
    "ifexp_missing": ast.IfExp(test=name_x(), body=name_x(), **LOC),
    "dict_len_mismatch": ast.Dict(keys=[name_x()], values=[], **LOC),
    "set_empty": ast.Set(elts=[], **LOC),
    "listcomp_no_generators": ast.ListComp(elt=name_x(), generators=[], **LOC),
    "listcomp_comp_no_iter": ast.ListComp(
        elt=name_x(),
        generators=[ast.comprehension(target=name_x(ast.Store()), ifs=[], is_async=0)],
        **LOC,
    ),
    "listcomp_comp_ok": ast.ListComp(
        elt=name_x(),
        generators=[ast.comprehension(target=name_x(ast.Store()), iter=name_x(), ifs=[], is_async=0)],
        **LOC,
    ),
    "listcomp_target_load": ast.ListComp(
        elt=name_x(),
        generators=[ast.comprehension(target=name_x(ast.Load()), iter=name_x(), ifs=[], is_async=0)],
        **LOC,
    ),
    "compare_mismatch": ast.Compare(left=name_x(), ops=[ast.Lt()], comparators=[], **LOC),
    "compare_empty": ast.Compare(left=name_x(), ops=[], comparators=[], **LOC),
    "call_ok": ast.Call(func=name_x(), args=[], keywords=[], **LOC),
    "call_args_not_list": ast.Call(func=name_x(), args=name_x(), keywords=[], **LOC),
    "attribute_noattr": ast.Attribute(value=name_x(), ctx=ast.Load(), **LOC),
    "attribute_store_in_load": ast.Attribute(value=name_x(), attr="y", ctx=ast.Store(), **LOC),
    "subscript_noslice": ast.Subscript(value=name_x(), ctx=ast.Load(), **LOC),
    "list_store_in_load": ast.List(elts=[], ctx=ast.Store(), **LOC),
    "tuple_ok": ast.Tuple(elts=[name_x()], ctx=ast.Load(), **LOC),
    "fv_nonvalue": ast.JoinedStr(values=[ast.FormattedValue(value=name_x(), conversion=-1, **LOC)], **LOC),
    "slice_ok": ast.Subscript(
        value=name_x(), slice=ast.Slice(lower=name_x(), upper=None, step=None, **LOC), ctx=ast.Load(), **LOC
    ),
    "namedexpr_load_target": ast.NamedExpr(target=name_x(ast.Load()), value=name_x(), **LOC),
    "name_none": ast.Name(id="None", ctx=ast.Load(), **LOC),
    "name_store_true": ast.Name(id="True", ctx=ast.Store(), **LOC),
}
for k, node in badx.items():
    print(k + ":", comp(ast.Expression(body=node), "eval"))

# Wrong node kind where a list / node is expected.
print("body_not_list:", comp(ast.Module(body=ast.Pass(**LOC), type_ignores=[])))
print("body_item_not_node:", comp(ast.Module(body=[1], type_ignores=[])))
print("body_item_expr:", comp(ast.Module(body=[name_x()], type_ignores=[])))
print("expression_body_stmt:", comp(ast.Expression(body=ast.Pass(**LOC)), "eval"))
print("module_in_eval:", comp(ast.Module(body=[], type_ignores=[]), "eval"))
print("expression_in_exec:", comp(ast.Expression(body=name_x()), "exec"))
print("not_ast_in_ast_slot:", comp(ast.Module(body=[ast.Expr(value="x", **LOC)], type_ignores=[])))

# fix_missing_locations / increment_lineno keep working on hand-built trees.
tree = ast.Module(body=[ast.Expr(value=ast.Call(func=ast.Name(id="print", ctx=ast.Load()),
                                                  args=[ast.Constant(value="hi")], keywords=[]))],
                  type_ignores=[])
print("fix_noloc_compile:", comp(tree))
ast.fix_missing_locations(tree)
print("fix_ok_compile:", comp(tree))
exec(compile(tree, "s", "exec"))
ast.increment_lineno(tree, 4)
print("increment:", ast.dump(tree, include_attributes=True))
exec(compile(tree, "s", "exec"))
print("code_filename:", compile(tree, "myfile", "exec").co_filename)

# Subclass of a node class.
class MyPass(ast.Pass):
    pass


print("subclass:", comp(ast.Module(body=[MyPass(lineno=1, col_offset=0)], type_ignores=[])))
print("subclass_noloc:", comp(ast.Module(body=[MyPass()], type_ignores=[])))

# Round-tripped trees compile and behave identically.
for src in ["x = 1\nprint(x + 1)", "def f(a, /, b=2, *c, d, **e):\n    return a", "[i for i in range(3)]"]:
    t = ast.parse(src)
    print("roundtrip:", repr(src), comp(t))

# ── 3. feature_version ───────────────────────────────────────────────────────
GATES = {
    "match": "match x:\n    case 1:\n        pass\n",
    "except_star": "try:\n    pass\nexcept* E:\n    pass\n",
    "type_alias": "type X = int\n",
    "type_params_def": "def f[T](x: T) -> T:\n    return x\n",
    "type_params_class": "class C[T]:\n    pass\n",
    "type_params_alias": "type X[T] = list[T]\n",
    "walrus": "(y := 1)\n",
    "walrus_if": "if x := 1:\n    pass\n",
    "posonly": "def f(a, /, b):\n    pass\n",
    "posonly_lambda": "f = lambda a, /, b: a\n",
    "with_parens": "with (open('a') as f, open('b') as g):\n    pass\n",
    "starred_subscript": "a[*b]\n",
    "starred_index": "def f(*args: *Ts):\n    pass\n",
    "fstring_nested_quote": "f'{x!r}'\n",
    "async_def": "async def f():\n    pass\n",
    "async_with": "async def f():\n    async with a:\n        pass\n",
    "async_for": "async def f():\n    async for x in y:\n        pass\n",
    "await": "async def f():\n    await x\n",
    "matmul": "a @ b\n",
    "matmul_aug": "a @= b\n",
    "underscores": "x = 1_000\n",
    "annotation": "x: int = 1\n",
    "annotation_attr": "a.b: int\n",
    "async_comp": "async def f():\n    return [x async for x in y]\n",
    "decorator_expr": "@a[0].b\ndef f():\n    pass\n",
    "plain": "x = 1\n",
}
VERSIONS = [4, 5, 6, 7, 8, 9, 10, 11, 12, 13, None, (3, 7), (3, 9), (3, 10), (3, 11), (3, 12), (3, 13)]
for name, src in GATES.items():
    for fv in VERSIONS:
        print("fv:", name, fv, err(lambda: ast.parse(src, feature_version=fv)))

# Errors from the gated parse come out identically at every position.
for src in [
    "match x:\n    case 1:\n        pass\n",
    "match x:\n    case [1, 2]:\n        pass\n    case _:\n        pass\n",
    "if 1:\n    match x:\n        case 1:\n            pass\n",
    "try:\n    pass\nexcept* E:\n    pass\nx = 1\n",
    "try:\n    pass\nexcept* E:\n    pass\nelse:\n    pass\n",
    "type X = int; y = 2\n",
    "def f[T, *Ts, **P](): pass\n",
    "class C[T: int, U: (int, str)]: pass\n",
    "x = (y := 2) + 1\n",
    "print(a := 1)\n",
    "[z := 1, z]\n",
    "def f(a, b, /, c, *, d):\n    pass\n",
]:
    for fv in [(3, 7), (3, 8), (3, 9), (3, 10), (3, 11), (3, 12)]:
        print("fvpos:", repr(src), fv, err(lambda: ast.parse(src, feature_version=fv)))

# feature_version of various kinds.
FV_SRC = "match x:\n    case 1:\n        pass\n"
for fv in [
    8, 9, 10, 12, 13, 100, -1, -5, True, False, 0, 3.5, "3", [3, 8], (3,), (3, 8, 1), (2, 7),
    (4, 0), (3, "x"), (3.0, 8), ("3", 8), (3, 8.5), (3, -1), (3, 100), (3, None), {3: 8},
    b"3", 2**70, (3, 2**70), (), (3, True), (3, False), (3, 10), (3, 9),
]:
    print("fvtype:", repr(fv), err(lambda: ast.parse(FV_SRC, feature_version=fv)))

# feature_version works with other parse() modes / keywords.
print("fv_eval:", err(lambda: ast.parse("(y := 1)", mode="eval", feature_version=(3, 7))))
print("fv_eval_ok:", err(lambda: ast.parse("(y := 1)", mode="eval", feature_version=(3, 8))))
print("fv_single:", err(lambda: ast.parse("(y := 1)", mode="single", feature_version=(3, 7))))
print("fv_filename:", err(lambda: ast.parse("(y := 1)", "fname.py", feature_version=(3, 7))))
print("fv_type_comments:", err(lambda: ast.parse("x = 1  # type: int\n", type_comments=True, feature_version=(3, 7))))
print("fv_bytes:", err(lambda: ast.parse(b"(y := 1)", feature_version=(3, 7))))
try:
    ast.parse("x = 1\n(y := 1)\n", "fname.py", feature_version=(3, 7))
except SyntaxError as e:
    print("fv_attrs:", e.msg, e.filename, e.lineno, e.offset, e.end_lineno, e.end_offset, repr(e.text))

# feature_version does not change the tree for code that parses.
for src in ["x = 1\nif x:\n    y = 2\n", "def f(a, b=1, *c, d=2, **e):\n    return a\n", "a[1:2, ::3]\n"]:
    print("fv_same_tree:", ast.dump(ast.parse(src)) == ast.dump(ast.parse(src, feature_version=(3, 7))))

