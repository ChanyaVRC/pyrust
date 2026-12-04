# Open (unparenthesised) sequence patterns in `case` clauses (PEP 634):
#   case 1, y:   case x,:   case *rest,:   case a, *mid, b:
import ast
from collections import abc


def f(v):
    match v:
        case 1, y:
            return ("one", y)
        case x, *rest:
            return ("many", x, rest)
        case int(), y:
            return ("int", y)
        case (1 | 2), y:
            return ("or", y)


print(f((1, "x")), f((2, 3, 4)), f(["a"]), f(()))


# --- single-element open sequences need the trailing comma ---
def single(v):
    match v:
        case x,:
            return ("single", x)
        case _:
            return "other"


print(single((5,)), single([6]), single((1, 2)), single(7), single("a"))


def star_only(v):
    match v:
        case *rest,:
            return ("rest", rest)


print(star_only((1, 2, 3)), star_only([]), star_only(range(3)))


# --- star positions ---
def stars(v):
    match v:
        case *init, last:
            return ("init-last", init, last)


print(stars([1, 2, 3]), stars((9,)), stars([]))


def mid(v):
    match v:
        case a, *m, b:
            return (a, m, b)
        case _:
            return None


print(mid([1, 2, 3, 4]), mid([1, 2]), mid([1]))


def wild_star(v):
    match v:
        case 1, *_:
            return "starts with 1"
        case *_, 9:
            return "ends with 9"
        case *_,:
            return "any sequence"


print(wild_star([1, 5]), wild_star([5, 9]), wild_star([5, 6]), wild_star(()))


# --- class / mapping / nested patterns inside open sequences ---
class Point:
    __match_args__ = ("x", "y")

    def __init__(self, x, y):
        self.x = x
        self.y = y


def mixed(v):
    match v:
        case Point(x=1), y:
            return ("pt1", y)
        case Point(a, b), z:
            return ("pt", a, b, z)
        case {"a": x}, y:
            return ("map", x, y)
        case (x, y), [a, b]:
            return ("nested", x, y, a, b)
        case [x, y], z:
            return ("bracket", x, y, z)


print(mixed((Point(1, 2), "s")))
print(mixed((Point(3, 4), "s")))
print(mixed(({"a": 1}, 2)))
print(mixed(((1, 2), [3, 4])))
print(mixed(([1, 2], 3)))


# --- or / as precedence ---
def prec(v):
    match v:
        case 1 | 2, y:
            return ("or-open", y)
        case 3, 4 as x:
            return ("as-second", x)
        case (5, 6) as x, y:
            return ("as-first-tuple", x, y)
        case (7, 8) as x:
            return ("as-whole", x)
        case 9, 10 | 11 as q:
            return ("or-as", q)


print(prec((1, "a")), prec((2, "b")), prec((3, 4)), prec(((5, 6), "z")))
print(prec((7, 8)), prec((9, 11)), prec((9, 12)))


# --- guards ---
def guarded(v):
    match v:
        case x, y if x < y:
            return "ascending"
        case x, y if x > y:
            return "descending"
        case x, y:
            return "equal"


print(guarded((1, 2)), guarded((2, 1)), guarded((3, 3)))


# --- str / bytes / bytearray never match sequence patterns ---
def seq_kinds(v):
    match v:
        case a, b:
            return ("pair", a, b)
        case _:
            return "no"


print(seq_kinds("ab"), seq_kinds(b"ab"), seq_kinds(bytearray(b"ab")))
print(seq_kinds([1, 2]), seq_kinds((1, 2)), seq_kinds(range(2)))


# --- custom collections.abc.Sequence ---
class MySeq(abc.Sequence):
    def __init__(self, *items):
        self.items = items

    def __len__(self):
        return len(self.items)

    def __getitem__(self, i):
        return self.items[i]


print(seq_kinds(MySeq(1, 2)), seq_kinds(MySeq(1, 2, 3)))


# --- evaluation of subject and capture binding ---
match [1, [2, 3]]:
    case a, [b, *c]:
        print(a, b, c)

match (1, 2):
    case 1, 2:
        print("literal pair")

match ("k", None):
    case "k", None:
        print("string/None pair")

match (-1, 1.5, 2 + 3j):
    case -1, 1.5, 2 + 3j:
        print("numeric literals")


# --- ast.dump / ast.unparse parity ---
def dump(src):
    tree = ast.parse(src)
    print(ast.dump(tree.body[0].cases[0].pattern))
    print(ast.unparse(tree).replace("\n", " | "))


for pat in [
    "1, y",
    "x,",
    "*rest,",
    "a, *mid, b",
    "*_,",
    "1 | 2, y",
    "(1 | 2), y",
    "1, 2 as x",
    "(1, 2) as x",
    "(1, 2) as x, y",
    "int(), y",
    "{'a': x}, y",
    "(x, y), [a, b]",
]:
    dump("match v:\n  case " + pat + ": pass")

tree = ast.parse("match v:\n  case x, y if x < y: pass")
case = tree.body[0].cases[0]
print(type(case.pattern).__name__, case.guard is not None)
print(
    ast.dump(
        ast.parse("match v:\n  case 1, y: pass").body[0].cases[0].pattern,
        include_attributes=True,
    )
)


# --- compile-time errors ---
def check(src):
    try:
        compile("match v:\n case " + src + ": pass", "<test>", "exec")
        print("ok:", src)
    except SyntaxError as e:
        print("SyntaxError:", src, "->", e.msg)


for src in [
    "*a, *b",
    "x, *a, y, *b",
    "*_, *_",
    "*_, *a",
    "[*a, *b]",
    "(*a, *b)",
    "*a",
    "(*a)",
    "x, x",
    "1 as x, 2 as x",
    "x, _ as _",
    "a | b, c",
    "a, b | c",
    "(1, 2) as x, y",
    "_ as y, z",
    "x,",
    "1, 2,",
    "*a, b,",
    "1, , 2",
    "1,,",
    "*(a),",
    "x y",
    "x, f'a'",
    "(x), y",
    "[x], *y",
]:
    check(src)

for src in ["match v:\n case 1,\n  pass", "match v:\n case *a,\n  pass"]:
    try:
        compile(src, "<test>", "exec")
        print("ok")
    except SyntaxError as e:
        print("SyntaxError:", e.msg)
