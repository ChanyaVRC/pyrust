# compile(ast) with non-identifier names (pytest's "@py_builtins"), the Windows
# io._WindowsConsoleIO class, and oversized format() specs (#4331).
import ast
import io
import sys

# --- compile(ast_object) accepts synthetic names; source text still rejects them ---
tree = ast.Module(
    body=[
        ast.Import(names=[ast.alias(name="builtins", asname="@py_builtins")]),
        ast.Assign(
            targets=[ast.Name(id="@pytest_ar", ctx=ast.Store())],
            value=ast.Call(
                func=ast.Attribute(
                    value=ast.Name(id="@py_builtins", ctx=ast.Load()),
                    attr="abs",
                    ctx=ast.Load(),
                ),
                args=[ast.Constant(value=-3)],
                keywords=[],
            ),
        ),
        ast.Global(names=["@g"]),
        ast.Assign(targets=[ast.Name(id="@g", ctx=ast.Store())], value=ast.Constant(value=7)),
    ],
    type_ignores=[],
)
ast.fix_missing_locations(tree)
code = compile(tree, "<t>", "exec")
print(code.co_names)
ns = {}
exec(code, ns)
print(ns["@pytest_ar"], ns["@g"], ns["@py_builtins"].__name__)
print(sorted(k for k in ns if k != "__builtins__"))

expr = ast.Expression(body=ast.Name(id="@x", ctx=ast.Load()))
ast.fix_missing_locations(expr)
print(eval(compile(expr, "<t>", "eval"), {"@x": 5}))

fn = ast.parse("def f(a, *b, c=1, **k):\n    return a, b, c, k\nclass C:\n    attr = 1\nr = f(1)")
for node in ast.walk(fn):
    if isinstance(node, ast.FunctionDef):
        node.name = "@f"
    elif isinstance(node, ast.ClassDef):
        node.name = "@C"
    elif isinstance(node, ast.Name) and node.id == "f":
        node.id = "@f"
    elif isinstance(node, ast.arg) and node.arg == "a":
        node.arg = "@a"
    elif isinstance(node, ast.Name) and node.id == "a":
        node.id = "@a"
ns = {}
exec(compile(fn, "<t>", "exec"), ns)
print(ns["r"], "@f" in ns, "@C" in ns)

# A real identifier that merely looks like the internal spelling is left alone.
plain = ast.parse("__pyrust_synth_4041 = 1")
ns = {}
exec(compile(plain, "<t>", "exec"), ns)
print("__pyrust_synth_4041" in ns)

for text in ("import builtins as @py_builtins", "@py_builtins = 1", "x.@y"):
    try:
        compile(text, "<t>", "exec")
    except SyntaxError as exc:
        print("SyntaxError")

# --- io._WindowsConsoleIO exists on Windows only ---
print(hasattr(io, "_WindowsConsoleIO"), sys.platform == "win32")
if sys.platform == "win32":
    cls = io._WindowsConsoleIO
    print(cls.__module__, cls.__name__, issubclass(cls, io.RawIOBase))
    print(isinstance(io.StringIO(), cls), isinstance(sys.stdout, cls))
    for args in ((), (-1,), (3, "w"), (3, "rz"), (3, "r", True, None, 0)):
        try:
            cls(*args)
        except Exception as exc:
            print(args, type(exc).__name__, exc)


# --- oversized format() specs raise instead of aborting ---
def outcome(label, operation):
    try:
        result = operation()
        print(label, "value", type(result).__name__, len(result))
    except Exception as exc:
        print(label, type(exc).__name__, exc)


outcome("int width 1e12", lambda: format(1, "1000000000000d"))
outcome("int width 20 digits", lambda: format(1, "99999999999999999999d"))
outcome("int width 1e12 zero", lambda: format(1, "01000000000000d"))
outcome("int width 1e12 center", lambda: format(1, "^1000000000000"))
outcome("bigint width 1e12", lambda: format(10**30, "1000000000000d"))
outcome("char width 1e12", lambda: format(65, "1000000000000c"))
outcome("float prec 1e12", lambda: format(1.0, ".1000000000000f"))
outcome("float prec INT_MAX+1", lambda: format(1.0, ".2147483648f"))
outcome("float prec 20 digits", lambda: format(1.0, ".99999999999999999999f"))
outcome("float width 1e12", lambda: format(1.0, "1000000000000.3f"))
outcome("complex prec 1e12", lambda: format(1j, ".1000000000000f"))
outcome("complex width 1e12", lambda: format(1j, "1000000000000"))
outcome("str width 1e12", lambda: format("a", "1000000000000s"))
outcome("str width 1e12 left", lambda: format("a", "<1000000000000"))
outcome("str prec 1e12 ok", lambda: format("a", ".1000000000000"))
outcome("fstring width 1e12", lambda: eval('f"{1:1000000000000d}"'))
outcome("str.format width 1e12", lambda: "{:1000000000000d}".format(1))
