use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use super::*;
use crate::ast::{
    AssignTarget, Expr, FStringPart as AstFStringPart, Pattern, Stmt, TypeParamBound, TypeParamKind,
};
use crate::lexer::Lexer;
use crate::token::{FStringPart as LexFStringPart, Token};

/// Lex and parse a program using full position tracking (the production script path).
fn parse_program_src(src: &str) -> Result<Vec<Stmt>> {
    let (tokens, linenos, cols, cols_end) = Lexer::new(src)?.into_tokens_with_pos();
    let mut parser = Parser::new_with_pos(tokens, linenos, cols, cols_end);
    Ok(parser.parse_program_with_linenos()?.0)
}

fn parse_eval_src(src: &str) -> Result<Vec<Stmt>> {
    let (tokens, linenos, cols, cols_end) = Lexer::new(src)?.into_tokens_with_pos();
    let mut parser = Parser::new_with_pos(tokens, linenos, cols, cols_end);
    Ok(parser.parse_eval_with_linenos()?.0)
}

fn parse_single_src(src: &str) -> Result<Vec<Stmt>> {
    let ends_with_newline = src.ends_with('\n');
    let (tokens, linenos, cols, cols_end) = Lexer::new(src)?.into_tokens_with_pos();
    let mut parser = Parser::new_with_pos(tokens, linenos, cols, cols_end);
    Ok(parser.parse_single_with_linenos(ends_with_newline)?.0)
}

fn assert_accept_table(cases: &[(&str, &str)]) {
    for &(label, src) in cases {
        if let Err(err) = parse_program_src(src) {
            panic!("case '{label}' unexpectedly failed to parse:\nsource:\n{src}\nerror: {err}");
        }
    }
}

fn assert_reject_table(cases: &[(&str, &str, &str)]) {
    for &(label, src, expected_substr) in cases {
        match parse_program_src(src) {
            Ok(stmts) => panic!(
                "case '{label}' unexpectedly parsed successfully:\nsource:\n{src}\nast: {stmts:?}"
            ),
            Err(err) => {
                let msg = err.to_string();
                assert!(
                    msg.contains(expected_substr),
                    "case '{label}' failed with unexpected error:\nsource:\n{src}\nexpected substring: '{expected_substr}'\nactual error: '{msg}'"
                );
            }
        }
    }
}

// ── Table-driven Python 3.12 grammar accept/reject tests ───────────────────

#[test]
fn pep695_generics_accept_and_reject() {
    assert_accept_table(&[
        ("type alias with bound", "type X[T: int] = list[T]\n"),
        (
            "type alias with constraints, TypeVarTuple, ParamSpec",
            "type Pair[T: (int, str), *Ts, **P] = tuple[T, *Ts]\n",
        ),
        ("type alias trailing comma", "type Alias[T,] = list[T]\n"),
        (
            "generic def with all param kinds",
            "def f[T, *Ts, **P](x: T, *args: *Ts) -> T:\n    return x\n",
        ),
        (
            "generic class with bases and bound",
            "class Box[T: int](Base[T], metaclass=Meta):\n    pass\n",
        ),
        (
            "generic async def",
            "async def fetch[T](x: T) -> T:\n    return x\n",
        ),
        (
            "soft keyword type as variable and call",
            "type = 1\ny = type(x)\nz = type[int]\n",
        ),
        (
            "empty tuple constraint treated as bound",
            "type Degenerate[T: ()] = T\n",
        ),
    ]);

    assert_reject_table(&[
        (
            "empty type alias params",
            "type X[] = int\n",
            "invalid syntax",
        ),
        (
            "empty def type params",
            "def f[]():\n    pass\n",
            "invalid syntax",
        ),
        (
            "empty class type params",
            "class C[]:\n    pass\n",
            "invalid syntax",
        ),
        (
            "bound on ParamSpec",
            "def f[**P: int]():\n    pass\n",
            "cannot use bound with ParamSpec",
        ),
        (
            "constraints on ParamSpec",
            "def f[**P: (int, str)]():\n    pass\n",
            "cannot use constraints with ParamSpec",
        ),
        (
            "bound on TypeVarTuple",
            "def f[*Ts: int]():\n    pass\n",
            "cannot use bound with TypeVarTuple",
        ),
        (
            "constraints on TypeVarTuple",
            "def f[*Ts: (int, str)]():\n    pass\n",
            "cannot use constraints with TypeVarTuple",
        ),
        (
            "duplicate type parameter",
            "def f[T, T](x: T):\n    pass\n",
            "duplicate type parameter 'T'",
        ),
        (
            "unclosed type param bracket",
            "def f[T(x):\n    pass\n",
            "'[' was never closed",
        ),
    ]);

    // Spot-check AST shape for a PEP 695 type alias.
    let stmts = parse_program_src("type Map[K: (str, bytes), V: int, *Ts, **P] = dict[K, V]\n")
        .expect("parse failed");
    assert_eq!(stmts.len(), 1);
    match &stmts[0] {
        Stmt::TypeAlias {
            name, type_params, ..
        } => {
            assert_eq!(name.as_str(), "Map");
            assert_eq!(type_params.len(), 4);
            assert_eq!(type_params[0].kind, TypeParamKind::TypeVar);
            assert!(matches!(
                type_params[0].bound,
                Some(TypeParamBound::Constraints(ref c)) if c.len() == 2
            ));
            assert_eq!(type_params[1].kind, TypeParamKind::TypeVar);
            assert!(matches!(
                type_params[1].bound,
                Some(TypeParamBound::Bound(_))
            ));
            assert_eq!(type_params[2].kind, TypeParamKind::TypeVarTuple);
            assert_eq!(type_params[3].kind, TypeParamKind::ParamSpec);
        }
        other => panic!("expected Stmt::TypeAlias, got {other:?}"),
    }
}

#[test]
fn pep701_fstrings_accept_and_reject() {
    assert_accept_table(&[
        ("same-quote nested f-string", "s = f\"{f\"{\"a\"}\"}\"\n"),
        (
            "multiline f-string expr with comment",
            "s = f\"\"\"{1 + # comment }\n 2}\"\"\"\n",
        ),
        (
            "backslash inside f-string expr",
            "s = f\"{'\\n'.join(['a', 'b'])}\"\n",
        ),
        (
            "format spec with nested dynamic width and precision",
            "s = f\"{val:>{width}.{prec}f}\"\n",
        ),
        (
            "debug specifier with conversion and format spec",
            "s = f\"{x + 1 = !r:>10}\"\n",
        ),
        (
            "adjacent str and f-string concatenation",
            "s = 'hello ' f'{name}' '!'\n",
        ),
        ("nested format spec at depth 2", "s = f\"{1:{2:{3}}}\"\n"),
    ]);

    assert_reject_table(&[
        (
            "empty f-string field",
            "s = f\"{}\"\n",
            "valid expression required",
        ),
        (
            "unclosed f-string field before closing quote",
            "s = f\"{1\"\n",
            "expecting '}'",
        ),
        (
            "unclosed f-string field at EOF",
            "s = f\"{1",
            "'{' was never closed",
        ),
        (
            "nested format spec depth 3",
            "s = f\"{1:{2:{3:{4}}}}\"\n",
            "nested too deeply",
        ),
        (
            "invalid conversion char",
            "s = f\"{x!z}\"\n",
            "invalid conversion character",
        ),
        (
            "starred expr in f-string",
            "s = f\"{*a}\"\n",
            "can't use starred expression here",
        ),
        (
            "mix bytes and f-string",
            "s = b'a' f'{x}'\n",
            "cannot mix bytes and nonbytes literals",
        ),
        (
            "missing comma in f-string tuple",
            "s = f\"{(1 2)}\"\n",
            "Perhaps you forgot a comma?",
        ),
    ]);

    // Verify adjacent string + f-string folds into a single Expr::FString.
    let stmts = parse_program_src("s = 'pre' f'{x}' 'post'\n").expect("parse failed");
    match &stmts[0] {
        Stmt::Assign(_, Expr::FString(parts)) => {
            assert_eq!(parts.len(), 3);
            assert!(matches!(&parts[0], AstFStringPart::Literal(s) if s == "pre"));
            assert!(matches!(&parts[1], AstFStringPart::Expr { .. }));
            assert!(matches!(&parts[2], AstFStringPart::Literal(s) if s == "post"));
        }
        other => panic!("expected FString assignment, got {other:?}"),
    }
}

#[test]
fn pep634_match_case_accept_and_reject() {
    assert_accept_table(&[
        (
            "soft keywords match and case as variable names",
            "match = 1\ncase = 2\nres = match + case\nmatch(case)\n",
        ),
        (
            "sequence, star, wildcard, and open sequence patterns",
            "\
match seq:
    case [a, *rest, b]:
        pass
    case 1, *_, 2:
        pass
    case ():
        pass
    case _:
        pass
",
        ),
        (
            "mapping, class, dotted value, OR, AS, signed complex, guard",
            "\
match obj:
    case {'k': v, **rest}:
        pass
    case Point(x, y=0) | mod.Point(x, y=1) as pt if x > 0:
        pass
    case Color.RED:
        pass
    case -1 + 2j:
        pass
    case True | False | None:
        pass
",
        ),
    ]);

    assert_reject_table(&[
        (
            "multiple starred names in sequence pattern",
            "match x:\n    case [*a, *b]:\n        pass\n",
            "multiple starred names in sequence pattern",
        ),
        (
            "bare starred pattern without comma",
            "match x:\n    case *a:\n        pass\n",
            "invalid syntax",
        ),
        (
            "duplicate capture name in pattern",
            "match x:\n    case [a, a]:\n        pass\n",
            "multiple assignments to name 'a' in pattern",
        ),
        (
            "underscore as AS target",
            "match x:\n    case 1 as _:\n        pass\n",
            "cannot use '_' as a target",
        ),
        (
            "duplicate numeric mapping keys (1 vs 1.0)",
            "match x:\n    case {1: a, 1.0: b}:\n        pass\n",
            "mapping pattern checks duplicate key",
        ),
        (
            "duplicate numeric mapping keys (True vs 1)",
            "match x:\n    case {True: a, 1: b}:\n        pass\n",
            "mapping pattern checks duplicate key",
        ),
        (
            "repeated keyword in class pattern",
            "match x:\n    case C(a=1, a=2):\n        pass\n",
            "attribute name repeated in class pattern: a",
        ),
        (
            "positional after keyword in class pattern",
            "match x:\n    case C(a=1, 2):\n        pass\n",
            "positional patterns follow keyword patterns",
        ),
        (
            "f-string literal in pattern",
            "match x:\n    case f'{y}':\n        pass\n",
            "patterns may only match literals and attribute lookups",
        ),
        (
            "match missing indented block",
            "match x:\npass\n",
            "expected an indented block after 'match' statement",
        ),
        (
            "match with non-case statement inside block",
            "match x:\n    pass\n",
            "invalid syntax",
        ),
        (
            "complex pattern with imaginary left operand",
            "match x:\n    case 1j + 2j:\n        pass\n",
            "real number required in complex literal",
        ),
        (
            "complex pattern with real right operand",
            "match x:\n    case 1 + 2:\n        pass\n",
            "imaginary number required in complex literal",
        ),
    ]);

    // Spot-check AST for OR + AS + guard.
    let stmts = parse_program_src("match v:\n    case (1 | 2) as n if n > 0:\n        pass\n")
        .expect("parse failed");
    match &stmts[0] {
        Stmt::Match { arms, .. } => {
            assert_eq!(arms.len(), 1);
            assert!(arms[0].guard.is_some());
            assert!(matches!(
                &arms[0].pattern,
                Pattern::As { name, .. } if name.as_str() == "n"
            ));
        }
        other => panic!("expected Stmt::Match, got {other:?}"),
    }
}

#[test]
fn pep654_try_except_star_accept_and_reject() {
    assert_accept_table(&[
        (
            "multiple except* handlers with else and finally",
            "\
try:
    risky()
except* ValueError as e:
    handle(e)
except* (TypeError, KeyError):
    pass
else:
    ok()
finally:
    cleanup()
",
        ),
        (
            "break/continue inside nested loop in except*",
            "\
try:
    risky()
except* ValueError:
    for i in range(3):
        if i == 1:
            continue
        break
",
        ),
        (
            "return inside nested def in except*",
            "\
try:
    risky()
except* ValueError:
    def inner():
        return 1
",
        ),
    ]);

    assert_reject_table(&[
        (
            "mixing except then except*",
            "try:\n    pass\nexcept ValueError:\n    pass\nexcept* TypeError:\n    pass\n",
            "cannot have both 'except' and 'except*' on the same 'try'",
        ),
        (
            "mixing except* then except",
            "try:\n    pass\nexcept* ValueError:\n    pass\nexcept TypeError:\n    pass\n",
            "cannot have both 'except' and 'except*' on the same 'try'",
        ),
        (
            "bare except*",
            "try:\n    pass\nexcept*:\n    pass\n",
            "except* requires an exception type",
        ),
        (
            "return in except*",
            "def f():\n    try:\n        pass\n    except* ValueError:\n        return 1\n",
            "'break', 'continue' and 'return' cannot appear in an except* block",
        ),
        (
            "break in except*",
            "for _ in [1]:\n    try:\n        pass\n    except* ValueError:\n        break\n",
            "'break', 'continue' and 'return' cannot appear in an except* block",
        ),
        (
            "continue in except*",
            "for _ in [1]:\n    try:\n        pass\n    except* ValueError:\n        continue\n",
            "'break', 'continue' and 'return' cannot appear in an except* block",
        ),
        (
            "bare except before typed except",
            "try:\n    pass\nexcept:\n    pass\nexcept ValueError:\n    pass\n",
            "bare except must be last",
        ),
        (
            "try without except or finally",
            "try:\n    pass\n",
            "expected 'except' or 'finally' block",
        ),
    ]);

    let stmts =
        parse_program_src("try:\n    pass\nexcept* ValueError as eg:\n    pass\n").expect("parse");
    match &stmts[0] {
        Stmt::Try { handlers, .. } => {
            assert_eq!(handlers.len(), 1);
            assert!(handlers[0].is_star);
            assert_eq!(handlers[0].name.map(|s| s.as_str()), Some("eg"));
        }
        other => panic!("expected Stmt::Try, got {other:?}"),
    }
}

#[test]
fn walrus_operator_valid_and_invalid_targets() {
    assert_accept_table(&[
        (
            "walrus in if condition",
            "if (n := len(xs)) > 0:\n    pass\n",
        ),
        (
            "walrus in list comprehension",
            "ys = [y := f(x) for x in xs if y > 0]\n",
        ),
        ("parenthesized walrus stmt", "(a := 42)\n"),
        (
            "walrus in parenthesized for iter",
            "for x in (xs := [1, 2]):\n    pass\n",
        ),
    ]);

    assert_reject_table(&[
        (
            "literal walrus target",
            "(1 := 2)\n",
            "cannot use assignment expressions with literal",
        ),
        (
            "attribute walrus target",
            "(a.b := 1)\n",
            "cannot use assignment expressions with attribute",
        ),
        (
            "subscript walrus target",
            "(a[0] := 1)\n",
            "cannot use assignment expressions with subscript",
        ),
        (
            "tuple walrus target",
            "((a, b) := (1, 2))\n",
            "cannot use assignment expressions with tuple",
        ),
        (
            "walrus to __debug__",
            "(__debug__ := 1)\n",
            "cannot assign to __debug__",
        ),
        (
            "unparenthesized walrus in for iter",
            "for x in a := [1]:\n    pass\n",
            "invalid syntax",
        ),
    ]);

    let stmts = parse_program_src("(n := 7)\n").expect("parse failed");
    assert!(matches!(
        &stmts[0],
        Stmt::Expr(Expr::Named { target, .. }) if target.as_str() == "n"
    ));
}

#[test]
fn parameter_ordering_posonly_and_kwonly_def_and_lambda() {
    assert_accept_table(&[
        (
            "full PEP 570 + kwonly + varargs + kwargs + PEP 646 starred annotation",
            "def f(a: int, /, b: int = 1, *args: *Ts, c: str, d: str = 'x', **kw: int) -> None:\n    pass\n",
        ),
        (
            "posonly immediately before bare star",
            "def f(a, /, *, b):\n    pass\n",
        ),
        (
            "lambda with posonly, default, bare star, kwonly, kwargs",
            "g = lambda a, /, b=1, *, c, d=2, **kw: (a, b, c, d, kw)\n",
        ),
        ("trailing comma in def params", "def f(a, b,):\n    pass\n"),
    ]);

    assert_reject_table(&[
        ("leading slash", "def f(/):\n    pass\n", "invalid syntax"),
        (
            "duplicate slash",
            "def f(a, /, b, /):\n    pass\n",
            "/ may appear only once",
        ),
        (
            "slash after star",
            "def f(*, a, /):\n    pass\n",
            "/ must be ahead of *",
        ),
        (
            "bare star with no following param",
            "def f(*):\n    pass\n",
            "named arguments must follow bare *",
        ),
        (
            "bare star followed by kwargs",
            "def f(*, **kw):\n    pass\n",
            "named arguments must follow bare *",
        ),
        (
            "duplicate *args",
            "def f(*a, *b):\n    pass\n",
            "* argument may appear only once",
        ),
        (
            "param after **kwargs",
            "def f(**kw, a):\n    pass\n",
            "arguments cannot follow var-keyword argument",
        ),
        (
            "non-default after default in def",
            "def f(a=1, b):\n    pass\n",
            "parameter without a default follows parameter with a default",
        ),
        (
            "duplicate parameter name",
            "def f(a, a):\n    pass\n",
            "duplicate argument 'a'",
        ),
        (
            "lambda bare star without kwonly",
            "g = lambda *,: 1\n",
            "named arguments must follow bare *",
        ),
        (
            "lambda non-default after default",
            "g = lambda a=1, b: a\n",
            "parameter without a default follows parameter with a default",
        ),
        (
            "lambda slash after star",
            "g = lambda *, a, /: a\n",
            "/ must be ahead of *",
        ),
    ]);

    let stmts = parse_program_src("def f(a, /, b, *, c, **kw):\n    pass\n").expect("parse");
    match &stmts[0] {
        Stmt::Def { params, .. } => {
            assert_eq!(params.len(), 4);
            assert!(params[0].is_positional_only);
            assert!(!params[1].is_positional_only && !params[1].is_keyword_only);
            assert!(params[2].is_keyword_only);
            assert!(params[3].is_kwargs);
        }
        other => panic!("expected Stmt::Def, got {other:?}"),
    }
}

#[test]
fn async_await_yield_and_yield_from_placement() {
    assert_accept_table(&[
        (
            "async def with await, async for, async with, async comprehension",
            "\
async def coro(stream, lock):
    async with lock as guard:
        async for item in stream:
            await process(item)
    vals = [x async for x in stream]
    return vals
",
        ),
        (
            "generator with bare yield, tuple yield, parenthesized yield, yield from",
            "\
def gen(other):
    x = (yield)
    y = (yield 1)
    yield a, b
    yield from other
",
        ),
        (
            "soft keyword async as variable name",
            "async = 1\nawait_val = async + 2\n",
        ),
    ]);

    assert_reject_table(&[
        (
            "decorator on async for",
            "@dec\nasync for x in y:\n    pass\n",
            "decorator must be followed by def or class",
        ),
        (
            "decorator on async with",
            "@dec\nasync with cm:\n    pass\n",
            "decorator must be followed by def or class",
        ),
        (
            "unparenthesized yield in decorator",
            "@yield\ndef f():\n    pass\n",
            "invalid syntax",
        ),
        (
            "unparenthesized yield in lambda default",
            "g = lambda x=yield 1: x\n",
            "invalid syntax",
        ),
        (
            "yield inside non-sole tuple parens",
            "def g():\n    x = (yield, 1)\n",
            "invalid syntax",
        ),
        (
            "starred expression in bare yield",
            "def g():\n    yield *a\n",
            "can't use starred expression here",
        ),
    ]);
}

#[test]
fn decorators_parenthesized_with_trailing_commas_and_assignments() {
    assert_accept_table(&[
        (
            "stacked complex PEP 614 decorators",
            "@a.b[0](1, 2)\n@(lambda f: f)\nasync def f():\n    pass\n",
        ),
        (
            "PEP 617 parenthesized with items",
            "with (\n    cm1() as a,\n    cm2() as b,\n):\n    pass\n",
        ),
        (
            "PEP 617 single trailing-comma with item",
            "with (cm1(),):\n    pass\n",
        ),
        (
            "parenthesized tuple expression bound with outer as",
            "with (cm1(), cm2()) as pair:\n    pass\n",
        ),
        (
            "trailing commas across collections, calls, imports",
            "from pkg.mod import (a, b,)\nx = [1, 2,]\ny = (1,)\nz = {'a': 1,}\nf(1, k=2,)\n",
        ),
        (
            "chained assignment and starred unpacks",
            "a = b = [1, 2, 3]\n*head, tail = a\n*only, = a\n",
        ),
        ("valid del targets", "del a, b[0], c.d, e[1:2], (f, [g])\n"),
        ("PEP 646 starred subscript", "x = arr[0, *idx, 1:2]\n"),
    ]);

    assert_reject_table(&[
        (
            "decorator before assignment",
            "@dec\nx = 1\n",
            "decorator must be followed by def or class",
        ),
        (
            "standalone starred assignment target",
            "*a = [1, 2]\n",
            "starred assignment target must be in a list or tuple",
        ),
        (
            "multiple starred assignment targets",
            "*a, *b = [1, 2]\n",
            "multiple starred expressions in assignment",
        ),
        (
            "starred expression on RHS",
            "x = *a\n",
            "can't use starred expression here",
        ),
        (
            "augmented assignment to tuple",
            "a, b += 1\n",
            "'tuple' is an illegal expression for augmented assignment",
        ),
        (
            "augmented assignment to literal",
            "1 += 2\n",
            "'literal' is an illegal expression for augmented assignment",
        ),
        (
            "assignment to literal",
            "1 = 2\n",
            "cannot assign to literal",
        ),
        ("del literal", "del 1\n", "cannot delete literal"),
        (
            "del function call",
            "del f()\n",
            "cannot delete function call",
        ),
        (
            "del __debug__",
            "del __debug__\n",
            "cannot delete __debug__",
        ),
        (
            "duplicate metaclass keyword in class header",
            "class C(metaclass=M1, metaclass=M2):\n    pass\n",
            "duplicate 'metaclass' keyword in class header",
        ),
    ]);

    // Verify PEP 617 `with (a() as x, b() as y):` parses as 2 items vs `with (a(), b()) as pair:` as 1.
    let stmts_multi = parse_program_src("with (a() as x, b() as y):\n    pass\n").expect("parse");
    match &stmts_multi[0] {
        Stmt::With { items, .. } => {
            assert_eq!(items.len(), 2);
            assert!(matches!(&items[0].1, Some(AssignTarget::Name(n)) if n.as_str() == "x"));
            assert!(matches!(&items[1].1, Some(AssignTarget::Name(n)) if n.as_str() == "y"));
        }
        other => panic!("expected Stmt::With, got {other:?}"),
    }

    let stmts_pair = parse_program_src("with (a(), b()) as pair:\n    pass\n").expect("parse");
    match &stmts_pair[0] {
        Stmt::With { items, .. } => {
            assert_eq!(items.len(), 1);
            assert!(matches!(&items[0].1, Some(AssignTarget::Name(n)) if n.as_str() == "pair"));
        }
        other => panic!("expected Stmt::With, got {other:?}"),
    }
}

#[test]
fn eval_and_single_parse_modes_accept_and_reject() {
    // eval mode: accepts a single expression (or tuple expression), rejects statements/empty.
    assert!(parse_eval_src("1 + 2 * 3").is_ok());
    assert!(parse_eval_src("a, b\n").is_ok());
    assert!(parse_eval_src("").is_err());
    assert!(parse_eval_src("x = 1").is_err());
    assert!(parse_eval_src("1; 2").is_err());
    assert!(parse_eval_src("pass").is_err());

    // single mode: accepts one simple-stmt line or one compound stmt with newline/dedent.
    assert!(parse_single_src("x = 1; y = 2\n").is_ok());
    assert!(parse_single_src("if True:\n    pass\n").is_ok());
    assert!(parse_single_src("if True: pass\n").is_ok());
    assert!(parse_single_src("").is_err());
    assert!(parse_single_src("# just a comment\n").is_err());
    assert!(parse_single_src("if True: pass").is_err());
    assert!(parse_single_src("x = 1\ny = 2\n").is_err());
}

#[test]
fn deep_expression_and_parenthesis_nesting_boundaries() {
    // Run on a 16 MiB stack (matching `crates/pyrust/src/main.rs` and
    // `interpreter/tests`) so unoptimized debug builds do not exhaust the
    // 2 MiB default test-thread stack before reaching `MAX_EXPR_DEPTH`.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            // Depth just inside MAX_EXPR_DEPTH (outermost parse_expr is depth 1, so
            // `MAX_EXPR_DEPTH - 1` nested parens hits exactly MAX_EXPR_DEPTH and succeeds).
            let ok_depth = MAX_EXPR_DEPTH - 1;
            let ok_src = format!("{}1{}\n", "(".repeat(ok_depth), ")".repeat(ok_depth));
            assert!(
                parse_program_src(&ok_src).is_ok(),
                "nesting depth {ok_depth} should be accepted"
            );

            // One level deeper exceeds MAX_EXPR_DEPTH and must fail cleanly without stack overflow.
            let fail_depth = MAX_EXPR_DEPTH;
            let fail_src = format!("{}1{}\n", "(".repeat(fail_depth), ")".repeat(fail_depth));
            let err = parse_program_src(&fail_src).expect_err("exceeding MAX_EXPR_DEPTH must fail");
            assert!(
                err.to_string().contains("too many nested parentheses"),
                "unexpected error: {err}"
            );

            // Pathologically deep lists/dicts/calls also reject cleanly.
            for (open, close) in [("[", "]"), ("(", ")"), ("f(", ")")] {
                let deep = format!("{}1{}\n", open.repeat(400), close.repeat(400));
                let err =
                    parse_program_src(&deep).expect_err("deeply nested input must fail cleanly");
                assert!(
                    err.to_string().contains("too many nested parentheses"),
                    "unexpected error for {open}..{close}: {err}"
                );
            }
        })
        .expect("spawn deep-nesting test thread")
        .join()
        .expect("deep-nesting test thread panicked");
}

// ── Seeded token & source mutation panic-freedom tests ─────────────────────

/// Small deterministic PRNG (zero external crate dependencies).
struct Xorshift64(u64);

impl Xorshift64 {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }
}

/// 50 diverse valid Python 3.12 seed programs exercising every major parser and lexer area.
const PYTHON_312_SEEDS: &[&str] = &[
    // 1. Simple arithmetic & precedence
    "x = 1 + 2 * 3 ** 4 - 5 // 2 % 3\n",
    // 2. Chained comparisons & boolean ops
    "ok = 0 <= x < 10 and x is not None or x not in (1, 2, 3)\n",
    // 3. Bitwise & shifts
    "bits = (~a & b) | (c ^ d) << 2 >> 1\n",
    // 4. Augmented assignments
    "a += 1\nb -= 2\nc *= 3\nd //= 4\ne **= 2\nf @= g\nh <<= 1\n",
    // 5. Chained & starred unpacking assignment
    "x = y = [1, 2, 3, 4]\nfirst, *mid, last = x\n*only, = y\n",
    // 6. Annotated assignments
    "count: int = 0\nname: str\nself.val: list[int] = [1, 2]\n",
    // 7. Full function signature (PEP 570 + kwonly + varargs + annotations)
    "def f(a: int, /, b: int = 1, *args: *Ts, c: str, d: str = 'z', **kw: int) -> tuple[int, str]:\n    return a, c\n",
    // 8. Generic function (PEP 695)
    "def identity[T: (int, str), *Ts, **P](x: T, *rest: *Ts) -> T:\n    return x\n",
    // 9. Generic class (PEP 695) with metaclass & kwargs
    "class Box[T: int](Base[T], metaclass=Meta, flag=True):\n    def get(self) -> T:\n        return self.v\n",
    // 10. Generic type alias (PEP 695)
    "type Matrix[T: float] = list[list[T]]\n",
    // 11. Decorated async function
    "@dec1\n@dec2(1, key='v')\nasync def fetch[T](url: str) -> T:\n    return await get(url)\n",
    // 12. Async for and async with
    "async def run(xs, cm):\n    async with cm() as c:\n        async for x in xs:\n            await handle(c, x)\n",
    // 13. Generators: yield, parenthesized yield, yield from
    "def gen(src):\n    got = (yield 1)\n    more = (yield)\n    yield got, more\n    yield from src\n",
    // 14. Lambda with posonly, defaults, kwonly, ternary
    "fn = lambda a, /, b=2, *, c=3: a + b if c else b - a\n",
    // 15. If / elif / else
    "if a > 0:\n    r = 1\nelif a < 0:\n    r = -1\nelse:\n    r = 0\n",
    // 16. While / else with break & continue
    "while n > 0:\n    n -= 1\n    if n == 2:\n        continue\n    if n == 1:\n        break\nelse:\n    done = True\n",
    // 17. For / else with tuple & starred target
    "for (a, *b), c in items:\n    total += a + c\nelse:\n    finished = True\n",
    // 18. Try / except / else / finally
    "try:\n    work()\nexcept (ValueError, TypeError) as err:\n    log(err)\nexcept:\n    fallback()\nelse:\n    ok()\nfinally:\n    close()\n",
    // 19. PEP 654 try / except*
    "try:\n    gather()\nexcept* ValueError as eg:\n    handle(eg)\nexcept* KeyError:\n    pass\nfinally:\n    done()\n",
    // 20. PEP 634 match / case with sequence & mapping patterns
    "match data:\n    case [1, *rest, 9]:\n        r = rest\n    case {'a': x, 'b': y, **extra}:\n        r = (x, y, extra)\n    case _:\n        r = None\n",
    // 21. PEP 634 match / case with class, OR, AS, guard, value, complex
    "match node:\n    case Point(x, y=0) | mod.Point(x, y=1) as p if x > 0:\n        r = p\n    case Color.RED:\n        r = 1\n    case -2 + 3j:\n        r = 2\n    case True | False | None:\n        r = 3\n",
    // 22. Soft keywords as ordinary identifiers
    "match = 1\ncase = 2\ntype = 3\nasync = 4\nx = match + case + type + async\n",
    // 23. PEP 617 parenthesized with items
    "with (\n    open('a') as f1,\n    open('b') as f2,\n):\n    data = f1.read() + f2.read()\n",
    // 24. Plain & tuple-bound with statement
    "with (cm1(), cm2()) as pair, cm3():\n    use(pair)\n",
    // 25. PEP 701 f-strings: same-quote nesting & backslash
    "s = f\"{f\"{'\\n'.join([\"a\", \"b\"])}\"}\"\n",
    // 26. PEP 701 f-strings: debug, conversion, nested format spec
    "s = f\"{val + 1 = !r:>{width}.{prec}f}\" f' tail'\n",
    // 27. Multi-line triple-quoted f-string with comment
    "s = f\"\"\"head {(\n    1 + # comment with }\n    2\n)} tail\"\"\"\n",
    // 28. Raw, bytes, unicode, and adjacent string concatenation
    "s = 'a' \"b\" r'\\n' u'c'\nb = b'\\x41\\102' rb'\\n'\n",
    // 29. Numeric literals: bases, underscores, floats, complex, BigInt
    "nums = (0, 1_000, 0x_FF, 0o_77, 0b_1010, .5, 1., 1e-5, 2.5j, 01j, 999999999999999999999999)\n",
    // 30. List, dict, set comprehensions & generator expressions
    "a = [x * 2 for x in xs if x > 0]\nb = {k: v for k, v in pairs}\nc = {x for x in xs}\nd = (x for x in xs for y in ys)\n",
    // 31. Async comprehensions
    "async def comp(xs):\n    return [x async for x in xs if x]\n",
    // 32. Walrus operator in conditions & comprehensions
    "if (n := len(buf)) > 0:\n    chunks = [m := f(x) for x in buf if m]\n",
    // 33. Imports: dotted, aliased, relative, parenthesized, star
    "import os.path as osp, sys\nfrom ..pkg.sub import (a as a1, b,)\nfrom . import c\nfrom m import *\n",
    // 34. Raise, raise-from, assert, del, global, nonlocal
    "def outer():\n    x = 1\n    def inner():\n        nonlocal x\n        global g\n        assert x > 0, 'bad'\n        del arr[0], obj.attr, slice_me[1:3]\n        raise RuntimeError('boom') from None\n",
    // 35. Slices & PEP 646 starred subscripts
    "v = m[1:10:2]\nw = m[:, ::-1, *axes, ...]\n",
    // 36. Call args: positional, starred, keyword, double-starred, genexp arg
    "r = f(1, *xs, a=2, **kw)\ns = sum(x * x for x in range(10))\n",
    // 37. Dict unpacking & set literals
    "d = {**d1, 'k': 1, **d2}\ns = {*s1, 1, 2, *s2}\nt = (*t1, 3)\n",
    // 38. Semicolon-separated simple statements
    "a = 1; b = 2; a, b = b, a; pass;\n",
    // 39. Explicit backslash line continuation
    "total = 1 + \\\n    2 + \\\n    3\n",
    // 40. Implicit line continuation across brackets with comments
    "data = [\n    1, # first\n    2, # second\n    (3, 4),\n]\n",
    // 41. Nested classes and closures
    "class Outer:\n    class Inner:\n        def method(self, x):\n            return (lambda y: x + y)(1)\n",
    // 42. Ellipsis, None, booleans, unary ops
    "def stub(x=...) -> None:\n    ...\nv = -+~1\nflag = not (True and False)\n",
    // 43. Unicode identifiers & string escapes
    "αβ = '\\u03b1\\U0001F600\\N{LATIN CAPITAL LETTER A}'\n",
    // 44. Inline compound suites
    "if ok: x = 1; y = 2\nelse: x = 0\n",
    // 45. Tab-indented nested blocks
    "if True:\n\tif False:\n\t\tx = 1\n\telse:\n\t\tx = 2\n",
    // 46. Nested match inside def inside try/except*
    "def classify(x):\n    try:\n        match x:\n            case (a, b):\n                return a + b\n            case _:\n                return 0\n    except* ValueError:\n        pass\n",
    // 47. Postfix chaining: calls, subscripts, multi-line attributes
    "res = (\n    obj\n    .method(1, 2)[0]\n    .attr\n    (3)\n)\n",
    // 48. Matrix multiplication & complex expressions
    "z = (a @ b) + (1 + 2j) * (3 - 4j)\n",
    // 49. Raw f-string & triple-quoted strings with CRLF
    "rf_s = rf\"\\d+{n}\"\ntri = \"\"\"line1\r\nline2\"\"\"\n",
    // 50. Comment-only lines inside suites & comment at EOF without newline
    "def f():\n    # leading comment\n    x = 1\n    # trailing comment\n    return x # eof",
];

fn random_injection_token(rng: &mut Xorshift64) -> Token {
    let sym = pyrust_core::Symbol::intern;
    match rng.next_usize(44) {
        0 => Token::Indent,
        1 => Token::Dedent,
        2 => Token::Newline,
        3 => Token::LParen,
        4 => Token::RParen,
        5 => Token::LBracket,
        6 => Token::RBracket,
        7 => Token::LBrace,
        8 => Token::RBrace,
        9 => Token::Colon,
        10 => Token::Comma,
        11 => Token::Assign,
        12 => Token::Walrus,
        13 => Token::Star,
        14 => Token::StarStar,
        15 => Token::Slash,
        16 => Token::At,
        17 => Token::Arrow,
        18 => Token::Ellipsis,
        19 => Token::Semicolon,
        20 => Token::Dot,
        21 => Token::Def,
        22 => Token::Class,
        23 => Token::If,
        24 => Token::Elif,
        25 => Token::Else,
        26 => Token::For,
        27 => Token::While,
        28 => Token::Try,
        29 => Token::Except,
        30 => Token::Finally,
        31 => Token::With,
        32 => Token::As,
        33 => Token::Yield,
        34 => Token::Return,
        35 => Token::Lambda,
        36 => Token::Import,
        37 => Token::From,
        38 => Token::Del,
        39 => Token::Ident(sym("match")),
        40 => Token::Ident(sym("case")),
        41 => Token::Ident(sym("type")),
        42 => Token::Ident(sym("async")),
        _ => Token::FString(vec![LexFStringPart::Literal("x".to_string())]),
    }
}

fn mutate_tokens(
    base_tokens: &[Token],
    base_lines: &[u32],
    base_cols: &[u32],
    base_cols_end: &[u32],
    rng: &mut Xorshift64,
) -> (Vec<Token>, Vec<u32>, Vec<u32>, Vec<u32>) {
    let mut toks = base_tokens.to_vec();
    let mut lines = base_lines.to_vec();
    let mut cols = base_cols.to_vec();
    let mut cols_end = base_cols_end.to_vec();

    // Strip trailing Eof while mutating, then usually re-append (occasionally omit to test EOF-less robustness).
    let had_eof = matches!(toks.last(), Some(Token::Eof));
    if had_eof {
        toks.pop();
        lines.pop();
        cols.pop();
        cols_end.pop();
    }

    let ops = 1 + rng.next_usize(4);
    for _ in 0..ops {
        let len = toks.len();
        match rng.next_usize(6) {
            // Delete 1..=3 contiguous tokens.
            0 if len > 0 => {
                let idx = rng.next_usize(len);
                let count = (1 + rng.next_usize(3)).min(len - idx);
                toks.drain(idx..idx + count);
                lines.drain(idx..idx + count);
                cols.drain(idx..idx + count);
                cols_end.drain(idx..idx + count);
            }
            // Duplicate a single token.
            1 if len > 0 => {
                let idx = rng.next_usize(len);
                let (t, l, c, ce) = (toks[idx].clone(), lines[idx], cols[idx], cols_end[idx]);
                toks.insert(idx, t);
                lines.insert(idx, l);
                cols.insert(idx, c);
                cols_end.insert(idx, ce);
            }
            // Swap two tokens.
            2 if len >= 2 => {
                let a = rng.next_usize(len);
                let b = rng.next_usize(len);
                toks.swap(a, b);
                lines.swap(a, b);
                cols.swap(a, b);
                cols_end.swap(a, b);
            }
            // Truncate at a random point.
            3 if len > 1 => {
                let new_len = rng.next_usize(len);
                toks.truncate(new_len);
                lines.truncate(new_len);
                cols.truncate(new_len);
                cols_end.truncate(new_len);
            }
            // Inject a tricky token at a random offset.
            4 => {
                let idx = rng.next_usize(len + 1);
                let tok = random_injection_token(rng);
                toks.insert(idx, tok);
                lines.insert(idx, 1);
                cols.insert(idx, 0);
                cols_end.insert(idx, 1);
            }
            // Replace a token in place.
            _ if len > 0 => {
                let idx = rng.next_usize(len);
                toks[idx] = random_injection_token(rng);
            }
            _ => {}
        }
    }

    // Re-attach Eof in 7/8 cases (and keep 1/8 without Eof to prove no panic on truncated streams).
    if rng.next_usize(8) != 0 {
        toks.push(Token::Eof);
        lines.push(1);
        cols.push(0);
        cols_end.push(0);
    }

    (toks, lines, cols, cols_end)
}

const SOURCE_SNIPPETS: &[&str] = &[
    "f\"{",
    "f\"\"\"{",
    "\"\"\"",
    "'''",
    "\\",
    "\\\n",
    "\\x",
    "\\u12",
    "\\U00110000",
    "\\N{",
    "\t",
    "    ",
    "\r\n",
    "\x0c",
    "\0",
    "\u{FEFF}",
    ":=",
    "**=",
    "...",
    "(((",
    ")))",
    "{{{",
    "}}}",
    "[[[",
    "]]]",
    "# comment }",
    "0x_",
    "1__2",
    "except*",
    "type ",
    "match ",
    "case ",
    "async ",
    "await ",
    "yield ",
    "lambda ",
    "!r:>",
    "=",
    "λ",
    "😀",
    "\x01",
    "\x7f",
];

fn mutate_source(base: &str, rng: &mut Xorshift64) -> String {
    let mut chars: Vec<char> = base.chars().collect();
    let ops = 1 + rng.next_usize(4);
    for _ in 0..ops {
        let len = chars.len();
        match rng.next_usize(5) {
            // Truncate prefix/suffix.
            0 if len > 1 => {
                let cut = rng.next_usize(len);
                if rng.next_usize(2) == 0 {
                    chars.truncate(cut);
                } else {
                    chars.drain(..cut);
                }
            }
            // Delete a small char slice.
            1 if len > 0 => {
                let start = rng.next_usize(len);
                let count = (1 + rng.next_usize(6)).min(len - start);
                chars.drain(start..start + count);
            }
            // Duplicate a small char slice.
            2 if len > 0 => {
                let start = rng.next_usize(len);
                let count = (1 + rng.next_usize(6)).min(len - start);
                let chunk: Vec<char> = chars[start..start + count].to_vec();
                let dst = rng.next_usize(len + 1);
                chars.splice(dst..dst, chunk);
            }
            // Inject a nasty lexical/grammar snippet.
            3 => {
                let snippet = SOURCE_SNIPPETS[rng.next_usize(SOURCE_SNIPPETS.len())];
                let dst = rng.next_usize(len + 1);
                chars.splice(dst..dst, snippet.chars());
            }
            // Flip/swap two characters.
            _ if len >= 2 => {
                let a = rng.next_usize(len);
                let b = rng.next_usize(len);
                chars.swap(a, b);
            }
            _ => {}
        }
    }
    chars.into_iter().collect()
}

#[test]
fn all_50_mutation_seeds_lex_and_parse_cleanly() {
    assert_eq!(PYTHON_312_SEEDS.len(), 50);
    for (idx, &seed) in PYTHON_312_SEEDS.iter().enumerate() {
        if let Err(err) = parse_program_src(seed) {
            panic!("seed #{idx} failed to lex/parse:\n{seed}\nerror: {err}");
        }
    }
}

#[test]
fn seeded_token_mutations_never_panic() {
    let start = Instant::now();
    let mut rng = Xorshift64::new(0x5EED_4266_70A5_E001);
    const MUTATIONS_PER_SEED: usize = 24;
    let mut total_cases = 0usize;

    for (seed_idx, &seed_src) in PYTHON_312_SEEDS.iter().enumerate() {
        let (base_tokens, base_lines, base_cols, base_cols_end) = Lexer::new(seed_src)
            .expect("seed must lex")
            .into_tokens_with_pos();

        for iter in 0..MUTATIONS_PER_SEED {
            let (toks, lines, cols, cols_end) = mutate_tokens(
                &base_tokens,
                &base_lines,
                &base_cols,
                &base_cols_end,
                &mut rng,
            );
            total_cases += 1;

            let res = catch_unwind(AssertUnwindSafe(|| {
                let _ = Parser::new(toks.clone()).parse_program();
                let _ = Parser::new_with_pos(
                    toks.clone(),
                    lines.clone(),
                    cols.clone(),
                    cols_end.clone(),
                )
                .parse_program_with_linenos();
                let _ = Parser::new_with_pos(
                    toks.clone(),
                    lines.clone(),
                    cols.clone(),
                    cols_end.clone(),
                )
                .parse_eval_with_linenos();
                let _ = Parser::new_with_pos(toks, lines, cols, cols_end)
                    .parse_single_with_linenos(iter % 2 == 0);
            }));

            if let Err(payload) = res {
                let msg = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("<non-string panic>");
                panic!(
                    "parser panicked on token mutation (seed #{seed_idx}, iter {iter}): {msg}\nseed:\n{seed_src}"
                );
            }
        }
    }

    assert_eq!(total_cases, PYTHON_312_SEEDS.len() * MUTATIONS_PER_SEED);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "seeded token mutations took too long: {elapsed:?}"
    );
}

#[test]
fn seeded_source_mutations_never_panic() {
    let start = Instant::now();
    let mut rng = Xorshift64::new(0x5EED_4266_50C3_0002);
    const MUTATIONS_PER_SEED: usize = 24;
    let mut total_cases = 0usize;

    for (seed_idx, &seed_src) in PYTHON_312_SEEDS.iter().enumerate() {
        for iter in 0..MUTATIONS_PER_SEED {
            let mutated = mutate_source(seed_src, &mut rng);
            total_cases += 1;

            let res = catch_unwind(AssertUnwindSafe(|| {
                let _ = Lexer::new_fstring_expr_at(&mutated, 1, 0);
                if let Ok(lexer) = Lexer::new(&mutated) {
                    let (toks, lines, cols, cols_end) = lexer.into_tokens_with_pos();
                    let _ = Parser::new_with_pos(
                        toks.clone(),
                        lines.clone(),
                        cols.clone(),
                        cols_end.clone(),
                    )
                    .parse_program_with_linenos();
                    let _ = Parser::new_with_pos(
                        toks.clone(),
                        lines.clone(),
                        cols.clone(),
                        cols_end.clone(),
                    )
                    .parse_eval_with_linenos();
                    let _ = Parser::new_with_pos(toks, lines, cols, cols_end)
                        .parse_single_with_linenos(mutated.ends_with('\n'));
                }
            }));

            if let Err(payload) = res {
                let msg = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("<non-string panic>");
                panic!(
                    "lexer/parser panicked on source mutation (seed #{seed_idx}, iter {iter}): {msg}\nmutated input:\n{mutated:?}"
                );
            }
        }
    }

    assert_eq!(total_cases, PYTHON_312_SEEDS.len() * MUTATIONS_PER_SEED);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "seeded source mutations took too long: {elapsed:?}"
    );
}

/// The hidden temporary of `a = b = rhs` must be a pure function of the
/// source site, so recompiling the same text (`exec`/`compile` in a loop)
/// re-uses one interned symbol instead of leaking a fresh one per parse (#4318).
#[test]
fn chained_assignment_temp_name_is_stable_per_site() {
    fn chain_temps(src: &str) -> Vec<pyrust_core::Symbol> {
        parse_program_src(src)
            .unwrap()
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Assign(AssignTarget::Name(tmp), _) if tmp.as_str().starts_with("<chain") => {
                    Some(*tmp)
                }
                _ => None,
            })
            .collect()
    }

    let first = chain_temps("a = b = 0\n");
    assert_eq!(first.len(), 1);
    for _ in 0..16 {
        assert_eq!(chain_temps("a = b = 0\n"), first);
    }
    // Distinct sites in one scope keep distinct temporaries.
    let two = chain_temps("a = b = 0\nc = d = 1\n");
    assert_eq!(two.len(), 2);
    assert_ne!(two[0], two[1]);
}
