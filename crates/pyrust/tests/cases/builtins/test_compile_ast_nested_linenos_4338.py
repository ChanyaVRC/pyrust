"""compile(ast) keeps the lineno of nested statements, not only top-level ones (#4338)."""

import ast
import sys
import traceback

SRC = '''\
import sys


def ident(fn):
    return fn


def f():
    """doc"""
    y = 2

    assert y == 3


class C:
    z = 1

    @staticmethod
    def g(a):
        if a:
            return 1
        elif a is None:
            return 2
        else:

            raise ValueError("g")

    async def h(self):
        pass


@ident
def deco(): pass


def t():
    try:
        pass
    except ValueError:
        pass
    finally:
        w = 1

        1 / 0
    for i in range(1):
        pass
    else:
        with open(__file__) as fh:
            pass
        while True:

            undefined_name
'''


def run(label, tree):
    code = compile(tree, "<w7b>", "exec")
    ns = {}
    try:
        exec(code, ns)
        for name in ("f", "t"):
            fn = ns[name]
            print(label, name, fn.__code__.co_firstlineno)
            try:
                fn()
            except BaseException as e:
                print(label, name, [fr.lineno for fr in traceback.extract_tb(e.__traceback__)])
        g = ns["C"].g
        print(label, "g", g.__code__.co_firstlineno, ns["C"].h.__code__.co_firstlineno)
        for arg in (1, None, 0):
            try:
                g(arg)
            except ValueError as e:
                print(label, "g", arg, [fr.lineno for fr in traceback.extract_tb(e.__traceback__)])
        print(label, "deco", ns["deco"].__code__.co_firstlineno)
    except BaseException as e:
        print(label, "module", type(e).__name__, [fr.lineno for fr in traceback.extract_tb(e.__traceback__)])


run("parsed", ast.parse(SRC))

# Rewritten statements share one location, as pytest's assertion rewriting does.
tree = ast.parse("def f():\n    y = 2\n\n    assert y == 3\nf()\n")
func = tree.body[0]
assert_node = func.body[1]
raise_stmt = ast.Raise(
    exc=ast.Call(func=ast.Name("AssertionError", ast.Load()), args=[], keywords=[]), cause=None
)
setup = ast.Assign(targets=[ast.Name("tmp", ast.Store())], value=ast.Constant(5))
func.body[1:] = [
    ast.If(test=ast.Constant(True), body=[setup, raise_stmt], orelse=[]),
]
if_stmt = func.body[1]
for node in (if_stmt.body[0], if_stmt.body[1], if_stmt):
    ast.copy_location(node, assert_node)
    ast.fix_missing_locations(node)
ast.fix_missing_locations(tree)
run2 = compile(tree, "<w7b-rewritten>", "exec")
try:
    exec(run2, {})
except AssertionError as e:
    print("rewritten", [fr.lineno for fr in traceback.extract_tb(e.__traceback__)])
