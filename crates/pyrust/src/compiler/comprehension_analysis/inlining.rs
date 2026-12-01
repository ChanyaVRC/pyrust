// PEP 709 comprehension-inlining eligibility (#3594).
//
// An eligible list / set / dict comprehension is compiled straight into the
// enclosing frame: its iteration targets live in hidden registers of that
// frame instead of a nested `<listcomp>` function.  Cell analysis
// (`promote_comp_captures`) and the compiler (`compile_list_comp` & co.) must
// agree on eligibility, so both ask `comp_is_inlinable`.

/// Names whose use in a comprehension body could observe that the iteration
/// targets are hidden registers rather than CPython's real fast locals
/// (`locals()`, `vars()`, `dir()`, `eval`/`exec`) or that need the implicit
/// function's own frame (`super()` / `__class__`).  A comprehension that
/// mentions one keeps the implicit-function lowering.
const COMP_INLINE_BLOCKING_NAMES: &[&str] = &[
    "locals",
    "vars",
    "dir",
    "eval",
    "exec",
    "super",
    "__class__",
];

/// Whether a list / set / dict comprehension can be compiled into the
/// enclosing frame (PEP 709).  Class bodies are never inlined: callers check
/// that separately because only they know the enclosing scope kind.
///
/// Requirements:
/// - not asynchronous (an `async for` clause, or an `await` / async
///   comprehension in the body);
/// - every clause target is built from plain names (no attribute / item
///   stores, whose evaluation could read a target early);
/// - no target can be read before its clause binds it (e.g. the second
///   iterable of `[x for y in ys for x in x]`), so the hidden registers never
///   need an "unbound" state;
/// - no nested scope (lambda, generator expression, or a comprehension that
///   is not inlined itself) captures a target — a hidden register cannot be
///   a closure cell;
/// - no name from [`COMP_INLINE_BLOCKING_NAMES`] appears in the body.
fn comp_is_inlinable(elts: &[&Expr], clauses: &[CompClause]) -> bool {
    if clauses.is_empty() || clauses.iter().any(|clause| clause.is_async) {
        return false;
    }
    let mut body: SmallVec<[&Expr; 8]> = elts.iter().copied().collect();
    for (idx, clause) in clauses.iter().enumerate() {
        if idx > 0 {
            body.push(&clause.iter);
        }
        if let Some(cond) = &clause.cond {
            body.push(cond);
        }
    }
    if body
        .iter()
        .any(|expr| expr_contains_await(expr) || expr_has_async_collection_comp(expr))
    {
        return false;
    }

    let mut targets: HashSet<String> = HashSet::new();
    for clause in clauses {
        if !comp_target_binds_only_names(&clause.target) {
            return false;
        }
        collect_written_target(&clause.target, &mut targets);
    }

    // A later clause's target must not be readable before that clause binds
    // it: through an earlier filter, or an iterable up to and including its
    // own (the outermost iterable runs in the enclosing scope and is exempt).
    for (k, clause) in clauses.iter().enumerate().skip(1) {
        let mut bound = HashSet::new();
        collect_written_target(&clause.target, &mut bound);
        let mut early_reads = HashSet::new();
        for earlier in &clauses[..k] {
            if let Some(cond) = &earlier.cond {
                collect_comp_inline_scope_reads(cond, &mut early_reads);
            }
        }
        for iterated in &clauses[1..=k] {
            collect_comp_inline_scope_reads(&iterated.iter, &mut early_reads);
        }
        if !early_reads.is_disjoint(&bound) {
            return false;
        }
    }

    body.iter()
        .all(|expr| comp_inline_body_expr_ok(expr, &targets))
}

fn comp_target_binds_only_names(target: &AssignTarget) -> bool {
    match target {
        AssignTarget::Name(_) => true,
        AssignTarget::Tuple(targets) => targets.iter().all(comp_target_binds_only_names),
        AssignTarget::Starred(inner) => comp_target_binds_only_names(inner),
        AssignTarget::Attr(..) | AssignTarget::Index(..) | AssignTarget::Slice { .. } => false,
    }
}

/// Every name `expr` reads at this scope level or that a nested scope inside
/// it reads from this scope (an over-approximation is fine for its users).
fn collect_comp_inline_scope_reads(expr: &Expr, out: &mut HashSet<String>) {
    collect_free_var_reads_in_expr(expr, out);
    collect_transitive_free_vars_in_expr(expr, out);
}

/// Whether the body of a nested scope-forming comprehension / generator
/// expression reads none of `targets` (its outermost iterable is checked by
/// the caller as an ordinary same-scope expression).
///
/// `collection_comp`: the nested scope is a list / set / dict comprehension
/// kept as an implicit function.  It is then also rejected when it mentions a
/// [`COMP_INLINE_BLOCKING_NAMES`] name: its `eval` / `locals()` emulate the
/// PEP 709 view of the enclosing frame chain, which must still include this
/// comprehension's targets (`[[eval("i + j") for j in ..] for i in ..]`).
fn comp_nested_scope_ignores(
    elts: &[&Expr],
    clauses: &[CompClause],
    targets: &HashSet<String>,
    collection_comp: bool,
) -> bool {
    let mut reads = HashSet::new();
    for elt in elts {
        collect_comp_inline_scope_reads(elt, &mut reads);
    }
    for (idx, clause) in clauses.iter().enumerate() {
        if idx > 0 {
            collect_comp_inline_scope_reads(&clause.iter, &mut reads);
        }
        if let Some(cond) = &clause.cond {
            collect_comp_inline_scope_reads(cond, &mut reads);
        }
    }
    let mut own = HashSet::new();
    for clause in clauses {
        collect_written_target(&clause.target, &mut own);
    }
    reads.iter().all(|name| {
        (own.contains(name) || !targets.contains(name))
            && !(collection_comp && COMP_INLINE_BLOCKING_NAMES.contains(&name.as_str()))
    })
}

/// Whether an expression in an inlinable comprehension body keeps it
/// inlinable: see [`comp_is_inlinable`].
fn comp_inline_body_expr_ok(expr: &Expr, targets: &HashSet<String>) -> bool {
    let ok = |e: &Expr| comp_inline_body_expr_ok(e, targets);
    match expr {
        Expr::Var(name, _) => !COMP_INLINE_BLOCKING_NAMES.contains(&name.as_str()),
        Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::Complex(_, _)
        | Expr::Str(_)
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::None
        | Expr::Ellipsis => true,
        Expr::FString(parts) => {
            let mut all_ok = true;
            for_each_fstring_expr(parts, &mut |e| all_ok &= ok(e));
            all_ok
        }
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => items.iter().all(ok),
        Expr::Dict(items) => items.iter().all(|item| match item {
            DictItem::Pair(k, v) => ok(k) && ok(v),
            DictItem::DoubleSplat(e) => ok(e),
        }),
        Expr::Starred(inner) | Expr::Unary { expr: inner, .. } => ok(inner),
        Expr::Binary { left, right, .. } => ok(left) && ok(right),
        Expr::Compare { left, ops } => ok(left) && ops.iter().all(|(_, e)| ok(e)),
        Expr::Ternary { cond, then, else_ } => ok(cond) && ok(then) && ok(else_),
        Expr::Call { func, args, .. } => ok(func) && args.iter().all(|a| ok(&a.value)),
        Expr::Attr { target, .. } => ok(target),
        Expr::Index { target, index, .. } => ok(target) && ok(index),
        Expr::Slice {
            target,
            lower,
            upper,
            step,
        } => {
            ok(target)
                && [lower, upper, step]
                    .iter()
                    .flat_map(|o| o.as_deref())
                    .all(ok)
        }
        Expr::SliceLit { lower, upper, step } => [lower, upper, step]
            .iter()
            .flat_map(|o| o.as_deref())
            .all(ok),
        Expr::Named { value, .. } => ok(value),
        Expr::Lambda { params, body } => {
            let header_ok = params.iter().all(|param| {
                param.default.as_ref().is_none_or(ok) && param.annotation.as_ref().is_none_or(ok)
            });
            if !header_ok {
                return false;
            }
            let mut reads = HashSet::new();
            collect_comp_inline_scope_reads(body, &mut reads);
            for param in params {
                reads.remove(param.name.as_str());
            }
            reads.is_disjoint(targets)
        }
        Expr::GenExp { elt, clauses, .. } => {
            clauses.first().is_some_and(|first| ok(&first.iter))
                && comp_nested_scope_ignores(&[elt], clauses, targets, false)
        }
        Expr::ListComp { elt, clauses, .. } | Expr::SetComp { elt, clauses, .. } => {
            comp_inline_nested_collection_ok(&[elt], clauses, targets)
        }
        Expr::DictComp {
            key, val, clauses, ..
        } => comp_inline_nested_collection_ok(&[key, val], clauses, targets),
        Expr::Yield { .. } | Expr::YieldFrom { .. } | Expr::Await { .. } => false,
    }
}

/// A collection comprehension nested in an inlinable one: when it is inlined
/// too, its whole body shares the frame and is checked like any expression;
/// otherwise it is a nested scope that must not capture `targets`.
fn comp_inline_nested_collection_ok(
    elts: &[&Expr],
    clauses: &[CompClause],
    targets: &HashSet<String>,
) -> bool {
    let Some(first) = clauses.first() else {
        return false;
    };
    if !comp_inline_body_expr_ok(&first.iter, targets) {
        return false;
    }
    if comp_is_inlinable(elts, clauses) {
        elts.iter()
            .all(|elt| comp_inline_body_expr_ok(elt, targets))
            && clauses.iter().enumerate().all(|(idx, clause)| {
                (idx == 0 || comp_inline_body_expr_ok(&clause.iter, targets))
                    && clause
                        .cond
                        .as_ref()
                        .is_none_or(|cond| comp_inline_body_expr_ok(cond, targets))
            })
    } else {
        comp_nested_scope_ignores(elts, clauses, targets, true)
    }
}
