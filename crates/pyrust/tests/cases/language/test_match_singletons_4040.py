# Differential parity test for ChanyaVRC/pyrust#4040:
# PEP 634 singleton patterns (`True`, `False`, `None`) compare by identity (`is`)
# rather than equality (`==`), while numeric literal patterns (`1`, `0`, ...) and
# dotted value patterns compare by equality (`==`).

import ast
from decimal import Decimal
from fractions import Fraction


class EqAll:
    def __eq__(self, other):
        return True


class EqBoom:
    def __eq__(self, other):
        raise RuntimeError("__eq__ must not be called for singleton patterns")


class MyInt(int):
    pass


# --- 1. Issue #4040 exact reproduction ---
def classify_singleton(v):
    match v:
        case True:
            return "T"
        case False:
            return "F"
        case None:
            return "N"
        case _:
            return "other"


assert [
    classify_singleton(1),
    classify_singleton(0),
    classify_singleton(1.0),
    classify_singleton(0.0),
    classify_singleton(True),
    classify_singleton(False),
    classify_singleton(None),
] == ["other", "other", "other", "other", "T", "F", "N"]

# Numeric and custom types equal to 0 / 1 / anything must NOT match singletons
non_singletons = [
    1,
    0,
    -0,
    1.0,
    0.0,
    -0.0,
    1 + 0j,
    0j,
    -0.0j,
    Decimal(1),
    Decimal(0),
    Decimal("1.0"),
    Decimal("0.0"),
    Fraction(1, 1),
    Fraction(0, 1),
    MyInt(1),
    MyInt(0),
    EqAll(),
    EqBoom(),
]
for item in non_singletons:
    assert classify_singleton(item) == "other", f"unexpected match for {item!r}"
print("top-level:", [classify_singleton(x) for x in [True, False, None, 1, 0, 1.0, 0.0]])


# --- 2. Parenthesized singleton patterns ---
def classify_paren(v):
    match v:
        case (True):
            return "T"
        case (False):
            return "F"
        case (None):
            return "N"
        case _:
            return "other"


print("paren:", [classify_paren(x) for x in [True, False, None, 1, 0, EqBoom()]])


# --- 3. Numeric literal patterns STILL match True/False by equality (==) ---
def classify_num(v):
    match v:
        case 1:
            return "one"
        case 0:
            return "zero"
        case _:
            return "other"


assert [classify_num(True), classify_num(False), classify_num(1), classify_num(0), classify_num(None)] == [
    "one",
    "zero",
    "one",
    "zero",
    "other",
]
print("num:", [classify_num(x) for x in [True, False, 1, 0, 1.0, 0.0, None]])


# --- 4. Constant-pool separation: True vs 1 and False vs 0 in the same match ---
def singleton_before_num(v):
    match v:
        case True:
            return "bool-T"
        case 1:
            return "num-1"
        case False:
            return "bool-F"
        case 0:
            return "num-0"
        case _:
            return "other"


def num_before_singleton(v):
    match v:
        case 1:
            return "num-1"
        case True:
            return "bool-T"
        case 0:
            return "num-0"
        case False:
            return "bool-F"
        case _:
            return "other"


print(
    "singleton-before-num:",
    [singleton_before_num(x) for x in [True, 1, 1.0, False, 0, 0.0, Decimal(1), Fraction(0, 1)]],
)
print(
    "num-before-singleton:",
    [num_before_singleton(x) for x in [True, 1, 1.0, False, 0, 0.0]],
)


# --- 5. Dotted value patterns STILL compare by equality (==) ---
class Constants:
    T = True
    F = False
    N = None


def classify_dotted(v):
    match v:
        case Constants.T:
            return "C.T"
        case Constants.F:
            return "C.F"
        case Constants.N:
            return "C.N"
        case _:
            return "other"


print(
    "dotted:",
    [classify_dotted(x) for x in [True, 1, 1.0, False, 0, 0.0, None, EqAll()]],
)


# --- 6. Nested inside sequence patterns ---
def match_seq(v):
    match v:
        case [True, False, None]:
            return "exact3"
        case [True, *rest, None]:
            return ("star", rest)
        case True, False:
            return "open2"
        case _:
            return "other"


print(
    "seq:",
    [
        match_seq([True, False, None]),
        match_seq([1, 0, None]),
        match_seq([True, 0, None]),
        match_seq([1.0, False, None]),
        match_seq([EqBoom(), False, None]),
        match_seq([True, 1, 2, None]),
        match_seq([1, 1, 2, None]),
        match_seq((True, False)),
        match_seq((1, 0)),
    ],
)


# --- 7. Nested inside mapping patterns (values use `is`, keys use dict lookup) ---
def match_map_vals(v):
    match v:
        case {"a": True, "b": False, "c": None}:
            return "matched"
        case {"k": True}:
            return "k-True"
        case _:
            return "other"


print(
    "map-vals:",
    [
        match_map_vals({"a": True, "b": False, "c": None}),
        match_map_vals({"a": 1, "b": False, "c": None}),
        match_map_vals({"a": True, "b": 0, "c": None}),
        match_map_vals({"a": True, "b": False, "c": EqBoom()}),
        match_map_vals({"k": True}),
        match_map_vals({"k": 1}),
        match_map_vals({"k": 1.0}),
        match_map_vals({"k": EqBoom()}),
    ],
)


def match_map_keys(v):
    match v:
        case {True: x}:
            return ("True-key", x)
        case {False: x}:
            return ("False-key", x)
        case {None: x}:
            return ("None-key", x)
        case _:
            return ("other", None)


# Mapping keys perform normal dict lookup (`True` == `1` == `1.0` in dicts).
print(
    "map-keys:",
    [
        match_map_keys({True: "t"}),
        match_map_keys({1: "one"}),
        match_map_keys({1.0: "one-f"}),
        match_map_keys({False: "f"}),
        match_map_keys({0: "zero"}),
        match_map_keys({None: "n"}),
        match_map_keys({"x": 1}),
    ],
)


# --- 8. Nested inside class patterns (positional, keyword, builtin) ---
class Point:
    __match_args__ = ("x", "y")

    def __init__(self, x, y):
        self.x = x
        self.y = y


def match_cls(v):
    match v:
        case Point(True, False):
            return "pos-TF"
        case Point(x=True, y=None):
            return "kw-TN"
        case int(True):
            return "int-True"
        case bool(1):
            return "bool-1"
        case _:
            return "other"


print(
    "cls:",
    [
        match_cls(Point(True, False)),
        match_cls(Point(1, False)),
        match_cls(Point(True, 0)),
        match_cls(Point(EqBoom(), False)),
        match_cls(Point(True, None)),
        match_cls(Point(1, None)),
        match_cls(Point(True, EqBoom())),
        match_cls(True),
        match_cls(1),
        match_cls(False),
        match_cls(0),
    ],
)


# --- 9. OR patterns, AS patterns, and guards ---
def match_or_as_guard(v, allow=True):
    match v:
        case True | False as b if allow:
            return ("bool-allowed", b, type(b).__name__)
        case True | False as b:
            return ("bool-denied", b, type(b).__name__)
        case None as n:
            return ("none", n)
        case 1 | 0 as n:
            return ("int-01", n, type(n).__name__)
        case _:
            return ("other", type(v).__name__)


def match_or_as_singletons_only(v, allow=True):
    match v:
        case True | False as b if allow:
            return ("bool", b)
        case None as n:
            return ("none", n)
        case _:
            return ("other", type(v).__name__)


print(
    "or-as-guard:",
    [
        match_or_as_guard(True, True),
        match_or_as_guard(True, False),
        match_or_as_guard(False, True),
        match_or_as_guard(1, True),
        match_or_as_guard(0, True),
        match_or_as_guard(1.0, True),
        match_or_as_guard(None, True),
        match_or_as_singletons_only(EqBoom(), True),
    ],
)


# --- 10. ast.MatchSingleton AST representation and compile(ast_tree) ---
src = """\
def ast_check(x):
    match x:
        case True:
            return "T"
        case False:
            return "F"
        case None:
            return "N"
        case 1:
            return "1"
        case _:
            return "other"

def ast_check_singletons(x):
    match x:
        case True:
            return "T"
        case False:
            return "F"
        case None:
            return "N"
        case _:
            return "other"
"""
tree = ast.parse(src)
match_node = tree.body[0].body[0]
patterns = [c.pattern for c in match_node.cases]
print("ast-dumps:", [ast.dump(p) for p in patterns])
assert isinstance(patterns[0], ast.MatchSingleton) and patterns[0].value is True
assert isinstance(patterns[1], ast.MatchSingleton) and patterns[1].value is False
assert isinstance(patterns[2], ast.MatchSingleton) and patterns[2].value is None
assert isinstance(patterns[3], ast.MatchValue)

ns = {}
exec(compile(tree, "<ast_match_singletons>", "exec"), ns)
print(
    "ast-exec:",
    [ns["ast_check"](x) for x in [True, False, None, 1, 0, 1.0, 0.0]],
    ns["ast_check_singletons"](EqBoom()),
)
