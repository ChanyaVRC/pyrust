/// Accumulator shape of a comprehension compiled inline (PEP 709, #3594).
#[derive(Clone, Copy)]
enum InlinedCompKind {
    /// `presize`: reserve the result list from the source length.
    List {
        presize: bool,
    },
    Set,
    /// `presize`: reserve the result dict's entries from the source length.
    Dict {
        presize: bool,
    },
}

impl Compiler {
    /// Whether this list / set / dict comprehension is compiled straight into
    /// the current frame (PEP 709, #3594).  Class bodies keep the implicit
    /// function: their comprehensions must not see class-scope names.  Cell
    /// analysis (`promote_comp_captures`) makes the same decision.
    fn can_inline_comprehension(&self, elts: &[&Expr], clauses: &[CompClause]) -> bool {
        !self.is_class_body && comp_is_inlinable(elts, clauses)
    }

    /// Compile an eligible list / set / dict comprehension directly into the
    /// current frame — CPython 3.12's PEP 709 inlining — with no
    /// `MakeFunction` / `Call` and no nested frame.
    ///
    /// `iter_reg` holds the outermost iterable, already evaluated in this
    /// scope.  The comprehension's iteration targets, the synthesized `.0`
    /// source and the `.acc` accumulator resolve to registers reserved here
    /// (`comp_shadows`), so the enclosing scope's same-named local, cell or
    /// global is never read or written: there is nothing to save or restore,
    /// on normal exit or when the body raises, and a previously unbound outer
    /// local stays unbound.  Walrus targets are not shadowed and bind the
    /// enclosing scope as usual (PEP 572).
    ///
    /// Returns the result register (the accumulator), a temp of this scope.
    fn compile_inlined_collection_comp(
        &mut self,
        iter_reg: Reg,
        kind: InlinedCompKind,
        clauses: &[CompClause],
        innermost: Stmt,
        comp_span: Option<crate::ast::CaretSpan>,
    ) -> Reg {
        let acc_reg = self.alloc_temp();
        match kind {
            InlinedCompKind::List { presize: true } => {
                self.emit(Insn::BuildListReserve(acc_reg, iter_reg));
            }
            InlinedCompKind::List { presize: false } => {
                self.compile_expr_into(&Expr::List(vec![]), acc_reg);
            }
            InlinedCompKind::Dict { presize: true } => {
                self.emit(Insn::BuildDictReserve(acc_reg, iter_reg));
            }
            InlinedCompKind::Dict { presize: false } => {
                self.compile_expr_into(&Expr::Dict(vec![]), acc_reg);
            }
            InlinedCompKind::Set => {
                // Same construction as a set display (`compile_set_literal`)
                // and the implicit-function `.acc = set()`.
                let set_name_idx = self.intern_name("set");
                self.emit(Insn::LoadGlobal(acc_reg, set_name_idx));
                self.emit(Insn::Call(acc_reg, 0));
            }
        }

        let mut targets: HashSet<String> = HashSet::new();
        for clause in clauses {
            collect_written_target(&clause.target, &mut targets);
        }
        let mut targets: Vec<String> = targets.into_iter().collect();
        targets.sort_unstable();

        let shadow_base = self.comp_shadows.len();
        self.comp_shadows.push((Symbol::intern(".0"), iter_reg));
        self.comp_shadows.push((Symbol::intern(".acc"), acc_reg));
        let mut target_regs: SmallVec<[Reg; 4]> = SmallVec::new();
        for name in &targets {
            let reg = self.alloc_temp();
            target_regs.push(reg);
            self.comp_shadows.push((Symbol::intern(name), reg));
        }

        // Registers below `base_temp` are treated as named locals: no
        // expression in the body may reuse (`ensure_dst`) or free a hidden
        // binding, nor the enclosing expression's live temps beneath them.
        let saved_base_temp = self.base_temp;
        self.base_temp = self.next_temp;
        let saved_def_set = self.def_set;
        let saved_is_list_comp = self.is_list_comp;
        let saved_is_set_comp = self.is_set_comp;
        let saved_print_exprs = self.print_exprs;
        let saved_outer_for_span = self.comp_outer_for_span;
        self.is_list_comp = matches!(kind, InlinedCompKind::List { .. });
        self.is_set_comp = matches!(kind, InlinedCompKind::Set);
        // The synthesized `.acc.append(elt)` statement is not a REPL
        // expression statement.
        self.print_exprs = false;
        self.comp_outer_for_span = comp_span;

        // Clause `k`'s `for` iterates on slot `first_iter_slot + k`.
        let first_iter_slot = self.iter_depth;
        let loop_body = Self::build_comp_loop_body(clauses, innermost);
        self.compile_block_with_linenos(&loop_body, &[]);

        self.comp_outer_for_span = saved_outer_for_span;
        self.print_exprs = saved_print_exprs;
        self.is_set_comp = saved_is_set_comp;
        self.is_list_comp = saved_is_list_comp;
        self.def_set = saved_def_set;
        self.base_temp = saved_base_temp;
        self.comp_shadows.truncate(shadow_base);

        // Drop the last iteration's values now, as the implicit function's
        // frame exit did, rather than keeping them alive in dead registers.
        for reg in target_regs {
            self.emit(Insn::LoadNone(reg));
        }
        // A temporary source (`[f(v) for v in make()]`) was only referenced
        // by `.0`; release it too.  A named local source stays untouched.
        if iter_reg >= self.base_temp {
            self.emit(Insn::LoadNone(iter_reg));
        }
        // The clauses' exhausted iterators sit in this frame's iterator
        // slots, keeping their iterables alive until the slots are reused.
        // Re-point each slot at an empty tuple's iterator to release them
        // (no new opcode, and plain `for` loops keep their hot `ForIter`).
        if !self.failed {
            let empty_idx = self.intern_const(Value::tuple(vec![]));
            let empty_reg = self.alloc_temp();
            self.emit(Insn::LoadConst(empty_reg, empty_idx));
            for slot in (first_iter_slot..).take(clauses.len()) {
                self.emit(Insn::GetIter(slot, empty_reg));
            }
        }
        self.next_temp = acc_reg + 1;
        self.free_temp(iter_reg);
        acc_reg
    }

    /// Compile a comprehension (list/set/dict) as a nested implicit function,
    /// mirroring CPython's scope-isolation behaviour.
    ///
    /// `iter_reg`   — register holding the outermost iterable (already compiled
    ///                in the enclosing scope by the caller).
    /// `fn_body`    — complete body of the inner function (init + loops + return).
    /// `comp_name`  — display name used in the `FnProto` ("listcomp", etc.).
    ///
    /// Returns the result register (holds the constructed collection after
    /// the implicit call returns).
    fn compile_collection_comp_impl(
        &mut self,
        iter_reg: Reg,
        fn_body: Vec<Stmt>,
        comp_name: &str,
        is_async: bool,
        presize_acc: bool,
        comp_span: Option<crate::ast::CaretSpan>,
    ) -> Reg {
        let display = format!("<{comp_name}>");
        self.compile_comprehension_fn(CompFnConfig {
            iter_reg,
            extra_arg: None,
            fn_body: &fn_body,
            body_linenos: &[],
            display_name: &display,
            qualname: None,
            is_async,
            // list / set / dict comprehensions are CPython-3.12-inlined scopes;
            // an unbound enclosing-local read inside them is UnboundLocalError,
            // not the free-variable NameError (issue #2340).
            is_inlined_comp: true,
            // Set comprehensions lower `.acc.add(elt)` to Insn::SetAdd (#1861).
            is_set_comp: comp_name == "setcomp",
            // List comprehensions lower `.acc.append(elt)` to Insn::ListAppend (#1862).
            is_list_comp: comp_name == "listcomp",
            is_sum_reduction: false,
            // Only a single-clause, unconditional, non-async list/dict comp
            // reaches here with presize_acc — see compile_list_comp /
            // compile_dict_comp.
            comp_presize: presize_acc,
            // PEP 709 (#2993): carry the enclosing statement's source line and
            // caret span into the implicit helper.
            first_lineno: self.current_lineno,
            call_span: comp_span,
            comp_outer_for_span: comp_span,
            await_result: is_async,
        })
    }

    fn build_collection_comp_body(
        acc_sym: Symbol,
        acc_init: Expr,
        clauses: &[CompClause],
        innermost: Stmt,
    ) -> Vec<Stmt> {
        let mut fn_body = vec![Stmt::Assign(AssignTarget::Name(acc_sym), acc_init)];
        fn_body.extend(Self::build_comp_loop_body(clauses, innermost));
        fn_body.push(Stmt::Return(
            Some(Expr::Var(acc_sym, None)),
            crate::ast::SrcSpan::UNKNOWN,
        ));
        fn_body
    }

    fn build_acc_method_call(acc_sym: Symbol, method: &str, elt: &Expr) -> Stmt {
        Stmt::Expr(Expr::Call {
            span: None,
            lineno: 0,
            func: Box::new(Expr::Attr {
                target: Box::new(Expr::Var(acc_sym, None)),
                name: Symbol::intern(method),
                span: None,
            }),
            args: vec![CallArg {
                name: None,
                value: elt.clone(),
                splat: false,
                double_splat: false,
            }],
        })
    }

    fn compile_list_comp(
        &mut self,
        elt: &Expr,
        clauses: &[CompClause],
        comp_span: Option<crate::ast::CaretSpan>,
    ) -> Reg {
        let Some(is_async) = self.validate_comprehension_clauses(
            &[elt],
            clauses,
            "list comprehension",
            true,
            comp_span,
        ) else {
            return 0;
        };

        // Evaluate the outermost iterable in the enclosing scope.
        let iter_reg = self.compile_expr(&clauses[0].iter);
        let acc_sym = Symbol::intern(".acc");
        let innermost = Self::build_acc_method_call(acc_sym, "append", elt);

        // Pre-size the accumulator when the produced element count is exactly the
        // source length: a single clause with no `if` condition and not async.
        // With a condition or a second `for`, the count is unknown, so we cannot
        // reserve.  The reserve reads the source length from `.0` without running
        // user code (see `list_reserve_hint`), so it never changes semantics.
        let presize = clauses.len() == 1 && clauses[0].cond.is_none() && !is_async;
        if self.can_inline_comprehension(&[elt], clauses) {
            return self.compile_inlined_collection_comp(
                iter_reg,
                InlinedCompKind::List { presize },
                clauses,
                innermost,
                comp_span,
            );
        }
        let fn_body =
            Self::build_collection_comp_body(acc_sym, Expr::List(vec![]), clauses, innermost);
        self.compile_collection_comp_impl(
            iter_reg, fn_body, "listcomp", is_async, presize, comp_span,
        )
    }

    fn compile_dict_comp(
        &mut self,
        key: &Expr,
        val: &Expr,
        clauses: &[CompClause],
        comp_span: Option<crate::ast::CaretSpan>,
    ) -> Reg {
        let Some(is_async) = self.validate_comprehension_clauses(
            &[key, val],
            clauses,
            "dict comprehension",
            true,
            comp_span,
        ) else {
            return 0;
        };

        let iter_reg = self.compile_expr(&clauses[0].iter);
        let acc_sym = Symbol::intern(".acc");
        let innermost = Stmt::IndexAssign {
            target: Box::new(Expr::Var(acc_sym, None)),
            index: Box::new(key.clone()),
            expr: val.clone(),
        };
        // Single unconditional non-async clause: at most `len(src)` entries, so
        // reserve the entry storage up front (`BuildDictReserve`).  Duplicate
        // keys only leave spare capacity.  Mirrors `compile_list_comp`.
        let presize = clauses.len() == 1 && clauses[0].cond.is_none() && !is_async;
        if self.can_inline_comprehension(&[key, val], clauses) {
            return self.compile_inlined_collection_comp(
                iter_reg,
                InlinedCompKind::Dict { presize },
                clauses,
                innermost,
                comp_span,
            );
        }
        let fn_body =
            Self::build_collection_comp_body(acc_sym, Expr::Dict(vec![]), clauses, innermost);
        self.compile_collection_comp_impl(
            iter_reg, fn_body, "dictcomp", is_async, presize, comp_span,
        )
    }

    /// Recognize a synthesized comprehension accumulator method call
    /// (`.acc.add(elt)` / `.acc.append(elt)`) and emit the direct VM opcode,
    /// skipping attribute resolution and method-call dispatch (#1861, #1862).
    /// `.acc` is compiler-internal and cannot appear in user source.
    fn try_emit_comp_acc_method(
        &mut self,
        enabled: bool,
        expected_method: &str,
        expr: &Expr,
        make_insn: impl FnOnce(Reg, Reg) -> Insn,
    ) -> bool {
        if !enabled {
            return false;
        }
        let Expr::Call { func, args, .. } = expr else {
            return false;
        };
        let Expr::Attr { target, name, .. } = func.as_ref() else {
            return false;
        };
        if name != expected_method || !matches!(target.as_ref(), Expr::Var(v, _) if v == ".acc") {
            return false;
        }
        if args.len() != 1 {
            return false;
        }
        let arg = &args[0];
        if arg.name.is_some() || arg.splat || arg.double_splat {
            return false;
        }
        let acc_reg = self.compile_expr(target);
        let elt_reg = self.compile_expr(&arg.value);
        self.emit(make_insn(acc_reg, elt_reg));
        self.free_temp(elt_reg);
        self.free_temp(acc_reg);
        true
    }

    fn try_emit_set_comp_add(&mut self, expr: &Expr) -> bool {
        self.try_emit_comp_acc_method(self.is_set_comp, "add", expr, Insn::SetAdd)
    }

    fn try_emit_list_comp_append(&mut self, expr: &Expr) -> bool {
        self.try_emit_comp_acc_method(self.is_list_comp, "append", expr, Insn::ListAppend)
    }

    fn compile_set_comp(
        &mut self,
        elt: &Expr,
        clauses: &[CompClause],
        comp_span: Option<crate::ast::CaretSpan>,
    ) -> Reg {
        let Some(is_async) = self.validate_comprehension_clauses(
            &[elt],
            clauses,
            "set comprehension",
            true,
            comp_span,
        ) else {
            return 0;
        };

        let iter_reg = self.compile_expr(&clauses[0].iter);
        let acc_sym = Symbol::intern(".acc");
        let innermost = Self::build_acc_method_call(acc_sym, "add", elt);
        if self.can_inline_comprehension(&[elt], clauses) {
            return self.compile_inlined_collection_comp(
                iter_reg,
                InlinedCompKind::Set,
                clauses,
                innermost,
                comp_span,
            );
        }
        let acc_init = Expr::Call {
            span: None,
            lineno: 0,
            func: Box::new(Expr::Var(Symbol::intern("set"), None)),
            args: vec![],
        };
        let fn_body = Self::build_collection_comp_body(acc_sym, acc_init, clauses, innermost);

        self.compile_collection_comp_impl(iter_reg, fn_body, "setcomp", is_async, false, comp_span)
    }
}
