"""Deterministic fixed-seed Python 3.12 grammar generator (no stdlib `random`).

Used by `test_ast_dump_grammar_sweep_seeded.py` to produce identical program
streams under CPython 3.12 and PyRust for differential `ast.dump` and `eval`
parity testing.
"""

IDENTS = ("a", "b", "c", "d", "e", "x", "y", "z", "k", "v", "n", "m")
SMALL_INTS = ("0", "1", "2", "3", "5", "7", "13", "42")
NUM_LITS = (
    "0", "1", "2", "7", "42", "1_000", "0x1f", "0o17", "0b1011",
    "0.5", "3.14", "1e3", "2.5e-2", "2j", "1.5j",
)
ARITH_OPS = ("+", "-", "*", "/", "//", "%", "@", "**")
BIT_OPS = ("<<", ">>", "&", "^", "|")
UNARY_OPS = ("+", "-", "~")
CMP_OPS = ("<", "<=", ">", ">=", "==", "!=", "in", "not in")
AUG_OPS = ("+=", "-=", "*=", "/=", "//=", "%=", "**=", "<<=", ">>=", "&=", "^=", "|=", "@=")


class Rng:
    """Pure-Python 32-bit xorshift PRNG (zero stdlib dependencies)."""

    def __init__(self, seed):
        self.state = (seed & 0xFFFFFFFF) or 0x9E3779B9

    def next_u32(self):
        x = self.state
        x = (x ^ ((x << 13) & 0xFFFFFFFF)) & 0xFFFFFFFF
        x = (x ^ (x >> 17)) & 0xFFFFFFFF
        x = (x ^ ((x << 5) & 0xFFFFFFFF)) & 0xFFFFFFFF
        self.state = x
        return x

    def randrange(self, n):
        return self.next_u32() % n

    def choice(self, seq):
        return seq[self.next_u32() % len(seq)]

    def coin(self, num=1, den=2):
        return (self.next_u32() % den) < num

    def sample_unique(self, seq, k):
        pool = list(seq)
        out = []
        for _ in range(k):
            out.append(pool.pop(self.randrange(len(pool))))
        return out


# ── Shared expression builders ───────────────────────────────────────────────

def _arith_expr(rng, depth):
    if depth <= 0:
        if rng.coin(1, 3):
            return rng.choice(UNARY_OPS) + rng.choice(SMALL_INTS + IDENTS[:6])
        return rng.choice(IDENTS[:6] + NUM_LITS[:11])
    kind = rng.randrange(5)
    if kind == 0:
        op = rng.choice(UNARY_OPS)
        sub = _arith_expr(rng, depth - 1)
        return f"{op}({sub})" if rng.coin(1, 2) else f"{op}{sub}"
    if kind == 1:
        # Exercise ** right-associativity and unary precedence (-a ** b vs a ** -b)
        lhs = _arith_expr(rng, depth - 1)
        rhs = _arith_expr(rng, depth - 1)
        if rng.coin(1, 3):
            return f"-{lhs} ** -{rhs}"
        return f"{lhs} ** {rhs}"
    if kind == 2:
        lhs = _arith_expr(rng, depth - 1)
        rhs = _arith_expr(rng, depth - 1)
        return f"{lhs} {rng.choice(ARITH_OPS)} {rhs}"
    if kind == 3:
        lhs = _arith_expr(rng, depth - 1)
        rhs = _arith_expr(rng, depth - 1)
        return f"{lhs} {rng.choice(BIT_OPS)} {rhs}"
    return f"({_arith_expr(rng, depth - 1)})"


def _cmp_term(rng, depth):
    if depth <= 0:
        return rng.choice(IDENTS[:8] + SMALL_INTS)
    k = rng.randrange(4)
    if k == 0:
        return f"({rng.choice(IDENTS[:6])} + {rng.choice(SMALL_INTS)})"
    if k == 1:
        return f"({rng.choice(IDENTS[:4])} := {_cmp_term(rng, depth - 1)})"
    if k == 2:
        return f"(not {_cmp_term(rng, depth - 1)})"
    return rng.choice(IDENTS[:8])


def _disjunction_expr(rng, depth):
    if depth <= 0:
        return rng.choice(IDENTS[:8] + ("True", "False", "None"))
    k = rng.randrange(4)
    if k == 0:
        # Chained comparison
        n_ops = 1 + rng.randrange(3)
        parts = [_cmp_term(rng, depth - 1)]
        for _ in range(n_ops):
            if rng.coin(1, 5):
                op = rng.choice(("is", "is not"))
                parts.append(f"{op} None")
            else:
                op = rng.choice(CMP_OPS)
                parts.append(f"{op} {_cmp_term(rng, depth - 1)}")
        return " ".join(parts)
    if k == 1:
        op = rng.choice(("and", "or"))
        return f"{_disjunction_expr(rng, depth - 1)} {op} {_disjunction_expr(rng, depth - 1)}"
    if k == 2:
        return f"not {_disjunction_expr(rng, depth - 1)}"
    # Parenthesized walrus inside disjunction
    name = rng.choice(IDENTS[6:])
    rhs = _bool_cmp_expr(rng, depth - 1)
    other = _cmp_term(rng, depth - 1)
    return f"({name} := {rhs}) {rng.choice(('and', 'or', '==', '!='))} {other}"


def _bool_cmp_expr(rng, depth):
    if depth <= 0:
        return rng.choice(IDENTS[:8] + ("True", "False", "None"))
    if rng.coin(2, 5):
        # Ternary: then & cond must be disjunctions (or parenthesized); else can chain!
        t = _disjunction_expr(rng, depth - 1)
        c = _disjunction_expr(rng, depth - 1)
        f = _bool_cmp_expr(rng, depth - 1)
        return f"{t} if {c} else {f}"
    return _disjunction_expr(rng, depth)


# ── Batch 1: Arithmetic, bitwise, unary precedence ───────────────────────────

def gen_arith_bitwise(rng, count=80):
    out = []
    for _ in range(count):
        depth = 1 + rng.randrange(3)
        out.append(_arith_expr(rng, depth))
    return out


# ── Batch 2: Boolean, chained comparisons, walrus, ternary ───────────────────

def gen_bool_cmp_walrus_ternary(rng, count=80):
    out = []
    for _ in range(count):
        depth = 1 + rng.randrange(3)
        out.append(_bool_cmp_expr(rng, depth))
    return out


# ── Batch 3: Pure-expression eval batch (safe, deterministic, no sets) ───────

EVAL_VARS = ("a", "b", "c", "d")


def _safe_int_expr(rng, depth):
    if depth <= 0:
        return rng.choice(EVAL_VARS + ("0", "1", "2", "3", "5"))
    k = rng.randrange(7)
    if k == 0:
        return f"({_safe_int_expr(rng, depth - 1)} {rng.choice(('+', '-', '*'))} {_safe_int_expr(rng, depth - 1)})"
    if k == 1:
        lhs = _safe_int_expr(rng, depth - 1)
        rhs = _safe_int_expr(rng, depth - 1)
        op = rng.choice(("//", "%"))
        return f"({lhs} {op} ((abs({rhs}) % 5) + 1))"
    if k == 2:
        lhs = _safe_int_expr(rng, depth - 1)
        op = rng.choice(("&", "^", "|"))
        rhs = _safe_int_expr(rng, depth - 1)
        return f"({lhs} {op} {rhs})"
    if k == 3:
        lhs = _safe_int_expr(rng, depth - 1)
        sh = rng.choice(("0", "1", "2", "3"))
        op = rng.choice(("<<", ">>"))
        return f"((abs({lhs}) % 32) {op} {sh})"
    if k == 4:
        base = _safe_int_expr(rng, depth - 1)
        exp = rng.choice(("0", "1", "2", "3"))
        return f"((({base}) % 7) ** {exp})"
    if k == 5:
        op = rng.choice(("+", "-", "~"))
        return f"({op}({_safe_int_expr(rng, depth - 1)}))"
    c1 = _safe_int_expr(rng, depth - 1)
    c2 = _safe_int_expr(rng, depth - 1)
    t = _safe_int_expr(rng, depth - 1)
    f = _safe_int_expr(rng, depth - 1)
    return f"({t} if ({c1} {rng.choice(('<', '<=', '==', '!=', '>'))} {c2}) else {f})"


def gen_eval_pure_exprs(rng, count=80):
    out = []
    for i in range(count):
        kind = i % 8
        if kind in (0, 1):
            out.append(_safe_int_expr(rng, 2))
        elif kind == 2:
            # Chained comparisons + boolean short-circuit
            e1 = _safe_int_expr(rng, 1)
            e2 = _safe_int_expr(rng, 1)
            e3 = _safe_int_expr(rng, 1)
            op1 = rng.choice(("<", "<=", "!=", ">"))
            op2 = rng.choice(("<=", "<", "==", "!="))
            bop = rng.choice(("and", "or"))
            out.append(f"({e1} {op1} {e2} {op2} {e3}) {bop} ({e1} != {e3})")
        elif kind == 3:
            # Walrus reuse inside pure expression
            e1 = _safe_int_expr(rng, 1)
            e2 = _safe_int_expr(rng, 1)
            out.append(f"((w := {e1}) * 2 + (w if w > 0 else {e2}))")
        elif kind == 4:
            # List / dict comprehension with filter
            m = rng.choice(("1", "2", "3"))
            if rng.coin(1, 2):
                out.append(f"[x * {m} + a for x in xs if x % 2 == {rng.randrange(2)}]")
            else:
                out.append(f"{{x: x * {m} - b for x in xs if x > {rng.randrange(3)}}}")
        elif kind == 5:
            # Lambda invocation with defaults / kwonly
            k1 = rng.choice(("1", "2", "3"))
            k2 = rng.choice(("4", "5", "6"))
            out.append(f"(lambda u, v={k1}, *, w={k2}: u * v + w)({_safe_int_expr(rng, 1)}, w={_safe_int_expr(rng, 1)})")
        elif kind == 6:
            # Slices, starred unpacking literals, dict merge
            st = rng.choice(("", "0", "1", "-2"))
            sp = rng.choice(("", "2", "3", "-1"))
            step = rng.choice(("1", "2", "-1"))
            out.append(f"([*xs[{st}:{sp}:{step}], *ys[:2]], {{**mp, 'n': {_safe_int_expr(rng, 1)}}})")
        else:
            # Deterministic f-string formatting
            e1 = _safe_int_expr(rng, 1)
            conv = rng.choice(("", "!r", "!s", "!a"))
            spec = rng.choice(("", ":>6", ":04d"))
            if spec == ":04d":
                out.append(f"f'v={{({e1}){spec}}}|s={{s{conv}}}'")
            else:
                out.append(f"f'v={{({e1}){conv}{spec}}}|len={{len(xs)}}'")
    return out


# ── Batch 4: Comprehensions & generator expressions ──────────────────────────

def gen_comprehensions(rng, count=70):
    out = []
    for _ in range(count):
        kind = rng.randrange(6)
        if kind == 0:
            # List comp with multi-if and optional walrus
            filt = " if x > 0 if x < 10" if rng.coin(1, 2) else " if (t := x + 1) > 2"
            elt = "x * 2" if rng.coin(1, 2) else "(x if x > 0 else -x)"
            out.append(f"[{elt} for x in xs{filt}]")
        elif kind == 1:
            # Nested multi-for list or set comprehension
            br = ("[", "]") if rng.coin(1, 2) else ("{", "}")
            target = rng.choice(("x", "k, v", "(i, (j, *rest))"))
            it = "row" if target == "x" else "pairs"
            out.append(f"{br[0]}({target.replace('*', '')}) for row in grid if row for {target} in {it}{br[1]}")
        elif kind == 2:
            # Dict comprehension with conditional and walrus
            cond = " if v is not None" if rng.coin(1, 2) else " if (w := v + 1) > 0"
            out.append(f"{{k: (v * 2 if k else 0) for k, v in items{cond}}}")
        elif kind == 3:
            # Generator expression inside call & nested comprehension
            fn = rng.choice(("sum", "tuple", "list", "any", "all"))
            if rng.coin(1, 2):
                out.append(f"{fn}(x + y for x in xs if x for y in ys if y > x)")
            else:
                out.append(f"[[i + j for j in range(i)] for i in xs if i > 0]")
        elif kind == 4:
            # Async comprehension inside async def
            sub = rng.choice((
                "[x async for x in aiter if x > 0]",
                "{k: v async for k, v in apairs}",
                "{x async for row in agrid for x in row}",
                "tuple(x async for x in aiter)",
            ))
            out.append(f"async def f(aiter, apairs, agrid):\n    return {sub}")
        else:
            # Target unpacking in comprehension
            t = rng.choice(("a, b", "[a, *b, c]", "(a, (b, c))"))
            out.append(f"[(a, b) for {t} in seq if a != b]")
    return out


# ── Batch 5: Lambdas, function defs, PEP 695 type params & TypeAlias ─────────

def _param_list(rng, annotated=False):
    names = rng.sample_unique(("p1", "p2", "p3", "p4", "p5", "p6"), 6)
    idx = 0
    parts = []
    has_default = False

    def ann(s):
        return f"{s}: {rng.choice(('int', 'str', 'list[int]', 'T | None'))}" if annotated and rng.coin(1, 2) else s

    # Optional positional-only params
    if rng.coin(1, 2):
        n_pos = 1 + rng.randrange(2)
        for _ in range(n_pos):
            nm = ann(names[idx])
            idx += 1
            if has_default or rng.coin(1, 3):
                parts.append(f"{nm}={rng.choice(SMALL_INTS)}")
                has_default = True
            else:
                parts.append(nm)
        parts.append("/")

    # Regular positional-or-keyword params
    n_reg = rng.randrange(3)
    for _ in range(n_reg):
        nm = ann(names[idx])
        idx += 1
        if has_default or rng.coin(1, 2):
            parts.append(f"{nm}={rng.choice(SMALL_INTS)}")
            has_default = True
        else:
            parts.append(nm)

    # Optional *args or bare * + keyword-only params
    mode = rng.randrange(3)
    if mode == 1:
        parts.append("*" + ann(names[idx]))
        idx += 1
        if rng.coin(1, 2):
            kw = ann(names[idx])
            idx += 1
            parts.append(f"{kw}={rng.choice(SMALL_INTS)}" if rng.coin(1, 2) else kw)
    elif mode == 2:
        parts.append("*")
        kw = ann(names[idx])
        idx += 1
        parts.append(f"{kw}={rng.choice(SMALL_INTS)}" if rng.coin(1, 2) else kw)

    # Optional **kwargs
    if rng.coin(1, 2) and idx < len(names):
        parts.append("**" + ann(names[idx]))
    return ", ".join(parts)


def _type_params(rng):
    choices = ("T", "U: int", "V: (int, str)", "*Ts", "**P")
    picked = rng.sample_unique(choices, 1 + rng.randrange(3))
    return "[" + ", ".join(picked) + "]"


def gen_lambdas_defs_pep695(rng, count=70):
    out = []
    for _ in range(count):
        k = rng.randrange(4)
        if k == 0:
            params = _param_list(rng, annotated=False)
            body = _arith_expr(rng, 1) if rng.coin(1, 2) else "(lambda q: q + 1)(p1)" if "p1" in params else "0"
            out.append(f"lambda {params}: {body}" if params else f"lambda: {body}")
        elif k == 1:
            params = _param_list(rng, annotated=True)
            tp = _type_params(rng) if rng.coin(1, 2) else ""
            ret = f" -> {rng.choice(('int', 'bool', 'None', 'tuple[int, ...]'))}" if rng.coin(1, 2) else ""
            out.append(f"def fn{tp}({params}){ret}:\n    return 1")
        elif k == 2:
            # PEP 695 type alias
            tp = _type_params(rng) if rng.coin(2, 3) else ""
            rhs = rng.choice((
                "list[int] | None",
                "tuple[T, *Ts]" if "*Ts" in tp else "dict[str, int]",
                "Callable[P, int]" if "**P" in tp else "set[str]",
            ))
            out.append(f"type Alias{tp} = {rhs}")
        else:
            # Nested def + lambda with nonlocal/default expressions
            params = _param_list(rng, annotated=True)
            out.append(
                f"def outer({params}):\n"
                f"    f = lambda a=1, /, b=2, *, c=3: a + b + c\n"
                f"    return f"
            )
    return out


# ── Batch 6: PEP 701 f-strings ───────────────────────────────────────────────

def gen_pep701_fstrings(rng, count=70):
    out = []
    for _ in range(count):
        k = rng.randrange(7)
        conv = rng.choice(("", "!r", "!s", "!a"))
        spec = rng.choice(("", ":>8", ":05d", ":{w}.{p}f"))
        v = rng.choice(IDENTS[:6])
        if k == 0:
            # Same-quote nested expressions (PEP 701)
            q = rng.choice(('"', "'"))
            out.append(f"f{q}val={{{v}[{q}key{q}]{conv}}}{q}")
        elif k == 1:
            # Nested f-strings (2-3 levels deep)
            out.append(f'f"outer={{f"mid={{f"in={{{v}{conv}}}"}}":>10}}"')
        elif k == 2:
            # Debug = with spaces, conversion, format spec
            sp1 = rng.choice(("", " "))
            sp2 = rng.choice(("", " "))
            s = spec if spec != ":{w}.{p}f" else ":>6"
            out.append(f'f"{{{v} + 1{sp1}={sp2}{conv}{s}}}"')
        elif k == 3:
            # Dynamic format spec with nested expression (trailing 's' avoids
            # CPython 3.12.3 gh-116738 empty-Constant quirk fixed in 3.12.4+).
            out.append(f'f"{{{v}{conv}:{rng.choice(("<", ">", "^"))}0{{w}}s}}"')
        elif k == 4:
            # Escaped braces, backslashes inside {}, raw/concatenated f-strings
            part = rng.choice((
                'rf"raw\\n{{{v}}}"',
                'fr"\\t{{{{{v}}}}}"',
                f'"pre-" f"{{{v}{conv}}}" \'-post\'',
                f'f"{{chr(10).join([{v}, \'a\\nb\'])}}"',
            ))
            out.append(part)
        elif k == 5:
            # Multiline expression with comment inside PEP 701 f-string
            out.append(f'f"res={{\n    {v} + 1  # inline comment\n}}"')
        else:
            # Dict / comprehension inside f-string
            out.append(f'f"items={{[i * 2 for i in {v} if i > 0]}}|" f"ok={{True!s}}"')
    return out


# ── Batch 7: PEP 634 match / case ────────────────────────────────────────────

def _refutable_pat(rng, depth, used):
    if depth <= 0:
        return rng.choice(("0", "-1", "1 + 2j", "-2 - 3j", "'ok'", "True", "False", "None", "mod.VAL"))
    k = rng.randrange(6)
    if k == 0:
        return rng.choice(("0", "-42", "3 + 4j", "'cmd'", "b'ab'", "None", "True", "a.b.C"))
    if k == 1:
        # Sequence pattern with optional *star
        n1 = _fresh(rng, used)
        n2 = _fresh(rng, used)
        if rng.coin(1, 2):
            return f"[{n1}, *{n2}]"
        return f"({n1}, {_refutable_pat(rng, depth - 1, used)}, {n2})"
    if k == 2:
        # Mapping pattern with optional **rest
        n1 = _fresh(rng, used)
        rest = f", **{_fresh(rng, used)}" if rng.coin(1, 2) else ""
        key = rng.choice(("'k'", "1", "mod.KEY"))
        return f"{{{key}: {n1}{rest}}}"
    if k == 3:
        # Class pattern with positional + unique keyword patterns
        cls = rng.choice(("Point", "pkg.Node", "Box"))
        p1 = _refutable_pat(rng, depth - 1, used)
        n1 = _fresh(rng, used)
        return f"{cls}({p1}, y={n1})"
    if k == 4:
        # OR pattern with zero bindings (always valid & refutable)
        alts = rng.sample_unique(("0", "1", "-1", "'a'", "'b'", "None", "True", "mod.X"), 2 + rng.randrange(2))
        return " | ".join(alts)
    # AS pattern wrapping a refutable pattern
    inner = _refutable_pat(rng, depth - 1, used)
    alias = _fresh(rng, used)
    return f"({inner}) as {alias}"


def _fresh(rng, used):
    for base in ("p", "q", "r", "s", "t", "u", "v", "w", "m", "n"):
        if base not in used:
            used.add(base)
            return base
    name = f"v{len(used)}"
    used.add(name)
    return name


def gen_match_case(rng, count=70):
    out = []
    for _ in range(count):
        subj = rng.choice(("cmd", "a, b", "x, y", "obj.attr"))
        lines = [f"match {subj}:"]
        n_cases = 2 + rng.randrange(3)
        for _ in range(n_cases):
            used = set()
            pat = _refutable_pat(rng, 1 + rng.randrange(2), used)
            if used and rng.coin(1, 2):
                u0 = sorted(used)[0]
                guard = f" if (g := {u0}) is not None" if rng.coin(1, 3) else f" if g := {u0}" if rng.coin(1, 2) else f" if {u0} is not None"
            else:
                guard = ""
            lines.append(f"    case {pat}{guard}:")
            lines.append("        res = 1")
        if rng.coin(2, 3):
            tail = rng.choice(("_", "fallback"))
            lines.append(f"    case {tail}:")
            lines.append("        res = 0")
        out.append("\n".join(lines))
    return out


# ── Batch 8: try / except / except* / else / finally ─────────────────────────

EXC_TYPES = ("ValueError", "TypeError", "KeyError", "RuntimeError", "OSError")


def gen_try_except_star(rng, count=60):
    out = []
    for _ in range(count):
        is_star = rng.coin(1, 2)
        kw = "except*" if is_star else "except"
        lines = ["try:", "    work()"]
        n_handlers = 1 + rng.randrange(3)
        for _ in range(n_handlers):
            if rng.coin(1, 3):
                ts = ", ".join(rng.sample_unique(EXC_TYPES, 2))
                typ = f"({ts})"
            else:
                typ = rng.choice(EXC_TYPES)
            alias = f" as {rng.choice(('e', 'err', 'eg'))}" if rng.coin(2, 3) else ""
            lines.append(f"{kw} {typ}{alias}:")
            body = rng.choice(("pass", "raise", "raise RuntimeError('x') from None", "handle()"))
            lines.append(f"    {body}")
        if not is_star and rng.coin(1, 3):
            lines.append("except:")
            lines.append("    raise")
        if rng.coin(1, 2):
            lines.append("else:")
            lines.append("    ok()")
        if rng.coin(1, 2):
            lines.append("finally:")
            lines.append("    cleanup()")
        out.append("\n".join(lines))
    return out


# ── Batch 9: with, async def/for/with/await, yield/yield from ────────────────

def gen_with_async_yield(rng, count=60):
    out = []
    for _ in range(count):
        k = rng.randrange(4)
        if k == 0:
            # Plain or parenthesized multi-item with
            items = []
            for j in range(1 + rng.randrange(3)):
                tgt = rng.choice(("", f" as w{j}", f" as (u{j}, v{j})"))
                items.append(f"ctx{j}(){tgt}")
            if len(items) > 1 and rng.coin(1, 2):
                trail = "," if rng.coin(1, 2) else ""
                hdr = f"with ({', '.join(items)}{trail}):"
            else:
                hdr = f"with {', '.join(items)}:"
            out.append(f"{hdr}\n    body()")
        elif k == 1:
            # async def with await, async for, async with
            body = ["async def coro(xs, c1, c2):"]
            if rng.coin(1, 2):
                body.append("    val = await fetch(xs)")
            if rng.coin(1, 2):
                body.append("    async for k, v in xs:")
                body.append("        await send(k, v)")
                if rng.coin(1, 2):
                    body.append("    else:")
                    body.append("        pass")
            if rng.coin(1, 2):
                body.append("    async with (c1() as a, c2() as b):")
                body.append("        return await finish(a, b)")
            else:
                body.append("    return await done()")
            out.append("\n".join(body))
        elif k == 2:
            # Generator with yield / yield tuple / yield-in-expr / yield from
            lines = ["def gen(src):"]
            for _ in range(1 + rng.randrange(3)):
                stmt = rng.choice((
                    "yield",
                    "yield a + 1",
                    "yield a, b, c",
                    "got = (yield a)",
                    "res = yield from src",
                    "yield from (i for i in src)",
                ))
                lines.append(f"    {stmt}")
            out.append("\n".join(lines))
        else:
            # Nested with inside async def with parenthesized async with
            out.append(
                "async def run(a, b):\n"
                "    async with a() as x, b() as y:\n"
                "        with (x.lock() as lk,):\n"
                "            await lk.tick()"
            )
    return out


# ── Batch 10: Decorators, classes, slices, unpacking, statements ─────────────

def gen_decorators_class_unpack(rng, count=70):
    out = []
    for _ in range(count):
        k = rng.randrange(5)
        if k == 0:
            # PEP 614 arbitrary decorators on def / async def / class
            decs = rng.sample_unique((
                "@dec",
                "@mod.dec(1, k=2)",
                "@decs[0]",
                "@(fn := make_dec)(x)",
                "@a.b[1:2].c()",
            ), 1 + rng.randrange(3))
            target = rng.choice((
                "def f(x):\n    return x",
                "async def g(x):\n    return await x",
                "class C[T](Base, metaclass=Meta):\n    x = 1",
            ))
            out.append("\n".join(decs) + "\n" + target)
        elif k == 1:
            # Class def with PEP 695, starred bases, keywords, **kw
            tp = _type_params(rng) if rng.coin(1, 2) else ""
            bases = rng.choice((
                "Base",
                "Base, *extra",
                "Base[int], metaclass=Meta, flag=True",
                "*bases, **kw",
            ))
            out.append(f"class Cls{tp}({bases}):\n    attr: int = 1\n    def m(self): pass")
        elif k == 2:
            # Slices and starred subscripts (PEP 646)
            part = rng.choice((
                "arr[:]",
                "arr[1:2:3]",
                "arr[::2, 1:, :5]",
                "arr[*idx, 1:3]",
                "arr[0, *ts, -1]",
                "arr[a + 1 : b - 1 : c]",
            ))
            out.append(part)
        elif k == 3:
            # Unpacking assignments, augassign, annassign, del
            stmt = rng.choice((
                "a, *b, c = seq",
                "[a, (b, *c), d] = rhs",
                "x = y = z = 0",
                f"obj.attr {rng.choice(AUG_OPS)} 1",
                f"arr[0] {rng.choice(AUG_OPS)} x + 1",
                "x: int = 1",
                "(x): str",
                "obj.a: list[int] = [1, 2]",
                "del a, b.c, d[0:2]",
            ))
            out.append(stmt)
        else:
            # Imports, global, nonlocal, assert, while/for else
            stmt = rng.choice((
                "import os, sys as s",
                "from pkg.sub import a, b as c",
                "from ..pkg import (x, y as z,)",
                "from . import *",
                "assert x > 0, 'bad'",
                "def f():\n    global g1, g2\n    x = 1\n    def h():\n        nonlocal x\n        x += 1",
                "for i in xs:\n    if i:\n        break\nelse:\n    done = True",
            ))
            out.append(stmt)
    return out


# ── Batch 11: Moderate-to-deep nesting probes & attribute/span subset ────────

def gen_nesting_probes(rng, count=50):
    out = []
    for i in range(count):
        depth = 10 + (i % 16)  # 10..25: deep enough to stress recursion, fast in debug
        kind = i % 7
        if kind == 0:
            out.append("(" * depth + "a + b" + ")" * depth)
        elif kind == 1:
            out.append(" + ".join(f"x{j}" for j in range(depth)))
        elif kind == 2:
            # Right-nested ternary chain
            s = "z"
            for j in range(depth):
                s = f"v{j} if c{j} else {s}"
            out.append(s)
        elif kind == 3:
            # Nested lambda chain
            out.append("".join(f"lambda x{j}: " for j in range(depth)) + "x0")
        elif kind == 4:
            # Chained attribute / subscript / call
            s = "root"
            for j in range(depth):
                s += (".a", f"[{j}]", f"({j})")[j % 3]
            out.append(s)
        elif kind == 5:
            # Nested list/tuple literals
            out.append("[" * depth + "1" + "]" * depth)
        else:
            # Nested compound statements (if / for / with / try)
            d = 6 + (i % 8)
            lines = []
            for j in range(d):
                ind = "    " * j
                hdr = ("if a:", "for x in xs:", "with ctx():", "try:")[j % 4]
                lines.append(ind + hdr)
            lines.append("    " * d + "pass")
            for j in range(d - 1, -1, -1):
                if j % 4 == 3:
                    lines.append("    " * j + "except Exception:\n" + "    " * (j + 1) + "pass")
            out.append("\n".join(lines))
    return out


# ── Batch 12: Intentionally invalid syntax snippets ──────────────────────────

INVALID_TEMPLATES = (
    "(1 + 2",
    "[1, 2, 3",
    "{'a': 1",
    "(1, 2]",
    "1 + * 2",
    "def 123(): pass",
    "class : pass",
    "if : pass",
    "def f(/): pass",
    "def f(*,): pass",
    "def f(a=1, b): pass",
    "def f(*a, *b): pass",
    "def f(**a, b): pass",
    "def f(x=a := 1): pass",
    "lambda a=1, b: a",
    "lambda: a := 1",
    "1 = x",
    "a + b = 1",
    "a := 1",
    "x = a := 1",
    "def f():\n    return a := 1",
    "def f():\n    yield a := 1",
    "a[x := 1:2]",
    "{a := 1: 2}",
    "f(k=a := 1)",
    "for x in a := 1:\n    pass",
    "assert a := 1",
    "with a := 1:\n    pass",
    "try:\n    pass\nexcept ValueError:\n    pass\nexcept* TypeError:\n    pass",
    "try:\n    pass\nexcept*:\n    pass",
    "f'{}'",
    "f'{1!x}'",
    "f'{a'",
    "if True:\npass",
    "from x import * as y",
    "del 1",
    "a **= b = 1",
    "def f[]: pass",
    "a if b",
    "match x:\n    case 1 | :",
)


def gen_invalid_syntax(rng, count=60):
    out = []
    for i in range(count):
        if i < len(INVALID_TEMPLATES):
            out.append(INVALID_TEMPLATES[i])
        else:
            # Programmatically mutated parser-rejected invalid snippets
            k = rng.randrange(6)
            v = rng.choice(IDENTS[:6])
            w = rng.choice(IDENTS[6:])
            if k == 0:
                out.append(f"({v} + " * (2 + rng.randrange(4)) + "1")
            elif k == 1:
                out.append(f"def fn({v}=1, {w}): pass")
            elif k == 2:
                out.append(f"{v} := {w} + 1")
            elif k == 3:
                out.append(f"{w} = {v} := 1")
            elif k == 4:
                out.append(f"{v}[{w} := 1:2]")
            else:
                out.append(f"f'{{{v}!q}}'")
    return out


def build_all_batches(seed=0x5EED4265):
    """Return ordered list of `(name, snippets)` batches for a fixed seed."""
    rng = Rng(seed)
    return [
        ("01_arith_bitwise", gen_arith_bitwise(rng, 80)),
        ("02_bool_cmp_walrus_ternary", gen_bool_cmp_walrus_ternary(rng, 80)),
        ("03_eval_pure_expr", gen_eval_pure_exprs(rng, 80)),
        ("04_comprehensions_genexpr", gen_comprehensions(rng, 70)),
        ("05_lambdas_defs_pep695", gen_lambdas_defs_pep695(rng, 70)),
        ("06_pep701_fstrings", gen_pep701_fstrings(rng, 70)),
        ("07_pep634_match_case", gen_match_case(rng, 70)),
        ("08_try_except_star", gen_try_except_star(rng, 60)),
        ("09_with_async_yield", gen_with_async_yield(rng, 60)),
        ("10_decorators_class_unpack", gen_decorators_class_unpack(rng, 70)),
        ("11_nesting_probes", gen_nesting_probes(rng, 50)),
        ("12_invalid_syntax", gen_invalid_syntax(rng, 60)),
    ]
