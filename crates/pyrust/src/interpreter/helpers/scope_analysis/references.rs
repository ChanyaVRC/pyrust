/// Collect all `Var(name)` references from an expression into `used`, and
/// walrus-operator binding targets into `assigned`.
/// Does not descend into nested function bodies. Lambda defaults and a
/// comprehension's outermost iterable are evaluated in the current scope;
/// walrus targets in comprehensions bind the enclosing non-comprehension scope.
fn collect_var_refs_in_expr(
    expr: &Expr,
    used: &mut HashSet<String>,
    assigned: &mut HashSet<String>,
) {
    match expr {
        Expr::Var(name, _) => {
            used.insert(name.to_string());
        }
        Expr::Named { target, value } => {
            // Walrus operator — the target is a binding in the outer scope
            // ("assigned to"), not merely a use.
            assigned.insert(target.to_string());
            collect_var_refs_in_expr(value, used, assigned);
        }
        Expr::Lambda { params, .. } => {
            for parameter in params {
                if let Some(default) = &parameter.default {
                    collect_var_refs_in_expr(default, used, assigned);
                }
                if let Some(annotation) = &parameter.annotation {
                    collect_var_refs_in_expr(annotation, used, assigned);
                }
            }
        }
        Expr::ListComp { clauses, .. }
        | Expr::SetComp { clauses, .. }
        | Expr::DictComp { clauses, .. }
        | Expr::GenExp { clauses, .. } => {
            // Only the first iterable is evaluated outside the synthesized
            // comprehension function. Ordinary reads in its body and later
            // iterables belong to the comprehension scope.
            if let Some(first) = clauses.first() {
                collect_var_refs_in_expr(&first.iter, used, assigned);
            }
            // PEP 572 is the exception: assignment expressions in a
            // comprehension bind the nearest enclosing non-comprehension
            // scope, including those evaluated in nested lambda defaults.
            expr.visit_enclosing_walrus_targets(&mut |target| {
                assigned.insert(target.to_owned());
            });
        }
        // Recurse into sub-expressions.
        Expr::List(elts) | Expr::Tuple(elts) | Expr::Set(elts) => {
            for e in elts {
                collect_var_refs_in_expr(e, used, assigned);
            }
        }
        Expr::Dict(items) => {
            for item in items {
                match item {
                    crate::ast::DictItem::Pair(k, v) => {
                        collect_var_refs_in_expr(k, used, assigned);
                        collect_var_refs_in_expr(v, used, assigned);
                    }
                    crate::ast::DictItem::DoubleSplat(e) => {
                        collect_var_refs_in_expr(e, used, assigned);
                    }
                }
            }
        }
        Expr::Unary { expr, .. } => collect_var_refs_in_expr(expr, used, assigned),
        Expr::Binary { left, right, .. } => {
            collect_var_refs_in_expr(left, used, assigned);
            collect_var_refs_in_expr(right, used, assigned);
        }
        Expr::Compare { left, ops } => {
            collect_var_refs_in_expr(left, used, assigned);
            for (_, e) in ops {
                collect_var_refs_in_expr(e, used, assigned);
            }
        }
        Expr::Ternary { cond, then, else_ } => {
            collect_var_refs_in_expr(cond, used, assigned);
            collect_var_refs_in_expr(then, used, assigned);
            collect_var_refs_in_expr(else_, used, assigned);
        }
        Expr::Call { func, args, .. } => {
            collect_var_refs_in_expr(func, used, assigned);
            for arg in args {
                collect_var_refs_in_expr(&arg.value, used, assigned);
            }
        }
        Expr::Attr { target, .. } => collect_var_refs_in_expr(target, used, assigned),
        Expr::Index { target, index, .. } => {
            collect_var_refs_in_expr(target, used, assigned);
            collect_var_refs_in_expr(index, used, assigned);
        }
        Expr::SliceLit { lower, upper, step } => {
            for e in [lower, upper, step].iter().flat_map(|o| o.as_deref()) {
                collect_var_refs_in_expr(e, used, assigned);
            }
        }
        Expr::Slice {
            target,
            lower,
            upper,
            step,
        } => {
            collect_var_refs_in_expr(target, used, assigned);
            if let Some(e) = lower {
                collect_var_refs_in_expr(e, used, assigned);
            }
            if let Some(e) = upper {
                collect_var_refs_in_expr(e, used, assigned);
            }
            if let Some(e) = step {
                collect_var_refs_in_expr(e, used, assigned);
            }
        }
        Expr::Starred(e) => collect_var_refs_in_expr(e, used, assigned),
        Expr::FString(parts) => collect_var_refs_in_fstring_parts(parts, used, assigned),
        Expr::Yield { value: Some(e), .. } => collect_var_refs_in_expr(e, used, assigned),
        Expr::YieldFrom { expr: e, .. } => collect_var_refs_in_expr(e, used, assigned),
        Expr::Await { expr: e, .. } => collect_var_refs_in_expr(e, used, assigned),
        // Literals / constants — no names.
        Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::Complex(_, _)
        | Expr::Str(_)
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::None
        | Expr::Ellipsis
        | Expr::Yield { value: None, .. } => {}
    }
}

fn collect_var_refs_in_fstring_parts(
    parts: &[crate::ast::FStringPart],
    used: &mut HashSet<String>,
    assigned: &mut HashSet<String>,
) {
    for part in parts {
        let crate::ast::FStringPart::Expr {
            expr, format_spec, ..
        } = part
        else {
            continue;
        };
        collect_var_refs_in_expr(expr, used, assigned);
        if let Some(format_spec) = format_spec {
            collect_var_refs_in_fstring_parts(format_spec, used, assigned);
        }
    }
}

/// Collect the names **bound** by an assignment target (left-hand side of `=`
/// or a `for`/`with` binding target).  Only `Name` targets are collected;
/// attribute and index targets do not introduce new local bindings.
fn collect_assign_target_bound_names(target: &AssignTarget, assigned: &mut HashSet<String>) {
    match target {
        AssignTarget::Name(n) => {
            assigned.insert(n.to_string());
        }
        AssignTarget::Tuple(targets) => {
            for t in targets {
                collect_assign_target_bound_names(t, assigned);
            }
        }
        AssignTarget::Starred(inner) => {
            collect_assign_target_bound_names(inner, assigned);
        }
        AssignTarget::Attr(..) | AssignTarget::Index(..) | AssignTarget::Slice { .. } => {}
    }
}

/// Collect names bound by a match pattern (capture patterns bind names).
fn collect_pattern_bound_names(pattern: &crate::ast::Pattern, assigned: &mut HashSet<String>) {
    match pattern {
        crate::ast::Pattern::Capture(name) => {
            assigned.insert(name.to_string());
        }
        crate::ast::Pattern::Or(pats) => {
            for p in pats {
                collect_pattern_bound_names(p, assigned);
            }
        }
        crate::ast::Pattern::Sequence(elts) => {
            for (p, _) in elts {
                collect_pattern_bound_names(p, assigned);
            }
        }
        crate::ast::Pattern::Mapping(pairs, rest) => {
            for (_, p) in pairs {
                collect_pattern_bound_names(p, assigned);
            }
            if let Some(name) = rest {
                assigned.insert(name.to_string());
            }
        }
        crate::ast::Pattern::Class {
            positional, kwargs, ..
        } => {
            for p in positional {
                collect_pattern_bound_names(p, assigned);
            }
            for (_, p) in kwargs {
                collect_pattern_bound_names(p, assigned);
            }
        }
        crate::ast::Pattern::Wildcard
        | crate::ast::Pattern::Literal(_)
        | crate::ast::Pattern::Singleton(_)
        | crate::ast::Pattern::Value(_) => {}
        crate::ast::Pattern::As { pattern, name } => {
            collect_pattern_bound_names(pattern, assigned);
            assigned.insert(name.to_string());
        }
    }
}

pub(crate) fn compute_def_bound_mask(
    params: &[crate::ast::FunctionParam],
    local_index: &HashMap<String, crate::bytecode::Reg>,
) -> u64 {
    let mut mask: u64 = 0;
    // Only parameters are guaranteed bound at function entry — they are set
    // by the call setup code before the body runs.  Body-level assignments
    // are NOT included here because a name can be read (as a local) before
    // it is assigned (e.g. `y = x; x = 9`), which would cause an unsound
    // unwrap.  The parameter-only subset is sufficient to eliminate the
    // None check for the most frequently read locals in hot inner loops.
    for param in params {
        if let Some(&idx) = local_index.get(param.name.as_str())
            && idx < 64
        {
            mask |= 1u64 << idx;
        }
    }
    mask
}
