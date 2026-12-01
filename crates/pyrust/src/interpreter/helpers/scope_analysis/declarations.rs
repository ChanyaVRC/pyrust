pub(crate) fn collect_global_names(body: &[Stmt]) -> HashSet<String> {
    collect_declared_names(body, |s| {
        if let Stmt::Global(names, _) = s {
            Some(names)
        } else {
            None
        }
    })
}

pub(crate) fn collect_nonlocal_names(body: &[Stmt]) -> HashSet<String> {
    collect_declared_names(body, |s| {
        if let Stmt::Nonlocal(names, _) = s {
            Some(names)
        } else {
            None
        }
    })
}

/// Collect the names used as annotation targets (`x: T` or `x: T = v`) in the
/// direct body, without descending into nested `Def` or `Class` scopes.  Used
/// by `compile_def` to detect conflicts between annotated names and
/// `global`/`nonlocal` declarations (CPython raises `SyntaxError` for these).
pub(crate) fn collect_annotation_target_names(body: &[Stmt]) -> HashSet<String> {
    let mut names = HashSet::new();
    collect_annotation_target_names_from_block(body, &mut names);
    names
}

fn collect_annotation_target_names_from_block(body: &[Stmt], names: &mut HashSet<String>) {
    for stmt in body {
        match stmt {
            Stmt::AnnAssign { name, .. } => {
                names.insert(name.to_string());
            }
            // Do not descend into nested function/class scopes.
            Stmt::Def { .. } | Stmt::Class { .. } => {}
            Stmt::If {
                branches,
                else_branch,
                ..
            } => {
                for (_, branch) in branches {
                    collect_annotation_target_names_from_block(branch, names);
                }
                if let Some(branch) = else_branch {
                    collect_annotation_target_names_from_block(branch, names);
                }
            }
            Stmt::While {
                body, else_branch, ..
            } => {
                collect_annotation_target_names_from_block(body, names);
                if let Some(branch) = else_branch {
                    collect_annotation_target_names_from_block(branch, names);
                }
            }
            Stmt::For {
                body, else_branch, ..
            } => {
                collect_annotation_target_names_from_block(body, names);
                if let Some(branch) = else_branch {
                    collect_annotation_target_names_from_block(branch, names);
                }
            }
            Stmt::Try {
                body,
                handlers,
                else_branch,
                finally_branch,
                ..
            } => {
                collect_annotation_target_names_from_block(body, names);
                for handler in handlers {
                    collect_annotation_target_names_from_block(&handler.body, names);
                }
                if let Some(branch) = else_branch {
                    collect_annotation_target_names_from_block(branch, names);
                }
                if let Some(branch) = finally_branch {
                    collect_annotation_target_names_from_block(branch, names);
                }
            }
            Stmt::With { body, .. } => {
                collect_annotation_target_names_from_block(body, names);
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    collect_annotation_target_names_from_block(&arm.body, names);
                }
            }
            _ => {}
        }
    }
}

fn collect_declared_names(
    body: &[Stmt],
    pick: fn(&Stmt) -> Option<&Vec<pyrust_core::Symbol>>,
) -> HashSet<String> {
    let mut names = HashSet::new();
    collect_declared_names_from_block(body, &mut names, pick);
    names
}

fn collect_declared_names_from_block(
    body: &[Stmt],
    names: &mut HashSet<String>,
    pick: fn(&Stmt) -> Option<&Vec<pyrust_core::Symbol>>,
) {
    for stmt in body {
        if let Some(declared) = pick(stmt) {
            names.extend(declared.iter().map(|s| s.to_string()));
            continue;
        }
        match stmt {
            Stmt::If {
                branches,
                else_branch,
                ..
            } => {
                for (_, branch) in branches {
                    collect_declared_names_from_block(branch, names, pick);
                }
                if let Some(branch) = else_branch {
                    collect_declared_names_from_block(branch, names, pick);
                }
            }
            Stmt::While {
                body, else_branch, ..
            } => {
                collect_declared_names_from_block(body, names, pick);
                if let Some(branch) = else_branch {
                    collect_declared_names_from_block(branch, names, pick);
                }
            }
            Stmt::For {
                body, else_branch, ..
            } => {
                collect_declared_names_from_block(body, names, pick);
                if let Some(branch) = else_branch {
                    collect_declared_names_from_block(branch, names, pick);
                }
            }
            Stmt::Try {
                body,
                handlers,
                else_branch,
                finally_branch,
                ..
            } => {
                collect_declared_names_from_block(body, names, pick);
                for handler in handlers {
                    collect_declared_names_from_block(&handler.body, names, pick);
                }
                if let Some(branch) = else_branch {
                    collect_declared_names_from_block(branch, names, pick);
                }
                if let Some(branch) = finally_branch {
                    collect_declared_names_from_block(branch, names, pick);
                }
            }
            Stmt::With { body, .. } => {
                collect_declared_names_from_block(body, names, pick);
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    collect_declared_names_from_block(&arm.body, names, pick);
                }
            }
            _ => {}
        }
    }
}

/// Check that no `global x` or `nonlocal x` declaration in `body` (at any
/// nesting depth within the same function scope) appears after a prior
/// assignment to or use of `x` in that same scope.
///
/// CPython 3.12 raises two distinct SyntaxError messages:
/// - `"name 'x' is assigned to before global declaration"` — when `x` was
///   bound (assigned, for-target, with-target, def, class, AugAssign, walrus)
///   before the `global x` declaration.
/// - `"name 'x' is used prior to global declaration"` — when `x` was read
///   (appeared as `Expr::Var`) but not bound before the `global x`.
///
/// The same messages apply for `nonlocal`, substituting "nonlocal" for
/// "global".
///
/// Returns `Some((error_message, span))` on the first violation found, where
/// `span` is the offending declaration statement (#3434), or `None`.
pub(crate) fn check_global_nonlocal_order(body: &[Stmt]) -> Option<(String, crate::ast::SrcSpan)> {
    let mut assigned: HashSet<String> = HashSet::new();
    let mut used: HashSet<String> = HashSet::new();
    check_global_nonlocal_order_block(body, &mut assigned, &mut used)
}

/// Recursive helper: walk `stmts` in order, updating `assigned` and `used`,
/// and returning an error on the first ordering violation.
fn check_global_nonlocal_order_block(
    stmts: &[Stmt],
    assigned: &mut HashSet<String>,
    used: &mut HashSet<String>,
) -> Option<(String, crate::ast::SrcSpan)> {
    for stmt in stmts {
        match stmt {
            Stmt::Global(names, span) => {
                for name in names {
                    // CPython checks "used" before "assigned": when both sets
                    // contain the name (e.g. `x = 1; print(x); global x`),
                    // CPython always reports "used prior to global declaration".
                    if used.contains(name.as_str()) {
                        return Some((
                            format!("name '{name}' is used prior to global declaration"),
                            *span,
                        ));
                    }
                    if assigned.contains(name.as_str()) {
                        return Some((
                            format!("name '{name}' is assigned to before global declaration"),
                            *span,
                        ));
                    }
                }
            }
            Stmt::Nonlocal(names, span) => {
                for name in names {
                    // Same priority: "used" wins over "assigned" (matches CPython).
                    if used.contains(name.as_str()) {
                        return Some((
                            format!("name '{name}' is used prior to nonlocal declaration"),
                            *span,
                        ));
                    }
                    if assigned.contains(name.as_str()) {
                        return Some((
                            format!("name '{name}' is assigned to before nonlocal declaration"),
                            *span,
                        ));
                    }
                }
            }
            // Assignments bind names.
            Stmt::Assign(target, expr) => {
                target.visit_evaluated_exprs(&mut |expr| {
                    collect_var_refs_in_expr(expr, used, assigned)
                });
                collect_var_refs_in_expr(expr, used, assigned);
                collect_assign_target_bound_names(target, assigned);
            }
            Stmt::AugAssign { target, expr, .. } => {
                // AugAssign reads the target first, then writes it.
                // A bare name counts as assigned for CPython's declaration
                // diagnostic; receiver/key/bound expressions are ordinary
                // reads and must be visited separately.
                target.visit_evaluated_exprs(&mut |expr| {
                    collect_var_refs_in_expr(expr, used, assigned)
                });
                collect_var_refs_in_expr(expr, used, assigned);
                collect_assign_target_bound_names(target, assigned);
            }
            Stmt::AnnAssign {
                annotation, value, ..
            } => {
                // AnnAssign (`x: T` or `x: T = v`) is handled by the separate
                // "annotated name can't be global/nonlocal" check, which is
                // order-independent and always produces "annotated name 'x'
                // can't be global" regardless of order.  Skip the target name
                // here so we don't produce a conflicting message.
                collect_var_refs_in_expr(annotation, used, assigned);
                if let Some(v) = value {
                    collect_var_refs_in_expr(v, used, assigned);
                }
            }
            stmt @ Stmt::Def { name, .. } => {
                // Definition headers execute in the enclosing scope; the body
                // is deliberately excluded by the AST visitor.
                stmt.visit_evaluated_exprs(&mut |expr| {
                    collect_var_refs_in_expr(expr, used, assigned)
                });
                // The def name is bound in the outer scope (not recursed into).
                assigned.insert(name.to_string());
            }
            stmt @ Stmt::Class { name, .. } => {
                stmt.visit_evaluated_exprs(&mut |expr| {
                    collect_var_refs_in_expr(expr, used, assigned)
                });
                assigned.insert(name.to_string());
            }
            Stmt::For {
                target,
                iter,
                body,
                else_branch,
                ..
            } => {
                collect_var_refs_in_expr(iter, used, assigned);
                target.visit_evaluated_exprs(&mut |expr| {
                    collect_var_refs_in_expr(expr, used, assigned)
                });
                collect_assign_target_bound_names(target, assigned);
                if let Some(msg) = check_global_nonlocal_order_block(body, assigned, used) {
                    return Some(msg);
                }
                if let Some(branch) = else_branch
                    && let Some(msg) = check_global_nonlocal_order_block(branch, assigned, used)
                {
                    return Some(msg);
                }
            }
            Stmt::With { items, body, .. } => {
                for (expr, alias) in items {
                    collect_var_refs_in_expr(expr, used, assigned);
                    if let Some(target) = alias {
                        target.visit_evaluated_exprs(&mut |expr| {
                            collect_var_refs_in_expr(expr, used, assigned)
                        });
                        collect_assign_target_bound_names(target, assigned);
                    }
                }
                if let Some(msg) = check_global_nonlocal_order_block(body, assigned, used) {
                    return Some(msg);
                }
            }
            Stmt::Expr(e) => {
                collect_var_refs_in_expr(e, used, assigned);
            }
            Stmt::Return(Some(e), _) => {
                collect_var_refs_in_expr(e, used, assigned);
            }
            Stmt::Return(None, _) => {}
            Stmt::If {
                branches,
                else_branch,
                ..
            } => {
                for (cond, branch) in branches {
                    collect_var_refs_in_expr(cond, used, assigned);
                    if let Some(msg) = check_global_nonlocal_order_block(branch, assigned, used) {
                        return Some(msg);
                    }
                }
                if let Some(branch) = else_branch
                    && let Some(msg) = check_global_nonlocal_order_block(branch, assigned, used)
                {
                    return Some(msg);
                }
            }
            Stmt::While {
                cond,
                body,
                else_branch,
                ..
            } => {
                collect_var_refs_in_expr(cond, used, assigned);
                if let Some(msg) = check_global_nonlocal_order_block(body, assigned, used) {
                    return Some(msg);
                }
                if let Some(branch) = else_branch
                    && let Some(msg) = check_global_nonlocal_order_block(branch, assigned, used)
                {
                    return Some(msg);
                }
            }
            Stmt::Try {
                body,
                handlers,
                else_branch,
                finally_branch,
                ..
            } => {
                if let Some(msg) = check_global_nonlocal_order_block(body, assigned, used) {
                    return Some(msg);
                }
                for handler in handlers {
                    if let Some(bound) = handler.name {
                        assigned.insert(bound.to_string());
                    }
                    if let Some(exc_type) = &handler.kind {
                        collect_var_refs_in_expr(exc_type, used, assigned);
                    }
                    if let Some(msg) =
                        check_global_nonlocal_order_block(&handler.body, assigned, used)
                    {
                        return Some(msg);
                    }
                }
                if let Some(branch) = else_branch
                    && let Some(msg) = check_global_nonlocal_order_block(branch, assigned, used)
                {
                    return Some(msg);
                }
                if let Some(branch) = finally_branch
                    && let Some(msg) = check_global_nonlocal_order_block(branch, assigned, used)
                {
                    return Some(msg);
                }
            }
            Stmt::Match { subject, arms } => {
                collect_var_refs_in_expr(subject, used, assigned);
                for arm in arms {
                    arm.pattern.visit_evaluated_exprs(&mut |expr| {
                        collect_var_refs_in_expr(expr, used, assigned)
                    });
                    collect_pattern_bound_names(&arm.pattern, assigned);
                    if let Some(guard) = &arm.guard {
                        collect_var_refs_in_expr(guard, used, assigned);
                    }
                    if let Some(msg) = check_global_nonlocal_order_block(&arm.body, assigned, used)
                    {
                        return Some(msg);
                    }
                }
            }
            Stmt::Delete(exprs) => {
                for e in exprs {
                    collect_var_refs_in_expr(e, used, assigned);
                }
            }
            Stmt::Assert { test, msg } => {
                collect_var_refs_in_expr(test, used, assigned);
                if let Some(m) = msg {
                    collect_var_refs_in_expr(m, used, assigned);
                }
            }
            Stmt::Raise { expr, cause, .. } => {
                if let Some(e) = expr {
                    collect_var_refs_in_expr(e, used, assigned);
                }
                if let Some(c) = cause {
                    collect_var_refs_in_expr(c, used, assigned);
                }
            }
            // Import/ImportFrom do NOT trigger "used prior to" — CPython does
            // not flag `import x; global x` as a SyntaxError.
            Stmt::Import { .. } | Stmt::ImportFrom { .. } => {}
            Stmt::AttrAssign { target, expr, .. } => {
                collect_var_refs_in_expr(target, used, assigned);
                collect_var_refs_in_expr(expr, used, assigned);
            }
            Stmt::IndexAssign {
                target,
                index,
                expr,
            } => {
                collect_var_refs_in_expr(target, used, assigned);
                collect_var_refs_in_expr(index, used, assigned);
                collect_var_refs_in_expr(expr, used, assigned);
            }
            Stmt::SliceAssign {
                target,
                lower,
                upper,
                step,
                expr,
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
                collect_var_refs_in_expr(expr, used, assigned);
            }
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::Pass => {}
            // `type X[T] = expr` binds X; references in expr are "used".
            stmt @ Stmt::TypeAlias { name, .. } => {
                stmt.visit_evaluated_exprs(&mut |expr| {
                    collect_var_refs_in_expr(expr, used, assigned)
                });
                assigned.insert(name.to_string());
            }
        }
    }
    None
}

/// The first statement in `body`'s scope (nested blocks included, nested
/// function and class bodies excluded), in source order, for which `pick`
/// returns a span.
fn first_span_in_scope(
    body: &[Stmt],
    pick: &mut impl FnMut(&Stmt) -> Option<crate::ast::SrcSpan>,
) -> Option<crate::ast::SrcSpan> {
    for stmt in body {
        if let Some(span) = pick(stmt) {
            return Some(span);
        }
        let found = match stmt {
            Stmt::If {
                branches,
                else_branch,
                ..
            } => branches
                .iter()
                .find_map(|(_, branch)| first_span_in_scope(branch, pick))
                .or_else(|| {
                    else_branch
                        .as_deref()
                        .and_then(|branch| first_span_in_scope(branch, pick))
                }),
            Stmt::While {
                body, else_branch, ..
            }
            | Stmt::For {
                body, else_branch, ..
            } => first_span_in_scope(body, pick).or_else(|| {
                else_branch
                    .as_deref()
                    .and_then(|branch| first_span_in_scope(branch, pick))
            }),
            Stmt::Try {
                body,
                handlers,
                else_branch,
                finally_branch,
                ..
            } => first_span_in_scope(body, pick)
                .or_else(|| {
                    handlers
                        .iter()
                        .find_map(|handler| first_span_in_scope(&handler.body, pick))
                })
                .or_else(|| {
                    else_branch
                        .as_deref()
                        .and_then(|branch| first_span_in_scope(branch, pick))
                })
                .or_else(|| {
                    finally_branch
                        .as_deref()
                        .and_then(|branch| first_span_in_scope(branch, pick))
                }),
            Stmt::With { body, .. } => first_span_in_scope(body, pick),
            Stmt::Match { arms, .. } => arms
                .iter()
                .find_map(|arm| first_span_in_scope(&arm.body, pick)),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The first `global` (or, with `nonlocal`, `nonlocal`) statement in `body`'s
/// scope declaring `name`: where CPython's symtable reports a conflicting
/// declaration (#3434).  Unknown when there is none.
pub(crate) fn declaration_span(body: &[Stmt], name: &str, nonlocal: bool) -> crate::ast::SrcSpan {
    first_span_in_scope(body, &mut |stmt| match stmt {
        Stmt::Global(names, span) if !nonlocal && names.iter().any(|n| n == name) => Some(*span),
        Stmt::Nonlocal(names, span) if nonlocal && names.iter().any(|n| n == name) => Some(*span),
        _ => None,
    })
    .unwrap_or_default()
}

/// Where CPython's symtable reports `annotated name '<name>' can't be global`
/// (or `nonlocal`): on whichever of the declaration and the annotated
/// assignment comes second (#3434).
pub(crate) fn annotation_conflict_span(
    body: &[Stmt],
    name: &str,
    nonlocal: bool,
) -> crate::ast::SrcSpan {
    let declaration = declaration_span(body, name, nonlocal);
    let annotation = first_span_in_scope(body, &mut |stmt| match stmt {
        Stmt::AnnAssign {
            name: target, span, ..
        } if target == name => Some(*span),
        _ => None,
    })
    .unwrap_or_default();
    let position = |span: crate::ast::SrcSpan| (span.lineno, span.col);
    if position(annotation) > position(declaration) {
        annotation
    } else {
        declaration
    }
}
