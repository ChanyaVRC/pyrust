// Context-manager register preservation for `with` / `async with` (#4110).
//
// When a `with` item's context expression evaluates directly to a fast-local
// register (`< self.base_temp`, e.g. `with cm:` or `with (x := cm):`), the
// compiler keeps that register directly on the hot path (zero extra `Move`)
// whenever nothing in the `with` header or body can rebind or delete that
// local before `__exit__` / `__aexit__` runs.
//
// Whenever the local may be mutated, rebound, or deleted (including any `as`
// target, subsequent `with` item, body statement, walrus expression, or
// module-scope live-namespace alias), the context manager is copied into a
// fresh temporary register before `__enter__` / `__aenter__` so all exit paths
// (normal, early-exit `break`/`continue`/`return`, and exception unwind) always
// exit the original context manager object.

impl Compiler {
    /// Return a register that holds the evaluated context manager across the
    /// entire `with` / `async with` statement, spilling a bare fast-local into
    /// a fresh temporary only when it may be rebound or deleted before exit.
    fn preserve_with_ctx_reg(
        &mut self,
        expr: &Expr,
        ctx_reg: Reg,
        alias: Option<&AssignTarget>,
        rest: &[(Expr, Option<AssignTarget>)],
        body: &[Stmt],
    ) -> Reg {
        // Fresh temporaries (`>= self.base_temp`) — including globals, cells,
        // class-body lookups, and computed expressions — cannot be rebound or
        // deleted by user code.
        if ctx_reg >= self.base_temp {
            return ctx_reg;
        }

        let must_spill = if self.is_module_scope {
            // Module-scope fast locals are mirrored to the live module globals
            // dict, so any callback (including `__enter__()` itself, helper
            // functions with `global cm`, `globals()['cm'] = ...`, or `exec`)
            // can overwrite or delete `ctx_reg` re-entrantly without an AST
            // binding inside this `with` block.
            true
        } else if let Some(local_name) = self.with_ctx_local_name(expr, ctx_reg) {
            with_scope_may_mutate_name(local_name, alias, rest, body)
        } else {
            // Defensive fallback: fast-local register with no identifiable name.
            true
        };

        if !must_spill {
            return ctx_reg;
        }

        let tmp = self.alloc_temp();
        self.emit(Insn::Move(tmp, ctx_reg));
        tmp
    }

    /// Resolve the local variable name that owns `ctx_reg` (`< self.base_temp`).
    fn with_ctx_local_name<'a>(&'a self, expr: &'a Expr, ctx_reg: Reg) -> Option<&'a str> {
        // `compile_named_expr` returns the RHS value's register directly, so
        // `with (alias := cm):` yields `cm`'s fast-local register.
        let mut cur = expr;
        while let Expr::Named { value, .. } = cur {
            cur = value;
        }
        if let Expr::Var(name, _) = cur
            && self.local_reg(name) == Some(ctx_reg)
        {
            return Some(name.as_str());
        }
        if let Some((sym, _)) = self
            .comp_shadows
            .iter()
            .rev()
            .find(|&&(_, reg)| reg == ctx_reg)
        {
            return Some(sym.as_str());
        }
        self.local_index
            .iter()
            .find(|(_, reg)| **reg == ctx_reg)
            .map(|(name, _)| name.as_str())
    }
}

/// True if `name` may be rebound or deleted anywhere in the current item's `as`
/// target, any subsequent `with` items, or the `with` body.
fn with_scope_may_mutate_name(
    name: &str,
    alias: Option<&AssignTarget>,
    rest: &[(Expr, Option<AssignTarget>)],
    body: &[Stmt],
) -> bool {
    if let Some(target) = alias
        && assign_target_mutates_name(target, name)
    {
        return true;
    }
    for (item_expr, item_alias) in rest {
        if expr_walrus_binds_name(item_expr, name) {
            return true;
        }
        if let Some(target) = item_alias
            && assign_target_mutates_name(target, name)
        {
            return true;
        }
    }
    stmts_may_mutate_name(body, name)
}

fn assign_target_mutates_name(target: &AssignTarget, name: &str) -> bool {
    if assign_target_binds_name(target, name) {
        return true;
    }
    let mut mutated = false;
    target.visit_evaluated_exprs(&mut |expr| {
        if !mutated && expr_walrus_binds_name(expr, name) {
            mutated = true;
        }
    });
    mutated
}

fn assign_target_binds_name(target: &AssignTarget, name: &str) -> bool {
    match target {
        AssignTarget::Name(bound) => bound.as_str() == name,
        AssignTarget::Tuple(targets) => targets
            .iter()
            .any(|inner| assign_target_binds_name(inner, name)),
        AssignTarget::Starred(inner) => assign_target_binds_name(inner, name),
        AssignTarget::Attr(..) | AssignTarget::Index(..) | AssignTarget::Slice { .. } => false,
    }
}

fn delete_target_deletes_name(target: &Expr, name: &str) -> bool {
    match target {
        Expr::Var(bound, _) => bound.as_str() == name,
        Expr::Tuple(items) | Expr::List(items) => items
            .iter()
            .any(|item| delete_target_deletes_name(item, name)),
        Expr::Starred(inner) => delete_target_deletes_name(inner, name),
        _ => false,
    }
}

fn pattern_binds_name(pattern: &crate::ast::Pattern, name: &str) -> bool {
    use crate::ast::Pattern;
    match pattern {
        Pattern::Wildcard | Pattern::Literal(_) | Pattern::Singleton(_) | Pattern::Value(_) => {
            false
        }
        Pattern::Capture(bound) => bound.as_str() == name,
        Pattern::Or(alts) => alts.iter().any(|alt| pattern_binds_name(alt, name)),
        Pattern::Sequence(elems) => elems.iter().any(|(elem, _)| pattern_binds_name(elem, name)),
        Pattern::Mapping(pairs, rest) => {
            rest.is_some_and(|bound| bound.as_str() == name)
                || pairs.iter().any(|(_, val)| pattern_binds_name(val, name))
        }
        Pattern::Class {
            positional, kwargs, ..
        } => {
            positional.iter().any(|pat| pattern_binds_name(pat, name))
                || kwargs.iter().any(|(_, pat)| pattern_binds_name(pat, name))
        }
        Pattern::As {
            pattern: inner,
            name: bound,
        } => bound.as_str() == name || pattern_binds_name(inner, name),
    }
}

fn expr_walrus_binds_name(expr: &Expr, name: &str) -> bool {
    let mut found = false;
    expr.visit_enclosing_walrus_targets(&mut |target| {
        if target == name {
            found = true;
        }
    });
    if found {
        return true;
    }
    // `visit_enclosing_walrus_targets` walks comprehension `elt`/`iter`/`cond`
    // expressions, but a comprehension's `for` target can also embed an
    // evaluated expression (e.g. `[0 for d[(cm := 1)] in [1]]`).
    expr_comp_targets_walrus_bind_name(expr, name)
}

fn expr_comp_targets_walrus_bind_name(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::ListComp { elt, clauses, .. }
        | Expr::SetComp { elt, clauses, .. }
        | Expr::GenExp { elt, clauses, .. } => {
            expr_comp_targets_walrus_bind_name(elt, name)
                || clauses_targets_walrus_bind_name(clauses, name)
        }
        Expr::DictComp {
            key, val, clauses, ..
        } => {
            expr_comp_targets_walrus_bind_name(key, name)
                || expr_comp_targets_walrus_bind_name(val, name)
                || clauses_targets_walrus_bind_name(clauses, name)
        }
        Expr::Binary { left, right, .. } => {
            expr_comp_targets_walrus_bind_name(left, name)
                || expr_comp_targets_walrus_bind_name(right, name)
        }
        Expr::Unary { expr, .. }
        | Expr::Starred(expr)
        | Expr::Attr { target: expr, .. }
        | Expr::Named { value: expr, .. }
        | Expr::YieldFrom { expr, .. }
        | Expr::Await { expr, .. } => expr_comp_targets_walrus_bind_name(expr, name),
        Expr::Yield { value, .. } => value
            .as_deref()
            .is_some_and(|e| expr_comp_targets_walrus_bind_name(e, name)),
        Expr::Compare { left, ops } => {
            expr_comp_targets_walrus_bind_name(left, name)
                || ops
                    .iter()
                    .any(|(_, rhs)| expr_comp_targets_walrus_bind_name(rhs, name))
        }
        Expr::Ternary { cond, then, else_ } => {
            expr_comp_targets_walrus_bind_name(cond, name)
                || expr_comp_targets_walrus_bind_name(then, name)
                || expr_comp_targets_walrus_bind_name(else_, name)
        }
        Expr::Lambda { params, .. } => params.iter().any(|p| {
            p.default
                .as_ref()
                .is_some_and(|e| expr_comp_targets_walrus_bind_name(e, name))
                || p.annotation
                    .as_ref()
                    .is_some_and(|e| expr_comp_targets_walrus_bind_name(e, name))
        }),
        Expr::Call { func, args, .. } => {
            expr_comp_targets_walrus_bind_name(func, name)
                || args
                    .iter()
                    .any(|arg| expr_comp_targets_walrus_bind_name(&arg.value, name))
        }
        Expr::Index { target, index, .. } => {
            expr_comp_targets_walrus_bind_name(target, name)
                || expr_comp_targets_walrus_bind_name(index, name)
        }
        Expr::Slice {
            target,
            lower,
            upper,
            step,
        } => {
            expr_comp_targets_walrus_bind_name(target, name)
                || [lower, upper, step]
                    .iter()
                    .flat_map(|b| b.as_deref())
                    .any(|b| expr_comp_targets_walrus_bind_name(b, name))
        }
        Expr::SliceLit { lower, upper, step } => [lower, upper, step]
            .iter()
            .flat_map(|b| b.as_deref())
            .any(|b| expr_comp_targets_walrus_bind_name(b, name)),
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => items
            .iter()
            .any(|item| expr_comp_targets_walrus_bind_name(item, name)),
        Expr::Dict(items) => items.iter().any(|item| match item {
            DictItem::Pair(k, v) => {
                expr_comp_targets_walrus_bind_name(k, name)
                    || expr_comp_targets_walrus_bind_name(v, name)
            }
            DictItem::DoubleSplat(e) => expr_comp_targets_walrus_bind_name(e, name),
        }),
        Expr::FString(parts) => {
            let mut found = false;
            for_each_fstring_expr(parts, &mut |e| {
                if !found && expr_comp_targets_walrus_bind_name(e, name) {
                    found = true;
                }
            });
            found
        }
        Expr::Var(..)
        | Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::Complex(..)
        | Expr::Str(_)
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::None
        | Expr::Ellipsis => false,
    }
}

fn clauses_targets_walrus_bind_name(clauses: &[CompClause], name: &str) -> bool {
    for clause in clauses {
        let mut found = false;
        clause.target.visit_evaluated_exprs(&mut |e| {
            if !found && expr_walrus_binds_name(e, name) {
                found = true;
            }
        });
        if found
            || expr_comp_targets_walrus_bind_name(&clause.iter, name)
            || clause
                .cond
                .as_ref()
                .is_some_and(|c| expr_comp_targets_walrus_bind_name(c, name))
        {
            return true;
        }
    }
    false
}

fn stmts_may_mutate_name(stmts: &[Stmt], name: &str) -> bool {
    stmts.iter().any(|stmt| stmt_may_mutate_name(stmt, name))
}

fn stmt_may_mutate_name(stmt: &Stmt, name: &str) -> bool {
    let mut walrus_hit = false;
    stmt.visit_evaluated_exprs(&mut |expr| {
        if !walrus_hit && expr_walrus_binds_name(expr, name) {
            walrus_hit = true;
        }
    });
    if walrus_hit {
        return true;
    }

    match stmt {
        Stmt::Assign(target, _) | Stmt::AugAssign { target, .. } => {
            assign_target_binds_name(target, name)
        }
        Stmt::AnnAssign {
            name: bound, value, ..
        } => value.is_some() && bound.as_str() == name,
        Stmt::Def { name: bound, .. }
        | Stmt::Class { name: bound, .. }
        | Stmt::TypeAlias { name: bound, .. } => bound.as_str() == name,
        Stmt::Import { names } => names.iter().any(|(module, alias)| {
            let bound = alias
                .as_ref()
                .map(|sym| sym.as_str())
                .unwrap_or_else(|| module.split('.').next().unwrap_or(module.as_str()));
            bound == name
        }),
        Stmt::ImportFrom { names, .. } => names
            .iter()
            .any(|(attr, alias)| attr.as_str() == "*" || alias.unwrap_or(*attr).as_str() == name),
        Stmt::Delete(targets) => targets
            .iter()
            .any(|target| delete_target_deletes_name(target, name)),
        Stmt::If {
            branches,
            else_branch,
            ..
        } => {
            branches
                .iter()
                .any(|(_, branch)| stmts_may_mutate_name(branch, name))
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| stmts_may_mutate_name(branch, name))
        }
        Stmt::While {
            body, else_branch, ..
        } => {
            stmts_may_mutate_name(body, name)
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| stmts_may_mutate_name(branch, name))
        }
        Stmt::For {
            target,
            body,
            else_branch,
            ..
        } => {
            assign_target_binds_name(target, name)
                || stmts_may_mutate_name(body, name)
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| stmts_may_mutate_name(branch, name))
        }
        Stmt::Try {
            body,
            handlers,
            else_branch,
            finally_branch,
            ..
        } => {
            stmts_may_mutate_name(body, name)
                || handlers.iter().any(|handler| {
                    handler.name.is_some_and(|bound| bound.as_str() == name)
                        || stmts_may_mutate_name(&handler.body, name)
                })
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| stmts_may_mutate_name(branch, name))
                || finally_branch
                    .as_deref()
                    .is_some_and(|branch| stmts_may_mutate_name(branch, name))
        }
        Stmt::With { items, body, .. } => {
            items.iter().any(|(_, alias)| {
                alias
                    .as_ref()
                    .is_some_and(|target| assign_target_binds_name(target, name))
            }) || stmts_may_mutate_name(body, name)
        }
        Stmt::Match { arms, .. } => arms.iter().any(|arm| {
            pattern_binds_name(&arm.pattern, name) || stmts_may_mutate_name(&arm.body, name)
        }),
        Stmt::AttrAssign { .. }
        | Stmt::IndexAssign { .. }
        | Stmt::SliceAssign { .. }
        | Stmt::Expr(_)
        | Stmt::Global(..)
        | Stmt::Nonlocal(..)
        | Stmt::Raise { .. }
        | Stmt::Return(..)
        | Stmt::Break(_)
        | Stmt::Continue(_)
        | Stmt::Pass
        | Stmt::Assert { .. } => false,
    }
}
